//! Stereo input ports (docs/DESIGN.md §17): a port declared `(audio, audio)`
//! arrives two wide through the routing seam and the live feed, while a port
//! declared `audio` still folds its sources to one lane.

use fugue_kernel::math;
use fugue_eval::arrangement::{ArrangementEngine, build_arrangement_from_module};

const SR: f32 = 48_000.0;
const BLOCK: usize = 128;

fn engine(src: &str) -> ArrangementEngine {
    let module = fugue_compiler::compile_to_module(src)
        .unwrap_or_else(|e| panic!("compile failed: {:?}", e.iter().map(|d| &d.message).collect::<Vec<_>>()));
    build_arrangement_from_module(&module, SR).expect("build")
}

/// Render `blocks` blocks as `(left, right)`; a mono master repeats its lane.
fn render(e: &mut ArrangementEngine, blocks: usize) -> (Vec<f32>, Vec<f32>) {
    let oa = e.output_arity();
    let mut buf = vec![0.0_f32; BLOCK * oa];
    let (mut l, mut r) = (Vec::new(), Vec::new());
    for _ in 0..blocks {
        e.step_block(&mut buf);
        for frame in buf.chunks(oa) {
            l.push(frame[0]);
            r.push(frame[oa - 1]);
        }
    }
    (l, r)
}

fn bits(xs: &[f32]) -> Vec<u32> {
    xs.iter().map(|x| x.to_bits()).collect()
}

fn peak(xs: &[f32]) -> f32 {
    xs.iter().fold(0.0, |m, x| m.max(x.abs()))
}

const WIDE: &str = "process bus(in: (audio, audio)) -> (audio, audio) { out = in }\n";

#[test]
fn a_mono_source_feeds_both_sides_identically() {
    let src = format!("process m() {{ out = sine(220Hz) * 0.5 }}\n{WIDE}m -> bus\nbus -> out\n");
    let (l, r) = render(&mut engine(&src), 40);
    let direct = render(&mut engine("process m() { out = sine(220Hz) * 0.5 }\nm -> out"), 40).0;
    assert!(peak(&l) > 0.4);
    assert_eq!(bits(&l), bits(&r), "both sides carry the mono source");
    assert_eq!(bits(&l), bits(&direct), "at unity, as the master bus broadcasts it");
}

#[test]
fn a_stereo_source_keeps_its_sides() {
    let src = format!("process s() {{ out = (sine(220Hz) * 0.5, 0.0) }}\n{WIDE}s -> bus\nbus -> out\n");
    let (l, r) = render(&mut engine(&src), 40);
    assert!(peak(&l) > 0.4, "the left side arrives");
    assert_eq!(peak(&r), 0.0, "a left-only source stays left-only");

    let both = format!(
        "process s() {{ out = (sine(220Hz) * 0.5, sine(330Hz) * 0.25) }}\n{WIDE}s -> bus\nbus -> out\n"
    );
    let (l, r) = render(&mut engine(&both), 40);
    let (dl, dr) = render(&mut engine("process s() { out = (sine(220Hz) * 0.5, sine(330Hz) * 0.25) }\ns -> out"), 40);
    assert_eq!((bits(&l), bits(&r)), (bits(&dl), bits(&dr)), "each side passes untouched");
}

#[test]
fn mixed_sources_sum_per_side() {
    let voices = "process a() { out = (sine(220Hz) * 0.5, 0.0) }\n\
                  process b() { out = (0.0, sine(330Hz) * 0.25) }\n\
                  process m() { out = sine(110Hz) * 0.125 }\n";
    let src = format!("{voices}{WIDE}a -> bus\nb -> bus\nm -> bus\nbus -> out\n");
    let (l, r) = render(&mut engine(&src), 40);
    let only = |body: &str| render(&mut engine(&format!("process x() {{ out = {body} }}\nx -> out")), 40).0;
    let (a, b, m) = (only("sine(220Hz) * 0.5"), only("sine(330Hz) * 0.25"), only("sine(110Hz) * 0.125"));
    for i in 0..l.len() {
        assert!((l[i] - (a[i] + m[i])).abs() < 1e-6, "left = a + m at {i}");
        assert!((r[i] - (b[i] + m[i])).abs() < 1e-6, "right = b + m at {i}");
    }
}

#[test]
fn an_audio_port_still_folds_to_mono() {
    let src = "process s() { out = (sine(220Hz) * 0.5, sine(330Hz) * 0.25) }\n\
               process fx(in: audio) { out = in }\ns -> fx\nfx -> out\n";
    let (folded, right) = render(&mut engine(src), 40);
    assert_eq!(bits(&folded), bits(&right), "one lane, broadcast to the master");
    let (dl, dr) = render(&mut engine("process s() { out = (sine(220Hz) * 0.5, sine(330Hz) * 0.25) }\ns -> out"), 40);
    for i in 0..folded.len() {
        assert_eq!(folded[i].to_bits(), ((dl[i] + dr[i]) * 0.5).to_bits(), "average of the sides at {i}");
    }
}

/// A wide port beside a narrow one: the narrow port's lane sits after both
/// lanes of the wide one, and each send lands on its own port.
#[test]
fn a_port_after_a_wide_port_reads_its_own_lane() {
    let src = "process s() { out = (sine(220Hz) * 0.5, 0.0) }\n\
               process k() { out = sine(55Hz) * 0.25 }\n\
               process fx(in: (audio, audio), key: audio) { out = (in[0], in[1] + key) }\n\
               s -> fx\nk -> fx.key\nfx -> out\n";
    let (l, r) = render(&mut engine(src), 40);
    let s = render(&mut engine("process s() { out = sine(220Hz) * 0.5 }\ns -> out"), 40).0;
    let k = render(&mut engine("process k() { out = sine(55Hz) * 0.25 }\nk -> out"), 40).0;
    assert_eq!(bits(&l), bits(&s), "left lane of `in`");
    assert_eq!(bits(&r), bits(&k), "the right lane of `in` is silent, `key` arrives on its own");
}

/// A lane the body never reads still exists in the engine, so stepping
/// neither panics nor shifts the lanes after it.
#[test]
fn an_unread_lane_keeps_its_place() {
    let src = "process s() { out = (0.0, sine(220Hz) * 0.5) }\n\
               process fx(in: (audio, audio)) { out = in[1] }\ns -> fx\nfx -> out\n";
    let got = render(&mut engine(src), 40).0;
    let want = render(&mut engine("process s() { out = sine(220Hz) * 0.5 }\ns -> out"), 40).0;
    assert_eq!(bits(&got), bits(&want));

    let two = "process s() { out = sine(220Hz) * 0.5 }\n\
               process fx(a: audio, b: audio) { out = b }\nlive -> fx.a\ns -> fx.b\nfx -> out\n";
    assert_eq!(bits(&render(&mut engine(two), 40).0), bits(&want));
}

#[test]
fn the_live_feed_reaches_both_sides_of_a_wide_port() {
    let mut e = engine(&format!("{WIDE}live -> bus -> out\n"));
    let live: Vec<f32> = (0..BLOCK).map(|i| (i as f32 / 64.0) - 1.0).collect();
    let mut out = vec![0.0_f32; BLOCK * 2];
    e.step_block_live(&live, &mut out);
    for f in 0..BLOCK {
        assert_eq!(out[f * 2].to_bits(), live[f].to_bits(), "left at {f}");
        assert_eq!(out[f * 2 + 1].to_bits(), live[f].to_bits(), "right at {f}");
    }
}

// ── one detector from both sides ────────────────────────────────────────

/// The bus compressor written on the surface: one detector, the larger of the
/// two sides, and one gain applied to both. `PER_SIDE` is the same compressor
/// lifted lane by lane, which is what a stage applied to a two-wide signal does.
const LINKED: &str = "process bus(in: (audio, audio)) -> (audio, audio) {\n\
    att = 1.0 - exp(0.0 - 1Hz / (0.002 * sr))\n\
    rel = 1.0 - exp(0.0 - 1Hz / (0.100 * sr))\n\
    x = max(abs(in[0]), abs(in[1]))\n\
    feedback e = e + (x - e) * lerp(rel, att, x > e)\n\
    out = in * pow(max(e / 0.1, 1.0), 1.0 / 4.0 - 1.0)\n}\n";
const PER_SIDE: &str = "process bus(in: (audio, audio)) -> (audio, audio) {\n\
    att = 1.0 - exp(0.0 - 1Hz / (0.002 * sr))\n\
    rel = 1.0 - exp(0.0 - 1Hz / (0.100 * sr))\n\
    x = abs(in)\n\
    feedback e = e + (x - e) * lerp(rel, att, x > e)\n\
    out = in * pow(max(e / 0.1, 1.0), 1.0 / 4.0 - 1.0)\n}\n";

/// Steady DC, left at 0 dB and right at −20 dB, so only the left is over the
/// −20 dB threshold: the linked gain is the one the left side
/// alone asks for, 4:1 over 20 dB = −15 dB, on both sides.
#[test]
fn a_linked_detector_gives_both_sides_the_same_gain() {
    let src = format!("process s() {{ out = (1.0, 0.1) }}\n{LINKED}s -> bus\nbus -> out\n");
    let (l, r) = render(&mut engine(&src), 400);
    let (l, r) = (*l.last().unwrap(), *r.last().unwrap());
    let want = math::pow(10.0_f32, -15.0 / 20.0);
    assert!((l - want).abs() < 1e-4, "left settles at −15 dB: {l} vs {want}");
    assert!((r / l - 0.1).abs() < 1e-6, "the 20 dB between the sides is kept: {}", r / l);

    // A detector per side leaves the quiet side alone and closes the gap.
    let src = format!("process s() {{ out = (1.0, 0.1) }}\n{PER_SIDE}s -> bus\nbus -> out\n");
    let (l, r) = render(&mut engine(&src), 400);
    let ratio = r.last().unwrap() / l.last().unwrap();
    assert!((ratio - 0.1 / want).abs() < 1e-3, "per-side gain narrows the image: {ratio}");
}

/// A burst on the left only: the right side, a steady tone under the
/// threshold, is turned down with it sample for sample.
#[test]
fn a_one_sided_transient_ducks_both_sides() {
    let voices = "process hit() { out = (lerp(0.0, 0.9, phasor(2Hz) < 0.25), 0.0) }\n\
                  process bed() { out = (0.0, 0.05) }\n";
    let wet = format!("{voices}{LINKED}hit -> bus\nbed -> bus\nbus -> out\n");
    let dry = format!("{voices}{WIDE}hit -> bus\nbed -> bus\nbus -> out\n");
    let (wl, wr) = render(&mut engine(&wet), 375);
    let (dl, dr) = render(&mut engine(&dry), 375);
    let mut ducked = 0;
    for i in 0..wl.len() {
        assert_eq!(dr[i], 0.05, "the bed is steady going in");
        let gain = wr[i] / dr[i];
        if dl[i] != 0.0 {
            assert!((wl[i] / dl[i] - gain).abs() < 1e-6, "one gain for both sides at {i}");
        }
        ducked += usize::from(gain < 0.7);
    }
    assert!(ducked > 4_800, "the left burst turns the right side down ({ducked} samples)");
    assert!(wr[BLOCK * 375 - 1] > 0.049, "and the bed recovers between bursts");
}

// ── hot-swap across a width change ──────────────────────────────────────

/// Widening or narrowing a port is a structural edit (docs/DESIGN.md §17):
/// the planner reports a hard cut, and the new engine renders the new width
/// from the first block.
#[cfg(feature = "hot-swap")]
#[test]
fn a_port_width_edit_is_a_structural_swap() {
    let voices = "process s() { out = (sine(220Hz) * 0.5, 0.0) }\n";
    let narrow = format!("{voices}process fx(in: audio) {{ out = in |> lpf(2kHz, 0.7) }}\ns -> fx\nfx -> out\n");
    let wide = format!("{voices}process fx(in: (audio, audio)) {{ out = in |> lpf(2kHz, 0.7) }}\ns -> fx\nfx -> out\n");
    for (from, to, is_wide) in [(&narrow, &wide, true), (&wide, &narrow, false)] {
        let mut old = engine(from);
        render(&mut old, 40);
        let mut new = engine(to);
        let plan = new.plan_migration(&old);
        assert!(plan.structural, "a width edit is a hard cut");
        new.apply_migration(&mut old, &plan);
        let (l, r) = render(&mut new, 40);
        assert!(peak(&l) > 0.1, "the new engine sounds");
        if is_wide {
            assert!(peak(&r) < 1e-6, "the left-only source is left-only again");
        } else {
            assert_eq!(bits(&l), bits(&r), "the fold is back");
        }
    }
}

/// The re-widened voice carries no state across the cut: an oscillator whose
/// identity the width edit leaves alone still restarts, so the first block
/// after the swap is a freshly built engine's first block, bit for bit.
#[cfg(feature = "hot-swap")]
#[test]
fn a_port_width_edit_carries_no_state_into_the_rewidened_voice() {
    let fx = |port: &str| {
        format!("process s() {{ out = sine(110Hz) }}\nprocess fx(in: {port}) {{ out = in * 0.0 + sine(330Hz) * 0.5 }}\ns -> fx\nfx -> out\n")
    };
    let mut old = engine(&fx("audio"));
    render(&mut old, 7);
    let mut new = engine(&fx("(audio, audio)"));
    let plan = new.plan_migration(&old);
    assert!(plan.structural);
    new.apply_migration(&mut old, &plan);
    let (l, _) = render(&mut new, 1);
    let (fresh, _) = render(&mut engine(&fx("(audio, audio)")), 1);
    assert_eq!(bits(&l), bits(&fresh), "the voice starts fresh");
    // The same edit with the port untouched carries the phase on.
    let mut old = engine(&fx("audio"));
    render(&mut old, 7);
    let mut same = engine(&fx("audio"));
    let plan = same.plan_migration(&old);
    assert!(plan.structural);
    same.apply_migration(&mut old, &plan);
    assert_ne!(bits(&render(&mut same, 1).0), bits(&render(&mut engine(&fx("audio")), 1).0));
}
