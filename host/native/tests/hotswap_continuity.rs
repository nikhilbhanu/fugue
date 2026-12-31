//! Hot-swap drops no samples.
//!
//! The property: a hot-swap is sample-continuous. Take a stateful patch
//! with a running pattern, swap it for a rebuild of the same source, and
//! compare the post-swap output against a reference engine that never
//! swaps. The two streams must be bit-identical: every node, the poly pool
//! and the transport carry.
//!
//! This is the integration test for the native `commit_swap` path:
//! `fugue-eval` covers `plan_migration` / `apply_migration` on their own,
//! but not the two queues, the transport carry or the `mem::replace` of the
//! active engine. This test drives the
//! full sequence the audio thread runs: pop → carry transport → migrate →
//! swap engines → push the outgoing engine.

use fugue_eval::arrangement::ArrangementEngine;
use rtrb::RingBuffer;
use fugue_host::swap::{Build, Swap, commit_swap};

const BUILD: Build = Build { input: false, out_cap: 2 };
const BLOCK: usize = 128;

/// Filter and envelope state, and a pattern whose onsets land mid-block, so
/// a dropped carry of any of them shows.
const SRC: &str = r#"
tempo = 135bpm
process main(gate) {
    out = saw_naive(220Hz) * ar(2ms, 60ms, gate) |> lpf(1500Hz, 2.0)
}
"1 ~ 1 1 ~ 1 ~ ~" -> main
main -> out
"#;

fn engine() -> ArrangementEngine {
    BUILD.engine(&fugue_compiler::compile_to_module(SRC).unwrap()).unwrap()
}

/// Step `a` and `b` one block each and return both outputs' bits.
fn step(a: &mut ArrangementEngine, b: &mut ArrangementEngine) -> ([u32; BLOCK], [u32; BLOCK]) {
    let (mut x, mut y) = ([0.0_f32; BLOCK], [0.0_f32; BLOCK]);
    a.step_block(&mut x);
    b.step_block(&mut y);
    (x.map(f32::to_bits), y.map(f32::to_bits))
}

#[test]
fn commit_swap_preserves_sample_continuity() {
    let (mut active, mut oracle) = (engine(), engine());
    for _ in 0..37 {
        step(&mut active, &mut oracle);
    }

    // Off-thread, as the watcher does: plan against a stand-in build.
    let incoming = engine();
    let plan = incoming.plan_migration(&engine());
    assert!(plan.structural, "a rebuild of the same source carries every node");

    let (mut swap_writer, mut swap_reader) = RingBuffer::<Swap>::new(4);
    let (mut drop_writer, mut drop_reader) = RingBuffer::<Swap>::new(4);
    if swap_writer.push(Swap { engine: incoming, plan, map: None }).is_err() {
        panic!("swap queue should not be full on first push");
    }
    assert!(commit_swap(&mut active, &mut swap_reader, &mut drop_writer, None), "a swap was pending");

    let mut sounded = false;
    for n in 0..200 {
        let (a, o) = step(&mut active, &mut oracle);
        assert_eq!(a, o, "continuity violation in block {n} after the swap");
        sounded |= a.iter().any(|&b| f32::from_bits(b) != 0.0);
    }
    assert!(sounded, "the pattern must sound after the swap");

    assert!(drop_reader.pop().is_ok(), "commit_swap must push the outgoing engine on the drop queue");
    assert!(drop_reader.pop().is_err(), "the drop queue holds exactly one engine per swap");
}

#[test]
fn no_swap_pending_is_a_no_op() {
    let (mut active, mut oracle) = (engine(), engine());
    for _ in 0..37 {
        step(&mut active, &mut oracle);
    }
    let (_, mut swap_reader) = RingBuffer::<Swap>::new(4);
    let (mut drop_writer, mut drop_reader) = RingBuffer::<Swap>::new(4);
    assert!(!commit_swap(&mut active, &mut swap_reader, &mut drop_writer, None), "nothing was pending");
    assert!(drop_reader.pop().is_err(), "no swap → nothing on the drop queue");
    for n in 0..50 {
        let (a, o) = step(&mut active, &mut oracle);
        assert_eq!(a, o, "the no-op path changed engine state (block {n})");
    }
}

#[test]
#[allow(non_snake_case)] // `NOT` is intentional emphasis — negative control.
fn swap_target_with_default_state_is_NOT_continuous_without_migration() {
    // Negative control: replace the engine with a fresh build and no
    // migration. The output must differ from the oracle's, or the
    // continuity test above would pass vacuously.
    let (mut active, mut oracle) = (engine(), engine());
    for _ in 0..37 {
        step(&mut active, &mut oracle);
    }
    active = engine();
    let (a, o) = step(&mut active, &mut oracle);
    assert_ne!(a, o, "without migration the swap point must show a discontinuity");
}
