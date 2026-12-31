//! The tap (`ArrangementEngine::{manifest, events, tap}`): what it says about
//! a patch is what the patch does. Each voice's `out` is the raw wire, so the
//! render itself says when a step struck or a knob moved.

use fugue_compiler::compile_to_module;
use fugue_eval::arrangement::{
    ArrangementEngine, RouteKind, StepEvent, TransportSnapshot, build_arrangement_from_module,
};

const SR: f32 = 48_000.0;

fn build(src: &str) -> ArrangementEngine {
    build_arrangement_from_module(&compile_to_module(src).expect("compile"), SR).expect("build")
}

fn render(eng: &mut ArrangementEngine, frames: usize, block: usize) -> Vec<f32> {
    let oa = eng.output_arity();
    let mut out = vec![0.0; frames * oa];
    for b in out.chunks_mut(block * oa) {
        eng.step_block(b);
    }
    out
}

fn route(eng: &ArrangementEngine, kind: RouteKind, address: &str) -> usize {
    let routes = &eng.manifest().routes;
    routes.iter().position(|r| r.kind == kind && r.address == address).unwrap_or_else(|| panic!("{address}: {routes:?}"))
}

/// The value on sample `n` of the latest event at or before it, `rest` when
/// there is none or, with `gated`, when that event has ended.
fn at(events: &[StepEvent], n: u64, gated: bool, rest: f32) -> f32 {
    let on = events.iter().rfind(|e| e.onset <= n && (!gated || n < e.end));
    on.map_or(rest, |e| e.value.expect("a step has a value"))
}

#[test]
fn events_land_on_the_samples_the_engine_plays_them() {
    // Per case: the voice, its route, and what the render must be on sample
    // `n` given the route's events. 107 bpm puts no step on a whole sample.
    type Want = fn(&[StepEvent], u64) -> f32;
    let cases: [(&str, RouteKind, &str, Want); 10] = [
        (
            "process v(gate) { out = gate }\n\"1 [1 ~ 1] <1 0> 1?\" -> v\nv -> out\n",
            RouteKind::Gate,
            "v.gate",
            |ev, n| at(ev, n, true, 0.0),
        ),
        (
            "process v(note, gate) { out = note }\n\"a2 [c3 _ e3] ~ <g3 b3>\" |> every(2, rev) -> v\nv -> out\n",
            RouteKind::Note,
            "v.note",
            |ev, n| at(ev, n, false, 0.0),
        ),
        (
            "process v(note, trig) { out = trig }\n\"a2 _ c3 e3\" -> v\n\"1 ~ 1 [1 1 1]\" |> fast(3) -> v.trig\nv -> out\n",
            RouteKind::Trig,
            "v.trig",
            |ev, n| if ev.iter().any(|e| e.onset == n) { 1.0 } else { 0.0 },
        ),
        (
            "process v(trig) { out = trig }\n\"1 [1 0 1] ~ 1\" -> v\nv -> out\n",
            RouteKind::Trig,
            "v.trig",
            |ev, n| if ev.iter().any(|e| e.onset == n) { 1.0 } else { 0.0 },
        ),
        (
            "process v() {\n cut = param.lin(0.0, 1.0) 0.5\n out = cut\n}\n\
             \"0.25 [0.5 ~ 0.125] <0.75 1> ~\" |> fast(3) -> v.cut\n\
             v -> out\n",
            RouteKind::Knob,
            "v.cut",
            |ev, n| at(ev, n, false, 0.0),
        ),
        (
            // The middle step runs across a cycle line, where `every` cuts it.
            "process v() {\n cut = param.lin(0.0, 1.0) 0.5\n out = cut\n}\n\"0.25 0.5 0.75\" |> slow(2) |> every(3, rev) -> v.cut\nv -> out\n",
            RouteKind::Knob,
            "v.cut",
            |ev, n| at(ev, n, false, 0.0),
        ),
        (
            "process v() { out = 0.5 }\nv * \"[<1 _ 0.5> 0 <0 1 _>]\" -> out\n",
            RouteKind::Mask,
            "v.out",
            |ev, n| 0.5 * at(ev, n, true, 0.0),
        ),
        (
            "process v() { out = 0.5 }\nv * \"1 0 [1 0.5 1] ~\" -> out\n",
            RouteKind::Mask,
            "v.out",
            |ev, n| 0.5 * at(ev, n, true, 0.0),
        ),
        (
            // Into a port, under the port's address.
            "process v() { out = 0.5 }\nprocess fx(key: audio, in: audio) { out = in }\nv -> fx\nv * \"1 0 [1 0.5 1] ~\" -> fx.in\nfx -> out\n",
            RouteKind::Mask,
            "fx.in",
            |ev, n| 0.5 * at(ev, n, true, 0.0),
        ),
        (
            "process v() { out = 0.5 }\nholes = \"<[1 0 1 0 0 1 0] 1? [1 0]>\"\nv * holes -> out\n",
            RouteKind::Mask,
            "v.out",
            |ev, n| 0.5 * at(ev, n, true, 0.0),
        ),
    ];
    let frames = 270_000; // two and a half cycles
    for (src, kind, address, want) in cases {
        let src = format!("tempo = 107bpm\n{src}");
        let mut eng = build(&src);
        let r = route(&eng, kind, address);
        let events = eng.events(r, 0, frames as u64);
        assert!(events.len() > 2, "{src}: {events:?}");
        let heard = render(&mut eng, frames, 128);
        // A mask is on its way to a step in the 2 ms before it, and nowhere else.
        let due = |n: usize| (1..96).any(|k| want(&events, (n + k) as u64) != want(&events, n as u64));
        let wrong = (0..frames).find(|&n| heard[n] != want(&events, n as u64) && !(kind == RouteKind::Mask && due(n)));
        assert_eq!(wrong, None, "{src}: the first sample off (heard {:?})", wrong.map(|n| heard[n]));

        // A step starts on its onset, not a sample before.
        for e in &events {
            assert!(!eng.events(r, 0, e.onset).contains(e), "{src}: {e:?}");
            assert!(eng.events(r, e.onset, e.onset + 1).contains(e), "{src}: {e:?}");
        }
        // The same steps from any cut of the time line: a step under a cut is
        // in both windows, whole.
        let mut pieces = Vec::new();
        for from in (0..frames as u64).step_by(7_919) {
            let to = (from + 7_919).min(frames as u64);
            let window = eng.events(r, from, to);
            assert!(window.iter().all(|e| e.onset < to && e.end > from), "{src}: {from}..{to}: {window:?}");
            pieces.extend(window);
        }
        pieces.dedup();
        assert_eq!(pieces, events, "{src}");
    }
}

#[test]
fn a_signal_route_is_one_event_and_its_knob_moves_every_sample() {
    let src = "process v() {\n cut = param.lin(0.0, 1.0) 0.5\n out = cut\n}\n\
               lfo = sine(3Hz)\n0.5 + lfo * 0.25 -> v.cut\n\
               v -> out\n";
    let mut eng = build(src);
    let ev = eng.events(route(&eng, RouteKind::Signal, "v.cut"), 100, 900);
    let [e] = ev[..] else { panic!("{ev:?}") };
    assert_eq!((e.onset, e.end, e.value), (100, 900, None));
    let span = e.span.unwrap();
    assert_eq!(&src[span.start as usize..span.end as usize], "0.5 + lfo * 0.25");
    let slot = eng.manifest().knobs[0].slot;
    for _ in 0..20 {
        let last = *render(&mut eng, 128, 128).last().unwrap();
        assert_eq!(eng.tap()[slot] as f32, last, "the knob at the block's last sample");
    }
}

const SONG: &str = "tempo = 120bpm\n// ─ a two-byte rule, so bytes are not characters\n\
    process bass(note, gate) voices 2 {\n    cut = param.log(100Hz, 4kHz) 1kHz |> smooth(20ms)\n    out = (saw(note) |> lpf(cut, 0.7)) * ar(1ms, 50ms, gate)\n}\n\
    process kick = drums.kick { freq = 50Hz; decay = 150ms; drive = 2; level = 0.32 }\n\
    process bus(in: audio) {\n    wet = param.lin(0.0, 1.0) 0.3\n    out = in * wet\n}\n\
    drums = \"1 0 1 1\"\nlfo = sine(0.5Hz)\n\
    \"<Am7 Dm7>\" |> n(\"0 ~ 2 4\") -> bass\n\
    \"1 ~ 1 ~\" -> kick\n\
    \"200 800\" |> slow(2) -> bass.cut\n\
    lfo -> bus.wet\n\
    kick * drums -> out\n\
    bass -> bus\n\
    bus -> out\n";

#[test]
fn the_manifest_points_at_the_source() {
    let eng = build(SONG);
    let m = eng.manifest();
    let text = |s: Option<fugue_module::SourceLoc>| {
        let s = s.expect("a compiled module has spans");
        &SONG[s.start as usize..s.end as usize]
    };

    let voices: Vec<_> = m.voices.iter().map(|v| (v.address.as_str(), v.armable)).collect();
    assert_eq!(voices, [("bass", true), ("kick", true), ("bus", false)]);
    assert_eq!(text(m.voices[1].span), "process kick = drums.kick { freq = 50Hz; decay = 150ms; drive = 2; level = 0.32 }");

    assert!(!m.live, "no line takes the host's input");
    assert!(m.heard, "a line sends to `out`");

    // A library item's knob is where the braces set it, or at the item's name.
    let written = m.knobs.iter().filter(|k| text(Some(k.span)) != "drums.kick");
    let knobs: Vec<_> = written.map(|k| (k.address.as_str(), k.driven, k.voice, text(Some(k.span)))).collect();
    assert_eq!(
        knobs,
        [
            ("bass.cut", true, 0, "cut = param.log(100Hz, 4kHz) 1kHz |> smooth(20ms)"),
            ("kick.freq", false, 1, "freq = 50Hz"),
            ("kick.decay", false, 1, "decay = 150ms"),
            ("kick.drive", false, 1, "drive = 2"),
            ("kick.level", false, 1, "level = 0.32"),
            ("bus.wet", true, 2, "wet = param.lin(0.0, 1.0) 0.3"),
        ]
    );
    assert_eq!(m.knobs[0].spec.range, Some((100.0, 4000.0)));

    let routes: Vec<_> = m.routes.iter().map(|r| (r.address.as_str(), r.kind, r.voice, text(r.span))).collect();
    let notes = "\"<Am7 Dm7>\" |> n(\"0 ~ 2 4\")";
    assert_eq!(
        routes,
        [
            ("bass.note", RouteKind::Note, 0, notes),
            ("bass.note", RouteKind::Chord, 0, notes),
            ("kick.trig", RouteKind::Trig, 1, "\"1 ~ 1 ~\""),
            ("bass.cut", RouteKind::Knob, 0, "\"200 800\" |> slow(2)"),
            ("kick.out", RouteKind::Mask, 1, "kick * drums"),
            ("bus.wet", RouteKind::Signal, 2, "lfo"),
        ]
    );

    // An event points at its step, inside a named binding too.
    let steps: Vec<_> = eng.events(4, 0, 96_000).iter().map(|e| (text(e.span), e.value.unwrap())).collect();
    assert_eq!(steps, [("1", 1.0), ("0", 0.0), ("1", 1.0), ("1", 1.0)]);
    // Every slot is its own place in the tap.
    let mut slots: Vec<_> = m.voices.iter().flat_map(|v| [v.slot, v.slot + 1, v.slot + 2]).chain(m.knobs.iter().flat_map(|k| [k.slot, k.slot + 1])).collect();
    slots.sort_unstable();
    assert_eq!(slots, (4..45).collect::<Vec<_>>());
}

/// Two a cycle, whatever the shape, the taper and the block; none where the
/// knob moves by less than 1/50 of its travel or no signal moves it.
#[test]
fn a_signal_route_counts_its_turns() {
    let src = "process v() {\n a = param.lin(0.0, 1.0) 0.5\n b = param.log(100Hz, 10kHz) 1kHz\n c = param.lin(0.0, 1.0) 0.5\n\
               \x20d = param.lin(0.0, 1.0) 0.5\n e = param.lin(0.0, 1.0) 0.5\n out = sine(b) + a + c + d + e\n}\n\
               0.5 + sine(3Hz) * 0.4 -> v.a\n1kHz + sine(700Hz) * 500Hz -> v.b\n\
               0.5 + sine(3Hz) * 0.1 + sine(700Hz) * 0.005 -> v.c\n\
               0.5 + sine(50Hz) * 0.009 -> v.d\n\"0.2 0.8*7\" -> v.e\n\
               v -> out\n";
    for block in [128, 100, 1] {
        let mut eng = build(src);
        let slots: Vec<_> = eng.manifest().knobs.iter().map(|k| k.slot).collect();
        render(&mut eng, 48_000, block);
        let turns: Vec<_> = slots.iter().map(|&s| eng.tap()[s + 1]).collect();
        assert_eq!(turns, [6.0, 1400.0, 6.0, 0.0, 0.0], "blocks of {block}");
    }
}

#[test]
fn a_knob_reads_mid_glide() {
    // `v`'s knob is the output, so the render is the reference; `idle` never
    // reads its knob, whose smoother then stands still: it reads as set.
    let src = "process v() {\n k = param.lin(0.0, 1.0) 0.0 |> smooth(50ms)\n out = k\n}\n\
               process idle() {\n k = param.lin(0.0, 1.0) 0.0 |> smooth(50ms)\n out = 0.0\n}\n\
               v -> out\n\
               idle -> out\n";
    let mut eng = build(src);
    let slots: Vec<_> = eng.manifest().knobs.iter().map(|k| k.slot).collect();
    render(&mut eng, 256, 128);
    assert_eq!(eng.tap()[slots[0]], 0.0);
    eng.set_param("v.k", 1.0).unwrap();
    eng.set_param("idle.k", 0.5).unwrap();
    let mut last = 0.0;
    for _ in 0..10 {
        let heard = *render(&mut eng, 128, 128).last().unwrap();
        assert!(heard > last && heard < 0.95, "mid-glide: {heard}");
        assert_eq!(eng.tap()[slots[0]] as f32, heard);
        last = heard;
    }
    assert_eq!(eng.tap()[slots[1]], 0.5);
}

/// By its index a knob is the one its address names, in the order of the file, and
/// what cannot be set leaves it where it was.
#[test]
fn a_knob_is_set_by_its_index() {
    let src = "process a(note) {\n x = param.lin(0.0, 1.0) 0.25\n y = param.log(1.0, 100.0) 10.0\n out = x + y * 100.0 + sine(note) * 0.0\n}\n\
               process b() {\n n = param.step(0, 8) 3\n x = param.lin(0.0, 1.0) 0.5\n out = n * 0.001 + x * 0.0001\n}\n\
               \"0.5\" -> b.x\n\
               a -> out\n\
               b -> out\n";
    let (mut by_index, mut by_name) = (build(src), build(src));
    let knobs = by_index.manifest().knobs.clone();
    let order: Vec<_> = knobs.iter().map(|k| (k.address.as_str(), k.spec.range.unwrap(), k.spec.default)).collect();
    assert_eq!(order, [("a.x", (0.0, 1.0), 0.25), ("a.y", (1.0, 100.0), 10.0), ("b.n", (0.0, 8.0), 3.0), ("b.x", (0.0, 1.0), 0.5)]);
    let sets = [(0, 0.75, true), (1, 42.0, true), (2, 5.4, true), (3, 0.9, false), (4, 1.0, false), (0, 7.0, false), (1, f32::NAN, false)];
    for (k, value, taken) in sets {
        let name = knobs.get(k).map_or("no.such", |k| &k.address);
        let (index, name) = (by_index.set_knob(k, value), by_name.set_param(name, value));
        assert_eq!(index.is_ok(), taken, "{k} to {value}: {index:?}");
        assert!(index == name || k == 4 || value.is_nan(), "{index:?} and {name:?}");
        let (heard, want) = (render(&mut by_index, 64, 64), render(&mut by_name, 64, 64));
        assert_eq!(heard, want, "{k} to {value}");
    }
    // A hand's line is 20 ms at most.
    let settled = 0.75 + 42.0 * 100.0 + (5.0 * 0.001 + 0.5 * 0.0001);
    assert_eq!(*render(&mut by_index, 960, 64).last().unwrap(), settled);
}

#[test]
fn a_poly_knob_reads_from_the_newest_note() {
    // Each pool slot smooths its own copy, and only while it sounds: when e3
    // starts, c3's copy has long arrived at 1 and e3's sets off from the
    // default. The voice is the two copies' sum.
    let src = "tempo = 120bpm\nprocess v(note, gate) voices 2 {\n k = param.lin(0.0, 1.0) 0.2 |> smooth(20ms)\n out = k\n}\n\
               \"~ c3 e3 _\" -> v -> out\n";
    let mut eng = build(src);
    let slot = eng.manifest().knobs[0].slot;
    render(&mut eng, 12_800, 128);
    eng.set_param("v.k", 1.0).unwrap();
    assert_eq!(eng.tap()[slot], 1.0, "nothing sounds: the value it is set to");
    let c3 = *render(&mut eng, 35_200, 128).last().unwrap();
    assert!((c3 - 1.0).abs() < 1e-4, "c3 alone, arrived: {c3}");
    let heard = *render(&mut eng, 256, 128).last().unwrap();
    assert!(heard > c3 + 0.2 && heard < c3 + 0.8, "e3 mid-glide: {heard}");
    assert!((eng.tap()[slot] as f32 - (heard - c3)).abs() < 1e-6);
}

#[test]
fn a_meter_covers_every_block_since_the_last_read() {
    // One loud sample at the top of the bar, then silence: read once in six
    // blocks, as the page does, the peak is still there and the RMS is the
    // mean over the six.
    let mut eng = build("process v(trig) { out = trig }\n\"1 ~ ~ ~\" -> v\nv -> out\n");
    render(&mut eng, 6 * 128, 128);
    let want = (1.0_f64 / 768.0).sqrt();
    let t = eng.tap().to_vec();
    assert_eq!((t[2], t[4]), (1.0, 1.0), "master and voice peak");
    assert!((t[3] - want).abs() < 1e-12 && (t[5] - want).abs() < 1e-12, "{t:?}");
    assert_eq!(eng.tap(), t, "no block since: the levels stand");
    render(&mut eng, 128, 128);
    assert_eq!(eng.tap()[2..6], [0.0; 4], "a read starts the meters over");
}

#[test]
fn a_send_only_voice_has_a_level() {
    let src = "process src() { out = (0.5, 0.25) }\nprocess fx(in: audio) { out = in * 0.0 }\nsrc -> fx\nfx -> out\n";
    let mut eng = build(src);
    render(&mut eng, 512, 128);
    let slots: Vec<_> = eng.manifest().voices.iter().map(|v| v.slot).collect();
    let t = eng.tap();
    assert_eq!((t[slots[0]], t[slots[1]]), (0.5, 0.0));
    assert!((t[slots[0] + 1] - (0.3125_f64 / 2.0).sqrt()).abs() < 1e-9, "RMS over both channels: {t:?}");
}

#[test]
fn the_keyboard_shows_on_the_voice_it_has() {
    let mut eng = build("process a(note, gate) { out = gate }\nprocess b(gate) { out = gate }\n\"c3\" -> a\na -> out\nb -> out\n");
    let slots: Vec<_> = eng.manifest().voices.iter().map(|v| v.slot + 2).collect();
    let live = |eng: &mut ArrangementEngine| {
        render(eng, 128, 128);
        let t = eng.tap();
        [t[slots[0]], t[slots[1]]]
    };
    eng.arm(Some(0), false);
    assert_eq!(live(&mut eng), [0.0, 0.0], "armed and idle: the pattern plays");
    eng.note_on(60);
    assert_eq!(live(&mut eng), [1.0, 0.0]);
    eng.note_off(60);
    assert_eq!(live(&mut eng), [0.0, 0.0]);
    eng.arm(Some(1), true);
    assert_eq!(live(&mut eng), [0.0, 1.0], "MIDI-only mutes the pattern while idle");
}

#[test]
fn a_day_into_the_session_the_playhead_and_the_events_are_exact() {
    // 25 h at 107 bpm, past 2^32 samples: 378 x 107 cycles are exactly
    // 11 520 000 x 378 samples (see the engine's own day-in test).
    let src = "tempo = 107bpm\nprocess v(trig) { out = trig }\n\"1 [1 1 1] ~ <1 0>\" -> v -> out\n";
    let mut eng = build(src);
    let start = 378 * 11_520_000_u64;
    assert!(start > u64::from(u32::MAX));
    let cps = eng.transport_snapshot().cycle_per_sample;
    eng.restore_transport(TransportSnapshot { sample_n: start, cycle_per_sample: cps });
    let early = eng.events(0, 0, 270_000);
    let late = eng.events(0, start, start + 270_000);
    let shifted: Vec<_> = late.iter().map(|e| StepEvent { onset: e.onset - start, end: e.end - start, ..*e }).collect();
    assert_eq!(shifted, early);

    let heard = render(&mut eng, 270_000, 128);
    let strikes: Vec<_> = (0..270_000).filter(|&n| heard[n as usize] != 0.0).map(|n| n + start).collect();
    assert_eq!(strikes, late.iter().map(|e| e.onset).collect::<Vec<_>>());
    let t = eng.tap();
    assert_eq!(t[0], (start + 270_000) as f64);
    assert!((t[1] - (378.0 * 107.0 + 270_000.0 * cps)).abs() < 1e-10, "cycle {}", t[1]);
}

#[cfg(feature = "hot-swap")]
#[test]
fn a_hot_swap_rebuilds_the_manifest_and_keeps_every_value() {
    let src = |pre: &str, cut: &str| {
        format!(
            "{pre}process v() {{\n    cut = param.lin(0.0, 1.0) 0.1 |> smooth(200ms)\n    mix = param.lin(0.0, 1.0) 0.2\n    out = cut + mix * 0.0\n}}\n{cut} -> v.cut\nv -> out\n"
        )
    };
    let (a, b) = (src("", "\"0.9\""), src("// moved\nprocess first() {\n    k = param.lin(0.0, 1.0) 0.7\n    out = k * 0.0\n}\n", "\"0.9 0.5\""));
    let mut old = build(&a);
    old.set_param("v.mix", 0.6).unwrap();
    render(&mut old, 40 * 128, 128);
    let before = old.tap().to_vec();
    let old_slot = old.manifest().knobs[0].slot;
    let glide = before[old_slot];
    assert!(glide > 0.2 && glide < 0.85, "mid-glide: {glide}");

    // As the hosts swap.
    let mut new = build(&b);
    new.restore_transport(old.transport_snapshot());
    let plan = new.plan_migration(&old);
    new.apply_migration(&mut old, &plan);

    let m = new.manifest().clone();
    let knobs: Vec<_> = m.knobs.iter().map(|k| k.address.as_str()).collect();
    assert_eq!(knobs, ["first.k", "v.cut", "v.mix"]);
    let s = m.routes[0].span.unwrap();
    assert_eq!(&b[s.start as usize..s.end as usize], "\"0.9 0.5\"");
    let after = new.tap().to_vec();
    assert_eq!(after[..2], before[..2], "the playhead");
    assert_eq!(after[m.knobs[1].slot], glide, "the knob goes on from where it was");
    assert_eq!(after[m.knobs[2].slot], f64::from(0.6_f32), "a knob set by hand");
    // One block on, both have moved by the same step.
    render(&mut old, 128, 128);
    render(&mut new, 128, 128);
    let moved = new.tap()[m.knobs[1].slot];
    assert!(moved > glide);
    assert_eq!(moved, old.tap()[old_slot], "the same step");
}
