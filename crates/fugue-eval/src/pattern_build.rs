//! Build a runnable `Arc<dyn Pattern<f32>>` from the IR's structured
//! `PatternExpr` (docs/DESIGN.md §8 step 2).
//!
//! The pattern IR (`fugue_module::PatternExpr`) is a structured tree — `Every`,
//! `Cat`, `Fast`, `Rev`, … — over mini-notation quotes (`Mini`). This turns
//! it into the pattern engine's combinators, so the `|>` pipelines the
//! surface lowers (`"1 ~ 1 ~" |> every(4, rev)` ⇒ `Every { transform:
//! Rev{base}, child: base }`) become runnable patterns.
//!
//! Scope: the gate/value path is `f32`, so every atom maps to a scalar
//! (`~` ⇒ no event). The match is exhaustive over `PatternExpr`. The §2.4
//! derived combinators (`off`/`palindrome`/`iter`/…) lower to the structural
//! primitives (`Stack`/`Cat`/`Shift`/…), so they need no node of their own.
//!
//! **No query allocates** (N4): the arrangement reserves each query buffer
//! to the tree's [`event_bound`], and every node here appends to that
//! buffer. The value maps (`octave`, `scale`) rewrite their child's events
//! in place, and the chord nodes (`voicing`, `n`) carry a chord as an index
//! into a table built with the pattern, so their child's events are `f32`s
//! that land in the same buffer.

use fugue_kernel::math;
use alloc::{string::String, vec::Vec};
use alloc::sync::Arc;

use fugue_module::module::{Cycle as IrCycle, LiftOp, PatternAtom, PatternExpr};
use fugue_pattern::combinators as pc;
use fugue_pattern::mininotation::{Token, each_token};
use fugue_pattern::{Cycle, EventBuf, ONE_DROP, Pattern, State};
use fugue_tonal::Chord;

/// An f32 pattern, the gate/value carrier the arrangement queries per block.
type PatF32 = Arc<dyn Pattern<f32>>;

pub use fugue_tonal::AtomRole;

fn ir_cycle(c: IrCycle) -> Cycle {
    Cycle::new(c.num, c.den)
}

/// A constant pattern atom's scalar value.
fn atom_value(a: &PatternAtom) -> f32 {
    match a {
        PatternAtom::Real { value } => *value as f32,
        PatternAtom::Int { value } => *value as f32,
    }
}

/// Why a pattern did not build: the reason, and the absolute `.fugue` byte
/// offset of the offending atom when the quote has one.
#[derive(Debug, Clone, PartialEq)]
pub struct PatternError {
    pub message: String,
    pub at: Option<u32>,
}

impl PatternError {
    fn new(message: impl Into<String>) -> Self {
        Self { message: message.into(), at: None }
    }

    /// A mini-notation error, placed in the source when the quote is.
    fn mini(e: fugue_pattern::mininotation::ParseError, offset: Option<u32>) -> Self {
        Self { message: e.msg, at: offset.map(|o| o.wrapping_add(e.pos as u32)) }
    }
}

impl core::fmt::Display for PatternError {
    fn fmt(&self, f: &mut core::fmt::Formatter<'_>) -> core::fmt::Result {
        match self.at {
            Some(at) => write!(f, "{} (source byte {at})", self.message),
            None => f.write_str(&self.message),
        }
    }
}

/// Build a runnable f32 pattern from a structured `PatternExpr`. `role` selects how a
/// `Mini` string's atoms are read (see [`AtomRole`]).
pub fn build_pattern_f32(expr: &PatternExpr, role: AtomRole) -> Result<PatF32, PatternError> {
    let rec = |e: &PatternExpr, role: AtomRole| build_pattern_f32(e, role);
    Ok(match expr {
        // Pure is only synthesized in `Value`/constant positions (the octave
        // factor, a bare `n(0)` index) — never a drive root — so its `0` stays
        // the number.
        PatternExpr::Pure { atom } => Arc::new(pc::pure(atom_value(atom))),
        PatternExpr::Cat { children } => {
            Arc::new(pc::cat(children.iter().map(|c| rec(c, role)).collect::<Result<_, _>>()?))
        }
        PatternExpr::Stack { children } => {
            Arc::new(pc::stack(children.iter().map(|c| rec(c, role)).collect::<Result<_, _>>()?))
        }
        PatternExpr::Fast { factor, child } => Arc::new(pc::fast(ir_cycle(*factor), rec(child, role)?)),
        PatternExpr::Slow { factor, child } => Arc::new(pc::slow(ir_cycle(*factor), rec(child, role)?)),
        // Shift later by `amount` (negative = earlier); `late` carries the sign.
        PatternExpr::Shift { amount, child } => Arc::new(pc::late(ir_cycle(*amount), rec(child, role)?)),
        PatternExpr::Rev { child } => Arc::new(pc::rev(rec(child, role)?)),
        PatternExpr::Legato { factor, child } => Arc::new(pc::legato(ir_cycle(*factor), rec(child, role)?)),
        // The notes of a written chord have a site each, and are dropped together
        // all the same, as the tones of a voiced one are.
        PatternExpr::Degrade { prob, child } => match chords_and_drops(child) {
            (0, _) => Arc::new(pc::degrade_by(*prob as f32, rec(child, role)?)),
            (_, drops) => Arc::new(pc::degrade_chord(*prob as f32, 0, drops, rec(child, role)?)),
        },
        // `every n f` — the per-cycle conditional. The IR carries the transform
        // already applied to the child (`transform = f(child)`); the builder
        // picks it on the `c % period == 0` cycles, the plain child otherwise
        // (Tidal's `when`). period 0 never applies (a no-op overlay).
        PatternExpr::Every { period, transform, child } => {
            let n = *period as i64;
            let transformed = rec(transform, role)?;
            let base = rec(child, role)?;
            Arc::new(pc::when(
                move |c| n > 0 && c.rem_euclid(n) == 0,
                move |_| transformed,
                base,
            ))
        }
        PatternExpr::Mini { source, offset, places } => fugue_pattern::mininotation::parse_located::<f32, _>(
            source,
            *offset,
            places,
            |atom| role.read(atom),
        )
        .map_err(|e| PatternError::mini(e, *offset))?,
        // `Lift2 { Mul, lhs, Pure k }` — `octave(k)`'s `× 2^k` — is a value
        // map over the lhs. The lowerer only ever puts a constant on the
        // right; anything else is refused.
        PatternExpr::Lift2 { op, lhs, rhs } => {
            let l = rec(lhs, role)?;
            let PatternExpr::Pure { atom } = rhs.as_ref() else {
                return Err(PatternError::new(
                    "a pattern `*` takes a constant right-hand side (`octave(k)`)",
                ));
            };
            let k = atom_value(atom);
            let LiftOp::Mul = op;
            Arc::new(MapF32 { inner: l, f: move |v: f32| v * k })
        }
        // `child |> scale("C:minor")` — each value is a scale degree, mapped to
        // a pitch in Hz (docs/DESIGN.md §2). The child is a **numeric** degree
        // stream, so it builds in `Value` role: degree `0` is the tonic. On a gate pattern the pitch is discarded.
        // `steps` is owned by the closure (the IR node is dropped after build).
        PatternExpr::ScaleDeg { tonic_midi, steps, child } => {
            let base = rec(child, AtomRole::Value)?;
            let tonic = *tonic_midi;
            let steps = steps.clone();
            Arc::new(MapF32 {
                inner: base,
                f: move |v: f32| {
                    let midi = fugue_tonal::scale_degree(math::round(v) as i64, tonic, &steps);
                    fugue_tonal::midi_to_freq(midi) as f32
                },
            })
        }
        // `chords |> voicing` — each chord becomes a stack of its tones over the
        // chord's own span, so the N tones onset together; the poly pool turns
        // those N simultaneous onsets into N voices (§3.4). Value mode
        // carries each tone's Hz (latched into the slot's `note`); gate mode
        // carries unit triggers.
        PatternExpr::Voicing { child } => {
            Arc::new(ChordVoicing { chords: build_chords(child)?, gate: role.is_gate() })
        }
        // `chords |> n(i)` — select chord-tone `i` from the current chord,
        // structured over the index pattern (Tidal's `appLeft`: the index side
        // carries the rhythm, the chord is sampled at each index onset). `n(0)`
        // is the root. The index is numeric (`Value` role) regardless of the
        // outer role — index `0` selects tone 0, it does not rest.
        PatternExpr::ChordTone { index, child } => Arc::new(ChordTone {
            index: rec(index, AtomRole::Value)?,
            chords: build_chords(child)?,
            gate: role.is_gate(),
        }),
        // swing_by(x, n) — delay the off-beat of each subdivision pair by `x`
        // (Tidal-pinned, `oracle_swing_by`). `swing(n)` reaches here too.
        PatternExpr::SwingBy { x, n, child } => Arc::new(pc::swing_by(ir_cycle(*x), *n, rec(child, role)?)),
        // chunk(n, f) — apply `transform` (= f(child)) to the advancing per-cycle
        // window. The closure returns the pre-applied transform; `pc::chunk`'s
        // internal `within` masks it to each slot (Tidal-pinned,
        // `oracle_within_chunk`).
        PatternExpr::Chunk { n, transform, child } => {
            let t = rec(transform, role)?;
            let base = rec(child, role)?;
            Arc::new(pc::chunk(*n, move |_| t.clone(), base))
        }
    })
}

/// How many `,` there are in the tree's quotes, and how many drops in the tree.
fn chords_and_drops(expr: &PatternExpr) -> (u32, u32) {
    let own = match expr {
        PatternExpr::Mini { source, .. } => fugue_pattern::mininotation::chords_and_drops(source),
        PatternExpr::Degrade { .. } => (0, 1),
        _ => (0, 0),
    };
    expr.children().into_iter().map(chords_and_drops).fold(own, |a, b| (a.0 + b.0, a.1 + b.1))
}

/// An `f32 → f32` value map that works in place: the child appends its
/// events to the caller's buffer and the map rewrites their values. The
/// events and their order are `fmap`'s.
struct MapF32<F> {
    inner: PatF32,
    f: F,
}

impl<F: Fn(f32) -> f32 + Send + Sync + 'static> Pattern<f32> for MapF32<F> {
    fn query_into(&self, state: State, out: &mut EventBuf<f32>) {
        let start = out.len();
        self.inner.query_into(state, out);
        for e in out.iter_mut().skip(start) {
            e.value = (self.f)(e.value);
        }
    }
}

/// A chord quote: a pattern whose values index `table`. The chords stay out
/// of the events, so a chord query lands in an `f32` buffer like any other.
struct Chords {
    pattern: PatF32,
    table: Arc<[Chord]>,
}

impl Chords {
    fn chord(&self, value: f32) -> Option<&Chord> {
        self.table.get(value as usize)
    }
}

/// A `voicing` pattern: expand each chord event into one note event per chord
/// tone, all sharing the chord's whole/part span (a struck, voiced chord — N
/// simultaneous onsets the poly pool turns into N voices, §3.4).
///
/// The chord events land in `out` first, each is expanded onto the end, and
/// the chord events are then removed, so the result is in order: every tone
/// of the first chord, then every tone of the second, … The peak is the
/// chords plus their tones (`event_bound` counts both).
struct ChordVoicing {
    chords: Chords,
    /// Value mode emits each tone's Hz (latched into the slot's `note`); gate
    /// mode emits unit triggers — same structure.
    gate: bool,
}

impl Pattern<f32> for ChordVoicing {
    fn query_into(&self, state: State, out: &mut EventBuf<f32>) {
        let start = out.len();
        self.chords.pattern.query_into(state, out);
        let end = out.len();
        for i in start..end {
            let Some(e) = out.get(i).cloned() else { break };
            let Some(chord) = self.chords.chord(e.value) else {
                continue;
            };
            for t in 0..chord.len() as i64 {
                // Every voiced tone shares the chord atom's provenance, so the
                // highlight lights the chord-name token and `?` decorrelates
                // per chord (not per tone).
                let mut tone = e.clone();
                tone.value = if self.gate { 1.0 } else { chord.note_hz(t) as f32 };
                state.put(out, tone);
            }
        }
        out.drain(start..end);
    }
}

/// `chords |> n(i)`: Tidal's `appLeft` of the index pattern over the chords.
/// For each index event, the chords are queried over its part (the rest of a
/// whole, which can be a million cycles, would be cut away) and each chord
/// event there gives one output: the index's
/// whole, the overlap as part, chord tone `i` as value, the index's
/// provenance first. Built in `out` like [`ChordVoicing`]: the index events,
/// then per index event its chord events, compacted to its outputs; the
/// index events are removed at the end. The peak is the index events, the
/// outputs so far and one index event's chords (`event_bound` counts them).
struct ChordTone {
    index: PatF32,
    chords: Chords,
    gate: bool,
}

impl Pattern<f32> for ChordTone {
    fn query_into(&self, state: State, out: &mut EventBuf<f32>) {
        let start = out.len();
        self.index.query_into(state, out);
        let end = out.len();
        for i in start..end {
            let Some(ef) = out.get(i).cloned() else { break };
            let from = out.len();
            self.chords.pattern.query_into(state.with_span(ef.part), out);
            let mut kept = from;
            for j in from..out.len() {
                let Some(ev) = out.get(j).cloned() else { break };
                let Some(part) = ef.part.intersect(&ev.part) else {
                    continue;
                };
                let value = match self.chords.chord(ev.value) {
                    _ if self.gate => 1.0,
                    Some(chord) => chord.note_hz(math::round(ef.value) as i64) as f32,
                    None => continue,
                };
                let Some(o) = out.get_mut(kept) else { break };
                o.whole = ef.whole;
                o.part = part;
                o.value = value;
                o.src = ef.src.or(ev.src);
                // A note has come through its chord's drops too.
                let chord_drops = ev.seed_site.unwrap_or(0) / ONE_DROP * ONE_DROP;
                o.seed_site = ef.seed_site.map(|s| s.wrapping_add(chord_drops)).or(ev.seed_site);
                o.hold = ef.hold;
                kept += 1;
            }
            out.truncate(kept);
        }
        out.drain(start..end);
    }
}

/// Build the *chord-context* highlight pattern for a voice's drive expr, or
/// `None` when the route carries no chord. For a `|> n(...)` route the chord
/// sub-pattern is otherwise sealed inside the chord-tone join and the index
/// atom wins the `src` tie-break, so the chord token never lights; this
/// re-exposes it as an f32 pattern whose events carry the chord-name token's
/// absolute `src` and the chord's whole-cycle span (the value is unused). It
/// is the manifest's `chord` route (`arrangement::RouteKind::Chord`), beside
/// the note route of the index steps.
///
/// `voicing` already self-lights (each tone carries the chord's `src`), so it
/// returns `None`. Timing wrappers (`fast`/`slow`/`shift`/`rev`) are mirrored
/// so the context tracks the same clock; value wrappers (`octave`/`scale`)
/// and `legato` are transparent. Anything else over a chord-tone route
/// falls through to `None`: the index steps still light, the chord name does not.
pub fn build_chord_context(expr: &PatternExpr) -> Result<Option<PatF32>, PatternError> {
    let rec = build_chord_context;
    Ok(match expr {
        PatternExpr::ChordTone { child, .. } => {
            let chords = build_chords(child)?;
            Some(Arc::new(MapF32 { inner: chords.pattern, f: |_| 0.0_f32 }))
        }
        PatternExpr::Lift2 { lhs, .. } => rec(lhs)?,
        PatternExpr::ScaleDeg { child, .. } | PatternExpr::Legato { child, .. } => rec(child)?,
        PatternExpr::Fast { factor, child } => {
            rec(child)?.map(|c| Arc::new(pc::fast(ir_cycle(*factor), c)) as PatF32)
        }
        PatternExpr::Slow { factor, child } => {
            rec(child)?.map(|c| Arc::new(pc::slow(ir_cycle(*factor), c)) as PatF32)
        }
        PatternExpr::Shift { amount, child } => {
            rec(child)?.map(|c| Arc::new(pc::late(ir_cycle(*amount), c)) as PatF32)
        }
        PatternExpr::Rev { child } => rec(child)?.map(|c| Arc::new(pc::rev(c)) as PatF32),
        _ => None,
    })
}

/// Build a chord quote. The `voicing` / `n` verbs parse their source as chord
/// symbols (`Bbm9`, `Cmaj7`), not f32s — so the child must be a mini-notation
/// `Mini` source. All the rhythmic structure
/// (`<…>` alternation, `[…]`) stays inside the quote, parsed like any other.
/// Each chord atom is parsed into `table` and the pattern carries its index.
fn build_chords(expr: &PatternExpr) -> Result<Chords, PatternError> {
    match expr {
        PatternExpr::Mini { source, offset, places } => {
            let mut table = Vec::new();
            let pattern = fugue_pattern::mininotation::parse_located::<f32, _>(source, *offset, places, |atom| {
                // Chord symbols are never rested (`0` isn't a chord); always an event.
                table.push(fugue_tonal::read_chord(atom)?);
                Ok(Some((table.len() - 1) as f32))
            })
            .map_err(|e| PatternError::mini(e, *offset))?;
            Ok(Chords { pattern, table: table.into() })
        }
        _ => Err(PatternError::new("voicing / n expects a chord quote (e.g. `\"<Bbm9 Fm9>\"`)")),
    }
}

/// The most events one query may hold, by [`event_bound`]'s count: a pattern
/// that may hold more is refused when the engine is built. A buffer of so many is
/// 7 MB. No block has time for more: with a bound of 58,320 (`"a3*120"` under
/// five `off(1/8, rev)`) one of 128 frames took 2.7 ms on an M1 Pro, all there
/// is at 48 kHz.
pub const MAX_EVENTS: usize = 1 << 16;

/// Refuse a pattern that a query of `longest` cycles could take past [`MAX_EVENTS`].
pub(crate) fn check_events(expr: &PatternExpr, longest: Cycle) -> Result<(), PatternError> {
    if event_bound(expr, longest) <= MAX_EVENTS {
        return Ok(());
    }
    let message = format!(
        "may play more than {MAX_EVENTS} steps in one block of audio, the most there is room for: \
         take out a layer (`off`, `chunk`, `swing`) or repeat less (`fast`, `*N`)"
    );
    Err(PatternError { message, at: quoted_at(expr) })
}

/// Where the first quote of the tree is in the source.
fn quoted_at(expr: &PatternExpr) -> Option<u32> {
    match expr {
        PatternExpr::Mini { offset, .. } => *offset,
        _ => expr.children().into_iter().find_map(quoted_at),
    }
}

/// How many note events one chord atom fans into under `voicing`. Bounds by the
/// widest `fugue_tonal::Chord` (its private `MAX_CHORD_NOTES`, 8) rather than
/// the 6 the shipped `m11`/`13` vocabulary reaches, so the bound can never
/// undercount an added chord quality.
const VOICING_FANOUT: usize = 8;

/// The most events a query of `expr` over at most `longest` cycles ever has in
/// its buffer, those a combinator reads and then drops included. The arrangement
/// reserves its query buffers to it, so that no query allocates on the audio
/// thread (N4, docs/DESIGN.md §13 "Consumption (`query_into`)"). It may be over, and is never under:
/// `tests/event_bound.rs` counts. Past [`MAX_EVENTS`] it is one more than that.
pub fn event_bound(expr: &PatternExpr, longest: Cycle) -> usize {
    count(expr, Window::CYCLE.faster(longest.num(), longest.den())).peak.min(MAX_EVENTS + 1)
}

/// What a combinator asks its child for: a span of `len` cycles at most, with
/// parts of at most `cycles` cycles in it.
#[derive(Clone, Copy)]
struct Window {
    /// In 2⁻³² of a cycle, rounded up.
    len: u64,
    cycles: usize,
}

impl Window {
    /// One cycle whole, which is what `rev` reads.
    const CYCLE: Window = Window { len: 1 << 32, cycles: 1 };

    /// As long, and it may start anywhere: however short, it can lie across a cycle line.
    fn anywhere(self) -> Self {
        let lines = self.len.div_ceil(Self::CYCLE.len) + 1;
        Window { cycles: usize::try_from(lines).unwrap_or(usize::MAX), ..self }
    }

    /// What of it lies in one cycle, for a combinator that goes cycle by cycle.
    fn in_a_cycle(self) -> Self {
        Window { len: self.len.min(Self::CYCLE.len), cycles: 1 }
    }

    /// What `fast(num / den)` reads for it. Not inlined: a board's program is short of room.
    #[inline(never)]
    fn faster(self, num: i64, den: i64) -> Self {
        let den = u128::from(den.unsigned_abs().max(1));
        // `div_ceil` in one division for its two; the sum is under 2¹²⁸.
        #[allow(clippy::manual_div_ceil)]
        let len = (u128::from(self.len) * u128::from(num.unsigned_abs()) + den - 1) / den;
        Window { len: u64::try_from(len).unwrap_or(u64::MAX), ..self }.anywhere()
    }
}

/// The events of one query: the most in the buffer at any moment, and the most
/// that are left there at its end.
#[derive(Clone, Copy)]
struct Count {
    peak: usize,
    left: usize,
}

impl Count {
    fn of(n: usize) -> Self {
        Count { peak: n, left: n }
    }

    /// This query, then `next` onto the end of the same buffer.
    fn then(self, next: Count) -> Self {
        Count { peak: self.peak.max(self.left.saturating_add(next.peak)), left: self.left.saturating_add(next.left) }
    }

    /// `n` such queries (1 at least), one after the other.
    fn times(self, n: usize) -> Self {
        let before = self.left.saturating_mul(n.saturating_sub(1));
        Count { peak: before.saturating_add(self.peak), left: before.saturating_add(self.left) }
    }

    /// Either query.
    fn or(self, other: Count) -> Self {
        Count { peak: self.peak.max(other.peak), left: self.left.max(other.left) }
    }
}

/// The events of a query of `expr` over `w`: each arm asks its children for the
/// spans that the combinator's `query_into` does. An event dropped on the way
/// (`degrade`, a slot of `chunk`) counts as kept.
fn count(expr: &PatternExpr, w: Window) -> Count {
    match expr {
        PatternExpr::Pure { .. } => Count::of(w.cycles),
        PatternExpr::Mini { source, .. } => Count::of(mini_bound(source).saturating_mul(w.cycles)),
        // One child a cycle: the busiest, every time.
        PatternExpr::Cat { children } => {
            let each = children.iter().map(|c| count(c, w.in_a_cycle()));
            each.fold(Count::of(0), Count::or).times(w.cycles)
        }
        PatternExpr::Every { transform, child, .. } => {
            count(transform, w.in_a_cycle()).or(count(child, w.in_a_cycle())).times(w.cycles)
        }
        PatternExpr::Stack { children } => children.iter().fold(Count::of(0), |sum, c| sum.then(count(c, w))),
        PatternExpr::Fast { factor: k, child } => count(child, w.faster(k.num, k.den)),
        PatternExpr::Slow { factor: k, child } => count(child, w.faster(k.den, k.num)),
        PatternExpr::Shift { child, .. } => count(child, w.anywhere()),
        // Each cycle is read whole, however little of it is asked for.
        PatternExpr::Rev { child } => count(child, Window::CYCLE).times(w.cycles),
        // One event for one.
        PatternExpr::Degrade { child, .. }
        | PatternExpr::Legato { child, .. }
        | PatternExpr::ScaleDeg { child, .. }
        | PatternExpr::Lift2 { lhs: child, .. } => count(child, w),
        // `within`, a slot a cycle: the transform and the plain child are both
        // read, and each is kept where the other is not. A step that began in
        // the slot of one can sound on through the other's.
        PatternExpr::Chunk { transform, child, .. } => {
            count(transform, w.in_a_cycle()).then(count(child, w.in_a_cycle())).times(w.cycles)
        }
        // `within` again, once, in a frame of `n` cycles: the child shifted there,
        // and the child.
        PatternExpr::SwingBy { n, child, .. } => {
            let each = count(child, w.faster(*n, 1).faster(1, *n));
            each.then(each)
        }
        // The chords are in the buffer beside their tones until the end.
        PatternExpr::Voicing { child } => {
            let chords = count(child, w);
            let tones = chords.left.saturating_mul(VOICING_FANOUT);
            Count { peak: chords.then(Count::of(tones)).peak, left: tones }
        }
        // Under the index events, the chords over each one's part.
        PatternExpr::ChordTone { index, child } => {
            let steps = count(index, w);
            let tones = count(child, w).times(steps.left);
            Count { peak: steps.then(tones).peak, left: tones.left }
        }
    }
}

/// A conservative events-per-cycle bound for a mini-notation string, on the
/// tokens that the parser reads. Never undercounts: every atom counts, rests and
/// ties included, a `*N` multiplies the step it follows, `[a,b]` is the sum of its
/// sides, and `<a b>` counts all its atoms though it plays one a cycle. A quote that
/// has no tokens to read does not build.
fn mini_bound(source: &str) -> usize {
    // Per open group, the steps so far and the last of them, which a `*N` may follow.
    let mut open = vec![(0_usize, 0_usize)];
    // Token by token, with no list of them: this runs as a board loads a patch, and what it takes is counted.
    let read = each_token(source, &[], &mut |token, _| {
        let step = match token {
            Token::LBracket | Token::LAngle => {
                open.push((0, 0));
                return;
            }
            Token::RBracket | Token::RAngle if open.len() > 1 => open.pop().map_or(0, |(sum, last)| sum.saturating_add(last)),
            Token::Star(n) => {
                if let Some((_, last)) = open.last_mut() {
                    *last = last.saturating_mul(usize::try_from(n).unwrap_or(usize::MAX));
                }
                return;
            }
            Token::Comma | Token::Question(_) => return,
            _ => 1,
        };
        if let Some((sum, last)) = open.last_mut() {
            *sum = sum.saturating_add(core::mem::replace(last, step));
        }
    });
    // A quote that cannot be read does not build.
    if read.is_err() {
        return 1;
    }
    open.iter().fold(0_usize, |acc, (sum, last)| acc.saturating_add(*sum).saturating_add(*last)).max(1)
}

#[cfg(test)]
mod tests {
    use super::*;
    use fugue_pattern::{Span, State};

    fn one_cycle() -> State {
        State::new(Span::new(Cycle::ZERO, Cycle::ONE))
    }

    fn mini(source: &str) -> PatternExpr {
        PatternExpr::Mini { source: source.into(), offset: None, places: vec![] }
    }

    #[test]
    fn a_quotes_bound_covers_it_however_it_is_spaced() {
        // Every character there is between two atoms, and the groups, which take two.
        let mut quotes: Vec<String> = ["a3[b3 c3]d3", "a3<b3 c3>d3", "[a3,b3]c3~d3", "a3~~b3__c3", "a3?b3*3~[c3~d3]*2~e3", "[[a3~b3]*3~c3]*4"]
            .map(String::from)
            .into();
        for c in (0..128_u8).map(char::from) {
            quotes.extend([format!("a3{c}b3"), format!("a3{c}2"), format!("[a3{c}c3]b3*2")]);
        }
        let mut read = 0;
        for quote in &quotes {
            let Ok(p) = build_pattern_f32(&mini(quote), AtomRole::Value) else { continue };
            read += 1;
            let in_cycle = |n: i64| p.query(State::new(Span::new(Cycle::from_int(n), Cycle::from_int(n + 1)))).len();
            let most = (0..12).map(in_cycle).max().unwrap();
            assert!(mini_bound(quote) >= most, "{quote:?}: bound {}, {most} events", mini_bound(quote));
        }
        assert!(read >= 20, "{read} quotes were read");
    }

    #[test]
    fn a_quote_without_spaces_is_refused_as_with_them() {
        for between in [" ~ ", "~"] {
            let quote = format!("[[{}]*256]*128", ["c5"; 8].join(between));
            let expr = PatternExpr::Rev { child: Box::new(mini(&quote)) };
            let refused = check_events(&expr, Cycle::new(1, 1_000)).unwrap_err();
            assert!(refused.message.contains("steps in one block"), "{}", refused.message);
        }
    }

    #[test]
    fn a_quote_without_spaces_keeps_all_its_notes_under_rev() {
        let expr = PatternExpr::Rev { child: Box::new(mini(&["c5"; 20].join("~"))) };
        // As the engine asks: into a buffer of the bound, which does not grow.
        let mut out = EventBuf::with_capacity(event_bound(&expr, Cycle::ONE));
        let state = State::in_room(Span::new(Cycle::ZERO, Cycle::ONE));
        build_pattern_f32(&expr, AtomRole::Note).unwrap().query_into(state, &mut out);
        assert_eq!(out.iter().filter(|e| pc::is_onset(e)).count(), 20);
    }

    #[test]
    fn builds_a_mini_base() {
        let expr = PatternExpr::Mini { source: "1 ~ 1 ~".into(), offset: Some(0), places: vec![] };
        let p = build_pattern_f32(&expr, AtomRole::Gate).unwrap();
        // Four steps, two triggers.
        assert_eq!(p.query(one_cycle()).len(), 2);
    }

    #[test]
    fn every_applies_rev_on_the_selected_cycle() {
        // every(2, rev) over "1 2": cycle 0 → reversed, cycle 1 → plain.
        let base = PatternExpr::Mini { source: "1 2".into(), offset: None, places: vec![] };
        let expr = PatternExpr::Every {
            period: 2,
            transform: Box::new(PatternExpr::Rev { child: Box::new(base.clone()) }),
            child: Box::new(base),
        };
        let p = build_pattern_f32(&expr, AtomRole::Value).unwrap();
        // Cycle 0 (c%2==0) reversed: first step carries 2.
        let c0 = p.query(State::new(Span::new(Cycle::ZERO, Cycle::ONE)));
        let mut c0s = c0.clone();
        c0s.sort_by_key(|a| a.part.start);
        assert_eq!(c0s[0].value, 2.0, "cycle 0 reversed");
        // Cycle 1 plain: first step carries 1.
        let c1 = p.query(State::new(Span::new(Cycle::ONE, Cycle::from_int(2))));
        let mut c1s = c1.clone();
        c1s.sort_by_key(|a| a.part.start);
        assert_eq!(c1s[0].value, 1.0, "cycle 1 plain");
    }

    #[test]
    fn chunk_revs_the_advancing_window() {
        // chunk(2, rev) over "1 2 3 4": the rev'd slot advances each cycle. This
        // exercises the build arm's `move |_| transform.clone()` closure — it must
        // reproduce `pc::chunk`'s native windowing (transform applied to the whole
        // pattern, masked to the slot).
        let base = PatternExpr::Mini { source: "1 2 3 4".into(), offset: None, places: vec![] };
        let expr = PatternExpr::Chunk {
            n: 2,
            transform: Box::new(PatternExpr::Rev { child: Box::new(base.clone()) }),
            child: Box::new(base),
        };
        let p = build_pattern_f32(&expr, AtomRole::Value).unwrap();
        let first_of = |c: i64| {
            let mut evs = p.query(State::new(Span::new(Cycle::from_int(c), Cycle::from_int(c + 1))));
            evs.sort_by_key(|a| a.part.start);
            evs[0].value
        };
        // Cycle 0: front slot [0,1/2) is rev'd → reversed pattern starts on 4.
        assert_eq!(first_of(0), 4.0, "cycle 0 revs the front slot");
        // Cycle 1: window advanced to [1/2,1), front slot is plain → starts on 1.
        assert_eq!(first_of(1), 1.0, "cycle 1 leaves the front slot plain");
    }

    #[test]
    fn shift_moves_events_later() {
        // Shift{1/4} late-shifts a downbeat trigger to 1/4 (the prior cycle's
        // trigger also wraps its tail into [0, 1/4) — late of a per-cycle pure).
        let expr = PatternExpr::Shift {
            amount: IrCycle { num: 1, den: 4 },
            child: Box::new(PatternExpr::Pure { atom: PatternAtom::Real { value: 1.0 } }),
        };
        let p = build_pattern_f32(&expr, AtomRole::Gate).unwrap();
        let evs = p.query(one_cycle());
        assert!(
            evs.iter().any(|e| e.part.start == Cycle::new(1, 4) && e.value == 1.0),
            "expected a shifted onset at 1/4, got {:?}",
            evs.iter().map(|e| e.part.start).collect::<Vec<_>>()
        );
    }

    #[test]
    fn a_strike_fires_on_an_event_that_is_not_zero() {
        let read = |source: &str, role| build_pattern_f32(&PatternExpr::Mini { source: source.into(), offset: Some(5), places: vec![] }, role);
        for source in ["1 0 1 0", "1 ~ 1 ~", "1.0 0.0 1e0 -0"] {
            let evs = read(source, AtomRole::Gate).unwrap().query(one_cycle());
            let starts: Vec<(Cycle, f32)> = evs.iter().map(|e| (e.part.start, e.value)).collect();
            assert_eq!(starts, vec![(Cycle::ZERO, 1.0), (Cycle::new(1, 2), 1.0)], "{source}");
        }
        for (role, source) in [(AtomRole::Gate, "1 0.5"), (AtomRole::Gate, "1 inf"), (AtomRole::Gate, "1 c3"), (AtomRole::Gate, "1 x"), (AtomRole::Note, "1 0"), (AtomRole::Note, "1 -5")] {
            assert_eq!(read(source, role).err().unwrap().at, Some(7), "{source}");
        }
    }

    #[test]
    fn zero_token_stays_a_number_in_a_param_route() {
        // `Value` role (param route / mask): `0` is the number 0.0, not a rest —
        // `"0 1"` S&Hs 0.0 then 1.0.
        let expr = PatternExpr::Mini { source: "0 1".into(), offset: Some(0), places: vec![] };
        let mut evs = build_pattern_f32(&expr, AtomRole::Value).unwrap().query(one_cycle());
        evs.sort_by_key(|a| a.part.start);
        assert_eq!(evs.len(), 2);
        assert_eq!(evs[0].value, 0.0);
        assert_eq!(evs[1].value, 1.0);
    }

    #[test]
    fn f_is_the_note_f_not_a_rest() {
        // `f`/`false` are not rest tokens (`f` is F natural). A four-note melodic drive keeps all four spans.
        let expr = PatternExpr::Mini { source: "c e f g".into(), offset: Some(0), places: vec![] };
        let p = build_pattern_f32(&expr, AtomRole::Note).unwrap();
        assert_eq!(p.query(one_cycle()).len(), 4, "note names, incl. `f`, all sound");
    }

    #[test]
    fn value_mode_parses_mini_atoms_as_numbers() {
        // Value role: "200 800" carries the numbers, not unit triggers.
        let expr = PatternExpr::Mini { source: "200 800".into(), offset: Some(0), places: vec![] };
        let p = build_pattern_f32(&expr, AtomRole::Value).unwrap();
        let mut evs = p.query(one_cycle());
        evs.sort_by_key(|a| a.part.start);
        assert_eq!(evs.len(), 2);
        assert_eq!(evs[0].value, 200.0);
        assert_eq!(evs[1].value, 800.0);
    }

    #[test]
    fn value_mode_resolves_note_names_to_hz() {
        // Value role: "a4 a3" carries 440 / 220 Hz via fugue-tonal; numeric
        // atoms still parse as numbers (no note-name collision).
        let expr = PatternExpr::Mini { source: "a4 a3".into(), offset: Some(0), places: vec![] };
        let p = build_pattern_f32(&expr, AtomRole::Value).unwrap();
        let mut evs = p.query(one_cycle());
        evs.sort_by_key(|a| a.part.start);
        assert_eq!(evs.len(), 2);
        assert_eq!(evs[0].value, 440.0);
        assert_eq!(evs[1].value, 220.0);
    }

    #[test]
    fn lift2_constant_mul_folds_to_value_scale() {
        // octave's lowering shape: Lift2{Mul, "100 200", 2.0} doubles each value.
        let expr = PatternExpr::Lift2 {
            op: LiftOp::Mul,
            lhs: Box::new(PatternExpr::Mini { source: "100 200".into(), offset: Some(0), places: vec![] }),
            rhs: Box::new(PatternExpr::Pure { atom: PatternAtom::Real { value: 2.0 } }),
        };
        let p = build_pattern_f32(&expr, AtomRole::Value).unwrap();
        let mut evs = p.query(one_cycle());
        evs.sort_by_key(|a| a.part.start);
        assert_eq!(
            evs.iter().map(|e| e.value).collect::<Vec<_>>(),
            vec![200.0, 400.0]
        );
    }

    #[test]
    fn lift2_dynamic_rhs_errors_cleanly() {
        // Two patterns are refused: the right side must be a constant.
        let expr = PatternExpr::Lift2 {
            op: LiftOp::Mul,
            lhs: Box::new(PatternExpr::Mini { source: "1 2".into(), offset: Some(0), places: vec![] }),
            rhs: Box::new(PatternExpr::Mini { source: "3 4".into(), offset: Some(0), places: vec![] }),
        };
        assert!(build_pattern_f32(&expr, AtomRole::Value).is_err());
    }

    #[test]
    fn scale_deg_maps_degrees_to_scale_pitches() {
        // "0 2 4" |> scale("C:major") → C3 E3 G3 (degrees 0,2,4) as Hz.
        // C3 = midi 48, E3 = 52, G3 = 55.
        let (tonic, steps) = fugue_tonal::parse_scale("C:major").unwrap();
        let expr = PatternExpr::ScaleDeg {
            tonic_midi: tonic,
            steps: steps.to_vec(),
            child: Box::new(PatternExpr::Mini { source: "0 2 4".into(), offset: Some(0), places: vec![] }),
        };
        let p = build_pattern_f32(&expr, AtomRole::Value).unwrap();
        let mut evs = p.query(one_cycle());
        evs.sort_by_key(|a| a.part.start);
        let want: Vec<f32> = [48.0, 52.0, 55.0]
            .iter()
            .map(|m| fugue_tonal::midi_to_freq(*m) as f32)
            .collect();
        assert_eq!(evs.iter().map(|e| e.value).collect::<Vec<_>>(), want);
    }

    fn voicing(src: &str) -> PatternExpr {
        PatternExpr::Voicing { child: Box::new(PatternExpr::Mini { source: src.into(), offset: Some(0), places: vec![] }) }
    }
    fn hz(midi: f64) -> f32 {
        fugue_tonal::midi_to_freq(midi) as f32
    }

    #[test]
    fn voicing_expands_a_chord_into_simultaneous_tones() {
        // "Bbm9" |> voicing → 5 tones onset together (Bb3 Db4 F4 Ab4 C5), value
        // mode — what the poly pool turns into 5 voices.
        let p = build_pattern_f32(&voicing("Bbm9"), AtomRole::Value).unwrap();
        let evs = p.query(one_cycle());
        assert_eq!(evs.len(), 5, "a 9th chord voices to 5 tones");
        assert!(evs.iter().all(|e| e.part.start == Cycle::ZERO), "all onset together");
        let mut got: Vec<f32> = evs.iter().map(|e| e.value).collect();
        got.sort_by(|a, b| a.partial_cmp(b).unwrap());
        assert_eq!(got, vec![hz(58.0), hz(61.0), hz(65.0), hz(68.0), hz(72.0)]);
    }

    #[test]
    fn voicing_gate_mode_is_unit_triggers_of_the_same_shape() {
        // Gate role: the same 5 onsets, value 1.0 — the value/gate twin the
        // arrangement relies on (same structure, different value).
        let p = build_pattern_f32(&voicing("Bbm9"), AtomRole::Gate).unwrap();
        let evs = p.query(one_cycle());
        assert_eq!(evs.len(), 5);
        assert!(evs.iter().all(|e| e.value == 1.0));
    }

    #[test]
    fn degrade_drops_a_written_chord_whole() {
        let chord = PatternExpr::Mini { source: "[1,2]*2".into(), offset: None, places: vec![] };
        let expr = PatternExpr::Rev { child: Box::new(PatternExpr::Degrade { prob: 0.5, child: Box::new(chord) }) };
        let evs = build_pattern_f32(&expr, AtomRole::Value).unwrap().query(State::new(Span::new(Cycle::ZERO, Cycle::from_int(32))));
        let of = |v: f32| evs.iter().filter(|e| e.value == v).map(|e| e.part.start).collect::<Vec<_>>();
        assert_eq!(of(1.0), of(2.0));
        assert!((16..48).contains(&of(1.0).len()), "{}", of(1.0).len());
    }

    /// The events of `route` over `cycles`, built as the engine builds them.
    fn events(route: &str, cycles: i64) -> EventBuf<f32> {
        let m = fugue_compiler::compile_to_module(&format!("process k(note, gate) {{ out = saw(note) * ar(5ms, 200ms, gate) }}\n{route} -> k")).expect("compiles");
        let p = build_pattern_f32(&m.patterns[0].expr, AtomRole::Note).expect("builds");
        p.query(State::new(Span::new(Cycle::ZERO, Cycle::from_int(cycles))))
    }

    /// Each drop over a note draws for itself, through the chords and transforms between them.
    #[test]
    fn stacked_drops_multiply_through_transforms() {
        // Over 4,000 draws the rate's standard deviation is at most 0.008; 0.03 is over three of them.
        let mut wrong = Vec::new();
        for (route, a_cycle, want) in [
            (r#""a3?" |> degrade"#, 1, 0.25),
            (r#""a3" |> degrade |> degrade"#, 1, 0.25),
            (r#""a3(1,8)?" |> degrade"#, 1, 0.25),
            (r#""[a3,c4]?" |> degrade"#, 2, 0.25),
            (r#""[a3,c4]" |> degrade |> degrade"#, 2, 0.25),
            (r#""[a3,c4]?" |> degrade |> degrade"#, 2, 0.125),
            (r#""Am?" |> voicing |> degrade"#, 3, 0.25),
            (r#""Am?" |> n("0") |> degrade"#, 1, 0.25),
            (r#""Am" |> n("0?") |> degrade"#, 1, 0.25),
        ] {
            let got = events(route, 4000).len() as f64 / (4000 * a_cycle) as f64;
            println!("{route}: kept {got:.3}, want {want}");
            if (got - want).abs() > 0.03 {
                wrong.push(format!("{route}: kept {got:.3}, not {want}"));
            }
        }
        assert!(wrong.is_empty(), "{wrong:#?}");
    }

    /// Each number is a hash of the start, end and value of every event in 64 cycles.
    #[test]
    fn a_first_drop_draws_as_it_always_has_through_transforms() {
        let mut moved = Vec::new();
        for (route, want) in [
            (r#""a3(3,8)?""#, 0x88b3_7ee3_8d77_3640),
            (r#""a3(5,8,2) c4?""#, 0x46a3_d863_03a1_37e7),
            (r#""a3 c4 e4 g4" |> degrade"#, 0x5da2_7276_c645_afa8),
            (r#""[a3,c4] e4" |> degrade_by(0.3)"#, 0x7d0a_7cde_a78b_675e),
            (r#""<Am7 Dm7>" |> voicing |> degrade"#, 0x9763_b525_b66f_3905),
            (r#""<Am7 Dm7>?" |> n("0 1 2")"#, 0x3f8c_b2ab_c037_8e6b),
            (r#""<Am7 Dm7>" |> n("0? 1 2?")"#, 0x28c0_94c9_71a7_8163),
            (r#""a3 c4" |> degrade |> every(2, rev) |> off(1/8, octave(1))"#, 0xd2c9_59e5_6a75_4642),
        ] {
            let got = events(route, 64).iter().flat_map(|e| {
                let w = e.whole_or_part();
                [w.start.num(), w.start.den(), w.end.num(), w.end.den(), i64::from(e.value.to_bits())]
            }).fold(0xcbf2_9ce4_8422_2325_u64, |h, n| (h ^ n as u64).wrapping_mul(0x0100_0000_01b3));
            if got != want {
                moved.push(format!("{route}: {got:#018x}"));
            }
        }
        assert!(moved.is_empty(), "{moved:#?}");
    }

    #[test]
    fn n_const_selects_the_chord_root() {
        // "Bbm9" |> n(0) → the root, Bb3 = midi 58.
        let expr = PatternExpr::ChordTone {
            index: Box::new(PatternExpr::Pure { atom: PatternAtom::Int { value: 0 } }),
            child: Box::new(PatternExpr::Mini { source: "Bbm9".into(), offset: Some(0), places: vec![] }),
        };
        let p = build_pattern_f32(&expr, AtomRole::Value).unwrap();
        let evs = p.query(one_cycle());
        assert_eq!(evs.len(), 1);
        assert_eq!(evs[0].value, hz(58.0));
    }

    #[test]
    fn n_pattern_indexes_chord_tones_by_the_index_rhythm() {
        // "Bbm9" |> n("0 2 4") → tones 0,2,4 (midi 58,65,72), structured over
        // the index pattern's three steps (app_left: rhythm from the left).
        let expr = PatternExpr::ChordTone {
            index: Box::new(PatternExpr::Mini { source: "0 2 4".into(), offset: Some(0), places: vec![] }),
            child: Box::new(PatternExpr::Mini { source: "Bbm9".into(), offset: Some(0), places: vec![] }),
        };
        let p = build_pattern_f32(&expr, AtomRole::Value).unwrap();
        let mut evs = p.query(one_cycle());
        evs.sort_by_key(|a| a.part.start);
        assert_eq!(evs.iter().map(|e| e.value).collect::<Vec<_>>(), vec![hz(58.0), hz(65.0), hz(72.0)]);
    }

    #[test]
    fn voicing_rejects_a_non_chord_atom() {
        assert!(build_pattern_f32(&voicing("Bbm9 wat"), AtomRole::Value).is_err());
    }

    fn chord_tone(index: &str, chord: &str) -> PatternExpr {
        PatternExpr::ChordTone {
            index: Box::new(PatternExpr::Mini { source: index.into(), offset: Some(0), places: vec![] }),
            child: Box::new(PatternExpr::Mini { source: chord.into(), offset: Some(10), places: vec![] }),
        }
    }

    #[test]
    fn chord_context_lights_the_chord_token_for_an_n_route() {
        // `n(...)` over a chord: the context pattern carries the chord token's
        // src over the chord's whole-cycle span (value unused).
        let ctx = build_chord_context(&chord_tone("0 ~ 0 ~", "Bbm9")).unwrap();
        let evs = ctx.expect("a chord-tone route has a chord context").query(one_cycle());
        assert_eq!(evs.len(), 1, "one chord event spans the cycle");
        assert_eq!(evs[0].part.start, Cycle::ZERO);
        assert_eq!(evs[0].part.end, Cycle::ONE);
        // `Bbm9` was stamped at offset 10 (see `chord_tone`).
        assert_eq!(evs[0].src, Some((10, 14)));
    }

    #[test]
    fn chord_context_is_transparent_to_octave_and_present_under_a_route() {
        // `... |> octave(-1)` lowers to a value-only `Lift2` over the chord-tone
        // node — transparent to the chord's timing, so the context still lights.
        let route = PatternExpr::Lift2 {
            op: LiftOp::Mul,
            lhs: Box::new(chord_tone("0 2", "Bbm9")),
            rhs: Box::new(PatternExpr::Pure { atom: PatternAtom::Real { value: 0.5 } }),
        };
        assert!(build_chord_context(&route).unwrap().is_some());
    }

    #[test]
    fn chord_context_mirrors_fast_timing() {
        // `(... |> n(i)) |> fast(2)` doubles the chord clock too: two chord
        // events per cycle instead of one.
        let route = PatternExpr::Fast {
            factor: IrCycle { num: 2, den: 1 },
            child: Box::new(chord_tone("0 1", "<Bbm9 Fm9>")),
        };
        let ctx = build_chord_context(&route).unwrap().expect("fast keeps the context");
        assert_eq!(ctx.query(one_cycle()).len(), 2, "fast(2) → two chord events per cycle");
    }

    #[test]
    fn chord_context_is_none_for_voicing_and_plain_routes() {
        // voicing self-lights (its tones carry the chord src); a plain drum/melody
        // quote has no chord at all.
        assert!(build_chord_context(&voicing("Bbm9")).unwrap().is_none());
        let plain = PatternExpr::Mini { source: "1 ~ 1 ~".into(), offset: Some(0), places: vec![] };
        assert!(build_chord_context(&plain).unwrap().is_none());
    }

    /// Tidal's `fmap`: `f` on every event's value, its time untouched.
    struct Fmap<A, F>(F, Arc<dyn Pattern<A>>);

    impl<A: 'static, B, F: Fn(A) -> B + Send + Sync + 'static> Pattern<B> for Fmap<A, F> {
        fn query_into(&self, state: State, out: &mut EventBuf<B>) {
            for e in self.1.query(state) {
                out.push(fugue_pattern::Event {
                    whole: e.whole,
                    part: e.part,
                    value: (self.0)(e.value),
                    src: e.src,
                    seed_site: e.seed_site,
                    hold: e.hold,
                });
            }
        }
    }

    /// Tidal's `appLeft`: a pattern of functions on a pattern of values, with
    /// the functions' `whole`s. The values are read over each function event's
    /// whole, and a result's `part` is where the two parts meet.
    struct AppLeft<A, F>(Arc<dyn Pattern<F>>, Arc<dyn Pattern<A>>);

    impl<A: 'static, B, F: Fn(A) -> B + Send + Sync + 'static> Pattern<B> for AppLeft<A, F> {
        fn query_into(&self, state: State, out: &mut EventBuf<B>) {
            for f in self.0.query(state) {
                for v in self.1.query(state.with_span(f.whole_or_part())) {
                    let Some(part) = f.part.intersect(&v.part) else { continue };
                    out.push(fugue_pattern::Event {
                        whole: f.whole,
                        part,
                        value: (f.value)(v.value),
                        src: f.src.or(v.src),
                        // The index's atom, and the drops of both.
                        seed_site: f.seed_site.map(|s| s + (v.seed_site.unwrap_or(0) >> 24 << 24)).or(v.seed_site),
                        hold: f.hold,
                    });
                }
            }
        }
    }

    /// `(value, whole, part)` of each event of `f` on `v` in one cycle. The two tests
    /// below check `AppLeft` itself, which the engine's chord nodes are compared with.
    fn applied(f: fn(i32) -> i32, v: impl Pattern<i32> + 'static) -> Vec<(i32, Option<Span>, Span)> {
        let events: EventBuf<i32> = AppLeft(Arc::new(pc::pure(f)), Arc::new(v)).query(one_cycle());
        events.iter().map(|e| (e.value, e.whole, e.part)).collect()
    }

    #[test]
    fn app_left_pure_over_pure() {
        let cycle = Span::new(Cycle::ZERO, Cycle::ONE);
        assert_eq!(applied(|x| x + 100, pc::pure(5)), [(105, Some(cycle), cycle)]);
    }

    #[test]
    fn app_left_keeps_function_whole_fragments_into_value_parts() {
        // One function over two steps: both results have the function's whole,
        // and the parts follow the values.
        let (cycle, half) = (Span::new(Cycle::ZERO, Cycle::ONE), Cycle::new(1, 2));
        let steps = pc::fastcat(vec![Arc::new(pc::pure(1)) as Arc<dyn Pattern<i32>>, Arc::new(pc::pure(2))]);
        assert_eq!(
            applied(|x| x, steps),
            [(1, Some(cycle), Span::new(Cycle::ZERO, half)), (2, Some(cycle), Span::new(half, Cycle::ONE))]
        );
    }

    /// The same chord quote built the plain way: a `Pattern<Chord>` under `fmap`
    /// and `app_left`, which query into buffers of their own. The in-place nodes
    /// must give exactly its events.
    fn reference(expr: &PatternExpr, gate: bool) -> Arc<dyn Pattern<f32>> {
        let chords = |src: &str| {
            fugue_pattern::mininotation::parse_located::<Chord, _>(src, Some(3), &[], |a| {
                Ok(Some(fugue_tonal::parse_chord(a).unwrap()))
            })
            .unwrap()
        };
        let mini = |e: &PatternExpr| match e {
            PatternExpr::Mini { source, .. } => source.clone(),
            _ => unreachable!(),
        };
        match expr {
            PatternExpr::Voicing { child } => {
                // A voiced chord: each chord event's tones in order.
                struct Ref(Arc<dyn Pattern<Chord>>, bool);
                impl Pattern<f32> for Ref {
                    fn query_into(&self, state: State, out: &mut EventBuf<f32>) {
                        for e in self.0.query(state) {
                            for t in 0..e.value.len() as i64 {
                                let mut tone = fugue_pattern::Event {
                                    whole: e.whole,
                                    part: e.part,
                                    value: 0.0,
                                    src: e.src,
                                    seed_site: e.seed_site,
                                    hold: e.hold,
                                };
                                tone.value = if self.1 { 1.0 } else { e.value.note_hz(t) as f32 };
                                out.push(tone);
                            }
                        }
                    }
                }
                Arc::new(Ref(chords(&mini(child)), gate))
            }
            PatternExpr::ChordTone { index, child } => {
                let idx = build_pattern_f32(index, AtomRole::Value).unwrap();
                let pf = Fmap(
                    move |i: f32| move |c: Chord| if gate { 1.0 } else { c.note_hz(math::round(i) as i64) as f32 },
                    idx,
                );
                Arc::new(AppLeft(Arc::new(pf), chords(&mini(child))))
            }
            _ => unreachable!(),
        }
    }

    #[test]
    fn chord_nodes_match_fmap_and_app_left_event_for_event() {
        let quotes = ["<Bbm9 Fm9>", "Cmaj7 [Am7 Dm7] ~ <G7 C>", "[Cm Fm Gm Cm Fm Gm Cm Fm Gm Cm Fm Gm Cm Fm Gm Cm Fm]", "Cm? Fm Gm?"];
        let indices = ["0 1 2", "<0 3> [1 2]*3", "0*20", "0 ~ 2 ~ 4"];
        let key = |e: &fugue_pattern::Event<f32>| (e.whole, e.part, e.value.to_bits(), e.src, e.seed_site);
        for q in quotes {
            let chords = || Box::new(PatternExpr::Mini { source: q.into(), offset: Some(3), places: vec![] });
            let mut exprs = vec![PatternExpr::Voicing { child: chords() }];
            for i in indices {
                exprs.push(PatternExpr::ChordTone {
                    index: Box::new(PatternExpr::Mini { source: i.into(), offset: Some(40), places: vec![] }),
                    child: chords(),
                });
            }
            for expr in &exprs {
                for (role, gate) in [(AtomRole::Value, false), (AtomRole::Gate, true)] {
                    let ours = build_pattern_f32(expr, role).unwrap();
                    let theirs = reference(expr, gate);
                    // Spans of every size, straddling cycle boundaries, off any grid.
                    for k in 0..200_i64 {
                        let a = Cycle::new(k * 37, 97);
                        let b = a + Cycle::new(1 + k % 13, 7);
                        let st = || State::new(Span::new(a, b));
                        let mut x = EventBuf::new();
                        x.push(fugue_pattern::Event { whole: None, part: Span::new(a, b), value: 9.0, src: None, seed_site: None, hold: Cycle::ONE });
                        ours.query_into(st(), &mut x);
                        let mut y = EventBuf::new();
                        y.push(x[0].clone());
                        theirs.query_into(st(), &mut y);
                        assert_eq!(x.iter().map(key).collect::<Vec<_>>(), y.iter().map(key).collect::<Vec<_>>(), "{q} / {expr:?} over {a:?}..{b:?}");
                    }
                }
            }
        }
    }

    #[test]
    fn value_maps_rewrite_in_place_like_fmap() {
        let (tonic, steps) = fugue_tonal::parse_scale("C:major").unwrap();
        let child = || Box::new(PatternExpr::Mini { source: "0 [2 4]*3 <5 7> ~ 9".into(), offset: Some(0), places: vec![] });
        let scale = PatternExpr::ScaleDeg { tonic_midi: tonic, steps: steps.to_vec(), child: child() };
        let octave = PatternExpr::Lift2 {
            op: LiftOp::Mul,
            lhs: child(),
            rhs: Box::new(PatternExpr::Pure { atom: PatternAtom::Real { value: 0.5 } }),
        };
        let base = build_pattern_f32(&child(), AtomRole::Value).unwrap();
        let steps2 = steps.to_vec();
        let theirs_scale = Fmap(move |v: f32| fugue_tonal::midi_to_freq(fugue_tonal::scale_degree(math::round(v) as i64, tonic, &steps2)) as f32, base.clone());
        let theirs_oct = Fmap(|v: f32| v * 0.5, base);
        for (ours, theirs) in [(&scale, &theirs_scale as &dyn Pattern<f32>), (&octave, &theirs_oct as &dyn Pattern<f32>)] {
            let ours = build_pattern_f32(ours, AtomRole::Value).unwrap();
            for k in 0..50_i64 {
                let span = Span::new(Cycle::new(k * 11, 13), Cycle::new(k * 11 + 17, 13));
                let a: Vec<_> = ours.query(State::new(span)).iter().map(|e| (e.part, e.value.to_bits(), e.src)).collect();
                let b: Vec<_> = theirs.query(State::new(span)).iter().map(|e| (e.part, e.value.to_bits(), e.src)).collect();
                assert_eq!(a, b);
            }
        }
    }
}
