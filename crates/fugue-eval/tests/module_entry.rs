//! `Engine::build` on one signal graph: a malformed graph is a build error,
//! never a panic in `step`.

use fugue_eval::{BuildError, Engine};
use fugue_module::{Edge, NodeId, Op};

const SR: f32 = 48_000.0;

#[test]
fn a_malformed_patch_is_a_build_error() {
    let good = fugue_compiler::compile("process main(in: audio) { out = in + @4(in) * 0.5 }\nlive -> main -> out").expect("compile").ir;
    type Break = fn(&mut fugue_module::Patch);
    let breaks: [(&str, Break); 4] = [
        ("edge to a missing node", |p| p.graph.edges.push(Edge { from: NodeId(0), to: NodeId(99), port: 0 })),
        ("input lane past the inputs", |p| {
            for n in &mut p.graph.nodes {
                if let Op::Input { idx } = &mut n.op {
                    *idx = 5;
                }
            }
        }),
        ("unknown stage", |p| p.graph.nodes[0].op = Op::Stage { name: "nope".into() }),
        ("a delay too long for memory", |p| {
            for n in &mut p.graph.nodes {
                if let Op::Delay { samples } = &mut n.op {
                    *samples = u64::MAX;
                }
            }
        }),
    ];
    for (what, break_it) in breaks {
        let mut p = good.clone();
        break_it(&mut p);
        assert!(
            matches!(Engine::build(&p, SR), Err(BuildError::Invalid(_))),
            "{what}: must not build"
        );
    }
}

/// The compiler gives each process nodes of its own. A damaged module may not, and with
/// many processes on the same nodes there would be no end to the memory it takes to look.
#[test]
fn processes_that_share_their_nodes_are_refused() {
    let src = "process a() { out = sine(sine(3Hz) * 100Hz + 200Hz) * 0.5 }\nprocess b() { out = sine(200Hz) * 0.5 }\na -> out\nb -> out\n";
    let mut module = fugue_compiler::compile_to_module(src).unwrap();
    let build = |m: &fugue_module::Module| fugue_eval::arrangement::build_arrangement_from_module(m, 48_000.0).err();
    assert!(build(&module).is_none());
    // `b` ends in what `a` ends in, by way of a node of its own.
    let graph = &mut module.signal.graph;
    let (a, b) = (graph.outputs[0], graph.outputs[1]);
    graph.edges.iter_mut().find(|e| e.to == b).unwrap().from = a;
    let said = build(&module).expect("refused").to_string();
    assert!(said.contains("shares nodes with another"), "{said}");
}
