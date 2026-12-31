//! `Module` verifier — nine rules, numbered V01 to V13 with gaps.
//!
//! The verifier walks a `Module` (its signal `Patch`, every
//! signal `Patch` in the schedule, the routes and the patterns) and reports
//! the first violations it finds. Both engine entry points run it before building, so
//! a module that passes cannot send the engine out of bounds: every index the
//! engine or the arrangement follows (node, edge, port, input lane, voice,
//! pattern, signal) is checked here, but for the total of the exports' input
//! lanes, which the engine clamps to the graph's.
//!
//! Each rule is identified by a stable code (`V01`..`V13`), which
//! leads each error's message.

use alloc::{string::String, vec::Vec};
use crate::module::{Carry, Module, PatternExpr, RouteSource, RouteTarget, Schedule, ScheduleNode};
use crate::{Graph, Op, Patch, Taper, topological_order};
use alloc::collections::BTreeSet;

/// The verifier's rule IDs.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
#[non_exhaustive]
pub enum VerifyRule {
    /// Every index in a graph is in range: node ids match their position,
    /// edge ends, `inputs`, `outputs`, and each `Op::Input`'s lane.
    V01,
    /// Every node is fed exactly on ports `0..arity`, once each (sources on
    /// none); stage arities are left to the engine's registry check.
    V02,
    /// Every cycle passes through an `Op::Mem`.
    V03,
    /// Node `identity` values unique within a `Patch`.
    V04,
    /// Every `Op::Stage { name }` resolves in the built-in registry.
    V06,
    /// Every `Op::Param { name }` exists in the `ParamManifest`.
    V07,
    /// Every export anchor is a signal output, in export order, and every audio
    /// port one lane or two; every route names an existing voice, pattern, mask
    /// pattern, signal and audio port, and its target has a name; the live input
    /// feeds an audio port only, and a pan goes into no port of one lane; export,
    /// pattern and signal ids match their position; a signal is one channel that
    /// reads no input.
    V08,
    /// `Transport` positive-finite.
    V11,
    /// Pattern and graph constants well-formed: every float finite, every bar
    /// longer than nothing, every param's default inside a range that runs from
    /// low to high (above 0 if it is `log`), no smoothing time negative, every
    /// `Op::Pick` with signals or a table but not both, every rational with a
    /// non-zero denominator, every scale with a step, every swing of one part or
    /// more, every chunk of 1 to 1024.
    V13,
}

#[derive(Debug, Clone, PartialEq)]
pub struct VerifierError {
    pub rule: VerifyRule,
    pub message: String,
}

impl core::fmt::Display for VerifierError {
    fn fmt(&self, f: &mut core::fmt::Formatter<'_>) -> core::fmt::Result {
        write!(f, "{:?}: {}", self.rule, self.message)
    }
}

impl core::error::Error for VerifierError {}

/// The most slots a `chunk` has: the compiler's own limit on a pattern's numbers.
/// The engine makes a pattern for each.
const CHUNK_SLOTS: i64 = 1024;

/// The most violations listed: a damaged module may have one at every node.
const LISTED: usize = 8;

fn err(errs: &mut Vec<VerifierError>, rule: VerifyRule, message: String) {
    if errs.len() < LISTED {
        errs.push(VerifierError { rule, message });
    }
}

/// Run every verifier rule, returning the first violations found. Returns
/// `Ok(())` only if the module satisfies every rule.
///
/// V06 (built-in registry membership) needs a stdlib probe; the bare
/// `verify_module` enforces the structural half (non-empty name).
/// Downstream consumers that already link the registry call
/// [`verify_module_with_registry`] for the strict check.
pub fn verify_module(module: &Module) -> Result<(), Vec<VerifierError>> {
    verify_module_with_registry(module, |_| true)
}

/// Like [`verify_module`] but consults the caller's stdlib registry to
/// enforce V06 strictly. `is_known` returns `true` iff the given stage
/// name resolves in the active registry.
pub fn verify_module_with_registry<F>(module: &Module, is_known: F) -> Result<(), Vec<VerifierError>>
where
    F: Fn(&str) -> bool,
{
    let mut errs = Vec::new();

    verify_patch(&module.signal, "signal", &is_known, &mut errs);
    if let Some(sched) = &module.schedule {
        for (k, sig) in sched.signals.iter().enumerate() {
            verify_patch(&sig.patch, &format!("signals[{k}]"), &is_known, &mut errs);
        }
        v08_schedule_valid(module, sched, &mut errs);
    }
    v08_exports_anchored(module, &mut errs);
    v11_transport_positive_finite(module, &mut errs);
    v13_module_floats_finite(module, &mut errs);

    if errs.is_empty() { Ok(()) } else { Err(errs) }
}

/// V01–V07 and the graph half of V13, on one `Patch`. `at` names it in the
/// messages (`signal`, `signals[2]`).
fn verify_patch<F>(patch: &Patch, at: &str, is_known: &F, errs: &mut Vec<VerifierError>)
where
    F: Fn(&str) -> bool,
{
    let graph = &patch.graph;
    let before = errs.len();
    v01_indices_in_range(graph, at, errs);
    // The rest walk edges by index: skip them on a graph V01 already rejected.
    if errs.len() > before {
        return;
    }
    v02_input_ports_covered(graph, at, errs);
    v03_cycles_through_mem(graph, at, errs);
    v04_identities_unique(graph, at, errs);
    v06_stage_names_resolve(graph, at, is_known, errs);
    v07_params_in_manifest(patch, at, errs);
    v13_params_well_formed(patch, at, errs);
    for (i, n) in graph.nodes.iter().enumerate() {
        if let Op::Const { value } | Op::Mem { init: value } | Op::Gain { factor: value } = &n.op
            && !value.is_finite()
        {
            err(errs, VerifyRule::V13, format!("{at}: node[{i}] holds non-finite float {value}"));
        }
        if let Op::Bar { seconds } = &n.op
            && !(seconds.is_finite() && *seconds > 0.0)
        {
            err(errs, VerifyRule::V13, format!("{at}: node[{i}] is a bar of no length"));
        }
        if let Op::Pick { items, table } = &n.op
            && ((*items == 0) == table.is_empty() || table.iter().any(|v| !v.is_finite()))
        {
            err(errs, VerifyRule::V13, format!("{at}: node[{i}] picks from {items} signals and a table of {}: one or the other, and finite", table.len()));
        }
    }
}

// ── V01 ─────────────────────────────────────────────────────────────────

fn v01_indices_in_range(graph: &Graph, at: &str, errs: &mut Vec<VerifierError>) {
    let n = graph.nodes.len();
    for (i, node) in graph.nodes.iter().enumerate() {
        if node.id.idx() != i {
            err(errs, VerifyRule::V01, format!("{at}: nodes[{i}].id = {}", node.id));
        }
        if let Op::Input { idx } = node.op
            && idx as usize >= graph.inputs.len()
        {
            err(
                errs,
                VerifyRule::V01,
                format!("{at}: node[{i}] reads input {idx}; the graph declares {}", graph.inputs.len()),
            );
        }
    }
    for (i, edge) in graph.edges.iter().enumerate() {
        for (end, id) in [("from", edge.from), ("to", edge.to)] {
            if id.idx() >= n {
                err(errs, VerifyRule::V01, format!("{at}: edge[{i}].{end} = {id} ≥ nodes.len() = {n}"));
            }
        }
    }
    for (list, ids) in [("inputs", &graph.inputs), ("outputs", &graph.outputs)] {
        for (i, id) in ids.iter().enumerate() {
            if id.idx() >= n {
                err(errs, VerifyRule::V01, format!("{at}: {list}[{i}] = {id} ≥ nodes.len() = {n}"));
            }
        }
    }
}

// ── V02 ─────────────────────────────────────────────────────────────────

#[allow(clippy::indexing_slicing, reason = "`verify_patch` stops at a graph with an edge end past its nodes (V01)")]
fn v02_input_ports_covered(graph: &Graph, at: &str, errs: &mut Vec<VerifierError>) {
    let mut ports: Vec<Vec<u32>> = vec![Vec::new(); graph.nodes.len()];
    for e in &graph.edges {
        ports[e.to.idx()].push(e.port);
    }
    for (i, node) in graph.nodes.iter().enumerate() {
        // Stage arities live in the stdlib registry; the engine checks
        // them against it. Here: the ports used are 0..k, once each.
        let arity = node.op.arity().unwrap_or(ports[i].len() as u32);
        let p = &mut ports[i];
        p.sort_unstable();
        if p.iter().copied().ne(0..arity) {
            err(
                errs,
                VerifyRule::V02,
                format!("{at}: node[{i}] ({}) takes ports 0..{arity}; fed on {p:?}", node.op.kind_tag()),
            );
        }
    }
}

// ── V03 ─────────────────────────────────────────────────────────────────

fn v03_cycles_through_mem(graph: &Graph, at: &str, errs: &mut Vec<VerifierError>) {
    // `topological_order` cuts the edges into `Mem` nodes, so it fails
    // exactly when a cycle avoids every `Mem`.
    if topological_order(graph).is_none() {
        err(errs, VerifyRule::V03, format!("{at}: graph has a cycle not passing through an Op::Mem"));
    }
}

// ── V04 ─────────────────────────────────────────────────────────────────

fn v04_identities_unique(graph: &Graph, at: &str, errs: &mut Vec<VerifierError>) {
    let mut seen = BTreeSet::new();
    for (i, node) in graph.nodes.iter().enumerate() {
        if !seen.insert(node.identity) {
            err(errs, VerifyRule::V04, format!("{at}: node[{i}] reuses identity {}", node.identity.to_hex()));
        }
    }
}

// ── V06 ─────────────────────────────────────────────────────────────────

fn v06_stage_names_resolve<F>(graph: &Graph, at: &str, is_known: &F, errs: &mut Vec<VerifierError>)
where
    F: Fn(&str) -> bool,
{
    for (i, node) in graph.nodes.iter().enumerate() {
        let Op::Stage { name } = &node.op else { continue };
        if name.is_empty() {
            err(errs, VerifyRule::V06, format!("{at}: node[{i}] is `Op::Stage` with empty name"));
        } else if !is_known(name) {
            err(errs, VerifyRule::V06, format!("{at}: node[{i}] references unknown stage `{name}`"));
        }
    }
}

// ── V07 ─────────────────────────────────────────────────────────────────

fn v07_params_in_manifest(patch: &Patch, at: &str, errs: &mut Vec<VerifierError>) {
    let known: BTreeSet<&str> = patch.params.params.iter().map(|p| p.name.as_str()).collect();
    for (i, node) in patch.graph.nodes.iter().enumerate() {
        if let Op::Param { name } = &node.op
            && !known.contains(name.as_str())
        {
            err(errs, VerifyRule::V07, format!("{at}: node[{i}] reads unknown param `{name}`"));
        }
    }
}

// ── V08 ─────────────────────────────────────────────────────────────────

fn v08_exports_anchored(module: &Module, errs: &mut Vec<VerifierError>) {
    // The arrangement splits the signal graph into voices at these anchors:
    // each must be an output, in export order.
    let outs = &module.signal.graph.outputs;
    let mut prev: Option<usize> = None;
    for (i, p) in module.exports.processes.iter().enumerate() {
        match outs.iter().position(|o| *o == p.patch_node_root) {
            Some(pos) if prev.is_none_or(|q| pos > q) => prev = Some(pos),
            _ => err(
                errs,
                VerifyRule::V08,
                format!("exports.processes[{i}] (`{}`) is not anchored at a signal output in export order", p.name),
            ),
        }
        if p.local.0 as usize != i {
            err(errs, VerifyRule::V08, format!("exports.processes[{i}].local = {}", p.local.0));
        }
        if let Some(w) = p.inputs.iter().find(|w| !(1..=2).contains(*w)) {
            err(errs, VerifyRule::V08, format!("exports.processes[{i}] (`{}`) has an audio port of {w} lanes", p.name));
        }
    }
}

fn v08_schedule_valid(module: &Module, sched: &Schedule, errs: &mut Vec<VerifierError>) {
    let processes = &module.exports.processes;
    for (i, def) in module.patterns.iter().enumerate() {
        if def.id.0 as usize != i {
            err(errs, VerifyRule::V08, format!("patterns[{i}].id = {}", def.id.0));
        }
    }
    for (i, def) in sched.signals.iter().enumerate() {
        if def.id.0 as usize != i {
            err(errs, VerifyRule::V08, format!("signals[{i}].id = {}", def.id.0));
        }
        let (reads, gives) = (def.patch.graph.inputs.len(), def.patch.graph.outputs.len());
        if (reads, gives) != (0, 1) {
            err(errs, VerifyRule::V08, format!("signals[{i}] reads {reads} inputs and has {gives} channels"));
        }
    }
    for (i, b) in sched.bindings.iter().enumerate() {
        let ScheduleNode::Route { source, target } = &b.node;
        let mut bad = |what: String| err(errs, VerifyRule::V08, format!("schedule binding[{i}]: {what}"));
        let voice = |item: &crate::ItemRef| processes.get(item.0.local.0 as usize);
        match source {
            RouteSource::Pattern { pattern } => {
                if module.patterns.get(pattern.0.0 as usize).is_none() {
                    bad(format!("pattern {} does not exist", pattern.0.0));
                }
            }
            RouteSource::Process { process, .. } => {
                if voice(process).is_none() {
                    bad(format!("source process {} does not exist", process.0.local.0));
                }
            }
            RouteSource::Live { .. } => {
                if !matches!(target, RouteTarget::Input { .. }) {
                    bad("the live input feeds an audio port only".into());
                }
            }
            RouteSource::Signal { signal } => {
                if sched.signals.get(signal.0.0 as usize).is_none() {
                    bad(format!("signal {} does not exist", signal.0.0));
                }
            }
        }
        let carry = carried(source);
        if let Some(m) = carry.and_then(|c| c.mask)
            && module.patterns.get(m.0.0 as usize).is_none()
        {
            bad(format!("mask pattern {} does not exist", m.0.0));
        }
        match target {
            RouteTarget::Voice { process, name }
            | RouteTarget::Param { process, name, .. }
            | RouteTarget::Input { process, name, .. } => {
                if name.is_empty() {
                    bad("empty target name".into());
                }
                match voice(process) {
                    None => bad(format!("target process {} does not exist", process.0.local.0)),
                    Some(p) => {
                        if let RouteTarget::Input { port_idx, .. } = target {
                            match p.inputs.get(*port_idx as usize) {
                                None => bad(format!("`{}` has no audio port {port_idx}", p.name)),
                                Some(1) if carry.is_some_and(|c| c.pan.is_some()) => {
                                    bad(format!("a pan into port {port_idx} of `{}`, which is one lane", p.name));
                                }
                                Some(_) => {}
                            }
                        }
                    }
                }
            }
            RouteTarget::Out => {}
        }
    }
}

/// What the send from `source` carries. `None` for a pattern or a signal.
fn carried(source: &RouteSource) -> Option<&Carry> {
    match source {
        RouteSource::Process { carry, .. } | RouteSource::Live { carry } => Some(carry),
        RouteSource::Pattern { .. } | RouteSource::Signal { .. } => None,
    }
}

// ── V11 ─────────────────────────────────────────────────────────────────

fn v11_transport_positive_finite(module: &Module, errs: &mut Vec<VerifierError>) {
    if let Some(t) = &module.transport {
        if !t.bpm.is_finite() || t.bpm <= 0.0 {
            err(errs, VerifyRule::V11, format!("transport.bpm = {} (must be positive-finite)", t.bpm));
        }
        if t.beats_per_cycle == 0 {
            err(errs, VerifyRule::V11, "transport.beats_per_cycle = 0".into());
        }
    }
}

// ── V13 ─────────────────────────────────────────────────────────────────

/// A knob's numbers. A range may be one point, and a param without one (`note`) still
/// starts somewhere.
fn v13_params_well_formed(patch: &Patch, at: &str, errs: &mut Vec<VerifierError>) {
    for p in &patch.params.params {
        let range = p.range.is_none_or(|(lo, hi)| {
            lo.is_finite() && hi.is_finite() && (lo..=hi).contains(&p.default) && (p.taper != Taper::Log || lo > 0.0)
        });
        let smooth = p.smooth_seconds.is_none_or(|t| t.is_finite() && t >= 0.0);
        if !(p.default.is_finite() && range && smooth) {
            // No numbers in the message: to print all three, with `{:?}` for the two that may be absent,
            // adds 664 bytes to `scripts/board-size.sh`, for a damaged file.
            err(errs, VerifyRule::V13, format!("{at}: param `{}` has a start, a range or a smoothing time that no knob has", p.name));
        }
    }
}

fn v13_module_floats_finite(module: &Module, errs: &mut Vec<VerifierError>) {
    if let Some(sched) = &module.schedule {
        for (i, b) in sched.bindings.iter().enumerate() {
            let ScheduleNode::Route { source, .. } = &b.node;
            if let Some(Carry { gain, pan, .. }) = carried(source)
                && !(gain.is_finite() && pan.is_none_or(|p| p.is_finite()))
            {
                err(errs, VerifyRule::V13, format!("schedule binding[{i}] has gain {gain} and pan {pan:?}"));
            }
        }
    }
    for pat in &module.patterns {
        check_pattern_finiteness(&pat.expr, errs);
    }
}

fn check_pattern_finiteness(e: &PatternExpr, errs: &mut Vec<VerifierError>) {
    let mut non_finite = |what: &str, v: f64| {
        if !v.is_finite() {
            err(errs, VerifyRule::V13, format!("{what} holds non-finite {v}"));
        }
    };
    match e {
        PatternExpr::Pure { atom } => match atom {
            crate::module::PatternAtom::Real { value } => non_finite("pattern atom", *value),
            crate::module::PatternAtom::Int { .. } => {}
        },
        PatternExpr::Degrade { prob, .. } => non_finite("degrade probability", *prob),
        PatternExpr::ScaleDeg { tonic_midi, steps, .. } => {
            non_finite("scale tonic", *tonic_midi);
            if steps.is_empty() {
                err(errs, VerifyRule::V13, "scale with no steps".into());
            }
        }
        PatternExpr::Chunk { n, .. } if !(1..=CHUNK_SLOTS).contains(n) => {
            err(errs, VerifyRule::V13, format!("a chunk of {n} slots"));
        }
        PatternExpr::SwingBy { n, .. } if *n <= 0 => {
            err(errs, VerifyRule::V13, format!("a swing of {n} parts"));
        }
        PatternExpr::Fast { factor: c, .. }
        | PatternExpr::Slow { factor: c, .. }
        | PatternExpr::Shift { amount: c, .. }
        | PatternExpr::Legato { factor: c, .. }
        | PatternExpr::SwingBy { x: c, .. }
            if c.den == 0 =>
        {
            err(errs, VerifyRule::V13, format!("rational {}/0", c.num));
        }
        _ => {}
    }
    for child in e.children() {
        check_pattern_finiteness(child, errs);
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{ContentHash, Edge, Graph, Node, NodeId, Op, Patch, SourceLoc};

    fn empty_patch() -> Patch {
        let mut graph = Graph::default();
        let id = NodeId(graph.nodes.len() as u32);
        graph.nodes.push(Node {
            id,
            op: Op::Const { value: 0.0 },
            identity: ContentHash::of(b"0"),
            source: SourceLoc::new(0, 0),
        });
        graph.outputs.push(id);
        Patch::new("test", graph, Default::default())
    }

    #[test]
    fn empty_module_passes_every_rule() {
        let m = Module::from_patch(empty_patch());
        let r = verify_module(&m);
        assert!(r.is_ok(), "expected pass, got {r:?}");
    }

    #[test]
    fn v01_catches_dangling_edges() {
        let mut m = Module::from_patch(empty_patch());
        m.signal.graph.edges.push(Edge {
            from: NodeId(99),
            to: NodeId(0),
            port: 0,
        });
        let errs = verify_module(&m).expect_err("should fail");
        assert!(errs.iter().any(|e| e.rule == VerifyRule::V01));
    }

    #[test]
    fn v11_catches_zero_bpm() {
        let mut m = Module::from_patch(empty_patch());
        m.transport = Some(crate::Transport {
            bpm: 0.0,
            beats_per_cycle: 4,
        });
        let errs = verify_module(&m).expect_err("should fail");
        assert!(errs.iter().any(|e| e.rule == VerifyRule::V11));
    }

    fn patch_with_stage(name: &str) -> Patch {
        let mut graph = Graph::default();
        let id = NodeId(graph.nodes.len() as u32);
        graph.nodes.push(Node {
            id,
            op: Op::Stage { name: name.into() },
            identity: ContentHash::of(b"0"),
            source: SourceLoc::new(0, 0),
        });
        graph.outputs.push(id);
        Patch::new("test", graph, Default::default())
    }

    #[test]
    fn v06_empty_stage_name_caught_by_bare_verify() {
        let m = Module::from_patch(patch_with_stage(""));
        let errs = verify_module(&m).expect_err("should fail");
        assert!(errs.iter().any(|e| e.rule == VerifyRule::V06));
    }

    #[test]
    fn v06_registry_probe_rejects_unknown_stage() {
        let m = Module::from_patch(patch_with_stage("nonexistent_stage"));
        // Bare verify_module accepts; registry-aware variant rejects.
        verify_module(&m).expect("bare verify accepts non-empty name");
        let errs = verify_module_with_registry(&m, |_| false).expect_err("should fail");
        assert!(errs.iter().any(|e| e.rule == VerifyRule::V06));
    }

    #[test]
    fn v06_registry_probe_accepts_known_stage() {
        let m = Module::from_patch(patch_with_stage("sine"));
        verify_module_with_registry(&m, |n| n == "sine").expect("registry accepts");
    }

    // ── inconsistent modules the engine would index out of bounds on ─────

    fn node(i: u32, op: Op) -> Node {
        Node {
            id: NodeId(i),
            op,
            identity: ContentHash::of(&i.to_le_bytes()),
            source: SourceLoc::new(0, 0),
        }
    }

    fn rules(m: &Module) -> Vec<VerifyRule> {
        verify_module(m).err().unwrap_or_default().into_iter().map(|e| e.rule).collect()
    }

    #[test]
    fn v01_catches_an_input_node_past_the_declared_inputs() {
        // `Op::Input { idx: 3 }` with one declared input: the engine reads
        // `inputs[3]` on the audio thread.
        let mut m = Module::from_patch(empty_patch());
        let g = &mut m.signal.graph;
        g.nodes.push(node(1, Op::Input { idx: 3 }));
        g.inputs.push(NodeId(1));
        assert!(rules(&m).contains(&VerifyRule::V01));
    }

    #[test]
    fn v01_catches_dangling_inputs_and_misnumbered_nodes() {
        let mut m = Module::from_patch(empty_patch());
        m.signal.graph.inputs.push(NodeId(7));
        assert!(rules(&m).contains(&VerifyRule::V01));
        let mut m = Module::from_patch(empty_patch());
        m.signal.graph.nodes[0].id = NodeId(4);
        assert!(rules(&m).contains(&VerifyRule::V01));
    }

    #[test]
    fn v02_catches_extra_and_duplicate_ports() {
        // An `Abs` with two edges into port 0 and none missing by count.
        let mut m = Module::from_patch(empty_patch());
        let g = &mut m.signal.graph;
        g.nodes.push(node(1, Op::Abs));
        g.edges.push(Edge { from: NodeId(0), to: NodeId(1), port: 0 });
        g.edges.push(Edge { from: NodeId(0), to: NodeId(1), port: 0 });
        assert!(rules(&m).contains(&VerifyRule::V02));
        // A `Max` fed on ports 0 and 5.
        let mut m = Module::from_patch(empty_patch());
        let g = &mut m.signal.graph;
        g.nodes.push(node(1, Op::Max));
        g.edges.push(Edge { from: NodeId(0), to: NodeId(1), port: 0 });
        g.edges.push(Edge { from: NodeId(0), to: NodeId(1), port: 5 });
        assert!(rules(&m).contains(&VerifyRule::V02));
        // An edge into a source.
        let mut m = Module::from_patch(empty_patch());
        let g = &mut m.signal.graph;
        g.nodes.push(node(1, Op::Const { value: 1.0 }));
        g.edges.push(Edge { from: NodeId(0), to: NodeId(1), port: 0 });
        assert!(rules(&m).contains(&VerifyRule::V02));
    }

    #[test]
    fn v03_catches_a_cycle_without_a_mem() {
        let ring = |op| {
            let mut m = Module::from_patch(empty_patch());
            let g = &mut m.signal.graph;
            g.nodes.extend([node(1, op), node(2, Op::Abs)]);
            g.edges.push(Edge { from: NodeId(1), to: NodeId(2), port: 0 });
            g.edges.push(Edge { from: NodeId(2), to: NodeId(1), port: 0 });
            rules(&m)
        };
        assert_eq!(ring(Op::Abs), vec![VerifyRule::V03]);
        assert_eq!(ring(Op::Mem { init: 0.0 }), vec![]);
    }

    #[test]
    fn v04_catches_two_nodes_with_one_identity() {
        let mut m = Module::from_patch(empty_patch());
        m.signal.graph.nodes.push(node(1, Op::Const { value: 1.0 }));
        assert_eq!(rules(&m), vec![]);
        m.signal.graph.nodes[1].identity = m.signal.graph.nodes[0].identity;
        assert_eq!(rules(&m), vec![VerifyRule::V04]);
    }

    #[test]
    fn v07_catches_a_param_that_is_not_in_the_manifest() {
        let mut m = Module::from_patch(empty_patch());
        m.signal.graph.nodes.push(node(1, Op::Param { name: "v.k".into() }));
        assert_eq!(rules(&m), vec![VerifyRule::V07]);
        m.signal.params.params.push(crate::ParamSpec {
            name: "v.k".into(),
            kind: crate::ParamKind::Real,
            default: 0.0,
            range: None,
            smooth_seconds: None,
            taper: Taper::Linear,
        });
        assert_eq!(rules(&m), vec![]);
    }

    fn voice_module() -> Module {
        use crate::module::{ExportedProcess, LocalSymbolId};
        let mut m = Module::from_patch(empty_patch());
        m.exports.processes.push(ExportedProcess {
            local: LocalSymbolId(0),
            name: "v".into(),
            patch_node_root: NodeId(0),
            voices: 1,
            inputs: vec![],
            knobs: vec![],
            unheard: false,
            item: None,
            span: None,
        });
        m.schedule = Some(crate::Schedule::default());
        m
    }

    fn route(m: &mut Module, source: crate::RouteSource, target: crate::RouteTarget) {
        m.schedule.as_mut().unwrap().bindings.push(crate::ScheduleBinding {
            identity: crate::BindingIdentity { target: target.clone() },
            node: ScheduleNode::Route { source, target },
            span: None,
        });
    }

    fn item(i: u32) -> crate::ItemRef {
        crate::ItemRef(crate::ItemId { local: crate::LocalSymbolId(i) })
    }

    #[test]
    fn v08_catches_routes_to_missing_voices_patterns_signals_and_ports() {
        use crate::{PatternId, PatternRef, RouteSource, RouteTarget, SignalId, SignalRef};
        let voice = |i| RouteTarget::Voice { process: item(i), name: "v".into() };
        // A route naming voice 9 of 1: the arrangement indexes
        // `processes[9]` and panics.
        let mut m = voice_module();
        route(&mut m, RouteSource::Pattern { pattern: PatternRef(PatternId(0)) }, RouteTarget::Param {
            process: item(9),
            name: "v".into(),
            param: "v.note".into(),
        });
        assert!(rules(&m).contains(&VerifyRule::V08));
        // A pattern, a signal and an audio port that do not exist.
        for (source, target) in [
            (RouteSource::Pattern { pattern: PatternRef(PatternId(0)) }, voice(0)),
            (RouteSource::Signal { signal: SignalRef(SignalId(0)) }, voice(0)),
            (
                RouteSource::Process { process: item(0), name: "v".into(), carry: Carry { gain: 1.0, mask: None, pan: None } },
                RouteTarget::Input { process: item(0), name: "v".into(), port: "in".into(), port_idx: 0 },
            ),
        ] {
            let mut m = voice_module();
            route(&mut m, source, target);
            assert!(rules(&m).contains(&VerifyRule::V08));
        }
        // A well-formed module passes.
        let mut m = voice_module();
        route(
            &mut m,
            RouteSource::Process { process: item(0), name: "v".into(), carry: Carry { gain: 1.0, mask: None, pan: None } },
            RouteTarget::Out,
        );
        assert_eq!(rules(&m), vec![]);
    }

    #[test]
    fn v08_catches_an_export_anchor_that_is_not_an_output() {
        let mut m = voice_module();
        m.exports.processes[0].patch_node_root = NodeId(5);
        assert!(rules(&m).contains(&VerifyRule::V08));
    }

    #[test]
    fn signal_patches_are_verified_too() {
        // A schedule's signal graph is built into its own engine; a
        // dangling edge in it is as fatal as one in the main graph.
        let mut m = voice_module();
        let mut sig = empty_patch();
        sig.graph.edges.push(Edge { from: NodeId(42), to: NodeId(0), port: 0 });
        m.schedule.as_mut().unwrap().signals.push(crate::SignalDef { id: crate::SignalId(0), patch: sig });
        assert!(rules(&m).contains(&VerifyRule::V01));
    }

    #[test]
    fn v13_catches_a_bar_that_is_no_length() {
        for (seconds, sound) in [(2.0, true), (0.0, false), (-2.0, false), (f64::NAN, false), (f64::INFINITY, false)] {
            let mut m = Module::from_patch(empty_patch());
            m.signal.graph.nodes.push(node(1, Op::Bar { seconds }));
            assert_eq!(rules(&m), if sound { vec![] } else { vec![VerifyRule::V13] }, "{seconds}");
        }
    }

    #[test]
    fn v13_catches_a_param_with_numbers_no_knob_has() {
        use crate::{ParamKind, ParamSpec};
        let (nan, inf) = (f64::NAN, f64::INFINITY);
        let check = |default, range, smooth_seconds, taper| {
            let mut m = Module::from_patch(empty_patch());
            m.signal.params.params.push(ParamSpec { name: "v.k".into(), kind: ParamKind::Real, default, range, smooth_seconds, taper });
            rules(&m)
        };
        for (default, range, smooth, taper) in [
            (220.0, None, None, Taper::Linear),
            (0.0, Some((0.0, 1.0)), Some(0.0), Taper::Linear),
            (-1.0, Some((-1.0, -1.0)), None, Taper::Linear),
            (8.0, Some((0.5, 8.0)), Some(0.02), Taper::Log),
            (2.0, Some((0.0, 3.0)), None, Taper::Step),
        ] {
            assert_eq!(check(default, range, smooth, taper), vec![], "{default} in {range:?}");
        }
        for (default, range, smooth, taper) in [
            (nan, None, None, Taper::Linear),
            (nan, Some((0.0, 1.0)), None, Taper::Linear),
            (0.5, Some((nan, 1.0)), None, Taper::Linear),
            (0.5, Some((0.0, inf)), None, Taper::Linear),
            (0.5, Some((1.0, 0.0)), None, Taper::Linear),
            (2.0, Some((0.0, 1.0)), None, Taper::Linear),
            (0.5, Some((0.0, 1.0)), None, Taper::Log),
            (0.5, Some((0.0, 1.0)), Some(-0.1), Taper::Linear),
            (0.5, Some((0.0, 1.0)), Some(nan), Taper::Linear),
        ] {
            assert_eq!(check(default, range, smooth, taper), vec![VerifyRule::V13], "{default} in {range:?}, {smooth:?}, {taper:?}");
        }
    }

    #[test]
    fn v13_catches_a_chunk_or_a_swing_of_no_parts() {
        use crate::module::{Cycle, PatternAtom, PatternDef, PatternExpr, PatternId};
        for (n, sound) in [(1, true), (0, false), (-4, false)] {
            let one = || Box::new(PatternExpr::Pure { atom: PatternAtom::Real { value: 1.0 } });
            for expr in [
                PatternExpr::Chunk { n, transform: one(), child: one() },
                PatternExpr::SwingBy { x: Cycle { num: 1, den: 3 }, n, child: one() },
            ] {
                let mut m = Module::from_patch(empty_patch());
                m.patterns.push(PatternDef { id: PatternId(0), name: "p".into(), expr });
                assert_eq!(rules(&m), if sound { vec![] } else { vec![VerifyRule::V13] }, "{n} parts");
            }
        }
    }

    #[test]
    fn v13_catches_a_zero_denominator() {
        use crate::module::{Cycle, PatternAtom, PatternDef, PatternExpr, PatternId};
        let mut m = Module::from_patch(empty_patch());
        m.patterns.push(PatternDef {
            id: PatternId(0),
            name: "p".into(),
            expr: PatternExpr::Fast {
                factor: Cycle { num: 1, den: 0 },
                child: Box::new(PatternExpr::Pure { atom: PatternAtom::Real { value: 1.0 } }),
            },
        });
        assert!(rules(&m).contains(&VerifyRule::V13));
    }

    #[test]
    fn v13_catches_a_scale_with_no_steps() {
        // The engine maps a degree with `degree.rem_euclid(steps.len())`.
        use crate::module::{PatternDef, PatternExpr, PatternId};
        let mut m = Module::from_patch(empty_patch());
        m.patterns.push(PatternDef {
            id: PatternId(0),
            name: "p".into(),
            expr: PatternExpr::ScaleDeg {
                tonic_midi: 48.0,
                steps: vec![],
                child: Box::new(PatternExpr::Mini { source: "0".into(), offset: None, places: vec![] }),
            },
        });
        assert!(rules(&m).contains(&VerifyRule::V13));
    }
}
