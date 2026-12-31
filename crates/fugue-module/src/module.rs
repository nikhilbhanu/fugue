//! `Module` — the primary IR.
//!
//! A `.fugue` file is a `Module`. It carries:
//!
//! - The signal-tier dataflow (`Patch`, the graph);
//! - Optional `Schedule` for the routing tier;
//! - Pattern definitions (`PatternDef` over `PatternExpr`);
//! - A `Transport`.
//!
//! The Module is the contract: the surface frontend produces it, every backend
//! (`fugue-eval`, `fugue-wasm`) consumes it; `fugue_validate::to_faust` reads
//! only a `Patch`. It is a plain value, in memory or as bytes ([`crate::wire`]).

use alloc::{boxed::Box, string::String, vec::Vec};
use crate::{Patch, SourceLoc};

// ── Identity ────────────────────────────────────────────────────────────

/// Identifies an item inside a module.
#[derive(Debug, Clone, PartialEq, Eq, Hash)]
pub struct ItemId {
    /// Per-module symbol slot. Stable for the module's lifetime.
    pub local: LocalSymbolId,
}

/// Per-module symbol slot. Index into the module's exports table.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub struct LocalSymbolId(pub u32);

// ── Pattern IR ──────────────────────────────────────────────────────────

/// A constant pattern value — what `PatternExpr::Pure` carries. The lowerer
/// builds one only for a combinator's constant operand (the `octave(k)`
/// factor, a bare `n(0)` index); quoted atoms stay in `PatternExpr::Mini`.
#[derive(Debug, Clone, PartialEq)]
pub enum PatternAtom {
    /// A real-valued constant (`2^k` for `octave(k)`).
    Real { value: f64 },
    /// An integer constant (`n(0)`).
    Int { value: i64 },
}

/// Cycle position as a rational, so `fast(3/2)` and `slow(7/8)` are exact.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub struct Cycle {
    pub num: i64,
    pub den: i64,
}

/// Symbolic pattern expression: a quote (`Mini`) under the `|>` combinators
/// applied to it. The engine builds a runnable pattern from this tree.
#[derive(Debug, Clone, PartialEq)]
pub enum PatternExpr {
    Pure { atom: PatternAtom },
    /// `cat` — one child per cycle (Tidal-canonical).
    Cat { children: Vec<PatternExpr> },
    Stack { children: Vec<PatternExpr> },
    Fast { factor: Cycle, child: Box<PatternExpr> },
    Slow { factor: Cycle, child: Box<PatternExpr> },
    /// Shift events later in time by `amount` cycles (negative = earlier).
    /// `late`/`early`, and the building block of `off`/`iter` (§2.4).
    Shift { amount: Cycle, child: Box<PatternExpr> },
    Every { period: u32, transform: Box<PatternExpr>, child: Box<PatternExpr> },
    Rev { child: Box<PatternExpr> },
    /// Drop inner events with probability `prob` (cycle-stable, src-keyed —
    /// see `fugue_pattern::Degrade`). `degrade` lowers to `prob = 0.5`;
    /// `degrade_by(p)` carries the explicit `p`.
    Degrade { prob: f64, child: Box<PatternExpr> },
    /// Hold each note for `factor` of the time it had: the end of the gate moves
    /// and nothing else does.
    Legato { factor: Cycle, child: Box<PatternExpr> },
    /// Mini-notation string awaiting late parse. `offset` is
    /// `Some(absolute `.fugue` byte offset of `source`'s first character)` —
    /// the byte just after the opening quote — threaded into the late parse so
    /// each atom's event carries an absolute source span; this is what lets the
    /// playground highlight a quote nested inside a combinator tree
    /// (`"…" |> voicing`), where the enclosing `PatternDef`'s span would point
    /// at the wrong place. It is `None` when `source` doesn't map 1:1 onto its
    /// quoted bytes (the literal contained escapes), so no reliable span exists
    /// and highlighting is disabled for that quote.
    ///
    /// `places` is empty when `source` is the quote as written. When the
    /// compiler wrote steps out in it (`a(3,8)`), it has an entry for each atom
    /// but `~`: which atom of the written quote it is, rests counted, and its
    /// byte there. So a copy draws its `?`, lights up and errs as the atom it
    /// is a copy of.
    Mini { source: String, offset: Option<u32>, places: Vec<(u32, u32)> },
    /// Numeric lift by a constant operand — `octave(k)` is `Lift2{Mul, base,
    /// Pure(2^k)}`, the only lift the lowerer builds.
    Lift2 { op: LiftOp, lhs: Box<PatternExpr>, rhs: Box<PatternExpr> },
    /// `child |> scale("C:minor")` — map each value (a scale degree) to a pitch
    /// (docs/DESIGN.md §2). `tonic_midi` is the resolved root MIDI note; `steps`
    /// one octave of semitone offsets. The runtime maps degree d → midi
    /// `tonic + steps[d mod n] + 12·⌊d/n⌋` → Hz. Resolved at lowering (so an
    /// unknown scale errors at the offending byte, §1.4), not late-parsed.
    ScaleDeg {
        tonic_midi: f64,
        steps: Vec<i64>,
        child: Box<PatternExpr>,
    },
    /// `chords |> voicing` — expand each chord atom (`Bbm9`, `Cmaj7`) in
    /// `child` into a stack of its chord-tone notes over the chord's own span
    /// (docs/DESIGN.md §2.2). The runtime parses `child` as a `Pattern<Chord>` and
    /// squeeze-binds each chord to N simultaneous note onsets — which the poly
    /// voice pool turns into N voices. `child` is the chord quote.
    Voicing { child: Box<PatternExpr> },
    /// `chords |> n(i)` — select chord-tone `i` from the current chord
    /// (docs/DESIGN.md §2.2). `index` is the index pattern (`n(0)` → a constant;
    /// `n("0 4 2")` → a quote), structured over `child` (a chord quote): at
    /// each index onset the current chord's `i`-th tone (octave-wrapping) is
    /// emitted. `n(0)` is the root.
    ChordTone { index: Box<PatternExpr>, child: Box<PatternExpr> },
    /// `child |> swing_by(x, n)` — swing feel: in an n-subdivision frame, delay
    /// the off-beat (second half of each pair) by `x` cycles (docs/DESIGN.md
    /// §2.4). `swing(n)` lowers here with `x = 1/3`. Rational-exact; runs
    /// `fugue_pattern::swing_by` (Tidal-pinned, `oracle_swing_by`).
    SwingBy { x: Cycle, n: i64, child: Box<PatternExpr> },
    /// `child |> chunk(n, f)` — divide each cycle into `n` slots and apply the
    /// transform `f` to one slot, the slot advancing each cycle (docs/DESIGN.md
    /// §2.4). `transform` is `f(child)` already applied (like `Every`); the
    /// runtime masks it to the advancing window. Runs `fugue_pattern::chunk`
    /// (Tidal-pinned, `oracle_within_chunk`).
    Chunk { n: i64, transform: Box<PatternExpr>, child: Box<PatternExpr> },
}

impl PatternExpr {
    pub fn children(&self) -> Vec<&PatternExpr> {
        use PatternExpr::*;
        match self {
            Pure { .. } | Mini { .. } => vec![],
            Cat { children } | Stack { children } => children.iter().collect(),
            Fast { child, .. }
            | Slow { child, .. }
            | Shift { child, .. }
            | Rev { child }
            | Degrade { child, .. }
            | Legato { child, .. }
            | ScaleDeg { child, .. }
            | Voicing { child }
            | SwingBy { child, .. } => vec![child],
            Every { transform: a, child: b, .. }
            | Chunk { transform: a, child: b, .. }
            | Lift2 { lhs: a, rhs: b, .. }
            | ChordTone { index: a, child: b } => vec![a, b],
        }
    }

    /// The nodes in the tree, a quote with steps written out counted as its atoms.
    pub fn size(&self) -> usize {
        let own = if let Self::Mini { places, .. } = self { places.len().max(1) } else { 1 };
        own + self.children().into_iter().map(Self::size).sum::<usize>()
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum LiftOp {
    /// `*` by a constant (`octave`).
    Mul,
}

/// A pattern declaration at module scope (`p hits = "1 ~ ~ 1 ~ ~ 1 ~"`).
#[derive(Debug, Clone, PartialEq)]
pub struct PatternDef {
    pub id: PatternId,
    pub name: String,
    pub expr: PatternExpr,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub struct PatternId(pub u32);

// ── Schedule IR ─────────────────────────────────────────────────────────

/// The routing tier.
#[derive(Debug, Clone, PartialEq, Default)]
pub struct Schedule {
    pub bindings: Vec<ScheduleBinding>,
    /// Signal expressions referenced by `RouteSource::Signal`
    /// (docs/DESIGN.md §3.3).
    pub signals: Vec<SignalDef>,
}

/// A signal expression at module scope (`800Hz + motion*500Hz`),
/// referenced by [`RouteSource::Signal`]. The expression is lowered to a
/// standalone [`Patch`] with file-scope signal bindings inlined (two routes
/// reading `motion` get two phase-locked LFOs — bit-identical, so "one LFO
/// breathing two filters" holds). The arrangement builds an `Engine` from it
/// and reads its output at every sample (docs/DESIGN.md §3.3).
#[derive(Debug, Clone, PartialEq)]
pub struct SignalDef {
    pub id: SignalId,
    pub patch: Patch,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub struct SignalId(pub u32);

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub struct SignalRef(pub SignalId);

#[derive(Debug, Clone, PartialEq)]
pub struct ScheduleBinding {
    /// Identity for hot-swap state retention. Keyed on the route target;
    /// editing the source (mini-notation / `|>` combinators) re-queries the
    /// same binding, so the voice/param state survives the edit.
    pub identity: BindingIdentity,
    pub node: ScheduleNode,
    /// The route's source as written: `"200 800" |> fast(2)`, `kick * drums`,
    /// `700Hz + motion*450Hz`. `None` for a hand-built module.
    pub span: Option<SourceLoc>,
}

#[derive(Debug, Clone, PartialEq, Eq, Hash)]
pub struct BindingIdentity {
    pub target: RouteTarget,
}

#[derive(Debug, Clone, PartialEq)]
pub enum ScheduleNode {
    /// `SOURCE -> TARGET` — the patchbay edge (docs/DESIGN.md §1, §3). A
    /// pattern driving a voice and a value pattern sample-and-held into a
    /// param (§3.2) are both routes; the `RouteTarget` tells them apart.
    Route {
        source: RouteSource,
        target: RouteTarget,
    },
}

/// What feeds a route (docs/DESIGN.md §3). A pattern drives a voice
/// or modulates a param; a process output is an inter-voice / sidechain / master
/// send; a signal expression modulates a param at every sample.
///
/// (`Eq`/`Hash` are intentionally *not* derived — a [`Carry`] holds an `f32`
/// gain. The source is never used as a hash key; `BindingIdentity` keys on the
/// target alone.)
#[derive(Debug, Clone, PartialEq)]
pub enum RouteSource {
    /// A pattern source — a `"quote"` or a `|>`-composed combinator tree.
    Pattern { pattern: PatternRef },
    /// A process output (docs/DESIGN.md §3.1, §17): the audio of a voice, feeding
    /// inter-voice routing (`epiano -> space`), sidechain (`kick -> bass.duck`),
    /// or the master (`bass -> out`).
    Process {
        process: ItemRef,
        name: String,
        carry: Carry,
    },
    /// A signal expression (`800Hz + motion*500Hz`), routed to a
    /// param (§3.3). Lowered to a standalone signal graph in `Schedule.signals`;
    /// the arrangement builds an `Engine` from it and samples its output at
    /// every sample.
    Signal { signal: SignalRef },
    /// The host's live input (`live -> fx.in`): one channel, silent while the
    /// host has none. Targets an [`RouteTarget::Input`] only.
    Live { carry: Carry },
}

/// What one send does to the sound on its way: `keys * 0.5 * "<1 0>" |> pan(0.2) -> out`.
#[derive(Debug, Clone, PartialEq)]
pub struct Carry {
    pub gain: f32,
    /// A second gain, which steps: the value of the event that sounds, and 0 where
    /// none does.
    pub mask: Option<PatternRef>,
    /// −1 hard left, 0 the middle, 1 hard right: a mono sound is placed with equal
    /// power, 3 dB down in the middle, and a stereo one balanced. `None` leaves it as
    /// it is. Only into `out` or a port of two lanes.
    pub pan: Option<f32>,
}

/// Where a route lands — carries `(instance, port)` identity (docs/DESIGN.md
/// §3.1). The instance is `process` (a voice index in the merged
/// signal); the port is the variant + its name. Same pattern, same target →
/// same hot-swap binding.
#[derive(Debug, Clone, PartialEq, Eq, Hash)]
pub enum RouteTarget {
    /// `-> voice` — the voice's event port (gate, plus optional `note` pitch
    /// when the process declares one). `name` is the voice name (diagnostics +
    /// identity).
    Voice { process: ItemRef, name: String },
    /// `-> voice.param` — a named param on `process`, sample-and-held (§3.2).
    /// `param` is the param's address (`bass.cut`); `name` the
    /// owning voice (the instance whose engine reads it — never broadcast).
    Param {
        process: ItemRef,
        name: String,
        param: String,
    },
    /// `-> voice.port` where `port` is a declared audio-input port — an
    /// inter-voice audio wire or sidechain feed (docs/DESIGN.md §3.1, §6). `port`
    /// is the audio-input name (diagnostics + identity); `port_idx` its index
    /// among the target voice's audio-input ports (resolved at lowering; the
    /// engine lane follows from `ExportedProcess::inputs`). The source's
    /// per-block audio is fed into that input before the target voice steps.
    Input {
        process: ItemRef,
        name: String,
        port: String,
        port_idx: u32,
    },
    /// `-> out` — the stereo master sink (docs/DESIGN.md §3.5). A voice with
    /// no route here, its own or through others, is not heard.
    Out,
}

#[derive(Debug, Clone, PartialEq, Eq, Hash)]
pub struct ItemRef(pub ItemId);

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub struct PatternRef(pub PatternId);

// ── Transport ───────────────────────────────────────────────────────────

#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Transport {
    pub bpm: f32,
    pub beats_per_cycle: u32,
}

// ── Exports ─────────────────────────────────────────────────────────────

/// The module's top-level bindings.
#[derive(Debug, Clone, PartialEq, Default)]
pub struct Exports {
    pub processes: Vec<ExportedProcess>,
}

#[derive(Debug, Clone, PartialEq)]
pub struct ExportedProcess {
    pub local: LocalSymbolId,
    pub name: String,
    pub patch_node_root: crate::NodeId,
    /// Polyphony pool size (docs/DESIGN.md §3.4). `1` is monophonic.
    pub voices: u32,
    /// Lane count of each audio-input port, in declaration order: 1 for
    /// `audio`, 2 for `(audio, audio)` (docs/DESIGN.md §17). The voice owns
    /// that many consecutive entries of `signal.graph.inputs`.
    pub inputs: Vec<u32>,
    /// The `param.*` declarations of the body, in source order.
    pub knobs: Vec<ExportedKnob>,
    /// Whether its sound goes nowhere: it is sent neither to `out` nor into a port of a
    /// process that is heard. The compiler says so and the engine does not step it,
    /// unless it takes over in a hot swap from one that did.
    /// `false` in a hand-built module steps it, sent or not.
    pub unheard: bool,
    /// The library item it was written out from (`drums.kick`): a hot swap
    /// from one item to another under one name carries nothing.
    pub item: Option<String>,
    /// The whole `process` definition. `None` for a hand-built module.
    pub span: Option<SourceLoc>,
}

/// A knob; its range, unit and default are the
/// [`ParamSpec`](crate::ParamSpec) of the same `param`.
#[derive(Debug, Clone, PartialEq)]
pub struct ExportedKnob {
    /// Its address (`bass.cut`), unique in the module.
    pub param: String,
    /// The whole declaration, from its name to its default or smoothing. A
    /// library item's knob: its entry in the braces, or with none there the
    /// item's name on the line.
    pub span: SourceLoc,
}

// ── Module ──────────────────────────────────────────────────────────────

/// A `.fugue` file.
#[derive(Debug, Clone, PartialEq)]
pub struct Module {
    pub exports: Exports,
    pub signal: Patch,
    pub patterns: Vec<PatternDef>,
    pub schedule: Option<Schedule>,
    pub transport: Option<Transport>,
}

impl Module {
    /// A minimal module wrapping a signal graph: the lowerer builds the
    /// `Patch`, this lifts it into a `Module` with an empty routing tier.
    pub fn from_patch(signal: Patch) -> Self {
        Self {
            exports: Exports::default(),
            signal,
            patterns: Vec::new(),
            schedule: None,
            transport: None,
        }
    }
}
