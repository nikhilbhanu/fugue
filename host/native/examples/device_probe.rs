//! The patches `scripts/lab/device_cost.py` measures the engine with, as
//! compiled files in the directory given: for each stage and operation eight of
//! it, and the same graph without them.
//!
//! A name is `<what>.<how>.<with|without>`. `still` has every argument but the
//! signal at one value; `moving` has them follow the signal, so a stage works
//! its coefficients out at every sample; `loop` and `loop-moving` are those on a
//! one-sample loop, where the engine takes a node at a time.

use std::path::Path;

use fugue_host::fits::SOURCES;
use fugue_module::{Edge, Graph, Module, Node, NodeId, Op, SourceLoc};
use fugue_stdlib::registry::{PortKind, STAGES};

const COPIES: usize = 8;

/// What a port is given.
#[derive(Clone, Copy)]
enum Arg {
    /// The signal, which stays within 0.4 of 0.
    X,
    /// The signal times the first and with the second added, where that decides which way through
    /// a function a sample takes: a logarithm or a root is over in a few instructions below 0.
    In(f64, f64),
    At(f64),
}
use Arg::{At, In, X};

/// All of a turn, and a good way past it.
const TURN: Arg = In(15.0, 0.0);
const FAR: Arg = In(300.0, 0.0);
/// Of an LFO: a whole turn in the 20 ms that are counted, since the sine of its first eighth costs less.
const RATE: Arg = At(50.0);

/// Ports in the order the registry has them, without the sample clock.
const STAGE_ARGS: &[(&str, &[Arg])] = &[
    ("saw_naive", &[At(220.0)]), ("lpf", &[X, At(900.0), At(0.9)]), ("hpf", &[X, At(900.0), At(0.9)]),
    ("bpf", &[X, At(900.0), At(0.9)]), ("phasor", &[At(220.0), At(1e-6)]),
    ("sin", &[TURN]), ("cos", &[TURN]), ("exp", &[In(15.0, 0.0)]), ("env_follow", &[X, At(0.02)]),
    ("pulse", &[At(220.0), At(0.4)]), ("tri", &[At(220.0)]), ("tremolo", &[X, RATE, At(0.5)]),
    ("smooth", &[X, At(0.02)]), ("tape_sat", &[X, At(2.0), At(0.1)]),
    ("karplus", &[At(110.0), At(0.99), At(0.0)]), ("peak", &[X, At(800.0), At(3.0), At(1.0)]), ("tanh", &[X, At(2.0)]),
    ("ar", &[At(0.005), At(0.2), At(1.0)]), ("noise", &[At(7.0)]), ("onepole_lp", &[X, At(0.3)]),
    ("binaural_ear", &[X, At(0.4), At(0.1), At(1.0)]), ("delay_fb", &[X, At(0.02), At(0.5)]),
    ("allpass_1", &[X, At(0.02), At(0.5)]), ("vibrato", &[X, RATE, At(0.5)]),
    ("chorus", &[X, RATE, At(0.5)]), ("flanger", &[X, RATE, At(0.5), At(0.4)]),
    ("phaser", &[X, RATE, At(0.5), At(4.0)]), ("delay_thiran", &[X, At(0.02)]),
    ("delay_mod", &[X, At(0.02), At(0.002), RATE]), ("tape", &[X, At(1.0), At(0.05), At(0.0), At(1.0), At(0.0)]),
    ("scan", &[X, At(1.0), At(0.05), At(0.02)]), ("allpass_fc", &[X, At(900.0)]), ("fdn8", &[X, At(0.5), At(4000.0), At(0.7)]), ("ladder", &[X, At(900.0), At(0.4)]),
    ("saw", &[At(220.0)]), ("square", &[At(220.0)]), ("adsr", &[At(0.01), At(0.1), At(0.6), At(0.2), At(1.0), At(0.0)]),
    ("dc_block", &[X]), ("noise_pink", &[At(7.0)]), ("comp_gain", &[X, At(-20.0), At(4.0), At(0.005), At(0.1)]),
    ("sine", &[At(220.0)]), ("delay", &[X, At(0.02)]),
];

fn ops() -> Vec<(&'static str, Op, &'static [Arg])> {
    vec![
        ("gain", Op::Gain { factor: 0.5 }, &[X]), ("@", Op::Delay { samples: 40 }, &[X]), ("mem", Op::Mem { init: 0.0 }, &[X]),
        ("+", Op::Add, &[X, At(0.1)]), ("-", Op::Sub, &[X, At(0.1)]), ("*", Op::Mul, &[X, At(0.1)]), ("/", Op::Div, &[X, At(0.1)]),
        ("op sin", Op::Sin, &[TURN]), ("op cos", Op::Cos, &[TURN]), ("op tan", Op::Tan, &[TURN]), ("op ln", Op::Ln, &[In(1.0, 2.0)]),
        ("op sin far", Op::Sin, &[FAR]), ("op cos far", Op::Cos, &[FAR]), ("op tan far", Op::Tan, &[FAR]),
        ("op sqrt", Op::Sqrt, &[In(1.0, 2.0)]), ("op abs", Op::Abs, &[X]), ("op floor", Op::Floor, &[X]),
        ("op pow", Op::Pow, &[In(1.0, 2.0), At(1.5)]), (">", Op::Gt, &[X, At(0.1)]), ("op min", Op::Min, &[X, At(0.1)]), ("op max", Op::Max, &[X, At(0.1)]),
        ("op pick", Op::Pick { items: 0, table: (0..256).map(|i| i as f32 / 256.0).collect::<Vec<_>>().into() }, &[X]),
    ]
}

struct Build(Graph);

impl Build {
    fn node(&mut self, op: Op, from: &[NodeId]) -> NodeId {
        let g = &mut self.0;
        let id = NodeId(g.nodes.len() as u32);
        let identity = Node::compute_identity(&id.0.to_string(), &op);
        g.nodes.push(Node { id, identity, op, source: SourceLoc { start: 0, end: 0 } });
        g.edges.extend(from.iter().zip(0..).map(|(&from, port)| Edge { from, to: id, port }));
        id
    }
}

/// `COPIES` of `op`, or the graph around them alone.
fn probe(empty: &Module, op: &Op, args: &[Arg], ports: &[PortKind], moving: bool, on_loop: bool, with: bool) -> Module {
    let sound = args.iter().all(|a| matches!(a, At(_)));
    let mut b = Build(Graph { nodes: vec![], edges: vec![], inputs: vec![], outputs: vec![] });
    let input = b.node(Op::Input { idx: 0 }, &[]);
    let zero = b.node(Op::Const { value: 0.0 }, &[]);
    let back = on_loop.then(|| b.node(Op::Mem { init: 0.0 }, &[]));
    let (mut sum, clock) = (zero, b.node(Op::SampleClock { offset: 0 }, &[]));
    sum = b.node(Op::Add, &[sum, clock]);
    sum = b.node(Op::Gain { factor: 0.0 }, &[sum]);
    for k in 0..COPIES {
        let mut x = b.node(Op::Gain { factor: 0.6 + 0.05 * k as f64 }, &[input]);
        if let Some(back) = back {
            let back = b.node(Op::Gain { factor: 1e-3 * (k + 1) as f64 }, &[back]);
            x = b.node(Op::Add, &[x, back]);
        }
        let mut from = Vec::new();
        let mut args = args.iter();
        for port in 0..args.len() + ports.iter().filter(|p| **p == PortKind::SampleClock).count() {
            if ports.get(port) == Some(&PortKind::SampleClock) {
                from.push(clock);
                continue;
            }
            from.push(match args.next().unwrap() {
                X => x,
                In(by, plus) => {
                    let (by, plus) = (b.node(Op::Gain { factor: *by }, &[x]), b.node(Op::Const { value: *plus }, &[]));
                    let at = b.node(Op::Add, &[by, plus]);
                    // Heard, as below.
                    let kept = b.node(Op::Gain { factor: 0.0 }, &[at]);
                    sum = b.node(Op::Add, &[sum, kept]);
                    at
                }
                At(v) => {
                    // No two alike, or the engine computes one for all.
                    let v = &(if ports.get(port) == Some(&PortKind::ConstSeedU32) { v + k as f64 } else { v * (1.0 + 0.01 * k as f64) });
                    let still = b.node(Op::Const { value: *v }, &[]);
                    if !moving || matches!(ports.get(port), Some(PortKind::ConstSeedU32 | PortKind::Residue)) {
                        still
                    } else {
                        let by = b.node(Op::Gain { factor: 0.03 * v }, &[x]);
                        let moved = b.node(Op::Add, &[still, by]);
                        // Heard, so the graph without the stage has it too.
                        let kept = b.node(Op::Gain { factor: 0.0 }, &[moved]);
                        sum = b.node(Op::Add, &[sum, kept]);
                        moved
                    }
                }
            });
        }
        // A node that nothing reads is not computed, so a stage that hears nothing
        // is held against a constant and not against the signal.
        let y = if with { b.node(op.clone(), &from) } else if sound { zero } else { x };
        sum = b.node(Op::Add, &[sum, y]);
    }
    if let Some(back) = back {
        let small = b.node(Op::Gain { factor: 1e-3 }, &[sum]);
        b.0.edges.push(Edge { from: small, to: back, port: 0 });
    }
    b.0.inputs = vec![input];
    b.0.outputs = vec![sum];
    let mut m = empty.clone();
    m.signal.graph = b.0;
    m.exports.processes[0].patch_node_root = sum;
    m
}

/// What is not a node: two sources, whose difference is what the name says.
fn engine_probes() -> Vec<(&'static str, String, String)> {
    let live = "process main(in: audio) { out = in }\nlive -> main -> out\n".to_string();
    let knobs = |n: usize, smooth: &str| {
        let names: Vec<String> = (0..n).map(|k| format!("k{k}")).collect();
        let lines: String = names.iter().map(|k| format!("{k} = param.lin(0, 1) 0.5 {smooth}\n")).collect();
        format!("process main(in: audio) {{\n{lines}out = in * ({})\n}}\nlive -> main -> out", names.join(" + "))
    };
    // Never silent, so every voice stays on once it has had a note.
    let pool = |n: usize| format!("process v(note, gate) voices {n} {{ out = note }}\n\"1 2 3 4 5 6 7 8\" |> fast(16) -> v\nv -> out");
    let drum = |pattern: &str| format!("{live}process v(trig) {{ out = trig }}\n{pattern}\nv -> out");
    let quote = |n: usize| format!("\"{}\"", ["1", "0", "1", "1"].repeat(n / 4).join(" "));
    vec![
        ("empty", live.clone(), String::new()),
        ("process", format!("{live}process two(in: audio) {{ out = in }}\nlive -> two -> out"), live.clone()),
        ("lane", "process main(in: audio) { out = (in, in) }\nlive -> main -> out".into(), live.clone()),
        ("knob", knobs(16, ""), knobs(8, "")),
        ("smooth knob", knobs(16, "|> smooth(10ms)"), knobs(8, "|> smooth(10ms)")),
        ("voice", pool(8), pool(1)),
        ("pattern", drum("\"1\" -> v"), drum("")),
        ("step", drum(&format!("{} -> v", quote(64))), drum(&format!("{} -> v", quote(4)))),
        ("transform", drum(&format!("\"1\"{} -> v", " |> rev".repeat(8))), drum("\"1\" -> v")),
        ("bracket", drum(&format!("\"{}1{}\" -> v", "[1 ".repeat(8), "]".repeat(8))), drum("\"1 1 1 1 1 1 1 1 1\" -> v")),
        ("chunk", drum(&format!("{} |> chunk(4, rev) -> v", quote(8))), drum(&format!("{} -> v", quote(8)))),
        ("pattern to knob", format!("{}\n\"0.1 0.2\" -> main.k0", knobs(8, "")), knobs(8, "")),
        ("signal to knob", format!("{}\nsine(1Hz) -> main.k0", knobs(8, "")), knobs(8, "")),
    ]
}

fn main() {
    let dir = std::env::args().nth(1).expect("usage: device_probe <directory>");
    let write = |name: String, m: &Module| std::fs::write(Path::new(&dir).join(name + ".fgm"), m.to_bytes()).unwrap();
    let compile = |src: &str| fugue_compiler::compile_to_module(src).unwrap_or_else(|e| panic!("{src}\n{e:?}"));
    let empty = compile("process main(in: audio) { out = in }\nlive -> main -> out");

    let mut nodes: Vec<(String, Op, &[Arg], &[PortKind])> = ops().into_iter().map(|(n, op, a)| (n.replace('/', "div"), op, a, &[][..])).collect();
    for s in STAGES {
        let args = STAGE_ARGS.iter().find(|a| a.0 == s.name).unwrap_or_else(|| panic!("give `{}` a row in STAGE_ARGS", s.name)).1;
        assert_eq!(args.iter().all(|a| matches!(a, At(_))), SOURCES.contains(&s.name), "`{}` in `fits::SOURCES`", s.name);
        if matches!(s.name, "sin" | "cos") {
            nodes.push((format!("{} far", s.name), Op::Stage { name: s.name.into() }, &[FAR], s.ports));
        }
        nodes.push((s.name.into(), Op::Stage { name: s.name.into() }, args, s.ports));
    }
    for (name, op, args, ports) in nodes {
        // A sound source with still settings is on no loop: nothing goes into it.
        let sound = SOURCES.contains(&name.as_str());
        for (how, moving, on_loop) in [("still", false, false), ("moving", true, false), ("loop", false, true), ("loop-moving", true, true)] {
            if sound && on_loop && (!moving || name.starts_with("noise")) {
                continue;
            }
            for (which, with) in [("with", true), ("without", false)] {
                write(format!("{name}.{how}.{which}"), &probe(&empty, &op, args, ports, moving, on_loop, with));
            }
        }
    }
    for (name, with, without) in engine_probes() {
        write(format!("{name}.engine.with"), &compile(&with));
        if !without.is_empty() {
            write(format!("{name}.engine.without"), &compile(&without));
        }
    }
}
