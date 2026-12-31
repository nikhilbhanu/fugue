//! What an engine takes in memory, counted from the module before its buffers
//! are allocated (docs/DESIGN.md §21).
//!
//! The count is of what [`crate::arrangement::build_arrangement`] asks the
//! allocator for at its peak. `host/native/tests/footprint.rs` holds it to the
//! bytes a counting allocator sees, on every example. An allocator's own
//! rounding and gaps come on top.

use alloc::{string::String, vec::Vec};
use fugue_module::module::{PatternExpr, RouteSource, RouteTarget, ScheduleNode};
use fugue_module::{Graph, Module, Node, NodeId, Op, ParamKind, ParamSpec, SAMPLE_RATE};
use fugue_pattern::{EVENT_INLINE_CAP, Event};
use fugue_stdlib::{registry, stages};
use fugue_tonal::Chord;

use crate::arrangement::{Host, KnobInfo, ParamMod, ParamTarget, RouteInfo, STEPS_KEPT, SpanEntry, VoiceSlot, knob_routes, longest_query, masks, voice_graphs};
use crate::pattern_build::event_bound;
use crate::poly::Slot;
use crate::{BuildError, Engine, Lane, NodeRecord, ParamSlot, Wiring, wire};

/// The sizes of the engine's records, which go by the width of a pointer.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Sizes {
    word: usize,
    engine: usize,
    /// One node, in the engine and in the graph kept for a hot swap.
    record: usize,
    node: usize,
    /// One param, in each engine and in the manifest they share.
    slot: usize,
    spec: usize,
    /// A process, one note it can hold, its knob, a route, a pattern that writes
    /// a knob, and a knob that is written.
    voice: usize,
    held: usize,
    knob: usize,
    route: usize,
    write: usize,
    driven: usize,
    /// A step of a pattern, or a transform on it, at most: a guess that the
    /// examples bear out, not a record.
    step: usize,
    /// A node while its engine is built.
    wiring: usize,
    /// Whether the engine is one that can hand its sound on (the `hot-swap`
    /// feature), for which it keeps a copy of its graphs.
    pub hot_swap: bool,
}

impl Sizes {
    /// This machine's.
    pub const HERE: Sizes = Sizes {
        word: size_of::<usize>(),
        engine: size_of::<Engine>(),
        record: size_of::<NodeRecord>(),
        node: size_of::<Node>(),
        slot: size_of::<ParamSlot>(),
        spec: size_of::<ParamSpec>(),
        voice: size_of::<VoiceSlot>() + 40 * size_of::<usize>(),
        held: size_of::<Slot>(),
        knob: size_of::<KnobInfo>() + size_of::<u64>() + 16,
        route: size_of::<RouteInfo>() + 16 * size_of::<usize>(),
        write: size_of::<ParamMod>(),
        driven: size_of::<ParamTarget>() + 16 * size_of::<usize>(),
        step: 2 * size_of::<&str>() + 32,
        wiring: size_of::<[usize; 8]>() + 24,
        hot_swap: cfg!(feature = "hot-swap"),
    };
    /// A 32-bit machine's, to count for one on another; a 32-bit build with
    /// `hot-swap` checks them below, but for `word`, `step` and `wiring`.
    pub const WORD_32: Sizes = Sizes {
        word: 4, engine: 160, record: 40, node: 40, slot: 20, spec: 80, voice: 4040,
        held: 72, knob: 144, route: 96, write: 1864, driven: 240, step: 48, wiring: 56, hot_swap: true,
    };
}

#[cfg(all(target_pointer_width = "32", feature = "hot-swap"))]
const _: () = {
    let (a, b) = (Sizes::HERE, Sizes::WORD_32);
    assert!(a.engine == b.engine && a.record == b.record && a.node == b.node && a.slot == b.slot && a.spec == b.spec);
    assert!(a.voice == b.voice && a.held == b.held && a.knob == b.knob && a.route == b.route && a.write == b.write && a.driven == b.driven);
};

/// The sizes of a module's records on a 32-bit machine, to count for one on another what a patch takes
/// once it is read (`fugue_host::fits`). A 32-bit build checks them.
pub mod records {
    pub const MODULE: usize = 132;
    pub const NODE: usize = 40;
    pub const EDGE: usize = 12;
    pub const PARAM: usize = 80;
    pub const PROCESS: usize = 76;
    pub const KNOB: usize = 20;
    pub const PATTERN: usize = 56;
    /// A pattern in a pattern.
    pub const CHILD: usize = 40;
    pub const ROUTE: usize = 112;
    pub const SIGNAL: usize = 76;
}

#[cfg(target_pointer_width = "32")]
const _: () = {
    use fugue_module::module::{ExportedKnob, ExportedProcess, PatternDef, ScheduleBinding, SignalDef};
    assert!(size_of::<Module>() == records::MODULE && size_of::<Node>() == records::NODE && size_of::<fugue_module::Edge>() == records::EDGE);
    assert!(size_of::<ParamSpec>() == records::PARAM && size_of::<ExportedProcess>() == records::PROCESS && size_of::<ExportedKnob>() == records::KNOB);
    assert!(size_of::<PatternDef>() == records::PATTERN && size_of::<PatternExpr>() == records::CHILD);
    assert!(size_of::<ScheduleBinding>() == records::ROUTE && size_of::<SignalDef>() == records::SIGNAL);
};

/// What one part of a patch takes.
#[derive(Debug, Clone, PartialEq)]
pub struct Cost {
    /// The process, or `None` for what they share.
    pub voice: Option<String>,
    /// A stage with a buffer, by name, or what else there is.
    pub what: &'static str,
    pub bytes: usize,
    /// The longest single block in it: all are as long in a stage's buffers. 0 if there are only short ones.
    pub block: usize,
}

impl Cost {
    fn is_buffer(&self) -> bool {
        self.what == "@" || registry::lookup(self.what).is_some()
    }

    /// How many blocks are as long as [`Self::block`], as far as is known.
    fn blocks(&self) -> usize {
        if self.is_buffer() { self.bytes / self.block.max(1) } else { usize::from(self.block > 0) }
    }
}

impl core::fmt::Display for Cost {
    fn fmt(&self, f: &mut core::fmt::Formatter<'_>) -> core::fmt::Result {
        f.write_str(self.what)?;
        if let Some(voice) = &self.voice {
            write!(f, " in `{voice}`")?;
        }
        match self.blocks() {
            0 | 1 => write!(f, " ({} bytes)", self.bytes),
            n => write!(f, " ({n} blocks of {} bytes)", self.block),
        }
    }
}

/// The most it takes to verify `module`, to cut it into its processes' graphs and to
/// count: what is asked for before anything is known of it. A fit to the examples,
/// which `host/native/tests/alloc_fails.rs` holds, with an allocator's upkeep in it.
pub(crate) fn looking(module: &Module, at: &Sizes) -> Cost {
    let signals = module.schedule.iter().flat_map(|s| &s.signals).map(|s| &s.patch);
    let patches = [&module.signal].into_iter().chain(signals);
    let bytes = patches.map(|p| p.graph.nodes.len() * (at.node + at.wiring + 76) + p.graph.edges.len() * 56 + p.params.params.len() * 32);
    let bytes = 6144 + module.exports.processes.len() * 256 + bytes.sum::<usize>();
    Cost { voice: None, what: "the graph, to look at it", bytes, block: bytes }
}

/// An allocator's own upkeep, which [`count`] leaves out: some bytes a block, which add up where the
/// blocks are small. It is taken to be 1 KB and an eighth of what is not a stage's buffer.
pub fn upkeep(costs: &[Cost]) -> usize {
    1024 + small(costs) / 8
}

/// What to have free beside [`count`]'s sum: the upkeep, and the holes that the graphs leave as
/// they go, which are too short for a long buffer built later: 1 KB and a third of what is not a
/// stage's buffer. With less, an example can pass the question and then run out in an allocation that
/// cannot be refused. `what_is_asked_for_is_enough` in `host/native/tests/alloc_fails.rs` holds that every
/// example and library item takes no more than was asked for, its upkeep with it; it does not see the holes.
fn spare(costs: &[Cost]) -> usize {
    1024 + small(costs) / 3
}

/// What is not a stage's buffer.
fn small(costs: &[Cost]) -> usize {
    let small = costs.iter().filter(|c| !c.is_buffer());
    small.fold(0, |sum, c| sum.saturating_add(c.bytes))
}

/// What `module` takes on a host like `host` with records of `sizes`. Their sum
/// is what [`Host::memory`] is held to.
pub fn footprint(module: &Module, host: Host, sizes: &Sizes) -> Result<Vec<Cost>, BuildError> {
    crate::verify(module)?;
    count(module, &voice_graphs(module, host.sample_rate)?, host, sizes)
}

/// What the graphs and their wirings hold as the build asks for the rest, with an allocator's upkeep.
#[allow(clippy::ptr_arg, reason = "a list that was pushed to has more room than it has items")]
pub(crate) fn held(graphs: &Vec<(Graph, Wiring)>) -> usize {
    let block = |bytes: usize| if bytes == 0 { 0 } else { bytes.next_multiple_of(16) + 16 };
    fn room<T>(list: &Vec<T>) -> usize {
        list.capacity() * size_of::<T>()
    }
    let one = |(g, w): &(Graph, Wiring)| {
        let names = g.nodes.iter().map(|n| if let Op::Stage { name } | Op::Param { name } = &n.op { block(name.capacity()) } else { 0 });
        let ports = w.incoming.iter().map(|from| block(room(from)));
        let lists = [
            room(&g.nodes), room(&g.edges), room(&g.inputs), room(&g.outputs),
            room(&w.incoming), room(&w.topo), room(&w.kept), room(&w.bounds), room(&w.order), room(&w.late),
            #[cfg(feature = "hot-swap")]
            room(&w.by_identity),
        ];
        names.chain(ports).chain(lists.map(block)).sum::<usize>()
    };
    block(room(graphs)) + graphs.iter().map(one).sum::<usize>()
}

/// What an allocator has to have free beside `module` for [`footprint`]'s `costs` to be
/// built. The build asks for it, less the graphs it holds by then, in one piece, and is refused with less.
pub fn peak(module: &Module, costs: &[Cost], sizes: &Sizes) -> usize {
    costs.iter().fold(spare(costs), |sum, c| sum.saturating_add(c.bytes)).max(looking(module, sizes).bytes)
}

/// What a build has to have in one piece at the longest: a buffer, a list, or the room to look at the module.
pub fn longest_block(module: &Module, costs: &[Cost], sizes: &Sizes) -> Cost {
    let look = looking(module, sizes);
    costs.iter().max_by_key(|c| c.block).filter(|c| c.block > look.block).cloned().unwrap_or(look)
}

pub(crate) fn count(module: &Module, graphs: &[(Graph, Wiring)], host: Host, at: &Sizes) -> Result<Vec<Cost>, BuildError> {
    let specs = &module.signal.params.params;
    let text = |s: &ParamSpec| s.name.len() + if let ParamKind::Quantity { unit } = &s.kind { unit.len() } else { 0 };
    let manifest = specs.iter().map(|s| at.spec + text(s)).sum::<usize>();
    let bindings = || module.schedule.iter().flat_map(|s| &s.bindings).map(|b| &b.node);

    // What a query is read into; up to so many events are in the record itself.
    let events = |bound: usize| if bound > EVENT_INLINE_CAP { bound * size_of::<Event<f32>>() } else { 0 };
    let longest = longest_query(module, host);
    let patterns = module.patterns.iter().map(|p| {
        let bound = event_bound(&p.expr, longest);
        events(bound) + bound.saturating_sub(STEPS_KEPT) * size_of::<SpanEntry>() + pattern(&p.expr, at)
    });
    let patterns: Vec<usize> = patterns.collect();

    let mut costs = Vec::new();
    // A graph's wiring goes when its engines are built, and so does the graph if
    // there is no swap to keep it for. What is built after it takes that room: here,
    // the voice's patterns and lists of steps, and the engines of the next.
    let (mut building, mut score, mut last) = (0_usize, 0, 0);
    let wiring_of = |graph: &Graph| graph.nodes.len() * at.wiring + graph.edges.len() * size_of::<(u32, NodeId)>();
    for (i, (proc, (graph, wiring))) in module.exports.processes.iter().zip(graphs).enumerate() {
        let pool = proc.voices.max(1) as usize;
        let first = costs.len();
        let copy = graph_costs(graph, wiring, specs, host.sample_rate, pool, at, &mut |what, bytes, block| {
            costs.push(Cost { voice: Some(proc.name.clone()), what, bytes, block })
        });
        building = wiring_of(graph) + if at.hot_swap { 0 } else { copy } + costs.iter().skip(first).fold(building, |left, c| left.saturating_sub(c.bytes));
        let steps = pool * at.held + STEPS_KEPT * (size_of::<SpanEntry>() + 8);
        let played = bindings().filter_map(|ScheduleNode::Route { source, target }| match (source, target) {
            (RouteSource::Pattern { pattern }, RouteTarget::Voice { process, .. } | RouteTarget::Param { process, .. })
                if process.0.local.0 as usize == i => patterns.get(pattern.0.0 as usize),
            _ => None,
        });
        building = building.saturating_sub(steps + played.sum::<usize>());
        // The tap has a line for each voice, knob and route, and is built last.
        let knobs = proc.knobs.len() * at.knob + proc.knobs.iter().map(|k| 2 * k.param.len()).sum::<usize>();
        score += at.voice + steps + 2 * proc.name.len();
        last += knobs;
    }
    // The knobs' patterns are built next, and then the signals, whose graphs all wait for the last.
    let writes = knob_routes(module, false) * (at.write + STEPS_KEPT * size_of::<SpanEntry>());
    let block = host.block.max(1).saturating_mul(size_of::<f32>());
    let mut waiting = size_of_val(graphs);
    building = building.saturating_sub(writes);
    score += writes + (knob_routes(module, false) + knob_routes(module, true)) * at.driven;
    for s in module.schedule.iter().flat_map(|s| &s.signals) {
        let (graph, specs) = (&s.patch.graph, &s.patch.params.params);
        let first = costs.len();
        let copy = graph_costs(graph, &wire(graph, specs, host.sample_rate)?, specs, host.sample_rate, 1, at, &mut |what, bytes, block| {
            costs.push(Cost { voice: None, what, bytes, block })
        });
        building = costs.iter().skip(first).fold(building, |left, c| left.saturating_sub(c.bytes)).saturating_sub(block);
        waiting += wiring_of(graph) + copy + 2 * size_of::<(Graph, Wiring)>();
    }

    score += patterns.iter().sum::<usize>();
    let widest = masks(module).map(|m| event_bound(m, longest)).max().unwrap_or(0);
    score += events(widest) + widest.max(1) * size_of::<(u64, u64, f32)>();

    // A voice others read is kept for the block, and so is a signal route.
    let mut lanes = graphs.iter().map(|(g, _)| g.inputs.len()).max().unwrap_or(0);
    let port = lanes;
    let mut kept = Vec::new();
    for ScheduleNode::Route { source, target } in bindings() {
        last += at.route;
        match (source, target) {
            (RouteSource::Signal { .. }, _) => lanes += 1,
            (RouteSource::Process { process, .. }, RouteTarget::Input { .. }) => kept.push(process.0.local.0 as usize),
            _ => {}
        }
    }
    kept.sort_unstable();
    kept.dedup();
    lanes += kept.iter().filter_map(|&v| graphs.get(v)).map(|(g, _)| g.outputs.len()).sum::<usize>();

    let blocks = lanes.saturating_mul(block);
    let signals = knob_routes(module, true).saturating_mul(block);
    let building = (building + waiting).saturating_sub(blocks.saturating_sub(signals).saturating_add(last));
    score += 96 * at.word + crate::arrangement::keys::BYTES;
    let mut shared = |what, bytes, block| costs.push(Cost { voice: None, what, bytes, block });
    shared("knobs", manifest, specs.len() * at.spec);
    // The list of the processes, or that of the patterns that write a knob.
    shared("score", score + last, (graphs.len() * at.voice).max(knob_routes(module, false) * at.write));
    shared("blocks", blocks, blocks.min(block.saturating_mul(port.max(2))));
    shared("building", building, 0);
    Ok(costs)
}

/// What the engines of one process that is played compute, for an estimate of the time that takes.
pub struct Work {
    /// The process, or `None` for a signal that turns a knob.
    pub voice: Option<String>,
    pub pool: usize,
    pub graph: Graph,
    pub steps: Vec<Step>,
}

/// One node of [`Work::graph`], in the order the engine computes them. A node
/// that is merged into its twin is not one.
pub struct Step {
    pub id: NodeId,
    /// What each port reads, after merging.
    pub from: Vec<NodeId>,
    /// On a one-sample loop, where the engine goes a sample at a time.
    pub on_loop: bool,
    /// A `delay` by whole samples, which costs what `@N` does.
    pub whole: bool,
    /// Whether its first port may be past a turn, 9π/4 either way: from there `sin`, `cos` and
    /// `tan` have an angle to bring back, and take the longer for it.
    pub far: bool,
}

#[allow(clippy::indexing_slicing, reason = "a wiring has an entry a node, and `verify` found every id in range")]
pub fn work(module: &Module) -> Result<Vec<Work>, BuildError> {
    crate::verify(module)?;
    let one = |voice, pool, specs: &[ParamSpec], graph: Graph, mut wiring: Wiring| {
        let bounds = crate::bounds(&graph, specs, &wiring.incoming, &wiring.topo, true, false);
        let steps = wiring.topo.iter().filter(|id| wiring.kept[id.idx()] == **id).map(|&id| Step {
            id,
            whole: matches!(&graph.nodes[id.idx()].op, Op::Stage { name } if name == "delay")
                && crate::whole(&graph, wiring.incoming[id.idx()][1], SAMPLE_RATE as f32).is_some(),
            far: wiring.incoming[id.idx()].first().is_some_and(|f| bounds[f.idx()].0 < -7.06 || bounds[f.idx()].1 > 7.06),
            from: core::mem::take(&mut wiring.incoming[id.idx()]),
            on_loop: wiring.order[id.idx()].0 % 2 == 1,
        });
        Work { voice, pool, steps: steps.collect(), graph }
    };
    let mut all = Vec::new();
    let processes = &module.exports.processes;
    for (p, (graph, wiring)) in processes.iter().zip(voice_graphs(module, SAMPLE_RATE as f32)?).filter(|(p, _)| !p.unheard) {
        all.push(one(Some(p.name.clone()), p.voices.max(1) as usize, &module.signal.params.params, graph, wiring));
    }
    // A signal turns a knob of one process, and stands still with it.
    for (sched, node) in module.schedule.iter().flat_map(|s| s.bindings.iter().map(move |b| (s, &b.node))) {
        let ScheduleNode::Route { source: RouteSource::Signal { signal }, target: RouteTarget::Param { process, .. } } = node else { continue };
        if !processes[process.0.local.0 as usize].unheard {
            let s = &sched.signals[signal.0.0 as usize].patch;
            all.push(one(None, 1, &s.params.params, s.graph.clone(), wire(&s.graph, &s.params.params, SAMPLE_RATE as f32)?));
        }
    }
    Ok(all)
}

/// What a pattern is once it is built: a function a step, and what holds them.
fn pattern(expr: &PatternExpr, at: &Sizes) -> usize {
    // A table of the chords, whose names are four letters or so.
    let chords = |quote: &PatternExpr| if let PatternExpr::Mini { source, .. } = quote { source.len().div_ceil(4) * size_of::<Chord>() } else { 0 };
    let own = match expr {
        // Each word, and each sign that groups or repeats. Not the blanks: scores are lined up.
        PatternExpr::Mini { source, .. } => {
            let signs = source.matches(['[', '<', '*', '?', ',']).count() + source.matches(['[', '<']).count();
            (1 + source.split_whitespace().count() + signs).saturating_sub(source.matches('_').count()) * at.step
        }
        PatternExpr::Every { .. } => 3 * at.step,
        PatternExpr::SwingBy { .. } => 7 * at.step,
        // Two filters and a stack for each slot.
        PatternExpr::Chunk { n, .. } => 5 * at.step * usize::try_from(*n).unwrap_or(0),
        PatternExpr::Voicing { child } => chords(child),
        // The tap reads the chords once more, for their names.
        PatternExpr::ChordTone { child, .. } => 5 * chords(child) + pattern(child, at),
        _ => at.step,
    };
    own + expr.children().into_iter().map(|c| pattern(c, at)).sum::<usize>()
}

/// One graph's engines, `pool` of them. Returns the size of the graph, which
/// an engine that can be swapped keeps.
#[allow(clippy::indexing_slicing, reason = "a wiring has an entry a node, and `wire` found each node fed on as many ports as it has")]
fn graph_costs(
    graph: &Graph,
    wiring: &Wiring,
    specs: &[ParamSpec],
    sr: f32,
    pool: usize,
    at: &Sizes,
    cost: &mut impl FnMut(&'static str, usize, usize),
) -> usize {
    let lanes = wiring.topo.iter().filter(|id| wiring.kept[id.idx()] == **id).count();
    let mut each = at.engine + specs.len() * at.slot + lanes * size_of::<Lane>() + graph.outputs.len() * at.word
        + size_of_val(&graph.inputs[..]) + wiring.late.len() * 2 * at.word;
    // The nodes that are not computed in their turn are in lists of their own, and the parts of
    // a run in another: pushed to, so each has room for 4 at least and then for twice as many.
    let list = |n: usize, words: usize| if n == 0 { 0 } else { n.max(4).next_power_of_two() * words * at.word };
    let (mut params, mut mems, mut clocks) = (0, 0, 0);
    let mut parts: Vec<usize> = wiring.order.iter().map(|o| o.0).collect();
    parts.sort_unstable();
    parts.dedup();
    each += list(parts.len(), 4);
    let mut copy = size_of_val(&graph.edges[..]) + 2 * size_of_val(&graph.inputs[..]) + size_of_val(&graph.outputs[..]);
    for (n, from) in graph.nodes.iter().zip(&wiring.incoming) {
        each += at.record + size_of_val(&n.id);
        copy += at.node + size_of_val(&(n.identity, n.id));
        let mut buffer = |what, samples: usize, lines: usize| {
            if samples > 0 {
                let bytes = samples.saturating_mul(size_of::<f32>());
                cost(what, bytes.saturating_mul(pool), bytes / lines);
            }
        };
        match &n.op {
            Op::Stage { name } => {
                let hold = stages::hold(name, sr, |port| wiring.bounds[from[port].idx()]);
                copy += name.len();
                if let Some(meta) = registry::lookup(name) {
                    each += meta.size;
                    // `hold` is the length of a line, and `fdn8` has eight. A buffer of a fixed length has none.
                    let samples = stages::samples(name, hold);
                    buffer(meta.name, samples, samples.checked_div(hold).unwrap_or(1));
                }
            }
            Op::Delay { samples } => {
                let samples = usize::try_from(*samples).unwrap_or(usize::MAX);
                buffer("@", samples.max(1).checked_next_power_of_two().unwrap_or(usize::MAX), 1);
            }
            Op::Param { name } => copy += name.len(),
            _ => {}
        }
        // What the engine computes in its turn has a list of its sources.
        match &n.op {
            Op::Const { .. } => {}
            _ if wiring.kept[n.id.idx()] != n.id => {}
            Op::Param { .. } => params += 1,
            Op::SampleClock { .. } => clocks += 1,
            Op::Mem { .. } if wiring.order[n.id.idx()].0 % 2 == 1 => mems += 1,
            _ => each += (3 + from.len()) * at.word,
        }
    }
    each += list(params, 2) + list(mems, 3) + list(clocks, 2);
    cost("nodes", each * pool + if at.hot_swap { copy } else { 0 }, graph.nodes.len() * at.record.max(at.node));
    copy
}
