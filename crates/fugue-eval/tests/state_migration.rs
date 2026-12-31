//! State-migration tests for the hot-swap path.
//!
//! Verifies that `Engine::move_node_state` transfers per-node state by
//! value such that the destination engine continues from where the source
//! left off — sample-identical output at the swap boundary — including
//! when node indices differ between the two engines, and that an
//! out-of-bounds `NodeId` is a no-op rather than a panic. Which nodes are
//! paired is `SwapPlan::diff`'s job (tested in `fugue_eval::swap`).
//!
//! Knob values ride across a swap in `ArrangementEngine::apply_migration`;
//! they are not exercised here.
//!
//! ## Pattern: two-copies
//!
//! The API contract on `move_node_state` is that the *source* engine
//! is invalid for further `step` after the move. Tests therefore use
//! a "two copies" pattern: build engine `a` and a reference engine
//! `a_ref` from the same patch, step both through identical warm-up
//! input so they hold identical state, migrate `a → b`, then compare
//! `a_ref.step(x)` against `b.step(x)`. The drained `a` is not
//! touched after migration.

#![cfg(feature = "hot-swap")]

use fugue_compiler::compile;
use fugue_eval::Engine;
use fugue_module::NodeId;

const SR: f32 = 48_000.0;
const TOL: f32 = 1e-6;

// ── partial-overlap migration: same identities at different NodeIds ─────

/// `patch` with its nodes in reverse order, ids renumbered to match.
fn reversed(patch: &fugue_module::Patch) -> fugue_module::Patch {
    let n = patch.graph.nodes.len() as u32;
    let flip = |id: NodeId| NodeId(n - 1 - id.0);
    let mut p = patch.clone();
    p.graph.nodes.reverse();
    for (i, node) in p.graph.nodes.iter_mut().enumerate() {
        node.id = NodeId(i as u32);
    }
    for e in &mut p.graph.edges {
        e.from = flip(e.from);
        e.to = flip(e.to);
    }
    for id in p.graph.inputs.iter_mut().chain(p.graph.outputs.iter_mut()) {
        *id = flip(*id);
    }
    p
}

#[test]
fn migration_works_when_node_indices_differ() {
    // The successor holds the same nodes at different indices (here every
    // index is mirrored, so the delay's state moves to another slot). The
    // migration moves each node's state to wherever its twin now lives.
    let src = "process main(in: audio) { feedback y = in + @3(y) * 0.5\n out = y |> lpf(800Hz, 0.7) }\nlive -> main -> out";
    let patch = compile(src).unwrap().ir;
    let mirror = reversed(&patch);
    let n = patch.graph.nodes.len() as u32;

    let mut a = Engine::build(&patch, SR).unwrap();
    let mut a_ref = Engine::build(&patch, SR).unwrap();
    let mut b = Engine::build(&mirror, SR).unwrap();

    let mut o = [0.0_f32; 1];
    for &x in [0.5_f32, 0.7, -0.3, 0.4, 0.2].iter() {
        a.step(&[x], &mut o);
        a_ref.step(&[x], &mut o);
    }

    for i in 0..n {
        a.move_node_state(NodeId(i), &mut b, NodeId(n - 1 - i));
    }

    let probe = [0.6_f32, 0.0, 0.0, 0.0, -0.2, 0.0, 0.0, 0.0];
    let run = |e: &mut Engine| probe.map(|x| {
        let mut y = [0.0_f32; 1];
        e.step(&[x], &mut y);
        y[0].to_bits()
    });
    let want = run(&mut a_ref);
    assert_eq!(run(&mut b), want, "the mirrored engine carries on where `a` was");

    // Pairing by index instead moves each state into the wrong node, and the
    // audio shows it: the check above can fail.
    let mut c = Engine::build(&patch, SR).unwrap();
    let mut wrong = Engine::build(&mirror, SR).unwrap();
    for &x in [0.5_f32, 0.7, -0.3, 0.4, 0.2].iter() {
        c.step(&[x], &mut o);
    }
    for i in 0..n {
        c.move_node_state(NodeId(i), &mut wrong, NodeId(i));
    }
    assert_ne!(run(&mut wrong), want, "index pairing must not pass for identity pairing");
}

// ── identical stateful nodes keep a state each ──────────────────────────

#[test]
fn a_stateful_node_is_never_merged_with_its_twin() {
    // The engine merges repeated pure nodes, never ones with state: a
    // migration addresses each stateful node on its own. So carrying any
    // *one* twin's state must be heard. Were the pair merged, one of the two
    // ids would name a state nothing reads.
    use fugue_module::Op;
    for (src, twins) in [
        ("process main(in: audio) { out = in * 0.0 + noise(7) + noise(7) }\nlive -> main -> out", 2),
        ("process main(in: audio) { out = in * 0.0 + saw(220Hz) + saw(220Hz) }\nlive -> main -> out", 2),
        ("process main(in: audio) { out = in + @3(in) + @3(in) }\nlive -> main -> out", 2),
        ("process main(in: audio) { feedback a = in + a * 0.5\n feedback b = in + b * 0.5\n out = a + b }\nlive -> main -> out", 2),
    ] {
        let patch = compile(src).unwrap().ir;
        let stateful: Vec<NodeId> = patch
            .graph
            .nodes
            .iter()
            .filter(|n| matches!(n.op, Op::Stage { .. } | Op::Delay { .. } | Op::Mem { .. }))
            .map(|n| n.id)
            .collect();
        assert_eq!(stateful.len(), twins, "{src}");

        let run = |carry: Option<NodeId>| {
            let mut warm = Engine::build(&patch, SR).unwrap();
            let mut next = Engine::build(&patch, SR).unwrap();
            let mut o = [0.0_f32; 1];
            for x in [0.5_f32, 0.7, -0.3, 0.4, 0.2] {
                warm.step(&[x], &mut o);
            }
            if let Some(id) = carry {
                warm.move_node_state(id, &mut next, id);
            }
            [0.6_f32, 0.0, 0.0, 0.0].map(|x| {
                next.step(&[x], &mut o);
                o[0]
            })
        };
        let fresh = run(None);
        for id in stateful {
            assert_ne!(run(Some(id)), fresh, "{src}: node {id}'s state is not read");
        }
    }
}

// ── out-of-bounds NodeId silently no-ops ────────────────────────────────

#[test]
fn out_of_bounds_node_id_no_panic() {
    // The audio-thread contract: never panic. If a SwapPlan is stale and
    // references a NodeId that doesn't exist in one of the engines,
    // `move_node_state` must silently no-op rather than unwind (rtsan
    // would trip on the unwind).
    let src = "process main(in: audio) { out = in }\nlive -> main -> out";
    let patch = compile(src).unwrap().ir;
    let mut from = Engine::build(&patch, SR).unwrap();
    let mut into = Engine::build(&patch, SR).unwrap();

    // Way past the actual node count — must be a clean no-op.
    let bad = NodeId(9_999);
    from.move_node_state(bad, &mut into, NodeId(0));
    from.move_node_state(NodeId(0), &mut into, bad);
    from.move_node_state(bad, &mut into, bad);

    // The engines should still step correctly after — no state
    // corruption from the bad calls.
    let mut o = [0.0_f32; 1];
    into.step(&[0.5], &mut o);
    assert!((o[0] - 0.5).abs() < TOL, "into engine corrupted: out={}", o[0]);
}

// ── a buffer the edit makes longer or shorter ───────────────────────────

/// Send an impulse into `before`, swap to `after` half way, and list where the
/// output then rises: `(sample, value)`.
fn echoes(before: &str, after: &str, swap_at: usize, frames: usize) -> Vec<(usize, f32)> {
    use fugue_eval::arrangement::build_arrangement_from_module as build;
    let song = |body: &str| {
        let src = format!("process fx(in: audio) {{ {body} }}\nlive -> fx\nfx -> out");
        build(&fugue_compiler::compile_to_module(&src).unwrap(), SR).unwrap()
    };
    let (mut old, mut new) = (song(before), song(after));
    let mut out = [0.0];
    for i in 0..swap_at {
        old.step_block_live(&[f32::from(u8::from(i == 0))], &mut out);
    }
    new.restore_transport(old.transport_snapshot());
    let plan = new.plan_migration(&old);
    new.apply_migration(&mut old, &plan);
    let mut heard = Vec::new();
    for i in swap_at..frames {
        new.step_block_live(&[0.0], &mut out);
        assert!(out[0].is_finite());
        if out[0].abs() > 0.3 {
            heard.push((i, out[0]));
        }
    }
    // What is left of the old engine still plays.
    old.step_block_live(&[1.0], &mut out);
    heard
}

#[test]
fn an_edited_delay_keeps_its_sound() {
    // Each stage at 10 ms and at 100 ms (rings of 512 and 8192 samples).
    // The impulse is still inside both when the edit lands.
    for call in ["delay(T)", "comb_ff(T, 1.0)", "delay_thiran(T)", "delay_mod(T, 0s, 1Hz)", "delay_fb(T, 0.9)", "allpass_1(T, 0.1)"] {
        for (from, to, at) in [("10ms", "100ms", 4800), ("100ms", "10ms", 480)] {
            let body = |t: &str| format!("out = in |> {}", call.replace('T', t));
            let heard = echoes(&body(from), &body(to), 200, at + 100);
            let first = heard.first().unwrap_or_else(|| panic!("{call}, {from} to {to}: the echo is lost"));
            assert!(first.0.abs_diff(at) <= 1, "{call}, {from} to {to}: {heard:?}");
        }
    }
    // The end of a knob's range sets the length too.
    let knob = |hi: &str| format!("t = param.lin(1ms, {hi}) 10ms\n out = in |> delay(t)");
    for (from, to) in [("20ms", "900ms"), ("900ms", "20ms")] {
        assert_eq!(echoes(&knob(from), &knob(to), 200, 1000), [(480, 1.0)], "{from} to {to}");
    }
}

#[test]
fn an_edited_tape_keeps_the_start_of_its_loop() {
    // A play head that free-runs from 0 hands the impulse back once a loop.
    let body = |len: &str| format!("rec = param.lin(0, 1) 0\n out = in + (in |> tape(rec + in, {len}, 0s, 1, 0))");
    for (from, to, loops) in [("20ms", "200ms", 9600), ("200ms", "20ms", 960)] {
        let heard = echoes(&body(from), &body(to), 100, loops + 100);
        assert!(heard.iter().any(|&(i, _)| i == loops), "{from} to {to}: {heard:?}");
    }
}

#[test]
fn an_edited_scan_keeps_what_it_holds() {
    // The head stops 100 samples after the impulse, which `pos` then passes going back.
    let frozen = |len: &str| format!("feedback n = n + 1\n out = in |> scan(n < 102, {len}, max(n - 400, 0) / sr)");
    // It records on, and 1,000 samples back is past all of the 10 ms there were.
    let running = |len: &str| format!("out = in |> scan(1, {len}, 1000 / sr)");
    for (from, to) in [("10ms", "3s"), ("3s", "10ms")] {
        let heard = echoes(&frozen(from), &frozen(to), 200, 600);
        assert!(heard.len() == 1 && (499..=501).contains(&heard[0].0), "{from} to {to}: {heard:?}");
    }
    assert_eq!(echoes(&running("10ms"), &running("3s"), 200, 1200), [(1000, 1.0)]);
}

#[test]
fn an_echo_on_the_bar_glides_down_from_the_old_one() {
    // 60 to 240 bpm: the echo of a ramp slides from 1 s back to 0.25 s with no
    // step in it. A buffer cut to the new bar would jump at the swap.
    use fugue_eval::arrangement::build_arrangement_from_module as build;
    let song = |bpm: u32| {
        let src = format!("tempo = {bpm}bpm\nprocess fx(in: audio) {{ out = in |> delay(bar / 4) }}\nlive -> fx\nfx -> out");
        build(&fugue_compiler::compile_to_module(&src).unwrap(), SR).unwrap()
    };
    let (mut old, mut new) = (song(60), song(240));
    let ramp: Vec<f32> = (0..144_000).map(|i| i as f32 / 144_000.0).collect();
    let mut out = vec![0.0; 144_000];
    old.step_block_live(&ramp[..96_000], &mut out[..96_000]);
    new.restore_transport(old.transport_snapshot());
    let plan = new.plan_migration(&old);
    new.apply_migration(&mut old, &plan);
    new.step_block_live(&ramp[96_000..], &mut out[96_000..]);
    let step = out[95_000..].windows(2).map(|w| (w[1] - w[0]).abs()).fold(0.0, f32::max);
    assert!(step < 1e-3, "{step}");
    assert!((out[143_999] - ramp[143_999 - 12_000]).abs() < 0.01);
}

#[test]
fn a_phasor_on_the_bar_stays_on_the_bar_through_a_tempo_edit() {
    // Left, the first of eight steps of a pattern, which is the bar line; right, where the
    // ramp ends, which is the sample before, as its first sample is one step in.
    use fugue_eval::arrangement::build_arrangement_from_module as build;
    let song = |bpm: u32| {
        let src = format!(
            "tempo = {bpm}bpm\nprocess v() {{\n g = param.lin(0, 1) 0\n p = phasor(1 / bar)\n out = (g > @1(g), p < @1(p))\n}}\n\
             \"1 0 0 0 0 0 0 0\" -> v.g\nv -> out"
        );
        build(&fugue_compiler::compile_to_module(&src).unwrap(), SR).unwrap()
    };
    let mut engine = song(100);
    let (mut lines, mut turns) = (Vec::new(), Vec::new());
    let mut at = 0;
    // Each edit falls inside a bar.
    for (bpm, seconds) in [(100, 5), (131, 7), (67, 9), (180, 20)] {
        if at > 0 {
            let mut new = song(bpm);
            new.restore_transport(engine.transport_snapshot());
            let plan = new.plan_migration(&engine);
            new.apply_migration(&mut engine, &plan);
            engine = new;
        }
        let mut out = vec![0.0; seconds * 48_000 * 2];
        for block in out.chunks_mut(256) {
            engine.step_block(block);
        }
        for frame in out.chunks(2) {
            if frame[0] > 0.1 { lines.push(at) }
            if frame[1] > 0.1 { turns.push(at + 1) }
            at += 1;
        }
    }
    lines.retain(|&n| n > 0);
    assert!(lines.len() > 15, "{} bars", lines.len());
    let off: Vec<i64> = lines.iter().zip(&turns).map(|(a, b)| *b as i64 - *a as i64).collect();
    assert!(lines.len() == turns.len() && off.iter().all(|d| d.abs() <= 1), "samples off, bar by bar: {off:?}");
}
