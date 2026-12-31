//! Lowering tests (route surface).
//!
//! Snapshot the `fugue_module::Patch` graph (nodes + edges + i/o) produced by
//! lowering the surface DSL. This is what the runtime interpreter
//! consumes.
//!
//! Snapshots include `Node::identity` content hashes — stable across
//! recompiles (derived from the node's name path and op kind) and the key
//! hot-swap carries state by — so a snapshot pins naming and source spans, not just shape.

use fugue_compiler::lower::LoweredPatch;

/// Compile a source through the frontend and return the lowered
/// patch (the single-voice slice).
fn lower_src(src: &str) -> LoweredPatch {
    fugue_compiler::compile(src).unwrap_or_else(|e| {
        panic!(
            "compile errors: {}",
            e.iter()
                .map(|x| x.message.clone())
                .collect::<Vec<_>>()
                .join("; ")
        )
    })
}

/// Snapshot the just-the-graph view (nodes/edges/i/o), not the full Patch
/// (which would also include the params/events manifests and the content
/// hash — neither stable across small surface edits).
fn graph_snapshot(p: &LoweredPatch) -> &fugue_module::Graph {
    &p.ir.graph
}

// ─── primitives lower as expected ─────────────────────────────────────────

#[test]
fn lower_unit_literal_in_si() {
    // 5kHz must lower to Const(5000.0); 5ms to Const(0.005).
    let p = lower_src("process main { out = 5kHz }\nmain -> out");
    insta::assert_debug_snapshot!(graph_snapshot(&p));
}

#[test]
fn lower_arithmetic() {
    let p = lower_src(
        r#"
process main {
    a   = param.lin(0, 1) 0
    b   = param.lin(0, 1) 0
    out = a + b * 2
}
main -> out
"#,
    );
    insta::assert_debug_snapshot!(graph_snapshot(&p));
}

#[test]
fn lower_unary_minus() {
    let p = lower_src(
        r#"
process main {
    a   = param.lin(0, 1) 0
    out = -a
}
main -> out
"#,
    );
    insta::assert_debug_snapshot!(graph_snapshot(&p));
}

// ─── pipelines and stages ─────────────────────────────────────────────────

#[test]
fn lower_pipeline_threading() {
    // x |> tanh(0.5) ≡ tanh(x, 0.5).
    let p = lower_src(
        r#"
process main {
    x   = param.lin(0, 1) 0
    out = x |> tanh(0.5)
}
main -> out
"#,
    );
    insta::assert_debug_snapshot!(graph_snapshot(&p));
}

// ─── @N(input) lowers to Op::Delay ────────────────────────────────────────

#[test]
fn lower_named_audio_port_makes_an_input() {
    // A `: audio`-annotated port (docs/DESIGN.md §1.1) lowers to an `Op::Input`
    // and a graph input, exactly like the canonical `in` — the foundation for
    // sidechain (`kick -> bass.duck`) and inter-voice routing. The name (`duck`)
    // need not be `in`; the annotation forces the audio classification.
    let p = lower_src("process bass(note, trig, duck: audio) { out = env_follow(duck, 14ms) }\nlive -> bass.duck\nbass -> out");
    assert_eq!(p.ir.graph.inputs.len(), 1, "duck declares one audio input");
    let inputs = p
        .ir
        .graph
        .nodes
        .iter()
        .filter(|n| matches!(n.op, fugue_module::Op::Input { .. }))
        .count();
    assert_eq!(inputs, 1, "exactly one Op::Input node for the audio port");
}

#[test]
fn lower_at_delay_in_pipeline() {
    let p = lower_src("process main(in: audio) { out = @4(in) + in }\nlive -> main -> out");
    insta::assert_debug_snapshot!(graph_snapshot(&p));
}

#[test]
fn lower_fb_with_delay() {
    // KS-shaped named feedback: feedback y = in + @4(y).
    let p = lower_src("process main(in: audio) {\n  feedback y = in + @4(y)\n  out = y\n}\nlive -> main -> out");
    insta::assert_debug_snapshot!(graph_snapshot(&p));
}

// ─── fb lowers to Op::Mem ─────────────────────────────────────────────────

fn count_graph_mem(p: &LoweredPatch) -> usize {
    p.ir
        .graph
        .nodes
        .iter()
        .filter(|n| matches!(n.op, fugue_module::Op::Mem { .. }))
        .count()
}

#[test]
fn fb_lowers_to_one_mem_per_binding() {
    // One `feedback` ⇒ exactly one `Op::Mem`.
    let p = lower_src("process main(in: audio) {\n  feedback y = in + @4(y) * 0.5\n  out = y\n}\nlive -> main -> out");
    assert_eq!(count_graph_mem(&p), 1, "expected one Op::Mem");
}

// ─── top-level `,` produces multiple outputs ──────────────────────────────

#[test]
fn lower_top_level_par_two_outputs() {
    let p = lower_src(
        r#"
process main {
    a   = param.lin(0, 1) 0
    b   = param.lin(0, 1) 0
    out = (a, b)
}
main -> out
"#,
    );
    assert_eq!(
        p.ir.graph.outputs.len(),
        2,
        "top-level `(a, b)` should produce two outputs",
    );
    insta::assert_debug_snapshot!(graph_snapshot(&p));
}

// ─── the spec example, end-to-end ─────────────────────────────────────────

#[test]
fn lower_spec_example_end_to_end() {
    let src = r#"
process main(gate) {
    freq    = param.lin(20Hz, 5kHz)  440Hz |> smooth(5ms)
    fc      = param.lin(20Hz, 20kHz) 2kHz  |> smooth(10ms)
    q       = param.lin(0.1, 10)     0.7
    drive   = param.lin(0.5, 5.0)    1.0
    attack  = param.lin(1ms, 1s)     10ms
    release = param.lin(10ms, 4s)    300ms

    source = saw_naive(freq)
    filt   = source |> lpf(fc, q)
    shape  = filt   |> tanh(drive)
    amp    = ar(attack, release, gate)
    out    = shape * amp
}
main -> out
"#;
    let p = lower_src(src);
    // Six declared params, and one for the `gate` port.
    assert_eq!(p.ir.params.params.len(), 7);
    assert_eq!(p.ir.graph.outputs.len(), 1);
    insta::assert_debug_snapshot!(graph_snapshot(&p));
}

// ─── banks: width-N features (docs/DESIGN.md §14) ─────────────────────────
//
// `Node` stores only the content-hash `identity` (not the `name_path`), so we
// pin naming by recomputing the expected identity — `Node::compute_identity`
// keys on `(name_path, op.kind_tag())`, so the `Op` value passed here only has
// to match the *kind* (Gain factor / Const value are inspected separately).

use fugue_module::Op;

fn count_op(p: &LoweredPatch, kind: &str) -> usize {
    p.ir.graph.nodes.iter().filter(|n| n.op.kind_tag() == kind).count()
}

use fugue_module::Node;

/// Does the graph contain a node lowered to `name_path` with `op`'s kind?
/// Every path starts with its process.
fn has_named(p: &LoweredPatch, name_path: &str, op: &Op) -> bool {
    let id = Node::compute_identity(name_path, op);
    p.ir.graph.nodes.iter().any(|n| n.identity == id)
}

fn gains(p: &LoweredPatch) -> Vec<f64> {
    p.ir
        .graph
        .nodes
        .iter()
        .filter_map(|n| match n.op {
            Op::Gain { factor } => Some(factor),
            _ => None,
        })
        .collect()
}

#[test]
fn fan_lowers_to_zero_new_nodes() {
    // `fan(N)` clones the input node id N times — no nodes emitted, no name
    // consumed; `d[3]` extracts a lane (also no node). Only the Input remains.
    let p = lower_src("process main(in: audio) { d = in |> fan(8)\n out = d[3] }\nlive -> main -> out");
    assert_eq!(p.ir.graph.nodes.len(), 1, "fan + lane-extract emit nothing");
    assert_eq!(count_op(&p, "input"), 1);
}

#[test]
fn mix_folds_coefficients_and_names_the_scheme() {
    // `M = [[1, 0, -1]]` — one row exercising all three cases: +1 → direct
    // edge (no Gain), 0 → skipped, -1 → Op::Gain{-1} (NOT special-cased).
    let p = lower_src("M = [[1, 0, -1]]\nprocess main(in: audio) { d = in |> fan(3) |> mix(M)\n out = d }\nlive -> main -> out");
    assert_eq!(gains(&p), vec![-1.0], "only the -1 coef becomes a Gain");
    assert_eq!(count_op(&p, "add"), 1, "two surviving terms → one Add");
    // Naming scheme `{path}.mix#{n}.r{row}.c{j}.gain` / `.add[{k}]`.
    assert!(has_named(&p, "main.d.mix#1.r0.c2.gain", &Op::Gain { factor: 0.0 }));
    assert!(has_named(&p, "main.d.mix#1.r0.add[0]", &Op::Add));
    assert_eq!(p.ir.graph.outputs.len(), 1, "1-row matrix → width-1 output");
}

#[test]
fn a_matrix_row_lowers_as_the_list_written_out() {
    let consts = |row: &str| -> Vec<_> {
        let src = format!("M = [[1, 0, 2], [0.5, -1, 0]]\nprocess main(in: audio) {{ out = sum(fan(in, 3) * {row}) }}\nlive -> main -> out");
        lower_src(&src).ir.graph.nodes.iter().map(|n| (n.identity, format!("{:?}", n.op))).collect()
    };
    assert_eq!(consts("M[1]"), consts("[0.5, -1, 0]"));
}

#[test]
fn listlit_zip_creates_per_lane_consts() {
    // `delay([7ms, 3ms])` at width 2: lane i gets element i as an Op::Const
    // (unit-scaled to seconds); the delay stage lifts per lane.
    let p = lower_src("process main(in: audio) { d = in |> fan(2) |> delay([7ms, 3ms])\n out = d[0] }\nlive -> main -> out");
    let consts: Vec<f64> = p
        .ir
        .graph
        .nodes
        .iter()
        .filter_map(|n| match n.op {
            Op::Const { value } => Some(value),
            _ => None,
        })
        .collect();
    assert!(consts.iter().any(|&c| (c - 0.007).abs() < 1e-9), "7ms → 0.007s: {consts:?}");
    assert!(consts.iter().any(|&c| (c - 0.003).abs() < 1e-9), "3ms → 0.003s: {consts:?}");
    assert_eq!(count_op(&p, "stage"), 2, "one delay stage per lane");
}

#[test]
fn bank_lane_extraction_reuses_the_lane_node() {
    // `s[1]` is exactly `b`'s node — no node emitted for the extraction or the
    // `(a, b)` construction.
    let p = lower_src("process main(in: audio) { a = in * 2\n b = in * 3\n s = (a, b)\n out = s[1] }\nlive -> main -> out");
    let b_mul = Node::compute_identity("main.b.*#1", &Op::Mul);
    let out_id = p.ir.graph.nodes[p.ir.graph.outputs[0].0 as usize].identity;
    assert_eq!(out_id, b_mul, "s[1] resolves to b's node");
    assert_eq!(count_op(&p, "mul"), 2, "no extra node for the lane extraction");
}

#[test]
fn sum_bank_folds_lanes() {
    // `sum(d)` over a width-4 bank → a 3-deep left-fold of Adds.
    let p = lower_src("process main(in: audio) { d = in |> fan(4)\n s = sum(d)\n out = s }\nlive -> main -> out");
    assert_eq!(count_op(&p, "add"), 3, "sum over 4 lanes → 3 Adds");
    assert!(has_named(&p, "main.s.sum#1.add[0]", &Op::Add));
    assert!(has_named(&p, "main.s.sum#1.add[2]", &Op::Add));
}

#[test]
fn feedback_bank_gets_one_mem_per_lane() {
    let src = "\
H2 = hadamard(2)
process main(in: audio) {
    feedback y = delay(in |> fan(2), [7ms, 3ms]) + (y |> mix(H2)) * 0.5
    out = y[0]
}
live -> main -> out";
    let p = lower_src(src);
    assert_eq!(count_op(&p, "mem"), 2, "width-2 feedback → 2 Mems");
    assert!(has_named(&p, "main.y[ch0].mem", &Op::Mem { init: 0.0 }));
    assert!(has_named(&p, "main.y[ch1].mem", &Op::Mem { init: 0.0 }));
}

#[test]
fn single_binding_feedback_block_equals_single_wire() {
    // The parser desugars a 1-binding `feedback { }` to the single-wire form,
    // so the two spellings lower to identical node identities (docs/DESIGN.md §14
    // Feedback banks) — hot-swap continuity.
    let block = lower_src("process main(in: audio) { feedback { y = in + @4(y) * 0.5 }\n out = y }\nlive -> main -> out");
    let wire = lower_src("process main(in: audio) { feedback y = in + @4(y) * 0.5\n out = y }\nlive -> main -> out");
    let bids: Vec<_> = block.ir.graph.nodes.iter().map(|n| n.identity).collect();
    let wids: Vec<_> = wire.ir.graph.nodes.iter().map(|n| n.identity).collect();
    assert_eq!(bids, wids, "block ≡ single-wire, identity-for-identity");
}

#[test]
fn feedback_let_is_shared_not_stored() {
    // A `let` in a feedback block adds no `Mem` and is lowered once: the
    // block with a local has fewer nodes than the same block with the
    // expression pasted into each wire, and the local is visible afterwards.
    let shared = lower_src(
        "process main(in: audio) { feedback { let v = (in - s1) * 0.25 + s2 * 0.5\n s1 = s1 + v\n s2 = s2 + v * 0.5 }\n out = v }\nlive -> main -> out",
    );
    let pasted = lower_src(
        "process main(in: audio) { feedback { s1 = s1 + ((in - s1) * 0.25 + s2 * 0.5)\n s2 = s2 + ((in - s1) * 0.25 + s2 * 0.5) * 0.5 }\n out = (in - @1(s1)) * 0.25 + @1(s2) * 0.5 }\nlive -> main -> out",
    );
    assert_eq!(count_graph_mem(&shared), 2, "two wires, two Mems; the let has none");
    assert!(shared.ir.graph.nodes.len() < pasted.ir.graph.nodes.len());
}

#[test]
fn north_star_reverb_lowers() {
    // The reverb of docs/DESIGN.md §14: the 8-wide Signalsmith FDN must
    // lower end-to-end: 8-lane feedback (8 Mems) collapsing to a stereo out.
    let src = r#"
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
    let p = lower_src(src);
    assert_eq!(p.ir.graph.outputs.len(), 2, "out collapses to stereo");
    assert_eq!(count_op(&p, "mem"), 8, "8-lane feedback → 8 Mems");
    // Full node budget (hand-traced): input 1 + g/damp 2 + s1 136 +
    // s2/s3/s4 152 each + 8-lane feedback 169 + stereo out 9 = 773.
    assert_eq!(p.ir.graph.nodes.len(), 773, "north-star total node count");
}

/// What goes into the one `phasor` of `body`: its rate and its residue.
fn phasor_rate(tempo: u32, body: &str) -> (LoweredPatch, [Op; 2]) {
    let p = lower_src(&format!("tempo = {tempo}bpm\nprocess main {{\n{body}\n}}\nmain -> out"));
    let graph = &p.ir.graph;
    let stage = graph.nodes.iter().find(|n| n.op == Op::Stage { name: "phasor".into() }).expect("a phasor").id;
    let from = |port| {
        let edge = graph.edges.iter().find(|e| e.to == stage && e.port == port).expect("both ports are fed");
        graph.nodes[edge.from.idx()].op.clone()
    };
    let rate = [from(0), from(1)];
    (p, rate)
}

#[test]
fn a_constant_rate_reaches_phasor_exact() {
    // The two `f32` the stage gets, against `num / den` turns a second. Every product here
    // is exact in `f64`, so what is left is the error itself.
    let off = |tempo, body: &str, num: f64, den: f64| {
        let [Op::Const { value: rate }, Op::Const { value: residue }] = phasor_rate(tempo, body).1 else {
            panic!("`{body}` is a number")
        };
        let (rate, residue) = (f64::from(rate as f32), f64::from(residue as f32));
        ((rate * den - num) + residue * den).abs() / num
    };
    // An `f32` is rounded by 2^-24 of itself at most, and what that leaves by 2^-24 again:
    // 2^-48 of the rate, or 0.000000013 ms in an hour. As one `f32` it would be 0.2 ms.
    let most = 1.0 / (1_u64 << 48) as f64;
    for tempo in 60..=200 {
        let bpm = f64::from(tempo);
        for n in [1.0, 2.0, 3.0, 4.0, 5.0, 7.0, 8.0, 16.0] {
            for (rate, num, den) in [(format!("1 / (bar * {n})"), bpm, 240.0 * n), (format!("{n} / bar"), bpm * n, 240.0)] {
                let off = off(tempo, &format!("out = phasor({rate})"), num, den);
                assert!(off <= most, "`{rate}` at {tempo} bpm is {off:e} of itself off");
            }
        }
    }
    for (rate, num, den) in [("0.05Hz", 1.0, 20.0), ("1 / 20s", 1.0, 20.0), ("1 / 7s", 1.0, 7.0), ("2Hz", 2.0, 1.0), ("sr / 70000", 24.0, 35.0),
        ("-(-1 / bar)", 100.0, 240.0)] {
        let off = off(100, &format!("out = phasor({rate})"), num, den);
        assert!(off <= most, "`{rate}` is {off:e} of itself off");
    }
    assert!(off(100, "slow = bar * 3\nout = phasor(1 / slow)", 100.0, 720.0) <= most, "under a name");
}

#[test]
fn a_constant_rate_is_worked_out_once() {
    // Written in the call, nothing of the sum is left for the engine; under a name it may
    // have other readers, and stays.
    let (p, _) = phasor_rate(100, "out = phasor(1 / (bar * 3))");
    assert_eq!(p.ir.graph.nodes.len(), 3, "the rate, its residue and the stage");
    let (p, _) = phasor_rate(100, "r = 1 / bar\nout = phasor(r) * r");
    assert_eq!((count_op(&p, "bar"), count_op(&p, "div")), (1, 1));
}

#[test]
fn a_rate_that_moves_has_no_residue() {
    for rate in ["k / bar", "[1Hz, 0.1Hz][k]", "sine(1Hz) * 3Hz", "0.1Hz + k * 1Hz"] {
        let (_, [from, residue]) = phasor_rate(100, &format!("k = param.lin(0, 1) 1\nout = phasor({rate})"));
        assert!(!matches!(from, Op::Const { .. }), "`{rate}` moves");
        assert_eq!(residue, Op::Const { value: 0.0 }, "`{rate}`");
    }
}
