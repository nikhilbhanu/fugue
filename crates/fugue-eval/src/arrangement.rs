//! Multi-voice arrangement engine.
//!
//! Wraps N `Engine` instances + a transport (BPM + sample rate) + per-voice
//! drive patterns. Each `step_block` call:
//!
//! 1. Computes the cycle range covered by this block (`[t, t+block_size·sr_to_cycle)`).
//! 2. Queries each binding's pattern for events landing in that range and
//!    resolves them to sample positions (docs/DESIGN.md §13).
//! 3. Per voice, walks the block in runs of samples: a run ends where a note,
//!    gate or trig lands, so each is written on the sample it belongs to, and a
//!    modulated param or a mask is written sample by sample into the run.
//! 4. Applies each voice's fader (with mute/solo) to all it sends, and to each
//!    send the gain, mask and pan written on it, into other voices and into the
//!    output buffer, writing per-voice + master level
//!    meters as a byproduct.
//!
//! The transport ticks forward by the block size each call.
//!
//! ## Fresh start or hot swap
//!
//! [`build_arrangement_from_module`] is a cold start: transport at 0, every
//! param at its declared default, every fader at unity, fresh DSP state.
//! Nothing carries unless the caller asks. A hot swap (an edit to the
//! playing source) asks for each kind of carry explicitly, on the successor:
//! [`ArrangementEngine::restore_transport`],
//! [`ArrangementEngine::restore_voice_mix`] (gain / mute / solo, by voice
//! name), then [`ArrangementEngine::plan_migration`] outside the audio callback and
//! [`ArrangementEngine::apply_migration`] in it (DSP state and knob values).
//! All of it is keyed by name, so carrying it into an unrelated patch
//! (switching songs) lands one song's knob values on the other's same-named
//! params: a song switch is a cold start and calls none of these.

use alloc::{string::String, vec::Vec};
use alloc::sync::Arc;

use fugue_module::{EdgesBy, Graph, Node, NodeId, ParamError, ParamSpec, Patch, PatternExpr, Taper};
use fugue_kernel::math;
use fugue_pattern::combinators::is_onset;
use fugue_pattern::{Cycle, EventBuf, Pattern, Span, State};
use crate::poly::TRANSPORT_END;

use crate::footprint::{Sizes, count, held, looking, peak};
use crate::mem::{Full, filled, has_room, list, push, reserve};
use crate::pace::{PART, Pace, at_once};
use crate::{BuildError, Engine, Lane, RUN, Wiring};

pub(crate) mod keys;
#[cfg(feature = "hot-swap")]
mod migration;
#[cfg(feature = "hot-swap")]
mod prepared;
mod tap;
pub use keys::{DUE, HELD, along};
#[cfg(feature = "hot-swap")]
pub use migration::Migration;
#[cfg(feature = "hot-swap")]
pub use prepared::{build_prepared, prepare};
pub use tap::{KnobInfo, Manifest, RouteInfo, RouteKind, StepEvent, VoiceInfo};

/// One voice in an arrangement: an Engine plus the param name the
/// scheduler drives (e.g. `kick.gate`) and the parsed pattern.
pub(crate) struct VoiceSlot {
    pub name: String,
    /// The library item it is (`drums.kick`), if it is one.
    #[cfg(feature = "hot-swap")]
    pub item: Option<String>,
    /// The DSP engine(s). One for a monophonic voice; `N` clones for
    /// `voices N` polyphony (docs/DESIGN.md §3.4),
    /// index-aligned with `poly`'s pool. `engines[0]` is authoritative for
    /// arity / param-manifest queries (all clones share one manifest).
    pub engines: Vec<Engine>,
    /// The pool and this block's notes. A mono voice is a pool of one
    /// (docs/DESIGN.md §13 Decision 1).
    pub poly: Option<PolyRuntime>,
    /// Resolved index of the `{proc}.gate` param — resolved straight from the
    /// manifest (`Some` iff the process declares a `gate` port), so an undriven
    /// gated voice is still armable for live MIDI. `step_block` writes the
    /// span-containment gate here via `Engine::set_param_by_idx` when `Some`.
    pub gate_param_idx: Option<usize>,
    /// Resolved `{proc}.note` Hz param index, when the process declares a `note`
    /// event port. The slot loop latches each onset's pitch into this param on
    /// the allocated slot's engine (docs/DESIGN.md §13 P2).
    pub note_param_idx: Option<usize>,
    /// Resolved `{proc}.trig` Bool-impulse param index for a three-wire voice,
    /// else `None`. When `Some`, the slot loop writes a
    /// one-frame impulse here — at each span onset (bare drive) or at each
    /// `trig_sched` onset (a `-> voice.trig` route) — so the envelope
    /// re-articulates off the impulse, not a gate notch.
    pub trig_param_idx: Option<usize>,
    /// Resolved `{proc}.vel` param index, 0 to 1: how hard the voice was struck.
    /// A strike writes it to the struck slot's engine, on its own sample, and
    /// nothing else does, so a note that rings keeps what it was struck with.
    pub vel_param_idx: Option<usize>,
    /// Separate trigger pattern for a `"…" -> voice.trig` route (slide, §13 Decision 3):
    /// its onsets drive `{proc}.trig` independently of the note spans. `None` ⇒
    /// the bare-drive fan-out — the trig fires on each span onset instead
    /// (docs/DESIGN.md §13 P2). A trig route forces the voice mono
    /// (`-> voice.trig` on `voices N` is a compile error, Decision 3).
    pub trig_pattern: Option<Arc<dyn Pattern<f32>>>,
    /// The voice's **one** drive pattern in value mode (docs/DESIGN.md §13
    /// Decision 5, one query per block): note names / Hz when the voice
    /// has a `note` port, else unit triggers. Queried once per block; its onsets
    /// resolve to the slot `sched` (timing + per-slot pitch). `None` for an
    /// undriven voice (drone / FX bus / event-port-but-no-drive), whose pool
    /// carries no pattern spans.
    pub value_pattern: Option<Arc<dyn Pattern<f32>>>,
    /// The voice's lowered subgraph — the *dense-renumbered* `Graph` actually
    /// handed to every `engines[i]` (so its `NodeId`s index those engines).
    /// Retained solely so hot-swap can diff old-by-name against new-by-name
    /// (`SwapPlan::diff`) and migrate matched DSP state across an edit — see
    /// `plan_migration` / docs/DESIGN.md "Hot-swap DSP state migration". Off the
    /// audio thread; never read by `step_block`.
    #[cfg(feature = "hot-swap")]
    pub graph: crate::swap::Sorted,
}

/// One poly onset resolved to sample space once in the block prologue (§13 P3), so
/// the frame loop is an integer `onset_n == n` compare, not a per-frame rounding
/// search. `onset_cy`/`off_cy` keep the cycle endpoints the allocator/guard need.
#[derive(Clone, Copy)]
pub(crate) struct SpanEntry {
    onset_n: u64,
    off_n: u64,
    note: f32,
    onset_cy: f64,
    off_cy: f64,
}

/// The fewest steps a scheduler's lists are made for.
pub(crate) const STEPS_KEPT: usize = 16;

/// The runtime state of one polyphonic voice (docs/DESIGN.md §3.4): the
/// pre-allocated pool and this block's notes.
pub(crate) struct PolyRuntime {
    pub pool: crate::poly::VoicePool,
    /// This block's onsets, resolved to sample space in the prologue (§13 P3);
    /// `clear()` + push per block. Reserved at build to the drive's event
    /// bound (N4).
    sched: Vec<SpanEntry>,
    /// This block's `-> voice.trig` route onsets, resolved to sample space in
    /// the prologue (docs/DESIGN.md §13 P2, P3). Empty unless the voice has a
    /// `trig_pattern`; the frame loop fires `{proc}.trig` where `n` is a member.
    /// Same clear+push as `sched`, reserved to the trig's event bound (N4).
    trig_sched: Vec<u64>,
    /// Persistent per-voice query buffer for the drive pattern `q` (docs/DESIGN.md
    /// §13, Consumption): `.clear()` + `query_into` per block. Reserved at build
    /// to the drive tree's `event_bound`; never grows on the audio thread (N4).
    q_events: EventBuf<f32>,
    /// Persistent query buffer for a `-> voice.trig` route pattern — same
    /// clear + `query_into` + build-reserve discipline as `q_events`.
    trig_events: EventBuf<f32>,
    /// How far each channel's keys are bent, in semitones.
    bends: [f32; 16],
    /// Where the last key was let go, in cycles: the pattern was silent up to there.
    lifted: f64,
}

/// Transport position captured at one moment. Used by hot-swap to keep the
/// cycle continuous across a rebuild — without it, every edit would reset
/// `sample_n` to 0 and re-trigger every voice from beat 1. No RNG state is
/// carried: randomness is cycle-stable (§4), keyed by time (which `sample_n`
/// already tracks), so determinism survives the rebuild for free.
///
/// `cycle_per_sample` rides along so `restore_transport` can detect a tempo
/// edit: the *musical* position (`sample_n · cycle_per_sample`) is what must
/// survive the swap, not the raw sample count — see `restore_transport`.
#[derive(Debug, Clone, Copy)]
pub struct TransportSnapshot {
    pub sample_n: u64,
    pub cycle_per_sample: f64,
}

/// Per-voice mixer settings — gain, mute, solo. Set between blocks, on the
/// audio thread too, and read there by `step_block`. `Copy`
/// because all three fields are POD; the snapshot/restore path carries
/// these across hot-swap by voice name.
#[derive(Debug, Clone, Copy)]
pub struct VoiceMix {
    pub gain: f32,
    pub mute: bool,
    pub solo: bool,
}

impl Default for VoiceMix {
    fn default() -> Self {
        Self {
            gain: 1.0,
            mute: false,
            solo: false,
        }
    }
}

impl VoiceMix {
    /// The gain of all the voice sends.
    fn fader(&self) -> f32 {
        if self.mute { 0.0 } else { self.gain }
    }
}

impl VoiceSlot {
    /// The first engine of the pool: its arity and params are those of all.
    #[allow(clippy::indexing_slicing, reason = "`assemble` builds one at least, and nothing but `drop_some` is called once it has taken one")]
    fn engine(&self) -> &Engine {
        &self.engines[0]
    }
}

// Equal-power pan law — the single source of truth lives in
// [`fugue_stdlib::mix::equal_power_pan`], shared with the compile-time const-fold
// in `fugue_compiler::lower` so the curve can't drift between the lowerer and this route
// mixer. Positions a mono point source (−1 → hard left, +1 → hard right) with
// `gL² + gR² = 1` at every position, dipping the centre by 3 dB.
use fugue_stdlib::mix::equal_power_pan;

/// Linear L/R balance for an *already-stereo* voice: position `p ∈ [-1, 1]` →
/// `(left, right)` channel gains. −1 → (1, 0), 0 → (1, 1), +1 → (0, 1). The
/// centre stays unity and a side trims the opposite channel — the classic
/// mixer "balance" law, distinct from [`equal_power_pan`] (which positions a
/// *mono* point source and dips the centre by 3 dB). Routing `v |> pan(p)`
/// onto a stereo voice balances it rather than silently dropping the pan.
#[inline]
fn stereo_balance(p: f32) -> (f32, f32) {
    let p = p.clamp(-1.0, 1.0);
    let gl = if p > 0.0 { 1.0 - p } else { 1.0 };
    let gr = if p < 0.0 { 1.0 + p } else { 1.0 };
    (gl, gr)
}

/// A value-pattern modulating a param via sample-and-hold (§3.2). Each onset
/// steps the param on its own sample (de-zipper with `|> smooth(t)` on the
/// param). `carry` persists the
/// held value across blocks, so a rest holds the last value (free, §3.2).
pub(crate) struct ParamMod {
    /// The owning instance — the voice whose engine reads this param. The held value is written to `voices[voice_idx]` alone, never
    /// broadcast: `bass.cut` and `lead.cut` are distinct targets.
    voice_idx: usize,
    /// Param index *within the owning voice's manifest* (`voices[voice_idx]`).
    param_idx: usize,
    pattern: Arc<dyn Pattern<f32>>,
    /// The value held at the end of the last block (a rest keeps the last
    /// onset's, §3.2 free hold). Migrates on hot-swap.
    carry: f32,
    events: fugue_pattern::EventBuf<f32>,
    /// This block's onsets, as `(onset, index in events)`, for putting them in
    /// order.
    order: Vec<(Cycle, usize)>,
    /// What the knob steps to this block, as `(frame, value)` (docs/DESIGN.md
    /// §13 P3): each onset on its own sample, `poly::sample_at`. Both lists are
    /// reserved at build to the pattern's event bound (N4).
    steps: Vec<(u32, f32)>,
    /// The value the frame loop holds, and its place in `steps`.
    reg: f32,
    cursor: usize,
}

/// A signal expression modulating a param (docs/DESIGN.md §3.3):
/// a standalone `Engine`, stepped a block at a time; each sample of its output
/// is the param's value on that sample.
struct SignalMod {
    voice_idx: usize,
    param_idx: usize,
    engine: Engine,
    /// This block's per-sample values (see `write_param_targets`). Sized to
    /// [`Host::block`] at build.
    values: Vec<f32>,
    /// The signal engine's lowered `Graph`, retained for hot-swap diffing so an
    /// LFO carries its phase across an edit instead of jumping
    /// (docs/DESIGN.md "Hot-swap DSP state migration"). Off the audio thread.
    #[cfg(feature = "hot-swap")]
    graph: crate::swap::Sorted,
}

/// What drives a param: an index into `value_mods` or `signal_mods`.
#[derive(Clone, Copy)]
enum Driver {
    Value(usize),
    Signal(usize),
}

/// One modulated `(voice, param)` target and the one route that drives it.
pub(crate) struct ParamTarget {
    voice_idx: usize,
    pub param_idx: usize,
    driver: Driver,
    /// Last value written to the engines. `NaN` until the first write, so
    /// a fresh (or hot-swapped) engine always receives one.
    last: f32,
    /// A voice's `vel`: `last` waits here for a strike to take it.
    waits: bool,
    /// Fed only where a signal drives the param.
    turns: Turns,
    /// What this run writes, on its own sample; `NaN` where nothing is written.
    pub writes: Lane,
    /// Whether a step of the pattern lands in this run, one to the value there is too.
    pub steps: bool,
}

/// Counts how often a moving value turns back by 1/50 of its knob's travel or
/// more, for a page to tell a slow movement from one too fast to draw
/// ([`tap::KnobInfo::slot`]). Counted on every sample: 60 readings a second of
/// a 61 Hz sine look like one of 1 Hz.
struct Turns {
    /// How far back is a turn: so much, plus this share of the value (a `log`
    /// knob travels by ratios).
    back: (f32, f32),
    /// The furthest the value has got since the last turn, and which way.
    furthest: f32,
    rising: bool,
    count: u64,
}

impl Turns {
    fn new(spec: Option<&ParamSpec>) -> Self {
        let back = match spec.and_then(|s| Some((s.taper, s.range?))) {
            None => (0.0, 0.0),
            Some((Taper::Linear | Taper::Step, (lo, hi))) => ((hi - lo) as f32 / 50.0, 0.0),
            Some((_, (lo, hi))) => (0.0, math::ln((hi / lo) as f32) / 50.0),
        };
        Self { back, furthest: 0.0, rising: true, count: 0 }
    }

    #[inline]
    fn see(&mut self, v: f32) {
        let on = if self.rising { v - self.furthest } else { self.furthest - v };
        if on > 0.0 {
            self.furthest = v;
        } else if -on > self.back.0 + self.back.1 * self.furthest.abs() {
            (self.furthest, self.rising) = (v, !self.rising);
            self.count += 1;
        }
    }
}

/// What one send does to the sound on its way (`v * 0.5 * "1 0" |> pan(0.3) -> …`).
struct Load {
    gain: f32,
    mask: Option<Arc<dyn Pattern<f32>>>,
    /// The gain of the left and the right side: both 1 with no pan.
    sides: (f32, f32),
}

/// A send into an audio port.
struct Feed {
    port: usize,
    /// The voice it is from, or `None` for the host's live input.
    from: Option<usize>,
    load: Load,
}

/// Seconds a mask takes from one step's gain to the next, ending on the step
/// (docs/DESIGN.md §3.5). A held sine of 440 Hz then clicks at -65 dBc, and one of 880 Hz at -57:
/// the loudest thing over 2 kHz against the tone's peak, at the worst of 16 phases
/// (`the_ramp_takes_the_click_off_a_mask` in `tests/live_events.rs`).
const MASK_RAMP: f32 = 0.002;

/// [`MASK_RAMP`] in samples: how far past a pass its masks are read.
fn mask_ramp(sample_rate: f32) -> usize {
    (MASK_RAMP * sample_rate) as usize
}

/// Read what `mask` plays in the `len` samples from `n` on, a pass and the ramp after it, into
/// `spans`: from which sample to which, and the gain. No
/// allocation: both lists are reserved at the build for the widest mask of the module.
fn read_mask(mask: &dyn Pattern<f32>, n: u64, len: usize, cps: f64, events: &mut EventBuf<f32>, spans: &mut Vec<(u64, u64, f32)>) {
    events.clear();
    spans.clear();
    let room = spans.capacity();
    let cycle = |n: u64| float_to_cycle(n as f64 * cps);
    let mut heard = Span::new(cycle(n), cycle(n + len as u64));
    if cps * (GRID as f64) < 2.0 {
        // Under 1.4 bpm a step of the grid can be longer than a sample. An edge falls on the last
        // sample of its step, so what sounds at `n` may end with the step that `n` is in, and be over
        // by the span's start: ask from the step before, and to the one after.
        let step = Cycle::new(1, GRID);
        heard = Span::new((heard.start - step).max(Cycle::ZERO), heard.end + step);
    }
    mask.query_into(State::in_room(heard), events);
    let sample = |at| crate::poly::sample_at(at, cps);
    // What the piece opens with is there from its first sample, not from the last of the first step.
    let start = |at: Cycle| if at == Cycle::ZERO { 0 } else { sample(at) };
    spans.extend(events.iter().map(|e| (start(e.part.start), sample(e.part.end), e.value)).take(room));
}

/// The gain of a mask at sample `n`, and the next sample it can change on. Where no
/// event sounds it is shut.
fn mask_at(spans: &[(u64, u64, f32)], n: u64) -> (f32, u64) {
    let gain = spans.iter().find(|s| s.0 <= n && n < s.1).map_or(0.0, |s| s.2);
    let edges = spans.iter().flat_map(|s| [s.0, s.1]).filter(|&at| at > n);
    (gain, edges.min().unwrap_or(u64::MAX))
}

/// The gain of a mask at sample `n`, and the sample up to which it stands still: `n` or
/// less once a ramp has begun. A send that is not `masked` stands still at 1 for good, whatever
/// `spans` holds, and pays for no more than being asked.
#[inline(always)]
fn mask_still(masked: bool, spans: &[(u64, u64, f32)], ramp: usize, n: u64) -> (f32, u64) {
    if !masked {
        return (1.0, u64::MAX);
    }
    let (gain, next) = mask_at(spans, n);
    (gain, next.saturating_sub(ramp as u64))
}

/// The gain of a mask on each sample from `n` on. A step is there from its own
/// sample on, and the `ramp` samples ahead of it go to it. So a gain is a function of the
/// sample alone, and nothing is kept from one pass to the next. Where steps come closer than
/// a ramp is long the ramps add up, to a gain that lies between those of the steps.
fn mask_gains(spans: &[(u64, u64, f32)], ramp: usize, n: u64) -> [f32; RUN] {
    let (mut gain, mut next) = mask_at(spans, n);
    let mut gains = [gain; RUN];
    while next < n + (RUN + ramp) as u64 {
        let (to, after) = mask_at(spans, next);
        let at = (next - n) as usize;
        for (i, g) in gains.iter_mut().enumerate().skip((at + 1).saturating_sub(ramp)) {
            if i < at {
                let x = (i + ramp - at) as f32 / ramp as f32;
                *g += (to - gain) * (x * x * x * (10.0 - x * (15.0 - 6.0 * x)));
            } else {
                *g = to;
            }
        }
        (gain, next) = (to, after);
    }
    gains
}

/// The inter-voice routing graph (docs/DESIGN.md §3, §17) — the patchbay seam.
///
/// Voices step in `topo` order so a routing source is computed before any
/// consumer reads it. A *captured* source voice writes its block output to
/// `capture[v]`; a consumer with `feeds[v]` sums upstream captures into its
/// audio-input ports before stepping. `out[v]` is the voice's send to the master,
/// `None` for a voice that has none.
struct Routing {
    /// Step order: routing sources before their consumers.
    topo: Vec<usize>,
    /// Per-voice block-output capture (`oa`-interleaved); non-empty only for a
    /// voice that feeds a consumer. [`Host::block`] frames.
    capture: Vec<Vec<f32>>,
    /// Per voice, what is sent into its audio ports, summed there before it steps.
    feeds: Vec<Vec<Feed>>,
    /// Per voice, its send to the master.
    out: Vec<Option<Load>>,
    /// Per voice: a bus, which only passes on what it is sent (an audio input
    /// and no `note`, `gate` or `trig`); and whether its audio reaches the
    /// master, by its own send or through buses.
    bus: Vec<bool>,
    reaches_out: Vec<bool>,
    /// What the solos leave on ([`ArrangementEngine::mark_solo`]): everything a
    /// voice in `on` sends, and what any voice sends into one in `fed`.
    on: Vec<bool>,
    fed: Vec<bool>,
    /// The voices that are stepped: those the compiler did not mark
    /// [`unheard`](fugue_module::ExportedProcess::unheard), and those an engine
    /// this one took over from was stepping, so that a send taken out by an edit and put
    /// back finds the sound where it has got to. The rest stand still.
    runs: Vec<bool>,
    /// Cached per-voice output / input arities (avoid borrowing `voices` while
    /// gathering inputs).
    oa: Vec<usize>,
    in_arity: Vec<usize>,
    /// Per-voice audio-input ports as `(first engine lane, lane count)`: one
    /// lane for `audio`, two for `(audio, audio)` (docs/DESIGN.md §17).
    ports: Vec<Vec<(usize, usize)>>,
    /// Reusable input-gather scratch, for the widest voice.
    in_scratch: Vec<f32>,
}

/// What the host says of itself before an engine is built for it.
#[derive(Debug, Clone, Copy)]
pub struct Host {
    /// Samples a second. A compiled patch is only right at
    /// [`fugue_module::SAMPLE_RATE`].
    pub sample_rate: f32,
    /// The most frames the host asks for at a time; the engine's buffers are
    /// this long. A longer block is still played, in passes of this many: it
    /// costs a little more, and the output is the same.
    pub block: usize,
    /// The bytes an engine may take ([`crate::footprint`]). A module that needs
    /// more is refused before its buffers are allocated.
    pub memory: usize,
    /// Whether the allocator can hand out so many bytes now. Asked before the
    /// module is looked at and again before the engine is allocated: a small
    /// allocation that fails after a yes is the end of the program.
    pub room: fn(usize) -> bool,
}

impl Default for Host {
    /// 48 kHz, the 128 frames of a browser's block, and a gigabyte at most, if
    /// the allocator has it ([`has_room`]).
    fn default() -> Self {
        Self { sample_rate: fugue_module::SAMPLE_RATE as f32, block: 128, memory: 1 << 30, room: has_room }
    }
}

/// The fastest tempo an arrangement is built for (the compiler's own limit): a
/// block then spans a bounded number of cycles, so its queries end.
const MAX_BPM: f64 = 1000.0;

/// Cycles a sample: a cycle is a bar of four beats.
fn cycles_per_sample(bpm: f64, sample_rate: f32) -> f64 {
    (bpm / 60.0 / 4.0) / sample_rate as f64
}

/// The file's tempo, or 120 bpm.
fn tempo(module: &fugue_module::Module) -> f64 {
    module.transport.map_or(120.0, |t| t.bpm as f64)
}

/// The most frames [`ArrangementEngine::pass`] plays at once, however many the
/// host asks for: [`Host::block`], or a cycle where that is shorter.
fn pass_frames(cps: f64, block: usize) -> usize {
    block.min((1.0 / cps) as usize).max(1)
}

/// The most cycles one query of a pattern covers, for `event_bound`: a pass, the ramp
/// ahead that a mask is read, and its two ends rounded to the grid. (A tempo or a rate
/// that is out of range is refused further on.)
pub(crate) fn longest_query(module: &fugue_module::Module, host: Host) -> Cycle {
    let cps = cycles_per_sample(tempo(module).clamp(0.0, MAX_BPM), host.sample_rate.max(*crate::SAMPLE_RATES.start()));
    float_to_cycle((pass_frames(cps, host.block) as f64 + mask_ramp(host.sample_rate) as f64) * cps + 4.0 / GRID as f64)
}

/// How many routes turn a knob: those from a signal, or those from a pattern. (A pattern
/// into a voice's own ports plays it.)
pub fn knob_routes(module: &fugue_module::Module, signal: bool) -> usize {
    use fugue_module::module::{RouteSource, RouteTarget, ScheduleNode};
    module.schedule.iter().flat_map(|s| &s.bindings).filter(|b| match &b.node {
        ScheduleNode::Route { source: RouteSource::Signal { .. }, target: RouteTarget::Param { .. } } => signal,
        ScheduleNode::Route { source: RouteSource::Pattern { .. }, target: RouteTarget::Param { name, param, .. } } => {
            !signal && ![".note", ".trig"].iter().any(|p| param.strip_prefix(name.as_str()) == Some(p))
        }
        _ => false,
    }).count()
}

/// The patterns that mask a send.
pub(crate) fn masks(module: &fugue_module::Module) -> impl Iterator<Item = &PatternExpr> {
    use fugue_module::module::{RouteSource, ScheduleNode};
    module.schedule.iter().flat_map(|s| &s.bindings).filter_map(|b| match &b.node {
        ScheduleNode::Route { source: RouteSource::Process { carry, .. } | RouteSource::Live { carry }, .. } => {
            module.patterns.get(carry.mask?.0.0 as usize).map(|p| &p.expr)
        }
        _ => None,
    })
}

/// The multi-voice runtime.
pub struct ArrangementEngine {
    voices: Vec<VoiceSlot>,
    /// Value-pattern → param modulations (`"200 800" -> bass.cut`), driven once
    /// per block at the top of `step_block`, before the voices read the params.
    value_mods: Vec<ParamMod>,
    /// Signal-expression → param modulations (`800Hz + motion*500Hz -> cut`,
    /// docs/DESIGN.md §3.3) — standalone engines, each giving a value for every sample.
    signal_mods: Vec<SignalMod>,
    /// Each param a route drives, and which. Sorted by `voice_idx` at build so
    /// each voice owns a contiguous run.
    param_targets: Vec<ParamTarget>,
    /// Per-voice contiguous index range into `param_targets`: the frame
    /// loop slices its voice's targets directly instead of
    /// scanning every voice's targets per frame. Indexed by voice_idx; an
    /// unmodulated voice gets an empty range.
    param_target_ranges: Vec<core::ops::Range<usize>>,
    /// The steps in this pass of the mask being applied ([`read_mask`]). One buffer
    /// serves every send; reserved at build to the widest mask's event bound (N4).
    mask_spans: Vec<(u64, u64, f32)>,
    /// The query buffer behind `mask_spans`, reserved alike.
    mask_events: EventBuf<f32>,
    sample_rate: f32,
    /// Total samples played since the build (or the restored transport).
    /// Drives cycle position.
    sample_n: u64,
    /// Cycles per sample. = `bpm / 60.0 / sr / beats_per_cycle`. We use the
    /// Tidal convention of 1 cycle = 1 bar = 4 beats, so cycle_per_sample =
    /// (bpm / 60 / 4) / sr.
    cycle_per_sample: f64,
    /// Per-voice mixer state (gain/mute/solo). Index-aligned with
    /// `voices`. Sized once at `new`; never resized on the audio thread.
    voice_mix: Vec<VoiceMix>,
    /// What a page or a test can read of this engine, by name, and the levels
    /// gathered for it since the last read ([`Self::tap`]).
    tap: tap::Tap,
    /// Master-bus channel count (docs/DESIGN.md §3.5). The max output arity
    /// across all voices: an all-mono arrangement is 1; a stereo voice (or a
    /// pan) lifts it to 2 and mono voices broadcast
    /// into both channels. `out` is the master; mono signals broadcast, fan-in
    /// sums channel-wise.
    master_arity: usize,
    /// The inter-voice routing graph (docs/DESIGN.md §3.5, §17).
    routing: Routing,
    /// The keys that are down, and what is played by hand in the blocks to come.
    keys: keys::Keys,
    /// The most frames of a pass ([`pass_frames`]).
    block: usize,
    /// Hot-swap resume mark (absolute cycles): onsets strictly before this
    /// that an identical carried pool slot already holds are not re-allocated.
    /// Set by `apply_migration` to the *outgoing* engine's transport position;
    /// on the worklet's fade path that engine has already rendered one block
    /// past us, and re-allocating its onsets would double every note landing
    /// in the swap block. 0.0 (never fires) outside a swap; self-disarming
    /// once the transport passes it.
    skip_onsets_before: f64,
    /// Where the engine was that this one took its transport from, in its own samples.
    taken_at: Option<u64>,
}

impl ArrangementEngine {
    fn new(voices: Vec<VoiceSlot>, bpm: f64, host: Host, routing: Routing) -> Self {
        let sample_rate = host.sample_rate;
        let cycle_per_sample = cycles_per_sample(bpm, sample_rate);
        // Master arity is the widest voice (docs/DESIGN.md §3.5): all-mono → 1;
        // a stereo voice → 2, and mono
        // voices broadcast into both.
        let max_voice_arity = voices
            .iter()
            .map(|v| v.engine().output_arity().max(1))
            .max()
            .unwrap_or(0);
        // A panned send lifts the master to stereo even if every voice is mono
        // (docs/DESIGN.md §3.5) — pan has nowhere to place a voice in a 1-ch bus.
        // (A mono voice has no pan that leaves both sides at 1.)
        let any_pan = routing.out.iter().flatten().any(|load| load.sides != (1.0, 1.0));
        let master_arity = if any_pan { max_voice_arity.max(2) } else { max_voice_arity };
        let n = voices.len();
        let voice_mix = vec![VoiceMix::default(); n];
        Self {
            voices,
            value_mods: Vec::new(),
            signal_mods: Vec::new(),
            param_targets: Vec::new(),
            // Sized per voice so an index is always valid even when `new` is
            // reached without a `build_arrangement_from_module` (all empty ⇒ the
            // frame loop's target slice is empty); build overwrites.
            param_target_ranges: (0..n).map(|_| 0..0).collect(),
            mask_spans: Vec::new(),
            // `build_arrangement_from_module` reserves it to the widest
            // `event_bound` off the audio thread.
            mask_events: EventBuf::new(),
            sample_rate,
            sample_n: 0,
            cycle_per_sample,
            voice_mix,
            tap: tap::Tap::default(),
            master_arity,
            routing,
            keys: keys::Keys::default(),
            block: pass_frames(cycle_per_sample, host.block),
            skip_onsets_before: 0.0,
            taken_at: None,
        }
    }

    /// Snapshot the transport position. Used by hot-swap to keep the cycle
    /// continuous across a rebuild — without this, every edit would reset
    /// `sample_n` to 0 and audibly re-trigger every voice from beat 1 on
    /// every keystroke.
    pub fn transport_snapshot(&self) -> TransportSnapshot {
        TransportSnapshot { sample_n: self.sample_n, cycle_per_sample: self.cycle_per_sample }
    }

    /// Restore a transport snapshot. Called once during hot-swap after
    /// the new engine has been built and its params restored.
    ///
    /// When the edit changed the tempo, `cycle_per_sample` differs and a raw
    /// `sample_n` copy would teleport the playhead within the bar (the same
    /// sample count lands at a different cycle position under the new tempo).
    /// Rescale so the *musical* position carries instead. The unchanged-tempo
    /// case compares bit-equal (both sides compute `cps` from the same
    /// `bpm`/`sr` formula), so the verbatim copy — and with it the idle-swap
    /// byte-identity — is preserved exactly.
    pub fn restore_transport(&mut self, snap: TransportSnapshot) {
        self.taken_at = Some(snap.sample_n);
        if snap.cycle_per_sample == self.cycle_per_sample || snap.cycle_per_sample <= 0.0 {
            self.sample_n = snap.sample_n;
        } else {
            let cycles = snap.sample_n as f64 * snap.cycle_per_sample;
            self.sample_n = math::round64(cycles / self.cycle_per_sample) as u64;
        }
        self.sample_n = self.sample_n.min(TRANSPORT_END);
    }

    pub fn output_arity(&self) -> usize {
        // The master bus is the widest voice (docs/DESIGN.md §3.5): mono voices
        // broadcast into it, stereo voices map channel-wise. 0 when empty.
        self.master_arity
    }

    /// Samples per cycle (= per bar; Tidal convention, 1 cycle = 1 bar).
    /// Reciprocal of `cycle_per_sample`, so it tracks the patch's `tempo`
    /// and the sample rate. The playground's WAV bounce renders a whole
    /// number of cycles (`bars · samples_per_cycle`) so the loop wraps
    /// seamlessly — pattern state is cycle-periodic.
    pub fn samples_per_cycle(&self) -> f64 {
        1.0 / self.cycle_per_sample
    }

    /// Set a param by its address (`bass.cut`), as [`Self::set_knob`] sets a knob
    /// by its index. An event port (`bass.gate`) has an address and is no knob.
    pub fn set_param(&mut self, name: &str, value: f32) -> Result<(), ParamError> {
        if let Some(knob) = self.tap.manifest.knobs.iter().position(|k| k.address == name) {
            return self.set_knob(knob, value);
        }
        let param = self.param_specs().iter().position(|s| s.name == name);
        self.write(param.ok_or_else(|| ParamError::UnknownName(name.into()))?, value)
    }

    /// Set knob `knob` of [`Manifest::knobs`], which are in the order the file
    /// declares them, process by process, and stay so for the engine's life. A step
    /// knob takes the nearest whole number. Refused, with the knob where it was: an
    /// index past the last, a value that is not finite or out of the knob's range,
    /// and a knob the score drives, which is the score's ([`ParamError::Routed`]).
    ///
    /// This is a hand's way in: a voice that sounds goes to the value in a straight line of 10 to
    /// 20 ms, so that a controller's steps are not heard, and the knob's own `smooth` follows that
    /// (docs/DESIGN.md §24). Before the first sample it is there at once.
    ///
    /// For the audio thread: no name is read, and nothing is allocated, also when it
    /// is refused.
    pub fn set_knob(&mut self, knob: usize, value: f32) -> Result<(), ParamError> {
        let knobs = &self.tap.manifest.knobs;
        match knobs.get(knob) {
            None => Err(ParamError::OutOfBoundsIdx { idx: knob, len: knobs.len() }),
            Some(k) if k.driven => Err(ParamError::Routed),
            Some(k) => self.turn(knob, k.param, value),
        }
    }

    /// Set a param in every engine: they share the file's manifest, so a knob tracks
    /// across all the voices of a pool.
    fn write(&mut self, param: usize, value: f32) -> Result<(), ParamError> {
        self.voices.iter_mut().flat_map(|v| &mut v.engines).try_for_each(|e| e.set_param_by_idx(param, value))
    }

    /// Borrow the arrangement's parameter specs (declaration order). All
    /// voices share the module's `ParamManifest`, so reading voice 0 is
    /// authoritative; an arrangement with no voices returns an empty
    /// slice. Used by the playground to render one control per knob.
    pub fn param_specs(&self) -> &[fugue_module::ParamSpec] {
        match self.voices.first() {
            Some(v) => v.engine().param_specs(),
            None => &[],
        }
    }

    /// Set voice `i`'s fader (clamped non-negative): the gain of everything it
    /// sends, to the master and to other voices. Out-of-range indices and gains
    /// that are not finite are ignored. Read by `step_block`.
    pub fn set_voice_gain(&mut self, i: usize, gain: f32) {
        if let Some(m) = self.voice_mix.get_mut(i).filter(|_| gain.is_finite()) {
            m.gain = gain.max(0.0);
        }
    }

    /// Mute / un-mute voice `i`: a fader at zero. Out-of-range indices are
    /// ignored.
    pub fn set_voice_mute(&mut self, i: usize, mute: bool) {
        if let Some(m) = self.voice_mix.get_mut(i) {
            m.mute = mute;
        }
    }

    /// Solo / un-solo voice `i`. A soloed voice sounds as it does in the mix:
    /// through the buses it is sent to, and with everything that feeds it.
    /// Every other send is silent. Out-of-range indices are ignored.
    pub fn set_voice_solo(&mut self, i: usize, solo: bool) {
        if let Some(m) = self.voice_mix.get_mut(i) {
            m.solo = solo;
            self.mark_solo();
        }
    }

    /// Work out which sends the solos leave on. A solo carries on into a bus,
    /// and into no voice that plays notes of its own (`kick -> bass.duck` does
    /// not solo the bass), unless there is no other way out: whatever is
    /// soloed is heard. No allocation: the page solos on the audio thread.
    #[allow(clippy::indexing_slicing, reason = "every list has an entry a voice, and `topo` and `feeds` name voices")]
    fn mark_solo(&mut self) {
        let any = self.voice_mix.iter().any(|m| m.solo);
        let Routing { topo, feeds, bus, reaches_out, on, fed, .. } = &mut self.routing;
        for &v in topo.iter() {
            fed[v] = any && self.voice_mix[v].solo;
            let mut from = feeds[v].iter().filter_map(|feed| feed.from);
            on[v] = !any || fed[v] || from.any(|s| on[s] && (bus[v] || !reaches_out[s]));
        }
        for &v in topo.iter().rev().filter(|_| any) {
            if fed[v] {
                feeds[v].iter().filter_map(|feed| feed.from).for_each(|s| fed[s] = true);
            }
        }
    }

    /// Snapshot per-voice mixer state keyed by voice name. Used by
    /// hot-swap to carry gain/mute/solo across a rebuild — without it,
    /// every edit would reset every fader.
    pub fn voice_mix_snapshot(&self) -> Vec<(String, VoiceMix)> {
        self.voices
            .iter()
            .zip(&self.voice_mix)
            .map(|(v, m)| (v.name.clone(), *m))
            .collect()
    }

    /// Restore a `voice_mix_snapshot` by voice name. Voices absent from
    /// the snapshot keep their defaults; snapshot entries with no
    /// matching voice are dropped.
    ///
    /// What the score writes on a send is not mixer state: an edit's own gain,
    /// mask and pan are the successor's.
    pub fn restore_voice_mix(&mut self, snap: &[(String, VoiceMix)]) {
        for (v, mix) in self.voices.iter().zip(&mut self.voice_mix) {
            if let Some((_, m)) = snap.iter().find(|(name, _)| name == &v.name) {
                *mix = *m;
            }
        }
        self.mark_solo();
    }

    /// Fill `routing.in_scratch` with what is sent into voice `v_idx`: each send
    /// at its own gain, mask and pan and at its source's fader (its mute and the solos
    /// too, as on the master), summed at its port (docs/DESIGN.md §3, §17). Unfed ports
    /// stay zero. Returns the voice's audio-input arity (0 for an ordinary voice → the
    /// caller steps with `&[]`).
    fn gather_inputs(&mut self, v_idx: usize, frames: usize, live: &[f32]) -> usize {
        let ramp = mask_ramp(self.sample_rate);
        let r = &mut self.routing;
        let Some(&lanes) = r.in_arity.get(v_idx).filter(|&&lanes| lanes > 0) else { return 0 };
        let Some(scratch) = r.in_scratch.get_mut(..frames * lanes) else { return 0 };
        scratch.fill(0.0);
        let (Some(feeds), Some(ports), Some(&fed)) = (r.feeds.get(v_idx), r.ports.get(v_idx), r.fed.get(v_idx)) else { return lanes };
        for Feed { port, from, load } in feeds {
            let Some(&(first, width)) = ports.get(*port) else { continue };
            // The sound, how many lanes it has, and its fader. The host's input is one
            // lane, and as loud as it comes.
            let (sound, wide, fader) = match *from {
                None => (live, 1, 1.0),
                Some(src) => {
                    let (Some(kept), Some(&wide), Some(&on), Some(mix)) = (r.capture.get(src), r.oa.get(src), r.on.get(src), self.voice_mix.get(src))
                    else {
                        continue;
                    };
                    (&kept[..], wide.max(1), if on || fed { mix.fader() } else { 0.0 })
                }
            };
            if let Some(mask) = load.mask.as_deref() {
                read_mask(mask, self.sample_n, frames + ramp, self.cycle_per_sample, &mut self.mask_events, &mut self.mask_spans);
            }
            let (left, right) = load.sides;
            let mut f = 0;
            while f < frames {
                let n = self.sample_n + f as u64;
                let (open, still) = mask_still(load.mask.is_some(), &self.mask_spans, ramp, n);
                let gains = (still <= n).then(|| mask_gains(&self.mask_spans, ramp, n));
                let len = (frames - f).min(if gains.is_some() { RUN } else { usize::try_from(still - n).unwrap_or(usize::MAX) });
                let mut i = 0;
                while i < len {
                    // All of it at one gain, or a sample at each of the ramp's.
                    let (open, to) = gains.as_ref().and_then(|gains| gains.get(i)).map_or((open, len), |&gain| (gain, i + 1));
                    let gain = load.gain * open;
                    let into = scratch.get_mut((f + i) * lanes..(f + to) * lanes).unwrap_or_default().chunks_exact_mut(lanes);
                    for (frame, sound) in into.zip(sound.get((f + i) * wide..).unwrap_or_default().chunks_exact(wide)) {
                        // A NaN or an infinity from the host would stay in a filter for good.
                        let heard = |c: usize| sound.get(c).copied().filter(|x| from.is_some() || x.is_finite()).unwrap_or(0.0);
                        match frame.get_mut(first..first + width) {
                            // A stereo source keeps its sides; a mono one feeds both, at unity
                            // but for a pan.
                            Some([l, r]) => {
                                *l += heard(0) * gain * left * fader;
                                *r += heard(wide.min(2) - 1) * gain * right * fader;
                            }
                            // A stereo source into one lane is the average of its sides, as
                            // loud as the mono sound would be.
                            Some([lane, ..]) => *lane += (0..wide).map(heard).sum::<f32>() * gain * (fader / wide as f32),
                            _ => {}
                        }
                    }
                    i = to;
                }
                f += len;
            }
        }
        lanes
    }

    /// [`Self::step_block`] with a host-supplied live audio block (microphone
    /// / line-in). `live_in` is mono, one sample per output frame; it goes
    /// where the source routes `live`. A `live_in` shorter than the block feeds
    /// silence for the frames it lacks; samples past the block's last frame are
    /// ignored, and one that is not finite is silence. A patch with no such route ignores the input, and the render is
    /// byte-identical to `step_block`.
    pub fn step_block_live(&mut self, live_in: &[f32], out: &mut [f32]) {
        out.fill(0.0);
        let oa = self.output_arity();
        if oa == 0 {
            return;
        }
        let (mut at, frames) = (0, out.len() / oa);
        while at < frames {
            self.take_due();
            let len = self.block.min(frames - at).min(self.keys.next());
            self.pass(live_in.get(at..).unwrap_or(&[]), out.get_mut(at * oa..(at + len) * oa).unwrap_or_default());
            self.keys.passed(len);
            at += len;
        }
    }

    /// Step `frames` samples into `out` (interleaved if `output_arity > 1`).
    /// The length of `out` does not show in what it is filled with.
    pub fn step_block(&mut self, out: &mut [f32]) {
        self.step_block_live(&[], out);
    }

    /// At most [`pass_frames`] frames, mixed into a silent `out`.
    ///
    /// Per voice: query the pattern over this block's absolute cycle span,
    /// then walk the pass in runs (docs/DESIGN.md §13 P6) and mix each
    /// channel-wise into `out`.
    fn pass(&mut self, live: &[f32], out: &mut [f32]) {
        let oa = self.output_arity();
        let frames = out.len() / oa;
        let cps = self.cycle_per_sample;
        // A mask's step is known this far ahead.
        let ramp = mask_ramp(self.sample_rate);

        // What every pattern is asked for: the pass in absolute cycles, [start, end).
        // Both are monotonic in sample_n, so `start < end` whenever `frames > 0`, and
        // events come back with `part` in the same space.
        let start = float_to_cycle(self.sample_n as f64 * cps);
        let end = float_to_cycle((self.sample_n + frames as u64) as f64 * cps);
        let q_span = Span::new(start, end);

        // Param modulations (§3.2 S&H value patterns + §3.3 signal
        // expressions), worked out for the pass before the voices read the params.
        // `|> smooth(t)` on the param de-zippers a stepped value. Each param is
        // written to its owning voice alone, never broadcast.
        if !self.param_targets.is_empty() {
            // 1. Each value-pattern driver: query straight into the persistent
            //    buffer (N4) and put each onset on its sample. Of two onsets at
            //    one instant the first in the pattern wins; of two instants on
            //    one sample, the later.
            for m in &mut self.value_mods {
                let ParamMod { pattern, carry, events, order, steps, reg, cursor, .. } = m;
                events.clear();
                pattern.query_into(State::in_room(q_span), events);
                (*reg, *cursor) = (*carry, 0);
                order.clear();
                order.extend(events.iter().enumerate().filter(|(_, e)| is_onset(e)).map(|(i, e)| (e.whole_or_part().start, i)));
                order.sort_unstable();
                order.dedup_by_key(|&mut (at, _)| at);
                steps.clear();
                for &(at, i) in order.iter() {
                    let Some(e) = events.get(i) else { continue };
                    *carry = e.value;
                    steps.push((crate::poly::sample_at(at, cps).saturating_sub(self.sample_n) as u32, e.value));
                }
            }
            // 2. Each signal driver: compute its value on every sample of the
            //    pass.
            for m in self.signal_mods.iter_mut().filter(|m| self.routing.runs.get(m.voice_idx) == Some(&true)) {
                m.engine.step_block(&[], m.values.get_mut(..frames).unwrap_or_default(), frames);
            }
            // 3. A param's value is a step function of the *sample*, not of the
            //    block, so it is written into each voice's runs
            //    (`write_param_targets`), at the sample its driver's onset
            //    lands on.
        }

        // Step voices in routing (topological) order — sources before their
        // consumers (docs/DESIGN.md §3). Declaration order when there is no
        // inter-voice routing; the master sums in this order, so it is part of
        // the render's bits.
        for ti in 0..self.routing.topo.len() {
            let Some(&v_idx) = self.routing.topo.get(ti) else { break };
            if self.routing.runs.get(v_idx) != Some(&true) {
                continue;
            }
            // The fader on this voice's master send, and on its meter: a voice
            // kept on only for a soloed bus is metered and not mixed.
            #[allow(clippy::indexing_slicing, reason = "`topo` is the voices in another order, and each list has an entry a voice")]
            let (mix, on, fed) = (self.voice_mix[v_idx], self.routing.on[v_idx], self.routing.fed[v_idx]);
            let out_gain = if on { mix.fader() } else { 0.0 };
            let meter_gain = if on || fed { mix.fader() } else { 0.0 };
            // Routing (docs/DESIGN.md §3): gather this voice's audio-input ports
            // from upstream captures (fan-in summed) before it steps; decide
            // whether to capture its output (it feeds a consumer). `in_arity` is 0
            // for an ordinary voice, so the gather is a no-op and the step takes `&[]`.
            let in_arity = self.gather_inputs(v_idx, frames, live);
            if let (Some(kept), Some(lanes)) = (self.routing.capture.get_mut(v_idx), self.routing.oa.get(v_idx)) {
                kept.iter_mut().take(frames * lanes).for_each(|x| *x = 0.0);
            }
            // How it reaches the master: the gain and the sides of its send, `None` for a
            // voice that has none. The mask's steps are read once a pass; the frame
            // loop works out the gains of a run that a ramp touches.
            let load = self.routing.out.get(v_idx).and_then(Option::as_ref);
            let master = load.map(|load| (load.gain, load.sides));
            let mask = load.and_then(|load| load.mask.as_deref());
            if let Some(mask) = mask {
                read_mask(mask, self.sample_n, frames + ramp, cps, &mut self.mask_events, &mut self.mask_spans);
            }

            // Randomness is cycle-stable (§4) — the query takes only a span,
            // no threaded generator — so the voice borrow stands alone.

            // Live MIDI: is the override engaged for this voice? `false` ⇒
            // nothing below changes, so an idle or un-armed render is
            // byte-identical (`armed_but_idle_is_byte_identical_to_unarmed`).
            // The pass that begins where the last key is let go is the pattern's.
            let armed_active = self.keys.have(v_idx);
            let Some(voice) = self.voices.get_mut(v_idx) else { continue };
            let voice_oa = voice.engine().output_arity().max(1);
            // A `-> voice.trig` route drives the impulse wire independently of the
            // note spans (slide, docs/DESIGN.md §13 P2). Captured here so the
            // slot loop can pick its trig rule without re-borrowing `voice`.
            let has_trig_route = voice.trig_pattern.is_some();

            // Per-voice level tap: peak + sum-of-squares over the block's
            // samples ahead of the fader, free off the mix-down.
            let mut v_peak = 0.0_f32;
            let mut v_sumsq = 0.0_f32;

            if let Some(poly) = voice.poly.as_mut() {
                // The pool and the engine clones are co-sized at build
                // (`n_voices`), so a slot index from `allocate` always addresses
                // an engine; assert it so a future refactor can't silently
                // desync them into an audio-thread index panic (rt-safety-audit).
                debug_assert_eq!(
                    voice.engines.len(),
                    poly.pool.len(),
                    "poly engines and pool must be co-sized"
                );
                //
                // 1. Allocate a pool slot per onset landing in this block. An
                //    onset is an event whose whole-span begins here (not a
                //    continuation fragment). The event says where its note
                //    ends: gate over `[onset, off)` (§3.1). Query straight
                //    into the persistent `poly.q_events` (docs/DESIGN.md §13, Consumption):
                //    `.clear()` + `query_into`, reserved at build so a fanned-out
                //    `voicing |> off` pad never grows this buffer on the audio
                //    thread (N4). Disjoint fields of `voice`, so the drive read
                //    coexists with the `&mut poly` borrow.
                poly.q_events.clear();
                if let Some(p) = voice.value_pattern.as_ref() {
                    p.query_into(State::in_room(q_span), &mut poly.q_events);
                }

                // Span prologue (docs/DESIGN.md §13 P3): resolve this block's
                // onsets to sample space once — the frame loop then keys purely on
                // `onset_n == n`. Event order (hence steal order) is preserved.
                // Empty while the keyboard overrides (`follow` owns the pool).
                poly.sched.clear();
                // In the block that a swap plays again: what the keys kept silent stays so.
                let silent = poly.lifted.min(self.skip_onsets_before);
                let silent = if silent > 0.0 { float_to_cycle(silent) } else { Cycle::ZERO };
                if !armed_active {
                    for e in poly.q_events.iter() {
                        let w = e.whole_or_part();
                        if w.start != e.part.start
                            || e.part.start < start
                            || e.part.start >= end
                            || w.start < silent
                        {
                            continue;
                        }
                        poly.sched.push(SpanEntry {
                            onset_n: crate::poly::sample_at(w.start, cps),
                            off_n: crate::poly::sample_at(e.off(), cps),
                            note: e.value,
                            onset_cy: w.start.to_f64(),
                            off_cy: e.off().to_f64(),
                        });
                    }
                }

                // Trig list (docs/DESIGN.md §13 P2, P3): a `-> voice.trig` route's
                // onsets, resolved to sample space alongside `sched`. Query into the
                // persistent `poly.trig_events` (same clear + reserve as `q_events`).
                // Suppressed while armed — the pattern's trig is muted exactly as its
                // spans are; the live keys own the impulse wire (via each slot's strike).
                poly.trig_sched.clear();
                poly.trig_events.clear();
                if !armed_active
                    && let Some(tp) = voice.trig_pattern.as_ref()
                {
                    tp.query_into(State::in_room(q_span), &mut poly.trig_events);
                    for e in poly.trig_events.iter() {
                        let w = e.whole_or_part();
                        if w.start != e.part.start || e.part.start < start || e.part.start >= end || w.start < silent {
                            continue;
                        }
                        poly.trig_sched.push(crate::poly::sample_at(w.start, cps));
                    }
                }

                // 2. Walk the block in **runs** of samples in which nothing is
                //    scheduled, so that each engine computes a node for a whole
                //    run at a time. Every scheduling decision — allocate, start
                //    stepping, open the gate, fire the trig, close the gate,
                //    reclaim a silent slot — falls on a run's first sample, the
                //    one it belongs to, so a render is a pure function of the
                //    sample index and not of the host's buffer size
                //    (`fugue-eval/tests/block_exactness.rs`).
                let gate_idx = voice.gate_param_idx;
                let trig_idx = voice.trig_param_idx;
                let vel_idx = voice.vel_param_idx;
                let note_idx = voice.note_param_idx;
                let hold_samples = (SILENCE_HOLD_SECONDS * self.sample_rate) as u32;
                let fade = keys::cut_samples(self.sample_rate) as f32;
                // This voice's contiguous target slice.
                let targets = self.param_target_ranges.get(v_idx).cloned().unwrap_or(0..0);

                let mut f0 = 0;
                while f0 < frames {
                    let n = self.sample_n + f0 as u64;

                    // 2a. Onsets whose prologue-resolved sample is exactly `n` take
                    //     a slot. Allocation stays on its owning sample — the steal
                    //     ordering and the "dormant until onset" step-gate below
                    //     depend on it.
                    if !armed_active {
                        for s in &poly.sched {
                            if s.onset_n != n {
                                continue;
                            }
                            // Hot-swap resume guard (`skip_onsets_before`): the fade
                            // re-renders a block old already played + pool-allocated.
                            // Read pool state HERE, not in the prologue, so same-block
                            // allocations aren't hidden.
                            if s.onset_cy < self.skip_onsets_before
                                && poly.pool.carries(s.onset_cy, s.off_cy, s.note)
                            {
                                continue;
                            }
                            poly.pool.allocate(s.onset_cy, s.off_cy, n, s.off_n, s.note);
                        }
                    }

                    // 2b. The run ends before the next sample something lands on:
                    //     an onset, the sample after one (a trig lasts one sample),
                    //     a gate's close, and the earliest sample a quiet slot can be
                    //     back in the pool. Knob steps, signal routes and masks do not
                    //     end a run: they are written into it.
                    let mut end = n + RUN.min(frames - f0) as u64;
                    let mut cut = |at: u64| {
                        if at > n {
                            end = end.min(at);
                        }
                    };
                    for s in &poly.sched {
                        cut(s.onset_n);
                    }
                    for &t in &poly.trig_sched {
                        cut(t);
                        cut(t.saturating_add(1));
                    }
                    for i in poly.pool.busy_indices() {
                        let s = poly.pool.slot(i);
                        cut(s.onset_n);
                        cut(s.onset_n.saturating_add(1));
                        cut(s.off_n);
                        // A fade has a gain for each sample.
                        if s.cut.is_some_and(|left| left > 0) {
                            cut(n + 1);
                        }
                        if !s.idle && (n >= s.off_n || !s.gate_on) {
                            cut(n + u64::from(hold_samples.saturating_sub(s.quiet).max(1)));
                        }
                    }
                    let len = (end - n) as usize;
                    let (open, still) = mask_still(mask.is_some(), &self.mask_spans, ramp, n);
                    let gains = (still < end).then(|| mask_gains(&self.mask_spans, ramp, n));

                    // 2c. Params step where their driver's onset is, not at block
                    //     start. This voice's targets are a contiguous slice; each
                    //     driver advances its own S&H register via a cursor (docs/
                    //     DESIGN.md §13 P3).
                    write_param_targets(
                        self.param_targets.get_mut(targets.clone()).unwrap_or_default(),
                        &mut self.value_mods,
                        &self.signal_mods,
                        &voice.engines,
                        f0..f0 + len,
                    );
                    let targets = self.param_targets.get(targets.clone()).unwrap_or_default();

                    for (slot_i, engine) in voice.engines.iter_mut().enumerate() {
                        let slot = *poly.pool.slot(slot_i);
                        // Dormant until its onset: a carried slot may be allocated
                        // ahead of it, and must not step (its oscillator would
                        // free-run).
                        let sounding = slot.busy && n >= slot.onset_n;
                        // Routes reach a dormant slot too. On a run of one, an
                        // onset's among them, they are written ahead of the
                        // voice's own wires: the note struck wins over a route
                        // into the `note` port.
                        let driven = if sounding && len > 1 {
                            targets
                        } else {
                            targets.iter().for_each(|t| engine.land(t));
                            &[]
                        };
                        if !sounding {
                            continue;
                        }
                        let onset_here = n == slot.onset_n;
                        if let Some(idx) = gate_idx {
                            let _ = engine.set_param_by_idx(idx, if n < slot.off_n { 1.0 } else { 0.0 });
                        }
                        if onset_here && let Some(nidx) = note_idx {
                            let _ = engine.set_param_by_idx(nidx, slot.note);
                        }
                        // Trig fire rule (docs/DESIGN.md §13 P2). A `-> voice.trig`
                        // route (mono, pool 1) supplies its own onset list, so the
                        // impulse fires on `trig_sched` membership — a note whose
                        // span onsets with no trig glides in (slide). Otherwise the
                        // bare-drive fan-out fires on the span's own onset, gated by
                        // `strike`: a carried (past-begun) or returned span was
                        // strike-cleared, so it can't re-strike (§13 P4). A key's strike
                        // fires it too, and while one is down the pattern's trig is muted.
                        let struck = onset_here && slot.strike && (slot.key.is_some() || !has_trig_route);
                        let fire = struck || poly.trig_sched.contains(&n);
                        if let Some(tidx) = trig_idx {
                            let _ = engine.set_param_by_idx(tidx, if fire { 1.0 } else { 0.0 });
                        }
                        // A knob's step that lands with a strike is there at once in a
                        // voice that was silent. In one that still sounds it would click,
                        // so there it glides (docs/DESIGN.md §13 P3).
                        let quiet = if onset_here { slot.rested } else { slot.quiet };
                        if fire && quiet >= hold_samples {
                            targets.iter().filter(|t| t.steps).for_each(|t| engine.settle(t.param_idx));
                        }
                        // A strike takes the key's `vel`, or what the route into `vel`
                        // says on this sample (a strike's run is one sample long), or 1 if
                        // there is none or it has said nothing yet.
                        if fire && let Some(vidx) = vel_idx {
                            let route = || targets.iter().find(|t| t.waits && !t.last.is_nan()).map_or(1.0, |t| t.last);
                            let vel = if struck && slot.key.is_some() { slot.vel } else { route() };
                            let _ = engine.set_param_by_idx(vidx, vel);
                        }

                        let inputs = self.routing.in_scratch.get(f0 * in_arity..(f0 + len) * in_arity).unwrap_or_default();
                        engine.run(inputs, len, driven);
                        // Its last samples, if it was cut off: down a curve that is level at both ends.
                        let heard = slot.cut.map_or(1.0, |left| {
                            let x = left.saturating_sub(1) as f32 / fade;
                            x * x * (3.0 - 2.0 * x)
                        });
                        if let Some(kept) = self.routing.capture.get_mut(v_idx).filter(|kept| !kept.is_empty() && slot.cut != Some(0)) {
                            for c in 0..voice_oa {
                                let lane = kept.get_mut(f0 * voice_oa + c..).unwrap_or_default().iter_mut().step_by(voice_oa);
                                for (x, v) in lane.zip(engine.out(c, len)) {
                                    *x += v * heard;
                                }
                            }
                        }
                        if slot.cut == Some(0) {
                            // Neither mixed nor metered.
                        } else if let Some((mg, (gl, gr))) = master {
                            for c in 0..oa {
                                let cg = if c == 0 { gl } else { gr };
                                let src = engine.out(if voice_oa == 1 { 0 } else { c }, len);
                                let mix = out.get_mut(f0 * oa + c..).unwrap_or_default().iter_mut().step_by(oa);
                                let mut add = |x: &mut f32, v: &f32, vg: f32| {
                                    let smp = v * vg * cg;
                                    *x += smp * out_gain;
                                    v_peak = v_peak.max(smp.abs());
                                    v_sumsq += smp * smp;
                                };
                                if let Some(gains) = &gains {
                                    mix.zip(src).zip(gains).for_each(|((x, v), open)| add(x, v, mg * open * heard));
                                } else {
                                    let vg = mg * open * heard;
                                    mix.zip(src).for_each(|(x, v)| add(x, v, vg));
                                }
                            }
                        } else {
                            // Send-only voice: no master contribution. Its
                            // meter reads the output itself.
                            for c in 0..voice_oa {
                                for v in engine.out(c, len) {
                                    let smp = v * heard;
                                    v_peak = v_peak.max(smp.abs());
                                    v_sumsq += smp * smp;
                                }
                            }
                        }

                        poly.pool.fade(slot_i, len as u32);

                        // 2d. Gate-off at the note's end, and reclaim once the release
                        //     has rung out — both on the sample, not the block. The
                        //     quiet counter is a run of consecutive silent samples, so
                        //     a slot frees at the same sample under any buffer size,
                        //     which in turn makes the *steal* choice sample-exact.
                        //     It hears the voice itself, ahead of its mask, pan,
                        //     gain and fader: none of them changes which slot a
                        //     note takes, or cuts a tail.
                        //     A voice that sounded while it was idle, a drone, has no
                        //     end to wait for: it is idle again as its gate shuts, and
                        //     the next key has it, as in one voice.
                        if n >= slot.off_n {
                            poly.pool.gate_off(slot_i);
                            if slot.was_idle && slot.rested < hold_samples {
                                poly.pool.free(slot_i);
                            }
                        }
                        if !poly.pool.slot(slot_i).gate_on || gate_idx.is_none() {
                            // From the end back: a voice that sounds is heard in a sample or two.
                            let loud = |c| engine.out(c, len).iter().rposition(|v| v.abs() >= SILENCE_FLOOR);
                            poly.pool.hear(slot_i, len, (0..voice_oa).filter_map(loud).max());
                            // The voice a pool keeps idle sounds on all the same.
                            let now = poly.pool.slot(slot_i);
                            if !now.gate_on && now.quiet >= hold_samples {
                                poly.pool.free(slot_i);
                            }
                        }
                    }
                    f0 += len;
                }
            }

            self.tap.meter(v_idx + 1, v_peak * meter_gain, v_sumsq * meter_gain * meter_gain, if master.is_some() { oa } else { voice_oa });
        }

        // Master-bus meter: one pass over the summed output buffer.
        let mut m_peak = 0.0_f32;
        let mut m_sumsq = 0.0_f32;
        for &s in out.iter() {
            let a = s.abs();
            if a > m_peak {
                m_peak = a;
            }
            m_sumsq += s * s;
        }
        self.tap.meter(0, m_peak, m_sumsq, oa);
        self.tap.frames += frames as u64;

        self.sample_n = self.sample_n.wrapping_add(frames as u64);
    }
}

/// Top-level entry: build an `ArrangementEngine` from a [`fugue_module::Module`].
///
/// This is the runtime's Module-walker — the
/// playground and `fugue-host` reach the multi-voice runtime through it.
/// `module.signal` is a merge of every voice's subgraph (produced by
/// `fugue_compiler::compile_to_module`); each voice is recovered by splitting the
/// merged graph at its `exports.processes` anchor. Drive patterns come
/// from `module.schedule`; the transport BPM from `module.transport`.
///
/// The split subgraph is the voice's own nodes with their ids renumbered
/// densely (render-invisible: the engine re-topo-sorts).
///
/// Every check that can fail on a hand-built or corrupted module (the IR
/// verifier, unknown stages and params, pattern build errors, a voice width
/// the master bus can't place, an inter-voice cycle) is a [`BuildError`].
pub fn build_arrangement_from_module(
    module: &fugue_module::Module,
    sample_rate: f32,
) -> Result<ArrangementEngine, BuildError> {
    build_arrangement(module, Host { sample_rate, ..Host::default() })
}

/// [`build_arrangement_from_module`] for a host that is not like the browser.
pub fn build_arrangement(module: &fugue_module::Module, host: Host) -> Result<ArrangementEngine, BuildError> {
    let (mut parts, mut refused) = look_at(module, host)?;
    if !(host.room)(parts.ask.saturating_sub(held(&parts.graphs))) {
        // The look left holes among the graphs, and the room is asked for in one piece. With all of it
        // let go there is one, or there is no room: then the graphs are cut again.
        let ask = parts.ask;
        drop((parts, refused));
        let room = (host.room)(ask);
        (parts, refused) = look_at(module, host)?;
        if !room {
            return Err(refused);
        }
    }
    at_once(assemble(module, parts, host, &mut Pace::default()))
        .map_err(|e| if let BuildError::Memory { .. } = e { refused } else { e })
}

/// What is known of a module before its engine is built.
struct Parts {
    /// The bytes the engine takes, and those to have free beside them.
    ask: usize,
    /// Each process's graph, then each signal's.
    graphs: Vec<(Graph, Wiring)>,
}

/// Check `module`, take it apart and see that it is within the host's limit. With it, what
/// to say if there is no room for it after all.
fn look_at(module: &fugue_module::Module, host: Host) -> Result<(Parts, BuildError), BuildError> {
    let Host { memory: limit, room, .. } = host;
    let refused = |needs, most| BuildError::Memory { needs, limit, most };
    let look = looking(module, &Sizes::HERE);
    if look.bytes > limit || !room(look.bytes) {
        return Err(refused(look.bytes, look));
    }
    // The IR verifier first: every index followed below is in range after it.
    crate::verify(module)?;
    let mut graphs = voice_graphs(module, host.sample_rate)?;
    let longest = longest_query(module, host);
    for p in &module.patterns {
        crate::pattern_build::check_events(&p.expr, longest).map_err(|e| pattern_error(e, "a pattern".into()))?;
    }
    let costs = count(module, &graphs, host, &Sizes::HERE)?;
    let needs = costs.iter().fold(0_usize, |sum, c| sum.saturating_add(c.bytes));
    let ask = peak(module, &costs, &Sizes::HERE);
    let refused = refused(needs, costs.into_iter().max_by_key(|c| c.bytes).unwrap_or(look));
    if needs > limit {
        return Err(refused);
    }
    for Patch { graph, params, .. } in module.schedule.iter().flat_map(|s| &s.signals).map(|s| &s.patch) {
        graphs.push((graph.clone(), crate::wire(graph, &params.params, host.sample_rate)?));
    }
    Ok((Parts { ask, graphs }, refused))
}

/// [`build_arrangement`], once there is room. It reads all of `module` but its signal
/// graph, which the parts were cut from.
async fn assemble(module: &fugue_module::Module, parts: Parts, host: Host, pace: &mut Pace) -> Result<ArrangementEngine, BuildError> {
    use fugue_module::module::{RouteSource, RouteTarget, ScheduleNode};

    let Host { sample_rate, block, .. } = host;
    let processes = &module.exports.processes;
    let longest = longest_query(module, host);
    let bound = |pat: &PatternExpr| crate::pattern_build::event_bound(pat, longest);
    let specs = Arc::new(list(module.signal.params.params.iter().cloned())?);

    // Drive bindings keyed by voice index → its pattern in `module.patterns`. The pattern is
    // built structurally below (`pattern_build`), so any `PatternExpr` — a
    // bare `Mini` string or a `|>`-composed combinator tree — drives a voice.
    let mut drive: alloc::collections::BTreeMap<u32, &PatternExpr> = alloc::collections::BTreeMap::new();
    // Three-wire trig drives: a `"…" -> voice.trig`
    // route, keyed by voice index → its pattern. Its onsets drive the impulse
    // wire independently of the gate (that separation is what makes slide work).
    let mut trig_drive: alloc::collections::BTreeMap<u32, &PatternExpr> = alloc::collections::BTreeMap::new();
    if let Some(sched) = &module.schedule {
        for sb in &sched.bindings {
            match &sb.node {
                ScheduleNode::Route {
                    source: RouteSource::Pattern { pattern },
                    target: RouteTarget::Voice { process, .. },
                } => {
                    let voice_idx = process.0.local.0;
                    let pat_idx = pattern.0.0 as usize;
                    if let Some(pat) = module.patterns.get(pat_idx) {
                        drive.insert(voice_idx, &pat.expr);
                    }
                }
                // The reserved event ports route as `voice.port` params.
                // A `voice.note` route drives note+gate like a bare drive (the gate
                // is high from each onset to its note's end); a `voice.trig` route
                // supplies a separate impulse pattern. Both bypass the generic value_mods
                // pass below (they are event wires, not S&H value params), which
                // `voice.vel` goes through: its value waits for the strike.
                ScheduleNode::Route {
                    source: RouteSource::Pattern { pattern },
                    target: RouteTarget::Param { process, param, .. },
                } => {
                    let voice_idx = process.0.local.0;
                    let pat_idx = pattern.0.0 as usize;
                    let (Some(pat), Some(p)) = (module.patterns.get(pat_idx), processes.get(voice_idx as usize)) else { continue };
                    let name = &p.name;
                    if *param == format!("{name}.note") {
                        drive.entry(voice_idx).or_insert(&pat.expr);
                    } else if *param == format!("{name}.trig") {
                        trig_drive.insert(voice_idx, &pat.expr);
                    }
                }
                _ => {}
            }
        }
    }

    // Value-pattern → param sample-and-hold drives (§3.2): the explicit
    // `-> voice.param` modulations (`"200 800" -> bass.cut`). Each slot
    // latches its pitch at the onset (docs/DESIGN.md §13 P2), so this holds only
    // knob routes and `vel`.
    let mut value_mods: Vec<ParamMod> = reserve(knob_routes(module, false))?;
    let mut voices: Vec<VoiceSlot> = reserve(processes.len())?;
    let mut graphs = parts.graphs.into_iter();
    #[cfg_attr(not(feature = "hot-swap"), allow(unused_mut))]
    for ((i, proc), (graph, mut wiring)) in processes.iter().enumerate().zip(graphs.by_ref()) {
        // One engine for a mono voice; `voices N` pre-allocates N clones for the
        // poly pool (docs/DESIGN.md §3.4) — all built here, before it plays.
        let n_voices = (proc.voices as usize).max(1);
        let mut engines: Vec<Engine> = reserve(n_voices)?;
        for voice in 0..n_voices {
            pace.spend(specs.len() / 8).await;
            engines.push(Engine::build_inner(&graph, &wiring, specs.clone(), sample_rate, voice as u32, pace).await?);
        }
        #[cfg(feature = "hot-swap")]
        let graph = (graph, core::mem::take(&mut wiring.by_identity));
        #[cfg(not(feature = "hot-swap"))]
        drop(graph);
        drop(wiring); // What the voice has beside its engines is made in this room.
        // Reserved event-port param indices, resolved straight from the manifest:
        // `Some` iff the process declares that port. Resolving the gate index here
        // (not gated on being driven) keeps an undriven gated voice armable for
        // live MIDI (docs/DESIGN.md §13 P1).
        let port = |port: &str| engines.first().and_then(|e| e.param_index(&format!("{}.{port}", proc.name)));
        let (note_param_idx, trig_param_idx, gate_param_idx) = (port("note"), port("trig"), port("gate"));
        let vel_param_idx = port("vel");

        // The voice's ONE drive pattern in value mode (docs/DESIGN.md §13
        // Decision 5, one query per block): note names / Hz when the voice
        // has a `note` port, else unit triggers (a drum). Its onsets feed the slot
        // `sched` (timing + per-slot pitch). `None` for an undriven voice.
        let value_pattern: Option<Arc<dyn Pattern<f32>>> = match drive.get(&(i as u32)) {
            Some(pat) => {
                let role = if note_param_idx.is_some() {
                    crate::pattern_build::AtomRole::Note
                } else {
                    crate::pattern_build::AtomRole::Gate
                };
                Some(
                    crate::pattern_build::build_pattern_f32(pat, role)
                    .map_err(|e| pattern_error(e, format!("pattern build error in process `{}`", proc.name)))?,
                )
            }
            None => None,
        };

        // Every voice runs the poly slot path (mono = poly(1), docs/DESIGN.md §13
        // Decision 1). Pool size = declared `voices` (default 1). A driven voice
        // fills its pool from `value_pattern` per block. A pool of one, and one of any
        // size that no pattern plays, keeps a voice sounding between notes
        // (`VoicePool::keep_idle`). No pattern can go to a pool's `trig` alone.
        // Conservative per-block event bounds for the drive / trig trees (docs/
        // DESIGN.md §13, Consumption): pre-reserve every audio-thread query buffer so a
        // fanned-out pattern (`voicing |> off`, 18 events) never spills a
        // `SmallVec` on the audio thread (N4). Off-thread build-time only.
        let drive_bound = drive.get(&(i as u32)).map_or(0, |pat| bound(pat));
        let trig_bound = trig_drive.get(&(i as u32)).map_or(0, |pat| bound(pat));
        let mut runtime = PolyRuntime {
            pool: crate::poly::VoicePool::new(n_voices)?,
            // Reserved to the drive/trig event bound so a dense block never grows
            // it on the audio thread (N4); a floor keeps small patterns alike.
            sched: reserve(drive_bound.max(STEPS_KEPT))?,
            trig_sched: reserve(trig_bound.max(STEPS_KEPT))?,
            q_events: events(drive_bound)?,
            trig_events: events(trig_bound)?,
            bends: [0.0; 16],
            lifted: 0.0,
        };
        if n_voices == 1 || value_pattern.is_none() {
            runtime.pool.keep_idle();
        }
        let poly = Some(runtime);

        // Separate trigger pattern for a `-> voice.trig` route (slide): its
        // onsets drive `{proc}.trig` independently
        // of the note spans. A bare drive leaves this `None` → the slot loop fires
        // the trig on each span onset (docs/DESIGN.md §13 P2). A trig route
        // forces the voice mono (`-> voice.trig` on `voices N` is a compile error,
        // Decision 3).
        let trig_pattern: Option<Arc<dyn Pattern<f32>>> = match trig_drive.get(&(i as u32)) {
            Some(pat) => Some(
                crate::pattern_build::build_pattern_f32(
                    pat,
                    crate::pattern_build::AtomRole::Gate,
                )
                .map_err(|e| pattern_error(e, format!("trig pattern build error in process `{}`", proc.name)))?,
            ),
            None => None,
        };

        voices.push(VoiceSlot {
            name: proc.name.clone(),
            #[cfg(feature = "hot-swap")]
            item: proc.item.clone(),
            engines,
            poly,
            gate_param_idx,
            note_param_idx,
            trig_param_idx,
            vel_param_idx,
            trig_pattern,
            value_pattern,
            // Retained for hot-swap diffing.
            #[cfg(feature = "hot-swap")]
            graph,
        });
    }

    // Voices mix into one master bus = the widest voice (docs/DESIGN.md §3.5).
    // A mono voice (arity 1) broadcasts into every master channel; a voice that
    // matches the master maps channel-wise. Any other arity can't be placed in
    // the bus, so reject it (e.g. a 3-channel voice in a stereo master).
    let master = voices
        .iter()
        .map(|v| v.engine().output_arity().max(1))
        .max()
        .unwrap_or(0);
    for v in &voices {
        let va = v.engine().output_arity().max(1);
        if va != 1 && va != master {
            return Err(BuildError::Arrangement(format!(
                "process `{}` has output_arity {va} but the master bus is {master} — it must be mono (broadcast) or match the master",
                v.name
            )));
        }
    }

    // Value-pattern → param modulations (`"200 800" -> bass.cut`, §3.2).
    // Resolve each param to its index (the shared manifest gives every voice
    // the same index, so one index addresses the owning voice), and build the
    // value pattern in value mode (atoms carry their numbers, not unit gates).
    // The `carry` seeds at 0.0; the typical onset-at-cycle-0 sets the real
    // value on the first block (a rest-leading value pattern holds 0 until its
    // first onset — de-zippered by the param's smoother; one into `vel` holds
    // the 1 of a strike that nothing speaks of).
    if let Some(sched) = &module.schedule {
        for sb in &sched.bindings {
            if let ScheduleNode::Route {
                source: RouteSource::Pattern { pattern },
                target: RouteTarget::Param { process, param, .. },
            } = &sb.node
            {
                // Reserved event ports (`{proc}.note` / `{proc}.trig`) are
                // handled as drives / trig patterns above, not S&H value mods —
                // skip them here so they aren't double-wired.
                let voice_idx0 = process.0.local.0 as usize;
                if let Some(vp) = processes.get(voice_idx0)
                    && (*param == format!("{}.note", vp.name)
                        || *param == format!("{}.trig", vp.name))
                {
                    continue;
                }
                let pat_idx = pattern.0.0 as usize;
                let Some(pd) = module.patterns.get(pat_idx) else {
                    continue;
                };
                let pat = crate::pattern_build::build_pattern_f32(
                    &pd.expr,
                    crate::pattern_build::AtomRole::Value,
                )
                .map_err(|e| pattern_error(e, format!("modulation pattern build error for `{param}`")))?;
                // Resolve the param against the *owning* voice's manifest and
                // write only there — never broadcast.
                let voice_idx = process.0.local.0 as usize;
                if let Some(voice) = voices.get(voice_idx) && let Some(idx) = voice.engine().param_index(param) {
                    let start = if voice.vel_param_idx == Some(idx) { 1.0 } else { 0.0 };
                    // Pre-reserve the query + step buffers to the pattern's event
                    // bound (docs/DESIGN.md §13, Consumption) so the audio thread never grows
                    // them (N4).
                    let bound = bound(&pd.expr);
                    push(&mut value_mods, ParamMod {
                        voice_idx,
                        param_idx: idx,
                        pattern: pat,
                        carry: start,
                        events: events(bound)?,
                        order: reserve(bound.max(STEPS_KEPT))?,
                        steps: reserve(bound.max(STEPS_KEPT))?,
                        reg: 0.0,
                        cursor: 0,
                    })?;
                }
            }
        }
    }

    // Signal-expression → param modulations (docs/DESIGN.md §3.3): build a
    // standalone `Engine` per `RouteSource::Signal` binding.
    let mut signal_mods: Vec<SignalMod> = reserve(knob_routes(module, true))?;
    if let Some(sched) = &module.schedule {
        for sb in &sched.bindings {
            if let fugue_module::module::ScheduleNode::Route {
                source: fugue_module::module::RouteSource::Signal { signal },
                target: fugue_module::module::RouteTarget::Param { process, param, .. },
            } = &sb.node
            {
                let sid = signal.0.0 as usize;
                let (Some(sigdef), Some((graph, wiring))) = (sched.signals.get(sid), graphs.as_slice().get(sid)) else { continue };
                let voice_idx = process.0.local.0 as usize;
                let Some(param_idx) =
                    voices.get(voice_idx).and_then(|v| v.engine().param_index(param))
                else {
                    continue;
                };
                let specs = Arc::new(list(sigdef.patch.params.params.iter().cloned())?);
                let engine = Engine::build_inner(graph, wiring, specs, sample_rate, 0, pace).await?;
                push(&mut signal_mods, SignalMod {
                    voice_idx,
                    param_idx,
                    engine,
                    values: filled(0.0, block.max(1))?,
                    #[cfg(feature = "hot-swap")]
                    graph: (graph.clone(), wiring.by_identity.clone()),
                })?;
            }
        }
    }

    // A route into a `gate` or `trig` port has no target: the voice's own spans
    // write those wires on every sample.
    let values = value_mods.iter().enumerate().map(|(i, m)| (m.voice_idx, m.param_idx, Driver::Value(i)));
    let signals = signal_mods.iter().enumerate().map(|(i, m)| (m.voice_idx, m.param_idx, Driver::Signal(i)));
    let mut param_targets: Vec<ParamTarget> = reserve(value_mods.len() + signal_mods.len())?;
    param_targets.extend(values
        .chain(signals)
        .filter(|(v, p, _)| voices.get(*v).is_some_and(|v| ![v.gate_param_idx, v.trig_param_idx].contains(&Some(*p))))
        .map(|(voice_idx, param_idx, driver)| ParamTarget {
            last: f32::NAN,
            waits: voices.get(voice_idx).is_some_and(|v| v.vel_param_idx == Some(param_idx)),
            turns: Turns::new(voices.get(voice_idx).and_then(|v| v.engine().param_specs().get(param_idx))),
            writes: [f32::NAN; RUN],
            steps: false,
            voice_idx,
            param_idx,
            driver,
        }));
    param_targets.sort_unstable_by_key(|t| (t.voice_idx, t.param_idx));
    // Per-voice contiguous ranges into the sorted `param_targets`: the frame
    // loop slices its voice's targets directly, no
    // cross-voice scan. Target order within a voice is free (each owns a distinct
    // param_idx). An unmodulated voice's is empty.
    let below = |v: usize| param_targets.partition_point(|t| t.voice_idx < v);
    let param_target_ranges = (0..voices.len()).map(|v| below(v)..below(v + 1)).collect();

    let bpm = tempo(module);
    if bpm > MAX_BPM {
        return Err(BuildError::Arrangement(format!("a tempo of {bpm} bpm is over {MAX_BPM}")));
    }
    drop(graphs); // What the routing and the tap take is made in this room.
    pace.spend(PART).await;
    // Build the inter-voice routing graph from the schedule's `Process` routes
    // (docs/DESIGN.md §3.5, §17).
    let routing = build_routing(module, &voices, block.max(1))?;
    let mut eng = ArrangementEngine::new(voices, bpm, host, routing);
    eng.keys = keys::Keys::new(module.exports.processes.iter().map(|p| p.knobs.len()).sum())?;
    eng.value_mods = value_mods;
    eng.signal_mods = signal_mods;
    eng.param_targets = param_targets;
    eng.param_target_ranges = param_target_ranges;
    // One buffer for every mask, as long as the widest of them needs (docs/DESIGN.md §13).
    let widest = masks(module).map(bound).max().unwrap_or(0);
    eng.mask_events = events(widest)?;
    eng.mask_spans = reserve(widest.max(1))?;
    pace.spend(PART).await;
    eng.tap = tap::Tap::build(module, &eng)?;
    Ok(eng)
}

/// Each process's own graph, cut from the module's merged one.
pub(crate) fn voice_graphs(module: &fugue_module::Module, sr: f32) -> Result<Vec<(Graph, Wiring)>, BuildError> {
    let signal = &module.signal.graph;
    let bad = |name: &str, what: &str| BuildError::Arrangement(format!("process `{name}` {what}"));
    // A voice's output roots are together, from its export anchor
    // (`patch_node_root`) to the next one's.
    let mut starts = Vec::with_capacity(module.exports.processes.len() + 1);
    for proc in &module.exports.processes {
        let pos = signal.outputs.iter().position(|o| *o == proc.patch_node_root);
        starts.push(pos.ok_or_else(|| bad(&proc.name, "output root not found in module signal outputs"))?);
    }
    starts.push(signal.outputs.len());
    let mut first_lane = 0;
    // No node is in two voices, so the graphs together are no larger than the module's.
    let mut left = signal.nodes.len();
    let incoming = signal.edges_by(|e| e.to);
    module.exports.processes.iter().zip(starts.iter().zip(starts.iter().skip(1))).map(|(proc, (&from, &to))| {
        let roots = signal.outputs.get(from..to).filter(|r| !r.is_empty());
        let roots = roots.ok_or_else(|| bad(&proc.name, "has no output channels"))?;
        // The voice's input lanes, kept even when the body never reads one,
        // so the engine's input arity is the declared lane count.
        let lanes: usize = proc.inputs.iter().map(|&w| w as usize).sum();
        let lane_end = (first_lane + lanes).min(signal.inputs.len());
        let graph = subgraph(signal, &incoming, roots, signal.inputs.get(first_lane..lane_end).unwrap_or_default(), &mut left);
        let graph = graph.ok_or_else(|| bad(&proc.name, "shares nodes with another"))?;
        first_lane = lane_end;
        let wiring = crate::wire(&graph, &module.signal.params.params, sr)?;
        Ok((graph, wiring))
    }).collect()
}

/// Build the inter-voice routing graph (docs/DESIGN.md §3.5, §17) from the module's
/// `Process` and `Live` route bindings: per-voice send to the master, audio-input feeds, and
/// a topological step order (sources before consumers).
#[allow(clippy::indexing_slicing, reason = "every list has an entry a voice, and every index into one is from `idx_of` or `topo`")]
fn build_routing(
    module: &fugue_module::Module,
    voices: &[VoiceSlot],
    block: usize,
) -> Result<Routing, BuildError> {
    use fugue_module::module::{Carry, RouteSource, RouteTarget, ScheduleNode};

    let n = voices.len();
    let oa: Vec<usize> = voices
        .iter()
        .map(|v| v.engine().output_arity().max(1))
        .collect();
    let in_arity: Vec<usize> = voices.iter().map(|v| v.engine().input_arity()).collect();
    let idx_of: alloc::collections::BTreeMap<&str, usize> =
        voices.iter().enumerate().map(|(i, v)| (v.name.as_str(), i)).collect();

    let mut out: Vec<Option<Load>> = (0..n).map(|_| None).collect();
    let mut feeds_someone = vec![false; n];
    let mut feeds: Vec<Vec<Feed>> = (0..n).map(|_| Vec::new()).collect();
    let mut edges: Vec<(usize, usize)> = Vec::new();
    // What a send of `name` carries; the sound is `wide` lanes.
    let load = |carry: &Carry, wide: usize, name: &str| -> Result<Load, BuildError> {
        let mask = carry.mask.and_then(|m| module.patterns.get(m.0.0 as usize)).map(|def| {
            crate::pattern_build::build_pattern_f32(&def.expr, crate::pattern_build::AtomRole::Value)
                .map_err(|e| pattern_error(e, format!("mask pattern build error for `{name}`")))
        });
        let sides = match carry.pan {
            None => (1.0, 1.0),
            Some(p) if wide == 1 => equal_power_pan(p),
            Some(p) => stereo_balance(p),
        };
        Ok(Load { gain: carry.gain, mask: mask.transpose()?, sides })
    };

    for sb in module.schedule.iter().flat_map(|s| &s.bindings) {
        let ScheduleNode::Route { source, target } = &sb.node;
        let (from, name, carry) = match source {
            RouteSource::Process { name, carry, .. } => match idx_of.get(name.as_str()) {
                Some(&src) => (Some(src), name.as_str(), carry),
                None => continue,
            },
            RouteSource::Live { carry } => (None, "live", carry),
            RouteSource::Pattern { .. } | RouteSource::Signal { .. } => continue,
        };
        let load = load(carry, from.map_or(1, |src| oa[src]), name)?;
        match (from, target) {
            (Some(src), RouteTarget::Out) => {
                if out[src].replace(load).is_some() {
                    return Err(BuildError::Arrangement(format!("process `{name}` has two sends to `out`")));
                }
            }
            (_, RouteTarget::Input { name, port_idx, .. }) => {
                let Some(&tgt) = idx_of.get(name.as_str()) else { continue };
                feeds[tgt].push(Feed { port: *port_idx as usize, from, load });
                if let Some(src) = from {
                    feeds_someone[src] = true;
                    edges.push((src, tgt));
                }
            }
            // A send never targets a `Voice` or a `Param`: those take patterns and signals.
            _ => {}
        }
    }
    // The host's input is added last, so that a sum is the same whichever line is first.
    feeds.iter_mut().for_each(|feeds| feeds.sort_by_key(|feed| feed.from.is_none()));

    // Each port's first engine lane and lane count, from the declared widths.
    let ports: Vec<Vec<(usize, usize)>> = module
        .exports
        .processes
        .iter()
        .map(|p| {
            let mut lane = 0;
            p.inputs
                .iter()
                .map(|&w| {
                    lane += w as usize;
                    (lane - w as usize, w as usize)
                })
                .collect()
        })
        .collect();

    let topo = toposort(n, &edges).ok_or_else(|| {
        BuildError::Arrangement(
            "the routing has a cycle — audio feedback across processes is not \
             allowed; use a body-local `feedback { … }` block instead"
                .into(),
        )
    })?;

    let events = |v: &VoiceSlot| [v.note_param_idx, v.gate_param_idx, v.trig_param_idx];
    let bus: Vec<bool> = voices.iter().zip(&in_arity).map(|(v, &a)| a > 0 && events(v) == [None; 3]).collect();
    let mut reaches_out: Vec<bool> = out.iter().map(Option::is_some).collect();
    for &v in topo.iter().rev() {
        if bus[v] && reaches_out[v] {
            feeds[v].iter().filter_map(|feed| feed.from).for_each(|s| reaches_out[s] = true);
        }
    }

    let max_in_arity = in_arity.iter().copied().max().unwrap_or(0);
    let capture = |i: usize| filled(0.0, if feeds_someone[i] { block.saturating_mul(oa[i].max(1)) } else { 0 });
    let capture = (0..n).map(capture).collect::<Result<_, _>>()?;
    // Zeroed: an unfed audio input (`live` with no input) reads silence.
    let in_scratch = filled(0.0, block.saturating_mul(max_in_arity))?;

    Ok(Routing {
        topo,
        capture,
        feeds,
        out,
        bus,
        reaches_out,
        on: vec![true; n],
        fed: vec![false; n],
        runs: module.exports.processes.iter().map(|p| !p.unheard).collect(),
        oa,
        in_arity,
        ports,
        in_scratch,
    })
}

/// A buffer for a query that gives up to `bound` events.
fn events(bound: usize) -> Result<EventBuf<f32>, Full> {
    let mut events = EventBuf::new();
    events.try_reserve_exact(bound).map_err(|_| Full(bound * size_of::<fugue_pattern::Event<f32>>()))?;
    Ok(events)
}

/// A pattern that did not build, with where it was built for.
fn pattern_error(e: crate::pattern_build::PatternError, context: String) -> BuildError {
    BuildError::Pattern { message: format!("{context}: {}", e.message), at: e.at }
}

/// Kahn topological sort of `n` voice indices over feedforward `edges`
/// (`(src, tgt)`: src must step before tgt). Returns `None` on a cycle.
/// Ties break by ascending index, so a routing-free arrangement yields the
/// declaration order `0..n` (byte-identical mix order).
#[allow(clippy::indexing_slicing, reason = "both ends of an edge are below `n`")]
fn toposort(n: usize, edges: &[(usize, usize)]) -> Option<Vec<usize>> {
    let mut indeg = vec![0usize; n];
    let mut adj: Vec<Vec<usize>> = vec![Vec::new(); n];
    for &(s, t) in edges {
        if s == t {
            return None; // a self-edge is a (degenerate) cycle
        }
        indeg[t] += 1;
        adj[s].push(t);
    }
    // Min-first ready set (a BinaryHeap of Reverse, but n is small — a sorted
    // scan keeps it allocation-light and deterministic).
    let mut ready: Vec<usize> = (0..n).filter(|&i| indeg[i] == 0).collect();
    let mut order = Vec::with_capacity(n);
    while !ready.is_empty() {
        ready.sort_unstable();
        let v = ready.remove(0);
        order.push(v);
        for &t in &adj[v] {
            indeg[t] -= 1;
            if indeg[t] == 0 {
                ready.push(t);
            }
        }
    }
    if order.len() == n { Some(order) } else { None }
}

/// Extract the subgraph of `signal` reachable backward from `roots` as a
/// standalone `Graph`. Voice subgraphs inside a merged `module.signal`
/// are disjoint (no cross-voice edges), so the backward reach from one
/// voice's output roots collects exactly that voice's nodes — the
/// per-voice `Graph`, with node ids renumbered densely. `inputs`
/// are the voice's input lanes, kept whether or not the body reads them. `None` if it
/// takes more nodes than are `left`.
#[allow(clippy::indexing_slicing, reason = "node ids are in range (V01)")]
fn subgraph(g: &Graph, incoming: &EdgesBy, roots: &[NodeId], inputs: &[NodeId], left: &mut usize) -> Option<Graph> {
    let mut keep = vec![false; g.nodes.len()];
    inputs.iter().for_each(|id| keep[id.idx()] = true);
    let mut stack: Vec<NodeId> = roots.to_vec();
    while let Some(id) = stack.pop() {
        if !core::mem::replace(&mut keep[id.idx()], true) {
            stack.extend(incoming.of(id).iter().map(|e| e.from));
        }
    }

    // Renumber kept nodes densely, preserving their relative order.
    let mut new_id = vec![NodeId(0); g.nodes.len()];
    let kept = keep.iter().filter(|k| **k).count();
    *left = left.checked_sub(kept)?;
    let mut nodes = Vec::with_capacity(kept);
    for n in g.nodes.iter().filter(|n| keep[n.id.idx()]) {
        let id = NodeId(nodes.len() as u32);
        new_id[n.id.idx()] = id;
        nodes.push(Node { id, ..n.clone() });
    }
    // Its own edges, and no copy of them all first: that would leave a hole as long as they are
    // above each voice's graph, where little of what is built later fits.
    let own = || g.edges.iter().filter(|e| keep[e.from.idx()] && keep[e.to.idx()]);
    let mut edges = Vec::with_capacity(own().count());
    edges.extend(own().map(|e| fugue_module::Edge { from: new_id[e.from.idx()], to: new_id[e.to.idx()], ..*e }));
    // The surviving `Op::Input` nodes in port order, so the engine's
    // `input_arity` matches and `inputs[idx]` resolves (docs/DESIGN.md §3).
    let mut inputs: Vec<(u32, NodeId)> = nodes
        .iter()
        .filter_map(|n| match n.op {
            fugue_module::Op::Input { idx } => Some((idx, n.id)),
            _ => None,
        })
        .collect();
    inputs.sort_by_key(|(idx, _)| *idx);
    Some(Graph {
        nodes,
        edges,
        inputs: inputs.into_iter().map(|(_, id)| id).collect(),
        outputs: roots.iter().map(|r| new_id[r.idx()]).collect(),
    })
}

/// The denominator of the cycle grid ([`float_to_cycle`]).
pub(crate) const GRID: i64 = 1 << 24;

/// Convert an `f64` cycle position to an exact `Cycle` via a fixed
/// denominator, [`GRID`]: at 48 kHz one step is 0.69 samples over the tempo in bpm,
/// which is 0.0007 of one at the 1000 bpm limit, a hundredth at 69 bpm and more than
/// one under 0.69. The rounding is the same at every point of the
/// song, so a block boundary falls on the same quantised cycle whichever
/// block it closes or opens (`a_day_into_the_session_every_wire_lands_on_the_same_sample`).
#[inline]
pub(crate) fn float_to_cycle(x: f64) -> Cycle {
    Cycle::new(math::round64(x * GRID as f64) as i64, GRID)
}

/// Resolve what routes write to this voice's params over the run `frames`, each
/// value on its own sample. `targets` is the voice's contiguous slice of the
/// sorted `param_targets`, so there is no cross-voice
/// scan; `engines` are the voice's (they share one manifest).
///
/// A value driver is a step function of the sample: `"0.9 0 0 0.6" -> bass.accent`
/// must step on the beat, not at whatever offset the host's buffer starts, so
/// that the render does not depend on the buffer size
/// (`fugue-eval/tests/block_exactness.rs`). Each driver's S&H value was resolved
/// to a `(frame, value)` step list in the prologue (docs/DESIGN.md §13 P3); here it advances
/// a cursor and reads the register. A driver is consumed by exactly one
/// target, so its cursor advances once per frame.
///
/// Writes only when the value moves, and only a value the param takes: one out
/// of range leaves the last good one. A `vel` is held to 0 to 1, as a key's is.
#[allow(clippy::indexing_slicing, reason = "a driver is a place `assemble` read off its list, a signal has a value a frame, `cursor` is checked")]
fn write_param_targets(
    targets: &mut [ParamTarget],
    value_mods: &mut [ParamMod],
    signal_mods: &[SignalMod],
    engines: &[Engine],
    frames: core::ops::Range<usize>,
) {
    for pt in targets.iter_mut() {
        pt.writes = [f32::NAN; RUN];
        pt.steps = false;
        for (f, write) in frames.clone().zip(&mut pt.writes) {
            let value = match pt.driver {
                Driver::Value(i) => {
                    let m = &mut value_mods[i];
                    // Advance the S&H register to frame `f` (steps ascending, `f`
                    // monotonic), holding it between steps.
                    while m.cursor < m.steps.len() && m.steps[m.cursor].0 as usize <= f {
                        m.reg = m.steps[m.cursor].1;
                        m.cursor += 1;
                        pt.steps = true;
                    }
                    m.reg
                }
                Driver::Signal(i) => {
                    let value = signal_mods[i].values[f];
                    pt.turns.see(value);
                    value
                }
            };
            let value = match pt.waits {
                true if value.is_nan() => pt.last,
                true => value.clamp(0.0, 1.0),
                false => value,
            };
            // `last` starts as NaN, and `NaN != x` is true, so the first write
            // always lands.
            if value != pt.last {
                pt.last = value;
                if !pt.waits && let Some(value) = engines.first().and_then(|e| e.admitted(pt.param_idx, value)) {
                    *write = value;
                }
            }
        }
    }
}

/// Poly silence detector (docs/DESIGN.md §3.4): a released slot frees once its
/// output has stayed below `SILENCE_FLOOR` (−80 dB) on every sample for
/// `SILENCE_HOLD_SECONDS` in a row — its release has rung out. A run of quiet
/// samples, not one quiet sample, so a zero crossing mid-release does not free
/// it; counted in samples, not blocks, so the reclaim lands on the same sample
/// at any host block size.
const SILENCE_FLOOR: f32 = 1.0e-4;
const SILENCE_HOLD_SECONDS: f32 = 0.05;

#[cfg(test)]
mod tests;
