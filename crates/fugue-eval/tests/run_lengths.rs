//! A stage's output does not depend on how many samples the engine computes
//! it for at a time. Every registered stage is rendered alone in an engine
//! with a different value on every port at every sample, a sample at a time
//! and in blocks of 2, 7, 32 and 128 frames, and each render must have the
//! same bits. A stage added to the table is covered without an edit here.
//!
//! Shown to fail: a `Stage::run` that holds port 0 for the run fails for every
//! stage but the noises (which read only a seed, at build), and so on for each
//! port, but for a sample clock, which an LFO reads once. One that hands `step`
//! its ports in reverse fails for all but `tanh`, which is symmetric.

use fugue_eval::Engine;
use fugue_module::{ContentHash, Edge, Graph, Node, NodeId, Op, ParamManifest, Patch, SourceLoc};
use fugue_stdlib::registry::{PortKind, StageMeta, STAGES};

/// An odd length, so that every block size but 1 ends on a short run.
const FRAMES: usize = 4_001;

/// One node per port, an input or the constant a seed must be, into the stage.
fn alone(meta: &StageMeta) -> Patch {
    let mut graph = Graph::default();
    let stage = NodeId(meta.ports.len() as u32);
    let mut add = |op| {
        let id = NodeId(graph.nodes.len() as u32);
        graph.nodes.push(Node { id, identity: ContentHash([id.0 as u8; 8]), op, source: SourceLoc::new(0, 0) });
        id
    };
    let (mut inputs, mut edges) = (vec![], vec![]);
    for (port, kind) in (0..).zip(meta.ports) {
        // A residue is a constant too, which a stage may read once a run.
        let from = if matches!(kind, PortKind::ConstSeedU32 | PortKind::Residue) {
            add(Op::Const { value: 7.0 })
        } else {
            let id = add(Op::Input { idx: inputs.len() as u32 });
            inputs.push(id);
            id
        };
        edges.push(Edge { from, to: stage, port });
    }
    add(Op::Stage { name: meta.name.into() });
    (graph.inputs, graph.edges, graph.outputs) = (inputs, edges, vec![stage]);
    Patch::new(meta.name, graph, ParamManifest::default())
}

#[test]
fn every_stage_renders_the_same_bits_at_every_run_length() {
    let mut bad = Vec::new();
    for meta in STAGES {
        let patch = alone(meta);
        // Off, on, and the sizes of a time, a mix, a gain and a frequency.
        let mut rng = 0x9E37_79B9_u32;
        let input: Vec<f32> = (0..FRAMES * patch.graph.inputs.len())
            .map(|_| {
                rng ^= rng << 13;
                rng ^= rng >> 17;
                rng ^= rng << 5;
                let size = [0.0, 1.0, -0.5, 0.01, 0.3, 4.0, 120.0, 3_000.0][(rng >> 29) as usize];
                size * (0.5 + (rng & 0xFFFF) as f32 / 65_536.0)
            })
            .collect();
        let render = |block: usize| {
            let mut engine = Engine::build(&patch, 48_000.0).expect("build");
            let arity = engine.input_arity();
            let mut out = vec![0.0_f32; FRAMES];
            for (i, y) in out.chunks_mut(block).enumerate() {
                let at = i * block * arity;
                engine.step_block(&input[at..at + y.len() * arity], y, y.len());
            }
            out.iter().map(|y| y.to_bits()).collect::<Vec<_>>()
        };

        let want = render(1);
        // Neither silent nor stuck, on a NaN say: such renders always agree.
        let mut last = want[FRAMES - 1_000..].to_vec();
        last.sort_unstable();
        last.dedup();
        assert!(last.len() > 10, "`{}`: {} distinct samples prove little", meta.name, last.len());
        for block in [2, 7, 32, 128] {
            if let Some(n) = render(block).iter().zip(&want).position(|(a, b)| a != b) {
                bad.push(format!("{} in blocks of {block}: sample {n}", meta.name));
            }
        }
    }
    assert!(bad.is_empty(), "{} differ from one sample at a time:\n  {}", bad.len(), bad.join("\n  "));
}
