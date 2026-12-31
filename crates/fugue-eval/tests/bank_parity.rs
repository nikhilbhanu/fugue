//! Bank ⇄ hand-written parity for the reverb of `docs/DESIGN.md §14` (Acceptance).
//!
//! That section pins the parity criterion: the
//! width-8 **bank** form of the reverb and the hand-written scalar form (eight
//! explicit `d1_0…s4_7` wires per diffuser stage, an 8-binding feedback block,
//! explicit `sum((…) * H8[k])` rows) must render **bit-identical** audio through
//! `fugue_eval::Engine` — both stereo channels, sample for sample, over ≥ 4·SR
//! samples of the same deterministic input.
//!
//! Node counts are pinned per form but are **not** equal (773 vs 1080). The
//! vectorized `* [1,-1,…]` flip lowers to a per-lane `Mul`×`Const` on all eight
//! lanes — including the identity `* 1.0` on every un-flipped lane — whereas the
//! hand form's scalar `* -1.0` folds to a single `Gain{-1.0}` on the flipped
//! lanes only, with un-flipped lanes carrying no node at all. And `mix(H8)` gives each
//! coefficient one `Gain`, where a row `H8[k]` is a list: a `Const` and a `Mul`
//! each, 320 more nodes over forty rows. Different op kinds, but `x * 1.0 == x`,
//! `x * -1.0 == -x` and a gain is the same product, bit-exactly in IEEE-754 —
//! so the audio matches to the last bit.
//! Identity-level (name) equality is *not* asserted: binding names differ by
//! construction.
//!
//! Structural mirroring is what makes bit-identity reachable, so the hand form
//! is written to match the lowerer operation-for-operation:
//!   - delay-*then*-flip order within each diffuser stage;
//!   - the same `lpf(y|>mix(H8), damp, 0.5) * g` placement in the tank;
//!   - `sum((l0,…,l7) * H8[k])` rows folded left-to-right (lane 0..7), matching
//!     `mix(H8)`'s fold;
//!   - the stereo `out` folded `y0+y2+y4+y6` / `y1+y3+y5+y7`, matching the
//!     left-to-right fold of `mix(W)`'s two rows.
//!
//! Polarity flips land on exactly the lanes the bank flips: s2 {1,4,6},
//! s3 {0,3,5}, s4 {2,4,7}. Un-flipped lanes carry no `* 1.0` (omitted).

use fugue_kernel::math;
use fugue_compiler::compile;
use fugue_eval::Engine;

const SR: f32 = 48_000.0;

/// The bank form, from `docs/DESIGN.md §14` (Acceptance).
const BANK_FORM: &str = r#"
H8 = hadamard(8)
W  = [[1,0,1,0,1,0,1,0],
      [0,1,0,1,0,1,0,1]]

process main(in: audio) {
    g    = 0.85
    damp = 5kHz

    s1 =  in |> fan(8) |> delay([7ms,3ms,12ms,5ms,14ms,2ms,10ms,6ms])  |> mix(H8)
    s2 = (s1 |> delay([23ms,13ms,29ms,17ms,11ms,26ms,15ms,21ms]))
             * [1,-1,1,1,-1,1,-1,1]                                     |> mix(H8)
    s3 = (s2 |> delay([42ms,55ms,29ms,49ms,33ms,59ms,38ms,51ms]))
             * [-1,1,1,-1,1,-1,1,1]                                     |> mix(H8)
    s4 = (s3 |> delay([78ms,61ms,104ms,88ms,69ms,96ms,58ms,110ms]))
             * [1,1,-1,1,-1,1,1,-1]                                     |> mix(H8)

    feedback {
        y = delay(s4 + lpf(y |> mix(H8), damp, 0.5) * g,
                  [120ms,128ms,139ms,149ms,158ms,172ms,184ms,198ms])
    }

    out = (y |> mix(W)) * 0.25
}
live -> main -> out
"#;

/// The hand-written scalar form: the same reverb with every lane written out.
/// Structurally mirrors `BANK_FORM` operation-for-operation (see the
/// module docstring) so the two render bit-identically.
const HAND_FORM: &str = r#"
H8 = hadamard(8)

process main(in: audio) {
    g    = 0.85
    damp = 5kHz

    // ── diffuser stage 1 — fan(8) → per-lane delay → mix(H8) ──
    d1_0 = delay(in, 7ms)
    d1_1 = delay(in, 3ms)
    d1_2 = delay(in, 12ms)
    d1_3 = delay(in, 5ms)
    d1_4 = delay(in, 14ms)
    d1_5 = delay(in, 2ms)
    d1_6 = delay(in, 10ms)
    d1_7 = delay(in, 6ms)
    s1_0 = sum((d1_0, d1_1, d1_2, d1_3, d1_4, d1_5, d1_6, d1_7) * H8[0])
    s1_1 = sum((d1_0, d1_1, d1_2, d1_3, d1_4, d1_5, d1_6, d1_7) * H8[1])
    s1_2 = sum((d1_0, d1_1, d1_2, d1_3, d1_4, d1_5, d1_6, d1_7) * H8[2])
    s1_3 = sum((d1_0, d1_1, d1_2, d1_3, d1_4, d1_5, d1_6, d1_7) * H8[3])
    s1_4 = sum((d1_0, d1_1, d1_2, d1_3, d1_4, d1_5, d1_6, d1_7) * H8[4])
    s1_5 = sum((d1_0, d1_1, d1_2, d1_3, d1_4, d1_5, d1_6, d1_7) * H8[5])
    s1_6 = sum((d1_0, d1_1, d1_2, d1_3, d1_4, d1_5, d1_6, d1_7) * H8[6])
    s1_7 = sum((d1_0, d1_1, d1_2, d1_3, d1_4, d1_5, d1_6, d1_7) * H8[7])

    // ── diffuser stage 2 — delay → flip {1,4,6} → mix(H8) ──
    d2_0 = delay(s1_0, 23ms)
    d2_1 = delay(s1_1, 13ms)
    d2_2 = delay(s1_2, 29ms)
    d2_3 = delay(s1_3, 17ms)
    d2_4 = delay(s1_4, 11ms)
    d2_5 = delay(s1_5, 26ms)
    d2_6 = delay(s1_6, 15ms)
    d2_7 = delay(s1_7, 21ms)
    f2_0 = d2_0
    f2_1 = d2_1 * -1.0
    f2_2 = d2_2
    f2_3 = d2_3
    f2_4 = d2_4 * -1.0
    f2_5 = d2_5
    f2_6 = d2_6 * -1.0
    f2_7 = d2_7
    s2_0 = sum((f2_0, f2_1, f2_2, f2_3, f2_4, f2_5, f2_6, f2_7) * H8[0])
    s2_1 = sum((f2_0, f2_1, f2_2, f2_3, f2_4, f2_5, f2_6, f2_7) * H8[1])
    s2_2 = sum((f2_0, f2_1, f2_2, f2_3, f2_4, f2_5, f2_6, f2_7) * H8[2])
    s2_3 = sum((f2_0, f2_1, f2_2, f2_3, f2_4, f2_5, f2_6, f2_7) * H8[3])
    s2_4 = sum((f2_0, f2_1, f2_2, f2_3, f2_4, f2_5, f2_6, f2_7) * H8[4])
    s2_5 = sum((f2_0, f2_1, f2_2, f2_3, f2_4, f2_5, f2_6, f2_7) * H8[5])
    s2_6 = sum((f2_0, f2_1, f2_2, f2_3, f2_4, f2_5, f2_6, f2_7) * H8[6])
    s2_7 = sum((f2_0, f2_1, f2_2, f2_3, f2_4, f2_5, f2_6, f2_7) * H8[7])

    // ── diffuser stage 3 — delay → flip {0,3,5} → mix(H8) ──
    d3_0 = delay(s2_0, 42ms)
    d3_1 = delay(s2_1, 55ms)
    d3_2 = delay(s2_2, 29ms)
    d3_3 = delay(s2_3, 49ms)
    d3_4 = delay(s2_4, 33ms)
    d3_5 = delay(s2_5, 59ms)
    d3_6 = delay(s2_6, 38ms)
    d3_7 = delay(s2_7, 51ms)
    f3_0 = d3_0 * -1.0
    f3_1 = d3_1
    f3_2 = d3_2
    f3_3 = d3_3 * -1.0
    f3_4 = d3_4
    f3_5 = d3_5 * -1.0
    f3_6 = d3_6
    f3_7 = d3_7
    s3_0 = sum((f3_0, f3_1, f3_2, f3_3, f3_4, f3_5, f3_6, f3_7) * H8[0])
    s3_1 = sum((f3_0, f3_1, f3_2, f3_3, f3_4, f3_5, f3_6, f3_7) * H8[1])
    s3_2 = sum((f3_0, f3_1, f3_2, f3_3, f3_4, f3_5, f3_6, f3_7) * H8[2])
    s3_3 = sum((f3_0, f3_1, f3_2, f3_3, f3_4, f3_5, f3_6, f3_7) * H8[3])
    s3_4 = sum((f3_0, f3_1, f3_2, f3_3, f3_4, f3_5, f3_6, f3_7) * H8[4])
    s3_5 = sum((f3_0, f3_1, f3_2, f3_3, f3_4, f3_5, f3_6, f3_7) * H8[5])
    s3_6 = sum((f3_0, f3_1, f3_2, f3_3, f3_4, f3_5, f3_6, f3_7) * H8[6])
    s3_7 = sum((f3_0, f3_1, f3_2, f3_3, f3_4, f3_5, f3_6, f3_7) * H8[7])

    // ── diffuser stage 4 — delay → flip {2,4,7} → mix(H8) ──
    d4_0 = delay(s3_0, 78ms)
    d4_1 = delay(s3_1, 61ms)
    d4_2 = delay(s3_2, 104ms)
    d4_3 = delay(s3_3, 88ms)
    d4_4 = delay(s3_4, 69ms)
    d4_5 = delay(s3_5, 96ms)
    d4_6 = delay(s3_6, 58ms)
    d4_7 = delay(s3_7, 110ms)
    f4_0 = d4_0
    f4_1 = d4_1
    f4_2 = d4_2 * -1.0
    f4_3 = d4_3
    f4_4 = d4_4 * -1.0
    f4_5 = d4_5
    f4_6 = d4_6
    f4_7 = d4_7 * -1.0
    s4_0 = sum((f4_0, f4_1, f4_2, f4_3, f4_4, f4_5, f4_6, f4_7) * H8[0])
    s4_1 = sum((f4_0, f4_1, f4_2, f4_3, f4_4, f4_5, f4_6, f4_7) * H8[1])
    s4_2 = sum((f4_0, f4_1, f4_2, f4_3, f4_4, f4_5, f4_6, f4_7) * H8[2])
    s4_3 = sum((f4_0, f4_1, f4_2, f4_3, f4_4, f4_5, f4_6, f4_7) * H8[3])
    s4_4 = sum((f4_0, f4_1, f4_2, f4_3, f4_4, f4_5, f4_6, f4_7) * H8[4])
    s4_5 = sum((f4_0, f4_1, f4_2, f4_3, f4_4, f4_5, f4_6, f4_7) * H8[5])
    s4_6 = sum((f4_0, f4_1, f4_2, f4_3, f4_4, f4_5, f4_6, f4_7) * H8[6])
    s4_7 = sum((f4_0, f4_1, f4_2, f4_3, f4_4, f4_5, f4_6, f4_7) * H8[7])

    // ── feedback tank — eight lines, each reading sum((y0..y7) * H8[k]) ──
    feedback {
        y0 = delay(s4_0 + lpf(sum((y0,y1,y2,y3,y4,y5,y6,y7) * H8[0]), damp, 0.5) * g, 120ms);
        y1 = delay(s4_1 + lpf(sum((y0,y1,y2,y3,y4,y5,y6,y7) * H8[1]), damp, 0.5) * g, 128ms);
        y2 = delay(s4_2 + lpf(sum((y0,y1,y2,y3,y4,y5,y6,y7) * H8[2]), damp, 0.5) * g, 139ms);
        y3 = delay(s4_3 + lpf(sum((y0,y1,y2,y3,y4,y5,y6,y7) * H8[3]), damp, 0.5) * g, 149ms);
        y4 = delay(s4_4 + lpf(sum((y0,y1,y2,y3,y4,y5,y6,y7) * H8[4]), damp, 0.5) * g, 158ms);
        y5 = delay(s4_5 + lpf(sum((y0,y1,y2,y3,y4,y5,y6,y7) * H8[5]), damp, 0.5) * g, 172ms);
        y6 = delay(s4_6 + lpf(sum((y0,y1,y2,y3,y4,y5,y6,y7) * H8[6]), damp, 0.5) * g, 184ms);
        y7 = delay(s4_7 + lpf(sum((y0,y1,y2,y3,y4,y5,y6,y7) * H8[7]), damp, 0.5) * g, 198ms)
    }

    out = ((y0 + y2 + y4 + y6) * 0.25, (y1 + y3 + y5 + y7) * 0.25)
}
live -> main -> out
"#;

/// A deterministic mono excitation: a unit impulse to ring the tank, then a
/// low sine so the recirculating energy keeps being fed. Fully reproducible —
/// both engines see the identical f32 sequence.
fn excitation(n: usize) -> f32 {
    if n == 0 {
        1.0
    } else {
        math::sin(core::f32::consts::TAU * 110.0 * n as f32 / SR) * 0.25
    }
}

/// Compile `src`, build an `Engine`, and render `frames` samples of the
/// deterministic excitation into an interleaved stereo buffer.
fn render_stereo(src: &str, frames: usize) -> Vec<f32> {
    let patch = compile(src).unwrap_or_else(|e| {
        panic!(
            "compile failed: {}",
            e.iter().map(|d| d.message.clone()).collect::<Vec<_>>().join("; ")
        )
    });
    let mut eng = Engine::build(&patch.ir, SR).unwrap();
    assert_eq!(eng.input_arity(), 1, "reverb takes one audio input");
    assert_eq!(eng.output_arity(), 2, "reverb is stereo");

    let input: Vec<f32> = (0..frames).map(excitation).collect();
    let mut out = vec![0.0_f32; frames * 2];
    eng.step_block(&input, &mut out, frames);
    out
}

fn count_mems(src: &str) -> usize {
    let patch = compile(src).unwrap();
    patch
        .ir
        .graph
        .nodes
        .iter()
        .filter(|nd| nd.op.kind_tag() == "mem")
        .count()
}

fn node_count(src: &str) -> usize {
    compile(src).unwrap().ir.graph.nodes.len()
}

fn output_count(src: &str) -> usize {
    compile(src).unwrap().ir.graph.outputs.len()
}

#[test]
fn bank_and_hand_reverb_render_bit_identical() {
    // ≥ 4·SR samples so the recirculating tail (198 ms max line) cycles many
    // times and any per-lane arithmetic drift would compound and show.
    let frames = 4 * SR as usize; // 192_000
    let bank = render_stereo(BANK_FORM, frames);
    let hand = render_stereo(HAND_FORM, frames);

    assert_eq!(bank.len(), hand.len());
    let mut first_diff: Option<(usize, f32, f32)> = None;
    let mut diff_count = 0usize;
    for (i, (a, b)) in bank.iter().zip(hand.iter()).enumerate() {
        if a.to_bits() != b.to_bits() {
            diff_count += 1;
            if first_diff.is_none() {
                first_diff = Some((i, *a, *b));
            }
        }
    }
    assert!(
        first_diff.is_none(),
        "bank vs hand diverged at {diff_count} of {} samples; first at interleaved index {:?} \
         (channel {}, frame {}): bank={} (0x{:08x}) hand={} (0x{:08x})",
        bank.len(),
        first_diff.map(|(i, _, _)| i),
        first_diff.map(|(i, _, _)| i % 2).unwrap_or(0),
        first_diff.map(|(i, _, _)| i / 2).unwrap_or(0),
        first_diff.map(|(_, a, _)| a).unwrap_or(0.0),
        first_diff.map(|(_, a, _)| a.to_bits()).unwrap_or(0),
        first_diff.map(|(_, _, b)| b).unwrap_or(0.0),
        first_diff.map(|(_, _, b)| b.to_bits()).unwrap_or(0),
    );

    // Both forms must actually produce signal (guards against a silent tie).
    let peak = bank.iter().fold(0.0_f32, |m, s| m.max(s.abs()));
    assert!(peak.is_finite() && peak > 0.01, "reverb produced no signal (peak {peak})");
}

#[test]
fn pinned_node_counts_and_shape() {
    // Bank form: pinned by crates/fugue-compiler/tests/lower.rs::north_star_reverb_lowers.
    assert_eq!(node_count(BANK_FORM), 773, "bank-form node count");
    // Hand form: no per-lane `* 1.0` on un-flipped lanes, and a `Const` for
    // each number of its forty rows. Measured, then pinned.
    assert_eq!(node_count(HAND_FORM), 1080, "hand-form node count");

    // Both are stereo with an eight-line tank.
    assert_eq!(output_count(BANK_FORM), 2, "bank form is stereo");
    assert_eq!(output_count(HAND_FORM), 2, "hand form is stereo");
    assert_eq!(count_mems(BANK_FORM), 8, "bank form has 8 feedback Mems");
    assert_eq!(count_mems(HAND_FORM), 8, "hand form has 8 feedback Mems");
}
