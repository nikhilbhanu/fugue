use super::*;
use fugue_compiler::compile_to_module;

/// The source text of every step under the last sample rendered, each once
/// (a chord name covers all its tones): what a page lights.
fn active_atoms<'a>(eng: &ArrangementEngine, src: &'a str) -> Vec<&'a str> {
    let n = eng.sample_n;
    let mut spans: Vec<_> = (0..eng.manifest().routes.len())
        .flat_map(|r| eng.events(r, n - 1, n))
        .filter_map(|e| e.span)
        .collect();
    spans.sort_by_key(|s| s.start);
    spans.dedup();
    spans.iter().map(|s| &src[s.start as usize..s.end as usize]).collect()
}

#[derive(Debug)]
struct VoiceLevel {
    peak: f32,
    rms: f32,
}

/// Each voice's level since the last read, in file order.
fn levels(eng: &mut ArrangementEngine) -> Vec<VoiceLevel> {
    let slots: Vec<usize> = eng.manifest().voices.iter().map(|v| v.slot).collect();
    let tap = eng.tap();
    slots.iter().map(|&s| VoiceLevel { peak: tap[s] as f32, rms: tap[s + 1] as f32 }).collect()
}

fn peak(buf: &[f32]) -> f32 {
    buf.iter().fold(0.0_f32, |m, &x| m.max(x.abs()))
}

/// The value param `name` was last set to, by a hand or by the score, on the
/// first voice that reads it.
fn probe(eng: &ArrangementEngine, name: &str) -> Option<f32> {
    let e = eng.voices.iter().map(|v| &v.engines[0]).find(|e| {
        e.param_index(name).is_some_and(|i| e.param_nodes.iter().any(|&(p, _)| p == i))
    })?;
    Some(e.params[e.param_index(name)?].target())
}

/// Render exactly one 120bpm cycle (96 000 samples at 48 kHz) in `chunk`-
/// sized blocks — the wires must not depend on the block size.
fn render_cycle(src: &str, chunk: usize) -> Vec<f32> {
    let m = compile_to_module(src).expect("compile ok");
    let mut eng = build_arrangement_from_module(&m, 48_000.0).expect("build ok");
    let mut buf = vec![0.0_f32; 96_000];
    let mut off = 0;
    while off < buf.len() {
        let end = (off + chunk).min(buf.len());
        eng.step_block(&mut buf[off..end]);
        off = end;
    }
    buf
}

/// A voice whose `out` *is* the raw wire, so the render reads the param
/// train directly (`Bool` params carry no smoothing).
const TRIG_PROBE: &str = "tempo = 120bpm\nprocess t(trig) { out = trig }\n";

#[test]
fn trig_is_a_one_frame_impulse_at_every_onset() {
    // The load-bearing invariant: exactly
    // one frame of 1.0 per onset, bracketed by 0.0 — never two consecutive.
    // A `Decay`/`Adsr` rising-edge detector then sees exactly one edge.
    for chunk in [1, 64, 128, 4096] {
        for (pat, onsets) in [("1 1", 2), ("1 _", 1), ("1 ~ 1 ~", 2), ("1 1 1 1", 4)] {
            let buf = render_cycle(&format!("{TRIG_PROBE}\"{pat}\" -> t -> out\n"), chunk);
            let highs = buf.iter().filter(|&&x| x > 0.5).count();
            assert_eq!(
                highs, onsets,
                "\"{pat}\" @ chunk {chunk}: {highs} impulse frames, expected {onsets}",
            );
            assert!(
                !buf.windows(2).any(|w| w[0] > 0.5 && w[1] > 0.5),
                "\"{pat}\" @ chunk {chunk}: two consecutive high frames — not an impulse",
            );
        }
    }
}

#[test]
fn the_impulse_lands_on_the_onset_frame_itself() {
    // The impulse must land on the frame whose window *contains* the onset,
    // not the one after (the off-by-one a "crossed since last frame" test
    // would give, and every edge-detecting envelope would strike late).
    // 120bpm at 48 kHz ⇒ 96 000 samples/cycle, so "1 ~ 1 ~" has onsets at
    // frames 0 and 48 000, exactly.
    let buf = render_cycle(&format!("{TRIG_PROBE}\"1 ~ 1 ~\" -> t -> out\n"), 128);
    let frames: Vec<usize> =
        buf.iter().enumerate().filter(|&(_, &x)| x > 0.5).map(|(i, _)| i).collect();
    assert_eq!(frames, vec![0, 48_000], "impulses sit on the onset frames");
}

#[test]
fn the_note_wire_lands_on_the_onset_frame_at_any_block_size() {
    // All three wires must agree on when an onset happened. `value_mods`
    // sample-and-holds `{v}.note` at *block start*, so without the onset-frame
    // latch the pitch arrived up to `frames - 1` samples after the gate opened
    // — and a stage that gates on `trig` (e.g. `synth.acid_bass`'s snapped
    // glide) would read the *previous* pitch on the strike. `"c2 eb2"` at
    // 120bpm puts the eb2 onset at frame 48 000 exactly.
    for chunk in [128, 256, 512, 4096] {
        let buf = render_cycle(
            "tempo = 120bpm\n\
             process b(note, gate, trig) { out = note * 0.001 }\n\
             \"c2 eb2\" -> b\n\
             b -> out\n",
            chunk,
        );
        let switch = buf.windows(2).position(|w| (w[1] - w[0]).abs() > 1e-6).map(|i| i + 1);
        assert_eq!(
            switch,
            Some(48_000),
            "chunk {chunk}: the pitch must step on the onset frame, not the next block",
        );
    }
}

#[test]
fn a_trig_only_voice_needs_no_gate_param() {
    // Drums declare `trig` alone: no `{v}.gate` exists, and the bare drive
    // must still write the impulse wire.
    let m = compile_to_module(&format!("{TRIG_PROBE}\"1 ~ 1 ~\" -> t -> out\n")).expect("compile");
    let eng = build_arrangement_from_module(&m, 48_000.0).expect("build");
    assert!(eng.voices[0].gate_param_idx.is_none(), "no gate param on a trig-only voice");
    assert!(eng.voices[0].trig_param_idx.is_some(), "the trig wire is resolved");
    assert!(eng.is_armable(0), "a trig-only (drum) voice is armable for live MIDI");
}

#[test]
fn gate_is_a_clean_union_of_extents() {
    // Touching events present one continuous gate (no one-frame dip at the
    // second onset); their re-strike rides the trig wire instead.
    let buf = render_cycle("tempo = 120bpm\nprocess g(gate) { out = gate }\n\"1 1\" -> g -> out\n", 128);
    let dips = buf[..48_000].iter().filter(|&&x| x < 0.5).count();
    assert_eq!(dips, 0, "the gate must stay high across touching events ({dips} low frames)");
}

#[test]
fn a_slide_glides_without_re_striking() {
    // Two patterns into one voice: the note pattern drives pitch + gate, the
    // trig pattern drives the impulses. `eb2` gets no trig, so it glides in
    // under one held gate — one attack, not two.
    let src = "tempo = 120bpm\n\
               process b(note, gate, trig) { out = trig }\n\
               \"c2 eb2\" -> b.note\n\
               \"1 ~\" -> b.trig\n\
               b -> out\n";
    let buf = render_cycle(src, 128);
    let highs = buf.iter().filter(|&&x| x > 0.5).count();
    assert_eq!(highs, 1, "a slid note carries no trig ({highs} impulses)");
}

#[test]
fn poly_fires_one_trig_per_slot_onset_including_a_steal() {
    // Poly derives both wires exactly as mono does: each slot's
    // trig is the rising edge of its own `[onset, off)` gate. Four onsets
    // over a two-slot pool means the third and fourth *steal* — and a steal
    // must re-strike, which a held gate could never express.
    let src = "tempo = 120bpm\n\
               process p(note, trig) voices 2 { out = trig }\n\
               \"c3 e3 g3 a3\" -> p\n\
               p -> out\n";
    let buf = render_cycle(src, 128);
    let highs = buf.iter().filter(|&&x| x > 0.5).count();
    assert_eq!(highs, 4, "one impulse per slot onset, steals included ({highs})");
    assert!(
        !buf.windows(2).any(|w| w[0] > 0.5 && w[1] > 0.5),
        "a poly trig is still one frame wide",
    );
}

/// Count impulse frames in one `step_block` of a trig-probe voice.
fn impulses(eng: &mut ArrangementEngine, frames: usize) -> usize {
    let mut buf = vec![0.0_f32; frames];
    eng.step_block(&mut buf);
    buf.iter().filter(|&&x| x > 0.5).count()
}

#[test]
fn armed_key_down_pulses_the_trig_of_a_drum_voice() {
    // A trig-only (drum) voice is armable, and a live key-down owns its
    // impulse wire: the trig pulse *is* the override.
    let src = "tempo = 120bpm\nprocess d(trig) { out = trig }\n\"~ ~ ~ ~\" -> d -> out\n";
    let m = compile_to_module(src).expect("compile");
    let mut eng = build_arrangement_from_module(&m, 48_000.0).expect("build");
    eng.arm(Some(0), false);
    assert_eq!(impulses(&mut eng, 4096), 0, "armed but idle over rests is silent");

    eng.note_on(60);
    assert_eq!(impulses(&mut eng, 4096), 1, "a key-down fires exactly one impulse");
    // Holding the key does not re-fire; a *second* key-down does. That is the
    // re-articulation a held gate alone cannot give.
    assert_eq!(impulses(&mut eng, 4096), 0, "a held key does not repeat its impulse");
    eng.note_on(64);
    assert_eq!(impulses(&mut eng, 4096), 1, "a repeated key-down re-articulates");
}

#[test]
fn arming_suppresses_the_patterns_trig_in_both_modes() {
    // The pattern's trig is muted exactly when its gate is — including
    // MIDI-only, where `armed_active` holds with no key down. Override with
    // no key held is *not* armed_active, so the pattern plays on untouched
    // (to the bit: `armed_but_idle_is_byte_identical_to_unarmed`).
    let src = "tempo = 120bpm\nprocess d(trig) { out = trig }\n\"1 1 1 1\" -> d -> out\n";
    let m = compile_to_module(src).expect("compile");

    let mut free = build_arrangement_from_module(&m, 48_000.0).expect("build");
    assert_eq!(impulses(&mut free, 96_000), 4, "unarmed: the pattern's four onsets");

    let mut override_idle = build_arrangement_from_module(&m, 48_000.0).expect("build");
    override_idle.arm(Some(0), false);
    assert_eq!(impulses(&mut override_idle, 96_000), 4, "override + no key: pattern plays");

    let mut midi_only = build_arrangement_from_module(&m, 48_000.0).expect("build");
    midi_only.arm(Some(0), true);
    assert_eq!(impulses(&mut midi_only, 96_000), 0, "MIDI-only mutes the pattern's trig");
}

#[test]
fn touching_onsets_retrigger_but_a_tie_does_not() {
    // Two touching events ("1 1") present one continuous gate but two trig
    // impulses, so an `adsr` re-strikes twice; a tie ("1 _", one elongated
    // event) carries a single onset and strikes once. The voice's output is
    // the envelope itself, so each attack is one upward 0.5-crossing of |out|.
    fn strikes(src: &str) -> usize {
        let arr = compile_to_module(src).expect("compile ok");
        let mut eng = build_arrangement_from_module(&arr, 48_000.0).expect("build ok");
        // 120bpm @ 48kHz ⇒ 96_000 samples/cycle; render exactly one cycle in
        // worklet-sized chunks (robust to any block-size assumption).
        let mut buf = vec![0.0_f32; 96_000];
        let mut off = 0;
        while off < buf.len() {
            let end = (off + 4096).min(buf.len());
            eng.step_block(&mut buf[off..end]);
            off = end;
        }
        let mut n = 0;
        let mut prev = 0.0_f32;
        for &x in &buf {
            let a = x.abs();
            if prev <= 0.5 && a > 0.5 {
                n += 1;
            }
            prev = a;
        }
        n
    }

    let two = strikes(
        "tempo = 120bpm\n\
         process blip(gate, trig) { out = adsr(1ms, 15ms, 0.0, 15ms, gate, trig) }\n\
         \"1 1\" -> blip\n\
         blip -> out\n",
    );
    let one = strikes(
        "tempo = 120bpm\n\
         process blip(gate, trig) { out = adsr(1ms, 15ms, 0.0, 15ms, gate, trig) }\n\
         \"1 _\" -> blip\n\
         blip -> out\n",
    );
    assert!(two >= 2, "\"1 1\" must re-strike per onset (got {two})");
    assert_eq!(one, 1, "\"1 _\" is a tie — a single strike (got {one})");
}

#[test]
fn armed_but_idle_is_byte_identical_to_unarmed() {
    // Arming a voice but holding no key must not perturb the render by a single
    // sample — the live override only engages while a key is down.
    let src = r#"
        tempo = 120bpm
        process bass(note, gate) {
            out = saw_naive(note) * ar(2ms, 200ms, gate)
        }
        "a3 c4 e4 g4" -> bass
        bass -> out
    "#;
    let arr = compile_to_module(src).expect("compile ok");

    let mut eng_ref = build_arrangement_from_module(&arr, 48_000.0).expect("build ok");
    let mut a = vec![0.0_f32; 8192];
    eng_ref.step_block(&mut a);

    let mut eng_arm = build_arrangement_from_module(&arr, 48_000.0).expect("build ok");
    eng_arm.arm(Some(0), false);
    let mut b = vec![0.0_f32; 8192];
    eng_arm.step_block(&mut b);

    assert_eq!(a, b, "arming with no key held must be byte-identical");
}

#[test]
fn armed_note_on_overrides_a_rest_pattern_and_sounds() {
    // The armed voice's pattern is all rests, so it is silent until played;
    // note_on forces the gate high and drives the pitch
    // (override while held).
    let src = r#"
        tempo = 120bpm
        process bass(note, gate) {
            out = saw_naive(note) * ar(2ms, 4000ms, gate)
        }
        "~ ~ ~ ~" -> bass
        bass -> out
    "#;
    let arr = compile_to_module(src).expect("compile ok");
    let mut eng = build_arrangement_from_module(&arr, 48_000.0).expect("build ok");
    eng.arm(Some(0), false);

    // Armed but idle over a rest pattern: silent.
    let mut idle = vec![0.0_f32; 4096];
    eng.step_block(&mut idle);
    assert!(peak(&idle) < 1e-4, "armed-but-idle over rests is silent, peak {}", peak(&idle));

    // Press A4: the override sounds it.
    eng.note_on(69);
    let mut played = vec![0.0_f32; 4096];
    eng.step_block(&mut played);
    assert!(
        peak(&played) > 0.01,
        "armed + note_on must sound over a rest pattern, peak {}",
        peak(&played)
    );
}

#[test]
fn armed_midi_only_mutes_the_pattern_until_played() {
    // MIDI-only mode: arming a *sounding* patterned voice
    // silences its pattern entirely — unlike override, where the pattern
    // keeps playing until a key preempts it. A held key then plays live.
    let src = r#"
        tempo = 120bpm
        process bass(note, gate) {
            out = saw_naive(note) * ar(2ms, 200ms, gate)
        }
        "a3 c4 e4 g4" -> bass
        bass -> out
    "#;
    let arr = compile_to_module(src).expect("compile ok");

    // Override mode, idle: the pattern plays (the contrast).
    let mut over = build_arrangement_from_module(&arr, 48_000.0).expect("build ok");
    over.arm(Some(0), false);
    let mut a = vec![0.0_f32; 4096];
    over.step_block(&mut a);
    assert!(peak(&a) > 0.01, "override + idle still plays the pattern, peak {}", peak(&a));

    // MIDI-only mode, idle: silent — the pattern is muted.
    let mut only = build_arrangement_from_module(&arr, 48_000.0).expect("build ok");
    only.arm(Some(0), true);
    let mut b = vec![0.0_f32; 4096];
    only.step_block(&mut b);
    assert!(peak(&b) < 1e-4, "MIDI-only + idle mutes the pattern, peak {}", peak(&b));

    // A held key sounds live even in MIDI-only.
    only.note_on(69);
    let mut c = vec![0.0_f32; 4096];
    only.step_block(&mut c);
    assert!(peak(&c) > 0.01, "MIDI-only + note_on sounds, peak {}", peak(&c));
}

#[test]
fn rearming_the_same_voice_keeps_held_notes_sounding() {
    // The page arms the voice again after every swap, right after
    // `apply_migration` carried the held
    // keys + live pool slots. Same voice + same mode must be a no-op: a
    // real re-arm releases those slots and clears `held`, cutting the very
    // note the migration kept alive and deadening the still-pressed key.
    let src = r#"
        tempo = 120bpm
        process bass(note, gate) {
            out = saw_naive(note) * ar(2ms, 4000ms, gate)
        }
        "~ ~ ~ ~" -> bass
        bass -> out
    "#;
    let arr = compile_to_module(src).expect("compile ok");

    // Control: arm, hold A4, render two spans back-to-back.
    let mut ctrl = build_arrangement_from_module(&arr, 48_000.0).expect("build ok");
    ctrl.arm(Some(0), false);
    ctrl.note_on(69);
    let (mut a1, mut a2) = (vec![0.0_f32; 4096], vec![0.0_f32; 4096]);
    ctrl.step_block(&mut a1);
    ctrl.step_block(&mut a2);

    // Same sequence with the redundant re-assert between the spans.
    let mut rearm = build_arrangement_from_module(&arr, 48_000.0).expect("build ok");
    rearm.arm(Some(0), false);
    rearm.note_on(69);
    let (mut b1, mut b2) = (vec![0.0_f32; 4096], vec![0.0_f32; 4096]);
    rearm.step_block(&mut b1);
    rearm.arm(Some(0), false); // the post-swap re-assert
    rearm.step_block(&mut b2);

    assert_eq!(a1, b1, "pre-re-arm spans must agree");
    assert_eq!(a2, b2, "re-asserting the current arm must not perturb the held note");
    assert!(peak(&b2) > 0.01, "held note still sounds after re-arm, peak {}", peak(&b2));
}

#[test]
fn armed_poly_voice_plays_and_releases_a_live_chord() {
    // A `voices 4` synth over a rest pattern: silent until played. Three live
    // keys allocate three pool slots and sound; releasing them all gates the
    // notes off and the pool reclaims every slot (poly override).
    let src = r#"
        tempo = 120bpm
        process pad(note, gate) voices 4 {
            out = saw_naive(note) * ar(2ms, 300ms, gate)
        }
        "~ ~ ~ ~" -> pad
        pad -> out
    "#;
    let arr = compile_to_module(src).expect("compile ok");
    let mut eng = build_arrangement_from_module(&arr, 48_000.0).expect("build ok");
    eng.arm(Some(0), false);

    let busy =
        |e: &ArrangementEngine| e.voices[0].poly.as_ref().unwrap().pool.busy_indices().count();

    // Idle over rests: nothing allocated, silent.
    let mut idle = vec![0.0_f32; 2048];
    eng.step_block(&mut idle);
    assert_eq!(busy(&eng), 0, "armed poly idle allocates nothing");
    assert!(peak(&idle) < 1e-4, "armed poly idle is silent");

    // Play a 3-key chord: three slots allocate and it sounds.
    eng.note_on(60);
    eng.note_on(64);
    eng.note_on(67);
    let mut chord = vec![0.0_f32; 2048];
    eng.step_block(&mut chord);
    assert_eq!(busy(&eng), 3, "a 3-key live chord allocates 3 voices");
    assert!(peak(&chord) > 0.01, "live chord sounds, peak {}", peak(&chord));

    // Release all keys, then step ~1 s in 128-sample blocks: the gates drop
    // and, past the release tail, every slot returns to the pool.
    eng.all_notes_off();
    let mut blk = vec![0.0_f32; 128];
    for _ in 0..400 {
        eng.step_block(&mut blk);
    }
    assert_eq!(busy(&eng), 0, "released chord frees every slot");
}

#[test]
fn chord_triggers_one_voice_per_note() {
    // A 3-note chord (`Cmaj` voiced) routed to a `voices 4` process
    // allocates 3 pool voices (docs/DESIGN.md §3.4) and produces sound. The pool has headroom
    // (4 > 3), so nothing is stolen.
    let src = r#"
        tempo = 120bpm
        process pad(note, gate) voices 4 {
            out = saw_naive(note) * ar(2ms, 800ms, gate)
        }
        "Cmaj" |> voicing -> pad
        pad -> out
    "#;
    let arr = compile_to_module(src).expect("compile ok");
    let mut eng = build_arrangement_from_module(&arr, 48_000.0).expect("build ok");
    let mut buf = vec![0.0_f32; 256];
    eng.step_block(&mut buf);
    let busy = eng.voices[0]
        .poly
        .as_ref()
        .expect("pad is polyphonic")
        .pool
        .busy_indices()
        .count();
    assert_eq!(busy, 3, "a 3-note chord allocates 3 voices");
    let peak = buf.iter().fold(0.0_f32, |a, b| a.max(b.abs()));
    assert!(peak > 0.001, "poly chord should sound, peak {peak}");
}

#[test]
fn poly_active_span_sustains_across_the_note() {
    // A sounding step is reported for the whole note, not only in the block
    // it starts in.
    let src = r#"
        tempo = 120bpm
        process pad(note, gate) voices 4 {
            out = saw_naive(note) * ar(2ms, 800ms, gate)
        }
        "330 ~ ~ ~" -> pad
        pad -> out
    "#;
    let arr = compile_to_module(src).expect("compile ok");
    let mut eng = build_arrangement_from_module(&arr, 48_000.0).expect("build ok");

    // Onset block (cycle 0): the "330" atom is sounding.
    let mut buf = vec![0.0_f32; 128];
    eng.step_block(&mut buf);
    assert_eq!(active_atoms(&eng, src), ["330"], "active at the note onset");

    // Advance ~1/8 cycle (6_000 samples @ 120 bpm / 48 kHz) — far past the
    // onset block but still inside the held note ([0, 1/4) = 24_000
    // samples): the span sustains, not just the onset block.
    let mut adv = vec![0.0_f32; 6_000];
    eng.step_block(&mut adv);
    assert_eq!(active_atoms(&eng, src), ["330"], "span must SUSTAIN mid-note");
}

#[test]
fn combinator_route_highlights() {
    // A `|> voicing` route (a combinator tree, no bare-`Mini` base)
    // highlights, because atoms carry *absolute* spans stamped from the
    // quote's own offset.
    // A chord-name's voiced tones all share its one token, so it lights once.
    let src = r#"
        tempo = 120bpm
        process pad(note, gate) voices 4 {
            out = saw_naive(note) * ar(2ms, 800ms, gate)
        }
        "Cmaj" |> voicing -> pad
        pad -> out
    "#;
    let arr = compile_to_module(src).expect("compile ok");
    let mut eng = build_arrangement_from_module(&arr, 48_000.0).expect("build ok");
    let mut buf = vec![0.0_f32; 128];
    eng.step_block(&mut buf);
    assert_eq!(
        active_atoms(&eng, src),
        ["Cmaj"],
        "the combinator-routed chord-name token must light"
    );
}

#[test]
fn n_route_lights_chord_and_index_together() {
    // `|> n(...)` over a chord: the index step lights per hit AND
    // the chord token lights *continuously* (the chord the notes are drawn
    // from), advancing with the `<...>` alternation.
    let src = r#"
        tempo = 120bpm
        process bass(note, gate) {
            out = saw_naive(note) * ar(2ms, 200ms, gate)
        }
        "<Bbm9 Fm9>" |> n("0 ~ 0 ~") -> bass
        bass -> out
    "#;
    let arr = compile_to_module(src).expect("compile ok");
    let mut eng = build_arrangement_from_module(&arr, 48_000.0).expect("build ok");

    // Cycle 0 onset: index "0" and chord "Bbm9" both light.
    let mut buf = vec![0.0_f32; 128];
    eng.step_block(&mut buf);
    let a0 = active_atoms(&eng, src);
    assert!(a0.contains(&"Bbm9"), "active chord lights at onset: {a0:?}");
    assert!(a0.contains(&"0"), "index step lights at onset: {a0:?}");

    // Mid-cycle, off an index onset: the chord still lights (continuous),
    // proving it is a context track, not tied to a note onset.
    let mut adv = vec![0.0_f32; 6_000];
    eng.step_block(&mut adv);
    assert!(
        active_atoms(&eng, src).contains(&"Bbm9"),
        "chord sustains continuously across the cycle"
    );

    // Cycle 1 (1 cycle = 96_000 samples @ 120 bpm / 48 kHz): alternation → "Fm9".
    let mut rest = vec![0.0_f32; 96_000 - 128 - 6_000];
    eng.step_block(&mut rest);
    let mut c1 = vec![0.0_f32; 128];
    eng.step_block(&mut c1);
    let a1 = active_atoms(&eng, src);
    assert!(a1.contains(&"Fm9"), "cycle 1 lights the next chord: {a1:?}");
    assert!(!a1.contains(&"Bbm9"), "cycle 0's chord is no longer lit: {a1:?}");
}

#[test]
fn param_route_lights_the_live_value_atom() {
    // A value-pattern → param route lights its current atom (which of the
    // `<...>` values is driving the param this cycle), continuously per cycle.
    let src = r#"
        tempo = 120bpm
        process hat(gate) {
            tone = param.log(2000Hz, 16000Hz) 8000Hz
            out = saw_naive(tone) * ar(1ms, 30ms, gate)
        }
        "1 ~ 1 ~" -> hat
        "<8000 11000 9000 12000>" -> hat.tone
        hat -> out
    "#;
    let arr = compile_to_module(src).expect("compile ok");
    let mut eng = build_arrangement_from_module(&arr, 48_000.0).expect("build ok");

    // Cycle 0: the first slowcat value, "8000", drives the param and lights.
    let mut buf = vec![0.0_f32; 128];
    eng.step_block(&mut buf);
    assert!(active_atoms(&eng, src).contains(&"8000"), "cycle 0 value lights");

    // Cycle 1: alternation advances to "11000".
    let mut rest = vec![0.0_f32; 96_000 - 128];
    eng.step_block(&mut rest);
    let mut c1 = vec![0.0_f32; 128];
    eng.step_block(&mut c1);
    assert!(active_atoms(&eng, src).contains(&"11000"), "cycle 1 value lights");
}

#[test]
fn active_spans_collect_every_sounding_voice() {
    // The tap is flat across voices: two voices striking together both light,
    // and the spans index each voice's own quote.
    let src = r#"
        tempo = 120bpm
        process kick = drums.kick { freq = 55Hz; decay = 50ms; drive = 1.4; level = 0.32 }
        process bass(note, gate){ out = saw_naive(note) * ar(2ms, 200ms, gate) }
        "1 ~ ~ ~"  -> kick
        "a1 ~ ~ ~" -> bass
        kick -> out
        bass -> out
    "#;
    let arr = compile_to_module(src).expect("compile ok");
    let mut eng = build_arrangement_from_module(&arr, 48_000.0).expect("build ok");
    let mut buf = vec![0.0_f32; 128];
    eng.step_block(&mut buf);
    let mut atoms = active_atoms(&eng, src);
    atoms.sort_unstable();
    assert_eq!(atoms, ["1", "a1"], "both voices striking at cycle 0 light");
}

#[test]
fn bounded_pool_steals_when_chord_exceeds_voices() {
    // The same 3-note chord into a `voices 2` pool: the pool is bounded, so
    // the third onset steals (oldest first) — exactly 2 voices stay busy.
    // The musical artefact (a stolen note) is the player's `voices` knob.
    let src = r#"
        tempo = 120bpm
        process pad(note, gate) voices 2 {
            out = saw_naive(note) * ar(2ms, 800ms, gate)
        }
        "Cmaj" |> voicing -> pad
        pad -> out
    "#;
    let arr = compile_to_module(src).expect("compile ok");
    let mut eng = build_arrangement_from_module(&arr, 48_000.0).expect("build ok");
    let mut buf = vec![0.0_f32; 256];
    eng.step_block(&mut buf);
    let busy = eng.voices[0].poly.as_ref().unwrap().pool.busy_indices().count();
    assert_eq!(busy, 2, "a bounded pool of 2 holds 2 of the 3 chord notes");
}

#[test]
fn poly_voice_frees_after_release() {
    // A single short note into a poly pool: the slot allocates, then frees
    // once the note's gate drops and its release rings out below the
    // silence floor (the pool reclaims — §3.4). At 120 bpm a cycle is 2 s,
    // so `"330 ~ ~ ~"` is a 0.5 s note with a 30 ms release; 200 blocks of
    // 256 samples is about 1.07 s.
    let src = r#"
        tempo = 120bpm
        process pad(note, gate) voices 4 {
            out = saw_naive(note) * ar(2ms, 30ms, gate)
        }
        "330 ~ ~ ~" -> pad
        pad -> out
    "#;
    let arr = compile_to_module(src).expect("compile ok");
    let mut eng = build_arrangement_from_module(&arr, 48_000.0).expect("build ok");
    let mut buf = vec![0.0_f32; 256];
    // One note fires at cycle 0; by the end of the first quarter (well past
    // its 30 ms release) the slot should have freed back to the pool.
    let mut max_busy = 0usize;
    for _ in 0..200 {
        eng.step_block(&mut buf);
        max_busy = max_busy.max(eng.voices[0].poly.as_ref().unwrap().pool.busy_indices().count());
    }
    let busy_now = eng.voices[0].poly.as_ref().unwrap().pool.busy_indices().count();
    assert!(max_busy >= 1, "the note allocated a voice at some point");
    assert_eq!(busy_now, 0, "the rung-out voice returned to the pool");
}

/// How long a voice has been silent frees it, and decides whether a knob that a pattern steps on the
/// next strike jumps or glides. It is held here against the render, a sample at a time: two loud samples in
/// one run, a last loud one on either side (both sides loud in one run, the left last), and the count from
/// where the gate shuts.
#[test]
fn how_long_a_voice_has_been_silent_is_known_to_the_sample() {
    let src = "tempo = 120bpm\n\
        process d(trig) voices 2 { out = (trig + @691(trig), @680(trig) + @690(trig)) }\n\
        \"1 ~ ~ ~\" -> d\n\
        d -> out\n";
    let (off, hold) = (24_000, 2_400);
    for chunk in [1, 37, 48, 128] {
        let mut eng = build_arrangement_from_module(&compile_to_module(src).unwrap(), 48_000.0).unwrap();
        let (mut n, mut quiet) = (0, 0);
        while n < off + hold + 300 {
            let mut buf = vec![0.0_f32; 2 * chunk];
            eng.step_block(&mut buf);
            for frame in buf.chunks(2) {
                quiet = if n == off { 0 } else { quiet };
                quiet = if frame.iter().any(|x| x.abs() >= SILENCE_FLOOR) { 0 } else { quiet + 1 };
                n += 1;
            }
            let slot = eng.voices[0].poly.as_ref().unwrap().pool.slot(0);
            assert_eq!(slot.busy, n < off + hold, "after {n} samples in blocks of {chunk}");
            assert!(!slot.busy || slot.quiet == quiet, "{} silent, not {quiet}, after {n} samples in blocks of {chunk}", slot.quiet);
        }
    }
}

/// What a source does over two seconds: which slots are busy after every 32
/// samples, each with its onset, and the audio.
fn slots_and_audio(src: &str) -> (Vec<Vec<(usize, u64)>>, Vec<f32>) {
    let mut eng = build_arrangement_from_module(&compile_to_module(src).unwrap(), 48_000.0).unwrap();
    let mut audio = vec![0.0; 96_000 * eng.output_arity()];
    let step = 32 * eng.output_arity();
    let held = audio.chunks_mut(step).map(|buf| {
        eng.step_block(buf);
        let pool = &eng.voices[0].poly.as_ref().unwrap().pool;
        pool.busy_indices().map(|i| (i, pool.slot(i).onset_n)).collect()
    });
    (held.collect(), audio)
}

#[test]
fn a_closed_mask_does_not_cut_a_ringing_tail() {
    let play = |voices: &str| {
        slots_and_audio(&format!(
            "tempo = 120bpm\nprocess v(note, gate, trig) {voices} {{ out = sine(note) * adsr(1ms, 10ms, 1.0, 3s, gate, trig) * 0.3 }}\n\
             \"[a3 ~ ~ ~]\" -> v\nv * \"[1 1 0 1]\" -> out"
        ))
        .1
    };
    let (mono, poly) = (play("voices 1"), play("voices 2"));
    assert!(peak(&mono[72_000..]) > 0.03, "the tail is heard when the mask opens");
    assert!(poly == mono, "voices 2: {} where voices 1 has {}", peak(&poly[72_000..]), peak(&mono[72_000..]));
}

/// The slot is what a note is heard on: its oscillators stand where that
/// slot's last note left them.
#[test]
fn a_mask_or_a_pan_never_changes_which_slot_a_note_takes() {
    let held = |mix: &str| {
        slots_and_audio(&format!(
            "tempo = 120bpm\nprocess v(note, gate, trig) voices 3 {{ out = sine(note) * adsr(1ms, 10ms, 1.0, 200ms, gate, trig) * 0.3 }}\n\
             \"[a3 ~ c4 e4 ~ ~ ~ ~]*2\" -> v\n{mix} -> out"
        ))
        .0
    };
    let plain = held("v");
    // Slots free in time, behind a mask that stays shut too.
    assert!(plain.iter().any(|h| h.len() > 1) && plain.last().unwrap().is_empty(), "{:?}", plain.last());
    for mix in ["v |> pan(0.1)", "v |> pan(0.6)", "v * \"1 0 1 0\"", "v * \"1 0 0 0\"", "v * 0.05"] {
        let at = held(mix).iter().zip(&plain).position(|(a, b)| a != b);
        assert_eq!(at.map(|i| i * 32), None, "`{mix}` holds other slots from this sample on");
    }
}

#[cfg(feature = "hot-swap")]
#[test]
fn hot_swap_retimes_a_carried_poly_gate_to_the_new_tempo() {
    // A carried note's gate closes at its place in the cycle, at the new tempo
    // (docs/DESIGN.md §13 P4). A long-release note is swapped mid-sound to a
    // source differing ONLY in `tempo`; the carried gate must follow the tempo.
    let mk = |bpm: u32| {
        format!(
            "tempo = {bpm}bpm\n\
             process pad(note, gate) voices 4 {{\n\
             out = saw_naive(note) * ar(2ms, 4000ms, gate)\n\
             }}\n\
             \"c4 ~ ~ ~\" -> pad\n\
             pad -> out\n"
        )
    };
    let old_mod = compile_to_module(&mk(120)).expect("compile old");
    let new_mod = compile_to_module(&mk(60)).expect("compile new"); // tempo halved

    // Render one block so the c4 onset (cycle 0) allocates a pool slot; its
    // 4 s release keeps it busy well past the block.
    let mut old = build_arrangement_from_module(&old_mod, 48_000.0).expect("build old");
    let mut buf = vec![0.0_f32; 512];
    old.step_block(&mut buf);
    let slot_i = old.voices[0]
        .poly
        .as_ref()
        .unwrap()
        .pool
        .busy_indices()
        .next()
        .expect("c4 onset allocated a slot");
    let off_cy = old.voices[0].poly.as_ref().unwrap().pool.slot(slot_i).off;
    let old_off_n = old.voices[0].poly.as_ref().unwrap().pool.slot(slot_i).off_n;

    // In the order a host swaps: build successor, restore transport at
    // build, plan, then commit-time apply_migration.
    let mut new = build_arrangement_from_module(&new_mod, 48_000.0).expect("build new");
    new.restore_transport(old.transport_snapshot());
    let plan = new.plan_migration(&old);
    new.apply_migration(&mut old, &plan);

    let s = *new.voices[0].poly.as_ref().unwrap().pool.slot(slot_i);
    assert!(s.busy, "the held slot carried across the swap");
    // The cycle-space record is untouched; the sample cache follows the tempo.
    let want = (off_cy * new.samples_per_cycle()).floor() as u64;
    assert_eq!(s.off_n, want, "carried gate closes at the new-tempo sample");
    assert!(
        s.off_n > old_off_n,
        "halving the tempo lengthens the carried tail (was {old_off_n}, now {})",
        s.off_n
    );
    assert!(!s.strike, "a carried span owes no trig (P4)");
    assert!(s.onset_n <= new.sample_n, "onset clamped so a sounding slot never flips dormant");
}

#[test]
fn mono_voice_broadcasts_into_a_stereo_master() {
    // A stereo voice (L=0.3, R=0.7) + a mono voice (0.5) → a 2-channel
    // master: the mono voice broadcasts into both channels, the stereo
    // voice maps channel-wise. L = 0.3 + 0.5, R = 0.7 + 0.5 (docs/DESIGN.md
    // §3.5).
    let src = r#"
        process wide() -> (audio, audio) { out = (0.3, 0.7) }
        process mid() { out = 0.5 }
        wide -> out
        mid -> out
    "#;
    let arr = compile_to_module(src).expect("compile ok");
    let mut eng = build_arrangement_from_module(&arr, 48_000.0).expect("build ok");
    assert_eq!(eng.output_arity(), 2, "master lifts to stereo");
    let mut buf = vec![0.0_f32; 8]; // 4 stereo frames
    eng.step_block(&mut buf);
    // Frame 0: L = buf[0], R = buf[1].
    assert!((buf[0] - 0.8).abs() < 1e-5, "L = 0.3+0.5, got {}", buf[0]);
    assert!((buf[1] - 1.2).abs() < 1e-5, "R = 0.7+0.5, got {}", buf[1]);
}

#[test]
fn pan_route_places_a_mono_voice_in_the_stereo_field() {
    // `l |> pan(-1) -> out` hard-pans a mono voice left: the master lifts
    // to stereo (pan needs two channels) and the voice lands only in L
    // (docs/DESIGN.md §3.5). `r |> pan(1)` lands only in R.
    let src = r#"
        process l() { out = 0.5 }
        process r() { out = 0.5 }
        l |> pan(-1) -> out
        r |> pan(1)  -> out
    "#;
    let arr = compile_to_module(src).expect("compile ok");
    let mut eng = build_arrangement_from_module(&arr, 48_000.0).expect("build ok");
    assert_eq!(eng.output_arity(), 2, "a pan lifts the master to stereo");
    let mut buf = vec![0.0_f32; 8];
    eng.step_block(&mut buf);
    // Frame 0: L = buf[0], R = buf[1]. `l` (hard-left) contributes 0.5 to L,
    // 0 to R; `r` (hard-right) contributes 0 to L, 0.5 to R.
    assert!((buf[0] - 0.5).abs() < 1e-4, "L = l only, got {}", buf[0]);
    assert!((buf[1] - 0.5).abs() < 1e-4, "R = r only, got {}", buf[1]);
    // Each voice is silent in the opposite channel: a centred (broadcast)
    // mix would have put 0.5 from *both* into *each* channel (→ 1.0).
    assert!(buf[0] < 0.9 && buf[1] < 0.9, "voices are placed, not broadcast");
}

#[test]
fn all_mono_arrangement_master_stays_mono() {
    // Two mono voices → master arity 1.
    let src = r#"
        process a() { out = 0.2 }
        process b() { out = 0.1 }
        a -> out
        b -> out
    "#;
    let arr = compile_to_module(src).expect("compile ok");
    let eng = build_arrangement_from_module(&arr, 48_000.0).expect("build ok");
    assert_eq!(eng.output_arity(), 1, "all-mono master stays mono");
}

#[test]
fn inter_voice_routing_feeds_audio_input() {
    // `src -> fx` wires src's audio output into fx's `in` port (docs/DESIGN.md
    // §3); `fx -> out` sends fx to the master. src has no send to
    // `out`, so the master is fx alone.
    let src = r#"
        process src() { out = 0.5 }
        process fx(in: audio) { out = in * 2.0 }
        src -> fx
        fx  -> out
    "#;
    let arr = compile_to_module(src).expect("compile");
    let mut eng = build_arrangement_from_module(&arr, 48_000.0).expect("build");
    let mut buf = vec![0.0_f32; 8];
    eng.step_block(&mut buf);
    // fx = src(0.5) * 2 = 1.0; src send-only, so master = fx only.
    assert!(
        (buf[0] - 1.0).abs() < 1e-5,
        "fx = src*2 = 1.0 (src must not also reach master), got {}",
        buf[0]
    );
}

#[test]
fn inter_voice_fan_in_sums_into_one_port() {
    // Two sources into one audio input port sum (fan-in §3, signals SUM).
    let src = r#"
        process a() { out = 0.2 }
        process b() { out = 0.3 }
        process fx(in: audio) { out = in }
        a  -> fx
        b  -> fx
        fx -> out
    "#;
    let arr = compile_to_module(src).expect("compile");
    let mut eng = build_arrangement_from_module(&arr, 48_000.0).expect("build");
    let mut buf = vec![0.0_f32; 8];
    eng.step_block(&mut buf);
    assert!((buf[0] - 0.5).abs() < 1e-5, "fan-in sums 0.2+0.3 = 0.5, got {}", buf[0]);
}

#[test]
fn sidechain_ducks_target_via_env_follow() {
    // `key -> duckee.sc`: key's audio feeds duckee's `sc` audio-input port;
    // the body ducks by `env_follow` (docs/DESIGN.md §6 sidechain). With the
    // sidechain wired the follower tracks key's level and pulls duckee's
    // output down — the headline interconnection Tidal can't express.
    let src = r#"
        process key() { out = 0.9 }
        process duckee(sc: audio) {
            out = 0.8 * (1.0 - env_follow(sc, 1ms))
        }
        key    -> duckee.sc
        duckee -> out
    "#;
    let arr = compile_to_module(src).expect("compile");
    let mut eng = build_arrangement_from_module(&arr, 48_000.0).expect("build");
    let mut buf = vec![0.0_f32; 256];
    // Let the follower settle to key's level (~0.9) over ~1 s.
    for _ in 0..200 {
        eng.step_block(&mut buf);
    }
    let peak = buf.iter().fold(0.0_f32, |a, b| a.max(b.abs()));
    // env_follow(0.9) → ~0.9, so out → 0.8·(1−0.9) ≈ 0.08, far below the
    // un-ducked 0.8.
    assert!(peak < 0.2, "sidechain should duck duckee well below 0.8, got {peak}");

    // Control: with no sidechain feed, the follower sees silence and the
    // target plays at full level — proves the dip above is the routing.
    let unducked = r#"
        process duckee(sc: audio) {
            out = 0.8 * (1.0 - env_follow(sc, 1ms))
        }
        live -> duckee -> out
    "#;
    let arr2 = compile_to_module(unducked).expect("compile");
    let mut eng2 = build_arrangement_from_module(&arr2, 48_000.0).expect("build");
    for _ in 0..200 {
        eng2.step_block(&mut buf);
    }
    let peak2 = buf.iter().fold(0.0_f32, |a, b| a.max(b.abs()));
    assert!(peak2 > 0.7, "un-fed duckee plays at full level, got {peak2}");
}

#[test]
fn inter_voice_cycle_is_rejected() {
    // An audio cycle across voices has no topological order (use
    // body-local `feedback` for recursion). The compiler refuses it at the
    // send that closes it; the engine keeps its own check for a module
    // built some other way, exercised here by adding the closing send to
    // a module that compiled without it.
    let src = r#"
        process a(in: audio) { out = in }
        process b(in: audio) { out = in }
        a -> b
        b -> a
        b -> out
    "#;
    let errs = compile_to_module(src).expect_err("the loop must not compile");
    assert!(errs.iter().any(|e| e.message.contains("closes a loop")), "{:?}", errs.iter().map(|e| &e.message).collect::<Vec<_>>());
    let open = compile_to_module("process a(in: audio) { out = in }\nprocess b(in: audio) { out = in }\nlive -> a\na -> b\nb -> out\n").expect("compile");
    use fugue_module::module::{Carry, RouteSource, RouteTarget, ScheduleNode};
    let mut looped = open.clone();
    let schedule = looped.schedule.as_mut().expect("schedule");
    let ScheduleNode::Route { source: RouteSource::Process { process: a_item, .. }, target: RouteTarget::Input { process: b_item, port, port_idx, .. } } = schedule
        .bindings
        .iter()
        .map(|b| b.node.clone())
        .find(|n| matches!(n, ScheduleNode::Route { source: RouteSource::Process { .. }, target: RouteTarget::Input { .. } }))
        .expect("the a -> b send")
    else {
        unreachable!("matched above")
    };
    let target = RouteTarget::Input { process: a_item, name: "a".into(), port, port_idx };
    let source = RouteSource::Process { process: b_item, name: "b".into(), carry: Carry { gain: 1.0, mask: None, pan: None } };
    let mut b_to_a = schedule.bindings[0].clone();
    b_to_a.identity.target = target.clone();
    b_to_a.node = ScheduleNode::Route { source, target };
    schedule.bindings.push(b_to_a);
    assert!(build_arrangement_from_module(&open, 48_000.0).is_ok());
    assert!(
        build_arrangement_from_module(&looped, 48_000.0).is_err(),
        "inter-voice audio cycle must be rejected"
    );
}

#[test]
fn a_process_sent_nowhere_is_not_heard() {
    // `fx` hears nothing and is sent nowhere; nor is `b`, which would count.
    let unheard = "process fx(in: (audio, audio)) { out = in[0] + in[1] }\nprocess b { feedback n = n + 1.0\n out = n }\n";
    let play = |src: &str| {
        let module = compile_to_module(src).expect("compile");
        let mut eng = build_arrangement_from_module(&module, 48_000.0).expect("build");
        let mut buf = vec![9.0_f32; 300 * eng.output_arity()];
        eng.step_block(&mut buf);
        (buf, eng.manifest().heard, eng.tap().to_vec())
    };
    let a = "process a { out = 0.25 }\na -> out\n";
    let (alone, heard, _) = play(a);
    assert!(heard && alone.iter().all(|&s| s == 0.25));
    assert_eq!(play(&format!("{unheard}{a}")).0, alone);
    let (silent, heard, tap) = play(unheard);
    assert!(!heard && silent.iter().all(|&s| s == 0.0), "{silent:?}");
    assert!(tap[4..].iter().all(|&x| x == 0.0), "`b` did not run: its peak would be its count: {tap:?}");
}

/// The samples each process has been stepped, by name, and those of each signal that turns
/// a knob, after 300 samples of `src`.
fn stepped(src: &str, set: impl Fn(&mut ArrangementEngine)) -> (Vec<(String, u64)>, Vec<u64>, Vec<f32>) {
    let mut eng = build_arrangement_from_module(&compile_to_module(src).expect("compile"), 48_000.0).expect("build");
    set(&mut eng);
    let mut buf = vec![0.0_f32; 300 * eng.output_arity()];
    eng.step_block(&mut buf);
    let voices = eng.voices.iter().map(|v| (v.name.clone(), v.engines[0].sample_n)).collect();
    (voices, eng.signal_mods.iter().map(|m| m.engine.sample_n).collect(), buf)
}

/// What reaches `out` by any road runs, and nothing else does; and what does not run
/// changes no sample of what is heard.
#[test]
fn only_what_is_heard_is_stepped() {
    let heard = "process a(note, gate) { k = param.lin(0, 1) 0.5\n out = saw(note) * gate * k }\n\
        process key { out = sine(3Hz) }\nprocess duck(in: audio, by: audio) { out = in * by }\nprocess fx(in: audio) { out = in |> delay(1ms) }\n\
        \"c3 e3\" -> a\n0.5 + sine(2Hz) * 0.1 -> a.k\na -> duck.in\nkey -> duck.by\nduck -> fx\nfx |> pan(0.3) -> out\n";
    // Played, with a knob a signal turns; one that hears what is heard; and a chain that ends in the air.
    let unheard = "process b = a { }\n\"g3\" -> b\n0.5 + sine(5Hz) * 0.1 -> b.k\n\
        process tap(in: audio) { out = in * 2 }\na -> tap\nprocess end(in: audio) { out = in }\ntap -> end\nb -> end\n";
    let (alone, _, want) = stepped(heard, |_| ());
    assert!(alone.iter().all(|v| v.1 == 300), "{alone:?}");
    for src in [format!("{heard}{unheard}"), format!("{unheard}{heard}")] {
        let (voices, signals, got) = stepped(&src, |_| ());
        for (name, n) in voices {
            let want = if ["b", "tap", "end"].contains(&&*name) { 0 } else { 300 };
            assert_eq!(n, want, "`{name}`");
        }
        assert_eq!(signals.iter().sum::<u64>(), 300, "of the two signals, `a.k`'s: {signals:?}");
        assert!(want.iter().any(|x| x.abs() > 0.01));
        assert_eq!(got.iter().map(|x| x.to_bits()).collect::<Vec<_>>(), want.iter().map(|x| x.to_bits()).collect::<Vec<_>>());
    }
}

/// The engine goes by the mark alone: a module that carries none, as one built by hand,
/// has every process stepped, sent or not.
#[test]
fn a_module_with_no_marks_is_stepped_whole() {
    let mut module = compile_to_module("process a { out = saw(110Hz) }\nprocess b { out = saw(220Hz) }\na -> out\n").expect("compile");
    let stepped = |module: &fugue_module::Module| {
        let mut eng = build_arrangement_from_module(module, 48_000.0).expect("build");
        eng.step_block(&mut vec![0.0_f32; 300 * eng.output_arity()]);
        eng.voices.iter().map(|v| v.engines[0].sample_n).collect::<Vec<_>>()
    };
    assert_eq!(stepped(&module), [300, 0]);
    module.exports.processes.iter_mut().for_each(|p| p.unheard = false);
    assert_eq!(stepped(&module), [300, 300]);
}

/// A mute, a solo elsewhere, a fader at 0 and a send's `* 0` are not the end of a road.
#[test]
fn what_is_muted_runs_on() {
    let src = "process a { out = saw(110Hz) }\nprocess b { out = saw(220Hz) }\na * 0 -> out\nb * \"0\" -> out\n";
    let sets: [fn(&mut ArrangementEngine); 4] =
        [|_| (), |e| e.set_voice_mute(0, true), |e| e.set_voice_solo(1, true), |e| e.set_voice_gain(0, 0.0)];
    for set in sets {
        assert_eq!(stepped(src, set).0, [("a".to_string(), 300), ("b".to_string(), 300)]);
    }
}

#[test]
fn mask_gates_a_voice_at_the_master_edge() {
    // `v * gate -> out` (docs/DESIGN.md §6): the pattern gates the voice's
    // master contribution. `gate = "1 0"` passes the first half-cycle and
    // mutes the second. A named pattern binding works the same.
    let src = r#"
        tempo = 120bpm
        gate = "1 0"
        process v() { out = 0.8 }
        v * gate -> out
    "#;
    let arr = compile_to_module(src).expect("compile");
    let mut eng = build_arrangement_from_module(&arr, 48_000.0).expect("build");
    // At 120 bpm a cycle is 2 s. Render 0.2 s, inside the
    // "1" step → audible; then advance into the "0" step → muted.
    let mut buf = vec![0.0_f32; 9600]; // 0.2 s
    eng.step_block(&mut buf);
    let on = buf.iter().fold(0.0_f32, |a, b| a.max(b.abs()));
    assert!((on - 0.8).abs() < 1e-3, "mask `1` step passes the voice, got {on}");
    // Jump to ~1.2 s (cycle 0.6, the `0` step).
    let mut adv = vec![0.0_f32; 48_000];
    eng.step_block(&mut adv);
    let mut buf2 = vec![0.0_f32; 4096];
    eng.step_block(&mut buf2);
    let off = buf2.iter().fold(0.0_f32, |a, b| a.max(b.abs()));
    assert!(off < 1e-4, "mask `0` step mutes the voice, got {off}");
}

/// The gain goes to a step ahead of it and is there on its sample, at any rate; it moves no
/// faster in a sample than one ramp from 0 to 1 does, also where steps come closer than a
/// ramp is long; and an engine that takes over anywhere, on the way to a step too, goes on
/// with the same bits: an edit elsewhere in the file does not show in a mask.
#[test]
fn a_mask_is_there_on_its_step_and_never_jumps() {
    for (rate, mask) in [
        (48_000.0, "1 0 1 1"),
        (44_100.0, "[1 0]*50"),
        (96_000.0, "[0.3 1 0 0.7]*8"),
        (48_000.0, "[1? 0 1? 0.5?]*200"),
        (48_000.0, "0 [1 ~]*250"),
    ] {
        let m = compile_to_module(&format!("tempo = 240bpm\nprocess v() {{ out = 1.0 }}\nv * \"{mask}\" -> out")).expect("compile");
        let engine = || build_arrangement_from_module(&m, rate).expect("build");
        let mut whole = vec![0.0_f32; rate as usize];
        engine().step_block(&mut whole);
        let ramp = mask_ramp(rate) as f32;
        assert!(whole.iter().all(|g| (-1e-6..=1.0 + 1e-6).contains(g)), "{mask}");
        let most = whole.windows(2).map(|w| (w[1] - w[0]).abs()).fold(0.0, f32::max);
        // The curve (docs/DESIGN.md §3.5) is steepest in its middle: 15/8 of a straight line's slope.
        assert!(most > 0.1 / ramp && most <= 1.875 / ramp + 1e-6, "{mask} moves by {most} in a sample");
        for at in (0..whole.len()).step_by(rate as usize / 997) {
            let mut later = engine();
            later.restore_transport(TransportSnapshot { sample_n: at as u64, cycle_per_sample: later.cycle_per_sample });
            let mut out = [0.0_f32; 40];
            let end = (at + 40).min(whole.len());
            later.step_block(&mut out[..end - at]);
            assert_eq!(out[..end - at], whole[at..end], "{mask} from sample {at}");
        }
        if mask == "1 0 1 1" {
            let (step, ramp) = (12_000, ramp as usize);
            assert_eq!((whole[0], whole[step - ramp], whole[step], whole[2 * step - ramp], whole[2 * step]), (1.0, 1.0, 0.0, 0.0, 1.0));
            assert!(whole[step - 1] > 0.0 && whole[2 * step - 1] < 1.0);
        }
    }
}

#[test]
fn allones_mask_on_poly_voice_is_a_noop() {
    // An all-ones mask changes no bit of a poly send, whatever the block.
    let render = |masked: bool| {
        let route = if masked { "pad * \"<1>\" -> out" } else { "pad -> out" };
        let src = format!(
            r#"
            tempo = 120bpm
            process pad(note, gate, trig) voices 4 {{
                out = (saw(note) |> ladder(2kHz, 0.3)) * adsr(10ms, 400ms, 0.6, 300ms, gate, trig) * 0.1
            }}
            "Cmaj" |> voicing -> pad
            {route}
        "#
        );
        let arr = compile_to_module(&src).expect("compile");
        let mut eng = build_arrangement_from_module(&arr, 48_000.0).expect("build");
        // Step in 128-sample blocks (the worklet/offline quantum) so the
        // per-block first-sample dropout is exercised — a single large block
        // would have no interior boundaries to expose the bug.
        let mut out = Vec::with_capacity(64 * 128);
        let mut block = [0.0_f32; 128];
        for _ in 0..64 {
            eng.step_block(&mut block);
            out.extend_from_slice(&block);
        }
        out
    };
    let masked = render(true);
    let unmasked = render(false);
    let peak = unmasked.iter().fold(0.0_f32, |a, b| a.max(b.abs()));
    assert!(peak > 0.01, "test is vacuous — no signal (peak {peak})");
    // `* 1.0` is exact for IEEE floats, so an all-ones mask is a true no-op.
    assert_eq!(
        masked, unmasked,
        "all-ones mask on a poly voice must be byte-identical to no mask"
    );
}

#[test]
fn signal_expr_modulates_a_param() {
    // `1000Hz -> v.cut`: a (constant) signal expression drives the param
    // on every sample (docs/DESIGN.md §3.3). The param tracks the signal.
    let src = r#"
        process v(trig) {
            cut = param.lin(0Hz, 5000Hz) 0Hz
            out = saw_naive(cut)
        }
        1000Hz -> v.cut
        v -> out
    "#;
    let arr = compile_to_module(src).expect("compile");
    let mut eng = build_arrangement_from_module(&arr, 48_000.0).expect("build");
    let mut buf = vec![0.0_f32; 256];
    for _ in 0..10 {
        eng.step_block(&mut buf);
    }
    let cut = probe(&eng, "v.cut").expect("v.cut param");
    assert!((cut - 1000.0).abs() < 1.0, "signal sets cut to 1000, got {cut}");
}

#[test]
fn signal_modulates_a_non_first_voice_param() {
    // A signal routed to a *second* voice's param reaches that voice alone
    // (per-instance routing) — the same wiring that lets one LFO
    // breathe `epiano.cut` and `lead.cut` independently (docs/DESIGN.md §6).
    // Voice b's low-pass opens only when its `cut` signal lands: with the
    // default 20 Hz it kills the 330 Hz saw; the `3000Hz` signal opens it,
    // so audible output proves the signal reached voice index 1.
    let src = r#"
        process a(trig) { out = 0.0 }
        process b(trig) {
            cut = param.lin(20Hz, 6000Hz) 20Hz |> smooth(1ms)
            out = saw_naive(330Hz) |> lpf(cut, 0.7)
        }
        3000Hz -> b.cut
        a -> out
        b -> out
    "#;
    let arr = compile_to_module(src).expect("compile");
    let mut eng = build_arrangement_from_module(&arr, 48_000.0).expect("build");
    let mut buf = vec![0.0_f32; 4096];
    for _ in 0..20 {
        eng.step_block(&mut buf);
    }
    eng.step_block(&mut buf);
    let peak = buf.iter().fold(0.0_f32, |a, b| a.max(b.abs()));
    assert!(peak > 0.05, "signal opened voice b's filter → audible, peak {peak}");
}

/// A knob has one writer. A route has it while there is one, and a hand is told
/// so; the hand has it otherwise, across a swap too, until its default is edited.
#[cfg(feature = "hot-swap")]
#[test]
fn a_knob_has_one_writer() {
    let src = |route: &str, depth: &str| {
        format!(
            "process v() {{\n cut = param.lin(0Hz, 5000Hz) 50Hz\n depth = param.lin(0.0, 1.0) {depth}\n \
             out = saw(cut) * depth\n}}\n{route}\n\
             v -> out\n"
        )
    };
    let build = |src: String| build_arrangement_from_module(&compile_to_module(&src).unwrap(), 48_000.0).unwrap();
    let swapped = |old: &mut ArrangementEngine, src: String| {
        let mut new = build(src);
        let plan = new.plan_migration(old);
        new.apply_migration(old, &plan);
        new.step_block(&mut [0.0; 256]);
        new
    };
    for route in ["\"200\" -> v.cut", "200Hz -> v.cut", "150Hz + 50Hz -> v.cut"] {
        let mut eng = build(src(route, "0.5"));
        eng.step_block(&mut [0.0; 256]);
        assert_eq!(probe(&eng, "v.cut"), Some(200.0), "{route}");
        assert!(matches!(eng.set_param("v.cut", 900.0), Err(ParamError::Routed)), "{route}");
        assert_eq!(probe(&eng, "v.cut"), Some(200.0), "{route}: refused, not written");
        eng.set_param("v.depth", 0.9).unwrap();
        // The line goes: the knob is at its default, not where the line left it.
        let mut eng = swapped(&mut eng, src("", "0.5"));
        assert_eq!((probe(&eng, "v.cut"), probe(&eng, "v.depth")), (Some(50.0), Some(0.9)));
        eng.set_param("v.cut", 900.0).unwrap();
        // The line comes back and takes the knob from the hand.
        let mut eng = swapped(&mut eng, src(route, "0.5"));
        assert_eq!(probe(&eng, "v.cut"), Some(200.0), "{route}");
        assert_eq!(probe(&swapped(&mut eng, src(route, "0.6")), "v.depth"), Some(0.6), "an edited default is heard");
    }
}

#[test]
fn single_voice_no_pattern_renders_zero_signal() {
    // No pattern drives it, so its trig never rises. Output should be all
    // zeros for a drum that waits for a strike.
    let src = r#"
        process main(trig) { out = karplus(110Hz, 0.9, trig) }
        main -> out
    "#;
    let arr = compile_to_module(src).expect("compile ok");
    let mut eng = build_arrangement_from_module(&arr, 48_000.0).expect("build ok");
    let mut buf = vec![0.0_f32; 256];
    eng.step_block(&mut buf);
    let peak = buf.iter().fold(0.0_f32, |a, b| a.max(b.abs()));
    assert!(peak < 0.01, "expected silence with no gate, got {peak}");
}

#[test]
fn voice_with_gate_pattern_produces_signal() {
    // 4 kicks per cycle. At 120 BPM, 1 cycle = 2 seconds, so each kick
    // lands every 500 ms. Run for 0.5 seconds — we should hear at
    // least one kick.
    let src = r#"
        tempo = 120bpm
        process kick = drums.kick { freq = 55Hz; decay = 350ms; drive = 1.4; level = 0.32 }
        "1 1 1 1" -> kick
        kick -> out
    "#;
    let arr = compile_to_module(src).expect("compile ok");
    let mut eng = build_arrangement_from_module(&arr, 48_000.0).expect("build ok");
    let frames = 24_000; // 0.5 seconds
    let mut buf = vec![0.0_f32; frames];
    eng.step_block(&mut buf);
    let peak = buf.iter().fold(0.0_f32, |a, b| a.max(b.abs()));
    assert!(peak > 0.001, "kick voice produced no signal: peak {peak}");
}

#[test]
fn route_with_pipe_combinator_plays() {
    // The kind of patch docs/DESIGN.md §8 gives: a route
    // whose source pipes a quote through `every(4, rev)`. It plays because
    // the joins + the structured PatternExpr builder are real — the whole
    // surface→IR→eval stack, end to end.
    let src = r#"
        tempo = 120bpm
        process blip = drums.kick { freq = 200Hz; decay = 180ms; drive = 1; level = 0.32 }
        "1 ~ 1 ~" |> every(4, rev) -> blip -> out
    "#;
    let arr = compile_to_module(src).expect("compile ok");
    // The pattern lowered to a structured Every, not a Mini string.
    assert!(
        matches!(arr.patterns[0].expr, fugue_module::module::PatternExpr::Every { .. }),
        "source piped through every() must lower to a structured Every"
    );
    let mut eng = build_arrangement_from_module(&arr, 48_000.0).expect("build ok");
    // One full cycle (2 s at 120 BPM). On cycle 0 the pattern is reversed,
    // so render the whole cycle to be sure of catching its onsets.
    let mut buf = vec![0.0_f32; 96_000];
    eng.step_block(&mut buf);
    let peak = buf.iter().fold(0.0_f32, |a, b| a.max(b.abs()));
    assert!(peak > 0.001, "piped route produced no signal: peak {peak}");
}

#[test]
fn value_pattern_modulates_a_param_via_sample_and_hold() {
    // `"200 800" -> bass.cut`: the value pattern S&H-drives the cut param.
    // At 120 BPM a cycle is 2 s, so "200 800" holds 200 for [0, 1) s and
    // 800 for [1, 2) s. Step past 1.0 s and the param must read 800,
    // carried across blocks that contain no onset.
    let src = r#"
        tempo = 120bpm
        process bass(trig) {
            cut = param.log(50Hz, 5000Hz) 100Hz
            out = saw_naive(cut)
        }
        "200 800" -> bass.cut
        bass -> out
    "#;
    let arr = compile_to_module(src).expect("compile ok");
    let mut eng = build_arrangement_from_module(&arr, 48_000.0).expect("build ok");
    let read_cut = |e: &ArrangementEngine| probe(e, "bass.cut").expect("bass.cut param");
    let mut buf = vec![0.0_f32; 256];
    // Step to ~0.5 s (cycle 0.25) — still in the "200" half.
    for _ in 0..(0.5 * 48_000.0 / 256.0) as usize {
        eng.step_block(&mut buf);
    }
    assert!((read_cut(&eng) - 200.0).abs() < 1.0, "cut should hold 200 at 0.5 s");
    // Step on to ~1.5 s (cycle 0.75) — now in the "800" half, the onset
    // having landed in an earlier block and carried forward.
    for _ in 0..(1.0 * 48_000.0 / 256.0) as usize {
        eng.step_block(&mut buf);
    }
    assert!((read_cut(&eng) - 800.0).abs() < 1.0, "cut should hold 800 at 1.5 s");
}

#[test]
fn note_pattern_drives_pitch_via_sample_and_hold() {
    // A `note` event port + a numeric value pattern: each onset latches
    // the voice's `lead.note` pitch param (docs/DESIGN.md §3.1, bare target →
    // note value), while the gate opens the envelope. At 120 BPM a
    // cycle is 2 s, so "110 330" holds 110 for [0, 1) s and 330 for [1, 2) s.
    let src = r#"
        tempo = 120bpm
        process lead(note, gate) {
            out = saw_naive(note) * ar(2ms, 400ms, gate)
        }
        "110 330" -> lead
        lead -> out
    "#;
    let arr = compile_to_module(src).expect("compile ok");
    let mut eng = build_arrangement_from_module(&arr, 48_000.0).expect("build ok");
    let read_note = |e: &ArrangementEngine| probe(e, "lead.note").expect("lead.note param");
    let mut buf = vec![0.0_f32; 256];
    // Step to ~0.5 s (cycle 0.25) — still in the "110" half.
    for _ in 0..(0.5 * 48_000.0 / 256.0) as usize {
        eng.step_block(&mut buf);
    }
    assert!(
        (read_note(&eng) - 110.0).abs() < 1.0,
        "pitch should hold 110 at 0.5 s, got {}",
        read_note(&eng)
    );
    let peak = buf.iter().fold(0.0_f32, |a, b| a.max(b.abs()));
    assert!(peak > 0.001, "gated note voice should produce signal: peak {peak}");
    // Step on to ~1.5 s (cycle 0.75) — now in the "330" half, the onset
    // having landed in an earlier block and carried forward.
    for _ in 0..(1.0 * 48_000.0 / 256.0) as usize {
        eng.step_block(&mut buf);
    }
    assert!(
        (read_note(&eng) - 330.0).abs() < 1.0,
        "pitch should hold 330 at 1.5 s, got {}",
        read_note(&eng)
    );
}

#[test]
fn octave_combinator_shifts_pitch() {
    // `"a4" |> octave(1)`: a4 = 440 Hz, up one octave = 880 Hz. The tonal
    // verb lowers to a value lift (×2^k) the note S&H carries to lead.note.
    let src = r#"
        tempo = 120bpm
        process lead(note, gate) {
            out = saw_naive(note) * ar(2ms, 400ms, gate)
        }
        "a4" |> octave(1) -> lead
        lead -> out
    "#;
    let arr = compile_to_module(src).expect("compile ok");
    let mut eng = build_arrangement_from_module(&arr, 48_000.0).expect("build ok");
    let read_note = |e: &ArrangementEngine| probe(e, "lead.note").expect("lead.note param");
    let mut buf = vec![0.0_f32; 256];
    for _ in 0..40 {
        eng.step_block(&mut buf);
    }
    assert!(
        (read_note(&eng) - 880.0).abs() < 0.5,
        "a4 |> octave(1) → 880 Hz, got {}",
        read_note(&eng)
    );
}

#[test]
fn octave_combinator_accepts_negative_shift() {
    // `octave(-1)` shifts down an octave (the slipstream bass): a5 = 880 →
    // 440, not the 220 Hz note default.
    let src = r#"
        tempo = 120bpm
        process lead(note, gate) {
            out = saw_naive(note) * ar(2ms, 400ms, gate)
        }
        "a5" |> octave(-1) -> lead
        lead -> out
    "#;
    let arr = compile_to_module(src).expect("compile ok");
    let mut eng = build_arrangement_from_module(&arr, 48_000.0).expect("build ok");
    let mut buf = vec![0.0_f32; 256];
    for _ in 0..40 {
        eng.step_block(&mut buf);
    }
    let note = probe(&eng, "lead.note").expect("lead.note param");
    assert!((note - 440.0).abs() < 0.5, "a5 |> octave(-1) → 440 Hz, got {note}");
}

#[test]
fn scale_combinator_maps_degrees_to_pitch() {
    // `"0 2 4" |> scale("C:major")`: degree 0 = c3 (≈130.81), 2 = e3, 4 = g3
    // (≈196.0). The first onset (degree 0) lands at the downbeat; the note
    // S&H holds c3 until the next onset. Verifies the tonal scale verb wired
    // end-to-end (surface → lower → ScaleDeg → S&H pitch).
    let src = r#"
        tempo = 120bpm
        process lead(note, gate) {
            out = saw_naive(note) * ar(2ms, 400ms, gate)
        }
        "0 2 4" |> scale("C:major") -> lead
        lead -> out
    "#;
    let arr = compile_to_module(src).expect("compile ok");
    let mut eng = build_arrangement_from_module(&arr, 48_000.0).expect("build ok");
    let read_note = |e: &ArrangementEngine| probe(e, "lead.note").expect("lead.note param");
    let mut buf = vec![0.0_f32; 256];
    // A few blocks in, still in the first third (degree 0 = c3 ≈ 130.81 Hz).
    for _ in 0..10 {
        eng.step_block(&mut buf);
    }
    let c3 = fugue_tonal::midi_to_freq(48.0) as f32;
    assert!(
        (read_note(&eng) - c3).abs() < 0.5,
        "degree 0 in C:major → c3 ≈ {c3} Hz, got {}",
        read_note(&eng)
    );
}

#[test]
fn note_names_drive_pitch_end_to_end() {
    // The full melodic stack: surface `"a4 c5" -> lead` lowers to a Mini
    // value pattern whose note-name atoms resolve through fugue-tonal
    // (standard 12-EDO) to Hz, S&H-driving `lead.note`. a4 = 440, c5 ≈ 523.25
    // (both ≠ the 220 Hz default).
    let src = r#"
        tempo = 120bpm
        process lead(note, gate) {
            out = saw_naive(note) * ar(2ms, 400ms, gate)
        }
        "a4 c5" -> lead
        lead -> out
    "#;
    let arr = compile_to_module(src).expect("compile ok");
    let mut eng = build_arrangement_from_module(&arr, 48_000.0).expect("build ok");
    let read_note = |e: &ArrangementEngine| probe(e, "lead.note").expect("lead.note param");
    let mut buf = vec![0.0_f32; 256];
    for _ in 0..(0.5 * 48_000.0 / 256.0) as usize {
        eng.step_block(&mut buf);
    }
    assert!((read_note(&eng) - 440.0).abs() < 0.5, "a4 → 440 Hz, got {}", read_note(&eng));
    for _ in 0..(1.0 * 48_000.0 / 256.0) as usize {
        eng.step_block(&mut buf);
    }
    assert!(
        (read_note(&eng) - 523.251).abs() < 0.5,
        "c5 → 523.25 Hz, got {}",
        read_note(&eng)
    );
}

#[test]
fn scheduler_fires_events_at_expected_sample_positions() {
    // 16 steps, hit and rest in turn, at 120 BPM ⇒ cycle = 2 sec,
    // step = 125 ms. Hits at 0/0.25/0.5/0.75/1.0/1.25/1.5/1.75 sec
    // (rests in between let the kick decay re-trigger). Use a short-
    // decay kick so each onset shows up as a clean transient followed
    // by ~100 ms of decay.
    let src = r#"
        tempo = 120bpm
        process k = drums.kick { freq = 55Hz; decay = 80ms; drive = 1.4; level = 0.32 }
        "1 ~ 1 ~ 1 ~ 1 ~ 1 ~ 1 ~ 1 ~ 1 ~" -> k
        k -> out
    "#;
    let arr = compile_to_module(src).expect("compile ok");
    let mut eng = build_arrangement_from_module(&arr, 48_000.0).expect("build ok");
    let frames = 96_000;
    let mut buf = vec![0.0_f32; frames];
    const BLOCK: usize = 128;
    for chunk in buf.chunks_mut(BLOCK) {
        eng.step_block(chunk);
    }

    // 50-ms RMS windows ⇒ 40 buckets across 2 sec. Onsets land every
    // 250 ms (i.e. every 5 buckets) at buckets 0, 5, 10, …, 35. Each
    // onset bucket should hold significantly more energy than the
    // bucket three later (mid-rest), which sits in the kick's
    // post-decay floor. The limits are far from both: the quietest onset
    // measures 0.109, and is 108,000 times its rest.
    let window = 2_400usize;
    let rms: Vec<f32> = buf
        .chunks(window)
        .map(|c| (c.iter().map(|x| x * x).sum::<f32>() / c.len() as f32).sqrt())
        .collect();

    let mut onset_count = 0usize;
    for step in 0..8 {
        let onset = step * 5;
        let mid_rest = onset + 3; // 150 ms into the rest
        if rms[onset] > rms[mid_rest] * 4.0 && rms[onset] > 0.01 {
            onset_count += 1;
        }
    }
    assert!(
        onset_count == 8,
        "each of the 8 scheduled onsets must dominate its rest gap; {onset_count} do\nrms = {rms:?}"
    );
}

#[test]
fn build_rejects_a_voice_the_master_cannot_place() {
    // A voice must be mono (broadcast) or as wide as the master. The front
    // end never writes a three-wide voice, so widen one in the module: a
    // stereo voice beside a three-wide one has nowhere to go.
    let src = "process a() { out = (0.1, 0.2) }\nprocess b() { out = (0.2, 0.3) }\na -> out\nb -> out\n";
    let mut m = compile_to_module(src).expect("compile ok");
    assert!(build_arrangement_from_module(&m, 48_000.0).is_ok());
    let last = *m.signal.graph.outputs.last().unwrap();
    m.signal.graph.outputs.push(last);
    match build_arrangement_from_module(&m, 48_000.0) {
        Err(BuildError::Arrangement(msg)) => assert!(msg.contains("process `a`"), "{msg}"),
        other => panic!("a 2-wide voice beside a 3-wide master must not build: {:?}", other.err()),
    }
}

#[test]
fn voice_levels_track_per_voice_mixer_state() {
    // Two free-running saw voices: no gate, so both produce signal
    // every block. Exercises gain / mute / solo through the metered
    // peak, which is post-gain (what actually lands in the mix).
    let src = r#"
        process a() {
            freq = param.lin(20Hz, 20000Hz) 110Hz
            out = saw_naive(freq)
        }
        process b() {
            freq = param.lin(20Hz, 20000Hz) 110Hz
            out = saw_naive(freq)
        }
        a -> out
        b -> out
    "#;
    let arr = compile_to_module(src).expect("compile ok");
    let mut eng = build_arrangement_from_module(&arr, 48_000.0).expect("build ok");
    let mut buf = vec![0.0_f32; 2048];

    // Baseline: both voices metered.
    eng.step_block(&mut buf);
    let lv = levels(&mut eng);
    assert!(
        lv[0].peak > 0.01 && lv[1].peak > 0.01,
        "both voices should meter signal: {lv:?}"
    );
    let base_peak = lv[0].peak;

    // Gain 0.5 ⇒ metered peak halves (post-gain tap).
    eng.set_voice_gain(0, 0.5);
    eng.step_block(&mut buf);
    let lv = levels(&mut eng);
    assert!(
        lv[0].peak > base_peak * 0.4 && lv[0].peak < base_peak * 0.6,
        "gain 0.5 should ~halve voice 0's peak: {} vs {}",
        lv[0].peak,
        base_peak
    );

    // Mute: voice 0 silent, voice 1 unaffected.
    eng.set_voice_gain(0, 1.0);
    eng.set_voice_mute(0, true);
    eng.step_block(&mut buf);
    let lv = levels(&mut eng);
    assert!(lv[0].peak < 1e-6, "muted voice meters silent: {}", lv[0].peak);
    assert!(lv[1].peak > 0.01, "unmuted voice still metered: {}", lv[1].peak);

    // Solo voice 1 ⇒ voice 0 drops out even though it is unmuted.
    eng.set_voice_mute(0, false);
    eng.set_voice_solo(1, true);
    eng.step_block(&mut buf);
    let lv = levels(&mut eng);
    assert!(lv[0].peak < 1e-6, "non-soloed voice silent: {}", lv[0].peak);
    assert!(lv[1].peak > 0.01, "soloed voice audible: {}", lv[1].peak);
}

#[test]
fn master_level_reflects_summed_output() {
    let src = r#"
        process a() {
            freq = param.lin(20Hz, 20000Hz) 110Hz
            out = saw_naive(freq)
        }
        a -> out
    "#;
    let arr = compile_to_module(src).expect("compile ok");
    let mut eng = build_arrangement_from_module(&arr, 48_000.0).expect("build ok");
    let mut buf = vec![0.0_f32; 2048];
    eng.step_block(&mut buf);
    let tap = eng.tap();
    let m = VoiceLevel { peak: tap[2] as f32, rms: tap[3] as f32 };
    let buf_peak = buf.iter().fold(0.0_f32, |a, b| a.max(b.abs()));
    assert!(
        (m.peak - buf_peak).abs() < 1e-6,
        "master peak should match the output buffer: {} vs {}",
        m.peak,
        buf_peak
    );
    assert!(m.rms > 0.0, "master rms should be positive: {}", m.rms);
}

#[test]
fn active_span_points_into_source() {
    // At 120 BPM cycle = 2 s, "1 ~ ~ 1" has its first event in
    // [0, 1/4). A 128-sample block at sample_n=0 starts at cycle 0,
    // which is inside [0, 1/4), so the tap should slice `src` back to the
    // "1" atom. In the 2nd quarter (a rest step) it must be empty.
    let src = r#"
        tempo = 120bpm
        process k = drums.kick { freq = 55Hz; decay = 50ms; drive = 1.4; level = 0.32 }
        "1 ~ ~ 1" -> k
        k -> out
    "#;
    let arr = compile_to_module(src).expect("compile ok");
    let mut eng = build_arrangement_from_module(&arr, 48_000.0).expect("build ok");

    // First 128-sample block starts at cycle 0 — inside the "1" event.
    let mut buf = vec![0.0_f32; 128];
    eng.step_block(&mut buf);
    assert_eq!(active_atoms(&eng, src), ["1"], "active during hit");

    // Advance past the 1/4-cycle boundary. At 120 BPM + 48 kHz,
    // 1/4 cycle = 24000 samples. After the 128-sample block above,
    // sample_n = 128; running 24000 more samples puts sample_n at
    // 24128 (cycle ≈ 0.251), which is inside the first "~" rest.
    let mut advance_buf = vec![0.0_f32; 24_000];
    eng.step_block(&mut advance_buf);

    // One small block in the rest zone confirms nothing is lit.
    let mut rest_buf = vec![0.0_f32; 128];
    eng.step_block(&mut rest_buf);
    assert!(
        active_atoms(&eng, src).is_empty(),
        "rest step should light no atom"
    );
}

#[test]
fn mono_active_span_sustains_across_block_boundary() {
    // The sibling test above only checks a single-block atom + a rest. A
    // held atom spanning many blocks must keep reporting the *same* span
    // (continuation fragments carry `src`).
    let src = r#"
        tempo = 120bpm
        process k = drums.kick { freq = 55Hz; decay = 50ms; drive = 1.4; level = 0.32 }
        "1 ~ ~ ~" -> k
        k -> out
    "#;
    let arr = compile_to_module(src).expect("compile ok");
    let mut eng = build_arrangement_from_module(&arr, 48_000.0).expect("build ok");

    // Onset block at cycle 0 → "1".
    let mut buf = vec![0.0_f32; 128];
    eng.step_block(&mut buf);
    assert_eq!(active_atoms(&eng, src), ["1"], "active at onset");

    // Advance 6_000 samples (the "1" spans [0, 1/4) = 24_000 samples, so
    // we're still well inside it) — the highlight must still be "1", not a
    // one-block flash that drops on the next block.
    let mut adv = vec![0.0_f32; 6_000];
    eng.step_block(&mut adv);
    assert_eq!(active_atoms(&eng, src), ["1"], "span must SUSTAIN mid-atom");
}

#[test]
fn voice_mix_snapshot_carries_state_by_name() {
    // Hot-swap rebuilds the engine from scratch; the mixer snapshot
    // must carry gain/mute across the rebuild, keyed by voice name.
    let src = r#"
        process a() {
            freq = param.lin(20Hz, 20000Hz) 110Hz
            out = saw_naive(freq)
        }
        process b() {
            freq = param.lin(20Hz, 20000Hz) 110Hz
            out = saw_naive(freq)
        }
        a -> out
        b -> out
    "#;
    let arr = compile_to_module(src).expect("compile ok");
    let mut eng = build_arrangement_from_module(&arr, 48_000.0).expect("build ok");
    eng.set_voice_gain(0, 0.3);
    eng.set_voice_mute(1, true);
    let snap = eng.voice_mix_snapshot();

    // A fresh engine (what hot-swap builds) starts at defaults;
    // restoring the snapshot must reinstate the prior mixer state.
    let mut eng2 = build_arrangement_from_module(&arr, 48_000.0).expect("build ok");
    eng2.restore_voice_mix(&snap);
    let mut buf = vec![0.0_f32; 2048];
    eng2.step_block(&mut buf);
    let lv = levels(&mut eng2);
    assert!(lv[1].peak < 1e-6, "restored mute carried over: {}", lv[1].peak);
    assert!(
        lv[0].peak > 0.01,
        "voice a still audible at restored 0.3 gain: {}",
        lv[0].peak
    );
}

#[test]
fn pan_is_rederived_from_source_on_hot_swap_not_carried() {
    // A pan is the score's: an edit from hard left to hard right plays right,
    // while the fader, which a hand has moved, stays where it was.
    let left = r#"
        process a() { out = sine(300Hz) * 0.5 }
        a |> pan(-1.0) -> out
    "#;
    let right = r#"
        process a() { out = sine(300Hz) * 0.5 }
        a |> pan(1.0) -> out
    "#;
    // Load hard-left, nudge the fader, snapshot the pre-edit mixer state.
    let mut eng =
        build_arrangement_from_module(&compile_to_module(left).unwrap(), 48_000.0).unwrap();
    eng.set_voice_gain(0, 0.5);
    let snap = eng.voice_mix_snapshot();

    // "Edit" the source to hard-right and rebuild (what hot-swap does),
    // then carry the mixer snapshot forward.
    let mut eng2 =
        build_arrangement_from_module(&compile_to_module(right).unwrap(), 48_000.0).unwrap();
    eng2.restore_voice_mix(&snap);
    let oa = eng2.output_arity();
    assert_eq!(oa, 2, "pan(1.0) lifts the master to stereo");

    let frames = 4096;
    let mut buf = vec![0.0_f32; frames * oa];
    for _ in 0..4 {
        eng2.step_block(&mut buf);
    }
    let (mut l2, mut r2) = (0.0_f64, 0.0_f64);
    for f in 0..frames {
        l2 += f64::from(buf[f * oa]) * f64::from(buf[f * oa]);
        r2 += f64::from(buf[f * oa + 1]) * f64::from(buf[f * oa + 1]);
    }
    let (lrms, rrms) = ((l2 / frames as f64).sqrt(), (r2 / frames as f64).sqrt());
    // Source edit wins: the rebuilt pan(1.0) plays hard-RIGHT, not the
    // carried hard-left.
    assert!(
        rrms > 0.1 && lrms < 0.01,
        "edited pan(1.0) must play right, not the carried left: L={lrms} R={rrms}"
    );
    // Gain (a genuine mixer control) still carries: 0.5·0.5-amp sine →
    // RMS ≈ 0.177; the un-faded signal would be ≈ 0.354.
    assert!(rrms < 0.25, "carried 0.5 gain should halve the level: R={rrms}");
}

#[test]
fn module_walker_multi_voice_render_is_deterministic() {
    // The Module-walker splits a merged
    // `module.signal` back into per-voice subgraphs. Two builds from
    // the same Module must render byte-identically — the merge/split
    // and the per-voice gate scheduling are fully deterministic.
    let src = r#"
        tempo = 120bpm
        process kick = drums.kick { freq = 55Hz; decay = 200ms; drive = 1.4; level = 0.32 }
        process bass() {
            out = saw_naive(110Hz) * 0.3
        }
        "1 ~ 1 ~" -> kick
        kick -> out
        bass -> out
    "#;
    let module = compile_to_module(src).expect("compile module");
    let mut e1 = build_arrangement_from_module(&module, 48_000.0).expect("build 1");
    let mut e2 = build_arrangement_from_module(&module, 48_000.0).expect("build 2");
    const BLOCK: usize = 256;
    let mut b1 = vec![0.0_f32; BLOCK];
    let mut b2 = vec![0.0_f32; BLOCK];
    let mut energy = 0.0_f32;
    for blk in 0..48 {
        e1.step_block(&mut b1);
        e2.step_block(&mut b2);
        assert_eq!(b1, b2, "render diverged at block {blk}");
        energy += b1.iter().map(|s| s.abs()).sum::<f32>();
    }
    assert!(energy > 1.0, "two-voice arrangement produced no signal");
}

#[test]
fn module_walker_single_voice_renders() {
    // The single-process path: `module.signal` is one voice, the
    // merge is trivial, and the walker produces a one-voice
    // arrangement that renders signal.
    let src = r#"
        process main { out = saw_naive(220Hz) * 0.4 }
        main -> out
    "#;
    let module = fugue_compiler::compile_to_module(src).expect("compile module");
    let mut eng = build_arrangement_from_module(&module, 48_000.0).expect("build");
    let mut buf = vec![0.0_f32; 1024];
    eng.step_block(&mut buf);
    let peak = buf.iter().fold(0.0_f32, |a, b| a.max(b.abs()));
    assert!(peak > 0.01, "single-voice module produced no signal: {peak}");
}

/// Render `frames` samples in 128-frame blocks with the transport first moved
/// to `start` (a whole number of cycles in).
fn render_from(src: &str, start: u64, frames: usize) -> Vec<f32> {
    let m = compile_to_module(src).expect("compile ok");
    let mut eng = build_arrangement_from_module(&m, 48_000.0).expect("build ok");
    eng.restore_transport(TransportSnapshot { sample_n: start, cycle_per_sample: eng.cycle_per_sample });
    let oa = eng.output_arity();
    let mut buf = vec![0.0_f32; frames * oa];
    for chunk in buf.chunks_mut(128 * oa) {
        eng.step_block(chunk);
    }
    buf
}

#[test]
fn a_day_into_the_session_every_wire_lands_on_the_same_sample() {
    // Every wire the scheduler writes, each voice's `out` the raw wire: gate
    // and trig (note spans, one hard left and one hard right), the latched pitch, a sample-and-hold param route,
    // a masked send. Patterns are cycle-periodic and carry no randomness, so a
    // render that starts a whole number of cycles in must equal the one from
    // t = 0, sample for sample. Both starts are 25 h in, past 2^32 samples. At
    // 120 bpm a cycle is 96 000 samples; at 107 bpm it is 107 663.55…, but 107
    // cycles are exactly 11 520 000 samples, so 378 × 107 cycles start on a
    // whole sample too. Both counts are multiples of 2 and 3, the `<…>` periods.
    for (bpm, cycles) in [(120, 45_000_u64), (107, 378 * 107)] {
        let src = format!(
            "tempo = {bpm}bpm\n\
             process g(note, gate) {{ out = gate }}\n\
             process t(note, trig) {{ out = trig }}\n\
             process n(note, gate) {{ out = note * 0.001 }}\n\
             process p(trig) {{\n    cut = param.lin(0.0, 1.0) 0.0\n    out = cut\n}}\n\
             process m() {{ out = 0.5 }}\n\
             \"c3 [e3 g3] ~ <a3 b3 c4>\" -> g\n\
             \"c3 [e3 g3] ~ <a3 b3 c4>\" -> t\n\
             g |> pan(-1) -> out\n\
             t |> pan(1) -> out\n\
             \"c2 eb2 _ [g2 bb2]\" |> fast(3) -> n\n\
             \"0.25 0.5 <0.75 1> 0.125\" -> p.cut\n\
             \"1 ~ 1 ~\" -> p\n\
             m * \"1 0 [1 0 1]\" -> out\n\
             n -> out\n\
             p -> out\n"
        );
        let spc = build_arrangement_from_module(&compile_to_module(&src).unwrap(), 48_000.0)
            .unwrap()
            .samples_per_cycle();
        let start = (cycles as f64 * spc).round() as u64;
        assert_eq!(start as f64, cycles as f64 * spc, "{bpm} bpm: the start is a whole sample");
        assert!(start > u32::MAX as u64, "{bpm} bpm: past a 32-bit sample count");
        let frames = (2.5 * spc) as usize;
        let early = render_from(&src, 0, frames);
        let late = render_from(&src, start, frames);
        assert!(early.iter().any(|&x| x > 0.5), "{bpm} bpm: the wires move");
        let first = early.iter().zip(&late).position(|(a, b)| a.to_bits() != b.to_bits());
        assert_eq!(first, None, "{bpm} bpm: a day in, sample {first:?} differs from t = 0");
    }
}


/// Hot-swap `old` (already rendered `warm` blocks) to `new_src` the way the
/// hosts do: build, carry the transport, plan, apply. Returns the successor.
#[cfg(feature = "hot-swap")]
fn swap_to(old: &mut ArrangementEngine, new_src: &str) -> ArrangementEngine {
    let m = compile_to_module(new_src).expect("compile new");
    let mut new = build_arrangement_from_module(&m, 48_000.0).expect("build new");
    new.restore_transport(old.transport_snapshot());
    let plan = new.plan_migration(old);
    new.apply_migration(old, &plan);
    new
}

fn render_blocks(eng: &mut ArrangementEngine, blocks: usize) -> Vec<f32> {
    let oa = eng.output_arity().max(1);
    let mut out = Vec::new();
    let mut buf = vec![0.0_f32; 128 * oa];
    for _ in 0..blocks {
        eng.step_block(&mut buf);
        out.extend_from_slice(&buf);
    }
    out
}

#[cfg(feature = "hot-swap")]
#[test]
fn a_seed_edit_takes_effect_across_a_hot_swap() {
    // `noise(42)` → `noise(7)` keeps the node's identity (same stage at the
    // same place), but the seed is the source's, not live state: after the
    // swap the voice must play seed 7's stream, not carry on with 42's.
    let src = |seed: u32| format!("process n() {{ out = noise({seed}) * 0.5 }}\nn -> out\n");
    let m42 = compile_to_module(&src(42)).unwrap();
    let mut old = build_arrangement_from_module(&m42, 48_000.0).unwrap();
    let mut twin = build_arrangement_from_module(&m42, 48_000.0).unwrap();
    render_blocks(&mut old, 4);
    render_blocks(&mut twin, 4);
    let mut new = swap_to(&mut old, &src(7));
    let after = render_blocks(&mut new, 4);
    let carried_on = render_blocks(&mut twin, 4);
    assert_ne!(after, carried_on, "the edited seed was ignored: seed 42's stream carried on");
    let mut fresh = build_arrangement_from_module(&compile_to_module(&src(7)).unwrap(), 48_000.0).unwrap();
    assert_eq!(after, render_blocks(&mut fresh, 4), "seed 7's stream, from its start");
    assert!(peak(&after) > 0.01, "the voice sounds");
}

#[cfg(feature = "hot-swap")]
#[test]
fn an_idle_swap_to_the_same_source_changes_nothing() {
    // Every carry path at once (poly pool, mono pitch latch, S&H hold, an
    // LFO into a knob, a delay line, routing): swapping to the identical
    // source must leave the render bit-for-bit where it would have been.
    let src = "tempo = 120bpm\n\
               lfo = sine(0.5Hz)\n\
               process pad(note, gate, trig) voices 4 { out = saw(note) * adsr(5ms, 100ms, 0.5, 200ms, gate, trig) * 0.1 }\n\
               process bass(note, gate) {\n    cut = param.lin(100Hz, 4kHz) 1kHz\n    wob = param.lin(100Hz, 4kHz) 1kHz\n    out = (saw(note) |> lpf(cut + wob, 0.7)) * ar(2ms, 150ms, gate) * 0.2\n}\n\
               process echo(in: audio) { out = in + @2400(in) * 0.5 }\n\
               \"<Cmaj Am>\" |> voicing -> pad\n\
               \"a2 ~ c3 e3\" -> bass\n\
               \"200 800\" -> bass.cut\n\
               lfo * 300Hz + 1kHz -> bass.wob\n\
               pad -> echo\n\
               echo -> out\n\
               bass -> out\n";
    let m = compile_to_module(src).unwrap();
    let mut old = build_arrangement_from_module(&m, 48_000.0).unwrap();
    let mut twin = build_arrangement_from_module(&m, 48_000.0).unwrap();
    render_blocks(&mut old, 300);
    render_blocks(&mut twin, 300);
    let mut new = swap_to(&mut old, src);
    let a = render_blocks(&mut new, 400);
    let b = render_blocks(&mut twin, 400);
    assert!(b.iter().any(|&x| x.abs() > 0.01), "the patch sounds");
    assert_eq!(a, b, "an idle swap moved the render");
}

#[cfg(feature = "hot-swap")]
#[test]
fn a_driven_smoothed_knob_carries_on_across_a_hot_swap() {
    // A smoothed knob that a pattern or a signal drives, in the first voice
    // and in another, swapped mid-glide (block 40 is 107 ms in, the time
    // constant 200 ms) and again once settled: the render must be the one that
    // never swapped. A successor whose smoother starts over at the declared
    // default glides back up from it after every edit.
    let src = "tempo = 120bpm\n\
               process a() {\n    k = param.lin(0.0, 1.0) 0.1 |> smooth(200ms)\n    out = k\n}\n\
               process b() {\n    k = param.lin(0.0, 1.0) 0.1 |> smooth(200ms)\n    out = k\n}\n\
               \"0.9 0.4\" -> a.k\n0.8 -> b.k\na |> pan(-1) -> out\nb |> pan(1) -> out\n";
    let m = compile_to_module(src).unwrap();
    let mut eng = build_arrangement_from_module(&m, 48_000.0).unwrap();
    let mut twin = build_arrangement_from_module(&m, 48_000.0).unwrap();
    for blocks in [40, 300] {
        render_blocks(&mut eng, blocks);
        render_blocks(&mut twin, blocks);
        eng = swap_to(&mut eng, src);
        let want = render_blocks(&mut twin, 4);
        // At the default, starting over would not show.
        assert!(want.iter().all(|&k| k > 0.1), "both knobs have left their default");
        assert_eq!(render_blocks(&mut eng, 4), want, "swapped after {blocks} blocks");
    }
}

#[cfg(feature = "hot-swap")]
#[test]
fn hot_swap_survives_every_kind_of_edit() {
    // Voices removed, added, renamed; a delay length and a `voices N` changed;
    // swaps taken while a key is held and two swaps back to back. Each must
    // build, never panic, and play finite audio from the first block.
    let base = "tempo = 120bpm\n\
                process kick = drums.kick { freq = 50Hz; decay = 150ms; drive = 2 }\n\
                process bass(note, gate) { out = saw(note) * ar(2ms, 300ms, gate) * 0.2 }\n\
                process pad(note, gate, trig) voices 4 { out = (saw(note) |> lpf(2kHz, 0.7)) * adsr(5ms, 100ms, 0.5, 400ms, gate, trig) * 0.1 }\n\
                process echo(in: audio) { out = in + @4800(in) * 0.4 }\n\
                \"1 ~ 1 ~\" -> kick\n\"a2 ~ c3 ~\" -> bass\n\"<Cmaj7 Fmaj7>\" |> voicing -> pad\npad -> echo\necho -> out\n\
                kick -> out\n\
                bass -> out\n";
    let fewer = "tempo = 120bpm\n\
                 process bass(note, gate) { out = saw(note) * ar(2ms, 300ms, gate) * 0.2 }\n\
                 \"a2 ~ c3 ~\" -> bass\n\
                 bass -> out\n";
    let renamed = base.replace("bass", "low");
    let longer_delay = base.replace("@4800", "@19200");
    let fewer_voices = base.replace("voices 4", "voices 2");
    let faster = base.replace("tempo = 120bpm", "tempo = 97bpm");
    let edits: Vec<&str> =
        vec![fewer, base, &renamed, base, &longer_delay, &fewer_voices, base, &faster, base];

    let m = compile_to_module(base).unwrap();
    let mut eng = build_arrangement_from_module(&m, 48_000.0).unwrap();
    for (i, next) in edits.iter().enumerate() {
        // Hold a two-key chord on the pad, when there is one, across the swap.
        if eng.voices.len() > 2 {
            eng.arm(Some(2), false);
            eng.note_on(60);
            eng.note_on(64);
        }
        render_blocks(&mut eng, 50);
        let mut new = swap_to(&mut eng, next);
        // Every other edit swaps again at once, before a block is rendered.
        if i % 2 == 1 {
            new = swap_to(&mut { new }, next);
        }
        eng = new;
        // 400 blocks is past half a cycle at 120 bpm.
        let out = render_blocks(&mut eng, 400);
        assert!(out.iter().all(|x| x.is_finite()), "edit {i}: non-finite audio");
        assert!(out.iter().any(|&x| x.abs() > 1e-3), "edit {i}: silence after the swap");
        eng.all_notes_off();
    }
    assert!(render_blocks(&mut eng, 400).iter().all(|x| x.is_finite()));
}

#[test]
fn a_corrupted_module_is_an_error_not_a_panic() {
    use fugue_module::module::{Carry, Cycle as IrCycle, PatternExpr, PatternId, PatternRef, RouteSource, ScheduleNode};
    use fugue_module::{Edge, NodeId, Op};
    let src = "tempo = 120bpm\n\
               process a(note, gate) { out = saw(note) * ar(2ms, 100ms, gate) * 0.2 }\n\
               process fx(in: audio) { out = in + @480(in) * 0.5 }\n\
               \"a2 c3\" |> fast(2) -> a\n\
               a -> fx\nfx -> out\n";
    let good = compile_to_module(src).unwrap();
    type Mutation = fn(&mut fugue_module::Module);
    let mutations: Vec<(&str, Mutation)> = vec![
        ("input index past the lanes", |m| {
            for n in &mut m.signal.graph.nodes {
                if let Op::Input { idx } = &mut n.op {
                    *idx = 99;
                }
            }
        }),
        ("edge to a missing node", |m| {
            m.signal.graph.edges.push(Edge { from: NodeId(0), to: NodeId(9_999), port: 0 })
        }),
        ("edge on a port twice", |m| {
            let e = m.signal.graph.edges[0];
            m.signal.graph.edges.push(e);
        }),
        ("output past the nodes", |m| m.signal.graph.outputs.push(NodeId(9_999))),
        ("unknown stage", |m| {
            for n in &mut m.signal.graph.nodes {
                if let Op::Stage { name } = &mut n.op {
                    *name = "no_such_stage".into();
                }
            }
        }),
        ("unknown param", |m| {
            for n in &mut m.signal.graph.nodes {
                if let Op::Param { name } = &mut n.op {
                    *name = "nobody".into();
                }
            }
        }),
        ("anchor moved", |m| m.exports.processes[1].patch_node_root = NodeId(0)),
        ("processes out of order", |m| m.exports.processes.swap(0, 1)),
        ("no processes left", |m| m.exports.processes.clear()),
        ("zero voices", |m| m.exports.processes[0].voices = 0),
        ("an input port with no lanes", |m| m.exports.processes[1].inputs = vec![0]),
        ("more input lanes than the graph has", |m| m.exports.processes[1].inputs = vec![3]),
        ("a send that carries what is no number, and a mask that is not there", |m| {
            for b in &mut m.schedule.as_mut().unwrap().bindings {
                let ScheduleNode::Route { source, .. } = &mut b.node;
                if let RouteSource::Process { carry, .. } = source {
                    *carry = Carry { gain: f32::NAN, mask: Some(PatternRef(PatternId(99))), pan: Some(f32::NAN) };
                }
            }
        }),
        ("every send twice", |m| {
            let bindings = &mut m.schedule.as_mut().unwrap().bindings;
            bindings.extend(bindings.clone());
        }),
        ("tempo zero", |m| m.transport.as_mut().unwrap().bpm = 0.0),
        ("tempo infinite", |m| m.transport.as_mut().unwrap().bpm = f32::INFINITY),
        ("fast by 1/0", |m| {
            m.patterns[0].expr = PatternExpr::Fast {
                factor: IrCycle { num: 1, den: 0 },
                child: Box::new(m.patterns[0].expr.clone()),
            };
        }),
        ("fast by zero", |m| {
            m.patterns[0].expr = PatternExpr::Fast {
                factor: IrCycle { num: 0, den: 1 },
                child: Box::new(m.patterns[0].expr.clone()),
            };
        }),
        ("a quote that does not parse", |m| {
            m.patterns[0].expr = PatternExpr::Mini { source: "[[a2 c3".into(), offset: None, places: vec![] };
        }),
        ("an atom that is not a note", |m| {
            m.patterns[0].expr = PatternExpr::Mini { source: "a2 zz9".into(), offset: None, places: vec![] };
        }),
        ("pattern ids renumbered", |m| m.patterns[0].id = PatternId(5)),
        ("route from a missing pattern", |m| m.patterns.clear()),
    ];
    for (what, mutate) in mutations {
        let mut m = good.clone();
        mutate(&mut m);
        let run = std::panic::catch_unwind(move || {
            let built = build_arrangement_from_module(&m, 48_000.0);
            built.map(|mut eng| render_blocks(&mut eng, 8)).is_err()
        });
        let refused = run.unwrap_or_else(|_| panic!("{what}: the engine panicked"));
        // A pool of none is a pool of one, and a pattern `fast` by zero is silent.
        assert_eq!(refused, !["zero voices", "fast by zero"].contains(&what), "{what}: refused");
    }
}

#[test]
fn the_live_feed_tolerates_any_block_length() {
    let src = |live: &str| format!("process synth() {{ out = sine(220Hz) * 0.25 }}\nprocess fx(in: audio) {{ out = in * 0.5 }}\n{live} -> fx\nsynth -> out\nfx -> out\n");
    let fresh = |live: &str| build_arrangement_from_module(&compile_to_module(&src(live)).unwrap(), 48_000.0).unwrap();
    let live: Vec<f32> = (0..256).map(|i| ((i * 37 % 101) as f32 / 101.0) - 0.5).collect();
    let run = |eng: &mut ArrangementEngine, input: &[f32]| {
        let mut out = vec![0.0_f32; 128];
        eng.step_block_live(input, &mut out);
        out
    };
    let mut plain = vec![0.0_f32; 128];
    fresh("live").step_block(&mut plain);
    assert_eq!(run(&mut fresh("live"), &[]), plain, "no input is silence");
    let exact = run(&mut fresh("live"), &live[..128]);
    assert_ne!(exact, plain, "the feed reaches the fx voice");

    // A longer input block: the extra samples are ignored.
    assert_eq!(run(&mut fresh("live"), &live), exact, "samples past the block are ignored");
    // A shorter one: the missing frames are silence.
    let mut padded = live[..100].to_vec();
    padded.resize(128, 0.0);
    assert_eq!(run(&mut fresh("live"), &live[..100]), run(&mut fresh("live"), &padded), "a short block is zero-padded");

    // Nothing takes it: the render is the plain one.
    let (mut a, mut b) = (fresh("synth"), fresh("synth"));
    let mut want = vec![0.0_f32; 128];
    b.step_block(&mut want);
    assert!(!a.manifest().live);
    assert_eq!(run(&mut a, &live[..128]), want);
}

#[test]
fn a_bad_atom_names_where_it_is() {
    let src = "process a(note, gate) { out = saw(note) * ar(2ms, 100ms, gate) }\n\"a2 zz9\" -> a\n";
    let m = compile_to_module(src).unwrap();
    let Err(BuildError::Pattern { message, at: Some(at) }) = build_arrangement_from_module(&m, 48_000.0) else {
        panic!("a bad atom is a pattern error with a place");
    };
    assert!(message.contains("`zz9`"), "{message}");
    assert_eq!(&src[at as usize..at as usize + 3], "zz9", "the offset points at the atom");
}

#[test]
fn a_voice_ticks_only_the_params_it_reads_and_each_once_a_sample() {
    // `va` reads its smoothed knob twice; `vb` never reads it. The manifest,
    // and so each engine's param table, holds both voices' knobs.
    let src = "process va(trig) {\n\
        \x20   knob = param.lin(0.0, 1.0) 0.2 |> smooth(5ms)\n\
        \x20   out = (knob, knob * 0.5)\n}\n\
        process vb(trig) {\n\
        \x20   knob = param.lin(0.0, 1.0) 0.9 |> smooth(9ms)\n\
        \x20   out = (knob, knob)\n}\n\
        va -> out\n\
        vb -> out\n";
    let m = compile_to_module(src).expect("compile");
    let reads = |name: &str| {
        let is = |n: &&fugue_module::Node| matches!(&n.op, fugue_module::Op::Param { name: p } if p == name);
        m.signal.graph.nodes.iter().filter(is).count()
    };
    assert_eq!(reads("va.knob"), 2, "the knob must be two graph nodes for this to test anything");
    let mut eng = build_arrangement_from_module(&m, 48_000.0).expect("build");
    let reference = |tau: f32, start: f32| {
        let mut sp = fugue_kernel::smooth::SmoothedParam::new(start);
        sp.prepare(tau, 48_000.0);
        sp
    };
    let (mut a, mut b) = (reference(0.005, 0.2), reference(0.009, 0.9));

    for n in 0..2000 {
        // Move the knobs mid-run, as a host does.
        if n == 100 || n == 900 {
            let v = if n == 100 { 0.8 } else { 0.4 };
            // At once: a hand's line would come before the smoother.
            for name in ["va.knob", "vb.knob"] {
                let param = eng.param_specs().iter().position(|s| s.name == name).expect("a knob");
                eng.write(param, v).expect("set");
            }
            a.set_target(v);
            b.set_target(v);
        }
        let (want_a, want_b) = (a.tick(), b.tick());
        let mut o = [0.0_f32; 2];
        eng.voices[0].engines[0].step(&[], &mut o);
        assert_eq!(o.map(f32::to_bits), [want_a, want_a * 0.5].map(f32::to_bits), "va, sample {n}");
        eng.voices[1].engines[0].step(&[], &mut o);
        assert_eq!(o.map(f32::to_bits), [want_b, want_b].map(f32::to_bits), "vb, sample {n}");
    }

    // The other voice's knob took its writes but was never advanced: its
    // first tick is the first step away from its default.
    let e = &mut eng.voices[1].engines[0];
    let slot = e.param_index("va.knob").expect("in every manifest");
    let mut untouched = reference(0.005, 0.2);
    untouched.set_target(0.4);
    assert_eq!(e.params[slot].tick().to_bits(), untouched.tick().to_bits());
}

// ── `vel`: how hard a note was struck ───────────────────────────────────────

/// What each voice of process 0 has in its `vel`.
fn vels(eng: &ArrangementEngine) -> Vec<f32> {
    let v = &eng.voices[0];
    v.engines.iter().map(|e| e.param_value(v.vel_param_idx.expect("takes `vel`"))).collect()
}

/// A strike takes the step of `vel` that is current on its sample, and the voice
/// holds it to its next strike: a step with no strike under it is not heard.
#[test]
fn a_strike_takes_its_vel_and_holds_it() {
    let quarters = |score: &str, chunk| -> Vec<f32> {
        let src = format!("tempo = 120bpm\nprocess d(note, trig, vel) {{ out = vel }}\nd -> out\n{score}");
        let out = render_cycle(&src, chunk);
        for quarter in out.chunks(24_000) {
            assert!(quarter.iter().all(|x| *x == quarter[0]), "{score}: it moved between two strikes");
        }
        out.chunks(24_000).map(|quarter| quarter[0]).collect()
    };
    let notes = "\"a2 ~ a2 a2\" -> d\n";
    for chunk in [1, 64, 128, 4096] {
        assert_eq!(quarters(notes, chunk), [1.0; 4], "nothing feeds it");
        // The second step has no strike, and a rest says nothing.
        assert_eq!(quarters(&format!("{notes}\"0.5 0.25 ~ 0.75\" -> d.vel"), chunk), [0.5, 0.5, 0.25, 0.75]);
        assert_eq!(quarters(&format!("{notes}\"~ ~ ~ 0\" -> d.vel"), chunk), [1.0, 1.0, 1.0, 0.0]);
        // A signal is read on the strike's sample: this one is at 0, 1/2 and 3/4.
        let phase = quarters(&format!("{notes}phasor(0.5Hz) -> d.vel"), chunk);
        assert!(phase.iter().zip([0.0, 0.0, 0.5, 0.75]).all(|(x, want)| (x - want).abs() < 1e-3), "{phase:?}");
        // Slid to, a note keeps what the one before was struck with; struck again
        // under one long note, it takes the new one.
        assert_eq!(quarters("\"a2 b2 c3 d3\" -> d\n\"1 ~ 1 ~\" -> d.trig\n\"0.5 1 0.25 1\" -> d.vel", chunk), [0.5, 0.5, 0.25, 0.25]);
        assert_eq!(quarters("\"a2\" -> d\n\"1 1 ~ 1\" -> d.trig\n\"0.5 1 0.25 0\" -> d.vel", chunk), [0.5, 1.0, 1.0, 0.0]);
        // The notes of a chord are struck alike: with the first of a chord of strengths.
        assert_eq!(quarters("\"[a2,c3] ~ ~ ~\" -> d\n\"[0.5,1]\" -> d.vel", chunk), [0.5; 4]);
    }
}

/// A signal outside 0 to 1 strikes at the nearer end, and one that is no number at the last
/// that was, or at 1: never at what an earlier note left in the voice.
#[test]
fn a_signals_vel_is_held_to_its_range() {
    // The phasor is at 0, 1/4, 1/2 and 3/4, and two voices take the four notes in turn.
    for (line, want) in [
        ("phasor(0.5Hz) * 4 - 1.5", [0.0, 0.0, 0.5, 1.0]),
        ("0.75 - phasor(0.5Hz) * 2", [0.75, 0.25, 0.0, 0.0]),
        ("sqrt(0.7 - phasor(0.5Hz))", [0.83666, 0.67082, 0.44721, 0.0]),
        ("sqrt(phasor(0.5Hz) - 0.3)", [1.0, 1.0, 0.44721, 0.67082]),
    ] {
        for chunk in [1, 128, 4096] {
            let src = format!("tempo = 120bpm\nprocess d(note, gate, trig, vel) voices 2 {{ out = trig * vel }}\n\"a2 b2 c3 d3\" -> d\n{line} -> d.vel\nd -> out\n");
            let out = render_cycle(&src, chunk);
            let struck = [0, 24_000, 48_000, 72_000].map(|n| out[n]);
            // The last number before a root ends is within 1/300 of its end.
            assert!(struck.iter().zip(want).all(|(x, want)| (x - want).abs() < 5e-3), "{line}, by {chunk}: {struck:?}, {want:?} wanted");
        }
    }
}

/// Each voice of a pool has its own, from the notes of a pattern and from keys
/// struck together.
#[test]
fn every_voice_has_a_vel_of_its_own() {
    let src = "tempo = 120bpm\nprocess p(note, gate, trig, vel) voices 3 { out = saw(note) * adsr(1ms, 9ms, 1, 2s, gate, trig) * vel }\n\"[a2 _ _ _, ~ c3 _ _, ~ ~ e3 _]\" -> p\n\"1 0.5 0.25 0\" -> p.vel\np -> out\n";
    let build = || build_arrangement_from_module(&compile_to_module(src).unwrap(), 48_000.0).unwrap();
    let mut eng = build();
    eng.step_block(&mut vec![0.0; 90_000]);
    assert_eq!(vels(&eng), [1.0, 0.5, 0.25]);

    let mut eng = build();
    eng.arm(Some(0), true);
    eng.note_on_vel(57, 0.2);
    eng.note_on_vel(60, 0.6);
    eng.note_on(64);
    eng.step_block(&mut [0.0; 64]);
    // Each takes the first voice that is free as it lands, as a pattern's notes do.
    assert_eq!(vels(&eng), [0.2, 0.6, 1.0]);
    // A key let go keeps ringing at its own; the same key struck again takes the new.
    eng.note_off(60);
    eng.note_on_vel(57, 0.9);
    eng.step_block(&mut [0.0; 64]);
    assert_eq!(vels(&eng), [0.9, 0.6, 1.0]);
}

/// A strength is held to 0 to 1, and the pattern has the voice back as it was.
#[test]
fn a_keys_vel_is_the_keys() {
    let src = "tempo = 120bpm\nprocess d(trig, vel) { out = vel }\n\"1*4\" -> d -> out\n";
    let mut eng = build_arrangement_from_module(&compile_to_module(src).unwrap(), 48_000.0).unwrap();
    eng.arm(Some(0), false);
    for (vel, want) in [(0.3, 0.3), (-1.0, 0.0), (7.0, 1.0), (f32::NAN, 0.0), (0.4, 0.4)] {
        eng.note_on_vel(60, vel);
        eng.step_block(&mut [0.0; 128]);
        assert_eq!(vels(&eng), [want], "struck with {vel}");
    }
    eng.note_off(60);
    // The next strike of the pattern: nothing feeds `vel`, so it is 1.
    eng.step_block(&mut vec![0.0; 24_000]);
    assert_eq!(vels(&eng), [1.0]);
}

/// An edit leaves what rings as it was struck, whatever becomes of the line into
/// `vel`; the next strike reads the new line.
#[cfg(feature = "hot-swap")]
#[test]
fn a_ringing_note_keeps_its_vel_across_an_edit() {
    let src = |line: &str| format!("tempo = 120bpm\nprocess d(trig, vel) {{ out = vel }}\n\"1 1\" -> d -> out\n{line}");
    let build = |line: &str| build_arrangement_from_module(&compile_to_module(&src(line)).unwrap(), 48_000.0).unwrap();
    for (edit, next) in [("\"0.8 0.5\" -> d.vel", 0.5), ("", 1.0), ("0.1 -> d.vel", 0.1)] {
        let mut old = build("\"0.3 0.2\" -> d.vel");
        old.step_block(&mut [0.0; 4096]);
        let mut new = build(edit);
        new.restore_transport(old.transport_snapshot());
        let plan = new.plan_migration(&old);
        new.apply_migration(&mut old, &plan);
        let mut out = vec![0.0; 96_000 - 4096];
        new.step_block(&mut out);
        let (rings, struck) = out.split_at(48_000 - 4096);
        assert!(rings.iter().all(|x| *x == 0.3), "{edit}: {} rang", rings[0]);
        assert!(struck.iter().all(|x| *x == next), "{edit}: {} struck", struck[0]);
    }
}

// ── A knob turned by hand ───────────────────────────────────────────────────

fn engine_of(src: &str) -> ArrangementEngine {
    build_arrangement_from_module(&compile_to_module(src).unwrap(), 48_000.0).unwrap()
}

/// `n` mono samples, in blocks of `block`.
fn played(eng: &mut ArrangementEngine, n: usize, block: usize) -> Vec<f32> {
    let mut out = vec![0.0; n];
    out.chunks_mut(block).for_each(|b| eng.step_block(b));
    out
}

/// By each way in, a hand's value is reached in a straight line of 20 ms after a rest and of the time since
/// the last one, 10 ms at least, in a turn. It ends on the value, to the bit, and saying it again does not slow it.
#[test]
fn a_hand_turns_a_knob_in_a_line() {
    let src = "process v(gate) {\n k = param.lin(0, 1) 0\n out = k\n}\nv -> out\n";
    type Turn = fn(&mut ArrangementEngine, f32);
    let ways: [Turn; 3] = [
        |e, x| e.set_knob(0, x).unwrap(),
        |e, x| e.set_param("v.k", x).unwrap(),
        |e, x| assert!(e.schedule(0, fugue_midi::Timed { at: 0, event: fugue_midi::Event::Knob { knob: 0, position: x } })),
    ];
    for turn in ways {
        for block in [1, 64, 509] {
            let mut eng = engine_of(src);
            turn(&mut eng, 0.25);
            assert!(played(&mut eng, 5000, block).iter().all(|x| *x == 0.25), "nothing was heard before: at once");
            turn(&mut eng, 0.75);
            let mut line = played(&mut eng, 400, block);
            turn(&mut eng, 0.75);
            line.extend(played(&mut eng, 1000, block));
            for (i, x) in line.iter().enumerate() {
                let want = 0.25 + 0.5 * (i + 1).min(960) as f32 / 960.0;
                assert!((x - want).abs() < 1e-5, "sample {i}: {x}, {want} wanted");
            }
            assert!(line[958] < 0.75 && line[959..].iter().all(|x| *x == 0.75));
            // 1400 samples since the last value, then 700, then 100: lines of 960, 700 and 480.
            let mut last = 0.75_f32;
            for (to, rest, long) in [(0.0, 700, 960), (1.0, 100, 700), (0.5, 600, 480)] {
                let from = last;
                turn(&mut eng, to);
                let first = played(&mut eng, 1, 1)[0];
                let slope = (to - from) / long as f32;
                assert!((first - from - slope).abs() < 1e-5, "{first} from {from}, a line of {long} wanted");
                last = *played(&mut eng, rest - 1, block).last().unwrap();
            }
        }
    }
}

/// A pattern's step on the same knob is on one sample, also beside a knob that a hand turns.
#[test]
fn a_pattern_steps_a_knob_at_once() {
    let src = "tempo = 120bpm\nprocess v() {\n k = param.lin(0, 1) 0\n hand = param.lin(0, 1) 0\n out = (k, hand)\n}\n\"0.2 1 0.4 0.8\" -> v.k\nv -> out\n";
    let mut eng = engine_of(src);
    let mut out = vec![0.0; 2 * 96_000];
    for (i, b) in out.chunks_mut(2 * 480).enumerate() {
        assert!(eng.set_param("v.k", 0.5).is_err(), "the score's");
        eng.set_param("v.hand", (i % 128) as f32 / 127.0).unwrap();
        eng.step_block(b);
    }
    for (n, frame) in out.chunks(2).enumerate() {
        assert_eq!(frame[0], [0.2, 1.0, 0.4, 0.8][n / 24_000], "sample {n}");
    }
    let hand = |n: usize| out[2 * n + 1];
    assert!((1..40_000).all(|n| (hand(n) - hand(n - 1)).abs() < 2e-5), "the hand's has a step");
}

/// A `smooth` follows the line, as it follows any target.
#[test]
fn a_smooth_follows_the_line() {
    let src = "process v() {\n k = param.lin(0, 1) 0.1 |> smooth(20ms)\n out = k\n}\nv -> out\n";
    let mut eng = engine_of(src);
    played(&mut eng, 5000, 128);
    let mut reference = fugue_kernel::smooth::SmoothedParam::new(0.1);
    reference.prepare(0.02, 48_000.0);
    (0..5000).for_each(|_| _ = reference.tick());
    eng.set_param("v.k", 0.9).unwrap();
    let mut line = 0.1_f32;
    for (i, x) in played(&mut eng, 3000, 128).into_iter().enumerate() {
        line = if i < 959 { line + (0.9 - line) / (960 - i) as f32 } else { 0.9 };
        reference.set_target(line);
        assert_eq!(x.to_bits(), reference.tick().to_bits(), "sample {i}");
    }
}

/// A knob of whole numbers is never between two, and in a voice that is silent as it is turned, the
/// next note starts with the knob where it is.
#[test]
fn a_turn_is_at_once_where_a_line_is_not_heard() {
    let mut eng = engine_of("process v() {\n k = param.step(0, 8) 1\n out = k\n}\nv -> out\n");
    played(&mut eng, 5000, 128);
    eng.set_param("v.k", 7.0).unwrap();
    assert!(played(&mut eng, 100, 128).iter().all(|x| *x == 7.0));

    let mut eng = engine_of("tempo = 120bpm\nprocess v(note, gate) voices 2 {\n k = param.lin(0, 1) 0.2\n out = k * gate\n}\n\"c3 ~ ~ e3\" -> v -> out\n");
    assert_eq!(played(&mut eng, 71_900, 128)[1000], 0.2);
    eng.set_param("v.k", 1.0).unwrap();
    let out = played(&mut eng, 2000, 128);
    assert_eq!((out[99], out[100], out[1999]), (0.0, 1.0, 1.0));
}

/// A set ends a hand's line: the knob goes to the value set and stays, and a hand may send it back.
#[test]
fn a_set_ends_the_line() {
    for smooth in ["", " |> smooth(5ms)"] {
        let mut eng = engine_of(&format!("process v() {{\n k = param.lin(0, 1) 0.1{smooth}\n out = k\n}}\nv -> out\n"));
        let param = eng.param_specs().iter().position(|s| s.name == "v.k").expect("a knob");
        played(&mut eng, 5000, 128);
        eng.set_param("v.k", 0.9).unwrap();
        let on_its_way = played(&mut eng, 128, 128)[127];
        assert!(on_its_way > 0.1 && on_its_way < 0.3, "{smooth}: {on_its_way}");
        eng.write(param, 0.2).unwrap();
        assert_eq!(probe(&eng, "v.k"), Some(0.2), "{smooth}");
        let out = played(&mut eng, 5000, 128);
        assert!(out.iter().all(|x| *x < 0.3), "{smooth}: it went on to where the line led");
        assert!(out[2000..].iter().all(|x| (x - 0.2).abs() < 1e-4), "{smooth}: {}", out[4999]);
        eng.set_param("v.k", 0.9).unwrap();
        assert!((played(&mut eng, 5000, 128)[4999] - 0.9).abs() < 1e-4, "{smooth}: to where the first line led");
    }
}

/// Settled in mid-line, a knob with a `smooth` is at the line's end at once, and stays.
#[test]
fn to_settle_ends_the_line() {
    let mut eng = engine_of("process v() {\n k = param.lin(0, 1) 0.1 |> smooth(20ms)\n out = k\n}\nv -> out\n");
    let e = &mut eng.voices[0].engines[0];
    let k = e.param_index("v.k").expect("a knob");
    let mut out = [0.0_f32; 100];
    e.glide(k, 0.9, 960);
    e.step_block(&[], &mut out, 100);
    assert!(out[99] < 0.3, "on its way: {}", out[99]);
    e.settle(k);
    e.step_block(&[], &mut out, 100);
    assert!(out.iter().all(|x| (x - 0.9).abs() < 1e-5), "{} to {}", out[0], out[99]);
}

/// Over an edit a knob that was on its way is where it was going, with a `smooth` and without.
#[cfg(feature = "hot-swap")]
#[test]
fn an_edit_ends_the_line() {
    for smooth in ["", " |> smooth(20ms)"] {
        let src = |gain: &str| format!("process v() {{\n k = param.lin(0, 1) 0.1{smooth}\n out = k * {gain}\n}}\nv -> out\n");
        let mut old = engine_of(&src("1.0"));
        played(&mut old, 5000, 128);
        old.set_param("v.k", 0.9).unwrap();
        assert!(played(&mut old, 128, 128)[127] < 0.3);
        let mut new = engine_of(&src("1.00"));
        new.restore_transport(old.transport_snapshot());
        let plan = new.plan_migration(&old);
        new.apply_migration(&mut old, &plan);
        assert!(played(&mut new, 1000, 128).iter().all(|x| *x == 0.9), "{smooth}");
    }
}
