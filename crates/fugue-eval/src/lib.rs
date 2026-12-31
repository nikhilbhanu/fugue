//! `fugue-eval` — the interpreter for `fugue_module::Module`.
//!
//! [`arrangement::build_arrangement_from_module`] turns a compiled `Module`
//! into the multi-voice [`arrangement::ArrangementEngine`] the playground and
//! `fugue-host` play: parse → lower → `Module` → build → `step_block` per
//! audio block. Each voice runs on an [`Engine`], the single-graph
//! interpreter, which also builds straight from a `Patch` (tests and the
//! Faust oracle render one graph on its own).
//!
//! ## Performance
//!
//! A node is dispatched by a `match` on its `NodeKind`, not inlined Rust, so
//! each is computed for a run of up to `RUN` samples before the next one's
//! turn: one dispatch per run. This is the production backend: it is what the
//! playground and `fugue-host` run, and it is what makes "a patch is a value,
//! not a crate" true.
//!
//! ## Scope
//!
//! `f32`-only.
//!
//! ## Stage dispatch
//!
//! `Op::Stage { name }` nodes resolve through `fugue-stdlib`'s registry +
//! `Stage` trait. Adding a new stdlib stage is one entry in
//! `fugue_stdlib::registry::STAGES` plus a `Stage` impl in `fugue_stdlib::stage`
//! — dispatch needs no change here. A few stages are known by name: in `bounds`,
//! in `long_delays` and where a stage is built.

#![cfg_attr(not(any(test, feature = "std")), no_std)]
#![cfg_attr(not(test), warn(clippy::std_instead_of_core, clippy::std_instead_of_alloc, clippy::alloc_instead_of_core))]
#![cfg_attr(not(test), deny(clippy::indexing_slicing, clippy::string_slice, clippy::unwrap_used, clippy::expect_used, clippy::panic, clippy::unreachable))]
#![forbid(unsafe_code)]

#[macro_use]
extern crate alloc;

use alloc::{boxed::Box, string::{String, ToString}, vec::Vec};
use fugue_kernel::math;
use alloc::collections::BTreeMap;
use core::ops::Range;
use alloc::sync::Arc;

use fugue_kernel::{Ring, smooth::SmoothedParam};
use fugue_module::{Edge, Graph, Module, NodeId, Op, ParamError, ParamKind, ParamSpec, Patch};
use fugue_stdlib::registry::{self, PortKind};
use fugue_stdlib::stage::{self, Lane, RUN, Stage};

pub mod arrangement;
pub mod footprint;
pub mod limiter;
mod mem;
mod pace;
mod pattern_build;
mod poly;
#[cfg(feature = "hot-swap")]
mod swap;

use arrangement::ParamTarget;
pub use mem::has_room;
use mem::{filled, list, reserve};
pub use pace::go_on;
use pace::{Pace, at_once};

// ─────────────────────────────────────────────────────────────────────────────
// Public API
// ─────────────────────────────────────────────────────────────────────────────

/// Why a module or patch could not be built. Every check that a hand-built
/// or corrupted module can fail ends here; nothing in the build panics.
#[derive(Debug, Clone, PartialEq)]
pub enum BuildError {
    /// The IR verifier (`fugue_module::verify_module_with_registry`) rejected
    /// the module: an index out of range, a cycle that skips `Op::Mem`, an
    /// unknown stage or param, a non-finite constant, … One line per rule
    /// broken, joined with `; `.
    Invalid(String),
    /// A stage node is fed on a different number of ports than its
    /// registry entry declares.
    Arity {
        node: NodeId,
        op: String,
        expected: u32,
        actual: u32,
    },
    /// A stage's seed port (`noise(seed)`) is fed by something other than a
    /// constant. The seed is fixed when the engine is built.
    NonConstSeed,
    /// A pattern that does not build: a quote that does not parse, an atom
    /// that is not a note, number or chord name. `at` is the absolute
    /// `.fugue` byte offset of the offending atom, when the quote has one,
    /// for a host to turn into a line and column.
    Pattern { message: String, at: Option<u32> },
    /// Arrangement-level build error: a voice width the master bus cannot
    /// place, an inter-voice cycle.
    Arrangement(String),
    /// The engine would take more bytes than the host gives it
    /// ([`arrangement::Host::memory`]), or has room for now, if they are within
    /// `limit` ([`arrangement::Host::room`]). `most` is what takes the most of them.
    Memory { needs: usize, limit: usize, most: footprint::Cost },
}

impl core::fmt::Display for BuildError {
    fn fmt(&self, f: &mut core::fmt::Formatter<'_>) -> core::fmt::Result {
        match self {
            BuildError::Invalid(msg) => write!(f, "invalid module: {msg}"),
            BuildError::Arity {
                node,
                op,
                expected,
                actual,
            } => write!(
                f,
                "node {node}: op {op} expects {expected} input edges, got {actual}",
            ),
            BuildError::NonConstSeed => f.write_str("a stage seed must be a constant"),
            BuildError::Pattern { message, at: Some(at) } => {
                write!(f, "{message} (source byte {at})")
            }
            BuildError::Pattern { message, at: None } => f.write_str(message),
            BuildError::Arrangement(msg) => write!(f, "arrangement: {msg}"),
            BuildError::Memory { needs, limit, most } => {
                write!(f, "this needs {needs} bytes of memory and ")?;
                if needs > limit { write!(f, "has {limit}") } else { f.write_str("there is no room for them now") }?;
                write!(f, "; the most goes to {most}")
            }
        }
    }
}

impl core::error::Error for BuildError {}

/// The sample rates an engine is built for.
const SAMPLE_RATES: core::ops::RangeInclusive<f32> = 1.0e3..=1.0e6;

/// Run the IR verifier, with the stdlib registry for stage names.
pub(crate) fn verify(module: &Module) -> Result<(), BuildError> {
    fugue_module::verify_module_with_registry(module, |name| registry::lookup(name).is_some())
        .map_err(|errs| {
            BuildError::Invalid(errs.iter().map(|e| e.to_string()).collect::<Vec<_>>().join("; "))
        })
}

/// Not an `Arc<[ParamSpec]>`: that would be a large allocation that cannot be refused.
pub(crate) type Specs = Arc<Vec<ParamSpec>>;

/// A built, runnable patch. Holds per-node state, the topo order, and the
/// param table. Created via [`Engine::build`].
pub struct Engine {
    sample_rate: f32,
    /// One record per graph node, at the node's own id, so hot-swap
    /// migration addresses state by `NodeId`. A node merged into its twin
    /// (`merge_pure`) keeps its record; nothing reads it.
    nodes: Vec<NodeRecord>,
    /// The nodes `run` computes, in its order. The rest are written
    /// elsewhere: constants once at build, and params, sample clocks and the
    /// `Mem` cells of `mem_nodes` from the lists below.
    topo: Vec<NodeId>,
    /// Per `topo` entry, the lane each of its ports reads.
    sources: Vec<Vec<usize>>,
    /// `run`'s work in order, as ranges of `topo` and of `mem_nodes`. A part
    /// with no `Mem` is computed node by node, each for the whole run; one
    /// with a `Mem` is a one-sample loop, computed sample by sample.
    parts: Vec<(Range<usize>, Range<usize>)>,
    /// The scratch `run` computes in, no part of the engine's state: a lane
    /// per constant, param, `Mem` of a loop and clock, then one per `topo` entry, so
    /// that a node only reads lanes below its own.
    lanes: Vec<Lane>,
    /// `(param slot, lane)` for each param this graph reads: the only slots
    /// `run` ticks. A voice's manifest is the whole file's, and most of it
    /// belongs to other voices. `merge_pure` leaves one node per param, so
    /// each smoother advances exactly once per sample.
    param_nodes: Vec<(usize, usize)>,
    /// `(node, lane, source lane)` for each `Mem` on a one-sample loop.
    mem_nodes: Vec<(usize, usize, usize)>,
    /// `(node, source lane)` for each delay that is read before it is written, which
    /// is when the run ends.
    late: Vec<(usize, usize)>,
    /// `(lane, offset)` for each `SampleClock`.
    clock_nodes: Vec<(usize, i32)>,
    inputs: Vec<NodeId>,
    /// The lane of each output.
    outputs: Vec<usize>,
    params: Vec<ParamSlot>,
    /// Per-slot param specs (parallel to `params`): the file's manifest, one
    /// for all the engines of an arrangement.
    param_specs: Specs,
    /// Outer-step sample counter, lifted to f32 by `Op::SampleClock`
    /// nodes (with their per-node static offset). Counts every sample; a
    /// `u64` does not wrap. The f32 it is read as stops
    /// resolving single samples past 2^24 (5.8 minutes at 48 kHz). The
    /// stages that read the clock (the LFOs, `fugue_stdlib::coef::Lfo`)
    /// take it only as the starting count on their first sample and count
    /// on in f64, so past that point a stage built mid-song (a hot swap
    /// that adds it) starts its LFO up to a few samples off the song
    /// position; a stage that carries across a swap keeps its phase.
    sample_n: u64,
}

impl Engine {
    /// Build an engine for one signal graph at `sample_rate`, which every
    /// stage coefficient and smoother is computed for (a different rate
    /// needs a new build). The patch is verified first, so a malformed one
    /// is an error here rather than a panic in `run`.
    pub fn build(patch: &Patch, sample_rate: f32) -> Result<Self, BuildError> {
        verify(&Module::from_patch(patch.clone()))?;
        let specs = Arc::new(list(patch.params.params.iter().cloned())?);
        at_once(Self::build_inner(&patch.graph, &wire(&patch.graph, &specs, sample_rate)?, specs, sample_rate, 0, &mut Pace::default()))
    }

    /// [`Engine::build`] without the verifier, for graphs cut from a module
    /// that has already passed it (the arrangement's voices and signal mods).
    /// `voice` is this engine's place in its process's pool, for its noise
    /// ([`voice_seed`]).
    /// `wiring` is the graph's, one for the whole pool.
    #[allow(clippy::indexing_slicing, reason = "every list has an entry a node, whose ids are in range (V01); what is written late has a source (`check_arity`)")]
    async fn build_inner(graph: &Graph, wiring: &Wiring, param_specs: Specs, sample_rate: f32, voice: u32, pace: &mut Pace) -> Result<Self, BuildError> {
        // Buffer lengths and coefficients follow from it.
        if !SAMPLE_RATES.contains(&sample_rate) {
            return Err(BuildError::Invalid(format!("a sample rate of {sample_rate}")));
        }

        // Param table: one slot per declared param. Smoothed params hold a
        // `SmoothedParam`; plain params hold a single f32.
        let params = list(param_specs.iter().map(|spec| {
            let default = spec.default as f32;
            match spec.smooth_seconds {
                Some(time) => {
                    let mut sp = SmoothedParam::new(default);
                    sp.prepare(time as f32, sample_rate);
                    ParamSlot::Smoothed { sp, to: default, left: 0 }
                }
                None => ParamSlot::Plain { value: default },
            }
        }))?;

        // Build node records, each with its `state` allocated.
        let Wiring { incoming, topo, kept, bounds, order, late, .. } = wiring;
        let mut nodes: Vec<NodeRecord> = reserve(graph.nodes.len())?;
        for (n, from) in graph.nodes.iter().zip(incoming) {
            let (kind, mut state) = build_node(&n.op, from, graph, &param_specs, sample_rate, voice, bounds)?;
            let samples = match &mut state {
                StageState::Delay { ring, .. } => ring.reach(),
                StageState::Boxed { inner, .. } => inner.rings().iter().map(|r| r.reach()).sum(),
                _ => 0,
            };
            nodes.push(NodeRecord { kind, state });
            pace.spend(1 + samples / pace::SAMPLES).await;
        }
        for i in late.iter().map(|id| id.idx()) {
            nodes[i].kind = NodeKind::Read(if let NodeKind::Delay(n) = nodes[i].kind { Some(n) } else { None });
        }

        // Give each node left after merging its lane: first those written
        // outside the topo loop, a constant's filled here, once.
        let mut topo = list(topo.iter().copied())?;
        let mut lane = filled(0, nodes.len())?;
        let mut lanes: Vec<Lane> = reserve(topo.iter().filter(|id| kept[id.idx()] == **id).count())?;
        let mut param_nodes = Vec::new();
        let mut mem_nodes = Vec::new();
        let mut clock_nodes = Vec::new();
        topo.retain(|id| {
            let i = id.idx();
            if kept[i] != *id {
                return false;
            }
            let mut fill = 0.0;
            match nodes[i].kind {
                NodeKind::Const(v) => fill = v as f32,
                NodeKind::Param(p) => param_nodes.push((p, lanes.len())),
                NodeKind::Mem if order[i].0 % 2 == 1 => mem_nodes.push((i, lanes.len(), incoming[i][0].idx())),
                NodeKind::SampleClock(offset) => clock_nodes.push((lanes.len(), offset)),
                _ => return true,
            }
            lane[i] = lanes.len();
            lanes.push([fill; RUN]);
            false
        });
        pace.spend(2 * nodes.len()).await;
        topo.sort_unstable_by_key(|id| (order[id.idx()], *id));
        for id in &topo {
            lane[id.idx()] = lanes.len();
            lanes.push([0.0; RUN]);
        }
        pace.spend(2 * nodes.len()).await;
        mem_nodes.sort_unstable_by_key(|&(i, l, _)| (order[i].0, l));
        for (.., from) in &mut mem_nodes {
            *from = lane[*from];
        }
        let below = |l| {
            let mems = mem_nodes.partition_point(|&(i, ..)| order[i].0 < l);
            (topo.partition_point(|id| order[id.idx()].0 < l), mems)
        };
        let parts = (0..=order.iter().map(|o| o.0).max().unwrap_or(0))
            .map(|l| (below(l), below(l + 1)))
            .filter(|(from, to)| from != to)
            .map(|(from, to)| (from.0..to.0, from.1..to.1))
            .collect();
        let late = late.iter().map(|id| (id.idx(), lane[incoming[id.idx()][0].idx()])).collect();

        Ok(Self {
            sample_rate,
            sources: list(topo.iter().map(|id| incoming[id.idx()].iter().map(|s| lane[s.idx()]).collect()))?,
            nodes,
            topo,
            parts,
            lanes,
            param_nodes,
            mem_nodes,
            late,
            clock_nodes,
            inputs: graph.inputs.clone(),
            outputs: graph.outputs.iter().map(|o| lane[kept[o.idx()].idx()]).collect(),
            params,
            param_specs,
            sample_n: 0,
        })
    }

    pub fn input_arity(&self) -> usize {
        self.inputs.len()
    }
    pub fn output_arity(&self) -> usize {
        self.outputs.len()
    }

    /// Update a parameter by name. Smoothed params set a new target (the
    /// next tick begins sweeping toward it); plain params jump immediately.
    ///
    /// A `param.step` knob takes the nearest whole number.
    ///
    /// Typed return — `Err(ParamError::UnknownName)` if the name
    /// isn't in the manifest, `Err(ParamError::NonFinite / OutOfRange / Quantised)`
    /// if the value violates the [`ParamSpec`] contract. Callers that
    /// don't care can `.ok()`; the success path is zero-alloc.
    pub fn set_param(&mut self, name: &str, value: f32) -> Result<(), ParamError> {
        let idx = self.param_index(name).ok_or_else(|| ParamError::UnknownName(name.to_string()))?;
        self.set_param_by_idx(idx, value)
    }

    /// Resolve a param name to its slot index. Call once at build time;
    /// the index is stable for the lifetime of the engine. Returns `None`
    /// if the name is not in the manifest.
    pub fn param_index(&self, name: &str) -> Option<usize> {
        index_of(&self.param_specs, name)
    }

    /// Update a parameter by slot index. RT-safe on the success path:
    /// no string compare, `Ok(())` is zero-sized.
    /// Use `param_index` once at build time to resolve the index, then
    /// call this on the audio thread.
    ///
    /// Errors:
    ///   - `OutOfBoundsIdx` if `idx >= param_count`.
    ///   - `NonFinite` if the value is NaN or infinite, for any param.
    ///   - `OutOfRange` if the param has a declared `range` and the
    ///     value falls outside it.
    ///   - `Quantised` for `Bool`-typed params whose value is not
    ///     bit-equal to `0.0` or `1.0`.
    #[inline]
    pub fn set_param_by_idx(&mut self, idx: usize, value: f32) -> Result<(), ParamError> {
        let len = self.params.len();
        let (Some(slot), Some(spec)) = (self.params.get_mut(idx), self.param_specs.get(idx)) else {
            return Err(ParamError::OutOfBoundsIdx { idx, len });
        };
        slot.set(admit(spec, value)?);
        Ok(())
    }

    /// What param `idx` makes of `value`, as [`Engine::set_param_by_idx`] does;
    /// `None` if it refuses it.
    pub(crate) fn admitted(&self, idx: usize, value: f32) -> Option<f32> {
        admit(self.param_specs.get(idx)?, value).ok()
    }

    /// Leave a routed param where the run's writes end.
    pub(crate) fn land(&mut self, target: &ParamTarget) {
        if let Some(&v) = target.writes.iter().rev().find(|v| !v.is_nan()) && let Some(slot) = self.params.get_mut(target.param_idx) {
            slot.set(v);
        }
    }

    /// Put param `idx` where it was last told to be, with no glide left.
    pub(crate) fn settle(&mut self, idx: usize) {
        let Some(slot) = self.params.get_mut(idx) else { return };
        let end = slot.target();
        if let ParamSlot::Smoothed { sp, left, .. } = slot {
            sp.snap(end);
            *left = 0;
        }
    }

    /// Take param `idx` to `to` in a straight line of `left` samples. A `smooth` follows the line.
    /// Not for one with a `smooth` that a route drives: there the line stands still.
    pub(crate) fn glide(&mut self, idx: usize, to: f32, left: u16) {
        match self.params.get_mut(idx) {
            Some(ParamSlot::Smoothed { to: end, left: l, .. }) => (*end, *l) = (to, left),
            Some(slot) => if let ParamSlot::Plain { value } | ParamSlot::Gliding { value, .. } = *slot {
                *slot = ParamSlot::Gliding { value, to, left };
            },
            None => {}
        }
    }

    /// [`Engine::set_param_by_idx`] by a line of `left` samples. One of 1 is there on the next, as a
    /// param of whole numbers always is. Whether that was news: to say again where a line goes does not slow it.
    pub(crate) fn turn(&mut self, idx: usize, value: f32, left: u16) -> Result<bool, ParamError> {
        let (Some(slot), Some(spec)) = (self.params.get(idx), self.param_specs.get(idx)) else {
            return Err(ParamError::OutOfBoundsIdx { idx, len: self.params.len() });
        };
        let value = admit(spec, value)?;
        if slot.target() == value {
            return Ok(false);
        }
        let whole = spec.taper == fugue_module::Taper::Step || spec.kind == ParamKind::Bool;
        self.glide(idx, value, if whole { 1 } else { left });
        Ok(true)
    }

    /// Whether a sample of it was played, here or before the hot swap that it came by.
    pub(crate) fn has_played(&self) -> bool {
        self.sample_n > 0
    }

    /// The value param `idx` had on the last sample stepped, after smoothing.
    /// A param no node reads is never ticked, so it reads as its target.
    pub(crate) fn param_value(&self, idx: usize) -> f32 {
        match self.params.get(idx) {
            // A knob on a hand's line with no smoother reads as where it was sent: the page writes
            // what it reads into the text (tests/sessions/page.test.mjs).
            Some(ParamSlot::Smoothed { sp, .. }) if self.param_nodes.iter().any(|&(p, _)| p == idx) => sp.current(),
            slot => slot.map_or(0.0, ParamSlot::target),
        }
    }

    /// Borrow the engine's parameter specs (declaration order). Backends
    /// that build a UI surface — sliders, knobs, MIDI-mapping panels — read
    /// this once at build time to enumerate every knob declared in the
    /// source: name, kind, default, optional range, taper, smoothing.
    pub fn param_specs(&self) -> &[ParamSpec] {
        &self.param_specs
    }

    /// Step one sample: [`Engine::step_block`] with one frame.
    pub fn step(&mut self, inputs: &[f32], outputs: &mut [f32]) {
        self.step_block(inputs, outputs, 1);
    }

    /// Process `frames` consecutive samples in one call. Inputs and
    /// outputs are interleaved frame-major: frame `f` occupies
    /// `inputs[f * input_arity .. (f + 1) * input_arity]` and
    /// `outputs[f * output_arity .. (f + 1) * output_arity]`. The block size
    /// never shows in the output.
    ///
    /// On arity mismatch the call returns silently with `outputs` zeroed —
    /// panic-unwind is RT-unsafe under rtsan, so a caller error
    /// must not crash the audio context. Debug builds still trip on the
    /// `debug_assert_eq!` so the mismatch surfaces during development.
    #[allow(clippy::indexing_slicing, reason = "both lists are as long as is checked first")]
    pub fn step_block(&mut self, inputs: &[f32], outputs: &mut [f32], frames: usize) {
        let in_arity = self.inputs.len();
        let out_arity = self.outputs.len();
        let (reads, gives) = (frames.saturating_mul(in_arity), frames.saturating_mul(out_arity));
        debug_assert_eq!(inputs.len(), reads, "step: {in_arity} inputs a frame");
        debug_assert_eq!(outputs.len(), gives, "step: {out_arity} outputs a frame");
        if inputs.len() != reads || outputs.len() != gives {
            outputs.fill(0.0);
            return;
        }
        for f in (0..frames).step_by(RUN) {
            let len = RUN.min(frames - f);
            self.run(&inputs[f * in_arity..(f + len) * in_arity], len, &[]);
            for c in 0..out_arity {
                for (i, v) in self.out(c, len).iter().enumerate() {
                    outputs[(f + i) * out_arity + c] = *v;
                }
            }
        }
    }

    /// Compute `len` samples, at most [`RUN`], from `len` interleaved frames
    /// of input; [`Engine::out`] has the result. `driven` is what routes write
    /// to this engine's params on the way.
    ///
    /// Every node makes the same per-sample steps in the same order as if the
    /// whole graph were walked once a sample: a node reads only values its
    /// sources have already written; a `Mem` on a loop is stepped with it; and a
    /// delay by a whole run or more is read first and written last, since nothing
    /// that goes into it now comes out before the next run (docs/DESIGN.md §13).
    #[allow(clippy::indexing_slicing, reason = "`build_inner` made every index here from the lists it goes into, and both callers step at most `RUN`")]
    pub(crate) fn run(&mut self, inputs: &[f32], len: usize, driven: &[ParamTarget]) {
        for &(p, l) in &self.param_nodes {
            let (slot, lane) = (&mut self.params[p], &mut self.lanes[l][..len]);
            match driven.iter().find(|t| t.param_idx == p) {
                Some(t) => {
                    for (v, w) in lane.iter_mut().zip(&t.writes) {
                        if !w.is_nan() {
                            slot.set(*w);
                        }
                        *v = slot.tick();
                    }
                }
                None => slot.fill(lane),
            }
        }
        // A param no node reads still shows its target (`param_value`).
        for t in driven {
            self.land(t);
        }
        for &(l, offset) in &self.clock_nodes {
            for (f, v) in self.lanes[l][..len].iter_mut().enumerate() {
                *v = (self.sample_n.wrapping_add(f as u64) as i64 + offset as i64) as f32;
            }
        }

        for p in 0..self.parts.len() {
            let (nodes, mems) = self.parts[p].clone();
            if mems.is_empty() {
                self.compute(nodes, 0, len, inputs);
                continue;
            }
            for &(i, l, _) in &self.mem_nodes[mems.clone()] {
                if let StageState::Mem { cell } = self.nodes[i].state {
                    self.lanes[l][0] = cell;
                }
            }
            for f in 0..len {
                self.compute(nodes.clone(), f, 1, inputs);
                for &(i, l, from) in &self.mem_nodes[mems.clone()] {
                    let new = self.lanes[from][f];
                    if f + 1 < len {
                        self.lanes[l][f + 1] = new;
                    } else if let StageState::Mem { cell } = &mut self.nodes[i].state {
                        *cell = new;
                    }
                }
            }
        }
        for &(i, from) in &self.late {
            if let Some(ring) = self.nodes[i].state.ring() {
                for &x in &self.lanes[from][..len] {
                    ring.write(x);
                    ring.advance();
                }
            }
        }

        // A `u64` at 48 kHz wraps after twelve million years.
        self.sample_n = self.sample_n.wrapping_add(len as u64);
    }

    /// Compute `topo[nodes]`, each for `len` samples from sample `at` of the
    /// run. Inlined, so that a loop's `len` of 1 is known when it compiles.
    #[inline(always)]
    #[allow(clippy::indexing_slicing, reason = "`parts` are ranges of `topo`, whose lanes are the last")]
    fn compute(&mut self, nodes: Range<usize>, at: usize, len: usize, inputs: &[f32]) {
        let first = self.lanes.len() - self.topo.len();
        for k in nodes {
            let (done, rest) = self.lanes.split_at_mut(first + k);
            let record = &mut self.nodes[self.topo[k].idx()];
            let input = (inputs, self.inputs.len());
            compute_node(record, &self.sources[k], done, &mut rest[0], (at, len), input, self.sample_rate);
        }
    }

    /// The first `len` samples of output `c` over the last run.
    #[inline]
    pub(crate) fn out(&self, c: usize, len: usize) -> &[f32] {
        self.outputs.get(c).and_then(|&l| self.lanes.get(l)?.get(..len)).unwrap_or_default()
    }

}

// ─────────────────────────────────────────────────────────────────────────────
// Internal types
// ─────────────────────────────────────────────────────────────────────────────

struct NodeRecord {
    kind: NodeKind,
    state: StageState,
}

/// Per-node dispatch tag. Stages are uniformly `NodeKind::Stage`; the
/// concrete stage impl lives in [`StageState::Boxed`].
#[derive(Debug, Clone, Copy, PartialEq)]
enum NodeKind {
    Const(f64),
    /// The slot in `Engine::params`.
    Param(usize),
    Input(u32),
    /// Computed only if it is on no one-sample loop; the rest are in `mem_nodes`.
    Mem,
    /// By so many whole samples: `@N`, or a `delay` by a time that comes to them ([`whole`]).
    Delay(usize),
    /// A delay that is read here and written when the run ends ([`Engine::late`]),
    /// with its samples if they are whole.
    Read(Option<usize>),
    Add,
    Sub,
    Mul,
    Div,
    Gain(f64),
    Sin,
    Cos,
    Tan,
    Ln,
    Sqrt,
    Abs,
    Floor,
    Pow,
    Gt,
    Min,
    Max,
    /// From the numbers in [`StageState::Table`], or with none there from the
    /// signals on the ports after the first.
    Pick,
    /// Stdlib stage. State and step semantics live in [`StageState::Boxed`];
    /// dispatch flows through the registry-declared port kinds.
    Stage,
    /// Outer-step sample counter as f32, with a static offset applied each
    /// step: `(engine.current_sample + offset) as f32`. Source node.
    SampleClock(i32),
    /// The length of a bar in seconds. The state is the length now, which
    /// closes in on it: only a hot swap from another tempo leaves them apart.
    Bar(f64),
}

/// How long a [`NodeKind::Bar`] takes to cover 63% of a tempo edit, in seconds.
const BAR_GLIDE: f64 = 0.2;

/// The shortest bar there is, in seconds: four beats at the fastest tempo
/// (`fugue_compiler::limits::TEMPO_BPM`). A longer one may still be on its way from it.
const BAR_LEAST: f64 = 0.24;

/// The longest, in seconds: three million years. A tempo may be anything above 0; past this
/// a bar is no longer, so that sums with it stay far inside an `f32`.
const BAR_MOST: f64 = 1e14;

/// What an [`Op::Bar`] of `seconds` is built as: between the shortest and the longest there are,
/// so that one that glides from any other tempo stays between them too.
fn bar_length(seconds: f64) -> f64 {
    // A NaN is the shortest.
    if seconds >= BAR_LEAST { seconds.min(BAR_MOST) } else { BAR_LEAST }
}

/// Per-node persistent state. `None` for pure functional nodes.
enum StageState {
    None,
    Mem {
        cell: f32,
    },
    Bar {
        now: f64,
    },
    Delay {
        ring: Ring,
    },
    /// The module's own numbers, which never change. A hot swap leaves them where they are.
    Table(Arc<Vec<f32>>),
    /// Heap-allocated stdlib stage. The trait object owns the concrete
    /// stage struct and its `step` honours the registry's port kinds for
    /// this stage name. `meta` tells `move_node_state` one stage from another.
    Boxed {
        meta: &'static registry::StageMeta,
        inner: Box<dyn Stage>,
    },
}

impl StageState {
    /// The buffer of a delay.
    #[inline]
    fn ring(&mut self) -> Option<&mut Ring> {
        match self {
            StageState::Delay { ring } => Some(ring),
            StageState::Boxed { inner, .. } => inner.rings().first_mut(),
            _ => None,
        }
    }
}

impl core::fmt::Debug for StageState {
    fn fmt(&self, f: &mut core::fmt::Formatter<'_>) -> core::fmt::Result {
        let tag = match self {
            StageState::None => "None".to_string(),
            StageState::Mem { .. } => "Mem".to_string(),
            StageState::Bar { .. } => "Bar".to_string(),
            StageState::Delay { .. } => "Delay".to_string(),
            StageState::Table(_) => "Table".to_string(),
            StageState::Boxed { meta, .. } => format!("Boxed({})", meta.name),
        };
        write!(f, "StageState::{tag}")
    }
}

enum ParamSlot {
    /// The smoother's target is on a straight line to `to`, `left` samples away, or stands.
    Smoothed { sp: SmoothedParam, to: f32, left: u16 },
    Plain { value: f32 },
    /// On a straight line to `to`, `left` samples away.
    Gliding { value: f32, to: f32, left: u16 },
}

/// The next sample of a line from `value` to `to`, `left` away. Its last is `to`, to the bit.
fn step_on(value: f32, to: f32, left: &mut u16) -> f32 {
    let next = if *left > 1 { value + (to - value) / f32::from(*left) } else { to };
    *left = left.saturating_sub(1);
    next
}

impl ParamSlot {
    fn tick(&mut self) -> f32 {
        match self {
            // On no line: a knob that a route drives takes no hand.
            ParamSlot::Smoothed { sp, .. } => sp.tick(),
            ParamSlot::Plain { value } => *value,
            ParamSlot::Gliding { value, to, left } => {
                *value = step_on(*value, *to, left);
                *value
            }
        }
    }

    fn fill(&mut self, lane: &mut [f32]) {
        match self {
            ParamSlot::Plain { value } | ParamSlot::Gliding { value, left: 0, .. } => lane.fill(*value),
            ParamSlot::Smoothed { sp, to, left } if *left > 0 => lane.iter_mut().for_each(|v| {
                sp.set_target(step_on(sp.target(), *to, left));
                *v = sp.tick();
            }),
            // Its own loop: in a build for size `tick` is a call, and this runs on every sample.
            ParamSlot::Smoothed { sp, .. } => lane.iter_mut().for_each(|v| *v = sp.tick()),
            ParamSlot::Gliding { .. } => lane.iter_mut().for_each(|v| *v = self.tick()),
        }
    }

    /// Go to `v`, and end any line to somewhere else.
    fn set(&mut self, v: f32) {
        match self {
            ParamSlot::Smoothed { sp, left, .. } => {
                sp.set_target(v);
                *left = 0;
            }
            _ => *self = ParamSlot::Plain { value: v },
        }
    }

    /// Where it was last sent, by a set or a line, however far it has got. Used by
    /// hot-swap to carry user-set values across an engine rebuild.
    fn target(&self) -> f32 {
        match self {
            ParamSlot::Smoothed { sp, left: 0, .. } => sp.target(),
            ParamSlot::Plain { value } | ParamSlot::Gliding { to: value, .. } | ParamSlot::Smoothed { to: value, .. } => *value,
        }
    }
}

// ─────────────────────────────────────────────────────────────────────────────
// Build helpers
// ─────────────────────────────────────────────────────────────────────────────

/// Check that `value` is admissible under `spec`'s declared kind +
/// range, and give the value the param then has: a step param's is the nearest
/// whole number (its ends are whole, so it stays in range). Every writer goes
/// through here.
#[inline]
fn admit(spec: &ParamSpec, value: f32) -> Result<f32, ParamError> {
    // Reject non-finite first: `value < min || value > max` is false for
    // NaN, so a NaN would otherwise slip past the range check (and unranged
    // params have no range check at all) and poison the smoother forever.
    if !value.is_finite() {
        return Err(ParamError::NonFinite { value });
    }
    if let ParamKind::Bool = spec.kind
        && value != 0.0
        && value != 1.0
    {
        return Err(ParamError::Quantised {
            value,
            kind: "bool",
        });
    }
    if let Some((min, max)) = spec.range {
        let min = min as f32;
        let max = max as f32;
        if value < min || value > max {
            return Err(ParamError::OutOfRange { value, min, max });
        }
    }
    Ok(if spec.taper == fugue_module::Taper::Step { math::round(value) } else { value })
}

fn index_of(specs: &[ParamSpec], name: &str) -> Option<usize> {
    specs.iter().position(|s| s.name == name)
}

/// How a graph's nodes are fed, in the order the engine computes them.
struct Wiring {
    /// Per node, what each port reads, after merging.
    incoming: Vec<Vec<NodeId>>,
    topo: Vec<NodeId>,
    /// Per node, the one that stands for it ([`merge_pure`]).
    kept: Vec<NodeId>,
    bounds: Vec<(f64, f64)>,
    /// Per node, when `run` computes it ([`order`]).
    order: Vec<(usize, usize)>,
    /// The delays on a loop that are read before they are written ([`long_delays`]).
    late: Vec<NodeId>,
    /// The nodes in the order of their identities, for a hot swap to compare two graphs by.
    #[cfg(feature = "hot-swap")]
    by_identity: Vec<(fugue_module::ContentHash, NodeId)>,
}

fn wire(graph: &Graph, specs: &[ParamSpec], sr: f32) -> Result<Wiring, BuildError> {
    let edges = graph.edges_by(|e| e.to);
    let mut incoming: Vec<Vec<NodeId>> = graph.nodes.iter().map(|n| by_port(edges.of(n.id))).collect();
    for (n, from) in graph.nodes.iter().zip(&incoming) {
        check_arity(n.id, &n.op, from)?;
    }
    let topo = topo_order(graph)?;
    let kept = merge_pure(graph, &mut incoming, &topo);
    // A delay that is long now has to be long on the way here from any tempo.
    let gliding = graph.nodes.iter().any(|n| matches!(n.op, Op::Bar { .. })).then(|| bounds(graph, specs, &incoming, &topo, false, true));
    let bounds = bounds(graph, specs, &incoming, &topo, false, false);
    let mut late = long_delays(graph, &incoming, &topo, gliding.as_deref().unwrap_or(&bounds), sr);
    // Off any loop there is nothing to gain by it.
    let none = vec![false; incoming.len()];
    late.retain(|id| reach(&incoming, &none, id.idx()).get(id.idx()) == Some(&true));
    let order = order(graph, &incoming, &topo, &late);
    Ok(Wiring {
        late,
        incoming, topo, kept, bounds, order,
        #[cfg(feature = "hot-swap")]
        by_identity: swap::by_identity(graph),
    })
}

fn by_port(edges: &[Edge]) -> Vec<NodeId> {
    let mut v: Vec<_> = edges.iter().map(|e| (e.port, e.from)).collect();
    v.sort_by_key(|(p, _)| *p);
    v.into_iter().map(|(_, from)| from).collect()
}

/// The least and the most each node can be, as far as its constants, the
/// ranges of its knobs and the arithmetic on them say; unbounded where they do
/// not. A `Mem` is read before it is written, so it is unbounded. The sums are done
/// here in `f64` and by the engine in `f32`, so each is held a little wide: by four
/// roundings, of which a sum takes one and a knob's smoother settles two short at most.
///
/// `abs`, which `clamp` and `pan` are made of, is known only if it is asked for ([`footprint::work`]):
/// buffers and the order of loops follow from these bounds, and were made without it.
///
/// `gliding` is for what has to hold after any tempo edit: `bar` is then as long as it can be on
/// its way from another tempo. Without it a bar is no longer than its own, which is what a buffer is made for.
#[allow(clippy::indexing_slicing, reason = "node ids are in range (V01), and every list has an entry a node")]
fn bounds(graph: &Graph, specs: &[ParamSpec], incoming: &[Vec<NodeId>], topo: &[NodeId], abs: bool, gliding: bool) -> Vec<(f64, f64)> {
    const ANY: (f64, f64) = (f64::NEG_INFINITY, f64::INFINITY);
    const SLACK: f64 = 2.4e-7;
    // A NaN is no bound times zero: it says nothing.
    let hull = |v: [f64; 4]| match v.iter().any(|x| x.is_nan()) {
        true => ANY,
        false => (v.iter().copied().fold(f64::INFINITY, f64::min), v.iter().copied().fold(f64::NEG_INFINITY, f64::max)),
    };
    let mut at = vec![ANY; incoming.len()];
    for id in topo {
        let port = |i: usize| incoming[id.idx()].get(i).map_or(ANY, |s| at[s.idx()]);
        let ((a, b), (c, d)) = (port(0), port(1));
        let (lo, hi) = match &graph.nodes[id.idx()].op {
            Op::Const { value: v } => (*v, *v),
            Op::Bar { seconds } => (BAR_LEAST, if gliding { BAR_MOST } else { bar_length(*seconds) }),
            Op::Param { name } => match specs.iter().find(|p| p.name == *name) {
                Some(ParamSpec { range: Some((lo, hi)), default, .. }) => (lo.min(*default), hi.max(*default)),
                _ => ANY,
            },
            Op::Gain { factor: f } => hull([a * f, b * f, a * f, b * f]),
            Op::Add => (a + c, b + d),
            Op::Sub => (a - d, b - c),
            Op::Mul => hull([a * c, a * d, b * c, b * d]),
            Op::Div if c > 0.0 || d < 0.0 => hull([a / c, a / d, b / c, b / d]),
            Op::Abs if abs => (a.max(-b).max(0.0), b.max(-a)),
            Op::Min => (a.min(c), b.min(d)),
            Op::Max => (a.max(c), b.max(d)),
            Op::Pick { table, .. } => {
                let signals = incoming[id.idx()].iter().skip(1).map(|s| at[s.idx()]);
                let all = table.iter().map(|&v| (f64::from(v), f64::from(v))).chain(signals);
                all.reduce(|(a, b), (c, d)| (a.min(c), b.max(d))).unwrap_or(ANY)
            }
            Op::Stage { name } => match name.as_str() {
                "sine" | "sin" | "cos" => (-1.0, 1.0),
                "phasor" => (-1e-6, 1.0),
                _ => ANY,
            },
            _ => ANY,
        };
        at[id.idx()] = (lo - lo.abs() * SLACK - 1e-30, hi + hi.abs() * SLACK + 1e-30);
    }
    at
}

/// Determine the `NodeKind` tag and `StageState` for one IR node. `bounds`
/// is [`bounds`] of the graph.
///
/// A stage is built by its registry row; the constant on a seed port
/// (`noise`'s) is read here.
#[allow(clippy::indexing_slicing, reason = "`hold` asks for the ports of the stage it names, which `check_arity` counted")]
fn build_node(
    op: &Op,
    incoming: &[NodeId],
    graph: &Graph,
    specs: &[ParamSpec],
    sr: f32,
    voice: u32,
    bounds: &[(f64, f64)],
) -> Result<(NodeKind, StageState), BuildError> {
    Ok(match op {
        Op::Const { value } => (NodeKind::Const(*value), StageState::None),
        Op::Param { name } => {
            let slot = index_of(specs, name).ok_or_else(|| {
                BuildError::Invalid(format!("param `{name}` is not in the manifest"))
            })?;
            (NodeKind::Param(slot), StageState::None)
        }
        Op::Input { idx } if *idx as usize >= graph.inputs.len() => {
            return Err(BuildError::Invalid(format!("input {idx} of a graph with {}", graph.inputs.len())));
        }
        Op::Input { idx } => (NodeKind::Input(*idx), StageState::None),
        Op::Mem { init } => (
            NodeKind::Mem,
            StageState::Mem {
                cell: *init as f32,
            },
        ),
        Op::Delay { samples } => {
            let n = usize::try_from(*samples).unwrap_or(usize::MAX).max(1);
            let bytes = n.checked_next_power_of_two().and_then(|slots| slots.checked_mul(size_of::<f32>())).ok_or_else(|| {
                BuildError::Invalid(format!("a {samples}-sample delay does not fit in memory"))
            })?;
            (NodeKind::Delay(n), StageState::Delay { ring: Ring::new(n).ok_or(mem::Full(bytes))? })
        }
        Op::Add => (NodeKind::Add, StageState::None),
        Op::Sub => (NodeKind::Sub, StageState::None),
        Op::Mul => (NodeKind::Mul, StageState::None),
        Op::Div => (NodeKind::Div, StageState::None),
        Op::Gain { factor } => (NodeKind::Gain(*factor), StageState::None),
        Op::Sin => (NodeKind::Sin, StageState::None),
        Op::Cos => (NodeKind::Cos, StageState::None),
        Op::Tan => (NodeKind::Tan, StageState::None),
        Op::Ln => (NodeKind::Ln, StageState::None),
        Op::Sqrt => (NodeKind::Sqrt, StageState::None),
        Op::Abs => (NodeKind::Abs, StageState::None),
        Op::Floor => (NodeKind::Floor, StageState::None),
        Op::Pow => (NodeKind::Pow, StageState::None),
        Op::Gt => (NodeKind::Gt, StageState::None),
        Op::Min => (NodeKind::Min, StageState::None),
        Op::Max => (NodeKind::Max, StageState::None),
        Op::Pick { table, .. } => (NodeKind::Pick, StageState::Table(table.clone())),
        Op::Bar { seconds } => {
            let seconds = bar_length(*seconds);
            (NodeKind::Bar(seconds), StageState::Bar { now: seconds })
        }
        Op::SampleClock { offset } => (NodeKind::SampleClock(*offset), StageState::None),
        Op::Stage { name } => {
            let meta = registry::lookup(name)
                .ok_or_else(|| BuildError::Invalid(format!("unknown stage `{name}`")))?;
            // Resolve any const-seed port against its source Const node. A stage
            // without one has the voice's (`karplus`, for its burst).
            let mut seed = voice_seed(0, voice);
            for (port_idx, kind) in meta.ports.iter().enumerate() {
                if matches!(kind, PortKind::ConstSeedU32) {
                    let src = incoming
                        .get(port_idx)
                        .copied()
                        .ok_or(BuildError::NonConstSeed)?;
                    let value = match graph.node(src).map(|n| &n.op) {
                        Some(Op::Const { value }) => *value as u32,
                        _ => return Err(BuildError::NonConstSeed),
                    };
                    // `noise(0)` is silence, in every voice.
                    seed = if name == "noise" && value == 0 { 0 } else { voice_seed(value, voice) };
                }
            }
            let hold = fugue_stdlib::stages::hold(name, sr, |port| bounds[incoming[port].idx()]);
            let bytes = meta.size.saturating_add(fugue_stdlib::stages::samples(name, hold).saturating_mul(size_of::<f32>()));
            let inner = (meta.build)(sr, seed, hold).ok_or(mem::Full(bytes))?;
            // A stage that reads more ports than its row gives it, or than a
            // run can carry, is refused here, off the audio thread.
            let ports = stage_ports(inner.arity(), meta.arity as usize).map_err(|why| BuildError::Invalid(format!("stage `{name}` {why}")))?;
            debug_assert!(ports <= stage::MAX_PORTS);
            let whole = if name == "delay" { whole(graph, incoming[1], sr) } else { None };
            (whole.map_or(NodeKind::Stage, NodeKind::Delay), StageState::Boxed { meta, inner })
        }
    })
}

/// The seed a stage written with `seed` has in voice `voice` of its process
/// (docs/DESIGN.md §4): the written one in voice 0, and in each other a
/// hash of the two (MurmurHash3's finalizer). Odd, for `noise`'s full period.
fn voice_seed(seed: u32, voice: u32) -> u32 {
    if voice == 0 {
        return seed;
    }
    let mut x = seed ^ voice.wrapping_mul(0x9E37_79B9);
    x = (x ^ (x >> 16)).wrapping_mul(0x85EB_CA6B);
    x = (x ^ (x >> 13)).wrapping_mul(0xC2B2_AE35);
    (x ^ (x >> 16)) | 1
}

/// The ports a stage reads, if its row wires that many and a run can carry them.
fn stage_ports(reads: usize, wired: usize) -> Result<usize, String> {
    if reads > wired {
        return Err(format!("reads {reads} ports and is wired {wired}"));
    }
    if reads > stage::MAX_PORTS {
        return Err(format!("reads {reads} ports, more than the {} a run carries", stage::MAX_PORTS));
    }
    Ok(reads)
}

fn check_arity(id: NodeId, op: &Op, incoming: &[NodeId]) -> Result<(), BuildError> {
    let expected = match op {
        Op::Stage { name } => registry::lookup(name).map(|meta| meta.arity),
        _ => op.arity(),
    };
    let expected = expected.ok_or_else(|| BuildError::Invalid(format!("unknown stage: {op:?}")))?;
    if incoming.len() as u32 != expected {
        return Err(BuildError::Arity {
            node: id,
            op: format!("{op:?}"),
            expected,
            actual: incoming.len() as u32,
        });
    }
    Ok(())
}

fn topo_order(graph: &Graph) -> Result<Vec<NodeId>, BuildError> {
    fugue_module::topological_order(graph)
        .ok_or_else(|| BuildError::Invalid("the graph has a cycle that skips Op::Mem".into()))
}

/// Point every reader of a repeated pure node at its first occurrence, and
/// return, per node, the node that now stands for it (itself unless merged).
///
/// Two nodes merge only if they are the same operation on the same inputs in
/// the same order, so the value is the same to the bit; nothing is commuted,
/// folded or simplified. A node with state (a stage, a delay, a `Mem` cell)
/// never merges, even with an exact twin: hot-swap migration moves state node
/// by node, so each keeps its own. Nor does a `Bar`, which holds its glide, or a
/// `Pick` or `SampleClock`, whose table and offset the key leaves out.
#[allow(clippy::indexing_slicing, reason = "node ids are in range (V01), and every list has an entry a node")]
fn merge_pure(graph: &Graph, incoming: &mut [Vec<NodeId>], topo: &[NodeId]) -> Vec<NodeId> {
    let mut kept: Vec<NodeId> = (0..incoming.len() as u32).map(NodeId).collect();
    let mut first = BTreeMap::new();
    for &id in topo {
        for src in &mut incoming[id.idx()] {
            *src = kept[src.idx()];
        }
        let op = &graph.nodes[id.idx()].op;
        // Constants by bit pattern: `-0.0` is not `0.0`.
        let payload = match op {
            Op::Const { value } | Op::Gain { factor: value } => (value.to_bits(), ""),
            Op::Param { name } => (0, name.as_str()),
            Op::Input { idx } => (u64::from(*idx), ""),
            Op::Mem { .. } | Op::Delay { .. } | Op::Stage { .. } | Op::SampleClock { .. } | Op::Bar { .. } | Op::Pick { .. } => continue,
            _ => (0, ""),
        };
        // What merges has two inputs at most. The strings last: few keys get to them.
        let port = |i: usize| incoming[id.idx()].get(i).copied();
        kept[id.idx()] = *first.entry((port(0), port(1), payload, op.kind_tag())).or_insert(id);
    }
    // A `Mem` comes before its source in topo order.
    for src in incoming.iter_mut().flatten() {
        *src = kept[src.idx()];
    }
    kept
}

/// The delays whose sound takes a whole run or more to come out: an `@N`, or a
/// `delay` by the least it can be asked for, if its time is made of nothing but
/// constants, knobs with a range and what has bounds on them (`bounds` with every `bar` a
/// tempo edit can come from: the order of a run is settled here, for good). Any other time could be
/// a NaN, which reads as none; so one that comes round a loop, through a `Mem`, is
/// never trusted.
#[allow(clippy::indexing_slicing, reason = "node ids are in range (V01), and every list has an entry a node")]
fn long_delays(graph: &Graph, incoming: &[Vec<NodeId>], topo: &[NodeId], bounds: &[(f64, f64)], sr: f32) -> Vec<NodeId> {
    let mut sure = vec![false; incoming.len()];
    topo.iter().copied().filter(|id| {
        let (i, from) = (id.idx(), &incoming[id.idx()]);
        let op = &graph.nodes[i].op;
        sure[i] = !op.is_memory() && bounds[i].0 > -1e30 && bounds[i].1 < 1e30 && from.iter().all(|s| sure[s.idx()]);
        match op {
            Op::Delay { samples } => *samples as usize >= long(),
            Op::Stage { name } if name == "delay" && sure[from[1].idx()] => {
                whole(graph, from[1], sr).unwrap_or(Ring::nearest(bounds[from[1].idx()].0 as f32 * sr) as usize) >= long()
            }
            _ => false,
        }
    }).collect()
}

/// The samples a `delay` by the constant `time` comes to, if they are whole to the last
/// bit an `f32` has: 2 ms at 48 kHz is 96, and 96.00001 in `f32`. Between two
/// samples there is then nothing to work out.
fn whole(graph: &Graph, time: NodeId, sr: f32) -> Option<usize> {
    let Some(Op::Const { value }) = graph.node(time).map(|n| &n.op) else { return None };
    let d = *value as f32 * sr;
    let n = fugue_kernel::math::floor(d + 0.5);
    let fits = n >= 1.0 && n <= (fugue_stdlib::stages::DELAY_CAP - 2) as f32;
    (fits && (d - n).abs() <= n * f32::EPSILON).then_some(n as usize)
}

#[cfg(not(test))]
fn long() -> usize { RUN }
#[cfg(test)]
use block_loops::long;

/// What there is to come to along `edges` from node `from`, but for the `cut` ones.
#[allow(clippy::indexing_slicing, reason = "node ids are in range (V01), and both lists have an entry a node")]
fn reach(edges: &[Vec<NodeId>], cut: &[bool], from: usize) -> Vec<bool> {
    let (mut seen, mut stack) = (vec![false; edges.len()], vec![from]);
    while let Some(i) = stack.pop() {
        for to in edges[i].iter().map(|id| id.idx()) {
            if !cut[to] && !core::mem::replace(&mut seen[to], true) {
                stack.push(to);
            }
        }
    }
    seen
}

/// When `run` computes each node: its level, which `run` finishes before it starts the
/// next, and its turn within that. An odd level is the nodes on one-sample loops: those
/// that go round through no delay of a run or more (`late`), which is read before
/// what goes into it is computed. An even level is the rest. Each is the lowest of its
/// kind that is not below any the node reads from.
#[allow(clippy::indexing_slicing, reason = "node ids are in range (V01), and every list has an entry a node")]
fn order(graph: &Graph, incoming: &[Vec<NodeId>], topo: &[NodeId], late: &[NodeId]) -> Vec<(usize, usize)> {
    let mut cut = vec![false; incoming.len()];
    late.iter().for_each(|id| cut[id.idx()] = true);
    let mut readers = vec![Vec::new(); incoming.len()];
    for &id in topo {
        incoming[id.idx()].iter().for_each(|s| readers[s.idx()].push(id));
    }
    let mut order = vec![(0, 0); incoming.len()];
    for m in topo.iter().map(|id| id.idx()).filter(|&i| graph.nodes[i].op.is_memory()) {
        // One found on an earlier one's loop has that same loop.
        if order[m].0 == 0 {
            let (up, down) = (reach(incoming, &cut, m), reach(&readers, &cut, m));
            let on = up.iter().zip(&down).map(|(up, down)| up & down);
            order.iter_mut().zip(on).filter(|(_, on)| *on).for_each(|(o, _)| o.0 = 1);
        }
    }
    drop(readers);
    // One pass settles everything but what a loop hands back.
    let mut settled = false;
    while !settled {
        settled = true;
        for id in topo {
            let mem = graph.nodes[id.idx()].op.is_memory();
            for (port, s) in incoming[id.idx()].iter().enumerate() {
                let ((from, turn), to) = (order[s.idx()], &mut order[id.idx()]);
                let after = match (from ^ to.0) & 1 {
                    1 => (from + 1, 0),
                    _ if mem && from & 1 == 1 => (from, 0),
                    _ => (from, turn + 1),
                };
                if after > *to && !(port == 0 && cut[id.idx()]) {
                    *to = after;
                    settled = false;
                }
            }
        }
    }
    order
}

// ─────────────────────────────────────────────────────────────────────────────
// Per-node compute
// ─────────────────────────────────────────────────────────────────────────────

/// Step one node through `len` samples from sample `at` of the run, into its
/// lane `out`. `sources` are the lanes of its ports, `input` the interleaved
/// input frames and how many wide they are.
#[inline(always)]
#[allow(clippy::indexing_slicing, reason = "`check_arity` counted the ports, a source is computed first (`order`), a delay is masked to its buffer")]
fn compute_node(
    record: &mut NodeRecord,
    sources: &[usize],
    lanes: &[Lane],
    out: &mut Lane,
    (at, len): (usize, usize),
    input: (&[f32], usize),
    sr: f32,
) {
    let end = at + len;
    let out = &mut out[at..end];
    let port = |i: usize| &lanes[sources[i]][at..end];
    match record.kind {
        NodeKind::Input(idx) => {
            let (frames, arity) = input;
            for (v, frame) in out.iter_mut().zip(frames.get(at * arity..).unwrap_or_default().chunks_exact(arity.max(1))) {
                *v = frame.get(idx as usize).copied().unwrap_or(0.0);
            }
        }
        NodeKind::Const(_) | NodeKind::Param(_) | NodeKind::SampleClock(_) => {
            // Never in the topo loop (`Engine::topo`); silence, not a panic.
            out.fill(0.0)
        }
        NodeKind::Add => map2(out, port(0), port(1), |a, b| a + b),
        NodeKind::Sub => map2(out, port(0), port(1), |a, b| a - b),
        NodeKind::Mul => map2(out, port(0), port(1), |a, b| a * b),
        NodeKind::Div => map2(out, port(0), port(1), |a, b| a / b),
        NodeKind::Gain(c) => map(out, port(0), |a| (c as f32) * a),
        NodeKind::Sin => map(out, port(0), math::sin),
        NodeKind::Cos => map(out, port(0), math::cos),
        NodeKind::Tan => map(out, port(0), math::tan),
        NodeKind::Ln => map(out, port(0), math::ln),
        NodeKind::Sqrt => map(out, port(0), math::sqrt),
        NodeKind::Abs => map(out, port(0), f32::abs),
        NodeKind::Floor => map(out, port(0), math::floor),
        NodeKind::Pow => map2(out, port(0), port(1), math::pow),
        NodeKind::Gt => map2(out, port(0), port(1), |a, b| f32::from(a > b)),
        // `fugue_module::Op::Min` / `Max`: Faust's select on finite operands,
        // and a NaN operand yields the other.
        NodeKind::Min => map2(out, port(0), port(1), |a, b| if b < a || a.is_nan() { b } else { a }),
        NodeKind::Max => map2(out, port(0), port(1), |a, b| if a < b || a.is_nan() { b } else { a }),
        NodeKind::Pick => {
            let table = if let StageState::Table(table) = &record.state { &table[..] } else { &[] };
            let items = sources.get(1..).unwrap_or_default();
            for ((f, v), &i) in out.iter_mut().enumerate().zip(port(0)) {
                *v = match table {
                    [] => items.get(item(i, items.len())).map_or(0.0, |&l| lanes[l][at + f]),
                    _ => table.get(item(i, table.len())).copied().unwrap_or(0.0),
                };
            }
        }
        NodeKind::Bar(to) => {
            // The glide is in `f64` because goldens and oracles rest on it (N6, docs/PERFORMANCE.md).
            if let StageState::Bar { now } = &mut record.state {
                let rate = 1.0 / (BAR_GLIDE * f64::from(sr));
                for v in out {
                    if *now != to {
                        *now += (to - *now) * rate;
                        // A twenty-thousandth of a sample: there, to the bit.
                        if (to - *now).abs() < 1e-9 {
                            *now = to;
                        }
                    }
                    *v = *now as f32;
                }
            } else {
                out.fill(0.0)
            }
        }
        NodeKind::Mem => if let StageState::Mem { cell } = &mut record.state {
            map(out, port(0), |x| core::mem::replace(cell, x))
        },
        NodeKind::Delay(n) => if let Some(ring) = record.state.ring() {
            map(out, port(0), |x| {
                let y = ring.back(n);
                ring.write(x);
                ring.advance();
                y
            })
        },
        NodeKind::Read(whole) => if let Some(ring) = record.state.ring() {
            if let Some(n) = whole {
                debug_assert!(n >= len);
                out.iter_mut().enumerate().for_each(|(f, v)| *v = ring.ahead(f, n));
            } else {
                for ((f, v), t) in out.iter_mut().enumerate().zip(port(1)) {
                    debug_assert!(Ring::nearest(t * sr) as usize >= len, "{t} s in a run of {len}");
                    *v = ring.lagrange(f, t * sr);
                }
            }
        },
        NodeKind::Stage => {
            // A seed port was consumed at build; the stage ignores its lane.
            if let StageState::Boxed { inner, .. } = &mut record.state {
                inner.run(lanes, sources, at, out, sr);
            } else {
                out.fill(0.0)
            }
        }
    }
}

/// Which of `n` items the index `i` is ([`Op::Pick`]).
#[inline(always)]
fn item(i: f32, n: usize) -> usize {
    let (i, n) = (math::floor(i), n as f32);
    let i = if i >= 0.0 && i < n { i } else { i % n };
    // What is left of an infinity is a NaN, and a NaN is 0 as a whole number.
    (if i < 0.0 { i + n } else { i }) as usize
}

#[inline(always)]
fn map(out: &mut [f32], a: &[f32], mut f: impl FnMut(f32) -> f32) {
    for (v, &a) in out.iter_mut().zip(a) {
        *v = f(a);
    }
}

#[inline(always)]
fn map2(out: &mut [f32], a: &[f32], b: &[f32], f: impl Fn(f32, f32) -> f32) {
    for ((v, &a), &b) in out.iter_mut().zip(a).zip(b) {
        *v = f(a, b);
    }
}

#[cfg(test)]
mod block_loops;

#[cfg(test)]
mod validate_tests {
    use super::*;
    use fugue_module::Taper;

    fn real_spec(range: Option<(f64, f64)>) -> ParamSpec {
        ParamSpec {
            name: "p".into(),
            kind: ParamKind::Real,
            default: 0.0,
            range,
            smooth_seconds: None,
            taper: Taper::Linear,
        }
    }

    #[test]
    fn admit_rejects_non_finite() {
        // NaN slips past `v < min || v > max` (both false for NaN) and an
        // unranged param has no range check at all — either way a non-finite
        // value would poison the smoother forever, so both must be rejected.
        for spec in [real_spec(Some((0.0, 1.0))), real_spec(None)] {
            for bad in [f32::NAN, f32::INFINITY, f32::NEG_INFINITY] {
                assert!(matches!(
                    admit(&spec, bad),
                    Err(ParamError::NonFinite { .. })
                ));
            }
        }
        // A finite, in-range value still passes.
        assert!(admit(&real_spec(Some((0.0, 1.0))), 0.5).is_ok());
    }
}

#[cfg(test)]
mod merge_tests {
    use super::*;

    /// Repeated pure subexpressions, against the same `f32` sums written out
    /// by hand. The near-twins (`b + a`, `b - a`, a gain of another size)
    /// must each keep their own node.
    #[test]
    fn repeated_pure_nodes_merge_and_render_the_same_bits() {
        let src = "process main(in: (audio, audio)) {\n\
            \x20   a = in[0]\n\
            \x20   b = in[1]\n\
            \x20   k = param.lin(0.0, 1.0) 0.3\n\
            \x20   p = (a + b) * k - (a - b)\n\
            \x20   q = (a + b) * k - (b - a)\n\
            \x20   r = sin(a + b) + sin(b + a) * 0.1\n\
            \x20   out = (p + -a * 0.7, q + r)\n}\n\
            live -> main -> out";
        let patch = fugue_compiler::compile(src).unwrap().ir;
        let mut eng = Engine::build(&patch, 48_000.0).unwrap();

        // a+b, (a+b)*k, a-b, p's outer sub; b-a, q's; b+a, two sins, r's
        // `* 0.1` and add; -a, `* 0.7`, and the two output adds.
        let arithmetic = eng
            .topo
            .iter()
            .filter(|id| !matches!(eng.nodes[id.idx()].kind, NodeKind::Input(_)))
            .count();
        assert_eq!(arithmetic, 15, "one node per distinct operation");

        let mut rng = 1u32;
        let mut next = || {
            rng = rng.wrapping_mul(1_664_525).wrapping_add(1_013_904_223);
            rng as i32 as f32 / i32::MAX as f32
        };
        for n in 0..1000 {
            let (a, b, k) = (next(), next(), 0.3_f32);
            let p = (a + b) * k - (a - b);
            let q = (a + b) * k - (b - a);
            let r = math::sin(a + b) + math::sin(b + a) * 0.1;
            let want = [p + -a * 0.7, q + r];
            let mut got = [0.0; 2];
            eng.step(&[a, b], &mut got);
            assert_eq!(got.map(f32::to_bits), want.map(f32::to_bits), "sample {n}");
        }
    }

    /// `0.0 == -0.0`, but `1 / x` tells them apart: constants merge by bits.
    #[test]
    fn zero_and_minus_zero_stay_two_constants() {
        let mut patch = fugue_compiler::compile("process main { out = (0.25, 0.5) }\nmain -> out").unwrap().ir;
        for n in &mut patch.graph.nodes {
            if let Op::Const { value } = &mut n.op {
                *value = if *value == 0.25 { 0.0 } else { -0.0 };
            }
        }
        let mut out = [1.0; 2];
        Engine::build(&patch, 48_000.0).unwrap().step(&[], &mut out);
        assert_eq!(out.map(f32::to_bits), [0.0_f32, -0.0].map(f32::to_bits));
    }
}

#[cfg(test)]
mod loop_tests {
    #[test]
    fn a_stage_that_reads_more_than_it_is_wired_is_refused_at_build() {
        assert_eq!(super::stage_ports(3, 3), Ok(3));
        assert_eq!(super::stage_ports(0, 1), Ok(0), "a seed port is wired and not read");
        assert!(super::stage_ports(4, 3).is_err());
        assert!(super::stage_ports(super::stage::MAX_PORTS + 1, 64).is_err());
    }

    use super::*;

    /// A `Mem` on no loop (`a`), a loop that reads it (`b`), and a second loop
    /// after nodes on neither (`c`), against the same recurrences written out
    /// by hand: a run is a sample at a time only where it must be.
    #[test]
    fn loops_and_the_nodes_between_them_run_as_written() {
        let src = "process main(in: audio) {\n\
            \x20   feedback {\n\
            \x20       a = in * 0.5\n\
            \x20       b = a + b * 0.25\n\
            \x20   }\n\
            \x20   mid = b * b + in\n\
            \x20   feedback c = mid * 0.3 + c * 0.9\n\
            \x20   out = c - a\n}\n\
            live -> main -> out";
        let patch = fugue_compiler::compile(src).unwrap().ir;
        let mut rng = 1u32;
        let xs: Vec<f32> = (0..1000)
            .map(|_| {
                rng = rng.wrapping_mul(1_664_525).wrapping_add(1_013_904_223);
                rng as i32 as f32 / i32::MAX as f32
            })
            .collect();
        let (mut a, mut b, mut c) = (0.0_f32, 0.0_f32, 0.0_f32);
        let want: Vec<u32> = xs
            .iter()
            .map(|&x| {
                (a, b) = (x * 0.5, a + b * 0.25);
                c = (b * b + x) * 0.3 + c * 0.9;
                (c - a).to_bits()
            })
            .collect();
        for frames in [1000, 100, 1] {
            let mut eng = Engine::build(&patch, 48_000.0).unwrap();
            let (looped, free): (Vec<_>, Vec<_>) = eng.parts.iter().partition(|(_, mems)| !mems.is_empty());
            assert_eq!((looped.len(), free.len()), (2, 3), "{:?}", eng.parts);
            let mut got = vec![0.0; xs.len()];
            for (x, y) in xs.chunks(frames).zip(got.chunks_mut(frames)) {
                eng.step_block(x, y, x.len());
            }
            assert_eq!(got.iter().map(|y| y.to_bits()).collect::<Vec<_>>(), want, "blocks of {frames}");
        }
    }
}

#[cfg(test)]
mod hold_tests {
    use super::*;

    /// How long the delay in `body` is made, in samples.
    fn held(body: &str) -> usize {
        let patch = fugue_compiler::compile(&format!("tempo = 120bpm\nprocess main(in: audio) {{ {body} }}\nlive -> main -> out")).unwrap().ir;
        let mut eng = Engine::build(&patch, 48_000.0).unwrap();
        let rings: Vec<usize> = eng
            .nodes
            .iter_mut()
            .filter_map(|n| match &mut n.state {
                StageState::Boxed { inner, .. } => inner.rings().first().map(|r| r.reach() + 1),
                _ => None,
            })
            .collect();
        assert_eq!(rings.len(), 1, "{body}");
        rings[0]
    }

    #[test]
    fn a_buffer_is_as_long_as_its_time_can_get() {
        const FULL: usize = fugue_stdlib::stages::DELAY_CAP;
        for (body, samples) in [
            // 480 samples, and the taps past them: 512. 508 is the last that fits.
            ("out = in |> delay(10ms)", 512),
            ("out = in |> delay(508 / 48000 * 1s)", 512),
            ("out = in |> delay(509 / 48000 * 1s)", 1024),
            ("t = param.lin(1ms, 40ms) 2ms\n out = in |> delay(t)", 2048),
            ("t = param.lin(1ms, 40ms) 2ms\n out = in |> delay(t * 2 + 10ms - t)", 8192),
            ("t = param.lin(1ms, 40ms) 2ms\n out = in |> delay(t + 2ms * sine(3Hz))", 2048),
            ("out = in |> delay(clamp(in * 1s, 1ms, 20ms))", 1024),
            ("out = in |> delay(min(in * 1s, 20ms))", 1024),
            ("out = in |> delay(bar / 4)", 32_768),
            // `delay_mod` swings both ways by its depth.
            ("out = in |> delay_mod(20ms, 2ms, 1Hz)", 2048),
            ("out = in |> tape(0, 1s, 0s, 1, 0)", 65_536),
            ("out = fdn8(in, 1.0, 4kHz, 0.8)", 4096),
            ("room = param.lin(0.5, 2.0) 1.0\n out = fdn8(in, room, 4kHz, 0.8)", 8192),
            ("out = fdn8(in, in, 4kHz, 0.8)", 32_768),
            // What nothing bounds takes the most there is.
            ("out = in |> delay(in * 1s)", FULL),
            ("feedback y = in + (in |> delay(y * 1s)) * 0.5\n out = y", FULL),
            ("t = param.lin(0ms, 1s) 1ms\n out = in |> delay(t * 3)", FULL),
        ] {
            assert_eq!(held(body), samples, "{body}");
        }
    }
}
