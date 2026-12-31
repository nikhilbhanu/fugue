//! Lowering: the surface AST → `fugue_module::Module`.
//!
//! The bridge from the surface DSL to the IR contract. Every backend
//! (`fugue-eval`, `fugue-wasm`) consumes `fugue_module::Module`, and
//! `fugue_validate::to_faust` its graph alone; the lowerer is the single producer.
//!
//! Each `process` def in the [plan](crate::plan) becomes one arrangement
//! voice, lowered to an independent signal graph. The voice graphs merge
//! into `module.signal` (a node-id-offset concatenation — voice subgraphs
//! are disjoint), each voice's output root anchored in `exports.processes`.
//! The runtime walker (`fugue_eval::build_arrangement_from_module`) splits
//! `module.signal` back into per-voice subgraphs at those anchors.
//!
//! Transformations applied here:
//!
//! - **Pipeline first-arg threading.** `x |> f(a, b)` ⇒ `f(x, a, b)`.
//! - **A line is built once.** Later lines read the nodes of `name = expr`;
//!   no closures, no recursion.
//! - **Functions written in.** A call ([`Expr::Inline`]) lowers its arguments,
//!   then the function's lines, under names of its own.
//! - **Arithmetic to graph nodes.** `a + b` ⇒ an `Op::Add` with two edges.
//! - **Unary minus to gain.** `-x` ⇒ `Op::Gain { factor: -1 }`.
//! - **Param refs.** A reference to a declared `param.*` ⇒ `Op::Param`.
//! - **`feedback` lowers to `Op::Mem`.** Every cycle passes through one
//!   explicit one-sample memory cell — backends never see implicit edges.
//! - **`x |> mix(M)` scalarized.** Each row folds to a sum-of-products of
//!   `Op::Gain` / `Op::Add` nodes.
//! - **`out = (a, b, …)` lowers to multiple `Graph::outputs`.**

use fugue_kernel::math;
use alloc::{boxed::Box, string::{String, ToString}, sync::Arc, vec::Vec};
use crate::Diagnostic;
use crate::ir::{StageSig, Ty};
use crate::check::{call_key, check, literal, shape, si, stands_on_whole};
use crate::plan::{ArrangementPlan, BAR, DrivePlan, LIVE, ModulatePlan, PlannedKind, SendPlan, SendTarget, VoicePlan};
use crate::surface::{BinOp, Expr, ProcessStmt, Span, Taper, UnOp};
use crate::token::UnitSuffix;
use fugue_stdlib::registry::PortKind;
use fugue_tonal::AtomRole;
use fugue_module::module::{
    BindingIdentity, Carry, Cycle as IrCycle, ExportedKnob, ExportedProcess, Exports, ItemId, ItemRef, LiftOp,
    LocalSymbolId, PatternAtom, PatternDef, PatternExpr, PatternId, PatternRef, RouteSource,
    RouteTarget, Schedule, ScheduleBinding, ScheduleNode, SignalDef, SignalId,
    SignalRef, Transport,
};
use fugue_module::{
    Edge, Graph, Module, Node, NodeId, Op, ParamManifest, Patch, SAMPLE_RATE, SourceLoc,
};
use alloc::collections::{BTreeMap, BTreeSet};

/// The signal graph of a compiled file without its score (see
/// [`crate::compile`]): what `Engine::build` and `fugue_validate::to_faust`
/// take. The full arrangement is a `fugue_module::Module`.
#[derive(Debug, Clone)]
pub struct LoweredPatch {
    /// The graph IR.
    pub ir: Patch,
}

// ─────────────────────────────────────────────────────────────────────────────
// Public entry point
// ─────────────────────────────────────────────────────────────────────────────

/// Check a planned arrangement and lower it into a `fugue_module::Module`. A quote's atoms
/// are read when the engine is built, which a refused piece never is, so they are read
/// here when anything else is wrong.
pub fn lower(plan: &ArrangementPlan) -> Result<Module, Vec<Diagnostic>> {
    lower_sound(plan).map_err(|mut errors| {
        for e in misread_quotes(plan, &BTreeSet::new()) {
            if !errors.contains(&e) {
                errors.push(e);
            }
        }
        errors
    })
}

fn lower_sound(plan: &ArrangementPlan) -> Result<Module, Vec<Diagnostic>> {
    let checked = check(plan)?;
    let mut errors: Vec<Diagnostic> = Vec::new();

    let sigs = crate::stdlib_sigs::registry();

    let mut built: Vec<Graph> = Vec::new();
    let mut faults: Vec<Vec<Diagnostic>> = Vec::new();
    let mut nodes = 0;
    for voice in &plan.voices {
        let mut own = Vec::new();
        built.push(lower_voice(voice, plan, &checked.widths, GraphBuilder::new(plan.bpm, nodes, &sigs), &checked.params, &mut own));
        faults.push(own);
        nodes += built.last().map_or(0, |graph| graph.nodes.len());
        if refuse_too_many(nodes, &voice.span, &mut errors) {
            break;
        }
    }

    errors.extend(crate::plan::told_once(&plan.voices, faults));
    let mut score = Score::default();
    for (nth, drive) in plan.drives.iter().enumerate() {
        errors.extend(lift_drive(nth, drive, plan, &mut score).err());
    }
    for m in &plan.modulations {
        if let Err(e) = lift_modulation(m, plan, &mut score, &mut errors) {
            errors.push(e);
        }
    }
    validate_event_routes(plan, &mut errors);
    let mut sent = Vec::new();
    for send in &plan.sends {
        errors.extend(lift_send(send, plan, &mut sent, &mut score).err());
    }
    refuse_send_loops(plan, &mut errors);
    lift_signal_mods(plan, &checked.widths, nodes, &sigs, &mut score, &mut errors);
    refuse_second_route(plan, &mut errors);

    if !errors.is_empty() {
        return Err(errors);
    }
    Ok(lift(plan, built, checked.params, score))
}

// ─────────────────────────────────────────────────────────────────────────────
// Per-voice lowering
// ─────────────────────────────────────────────────────────────────────────────

fn lower_voice(
    voice: &VoicePlan,
    plan: &ArrangementPlan,
    widths: &Widths,
    mut gb: GraphBuilder,
    params: &ParamManifest,
    errors: &mut Vec<Diagnostic>,
) -> Graph {
    let mut bindings = Bindings {
        locals: BTreeMap::new(),
        renames: &voice.renames,
        plan,
        widths,
        owner: voice.name.clone(),
    };

    // Audio inputs allocate `Op::Input` nodes and bind as locals.
    let voice_loc = source_loc(&voice.span);
    // A two-wide port (docs/DESIGN.md §17) takes two consecutive engine lanes.
    let mut inputs: Vec<NodeId> = Vec::with_capacity(voice.audio_inputs.len());
    for (port, (name, &width)) in voice.audio_inputs.iter().zip(&voice.input_widths).enumerate() {
        let mut lanes = Vec::with_capacity(width);
        for ch in 0..width {
            let path = lane_path(&format!("{}.in[{port}]", voice.name), width, ch);
            let node = gb.add_node(Op::Input { idx: inputs.len() as u32 }, voice_loc, &path);
            inputs.push(node);
            lanes.push(node);
        }
        bindings.locals.insert(name.clone(), Bank::of(lanes));
    }

    // One graph output per lane. A body with no `out` falls back to 0.
    let outputs = match lower_body(&voice.body, &mut bindings, &mut gb, errors, &voice.name) {
        Some(e) => lower_expr(e, &bindings, &mut gb, errors, &format!("{}.out", voice.name)).0,
        None => vec![gb.add_node(Op::Const { value: 0.0 }, voice_loc, &format!("{}.out", voice.name))],
    };
    refuse_long_times(&gb, params, errors);

    Graph { nodes: gb.nodes, edges: gb.edges, inputs, outputs }
}

/// Lower a body's statements in source order, each under the name path
/// `{process}.{name}`: a body binds a name once. Bindings extend `locals`; the
/// `out` expression is returned for the caller to lower last, so it sees every
/// binding.
fn lower_body<'e>(
    body: &'e [ProcessStmt],
    bindings: &mut Bindings,
    gb: &mut GraphBuilder,
    errors: &mut Vec<Diagnostic>,
    process: &str,
) -> Option<&'e Expr> {
    let mut out_expr: Option<&Expr> = None;
    for stmt in body {
        if gb.full() {
            break;
        }
        match stmt {
            ProcessStmt::Bind { name, value, .. } if name == "out" => {
                out_expr = Some(value);
            }
            ProcessStmt::Bind { name, value, .. } => {
                let bank = lower_expr(value, bindings, gb, errors, &format!("{process}.{name}"));
                bindings.locals.insert(name.clone(), bank);
            }
            ProcessStmt::Feedback { name, value, span } => {
                lower_feedback(name, value, span, bindings, gb, errors, process);
            }
            ProcessStmt::FeedbackBlock { bindings: bs, .. } => {
                lower_feedback_block(bs, bindings, gb, errors, process);
            }
            ProcessStmt::ParamDecl { .. } => {}
        }
    }
    out_expr
}

/// `feedback name = value` — a single-wire recursion: `value` computes
/// `name[t]` while reading `name[t-1]` through a `Mem` cell. A width-N
/// feedback wire (docs/DESIGN.md §14 Feedback banks) gets one `Mem` per lane.
/// The lane width comes from check's fixpoint, since the `Mem`s precede the
/// RHS lowering.
fn lower_feedback(
    name: &str,
    value: &Expr,
    span: &Span,
    bindings: &mut Bindings,
    gb: &mut GraphBuilder,
    errors: &mut Vec<Diagnostic>,
    process: &str,
) {
    let loc = source_loc(span);
    let path = format!("{process}.{name}");
    let mems = feedback_mems(gb, &path, bindings.width_of(name), loc);
    let inner = bindings.with_local(name.to_string(), Bank::of(mems.clone()));
    let body = lower_expr(value, &inner, gb, errors, &path);
    for (i, &mem) in mems.iter().enumerate() {
        gb.add_edge(body.lane(i), mem, 0);
    }
    bindings.locals.insert(name.to_string(), body);
}

/// `feedback { a = e1; b = e2 }` — a mutual letrec: one `Mem` per lane per
/// name, every RHS lowered with all names bound to their Mem banks (so
/// cross-references read the previous sample), each RHS wired back lane-wise
/// into its own Mems. A `let` line is lowered once, in place, with no `Mem`:
/// later lines and the body after the block share its nodes.
fn lower_feedback_block(
    bs: &[crate::surface::FeedbackBinding],
    bindings: &mut Bindings,
    gb: &mut GraphBuilder,
    errors: &mut Vec<Diagnostic>,
    process: &str,
) {
    let mut rec = bindings.clone();
    let mut mem_banks: Vec<Vec<NodeId>> = Vec::with_capacity(bs.len());
    for b in bs {
        if b.local {
            mem_banks.push(Vec::new());
            continue;
        }
        let w = bindings.width_of(&b.name);
        let mems = feedback_mems(gb, &format!("{process}.{}", b.name), w, source_loc(&b.span));
        rec.locals.insert(b.name.clone(), Bank::of(mems.clone()));
        mem_banks.push(mems);
    }
    let mut rhs_banks: Vec<Bank> = Vec::with_capacity(bs.len());
    for b in bs {
        let rhs = lower_expr(&b.value, &rec, gb, errors, &format!("{process}.{}", b.name));
        if b.local {
            rec.locals.insert(b.name.clone(), rhs.clone());
        }
        rhs_banks.push(rhs);
    }
    for (mems, rhs) in mem_banks.iter().zip(&rhs_banks) {
        for (i, &mem) in mems.iter().enumerate() {
            gb.add_edge(rhs.lane(i), mem, 0);
        }
    }
    for (b, rhs) in bs.iter().zip(rhs_banks) {
        bindings.locals.insert(b.name.clone(), rhs);
    }
}

/// Allocate the `Op::Mem` cells for the feedback wire at `path`, one per lane.
fn feedback_mems(gb: &mut GraphBuilder, path: &str, w: usize, loc: SourceLoc) -> Vec<NodeId> {
    (0..w.max(1))
        .map(|i| gb.add_node(Op::Mem { init: 0.0 }, loc, &format!("{}.mem", lane_path(path, w, i))))
        .collect()
}

// ─────────────────────────────────────────────────────────────────────────────
// Bindings
// ─────────────────────────────────────────────────────────────────────────────

#[derive(Clone)]
struct Bindings<'a> {
    /// Locals from bindings / audio inputs / feedback wires → built bank.
    locals: BTreeMap<String, Bank>,
    /// Body-local name → flat param name. A name here that is not a local
    /// resolves to an `Op::Param`.
    renames: &'a BTreeMap<String, String>,
    /// For its matrices and tables.
    plan: &'a ArrangementPlan,
    /// Binding widths from `check` (docs/DESIGN.md §14 Feedback banks), and whose
    /// lines are being lowered: a voice's, or a call's ([`call_key`]).
    widths: &'a Widths,
    owner: String,
}

type Widths = BTreeMap<String, BTreeMap<String, usize>>;

impl Bindings<'_> {
    /// Lane count of the feedback wire `name` in the body being lowered — from
    /// check's fixpoint, since the `Mem`s are created before their RHS.
    fn width_of(&self, name: &str) -> usize {
        self.widths.get(&self.owner).and_then(|m| m.get(name)).copied().unwrap_or(1)
    }

    fn with_local(&self, name: String, value: Bank) -> Self {
        let mut next = self.clone();
        next.locals.insert(name, value);
        next
    }
}

// ─────────────────────────────────────────────────────────────────────────────
// GraphBuilder
// ─────────────────────────────────────────────────────────────────────────────

struct GraphBuilder<'a> {
    sigs: &'a BTreeMap<String, StageSig>,
    /// How many of a kind each chain has so far ([`Self::nth`]).
    seen: BTreeMap<String, usize>,
    /// Nodes in the file's graphs before this one.
    before: usize,
    nodes: Vec<Node>,
    edges: Vec<Edge>,
    /// Per node, the number it is at all times, if it is made of nothing but numbers and
    /// `bar`, which hold still until the next edit.
    steady: Vec<Option<f64>>,
    /// The length of one bar, in seconds, off the tempo the transport runs at.
    bar: f64,
    /// Every time a stage keeps in a buffer (see `stdlib_sigs::held_time`).
    held: Vec<HeldTime>,
}

/// One call's time that must fit in the stage's buffer.
struct HeldTime {
    stage: String,
    /// Per lane, the nodes that add up to it.
    lanes: Vec<Vec<NodeId>>,
    span: Span,
}

impl<'a> GraphBuilder<'a> {
    fn new(bpm: f64, before: usize, sigs: &'a BTreeMap<String, StageSig>) -> Self {
        Self {
            sigs,
            seen: BTreeMap::new(),
            before,
            nodes: Vec::new(),
            edges: Vec::new(),
            steady: Vec::new(),
            bar: 240.0 / f64::from(bpm as f32),
            held: Vec::new(),
        }
    }

    /// The name path of the next `kind` on the chain at `path`: its place is its
    /// number among its kind, from the source on (docs/DESIGN.md "Hot-swap DSP
    /// state migration", Identity). So call it once what comes before is lowered.
    fn nth(&mut self, path: &str, kind: &str) -> String {
        let at = format!("{path}.{kind}");
        let n = self.seen.entry(at.clone()).or_default();
        *n += 1;
        format!("{at}#{n}")
    }

    /// A node that nothing goes into yet.
    fn add_node(&mut self, op: Op, source: SourceLoc, name_path: &str) -> NodeId {
        self.node(op, source, name_path, &[])
    }

    fn add_edge(&mut self, from: NodeId, to: NodeId, port: u32) {
        if !self.full() {
            self.edges.push(Edge { from, to, port });
        }
    }

    /// A node with each of `from` on the port of its place there. Past
    /// [`crate::limits::NODES`] nothing more is added: any node stands for it
    /// until the graph is refused ([`refuse_too_many`]).
    fn node(&mut self, op: Op, source: SourceLoc, name_path: &str, from: &[NodeId]) -> NodeId {
        if self.full() && !self.nodes.is_empty() {
            return NodeId(0);
        }
        let value = match &op {
            Op::Const { value } | Op::Bar { seconds: value } => Some(*value),
            _ => arithmetic(&op, |i| self.steady(*from.get(i)?)),
        };
        self.steady.push(value);
        let id = NodeId(self.nodes.len() as u32);
        let identity = Node::compute_identity(name_path, &op);
        self.nodes.push(Node { id, identity, op, source });
        for (port, &from) in (0..).zip(from) {
            self.add_edge(from, id, port);
        }
        id
    }

    /// The number node `id` is at all times, if it is one.
    fn steady(&self, id: NodeId) -> Option<f64> {
        self.steady.get(id.idx()).copied().flatten()
    }

    /// `op` on each lane of `from`, as many as the widest has.
    fn lanes(&mut self, op: Op, source: SourceLoc, at: &str, from: &[&Bank]) -> Bank {
        let w = from.iter().map(|b| b.width()).max().unwrap_or(1);
        let lane = |i| {
            let from: Vec<NodeId> = from.iter().map(|b| b.lane(i)).collect();
            self.node(op.clone(), source, &lane_path(at, w, i), &from)
        };
        Bank::of((0..w).map(lane).collect())
    }

    /// `terms` added from the left.
    fn add_up(&mut self, terms: impl IntoIterator<Item = NodeId>, source: SourceLoc, path: &str) -> Option<NodeId> {
        let mut terms = terms.into_iter();
        let first = terms.next()?;
        let add = |sum, (k, next)| self.node(Op::Add, source, &format!("{path}.add[{k}]"), &[sum, next]);
        Some(terms.enumerate().fold(first, add))
    }

    fn full(&self) -> bool {
        self.before + self.nodes.len() > crate::limits::NODES
    }
}

/// What `op` makes of the numbers on its ports, if it is arithmetic and they are known.
fn arithmetic(op: &Op, port: impl Fn(usize) -> Option<f64>) -> Option<f64> {
    let two = |f: fn(f64, f64) -> f64| Some(f(port(0)?, port(1)?));
    match op {
        Op::Gain { factor } => Some(port(0)? * factor),
        Op::Add => two(|a, b| a + b),
        Op::Sub => two(|a, b| a - b),
        Op::Mul => two(|a, b| a * b),
        Op::Div => two(|a, b| a / b),
        Op::Min => two(f64::min),
        Op::Max => two(f64::max),
        _ => None,
    }
}

fn refuse_too_many(nodes: usize, span: &Span, errors: &mut Vec<Diagnostic>) -> bool {
    let over = nodes > crate::limits::NODES;
    if over {
        let message = format!("with this the file makes more than {} nodes: fewer lanes or fewer lines", crate::limits::NODES);
        errors.push(Diagnostic::new(span.clone(), message));
    }
    over
}

/// Lane `i` of the `w` at `path`. One alone has the path's own name.
fn lane_path(path: &str, w: usize, i: usize) -> String {
    if w <= 1 { path.into() } else { format!("{path}[ch{i}]") }
}

fn source_loc(span: &Span) -> SourceLoc {
    SourceLoc::new(span.start as u32, span.end as u32)
}

// ─────────────────────────────────────────────────────────────────────────────
// Expression lowering
// ─────────────────────────────────────────────────────────────────────────────

/// Lower `expr` as the chain at `path`. What a chain grows by (`|>`, an operator,
/// a call around it) leaves `path` to what was there and takes a name after it
/// ([`GraphBuilder::nth`]); a side operand or argument is a chain of its own, under
/// the name of what reads it.
fn lower_expr(
    expr: &Expr,
    bindings: &Bindings,
    gb: &mut GraphBuilder,
    errors: &mut Vec<Diagnostic>,
    path: &str,
) -> Bank {
    let loc = source_loc(&expr.span());
    match expr {
        Expr::Number { value, suffix, .. } => {
            let value = match suffix {
                Some(s) => *value * s.scale(),
                None => *value,
            };
            Bank::mono(gb.add_node(Op::Const { value }, loc, &format!("{path}.const")))
        }

        Expr::Str { .. } => unchecked(expr.span(), gb, errors, path),

        Expr::Path { segments, .. } => {
            let name = segments.join(".");
            if let Some(bank) = bindings.locals.get(&name) {
                bank.clone()
            } else if let Some(flat) = bindings.renames.get(&name) {
                Bank::mono(gb.add_node(
                    Op::Param { name: flat.clone() },
                    loc,
                    &format!("{path}.param.{flat}"),
                ))
            } else if name == "sr" {
                Bank::mono(gb.add_node(Op::Const { value: f64::from(SAMPLE_RATE) }, loc, &format!("{path}.sr")))
            } else if name == BAR {
                Bank::mono(gb.add_node(Op::Bar { seconds: gb.bar }, loc, &format!("{path}.bar")))
            } else {
                unchecked(expr.span(), gb, errors, path)
            }
        }

        Expr::Call { callee, args, .. } => {
            let arg_refs: Vec<&Expr> = args.iter().collect();
            lower_call(callee, &arg_refs, loc, expr.span(), bindings, gb, errors, path)
        }

        Expr::Pipeline { lhs, rhs, .. } => {
            // `x |> f(a, b)` ≡ `f(x, a, b)` — thread the piped value in as arg[0]
            // and delegate to the shared call lowerer so banks and every
            // cross-lane form (`fan` / `mix` / `sum`, stereo stages) are
            // handled in one place.
            if let Expr::Call { callee, args, .. } = rhs.as_ref() {
                let mut all: Vec<&Expr> = Vec::with_capacity(args.len() + 1);
                all.push(lhs.as_ref());
                all.extend(args.iter());
                lower_call(callee, &all, loc, expr.span(), bindings, gb, errors, path)
            } else {
                unchecked(rhs.span(), gb, errors, path)
            }
        }

        Expr::Binary { op, lhs, rhs, .. } => {
            // Pointwise lift with 1-broadcast (docs/DESIGN.md §14 pointwise lift):
            // both operands lower as banks; a width-1 operand broadcasts.
            // The chain goes on through the left one, or past a number there: an
            // edit to `0.5 * x` adds nothing in front of `x`. `-` counts with `+`
            // and `/` with `*`, so changing one for the other keeps the side.
            let kind = match op {
                BinOp::Add | BinOp::Sub => "+",
                BinOp::Mul | BinOp::Div => "*",
                _ => ">",
            };
            let turned = literal(lhs).is_some();
            let (chain, side) = if turned { (rhs, lhs) } else { (lhs, rhs) };
            let chain = lower_expr(chain, bindings, gb, errors, path);
            let at = gb.nth(path, kind);
            let side = lower_expr(side, bindings, gb, errors, &format!("{at}.side"));
            let (lb, rb) = if turned { (side, chain) } else { (chain, side) };
            let node = match op {
                BinOp::Add => Op::Add,
                BinOp::Sub => Op::Sub,
                BinOp::Mul => Op::Mul,
                BinOp::Div => Op::Div,
                _ => {
                    let w = lb.width().max(rb.width());
                    let compare = |i| compare(gb, *op, lb.lane(i), rb.lane(i), loc, &lane_path(&at, w, i));
                    return Bank::of((0..w).map(compare).collect());
                }
            };
            gb.lanes(node, loc, &at, &[&lb, &rb])
        }

        Expr::Unary { op: UnOp::Neg, expr: inner, .. } => {
            // Unary minus lifts pointwise: one `Gain{-1}` per lane.
            let t = lower_expr(inner, bindings, gb, errors, path);
            let at = gb.nth(path, "neg");
            gb.lanes(Op::Gain { factor: -1.0 }, loc, &at, &[&t])
        }

        Expr::AtDelay { count, input, .. } => {
            // `@n(input)` fixed integer delay, lifted pointwise over the input.
            let inp = lower_expr(input, bindings, gb, errors, path);
            let samples = literal(count).map_or(0, |(n, _)| n as u64);
            if samples == 0 {
                return inp;
            }
            let at = gb.nth(path, &format!("@{samples}"));
            gb.lanes(Op::Delay { samples }, loc, &at, &[&inp])
        }

        Expr::Vector { items, .. } => {
            // Bank construction `(e1, …, eN)`: each item is a chain of its own, and
            // one lane, or all of them as many (the checker sees to it).
            // One alone is the first of a `sum`, and as wide as it is.
            if let [one] = &items[..] {
                return lower_expr(one, bindings, gb, errors, &format!("{path}[0]"));
            }
            let item = |(i, e)| lower_expr(e, bindings, gb, errors, &format!("{path}[{i}]"));
            let items: Vec<Bank> = items.iter().enumerate().map(item).collect();
            let wide = items.first().map_or(1, Bank::width);
            Bank(items.into_iter().flat_map(|b| b.0).collect(), if wide > 1 { wide } else { 0 })
        }

        Expr::ListLit { items, .. } => {
            // A `[c1, …, cN]` const vector in signal position (docs/DESIGN.md §14
            // Const data): one `Op::Const` per element (folded value,
            // unit-scaled), lane i = element i. Zips a stage arg (`delay([…])`)
            // or a pointwise operand (`bank * [1,-1,…]`); it may widen a width-1
            // path. Top-level `[…]` bindings are stashed / matrix-lifted in plan.
            let lanes: Vec<NodeId> = items
                .iter()
                .enumerate()
                .map(|(k, e)| {
                    let eloc = source_loc(&e.span());
                    match literal(e).map(|(value, suffix)| si(value, suffix)) {
                        Some(v) => gb.add_node(Op::Const { value: v }, eloc, &format!("{path}[{k}].const")),
                        None => unchecked(e.span(), gb, errors, path).scalar(),
                    }
                })
                .collect();
            Bank::of(lanes)
        }

        Expr::Index { base, index, .. } => {
            // Item `k` of a list (docs/DESIGN.md §14 Indexing). A constant one is
            // there already, but for a number of a matrix or a table; a signal
            // picks by one `Op::Pick` a lane.
            let name = base.as_single_ident().filter(|name| !bindings.locals.contains_key(*name)).unwrap_or_default();
            // Per lane of the result, the numbers to pick from.
            let tables: Vec<Arc<Vec<f32>>> = if let Some(table) = bindings.plan.tables.get(name) {
                vec![table.values.clone()]
            } else if let Some(mat) = bindings.plan.matrices.get(name) {
                let column = |j: usize| (0..mat.rows()).filter_map(|r| mat.row(r).get(j).copied()).collect::<Vec<f32>>();
                (0..mat.cols() as usize).map(|j| Arc::new(column(j))).collect()
            } else {
                Vec::new()
            };
            if let Some((k, _)) = literal(index) {
                let k = k as usize;
                if tables.is_empty() {
                    let list = lower_expr(base, bindings, gb, errors, path);
                    return list.items().get(k).cloned().unwrap_or_else(|| unchecked(expr.span(), gb, errors, path));
                }
                let lane = |(j, t): (usize, &Arc<Vec<f32>>)| {
                    let value = t.get(k).copied().unwrap_or_default().into();
                    gb.add_node(Op::Const { value }, loc, &format!("{}.const", if tables.len() > 1 { format!("{path}[{j}]") } else { path.into() }))
                };
                return Bank::of(tables.iter().enumerate().map(lane).collect());
            }
            if !tables.is_empty() {
                // The chain goes on through the index.
                let i = lower_expr(index, bindings, gb, errors, path);
                let at = gb.nth(path, "pick");
                let w = i.width().max(tables.len());
                let lane = |n: usize| {
                    let table = tables.get(n).or(tables.first()).cloned().unwrap_or_default();
                    gb.node(Op::Pick { items: 0, table }, loc, &lane_path(&at, w, n), &[i.lane(n)])
                };
                return Bank::of((0..w).map(lane).collect());
            }
            let items = lower_expr(base, bindings, gb, errors, path).items();
            let at = gb.nth(path, "pick");
            let i = lower_expr(index, bindings, gb, errors, &format!("{at}.index"));
            let from: Vec<&Bank> = core::iter::once(&i).chain(&items).collect();
            gb.lanes(Op::Pick { items: items.len() as u32, table: Arc::default() }, loc, &at, &from)
        }

        Expr::Inline(call) => {
            // The chain goes on through the first argument that moves, as it does
            // through a stage's; the others and the lines are named after the call.
            let mut args = call.args.iter();
            let first = args.next().map(|(arg, e)| (arg, lower_expr(e, bindings, gb, errors, path)));
            let at = gb.nth(path, &call.name);
            let rest = args.map(|(arg, e)| (arg, lower_expr(e, bindings, gb, errors, &format!("{at}.{arg}"))));
            let banks: Vec<(&String, Bank)> = first.into_iter().chain(rest).collect();
            let owner = call_key(call.id, banks.iter().map(|(_, b)| b.shape()));
            let locals = banks.into_iter().map(|(arg, bank)| (arg.clone(), bank)).collect();
            let renames = BTreeMap::new();
            let mut inner = Bindings { locals, renames: &renames, plan: bindings.plan, widths: bindings.widths, owner };
            match lower_body(&call.body, &mut inner, gb, errors, &at) {
                Some(out) => lower_expr(out, &inner, gb, errors, &format!("{at}.out")),
                None => unchecked(expr.span(), gb, errors, path),
            }
        }
    }
}

/// What stands where [`check`] should have refused the file and did not: silence,
/// and an error, so that no such file is played.
fn unchecked(span: Span, gb: &mut GraphBuilder, errors: &mut Vec<Diagnostic>, path: &str) -> Bank {
    let silence = gb.add_node(Op::Const { value: 0.0 }, source_loc(&span), &format!("{path}.const.error"));
    // Past the limit names are missing because no more was built.
    if gb.full() {
        return Bank::mono(silence);
    }
    errors.push(Diagnostic::new(span, "this cannot be built, and the compiler should have said why: a fault in fugue"));
    Bank::mono(silence)
}

/// Flatten a call's callee `Path` into a dotted name.
fn callee_name(callee: &Expr) -> String {
    match callee {
        Expr::Path { segments, .. } => segments.join("."),
        _ => "<error>".to_string(),
    }
}

#[allow(clippy::too_many_arguments, reason = "a call's parts, and what every `lower_…` is handed")]
fn lower_call(
    callee: &Expr,
    args: &[&Expr],
    loc: SourceLoc,
    span: Span,
    bindings: &Bindings,
    gb: &mut GraphBuilder,
    errors: &mut Vec<Diagnostic>,
    path: &str,
) -> Bank {
    let name = callee_name(callee);

    // Cross-lane special forms (docs/DESIGN.md §14). Dispatch
    // mirrors the checker: `sum(bank)` folds; `fan(x, N)` widens; `mix(bank, M)` does either.
    if name == "fan" {
        return lower_fan(args, span, bindings, gb, errors, path);
    }
    if name == "sum" && args.len() == 1 {
        return lower_sum(args[0], bindings, gb, errors, path);
    }
    if name == "mix" && args.len() == 2 {
        return lower_mix(args, loc, span, bindings, gb, errors, path);
    }

    // Ordinary stdlib stage, lifted pointwise over lanes (docs/DESIGN.md §14
    // pointwise lift): arg[0] is the (possibly wide) input, the rest broadcast.
    // An `arg[0]` with a unit, or an event, is a setting (`saw(110Hz)`) and not
    // what the stage works on, so it is no part of the chain.
    let Some((first, rest)) = args.split_first() else {
        return unchecked(span, gb, errors, path);
    };
    let setting = gb.sigs.get(&name).is_some_and(|s| s.args.first().is_some_and(|(_, ty)| *ty != Ty::REAL));
    let head = if setting { format!("{path}.{name}.arg[0]") } else { path.into() };
    let before = (gb.nodes.len(), gb.edges.len(), gb.held.len());
    let mut arg_banks = vec![lower_expr(first, bindings, gb, errors, &head)];
    let at = gb.nth(path, &name);
    if has_residue(&name) {
        arg_banks[0] = as_numbers(&arg_banks[0], before, gb, loc, &head);
    }
    for (i, a) in rest.iter().enumerate() {
        arg_banks.push(lower_expr(a, bindings, gb, errors, &format!("{at}.arg[{}]", i + 1)));
    }
    // `pan` / `binaural` widen a mono input to a pair, and their settings are mono
    // (the checker sees to both).
    if crate::stdlib_sigs::makes_stereo(&name) {
        let ids: Vec<NodeId> = arg_banks.iter().map(Bank::scalar).collect();
        return expand_stereo_stage(&name, ids[0], &ids[1..], gb, loc, &at, errors, span);
    }
    if let Some((i, arg)) = crate::stdlib_sigs::loop_gain_arg(&name)
        // A minus sign is a node of its own, so `-1` is read from the source.
        && let written = literal(args[i]).map(|(v, _)| v)
        && let Some(v) = written.into_iter().chain(arg_banks[i].0.iter().filter_map(|&id| const_value(gb, id))).find(|v| v.abs() >= 1.0)
    {
        errors.push(Diagnostic::new(args[i].span(), format!(
            "`{name}`'s `{arg}`: a loop at {v} gives back all it holds, so nothing in it dies away and \
             every new sound adds to the last; write less than 1 (0.9 dies away, 0.999 all but freezes)"
        )));
    }
    if let Some((places, ..)) = crate::stdlib_sigs::held_time(&name) {
        let times: Vec<&Bank> = places.iter().map(|&i| &arg_banks[i]).collect();
        let w = times.iter().map(|b| b.width()).max().unwrap_or(1);
        let lanes = (0..w).map(|i| times.iter().map(|b| b.lane(i)).collect()).collect();
        gb.held.push(HeldTime { stage: name.clone(), lanes, span: args[places[0]].span() });
    }
    // Built W times, W the widest argument's lanes, lane i fed lane i of each.
    let w = arg_banks.iter().map(Bank::width).max().unwrap_or(1);
    let lane = |i| {
        let ids = arg_banks.iter().map(|b| b.lane(i)).collect();
        lower_named_call(&name, ids, loc, gb, &lane_path(&at, w, i))
    };
    Bank::of((0..w).map(lane).collect())
}

fn has_residue(stage: &str) -> bool {
    fugue_stdlib::registry::lookup(stage).is_some_and(|meta| meta.ports.contains(&PortKind::Residue))
}

/// `bank` as plain numbers, if that is what all its lanes are: `1 / bar` worked out here,
/// in `f64`, and not by the engine on every sample in `f32`. The nodes that said so, those
/// from `before` on, go: nothing else can read them. A tempo edit then gives the
/// stage its new rate at the swap, as it gives the score its new clock, and not by
/// the glide of `bar`.
fn as_numbers(bank: &Bank, (nodes, edges, held): (usize, usize, usize), gb: &mut GraphBuilder, loc: SourceLoc, path: &str) -> Bank {
    let values: Option<Vec<f64>> = bank.0.iter().map(|&id| gb.steady(id).filter(|v| (*v as f32).is_finite())).collect();
    // Past the limit a lane may be any node, and the count of them is what is refused.
    let Some(values) = values.filter(|_| !gb.full()) else { return bank.clone() };
    if gb.held.len() == held {
        gb.nodes.truncate(nodes);
        gb.steady.truncate(nodes);
        gb.edges.truncate(edges);
    }
    let w = values.len();
    let number = |(i, value)| gb.add_node(Op::Const { value }, loc, &format!("{}.number", lane_path(path, w, i)));
    Bank::of(values.into_iter().enumerate().map(number).collect())
}

/// Lower a stdlib stage call. Each arg wires to a port in declaration
/// order; a [`PortKind::SampleClock`] port gets an `Op::SampleClock` node, and a
/// [`PortKind::Residue`] one what the number before it loses as an `f32`.
fn lower_named_call(
    callee: &str,
    arg_ids: Vec<NodeId>,
    loc: SourceLoc,
    gb: &mut GraphBuilder,
    path: &str,
) -> NodeId {
    if let Some(id) = lower_prim_call(callee, &arg_ids, loc, gb, path) {
        return id;
    }
    let id = gb.add_node(
        Op::Stage { name: callee.to_string() },
        loc,
        path,
    );

    let meta = fugue_stdlib::registry::lookup(callee);
    let steady = arg_ids.first().and_then(|&id| gb.steady(id));
    let mut user = arg_ids.into_iter();
    let mut port = 0u32;
    if let Some(meta) = meta {
        for p in meta.ports {
            let src = if *p == PortKind::SampleClock {
                gb.add_node(
                    Op::SampleClock { offset: 0 },
                    loc,
                    &format!("{path}.clock[{port}]"),
                )
            } else if *p == PortKind::Residue {
                let value = steady.map_or(0.0, |v| v - f64::from(v as f32));
                let value = if value.is_finite() { value } else { 0.0 };
                gb.add_node(Op::Const { value }, loc, &format!("{path}.residue"))
            } else if let Some(u) = user.next() {
                u
            } else {
                continue;
            };
            gb.add_edge(src, id, port);
            port += 1;
        }
    } else {
        // Unknown stage (the checker surfaces this separately) — wire the
        // user args verbatim.
        for src in user {
            gb.add_edge(src, id, port);
            port += 1;
        }
    }
    id
}

/// Math calls that are IR primitives rather than stdlib stages: `abs`, `floor`, `sqrt`,
/// `ln`, `tan`, `pow`, `min` and `max`. `None`
/// for any other name (or a wrong arity, which the checker reports).
fn lower_prim_call(
    callee: &str,
    args: &[NodeId],
    loc: SourceLoc,
    gb: &mut GraphBuilder,
    path: &str,
) -> Option<NodeId> {
    let op = match (callee, args) {
        ("abs", [_]) => Op::Abs,
        ("floor", [_]) => Op::Floor,
        ("sqrt", [_]) => Op::Sqrt,
        ("ln", [_]) => Op::Ln,
        ("tan", [_]) => Op::Tan,
        ("pow", [_, _]) => Op::Pow,
        ("min", [_, _]) => Op::Min,
        ("max", [_, _]) => Op::Max,
        _ => return None,
    };
    Some(gb.node(op, loc, path, args))
}

/// Every comparison out of `>`: `<` is `>` turned round, `<=` and `>=` are what is
/// left over, and `!=` is over or under, of which at most one is 1.
fn compare(gb: &mut GraphBuilder, op: BinOp, a: NodeId, b: NodeId, loc: SourceLoc, path: &str) -> NodeId {
    let holds = match op {
        BinOp::Gt | BinOp::LtEq => gt_node(gb, a, b, loc, path),
        BinOp::Lt | BinOp::GtEq => gt_node(gb, b, a, loc, path),
        _ => {
            let over = gt_node(gb, a, b, loc, path);
            let under = gt_node(gb, b, a, loc, &format!("{path}.under"));
            gb.node(Op::Add, loc, &format!("{path}.either"), &[over, under])
        }
    };
    if matches!(op, BinOp::LtEq | BinOp::GtEq | BinOp::EqEq) { one_minus(gb, holds, loc, path) } else { holds }
}

/// `a > b` as a `Gt` node (1.0 or 0.0).
fn gt_node(gb: &mut GraphBuilder, a: NodeId, b: NodeId, loc: SourceLoc, path: &str) -> NodeId {
    gb.node(Op::Gt, loc, &format!("{path}.gt"), &[a, b])
}

/// `1 − x`: the complement of a 0/1 comparison.
fn one_minus(gb: &mut GraphBuilder, x: NodeId, loc: SourceLoc, path: &str) -> NodeId {
    let one = gb.add_node(Op::Const { value: 1.0 }, loc, &format!("{path}.not.one"));
    gb.node(Op::Sub, loc, &format!("{path}.not"), &[one, x])
}

// ─────────────────────────────────────────────────────────────────────────────
// Banks — width-N signal values (docs/DESIGN.md §14)
// ─────────────────────────────────────────────────────────────────────────────
//
// A lowered expression is a *bank*: N scalar node ids travelling under one name.
// Width 1 is an ordinary mono wire; width 2 is a stereo pair (`mono = bank(1)`,
// `stereo = bank(2)`). Banks scalarize entirely into ordinary mono nodes —
// nothing new reaches the IR or the backends. The checker (`check.rs`) owns all
// width validation; the lowerer trusts those widths and never has to gate a
// position — every binding, feedback wire, and stage arg is width-capable.
//
// Pointwise lift with 1-broadcast: a stage or arithmetic op applied at width W
// is instantiated W times, lane i fed lane i of each operand (a width-1 operand
// broadcasts), each lane under its own name ([`lane_path`]). `pan`/`binaural` stay bespoke
// mono → width-2 wideners (`expand_stereo_stage`); the cross-lane forms `fan`
// / `mix(M)` / `sum` are the only places lanes interact.

/// A width-N signal value: N scalar node ids under one name (docs/DESIGN.md §14).
/// For a list of lists the second number is how many of them each item has, one
/// item after another; else it is 0.
#[derive(Clone)]
struct Bank(Vec<NodeId>, usize);

impl Bank {
    fn of(lanes: Vec<NodeId>) -> Self {
        Bank(lanes, 0)
    }
    /// The items: lanes, or lists of them.
    fn items(&self) -> Vec<Bank> {
        self.0.chunks(self.1.max(1)).map(|lanes| Bank::of(lanes.to_vec())).collect()
    }
    /// As `check` has it, for a [`call_key`].
    fn shape(&self) -> usize {
        self.0.len().checked_div(self.1).map_or(self.0.len(), |rows| shape(rows, self.1))
    }
    /// A width-1 (mono) bank.
    fn mono(id: NodeId) -> Self {
        Self::of(vec![id])
    }
    fn width(&self) -> usize {
        self.0.len()
    }
    /// Lane `i`, broadcasting a width-1 bank to every lane.
    fn lane(&self, i: usize) -> NodeId {
        if self.0.len() == 1 { self.0[0] } else { self.0[i] }
    }
    /// Lane 0 of a bank read at a position the checker guarantees is width 1
    /// (a scalar arg, the `pan`/`binaural` input).
    fn scalar(&self) -> NodeId {
        self.0[0]
    }
}

/// If `id` is a compile-time constant node, return its value — used to
/// const-fold a literal `pan`/`binaural` position into precomputed
/// coefficients instead of per-sample transcendentals.
fn const_value(gb: &GraphBuilder, id: NodeId) -> Option<f64> {
    match gb.nodes[id.0 as usize].op {
        Op::Const { value } => Some(value),
        _ => None,
    }
}

/// Refuse every time written longer than its stage's buffer holds: the stage
/// would stop short of it and say nothing. Written means numbers, `sr`, `bar` and
/// items picked from lists of them, under any names and arithmetic ([`Times::longest`]);
/// a knob counts for the top of its range where it stands alone. Any other signal, and
/// arithmetic on a knob, is held at the buffer's end as it plays; where a stage has
/// to have a constant time ([`crate::stdlib_sigs::is_fixed_time`]) it is refused.
fn refuse_long_times(gb: &GraphBuilder, params: &ParamManifest, errors: &mut Vec<Diagnostic>) {
    // A graph past the limit lacks edges, and is refused for its size.
    if gb.held.is_empty() || gb.full() {
        return;
    }
    let mut times = Times::new(gb, params);
    for HeldTime { stage, lanes, span } in &gb.held {
        let Some((places, what, samples)) = crate::stdlib_sigs::held_time(stage) else { continue };
        let constant = |&id: &NodeId| gb.steady(id).is_some_and(|t| t > 0.0);
        if crate::stdlib_sigs::is_fixed_time(stage, places[0]) && !lanes.iter().flatten().all(constant) {
            errors.push(Diagnostic::new(span.clone(), format!(
                "the {what} of `{stage}` is a constant time above 0 (`2s`, `bar / 2`); what may move is `pos`"
            )));
            continue;
        }
        let holds = samples as f64 / f64::from(SAMPLE_RATE);
        let longest = lanes.iter().map(|lane| (times.longest(lane), lane)).max_by(|a, b| a.0.total_cmp(&b.0));
        let Some((time, lane)) = longest else { continue };
        // As `f32`, which the numbers of a list are: the last sample held is not past itself.
        if time as f32 <= holds as f32 {
            continue;
        }
        let limit = format!("buffer holds at most {}s", decimals(holds));
        let message = if time == f64::INFINITY {
            format!("`{stage}`'s {what} is divided by 0 here, or by a list with a 0 in it, so it has no end, and its {limit}: divide by what is never 0")
        } else if let Some((name, hi)) = lane.iter().find_map(|&id| times.knob(id)) {
            let name = name.rsplit('.').next().unwrap_or(name);
            format!("`{name}` goes up to {}s, and `{stage}`'s {limit}: end the knob's range there or below", decimals(hi))
        } else {
            let n = -math::floor64(-time / holds);
            let split = match stage.as_str() {
                "tape" | "scan" => String::new(),
                _ if n > 4.0 => ", or add up shorter `delay`s".into(),
                _ => format!(", or add up shorter ones (`x{}`)", format!(" |> delay({}s)", decimals(time / n)).repeat(n as usize)),
            };
            format!("`{stage}`'s {what} is {}s here, and its {limit}: write less{split}", decimals(time))
        };
        errors.push(Diagnostic::new(span.clone(), message));
    }
}

/// What the times of one graph can be.
struct Times<'a> {
    gb: &'a GraphBuilder<'a>,
    params: &'a ParamManifest,
    /// Per node, what goes into it, by port.
    from: Vec<Vec<NodeId>>,
    /// Per node, the first that is the same arithmetic on the same knobs and inputs.
    first: Vec<NodeId>,
    /// Per node, its value with the picks as [`Times::longest`] last set them.
    value: Vec<Option<f64>>,
}

impl<'a> Times<'a> {
    fn new(gb: &'a GraphBuilder, params: &'a ParamManifest) -> Self {
        let mut from = vec![Vec::new(); gb.nodes.len()];
        for e in &gb.edges {
            from[e.to.idx()].push(e.from);
        }
        let (mut first, mut seen) = (Vec::<NodeId>::new(), BTreeMap::new());
        for Node { id, op, .. } in &gb.nodes {
            let own = matches!(op, Op::Pick { .. } | Op::SampleClock { .. }) || op.has_state();
            let alike = |first: &[NodeId]| (format!("{op:?}"), from[id.idx()].iter().map(|f| first[f.idx()]).collect::<Vec<_>>());
            first.push(if own { *id } else { *seen.entry(alike(&first)).or_insert(*id) });
        }
        Self { gb, params, from, first, value: gb.steady.clone() }
    }

    /// The name and the top of the range of the knob that `id` is.
    fn knob(&self, id: NodeId) -> Option<(&'a str, f64)> {
        let Op::Param { name } = &self.gb.nodes[id.idx()].op else { return None };
        self.params.params.iter().find(|p| p.name == *name).and_then(|p| Some((name.as_str(), p.range?.1)))
    }

    /// What moves `id`: knobs and audio inputs, each by its name, and all else, which
    /// goes by the clock and the score, as one.
    fn movers(&self, id: NodeId) -> BTreeSet<String> {
        let (mut todo, mut seen, mut movers) = (vec![id], BTreeSet::new(), BTreeSet::new());
        while let Some(id) = todo.pop() {
            if !seen.insert(id) {
                continue;
            }
            let op = &self.gb.nodes[id.idx()].op;
            if self.knob(id).is_some() || matches!(op, Op::Input { .. }) {
                movers.insert(format!("{op:?}"));
            } else if matches!(op, Op::Param { .. } | Op::SampleClock { .. }) || op.has_state() {
                movers.insert(String::new());
            }
            todo.extend(&self.from[id.idx()]);
        }
        movers
    }

    /// The longest, in seconds, that the times `lane` add up to; infinite if one is
    /// divided by 0.
    ///
    /// It is exact for `+ - * / min max` on numbers, `bar` and picks whose indexes move
    /// apart. An index is taken to go from 0 to the end of the longest list it picks from,
    /// whatever another is at, and picks by one index go together. Two indexes that one thing moves
    /// ([`Times::movers`]) may never stand at their worst items at once, so one goes
    /// through its lists while the other is where the time is shortest: that can fall short
    /// of the longest, and never passes it.
    ///
    /// Three times are let through and held at the buffer's end as they play, since a time
    /// that fits must never be refused: a longer one that this falls short of, one with a
    /// knob or another signal in its arithmetic, and one that is more work than
    /// [`crate::limits::TIME_WORK`].
    fn longest(&mut self, lane: &[NodeId]) -> f64 {
        let gb = self.gb;
        // What moves with the picks, each after what goes into it.
        let (mut todo, mut moving) = (lane.to_vec(), BTreeSet::new());
        // Each index, and how many items it goes through.
        let mut picks: Vec<(NodeId, usize)> = Vec::new();
        while let Some(id) = todo.pop() {
            let (op, from) = (&gb.nodes[id.idx()].op, &self.from[id.idx()]);
            let known = matches!(op, Op::Pick { .. } | Op::Gain { .. } | Op::Add | Op::Sub | Op::Mul | Op::Div | Op::Min | Op::Max);
            if !known || gb.steady(id).is_some() || !moving.insert(id) {
                continue;
            }
            let Op::Pick { items, table } = op else {
                todo.extend(from);
                continue;
            };
            todo.extend(&from[1..]);
            let (index, len) = (self.first[from[0].idx()], table.len().max(*items as usize).max(1));
            match picks.iter_mut().find(|p| p.0 == index) {
                Some(p) => p.1 = p.1.max(len),
                None => picks.push((index, len)),
            }
        }
        let all = picks.iter().fold(1usize, |n, p| n.saturating_mul(p.1));
        // Each pick is also looked at once for every other, in each turn below, whatever it picks from.
        let turns = picks.len().saturating_mul(picks.len());
        if all.max(turns).saturating_mul(moving.len()) > crate::limits::TIME_WORK {
            return f64::NEG_INFINITY;
        }
        // A knob alone is at its top, so a pick that it moves is not free.
        let knobs: BTreeSet<String> = lane.iter().filter(|&&id| self.knob(id).is_some()).flat_map(|&id| self.movers(id)).collect();
        let mut longest = f64::NAN;
        for _ in 0..picks.len().max(1) {
            let mut taken = knobs.clone();
            let (free, bound): (Vec<_>, Vec<_>) = picks.iter().copied().partition(|p| {
                let movers = self.movers(p.0);
                let free = movers.is_disjoint(&taken);
                if free {
                    taken.extend(movers);
                }
                free
            });
            let choices = free.iter().map(|p| p.1).product();
            let mut shortest = vec![f64::NAN; choices];
            for n in 0..all {
                let mut left = n;
                let at: Vec<(NodeId, usize)> = free.iter().chain(&bound).map(|&(index, len)| {
                    let k = left % len;
                    left /= len;
                    (index, k)
                }).collect();
                let time = self.time(lane, &moving, &at);
                // A stage takes what is not a number (0 / 0) for no time at all.
                let time = if time.is_nan() && !bound.is_empty() { 0.0 } else { time };
                shortest[n % choices] = shortest[n % choices].min(time);
            }
            longest = shortest.into_iter().fold(longest, f64::max);
            if bound.is_empty() {
                break;
            }
            // Each in turn is the first to be free.
            picks.rotate_left(1);
        }
        if longest.is_nan() { f64::INFINITY } else { longest }
    }

    /// The sum of `lane` with each index of `at` at its item. A part that is not known counts for nothing.
    fn time(&mut self, lane: &[NodeId], moving: &BTreeSet<NodeId>, at: &[(NodeId, usize)]) -> f64 {
        for &id in moving {
            let from = &self.from[id.idx()];
            let port = |i: usize| self.value[from.get(i)?.idx()];
            let op = &self.gb.nodes[id.idx()].op;
            self.value[id.idx()] = if let Op::Pick { items, table } = op {
                let k = at.iter().find(|a| a.0 == self.first[from[0].idx()]).map_or(0, |a| a.1);
                if *items > 0 { port(1 + k % *items as usize) } else { table.get(k % table.len().max(1)).map(|&v| f64::from(v)) }
            } else {
                arithmetic(op, port)
            };
        }
        lane.iter().filter_map(|&id| self.value[id.idx()].or(self.knob(id).map(|k| k.1))).sum()
    }
}

/// `v` cut to three decimals, with no zeros at its end: a limit is never
/// rounded past itself.
fn decimals(v: f64) -> f64 {
    math::floor64(v * 1000.0 + 1e-6) / 1000.0
}

/// Clamp a signal to `[-1, 1]`, built as `p − (a + |a|)/2 − (b − |b|)/2`
/// with `a = p − 1`, `b = p + 1`. Not with `Min`/`Max`: the node names it gives
/// are hot-swap identities. For
/// in-range `p` both correction terms are *exactly* zero in f32 — `|a| = −a`
/// makes `a + |a|` a same-magnitude cancellation, exact no matter how `a`
/// rounded — so an in-range signal passes through bit-identically
/// (`0.5·(|p+1| − |p−1|)` is exact only in reals: `p ± 1` rounds in f32).
/// Out of range the surviving term is
/// `p − (p ∓ 1)`: a hard clamp to ±1, matching the route-level
/// `equal_power_pan`'s `p.clamp(-1, 1)`, so a modulator that overshoots ±1
/// hard-pans instead of phase-inverting the far channel. Literal positions
/// fold to a clamped `Const` — no per-sample nodes at all.
fn clamp_unit(gb: &mut GraphBuilder, p: NodeId, loc: SourceLoc, path: &str) -> NodeId {
    let pinned = const_value(gb, p);
    let mut node = |op, name: &str, from: &[NodeId]| gb.node(op, loc, &format!("{path}.clamp.{name}"), from);
    if let Some(v) = pinned {
        return node(Op::Const { value: v.clamp(-1.0, 1.0) }, "const", &[]);
    }
    let one = node(Op::Const { value: 1.0 }, "one", &[]);
    let a = node(Op::Sub, "p-1", &[p, one]);
    let abs_a = node(Op::Abs, "absover", &[a]);
    let over = node(Op::Add, "over", &[a, abs_a]);
    let over_h = node(Op::Gain { factor: 0.5 }, "overh", &[over]);
    let b = node(Op::Add, "p+1", &[p, one]);
    let abs_b = node(Op::Abs, "absunder", &[b]);
    let under = node(Op::Sub, "under", &[b, abs_b]);
    let under_h = node(Op::Gain { factor: 0.5 }, "underh", &[under]);
    let hi = node(Op::Sub, "hi", &[p, over_h]);
    node(Op::Sub, "out", &[hi, under_h])
}

/// Expand a mono → stereo stage into a width-2 bank over the scalar IR.
#[allow(clippy::too_many_arguments, reason = "a call's parts, and what every `lower_…` is handed")]
fn expand_stereo_stage(
    name: &str,
    x: NodeId,
    args: &[NodeId],
    gb: &mut GraphBuilder,
    loc: SourceLoc,
    path: &str,
    errors: &mut Vec<Diagnostic>,
    span: Span,
) -> Bank {
    match (name, args) {
        // Equal-power pan: θ = (p + 1)·π/4 ∈ [0, π/2]; L = x·cos θ, R = x·sin θ.
        // p = −1 → hard left (cos 0 = 1, sin 0 = 0); p = +1 → hard right.
        ("pan", &[p]) => {
            // Const-fold a literal position: clamp to [-1, 1] and bake the
            // equal-power gains into two `Gain` nodes — no per-sample Cos/Sin,
            // and no phase inversion past θ = π/2. This is the common case.
            if let Some(pos) = const_value(gb, p) {
                // Bake the gains from the shared pan law (the single source of
                // truth, also used by the runtime route mixer in
                // `fugue_eval::arrangement`) so the curve can't drift between layers.
                let (lg, rg) = fugue_stdlib::mix::equal_power_pan(pos as f32);
                let l = gb.node(Op::Gain { factor: lg as f64 }, loc, &format!("{path}.L"), &[x]);
                let r = gb.node(Op::Gain { factor: rg as f64 }, loc, &format!("{path}.R"), &[x]);
                return Bank::of(vec![l, r]);
            }
            // Dynamic position: clamp to [-1, 1] in-graph, then θ = (p + 1)·π/4.
            let p = clamp_unit(gb, p, loc, path);
            let mut node = |op, name: &str, from: &[NodeId]| gb.node(op, loc, &format!("{path}.{name}"), from);
            let one = node(Op::Const { value: 1.0 }, "one", &[]);
            let p1 = node(Op::Add, "p1", &[p, one]);
            let theta = node(Op::Gain { factor: core::f64::consts::FRAC_PI_4 }, "theta", &[p1]);
            let cos_l = node(Op::Cos, "cosL", &[theta]);
            let sin_r = node(Op::Sin, "sinR", &[theta]);
            let l = node(Op::Mul, "L", &[x, cos_l]);
            let r = node(Op::Mul, "R", &[x, sin_r]);
            Bank::of(vec![l, r])
        }
        // Analytic spherical-head binaural: two ears sharing the input, with
        // `side = ∓1`. Each ear is the `binaural_ear` stage (Woodworth ITD +
        // Brown-Duda shadow); the pair is a stereo wire. `args = [az, el]`.
        ("binaural", &[az, el]) => {
            // Clamp az/el to [-1, 1] in-graph before the Woodworth ITD
            // formula (which assumes |az·π| ≤ π): a modulator overshooting
            // ±1 would otherwise run the piecewise ITD branch through angles
            // it was never derived for. Same guard `pan` applies to position.
            let az = clamp_unit(gb, az, loc, &format!("{path}.az"));
            let el = clamp_unit(gb, el, loc, &format!("{path}.el"));
            let mut ear = |side: f64, i: usize| {
                let path = lane_path(path, 2, i);
                let s = gb.add_node(
                    Op::Const { value: side },
                    loc,
                    &format!("{path}.side"),
                );
                lower_named_call("binaural_ear", vec![x, az, el, s], loc, gb, &path)
            };
            Bank::of(vec![ear(-1.0, 0), ear(1.0, 1)])
        }
        _ => unchecked(span, gb, errors, path),
    }
}

/// Lower one row of `mix(M)`, `Σ_j coefs[j]·inputs[j]`. A zero coefficient
/// skips the term, `+1.0` is a direct edge (no `Gain`), anything else an
/// `Op::Gain`; terms left-fold through `Op::Add`; an all-zero row is a `Const 0`.
fn lower_matrix_row(
    row: u32,
    coefs: &[f32],
    inputs: &[NodeId],
    loc: SourceLoc,
    gb: &mut GraphBuilder,
    path: &str,
) -> NodeId {
    let path = format!("{path}.r{row}");
    let mut terms: Vec<NodeId> = Vec::new();
    for (j, (&coef, &arg)) in coefs.iter().zip(inputs).enumerate() {
        if coef == 1.0 {
            terms.push(arg);
        } else if coef != 0.0 {
            terms.push(gb.node(Op::Gain { factor: coef as f64 }, loc, &format!("{path}.c{j}.gain"), &[arg]));
        }
    }
    let sum = gb.add_up(terms, loc, &path);
    sum.unwrap_or_else(|| gb.add_node(Op::Const { value: 0.0 }, loc, &format!("{path}.zero")))
}

/// `fan(x, N)` — the explicit 1→N widener (docs/DESIGN.md §14): N
/// references to `x`'s node. No nodes are emitted for the fan itself (the input
/// lowers as usual); the result is a width-N bank of the same node id.
fn lower_fan(
    args: &[&Expr],
    span: Span,
    bindings: &Bindings,
    gb: &mut GraphBuilder,
    errors: &mut Vec<Diagnostic>,
    path: &str,
) -> Bank {
    match args {
        &[x, Expr::Number { value, suffix: None, .. }]
            if *value >= 1.0 && value % 1.0 == 0.0 && *value <= crate::limits::LANES as f64 =>
        {
            Bank::of(vec![lower_expr(x, bindings, gb, errors, path).scalar(); *value as usize])
        }
        _ => unchecked(span, gb, errors, path),
    }
}

/// `mix(bank, M)` — cross-lane matrix mixdown (docs/DESIGN.md
/// §14), the desugaring of `bank |> mix(M)`. Every output row reuses the
/// shared `lower_matrix_row` machinery; result width = rows(M).
fn lower_mix(
    args: &[&Expr],
    loc: SourceLoc,
    span: Span,
    bindings: &Bindings,
    gb: &mut GraphBuilder,
    errors: &mut Vec<Diagnostic>,
    path: &str,
) -> Bank {
    let signal = lower_expr(args[0], bindings, gb, errors, path);
    let mat = args[1].as_single_ident().and_then(|name| bindings.plan.matrices.get(name));
    let Some(mat) = mat.filter(|m| m.cols() as usize == signal.width()) else {
        return unchecked(span, gb, errors, path);
    };
    let at = gb.nth(path, "mix");
    Bank::of((0..mat.rows()).map(|r| lower_matrix_row(r, mat.row(r), &signal.0, loc, gb, &at)).collect())
}

/// `sum(bank)` — fold every lane with `+` (docs/DESIGN.md §14).
/// A foldable literal / `par` was already collapsed in `names`; only a bank
/// binding / expression reaches here. Width-1 input passes straight through.
fn lower_sum(
    arg: &Expr,
    bindings: &Bindings,
    gb: &mut GraphBuilder,
    errors: &mut Vec<Diagnostic>,
    path: &str,
) -> Bank {
    let loc = source_loc(&arg.span());
    let x = lower_expr(arg, bindings, gb, errors, path);
    if x.width() == 1 {
        return x;
    }
    let at = gb.nth(path, "sum");
    let items = x.items();
    let w = items[0].width();
    let lane = |n: usize| gb.add_up(items.iter().map(|item| item.lane(n)), loc, &lane_path(&at, w, n));
    Bank::of((0..w).filter_map(lane).collect())
}

// ─────────────────────────────────────────────────────────────────────────────
// Drive validation
// ─────────────────────────────────────────────────────────────────────────────

/// The patterns and routes of a piece, each checked as it is lifted: the drives first, then
/// the modulations, the sends and the signals into params.
#[derive(Default)]
struct Score {
    patterns: Vec<PatternDef>,
    schedule: Schedule,
}

impl Score {
    /// Keep a pattern, by its place in the list.
    fn pattern(&mut self, name: String, expr: PatternExpr) -> PatternRef {
        let id = PatternId(self.patterns.len() as u32);
        self.patterns.push(PatternDef { id, name, expr });
        PatternRef(id)
    }

    /// One `Route` node, which ties a source to a `(instance, port)` target
    /// (docs/DESIGN.md §3).
    fn route(&mut self, source: RouteSource, target: RouteTarget, span: &Span) {
        self.schedule.bindings.push(ScheduleBinding {
            identity: BindingIdentity { target: target.clone() },
            node: ScheduleNode::Route { source, target },
            span: Some(source_loc(span)),
        });
    }
}

/// The process a route names, or a diagnostic at `span` that names the
/// nearest processes there are.
fn route_voice<'p>(plan: &'p ArrangementPlan, name: &str, span: &Span) -> Result<(ItemRef, &'p VoicePlan), Diagnostic> {
    if let Some(i) = plan.voices.iter().position(|v| v.name == name) {
        return Ok((ItemRef(ItemId { local: LocalSymbolId(i as u32) }), &plan.voices[i]));
    }
    let names = plan.voices.iter().map(|v| v.name.as_str());
    let message = match crate::check::did_you_mean(name, names.clone()) {
        Some(hint) => format!("no process named `{name}` to route to or from; did you mean {hint}?"),
        None => format!(
            "no process named `{name}` to route to or from (processes: {})",
            names.collect::<Vec<_>>().join(", ")
        ),
    };
    Err(Diagnostic::new(span.clone(), message))
}

/// The param of process `voice` at the address `param`, as a route's target;
/// otherwise a diagnostic at `span` naming the process's params.
fn route_param(plan: &ArrangementPlan, voice: &str, param: &str, span: &Span) -> Result<RouteTarget, Diagnostic> {
    let (process, v) = route_voice(plan, voice, span)?;
    if v.params.iter().any(|p| p.flat_name == param) {
        return Ok(RouteTarget::Param { process, name: voice.into(), param: param.into() });
    }
    let written = param.strip_prefix(&format!("{voice}.")).unwrap_or(param);
    // An item that takes notes or strikes has the port, and nobody can add one to another.
    if written == "vel" && v.item.is_none() {
        let message = format!(
            "`{voice}` does not take `vel`, how hard each note is struck: add `vel` to its ports and multiply its \
             sound by it (`out = … * vel`)"
        );
        return Err(Diagnostic::new(span.clone(), message));
    }
    let locals = v.params.iter().map(|p| p.local_name.as_str());
    let message = match crate::check::did_you_mean(written, locals.clone()) {
        Some(hint) => format!("process `{voice}` has no param `{written}`; did you mean {hint}?"),
        None if v.params.is_empty() => format!(
            "process `{voice}` has no param `{written}` (it declares none: write `{written} = param.lin(…) …` in its body)"
        ),
        None => format!(
            "process `{voice}` has no param `{written}` (its params: {})",
            locals.collect::<Vec<_>>().join(", ")
        ),
    };
    Err(Diagnostic::new(span.clone(), message))
}

/// Why `voice` has no notes for a `legato` to shape, if it takes no `gate`: the gate is
/// all that knows when a note ends.
fn gateless(voice: &VoicePlan) -> Option<String> {
    let v = &voice.name;
    (!voice.takes("gate")).then(|| format!("`{v}` holds none without a `gate`: add `gate` to its ports, or drop `legato`"))
}

/// The transform that makes some of the values of `p` notes, by its name in the source.
/// (What a quote writes is read by its atoms: [`AtomRole`].)
fn makes_notes(p: &PatternExpr) -> Option<&'static str> {
    match p {
        PatternExpr::ScaleDeg { .. } => Some("scale"),
        PatternExpr::Voicing { .. } => Some("voicing"),
        PatternExpr::ChordTone { .. } => Some("n"),
        _ => p.children().into_iter().find_map(makes_notes),
    }
}

/// Why the strikes of `voice` do not take `pattern`, if it makes notes and the process
/// has no `note`: it would strike at each, and their pitches would go nowhere.
fn dropped_notes(voice: &VoicePlan, pattern: &PatternExpr) -> Option<String> {
    let v = &voice.name;
    if voice.params.iter().any(|p| matches!(p.kind, PlannedKind::Note)) {
        return None;
    }
    let by = makes_notes(pattern)?;
    // Nobody can add a port to an item, and a copy has the ports of its original.
    let mend = match &voice.item {
        Some(_) => "play them on a process that has one".into(),
        None => format!("add `note` to the ports of `{}` and give its sound that pitch", voice.copies.first().unwrap_or(v)),
    };
    Some(format!(
        "`{v}` has no `note` input, so it would strike at each note that `{by}` makes and drop its pitch: {mend}, or send \
         it strikes (`\"1 ~ 1 1\" -> {v}`)"
    ))
}

/// Lift the `nth` of the plan's drive arrows: its voice must exist, expose at
/// least one of `gate` and `trig` (`<voice>.gate`, `<voice>.trig` — a bare drive
/// fans out to whichever it declares), and be driven at most once.
fn lift_drive(nth: usize, d: &DrivePlan, plan: &ArrangementPlan, score: &mut Score) -> Result<(), Diagnostic> {
    let (process, voice) = route_voice(plan, &d.voice, &d.voice_span)?;
    let v = &d.voice;
    let refuse = |message| Err(Diagnostic::new(d.voice_span.clone(), message));
    if plan.drives[..nth].iter().any(|earlier| earlier.voice == *v) {
        return refuse(format!("process `{v}` is already driven; at most one `\"…\" -> {v}` route per process"));
    }
    if !voice.takes("gate") && !voice.takes("trig") {
        let glide = if voice.takes("note") { format!("`\"…\" -> {v}.note` moves its pitch, or ") } else { String::new() };
        return refuse(format!(
            "`{v}` takes no `gate` or `trig`, so it sounds all the time and no note strikes it: \
             {glide}add `gate` to its ports"
        ));
    }
    // Lower the pattern source expression (`"quote"` or a `|>` combinator
    // pipeline) to a structured `PatternExpr`. A bad combinator surfaces
    // here, spanned to the offending host expression (§1.4 — error spans
    // belong to the host parser, not an opaque string).
    let pattern = lower_pattern_expr(&d.pattern, &[], gateless(voice).as_deref())?;
    if let Some(message) = dropped_notes(voice, &pattern) {
        return refuse(message);
    }
    let pattern = score.pattern(format!("{v}_pattern"), pattern);
    score.route(RouteSource::Pattern { pattern }, RouteTarget::Voice { process, name: v.clone() }, &d.pattern.span());
    Ok(())
}

/// Arbitrate the event wires against the routes — `note`/`trig` are not params
/// (P5 / Decision 3, docs/DESIGN.md §13). A voice's note span and its
/// trig-onset list each have exactly one source, and a `-> v.trig` route is a
/// mono-only, one-engine concept. Deciding this at build means the runtime
/// never resolves a silent winner. Two bare drives are already caught in `lift_drive`, so this
/// owns the mixed and `.note`/`.note` collisions, a signal over a pattern's
/// notes, and every `.trig` rule.
fn validate_event_routes(plan: &ArrangementPlan, errors: &mut Vec<Diagnostic>) {
    // Note-span sources = bare drives + `-> v.note` routes, merged in source
    // order (by span start). Kind: `true` = `.note` route, `false` = bare drive.
    let mut note_sources: Vec<(&str, Span, bool)> = plan
        .drives
        .iter()
        .map(|d| (d.voice.as_str(), d.voice_span.clone(), false))
        .collect();
    for m in &plan.modulations {
        if m.local() == Some("note") {
            note_sources.push((m.voice.as_str(), m.target_span.clone(), true));
        }
    }
    note_sources.sort_by_key(|(_, span, _)| span.start);

    for (nth, &(voice, ref span, is_note)) in note_sources.iter().enumerate() {
        // Two bare drives is `lift_drive`'s diagnostic; only claim the
        // collision when at least one side is a `.note` route.
        let first = note_sources[..nth].iter().find(|s| s.0 == voice);
        if first.is_some_and(|s| is_note || s.2) {
            errors.push(Diagnostic::new(span.clone(), format!(
                "process `{voice}` already has a note source; a bare drive and a \
                 `-> {voice}.note` route each create note spans, and a process takes one"
            )));
        }
    }

    // A signal holds the pitch wire on every sample, so notes under it would
    // each sound for one.
    for m in &plan.signal_mods {
        let v = m.voice.as_str();
        if m.param == format!("{v}.note") && note_sources.iter().any(|s| s.0 == v) {
            errors.push(Diagnostic::new(m.target_span.clone(), format!(
                "`{v}` takes its notes from a pattern, and a signal into `{v}.note` would replace \
                 every one: bend them through a knob (`bend = param.lin(0.5, 2) 1` and `note * bend` \
                 in `{v}`, then `… -> {v}.bend`)"
            )));
        }
    }

    // `gate` is the note's own length, so nothing else opens it; and a pattern strikes
    // `trig`: the engine has no place for a signal there.
    let routes = plan.modulations.iter().map(|m| (&m.voice, &m.param, &m.target_span, false))
        .chain(plan.signal_mods.iter().map(|m| (&m.voice, &m.param, &m.target_span, true)));
    for (v, param, span, signal) in routes {
        let kind = plan.voices.iter().flat_map(|p| &p.params).find(|p| p.flat_name == *param).map(|p| &p.kind);
        let message = match kind {
            Some(PlannedKind::Gate) => format!(
                "`gate` follows the notes that drive `{v}`: send the pattern to the process (`\"1 0\" -> {v}`), \
                 or strike again under a held note with `-> {v}.trig`"
            ),
            Some(PlannedKind::Trig) if signal => format!(
                "a pattern strikes `{v}` (`\"1 ~ 1 1\" -> {v}`), and a signal into `{v}.trig` does not. In the \
                 body of `{v}` a signal can stand where `trig` does: `karplus(220Hz, 0.99, sine(2Hz) > 0)`"
            ),
            _ => continue,
        };
        errors.push(Diagnostic::new(span.clone(), message));
    }

    // Trig routes: at most one per voice, and only on a mono voice — slide /
    // re-strike is a one-engine concept (Decision 3), keyed on declared voices.
    for (nth, m) in plan.modulations.iter().enumerate().filter(|(_, m)| m.local() == Some("trig")) {
        let v = &m.voice;
        // Declared polyphony: the source truth, not the allocator.
        let n = plan.voices.iter().find(|p| p.name == *v).map_or(1, |p| p.voices);
        let message = if n > 1 {
            format!(
                "`{v}` holds {n} voices, and each of its notes strikes by itself: put the rhythm in \
                 the notes (`\"c3 ~ e3\" -> {v}`) and leave this line out. `-> {v}.trig` is how a \
                 one-voice instrument (`voices 1`) slides"
            )
        } else if plan.modulations[..nth].iter().any(|earlier| earlier.param == m.param) {
            format!("process `{v}` already has a trig source; at most one `-> {v}.trig` route per process")
        } else {
            continue;
        };
        errors.push(Diagnostic::new(m.target_span.clone(), message));
    }
}

/// Why a route into a param has no notes for a `legato` to shape, if it has none.
fn noteless_param(plan: &ArrangementPlan, m: &ModulatePlan) -> Option<String> {
    if m.local() == Some("note") {
        return plan.voices.iter().find(|v| v.name == m.voice).and_then(gateless);
    }
    Some(format!("`{}` holds none", m.param))
}

/// Lift a `"…" -> voice.param` modulation: the target param must be
/// declared (a `param.*` on the voice), and the value-pattern source must
/// lower.
fn lift_modulation(m: &ModulatePlan, plan: &ArrangementPlan, score: &mut Score, errors: &mut Vec<Diagnostic>) -> Result<(), Diagnostic> {
    let target = route_param(plan, &m.voice, &m.param, &m.target_span)?;
    let pattern = lower_pattern_expr(&m.pattern, &[], noteless_param(plan, m).as_deref())?;
    if m.local() == Some("trig")
        && let Some(message) = plan.voices.iter().find(|v| v.name == m.voice).and_then(|v| dropped_notes(v, &pattern))
    {
        return Err(Diagnostic::new(m.target_span.clone(), message));
    }
    check_atom_range(plan, &m.param, &pattern, &m.pattern_span, errors);
    let pattern = score.pattern(format!("{}_mod", m.param), pattern);
    score.route(RouteSource::Pattern { pattern }, target, &m.pattern.span());
    Ok(())
}

/// A knob takes one route, and so does `vel`: with two, neither line says where it stands.
fn refuse_second_route(plan: &ArrangementPlan, errors: &mut Vec<Diagnostic>) {
    let mut routed: Vec<(&str, &Span)> = plan
        .modulations
        .iter()
        .map(|m| (m.param.as_str(), &m.target_span))
        .chain(plan.signal_mods.iter().map(|m| (m.param.as_str(), &m.target_span)))
        .collect();
    routed.sort_by_key(|r| r.1.start);
    let mut seen: Vec<&str> = Vec::new();
    for (param, span) in routed {
        let Some((v, p)) = plan.voices.iter().find_map(|v| {
            let p = v.params.iter().find(|p| p.flat_name == param)?;
            matches!(p.kind, PlannedKind::Decl { .. } | PlannedKind::Vel).then_some((v, p))
        }) else {
            continue;
        };
        if seen.contains(&param) {
            let message = match p.kind {
                PlannedKind::Vel => {
                    format!("`{param}` already has a route, and a strike has one strength: keep one `-> {param}`")
                }
                _ => format!(
                    "`{v}.{k}` already has a route, and a knob takes one. Write both in one line \
                     (`800Hz + lfo * 400Hz -> {v}.{k}`), or give `{v}` a second knob and add the two \
                     inside it",
                    v = v.name,
                    k = p.local_name
                ),
            };
            errors.push(Diagnostic::new(span.clone(), message));
        }
        seen.push(param);
    }
}

/// A knob's `lo` and `hi` as written: each a value and its unit suffix.
type Bounds = [(f64, Option<UnitSuffix>); 2];

/// The local name, taper and declared range of the knob `param`, and of `vel`. `None`
/// for the other event ports, which have none.
fn knob_range<'p>(plan: &'p ArrangementPlan, param: &str) -> Option<(&'p str, Taper, Bounds)> {
    let knob = plan.voices.iter().flat_map(|v| &v.params).find(|p| p.flat_name == param)?;
    let (taper, range) = match &knob.kind {
        PlannedKind::Decl { taper, lo, hi, .. } => (*taper, [literal(lo)?, literal(hi)?]),
        PlannedKind::Vel => (Taper::Lin, [(0.0, None), (1.0, None)]),
        _ => return None,
    };
    Some((&knob.local_name, taper, range))
}

/// Each quote of the pattern `p` once, and whether a transform maps its values
/// (`octave`, `scale`, …) on any way from it to the route. `mapped` says so of `p`.
fn quotes<'p>(p: &'p PatternExpr, mapped: bool, found: &mut Vec<(&'p PatternExpr, bool)>) {
    use PatternExpr as P;
    if let P::Mini { .. } = p {
        match found.iter_mut().find(|(q, _)| *q == p) {
            Some((_, m)) => *m |= mapped,
            None => found.push((p, mapped)),
        }
    }
    let mapped = mapped || matches!(p, P::Lift2 { .. } | P::ScaleDeg { .. } | P::Voicing { .. } | P::ChordTone { .. });
    for child in p.children() {
        quotes(child, mapped, found);
    }
}

/// Refuse each number that its knob would ignore or round, in every quote that plays as
/// it is written. The comparison is in `f32`, as the engine's is, so `0.8` is inside a
/// range that ends at `800ms`.
fn check_atom_range(
    plan: &ArrangementPlan,
    param: &str,
    pattern: &PatternExpr,
    quote: &Span,
    errors: &mut Vec<Diagnostic>,
) {
    let Some((knob, taper, range)) = knob_range(plan, param) else { return };
    let mut found = Vec::new();
    quotes(pattern, false, &mut found);
    for (written, mapped) in found {
        if !mapped {
            check_quote_range(written, knob, taper, range, quote, errors);
        }
    }
}

/// [`check_atom_range`] for the one quote `written`. A quote with no place of its own in
/// the source is told of at `quote`.
fn check_quote_range(
    written: &PatternExpr,
    knob: &str,
    taper: Taper,
    range: Bounds,
    quote: &Span,
    errors: &mut Vec<Diagnostic>,
) {
    let PatternExpr::Mini { source, offset, places } = written else { return };
    let [lo, hi] = range.map(|(v, sx)| si(v, sx) as f32);
    let seconds = matches!(range[0].1, Some(UnitSuffix::S | UnitSuffix::Ms | UnitSuffix::Us));
    let (mut places, mut unread) = (places.iter(), 0);
    // `mini` has already parsed this quote, so this pass cannot fail.
    let _ = fugue_pattern::mininotation::parse::<(), _>(source, |atom| {
        let place = places.next();
        // A strike of `a(k,n)` after the first is an atom already read.
        if let Some(&(nth, _)) = place {
            if nth < unread {
                return Ok(Some(()));
            }
            unread = nth + 1;
        }
        let Ok(v) = atom.parse::<f32>() else { return Ok(Some(())) };
        let message = if !(lo..=hi).contains(&v) {
            let ms = (f64::from(v) * 0.001) as f32;
            let hint = match seconds {
                true if (lo..=hi).contains(&ms) => format!(" (a pattern value is in seconds: write {ms} for {atom}ms)"),
                true => " (a pattern value is in seconds)".into(),
                false => String::new(),
            };
            format!("{atom} is outside `{knob}`'s range {lo} to {hi}{hint}")
        } else if taper == Taper::Step && v % 1.0 != 0.0 {
            format!("{}, and {atom} is not one", stands_on_whole(knob))
        } else {
            return Ok(Some(()));
        };
        // An atom is a slice of `source`, so its address is its place there.
        let at = place.map_or_else(|| atom.as_ptr() as usize - source.as_ptr() as usize, |&(_, at)| at as usize);
        let span = offset.map_or(quote.clone(), |o| o as usize + at..o as usize + at + atom.len());
        errors.push(Diagnostic::new(span, message));
        Ok(Some(()))
    });
}

/// Why a mask has no notes for a `legato` to shape.
fn noteless_mask(s: &SendPlan) -> String {
    format!("a mask on `{}` holds none", s.source)
}

/// Lift a process-output send (docs/DESIGN.md §3): inter-voice routing,
/// sidechain, or `-> out`, masked or not. The source + target voices must exist, and an
/// `Input` target must name (or default to) an audio-input port on the target,
/// resolved to its graph-input index. `sent` holds the sends lifted before it.
fn lift_send<'p>(
    s: &'p SendPlan,
    plan: &ArrangementPlan,
    sent: &mut Vec<(&'p str, RouteTarget)>,
    score: &mut Score,
) -> Result<(), Diagnostic> {
    let from = match s.source == LIVE {
        true => None,
        false => Some(route_voice(plan, &s.source, &s.source_span)?.0),
    };
    let refuse = |message| Err(Diagnostic::new(s.source_span.clone(), message));
    let (target, to) = match &s.target {
        SendTarget::Out if from.is_none() => {
            return refuse(
                "`live` goes into a process, and the process to `out` \
                (`process thru(in: audio) { out = in }`, `live -> thru -> out`)".into(),
            );
        }
        SendTarget::Out => (RouteTarget::Out, "out".into()),
        SendTarget::Input { voice, port } => {
            let (process, target) = route_voice(plan, voice, &s.target_span)?;
            let inputs = &target.audio_inputs;
            if inputs.is_empty() {
                return Err(Diagnostic::new(s.target_span.clone(), format!(
                    "process `{voice}` has no audio-input port to route into \
                     (declare one with `name: audio`)"
                )));
            }
            // Bare `-> voice` targets the primary (first) audio input.
            let port = port.as_ref().unwrap_or(&inputs[0]);
            let Some(port_idx) = inputs.iter().position(|a| a == port) else {
                return Err(Diagnostic::new(s.target_span.clone(), format!(
                    "`{port}` is not an audio-input port on process `{voice}` \
                     (ports: {})",
                    inputs.join(", ")
                )));
            };
            let to = format!("{voice}.{port}");
            if s.pan.is_some() && target.input_widths[port_idx] == 1 {
                let instead = match &target.item {
                    Some(_) => format!("pan `{voice}` where it is sent on"),
                    None => format!("make it `{port}: (audio, audio)`, or pan `{voice}` where it is sent on"),
                };
                return refuse(format!(
                    "a pan needs two sides, and `{to}` is one lane: {instead} (`{voice} |> pan(0.3) -> out`)"
                ));
            }
            (RouteTarget::Input { process, name: voice.clone(), port: port.clone(), port_idx: port_idx as u32 }, to)
        }
    };
    // One send from a process into each place: two would add up, unsaid.
    if sent.iter().any(|(source, there)| *source == s.source && *there == target) {
        return refuse(format!(
            "`{v}` already has a send to `{to}`, and a second would add to it: take this one out, or put what it \
             carries on the first (`{v} * 0.5 * \"1 0 1 1\" -> {to}`)",
            v = s.source
        ));
    }
    let mask = s.mask.as_ref().map(|m| lower_pattern_expr(m, &[], Some(&noteless_mask(s)))).transpose()?;
    let mask = mask.map(|mask| score.pattern(format!("{}_mask", s.source), mask));
    let carry = Carry { gain: s.gain, mask, pan: s.pan };
    let source = match from {
        None => RouteSource::Live { carry },
        Some(process) => RouteSource::Process { process, name: s.source.clone(), carry },
    };
    sent.push((&s.source, target.clone()));
    score.route(source, target, &s.source_span);
    Ok(())
}

/// Sends between processes run one after another in a block, so they cannot
/// form a loop (`a -> b`, `b -> a`, or `a -> a`); the engine would refuse to
/// build. Each send that closes a loop is refused here, at its target.
fn refuse_send_loops(plan: &ArrangementPlan, errors: &mut Vec<Diagnostic>) {
    let edges: Vec<(&str, &str, &Span)> = plan
        .sends
        .iter()
        .filter_map(|s| match &s.target {
            SendTarget::Input { voice, .. } => Some((s.source.as_str(), voice.as_str(), &s.target_span)),
            SendTarget::Out => None,
        })
        .collect();
    // Does a path of sends lead from `from` to `to`?
    let reaches = |from: &str, to: &str| {
        let mut stack = vec![from];
        let mut seen: Vec<&str> = Vec::new();
        while let Some(at) = stack.pop() {
            if at == to {
                return true;
            }
            if !seen.contains(&at) {
                seen.push(at);
                stack.extend(edges.iter().filter(|e| e.0 == at).map(|e| e.1));
            }
        }
        false
    };
    for &(source, target, span) in &edges {
        if reaches(target, source) {
            errors.push(Diagnostic::new(span.clone(), format!(
                "`{source} -> {target}` closes a loop of sends between processes; audio cannot \
                 feed back across processes, so write the loop inside one body with `feedback`"
            )));
            return;
        }
    }
}

/// Lift the signals into params (docs/DESIGN.md §3.3): the target param must be declared,
/// then the expression, with the file's names written in, is lowered to a standalone
/// `Patch`, whose every sample is the param's value on that sample.
fn lift_signal_mods(
    plan: &ArrangementPlan,
    widths: &Widths,
    mut nodes: usize,
    sigs: &BTreeMap<String, StageSig>,
    score: &mut Score,
    errors: &mut Vec<Diagnostic>,
) {
    for sm in &plan.signal_mods {
        let target = match route_param(plan, &sm.voice, &sm.param, &sm.target_span) {
            Ok(target) => target,
            Err(e) => {
                errors.push(e);
                continue;
            }
        };
        // A lone number its knob would ignore or round (compared as `check_atom_range` does).
        if let Some(value) = sm.literal
            && let Some((knob, taper, range)) = knob_range(plan, &sm.param)
        {
            let [v, lo, hi] = [value, range[0], range[1]].map(|(v, sx)| si(v, sx) as f32);
            let (inside, whole) = ((lo..=hi).contains(&v), v % 1.0 == 0.0);
            let [v, lo, hi] =
                [value, range[0], range[1]].map(|(v, sx)| format!("{v}{}", sx.map_or("", UnitSuffix::as_str)));
            if !inside {
                errors.push(Diagnostic::new(sm.source.span(), format!("{v} is outside `{knob}`'s range {lo} to {hi}")));
            } else if taper == Taper::Step && !whole {
                errors.push(Diagnostic::new(sm.source.span(), format!(
                    "{}, and {v} is not one", stands_on_whole(knob)
                )));
            }
        }
        let patch = lower_signal_patch(&sm.source, plan, widths, GraphBuilder::new(plan.bpm, nodes, sigs), errors);
        nodes += patch.graph.nodes.len();
        if refuse_too_many(nodes, &sm.source.span(), errors) {
            break;
        }
        let id = SignalId(score.schedule.signals.len() as u32);
        score.schedule.signals.push(SignalDef { id, patch });
        score.route(RouteSource::Signal { signal: SignalRef(id) }, target, &sm.source_span);
    }
}

/// Lower a signal expression to a standalone single-output
/// `Patch` (no params, no inputs) — built into an `Engine` and read at
/// every sample by the arrangement (docs/DESIGN.md §3.3).
fn lower_signal_patch(
    expr: &Expr,
    plan: &ArrangementPlan,
    widths: &Widths,
    mut gb: GraphBuilder,
    errors: &mut Vec<Diagnostic>,
) -> Patch {
    let empty_renames: BTreeMap<String, String> = BTreeMap::new();
    let bindings = Bindings {
        locals: BTreeMap::new(),
        renames: &empty_renames,
        plan,
        widths,
        owner: String::new(),
    };
    let root = lower_expr(expr, &bindings, &mut gb, errors, "signal").scalar();
    refuse_long_times(&gb, &ParamManifest::default(), errors);
    Patch::new(
        "signal",
        Graph {
            nodes: gb.nodes,
            edges: gb.edges,
            inputs: Vec::new(),
            outputs: vec![root],
        },
        ParamManifest::default(),
    )
}

// ─────────────────────────────────────────────────────────────────────────────
// Pattern-source lowering — surface `"quote" |> every(4, rev)` → PatternExpr.
//
// Combinators are host functions (docs/DESIGN.md §1.3): a pattern source is a
// base quote (`Mini`) optionally piped through combinators, each of which
// wraps the base in a structured `PatternExpr` node the runtime builds
// (`fugue_eval::pattern_build`). A name outside the list in
// `apply_pattern_combinator` is an error at the call.
// ─────────────────────────────────────────────────────────────────────────────

/// Absolute byte offset of a string literal's *content* (one past the opening
/// quote), for the playground's mini-notation highlight — or `None` when the
/// lexer un-escaped the literal so its content no longer maps 1:1 onto the
/// quoted source bytes. `span` covers both quotes, so an escape-free literal
/// has `span.len() == value.len() + 2`; any mismatch (an escape) means
/// content offsets can't be mapped back to source, so we disable
/// highlighting for that quote rather than point at
/// the wrong bytes.
fn mini_offset(value: &str, span: &Span) -> Option<u32> {
    (span.end - span.start == value.len() + 2).then_some((span.start + 1) as u32)
}

/// A quote as a `Mini` pattern, its `a(k,n)` steps written out ([`crate::euclid`])
/// and its structure parsed here, so a bracket left
/// open or a group nested too deep is a compile error at the offending byte
/// rather than an engine-build failure. Atoms are read later, by the pattern
/// builder that knows whether they are notes, chords or numbers.
fn mini(value: &str, span: &Span) -> Result<PatternExpr, Diagnostic> {
    // An error in a quote with an escape covers the quote.
    let offset = mini_offset(value, span);
    match crate::euclid::write_out(value) {
        Ok((source, places)) => Ok(PatternExpr::Mini { source, offset, places }),
        Err(e) => {
            let at = match offset {
                Some(o) => {
                    let start = (o as usize + e.pos).min(span.end - 1);
                    start..(start + 1).min(span.end)
                }
                None => span.clone(),
            };
            Err(Diagnostic::new(at, format!("mini-notation: {}", e.msg)))
        }
    }
}

/// How deep a pattern's tree is, `p` itself counted.
fn nesting(p: &PatternExpr) -> usize {
    1 + p.children().into_iter().map(nesting).max().unwrap_or(0)
}

/// Lower a pattern source expression to a structured `PatternExpr`. `inputs` are
/// the patterns that a function given to a transform is applied to, by the names
/// that stand for them in it (`names` writes both). `noteless` says that no note
/// is held where the pattern goes, which refuses a `legato`.
fn lower_pattern_expr(expr: &Expr, inputs: &[(&str, &PatternExpr)], noteless: Option<&str>) -> Result<PatternExpr, Diagnostic> {
    match expr {
        Expr::Path { .. } if let Some((_, p)) = inputs.iter().find(|(name, _)| expr.as_single_ident() == Some(name)) => {
            Ok((*p).clone())
        }
        // Each quote captures its own offset, so a quote nested in a
        // combinator tree still maps to the right source.
        Expr::Str { value, span } => mini(value, span),
        Expr::Pipeline { lhs, rhs, .. } => {
            let base = lower_pattern_expr(lhs, inputs, noteless)?;
            let made = apply_pattern_combinator(rhs, base, inputs, noteless)?;
            if nesting(&made) > crate::limits::PATTERN_NESTING {
                return Err(Diagnostic::new(rhs.span(), format!(
                    "this transform makes its pattern nest more than {} deep, the most that a compiled patch holds; \
                     use fewer transforms (`iter` counts as two)",
                    crate::limits::PATTERN_NESTING
                )));
            }
            Ok(made)
        }
        _ => Err(Diagnostic::new(
            expr.span(),
            "a pattern source must be a quote, optionally piped through transforms \
            (`\"1 ~ 1 ~\" |> every(4, rev)`)",
        )),
    }
}

/// Apply one host combinator (`rev`, `fast(2)`, `every(4, rev)`, …) to a base
/// pattern, producing the wrapping `PatternExpr`. A transform argument (the
/// `rev` in `every(4, rev)`) is itself a combinator applied to the base.
fn apply_pattern_combinator(
    call: &Expr,
    base: PatternExpr,
    inputs: &[(&str, &PatternExpr)],
    noteless: Option<&str>,
) -> Result<PatternExpr, Diagnostic> {
    let (name, args, span): (&str, &[Expr], Span) = match call {
        Expr::Call { callee, args, span } => {
            let Some(name) = callee.as_single_ident() else {
                return Err(Diagnostic::new(call.span(), "a transform must be a bare name"));
            };
            (name, args.as_slice(), span.clone())
        }
        Expr::Path { segments, span } if segments.len() == 1 => {
            (segments[0].as_str(), &[][..], span.clone())
        }
        _ => return Err(Diagnostic::new(call.span(), "expected a transform (`rev`, `every(4, rev)`, …)")),
    };
    if let (true, [made]) = (name.starts_with('#'), args) {
        let inputs = [inputs, &[(name, &base)]].concat();
        return lower_pattern_expr(made, &inputs, noteless);
    }
    let copies = match (name, args) {
        ("iter", [n]) => int_arg(n)?.max(1) as usize,
        ("palindrome" | "off" | "every" | "chunk", _) => 2,
        _ => 1,
    };
    if base.size() * copies > crate::limits::PATTERN_NODES {
        return Err(Diagnostic::new(span, format!(
            "`{name}` makes this pattern longer than {} parts", crate::limits::PATTERN_NODES
        )));
    }
    if matches!((name, args.len()), ("voicing", 0) | ("n", 1)) && !matches!(base, PatternExpr::Mini { .. }) {
        return Err(Diagnostic::new(span, format!("`{name}` reads chord names, so it goes straight after the quote and the other \
             transforms after it: `\"<Am7 Dm7>\" |> {} |> slow(2)`",
        if name == "n" { "n(\"0 2\")" } else { name })));
    }
    let child = Box::new(base);
    Ok(match (name, args.len()) {
        ("rev", 0) => PatternExpr::Rev { child },
        ("degrade", 0) => PatternExpr::Degrade { prob: 0.5, child },
        // degrade_by(p): drop events with probability p (cycle-stable, §4).
        ("degrade_by", 1) => PatternExpr::Degrade { prob: probability_arg(&args[0])?, child },
        // palindrome p = slowcat [p, rev p] (§2.4) — expressible with the
        // existing Cat/Rev nodes, so it needs no new runtime support.
        ("palindrome", 0) => PatternExpr::Cat { children: vec![(*child).clone(), PatternExpr::Rev { child }] },
        ("fast", 1) => PatternExpr::Fast { factor: factor_arg(&args[0], name)?, child },
        ("slow", 1) => PatternExpr::Slow { factor: factor_arg(&args[0], name)?, child },
        ("legato", 1) if let Some(why) = noteless => {
            return Err(Diagnostic::new(span, format!("`legato` shapes notes only: it sets how long each one is held, and {why}")));
        }
        ("legato", 1) => PatternExpr::Legato { factor: factor_arg(&args[0], name)?, child },
        ("late", 1) => PatternExpr::Shift { amount: cycle_arg(&args[0], name)?, child },
        ("early", 1) => {
            let t = cycle_arg(&args[0], name)?;
            PatternExpr::Shift { amount: IrCycle { num: -t.num, den: t.den }, child }
        }
        // off t f = stack [p, f (late t p)] (§2.4).
        ("off", 2) => {
            let shifted = PatternExpr::Shift { amount: cycle_arg(&args[0], name)?, child: child.clone() };
            let overlay = apply_pattern_combinator(&args[1], shifted, inputs, noteless)?;
            PatternExpr::Stack { children: vec![*child, overlay] }
        }
        // iter n = slowcat [early(i/n) p | i ← 0..n] (§2.4).
        ("iter", 1) => {
            let den = count_arg(&args[0], "iter's divisor")?;
            let turn = |i: i64| PatternExpr::Shift { amount: IrCycle { num: -i, den }, child: child.clone() };
            PatternExpr::Cat { children: (0..den).map(turn).collect() }
        }
        // octave(k): shift pitch by k octaves — multiply each value by 2^k.
        // A value lift by a compile-time constant (§1.3 tonal verb). It is a
        // value-mode transform (the note pattern); on a gate pattern it is
        // harmless — the gate is derived from event presence, not value.
        ("octave", 1) => {
            let k = int_arg(&args[0])?;
            if k.abs() > crate::limits::OCTAVES {
                return Err(Diagnostic::new(args[0].span(), format!(
                    "octave shifts by at most {} octaves up or down", crate::limits::OCTAVES
                )));
            }
            // `2^k` built exactly (|k| ≤ 10), not with `powi`, whose rounding is
            // the platform's.
            let value = if k >= 0 { f64::from(1u32 << k) } else { 1.0 / f64::from(1u32 << -k) };
            let rhs = Box::new(PatternExpr::Pure { atom: PatternAtom::Real { value } });
            PatternExpr::Lift2 { op: LiftOp::Mul, lhs: child, rhs }
        }
        // scale("C:minor"): map each value (a scale degree) to a pitch in the
        // named scale (§2 tonal verb). Resolved here so an unknown scale errors
        // at the offending string, not late (§1.4).
        ("scale", 1) => {
            let Expr::Str { value, span: arg_span } = &args[0] else {
                return Err(Diagnostic::new(args[0].span(), "scale's argument is a `\"tonic:mode\"` string"));
            };
            let Some((tonic_midi, steps)) = fugue_tonal::parse_scale(value) else {
                return Err(Diagnostic::new(arg_span.clone(), format!(
                    "unknown scale `{value}` — write `\"C:minor\"`, `\"a:dorian\"`, …"
                )));
            };
            PatternExpr::ScaleDeg { tonic_midi, steps: steps.to_vec(), child }
        }
        // voicing: expand each chord atom in the base (a chord quote) into a
        // stack of its tones, voiced into the poly pool (§3.4). No arguments —
        // the chord dictionary picks the tones.
        ("voicing", 0) => PatternExpr::Voicing { child },
        // n(i): select chord-tone `i` from the current chord. `n(0)` is a
        // constant index (the root); `n("0 4 2")` is a quoted index pattern
        // whose rhythm structures the selection (§2.2). The base is a chord quote.
        ("n", 1) => {
            let index = match &args[0] {
                Expr::Str { value, span } => mini(value, span)?,
                e => PatternExpr::Pure { atom: PatternAtom::Int { value: int_arg(e)? } },
            };
            PatternExpr::ChordTone { index: Box::new(index), child }
        }
        // The transform (`rev`, `fast(2)`, …) is applied to a copy of the base.
        ("every", 2) => {
            let period = count_arg(&args[0], "every's period")? as u32;
            let transform = Box::new(apply_pattern_combinator(&args[1], (*child).clone(), inputs, noteless)?);
            PatternExpr::Every { period, transform, child }
        }
        // chunk(n, f) = slowcat [within (i/n,(i+1)/n) f | i ← 0..n] (§2.4).
        // Like `every`, the transform is applied to a copy of the base; the
        // runtime masks it to the advancing per-cycle window.
        ("chunk", 2) => {
            let n = count_arg(&args[0], "chunk's slot count")?;
            let transform = Box::new(apply_pattern_combinator(&args[1], (*child).clone(), inputs, noteless)?);
            PatternExpr::Chunk { n, transform, child }
        }
        // swing_by(x, n) = inside n (within (1/2,1) (late x)) p (§2.4) — delay
        // the off-beat of each subdivision pair by `x`.
        ("swing_by", 2) => {
            let x = cycle_arg(&args[0], name)?;
            PatternExpr::SwingBy { x, n: count_arg(&args[1], "swing_by's subdivision count")?, child }
        }
        // swing(n) = swing_by(1/3, n), Tidal's `swing` (off-beat at 5/6, not a triplet).
        ("swing", 1) => {
            let n = count_arg(&args[0], "swing's subdivision count")?;
            PatternExpr::SwingBy { x: IrCycle { num: 1, den: 3 }, n, child }
        }
        _ => return Err(Diagnostic::new(span, format!(
            "`{name}` is not a transform of a pattern; there are: {}",
            fugue_pattern::mininotation::TRANSFORMS.join(" / ")
        ))),
    })
}

/// Read `degrade_by`'s drop probability: a bare number in `[0, 1]`.
fn probability_arg(e: &Expr) -> Result<f64, Diagnostic> {
    match e {
        Expr::Number { value, suffix: None, .. } if (0.0..=1.0).contains(value) => Ok(*value),
        _ => Err(Diagnostic::new(e.span(), "expected a probability from 0 to 1 (`degrade_by(0.3)`)")),
    }
}

/// Read the whole number above zero that `what` has to be.
fn count_arg(e: &Expr, what: &str) -> Result<i64, Diagnostic> {
    match int_arg(e)? {
        n if n > 0 => Ok(n),
        _ => Err(Diagnostic::new(e.span(), format!("{what} must be a positive integer"))),
    }
}

/// Read an integer combinator argument, of magnitude at most
/// [`crate::limits::PATTERN_INT`]. Each caller checks its own sign.
fn int_arg(e: &Expr) -> Result<i64, Diagnostic> {
    match e {
        Expr::Number { value, suffix: None, .. } if value % 1.0 == 0.0 => {
            if *value > crate::limits::PATTERN_INT as f64 {
                return Err(Diagnostic::new(e.span(), format!(
                    "a transform's integer argument is at most {}", crate::limits::PATTERN_INT
                )));
            }
            Ok(*value as i64)
        }
        // A negated integer literal (`octave(-1)`) parses as `Unary{Neg}`.
        Expr::Unary { op: UnOp::Neg, expr, .. } => int_arg(expr).map(|v| -v),
        _ => Err(Diagnostic::new(e.span(), "expected an integer argument")),
    }
}

/// Read a `fast`, `slow` or `legato` factor: a [`cycle_arg`] above zero. A zero factor
/// would stop time and a negative one has no meaning.
fn factor_arg(e: &Expr, name: &str) -> Result<IrCycle, Diagnostic> {
    if plain(e).is_some_and(|v| v <= 0.0) {
        return Err(Diagnostic::new(e.span(), format!("{name}'s factor must be above zero (`{name}(2)`, `{name}(3/2)`)")));
    }
    cycle_arg(e, name)
}

/// Read the rational argument of the transform `name` (a `fast`/`slow` factor, a shift):
/// a whole number, or a ratio `a/b` of two.
fn cycle_arg(e: &Expr, name: &str) -> Result<IrCycle, Diagnostic> {
    match e {
        Expr::Binary { op: BinOp::Div, lhs, rhs, .. } if is_whole(lhs) && is_whole(rhs) => {
            let n = int_arg(lhs)?;
            let d = int_arg(rhs)?;
            if d == 0 {
                return Err(Diagnostic::new(e.span(), "a ratio cannot be over zero"));
            }
            // The sign lives on the numerator.
            Ok(IrCycle { num: n * d.signum(), den: d.abs() })
        }
        _ if is_whole(e) => Ok(IrCycle { num: int_arg(e)?, den: 1 }),
        _ => Err(Diagnostic::new(e.span(), no_ratio(e, name))),
    }
}

/// What to write for `e`, which is no whole number and no ratio of two.
fn no_ratio(e: &Expr, name: &str) -> String {
    let (counts, such) = match name {
        "late" | "early" | "off" => ("counts in bars, as", "1/8"),
        "swing_by" => ("takes", "1/6"),
        "legato" => ("takes", "1/2"),
        _ => ("takes", "3/2"),
    };
    let more = if matches!(name, "off" | "swing_by") { ", …" } else { "" };
    let (what, write) = match plain(e) {
        Some(v) => (", not a decimal", ratio(v)),
        None if has_unit(e) => (", with no unit", None),
        None => ("", None),
    };
    let write = write.map_or_else(|| format!("a ratio such as `{name}({such}{more})`"), |r| format!("`{name}({r}{more})`"));
    format!("`{name}` {counts} a whole number or a ratio of two{what}: write {write}")
}

/// `v` as a ratio that a person would write: over 64 at the most.
fn ratio(v: f64) -> Option<String> {
    (1..=64_i64).find_map(|d| {
        let over = v * d as f64;
        let n = math::floor64(over + 0.5);
        let is = (over - n).abs() < 1e-9 && n.abs() <= crate::limits::PATTERN_INT as f64;
        is.then(|| if d == 1 { format!("{n}") } else { format!("{n}/{d}") })
    })
}

/// A whole number as [`int_arg`] reads one.
fn is_whole(e: &Expr) -> bool {
    match e {
        Expr::Unary { op: UnOp::Neg, expr, .. } => is_whole(expr),
        _ => matches!(e, Expr::Number { value, suffix: None, .. } if value % 1.0 == 0.0),
    }
}

/// What a number, or a ratio of two, comes to, where none has a unit.
fn plain(e: &Expr) -> Option<f64> {
    match e {
        Expr::Number { value, suffix: None, .. } => Some(*value),
        Expr::Unary { op: UnOp::Neg, expr, .. } => plain(expr).map(|v| -v),
        Expr::Binary { op: BinOp::Div, lhs, rhs, .. } => Some(plain(lhs)? / plain(rhs)?),
        _ => None,
    }
}

fn has_unit(e: &Expr) -> bool {
    let mut found = matches!(e, Expr::Number { suffix: Some(_), .. });
    e.each(&mut |x| found |= has_unit(x));
    found
}

// ─────────────────────────────────────────────────────────────────────────────
// The quotes of a piece that is refused
// ─────────────────────────────────────────────────────────────────────────────

/// What is wrong in the quotes of `plan`, a piece that something else refuses. Of the
/// processes `unsure` it is not known which ports they were to have, and so not what
/// their quotes may hold.
pub(crate) fn misread_quotes(plan: &ArrangementPlan, unsure: &BTreeSet<&str>) -> Vec<Diagnostic> {
    let known = |name: &str| plan.voices.iter().find(|v| v.name == name && !unsure.contains(name));
    let drives = plan.drives.iter().map(|d| {
        let voice = known(&d.voice);
        let atoms = voice.and_then(|v| match v.takes("note") {
            true => Some(AtomRole::Note),
            false => (v.takes("gate") || v.takes("trig")).then_some(AtomRole::Gate),
        });
        (&d.pattern, voice.and_then(gateless), atoms, format!("pattern build error in process `{}`", d.voice))
    });
    let modulations = plan.modulations.iter().map(|m| {
        let (voice, param) = (known(&m.voice), &m.param);
        let there = voice.is_some_and(|v| v.params.iter().any(|p| p.flat_name == *param));
        let (atoms, context) = match m.local() {
            Some("note") => (AtomRole::Note, format!("pattern build error in process `{}`", m.voice)),
            Some("trig") => (AtomRole::Gate, format!("trig pattern build error in process `{}`", m.voice)),
            _ => (AtomRole::Value, format!("modulation pattern build error for `{param}`")),
        };
        (&m.pattern, voice.and_then(|_| noteless_param(plan, m)), there.then_some(atoms), context)
    });
    let masks = plan.sends.iter().filter_map(|s| {
        let context = format!("mask pattern build error for `{}`", s.source);
        Some((s.mask.as_ref()?, Some(noteless_mask(s)), Some(AtomRole::Value), context))
    });
    let mut errors: Vec<Diagnostic> = Vec::new();
    for (pattern, noteless, atoms, context) in drives.chain(modulations).chain(masks) {
        match (lower_pattern_expr(pattern, &[], noteless.as_deref()), atoms) {
            (Err(e), _) => errors.push(e),
            (Ok(p), Some(atoms)) => misread_atoms(&p, Some(atoms), &pattern.span(), &context, &mut errors),
            (Ok(_), None) => {}
        }
    }
    errors
}

/// The first atom of each quote in `p` that is not what `atoms` says (`None`: a chord), told of once. `at`
/// is where a quote stands whose bytes are not those of the source.
fn misread_atoms(p: &PatternExpr, atoms: Option<AtomRole>, at: &Span, context: &str, errors: &mut Vec<Diagnostic>) {
    match p {
        PatternExpr::Mini { source, offset, places } => {
            let mut length = 0;
            let read = fugue_pattern::mininotation::parse_located::<(), _>(source, *offset, places, |atom| {
                length = atom.len();
                match atoms {
                    Some(role) => role.read(atom).map(drop),
                    None => fugue_tonal::read_chord(atom).map(drop),
                }?;
                Ok(Some(()))
            });
            let Err(e) = read else { return };
            let span = offset.map_or(at.clone(), |o| o as usize + e.pos..o as usize + e.pos + length);
            let fault = Diagnostic::new(span, format!("{context}: {}", e.msg));
            if !errors.contains(&fault) {
                errors.push(fault);
            }
        }
        PatternExpr::ScaleDeg { child, .. } => misread_atoms(child, Some(AtomRole::Value), at, context, errors),
        PatternExpr::Voicing { child } => misread_atoms(child, None, at, context, errors),
        PatternExpr::ChordTone { index, child } => {
            misread_atoms(index, Some(AtomRole::Value), at, context, errors);
            misread_atoms(child, None, at, context, errors);
        }
        _ => p.children().into_iter().for_each(|child| misread_atoms(child, atoms, at, context, errors)),
    }
}

// ─────────────────────────────────────────────────────────────────────────────
// Module lift
// ─────────────────────────────────────────────────────────────────────────────

/// Merge the lowered voices into a `fugue_module::Module`.
///
/// Each voice's node ids start at 0, so each is moved past those before it.
/// Each voice's first output root anchors an `exports.processes` entry; the
/// runtime walker splits `module.signal` back at those anchors.
fn lift(plan: &ArrangementPlan, graphs: Vec<Graph>, params: ParamManifest, score: Score) -> Module {
    let mut all = Graph::default();
    let mut processes = Vec::new();
    let heard = plan.heard();
    for (i, (v, graph)) in plan.voices.iter().zip(graphs).enumerate() {
        let offset = all.nodes.len() as u32;
        let moved = |id: NodeId| NodeId(id.0 + offset);
        let knobs = v.params.iter().filter(|p| matches!(p.kind, PlannedKind::Decl { .. }));
        processes.push(ExportedProcess {
            local: LocalSymbolId(i as u32),
            name: v.name.clone(),
            patch_node_root: graph.outputs.first().copied().map_or(NodeId(offset), moved),
            voices: v.voices,
            inputs: v.input_widths.iter().map(|&w| w as u32).collect(),
            knobs: knobs.map(|p| ExportedKnob { param: p.flat_name.clone(), span: source_loc(&p.span) }).collect(),
            unheard: !heard.contains(v.name.as_str()),
            item: v.item.clone(),
            span: Some(source_loc(&v.span)),
        });
        all.nodes.extend(graph.nodes.into_iter().map(|n| Node { id: moved(n.id), ..n }));
        all.edges.extend(graph.edges.iter().map(|e| Edge { from: moved(e.from), to: moved(e.to), port: e.port }));
        all.inputs.extend(graph.inputs.into_iter().map(moved));
        all.outputs.extend(graph.outputs.into_iter().map(moved));
    }

    let mut module = Module::from_patch(Patch::new("main", all, params));
    module.transport = Some(Transport { bpm: plan.bpm as f32, beats_per_cycle: 4 });
    module.exports = Exports { processes };
    module.patterns = score.patterns;
    module.schedule = (!score.schedule.bindings.is_empty()).then_some(score.schedule);
    module
}
