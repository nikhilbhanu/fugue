//! `xs[i]` in the engine (`fugue_module::Op::Pick`): which item an index reads,
//! whatever it is, from signals and from a table.
//!
//! Shown to fail: with the index held at the ends in place of wrapping, on 8 of 2; with
//! `i % n` alone, on -1; with no `floor`, on -1e-30, which comes to `n`.

use fugue_eval::Engine;
use fugue_module::{Module, Op};

const NAN: f32 = f32::NAN;
const INF: f32 = f32::INFINITY;

/// `list[in]`, for each of `indices` in runs of `block`.
fn picked(list: &str, indices: &[f32], block: usize) -> Vec<f32> {
    let src = format!("process main(in: audio) {{ out = {list}[in] }}\nlive -> main -> out");
    let patch = fugue_compiler::compile(&src).unwrap_or_else(|e| panic!("{src}\n{e:?}")).ir;
    assert!(patch.graph.nodes.iter().any(|n| matches!(n.op, Op::Pick { .. })), "{src}");
    let mut engine = Engine::build(&patch, 48_000.0).unwrap();
    let mut out = vec![0.0; indices.len()];
    indices.chunks(block).zip(out.chunks_mut(block)).for_each(|(i, o)| engine.step_block(i, o, i.len()));
    out
}

/// What `n` items give for an index, as whole numbers of any size have it.
fn wrapped(i: f32, n: usize) -> usize {
    if i.is_finite() { (f64::from(i).floor().rem_euclid(n as f64)) as usize } else { 0 }
}

#[test]
fn an_index_is_rounded_down_and_wraps() {
    let indices = [
        0.0, -0.0, 1.0, 0.999, 7.999, 8.0, 9.5, -1.0, -0.5, -1e-30, -8.0, -8.5, 64.0, 1e6, -1e6, 16_777_217.0, 1e30, -1e30,
        f32::MAX, f32::MIN, f32::MIN_POSITIVE, 4095.0, 4096.0, 4097.0, -4096.0, NAN, -NAN, INF, -INF, 3.0,
    ];
    // The items are 1, 2, 3, …, first a table and then signals.
    for n in [1_usize, 2, 3, 8, 64, 100, 4096] {
        let list = format!("par(i, {n}, i + 1)");
        for block in [1, 7, 32] {
            for (&i, got) in indices.iter().zip(picked(&list, &indices, block)) {
                assert_eq!(got, (wrapped(i, n) + 1) as f32, "{list}[{i}] in runs of {block}");
            }
        }
    }
    for (list, n) in [("(noise(0) + 1, sine(0Hz) + 2, phasor(0Hz) + 3)", 3), ("(noise(0) + 1)", 1)] {
        for (&i, got) in indices.iter().zip(picked(list, &indices, 32)) {
            assert_eq!(got, (wrapped(i, n) + 1) as f32, "{list}[{i}]");
        }
    }
}

/// Bytes can say what no compiler would: neither list, both, a number that is none.
#[test]
fn a_damaged_pick_is_refused() {
    let module = fugue_compiler::compile_to_module("process main(in: audio) { out = [1, 2][in] + (in, in)[in] }\nlive -> main -> out").unwrap();
    let is_ok = |m: &Module| fugue_eval::arrangement::build_arrangement_from_module(m, 48_000.0).is_ok();
    assert!(is_ok(&module));
    assert_eq!(Module::from_bytes(&module.to_bytes()).as_ref(), Ok(&module));
    for (table, items) in [(vec![], 0), (vec![1.0], 2), (vec![1.0, NAN], 0), (vec![INF], 0), (vec![], 7), (vec![], u32::MAX)] {
        for k in 0..module.signal.graph.nodes.len() {
            let mut bad = module.clone();
            if let op @ Op::Pick { .. } = &mut bad.signal.graph.nodes[k].op {
                *op = Op::Pick { items, table: table.clone().into() };
                assert!(!is_ok(&bad), "{items} signals and {table:?}");
            }
        }
    }
}

/// A table that was edited is the new one at once, though its line kept its place.
#[cfg(feature = "hot-swap")]
#[test]
fn a_swap_does_not_carry_a_table() {
    let patch = |list: &str| fugue_compiler::compile(&format!("process main(in: audio) {{ out = {list}[in] }}\nlive -> main -> out")).unwrap().ir;
    let (old, new) = (patch("[1, 2]"), patch("[5, 6]"));
    let (mut a, mut b) = (Engine::build(&old, 48_000.0).unwrap(), Engine::build(&new, 48_000.0).unwrap());
    for id in (0..new.graph.nodes.len() as u32).map(fugue_module::NodeId) {
        assert_eq!(old.graph.nodes[id.idx()].identity, new.graph.nodes[id.idx()].identity);
        a.move_node_state(id, &mut b, id);
    }
    let mut out = [0.0; 2];
    b.step_block(&[0.0, 1.0], &mut out, 2);
    assert_eq!(out, [5.0, 6.0]);
}
