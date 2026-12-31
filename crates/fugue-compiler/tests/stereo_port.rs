//! Stereo input ports and the checked output annotation (docs/DESIGN.md §17):
//! what the front end accepts, what it refuses, and what it hands the engine.

use fugue_module::{Module, Node, Op};

fn module(src: &str) -> Module {
    fugue_compiler::compile_to_module(src).unwrap_or_else(|e| panic!("compile failed: {:?}", messages(&e)))
}

fn messages(errs: &[fugue_compiler::Diagnostic]) -> Vec<String> {
    errs.iter().map(|e| e.message.clone()).collect()
}

/// The one diagnostic `src` fails with, and the source text it points at.
fn refusal(src: &str) -> (String, String) {
    let errs = fugue_compiler::compile_to_module(src).expect_err("must not compile");
    assert_eq!(errs.len(), 1, "one diagnostic, got {:?}", messages(&errs));
    (errs[0].message.clone(), src[errs[0].span.start..errs[0].span.end].to_string())
}

fn input_lanes(m: &Module) -> Vec<u32> {
    m.signal.graph.inputs.iter().map(|id| match m.signal.graph.nodes[id.idx()].op {
        Op::Input { idx } => idx,
        ref op => panic!("graph input is {op:?}"),
    }).collect()
}

#[test]
fn a_wide_port_is_two_engine_lanes() {
    let m = module(
        "process main(in: (audio, audio), key: audio) { out = in * key }\n\
         process k() { out = sine(1Hz) }\nlive -> main\nk -> main.key\nmain -> out\n",
    );
    assert_eq!(m.exports.processes[0].inputs, vec![2, 1]);
    assert_eq!(input_lanes(&m), vec![0, 1, 2]);
    assert_eq!(m.signal.graph.outputs.len(), 3, "`in` is two wide, so `out` is, then `k`'s one");
    let ids: Vec<_> = m.signal.graph.inputs.iter().map(|id| m.signal.graph.nodes[id.idx()].identity).collect();
    assert_eq!(ids, vec![id("main.in[0][ch0]", 0), id("main.in[0][ch1]", 1), id("main.in[1]", 2)]);
}

fn id(path: &str, idx: u32) -> fugue_module::ContentHash {
    Node::compute_identity(path, &Op::Input { idx })
}

#[test]
fn a_one_wide_port_is_what_it_was() {
    for src in [
        "process main(in: audio) { out = in }\nlive -> main\nmain -> out",
        "process main(in: (audio)) { out = in }\nlive -> main\nmain -> out",
    ] {
        let m = module(src);
        assert_eq!(m.exports.processes[0].inputs, vec![1], "{src}");
        assert_eq!(m.signal.graph.outputs.len(), 1, "{src}");
        let node = &m.signal.graph.nodes[m.signal.graph.inputs[0].idx()];
        assert_eq!(node.identity, id("main.in[0]", 0), "{src}");
    }
}

#[test]
fn a_port_wider_than_two_is_refused() {
    let (msg, at) = refusal("process main(in: (audio, audio, audio)) { out = in[0] }");
    assert!(msg.contains("a port 3 wide is not built"), "{msg}");
    assert_eq!(at, "(");
    let (msg, _) = refusal("process main(in: (audio, event)) { out = in }");
    assert!(msg.contains("must be `audio`"), "{msg}");
    let (msg, _) = refusal("process main(in: stereo) { out = in }");
    assert!(msg.contains("`audio` or `(audio, audio)`"), "{msg}");
}

#[test]
fn the_output_annotation_is_checked() {
    for ok in [
        "process a() -> audio { out = sine(220Hz) }\na -> out",
        "process a() -> (audio, audio) { out = (sine(220Hz), sine(330Hz)) }\na -> out",
        "process a() -> (audio, audio) { out = sine(220Hz) |> pan(0.3) }\na -> out",
        "process a(in: (audio, audio)) -> (audio, audio) { out = in |> lpf(2kHz, 0.7) }\nlive -> a\na -> out",
        "process a(in: (audio, audio)) -> audio { out = in[0] + in[1] }\nlive -> a\na -> out",
    ] {
        module(ok);
    }
    let (msg, at) = refusal("process a() -> (audio, audio) { out = sine(220Hz) }");
    assert_eq!(msg, "process `a` is declared `-> (audio, audio)` but its `out` is 1 wide (`audio`)");
    assert_eq!(at, "out = sine(220Hz)");
    let (msg, _) = refusal("process a(in: (audio, audio)) -> audio { out = in }\nlive -> a");
    assert_eq!(msg, "process `a` is declared `-> audio` but its `out` is 2 wide (`(audio, audio)`)");
    let (msg, at) = refusal("process a() -> (audio, audio) { x = 1.0 }");
    assert!(msg.contains("has no `out = …` line"), "{msg}");
    assert!(at.starts_with("process a()"), "no `out` to point at: {at}");
}

#[test]
fn a_send_names_the_port_not_the_lane() {
    use fugue_module::module::{RouteTarget, ScheduleNode};
    let m = module(
        "process s() { out = sine(220Hz) }\n\
         process fx(in: (audio, audio), key: audio) { out = in * key }\n\
         s -> fx\ns -> fx.key\nfx -> out\n",
    );
    let ports: Vec<u32> = m.schedule.unwrap().bindings.iter().filter_map(|b| match &b.node {
        ScheduleNode::Route { target: RouteTarget::Input { port_idx, .. }, .. } => Some(*port_idx),
        _ => None,
    }).collect();
    assert_eq!(ports, vec![0, 1]);
}
