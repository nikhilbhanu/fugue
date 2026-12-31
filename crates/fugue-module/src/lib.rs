//! `fugue-module` — the graph IR.
//!
//! This crate is the **contract between authoring (the surface frontend) and
//! execution (every backend)**: a plain in-memory value, so that no backend
//! has to re-derive meaning from the surface syntax.
//!
//! The shape is a **typed graph**: nodes carry `Op`s, edges connect a node's
//! single output to another node's `port`-th input. Top-level fan-out lives in
//! `Graph::outputs`; fan-in lives in any node's edge set; back-edges (the
//! surface's `feedback` bindings) lower to an explicit `Op::Mem` node
//! that breaks the cycle with one sample of memory.
//!
//! ## What's in / what's not
//!
//! In: the `Patch` type, stable per-node identity, the parameter manifest,
//! and the routing / pattern tier in [`Module`]. Out, by design: how a stage
//! is computed — the IR names a stage, and the backend chooses how to
//! realise it. See [`Op`].
//!
//! ## Independence
//!
//! `fugue-module` does **not** depend on `fugue_kernel`, `fugue_compiler`, or any backend. The
//! IR is the contract; consumers point one way at it.

#![cfg_attr(not(any(test, feature = "std")), no_std)]
#![cfg_attr(not(test), warn(clippy::std_instead_of_core, clippy::std_instead_of_alloc, clippy::alloc_instead_of_core))]
#![cfg_attr(not(test), deny(clippy::indexing_slicing, clippy::string_slice, clippy::unwrap_used, clippy::expect_used, clippy::panic, clippy::unreachable))]
#![forbid(unsafe_code)]

#[macro_use]
extern crate alloc;

use alloc::{string::String, sync::Arc, vec::Vec};
use serde::Serialize;

pub mod module;
pub mod verify;
pub mod wire;

pub use module::{
    BindingIdentity, Carry, Cycle, ExportedProcess, Exports, ItemId, ItemRef, LiftOp,
    LocalSymbolId, Module, PatternAtom, PatternDef, PatternExpr, PatternId,
    PatternRef, RouteSource, RouteTarget, Schedule, ScheduleBinding, ScheduleNode,
    SignalDef, SignalId, SignalRef, Transport,
};
pub use verify::{VerifierError, VerifyRule, verify_module, verify_module_with_registry};

/// The one clock: fugue runs at 48 000 samples a second, on every host. The
/// lowerer turns `sr`, `bar` and the limits of the delay lines into numbers
/// with it, so a [`Module`] is only right at this rate.
pub const SAMPLE_RATE: u32 = 48_000;

// ─────────────────────────────────────────────────────────────────────────────
// Content hash
// ─────────────────────────────────────────────────────────────────────────────

/// The first 8 bytes of a blake3 hash: the hot-swap identity key carried on
/// [`Node::identity`]. Enough to tell the nodes of one file apart: with the most
/// a file may have (32,768) two agree once in 30 billion files, and the
/// verifier refuses that one.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, PartialOrd, Ord)]
pub struct ContentHash(pub [u8; 8]);

impl ContentHash {
    pub fn of(bytes: &[u8]) -> Self {
        let [a, b, c, d, e, f, g, h, ..] = *blake3::hash(bytes).as_bytes();
        Self([a, b, c, d, e, f, g, h])
    }

    pub fn to_hex(self) -> String {
        self.0.iter().map(|byte| format!("{byte:02x}")).collect()
    }
}

// ─────────────────────────────────────────────────────────────────────────────
// Source location (for stable per-node identity)
// ─────────────────────────────────────────────────────────────────────────────

/// Byte range into the surface source, for spans and diagnostics. NOT part
/// of `Node::identity` — identity hashes only `name_path` + `op.kind_tag()`,
/// so hot-swap matching survives edits that move a node's source position.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize)]
pub struct SourceLoc {
    pub start: u32,
    pub end: u32,
}

impl SourceLoc {
    pub const fn new(start: u32, end: u32) -> Self {
        Self { start, end }
    }
}

// ─────────────────────────────────────────────────────────────────────────────
// NodeId
// ─────────────────────────────────────────────────────────────────────────────

/// Position-based handle into `Graph::nodes`. Cheap to compare and pass around.
/// Stable identity for hot-swap matching lives on `Node::identity` instead —
/// `NodeId`s renumber every recompile, but `Node::identity`s do not.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, PartialOrd, Ord)]
pub struct NodeId(pub u32);

impl NodeId {
    pub fn idx(self) -> usize {
        self.0 as usize
    }
}

impl core::fmt::Display for NodeId {
    fn fmt(&self, f: &mut core::fmt::Formatter<'_>) -> core::fmt::Result {
        write!(f, "n{}", self.0)
    }
}

// ─────────────────────────────────────────────────────────────────────────────
// Op
// ─────────────────────────────────────────────────────────────────────────────

/// The set of operations a node can carry. Every stdlib stage is one
/// `Op::Stage { name }`; how it is computed lives in `fugue-stdlib`.
/// Parallel composition is several `Graph::outputs`; `feedback` is an
/// explicit [`Op::Mem`] node, so every cycle passes through a `Mem`.
#[derive(Debug, Clone, PartialEq)]
pub enum Op {
    /// Audio-sample literal (in SI units; surface `440Hz` becomes
    /// `Const { value: 440.0 }`).
    Const { value: f64 },

    /// Read a (smoothed-or-raw) param by name. Resolves against
    /// [`ParamManifest`] at backend-time.
    Param { name: String },

    /// Read process input by index. `process(in_l, in_r)` ⇒ `Input { idx: 0 }`,
    /// `Input { idx: 1 }`.
    Input { idx: u32 },

    /// 1-sample memory cell. The node's *output* reads the value stored at the
    /// previous sample; the node's single *input* (port 0) writes the value
    /// that will be read next sample. The surface's feedback bindings lower
    /// to one `Mem` per lane; the engine treats `Mem.out` as a source and
    /// `Mem.in` as a sink within a sample.
    Mem { init: f64 },

    /// Fixed-N sample feedforward delay (surface `@N(input)`). One input port.
    Delay { samples: u64 },

    /// A stdlib stage, by its registry name. Args (in declaration order)
    /// feed input ports `0..arity`.
    Stage { name: String },

    /// Outer-step sample counter, lifted to f32: outputs
    /// `(current_outer_step + offset) as f32`. Zero input ports — a graph
    /// source like [`Op::Param`] and [`Op::Input`]. The lowerer wires one
    /// into each stage that takes the clock, always with `offset = 0`.
    /// Faust emission is `ba.time`.
    SampleClock { offset: i32 },

    /// The length of one bar (one cycle) in seconds: the surface name `bar`.
    /// Zero input ports. The length is not part of the node's identity, so a
    /// tempo edit keeps the node, and the engine glides from the old length to
    /// the new one instead of jumping every delay that reads it.
    Bar { seconds: f64 },

    // ── arithmetic primitives ───────────────────────────────────────────
    Add,
    Sub,
    Mul,
    Div,
    /// Compile-time scalar gain. One input port; emitted by the lowerer for
    /// unary `-x` (as `Gain { factor: -1.0 }`) and any other constant-folded
    /// scaling.
    Gain { factor: f64 },

    // ── transcendentals (1 → 1) ─────────────────────────────────────────
    Sin,
    Cos,
    Tan,
    Ln,
    Sqrt,
    Abs,
    /// Round toward −∞ (Faust `floor`, C `floorf`); ±0, ±∞ and NaN pass through.
    Floor,
    /// 2 → 1 power: `pow(base, exp)`.
    Pow,
    /// 2 → 1 comparison: `1.0` if port 0 > port 1, else `0.0`. The surface
    /// `<`, `>=`, `<=` lower to this with swapped operands and/or `1 − x`.
    Gt,
    /// 2 → 1 `min(a, b)`: `b` if `b < a`, else `a` — Faust's `min` (C++
    /// `std::min`) on finite operands, signed zeros included. A NaN operand
    /// yields the other operand (IEEE 754 minNum, Rust's `f32::min`).
    Min,
    /// 2 → 1 `max(a, b)`: `b` if `a < b`, else `a`; NaN as [`Op::Min`].
    Max,
    /// The surface `xs[i]`: port 0 picks one of the signals on ports `1..=items`, or,
    /// with `items` 0, one of the numbers in `table`. The index is rounded down and
    /// wraps (−1 is the last); one that is not a finite number reads item 0. The
    /// table is shared by all who read it, the engines of a pool among them.
    Pick { items: u32, table: Arc<Vec<f32>> },
}

impl Op {
    /// Stable kind tag used in [`Node::compute_identity`]. Independent of any
    /// payload (so two `Const(440.0)` and `Const(880.0)` at the same
    /// `name_path` share an identity — that's intentional, since the surface edit
    /// "change `440Hz` to `880Hz`" should be a parameter retune, not a
    /// node delete+add).
    pub fn kind_tag(&self) -> &'static str {
        match self {
            Op::Const { .. } => "const",
            Op::Param { .. } => "param",
            Op::Input { .. } => "input",
            Op::Mem { .. } => "mem",
            Op::Delay { .. } => "delay",
            Op::Stage { .. } => "stage",
            Op::SampleClock { .. } => "sample_clock",
            Op::Bar { .. } => "bar",
            Op::Add => "add",
            Op::Sub => "sub",
            Op::Mul => "mul",
            Op::Div => "div",
            Op::Gain { .. } => "gain",
            Op::Sin => "sin",
            Op::Cos => "cos",
            Op::Tan => "tan",
            Op::Ln => "ln",
            Op::Sqrt => "sqrt",
            Op::Abs => "abs",
            Op::Floor => "floor",
            Op::Pow => "pow",
            Op::Gt => "gt",
            Op::Min => "min",
            Op::Max => "max",
            Op::Pick { .. } => "pick",
        }
    }

    /// How many ports it reads; a stage's row in the stdlib registry says how many it does.
    pub fn arity(&self) -> Option<u32> {
        Some(match self {
            Op::Stage { .. } => return None,
            Op::Const { .. } | Op::Param { .. } | Op::Input { .. } | Op::SampleClock { .. } | Op::Bar { .. } => 0,
            Op::Add | Op::Sub | Op::Mul | Op::Div | Op::Pow | Op::Gt | Op::Min | Op::Max => 2,
            Op::Mem { .. } | Op::Delay { .. } | Op::Gain { .. } => 1,
            Op::Sin | Op::Cos | Op::Tan | Op::Ln | Op::Sqrt | Op::Abs | Op::Floor => 1,
            Op::Pick { items, .. } => items.saturating_add(1),
        })
    }

    /// Whether an engine keeps anything of such a node from one sample to the next.
    pub fn has_state(&self) -> bool {
        matches!(self, Op::Mem { .. } | Op::Delay { .. } | Op::Stage { .. } | Op::Bar { .. })
    }

    /// Memory cells are dataflow-special: their *output* is a source within
    /// one sample (read of prior value), but their *input* is consumed at the
    /// end of the sample (write for next). Schedulers must treat them as
    /// pseudo-sources for the read-side and pseudo-sinks for the write-side.
    pub fn is_memory(&self) -> bool {
        matches!(self, Op::Mem { .. })
    }
}

// ─────────────────────────────────────────────────────────────────────────────
// Node + Edge + Graph
// ─────────────────────────────────────────────────────────────────────────────

/// A graph node. Carries an `Op`, a stable cross-recompile `identity` for
/// hot-swap diffing, and the source position it was lowered from.
#[derive(Debug, Clone, PartialEq)]
pub struct Node {
    pub id: NodeId,
    /// Stable across recompiles iff `(name_path, op_kind_tag)` are stable:
    /// the same line, and the same number among its kind along it
    /// (docs/DESIGN.md "Hot-swap DSP state migration"). The hot-swap planner (`fugue_eval::swap`) diffs `v_old.graph`
    /// against `v_new.graph` by this hash; matched nodes carry state across,
    /// new nodes get default-init, removed nodes drop their state.
    /// Source position is intentionally NOT part of the identity — an edit
    /// that only moves a node must not orphan its state across a hot-swap.
    /// See [`Node::compute_identity`].
    pub identity: ContentHash,
    pub op: Op,
    pub source: SourceLoc,
}

/// Topological order over the non-Mem skeleton of the graph.
///
/// Edges into `Op::Mem` nodes are write-back-at-end-of-sample; they do
/// not constrain within-sample evaluation order, so the topo sort cuts
/// them. Returns `None` if the remaining graph has a cycle (which would
/// mean an unguarded feedback loop the lowerer should have rejected).
/// The engine schedules its nodes in this order; the verifier's V03 is
/// this returning `Some`. Edge ends must be in range (V01).
#[allow(clippy::indexing_slicing, reason = "V01, which every caller has had checked")]
pub fn topological_order(graph: &Graph) -> Option<Vec<NodeId>> {
    let n = graph.nodes.len();
    let mut in_degree = vec![0u32; n];
    for edge in &graph.edges {
        if let Some(tgt) = graph.node(edge.to)
            && tgt.op.is_memory() {
                continue;
            }
        in_degree[edge.to.idx()] += 1;
    }
    let mut ready: alloc::collections::VecDeque<NodeId> = (0..n)
        .filter(|i| in_degree[*i] == 0)
        .map(|i| NodeId(i as u32))
        .collect();
    let mut order = Vec::with_capacity(n);
    let outgoing = graph.edges_by(|e| e.from);
    while let Some(id) = ready.pop_front() {
        order.push(id);
        for edge in outgoing.of(id) {
            if let Some(tgt) = graph.node(edge.to)
                && tgt.op.is_memory() {
                    continue;
                }
            let idx = edge.to.idx();
            in_degree[idx] -= 1;
            if in_degree[idx] == 0 {
                ready.push_back(edge.to);
            }
        }
    }
    (order.len() == n).then_some(order)
}

impl Node {
    /// Compute `identity` from the structural `name_path` + the op-kind tag.
    ///
    /// **Source position is deliberately not part of the hash.** Identity's
    /// purpose (per `Node::identity` doc) is "stable across recompiles ...
    /// matched nodes carry state across" — the hot-swap state migration
    /// use case. Source position is unstable across exactly the recompiles
    /// that matter (edits shift byte offsets), so including it would
    /// undermine the property. Disambiguation between same-kind nodes is
    /// the lowerer's job: it must produce `name_path` values that uniquely
    /// identify each node, e.g. `"lead.out.lpf#2.arg[1].sine#1"`. The kind tag
    /// (e.g. `"stage"`) is included as a second-layer disambiguator.
    ///
    /// Op-payload fields that affect *state shape* (e.g. `Stage::name`,
    /// `Delay::samples`) must be encoded into `name_path` by the lowerer
    /// so two nodes with state-shape-incompatible Ops never share an
    /// identity. Other payloads (e.g. `Const::value`, `Gain::factor`)
    /// don't affect state and may differ between same-identity nodes —
    /// that's intentional, since "change `440Hz` to `880Hz`" is a
    /// parameter retune and the surrounding stages should keep their
    /// state.
    pub fn compute_identity(name_path: &str, op: &Op) -> ContentHash {
        ContentHash::of(&[name_path, op.kind_tag()].join("\0").into_bytes())
    }
}

/// An edge: from a source node's single output to a destination node's
/// `port`-th input. Nodes are single-output; a stage that needs to fan out
/// does so by having several nodes read the same source.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub struct Edge {
    pub from: NodeId,
    pub to: NodeId,
    /// Which input port on `to`. 0-indexed in the order the destination Op
    /// declares its arguments.
    pub port: u32,
}

/// A graph's edges sorted by one end, so a pass that asks every node for its
/// own does not read every edge each time.
pub struct EdgesBy {
    edges: Vec<Edge>,
    /// Where each node's begin, and after the last node the end.
    starts: Vec<usize>,
}

impl EdgesBy {
    /// The edges at `id`, in the graph's order.
    pub fn of(&self, id: NodeId) -> &[Edge] {
        let at = |i: usize| self.starts.get(i).copied().unwrap_or(0);
        self.edges.get(at(id.idx())..at(id.idx() + 1)).unwrap_or_default()
    }
}

/// The dataflow graph itself. Invariants, checked by [`verify_module`]
/// (V01–V03):
///
/// - `nodes[i].id == NodeId(i)`; every `Edge.from`/`Edge.to`, `inputs` and
///   `outputs` entry is a valid index into `nodes`.
/// - Every node is fed on exactly its ports `0..arity`, once each.
/// - Every cycle passes through an `Op::Mem` node.
#[derive(Debug, Clone, Default, PartialEq)]
pub struct Graph {
    pub nodes: Vec<Node>,
    pub edges: Vec<Edge>,
    /// Patch-level inputs, in declaration order. Each is the `NodeId` of the
    /// `Op::Input { idx }` source for that channel.
    pub inputs: Vec<NodeId>,
    /// Patch-level outputs, in left-to-right order from the surface tuple.
    /// Each is the `NodeId` whose value is the patch's output for that slot.
    pub outputs: Vec<NodeId>,
}

impl Graph {
    pub fn node(&self, id: NodeId) -> Option<&Node> {
        self.nodes.get(id.idx())
    }

    /// The edges, looked up by the end that `end` picks. Counted into place, not
    /// sorted: a build does this for every process, and the browser builds on the
    /// audio thread.
    #[allow(clippy::indexing_slicing, reason = "V01, which every caller has had checked")]
    pub fn edges_by(&self, end: fn(&Edge) -> NodeId) -> EdgesBy {
        // `starts[i + 1]` is where the next edge of node `i` goes, until all have
        // gone in and it is where node `i + 1` begins.
        let (mut edges, mut starts) = (self.edges.clone(), vec![0; self.nodes.len() + 2]);
        self.edges.iter().for_each(|e| starts[end(e).idx() + 2] += 1);
        (1..starts.len()).for_each(|i| starts[i] += starts[i - 1]);
        for e in &self.edges {
            let at = &mut starts[end(e).idx() + 1];
            edges[*at] = *e;
            *at += 1;
        }
        EdgesBy { edges, starts }
    }
}

// ─────────────────────────────────────────────────────────────────────────────
// Param manifest
// ─────────────────────────────────────────────────────────────────────────────

/// Schema for a single parameter. The frontend checker emits it directly.
/// `Serialize` is for `fugue-play --check --json`, which reports the manifest.
#[derive(Debug, Clone, PartialEq, Serialize)]
pub struct ParamSpec {
    pub name: String,
    /// Type tag — `"real"`, `"bool"`, or `"quantity"`.
    #[serde(flatten)]
    pub kind: ParamKind,
    pub default: f64,
    pub range: Option<(f64, f64)>,
    /// The time in `smooth(t)`, in seconds: how long until 99% of a move is
    /// done. `None` means that it steps.
    pub smooth_seconds: Option<f64>,
    pub taper: Taper,
}

#[derive(Debug, Clone, PartialEq, Serialize)]
#[serde(tag = "type", rename_all = "lowercase")]
pub enum ParamKind {
    Real,
    Bool,
    /// Unit-tagged quantity. `unit` is a human-readable monomial string.
    Quantity { unit: String },
}

#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize)]
#[serde(rename_all = "lowercase")]
pub enum Taper {
    #[default]
    Linear,
    Log,
    /// Whole numbers only, evenly spaced: whatever writes the param lands on
    /// the nearest.
    Step,
}

#[derive(Debug, Clone, Default, PartialEq)]
pub struct ParamManifest {
    pub params: Vec<ParamSpec>,
}

// ─────────────────────────────────────────────────────────────────────────────
// ParamError — typed result of a parameter update
// ─────────────────────────────────────────────────────────────────────────────
//
// `set_param` returns `Result<(), ParamError>` rather than silently
// no-opping on a name miss — the caller decides what a miss means.

/// Why a parameter update did not apply.
///
/// The runtime engine returns `Result<(), ParamError>`
/// from `set_param` / `set_param_by_idx`. The error type is
/// allocation-bearing on construction (the `UnknownName` variant carries a
/// `String`), but the success path returns `Ok(())` which is zero-sized —
/// RT-safe under rtsan. Errors mean caller bugs, not steady-state audio-thread
/// events.
#[derive(Debug, Clone, PartialEq)]
pub enum ParamError {
    /// Caller passed a parameter name that isn't in the patch's
    /// [`ParamManifest`].
    UnknownName(String),
    /// `set_param_by_idx` received an index outside `0..param_count`.
    /// `len` is the manifest's param count; callers should resolve the
    /// index once via `Engine::param_index` and reuse it.
    OutOfBoundsIdx { idx: usize, len: usize },
    /// The value falls outside the parameter's declared range. Only
    /// fires when [`ParamSpec::range`] is `Some((min, max))`. Plain
    /// unranged params skip the check.
    OutOfRange { value: f32, min: f32, max: f32 },
    /// A `Bool`-typed param received a value other than `{0.0, 1.0}`.
    /// `kind` names the discrete domain (`"bool"`).
    Quantised { value: f32, kind: &'static str },
    /// The value is NaN or infinite. Rejected for *all* params (ranged or
    /// not) — a non-finite value entering a smoother's IIR state poisons
    /// the whole signal permanently (`coef*NaN + … = NaN` forever).
    NonFinite { value: f32 },
    /// A line of the score drives the param, so a hand does not.
    Routed,
}

impl core::fmt::Display for ParamError {
    fn fmt(&self, f: &mut core::fmt::Formatter<'_>) -> core::fmt::Result {
        match self {
            ParamError::UnknownName(name) => write!(f, "unknown @param `{name}`"),
            ParamError::OutOfBoundsIdx { idx, len } => {
                write!(f, "param index {idx} out of bounds (manifest has {len})")
            }
            ParamError::OutOfRange { value, min, max } => {
                write!(f, "value {value} outside declared range [{min}, {max}]")
            }
            ParamError::Quantised { value, kind } => {
                write!(f, "value {value} not in the {kind} discrete domain")
            }
            ParamError::NonFinite { value } => {
                write!(f, "value {value} is not finite (NaN or infinite)")
            }
            ParamError::Routed => write!(f, "a line of the score drives this knob; delete the line to set it by hand"),
        }
    }
}

impl core::error::Error for ParamError {}

// ─────────────────────────────────────────────────────────────────────────────
// Patch: the signal-tier value
// ─────────────────────────────────────────────────────────────────────────────

/// A complete patch: graph + param manifest.
#[derive(Debug, Clone, PartialEq)]
pub struct Patch {
    pub name: String,
    pub graph: Graph,
    pub params: ParamManifest,
}

impl Patch {
    pub fn new(
        name: impl Into<String>,
        graph: Graph,
        params: ParamManifest,
    ) -> Self {
        Self {
            name: name.into(),
            graph,
            params,
        }
    }
}
