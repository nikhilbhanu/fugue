//! Pattern combinators — the Tidal algebra, cut to what the surface reaches.
//!
//! The mini-notation parser builds `pure_located` / `silence` / `timecat` /
//! `cat` / `stack` / `fast` / `slow` / `degrade_by` / `degrade_chord`, and
//! `fugue_eval::pattern_build` lowers the `|>` transforms onto the rest.
//! `fastcat` is `timecat` with equal weights, which the tests build with.
//!
//! | Name | Use |
//! |---|---|
//! | [`pure`] / [`pure_located`] | one event per cycle |
//! | [`silence`] | no events; identity for [`stack`] |
//! | [`fastcat`] / [`timecat`] | equal / weighted steps within one cycle |
//! | [`legato`] | hold each note for a part of its step, or past it |
//! | [`cat`] | one child per cycle, each advancing per appearance (Tidal `slowcat`) |
//! | [`stack`] | layer simultaneously |
//! | [`fast`] / [`slow`] | time-scale by a rational factor |
//! | [`late`] | shift in time (negative = earlier) |
//! | [`when`] | apply a transform on the cycles a predicate selects (`every`) |
//! | [`rev`] | reverse events within each cycle |
//! | [`degrade_by`] / [`degrade_chord`] | drop events by a cycle-stable hash (mini-notation `?`) |
//! | [`within`] / [`chunk`] / [`swing_by`] | region-local transforms (§2.4) |
//! | [`is_onset`] | the value-pattern → param seam (§3.2) |
//!
//! Each combinator is a `pub struct` that wraps its inputs and impls
//! [`Pattern<T>`]. Constructors return concrete types so callers can chain
//! without boxing; converting to `Arc<dyn Pattern<T>>` at the storage
//! boundary is explicit. A bare § is a section of `docs/DESIGN.md`.
//!
//! All impls define [`Pattern::query_into`] — they *append* onto the caller's
//! buffer (docs/DESIGN.md §13, *Consumption*). The same-typed spine (`stack`, `fastcat`,
//! `fast`/`slow`, `rev`, …) writes each child straight into `out` at
//! `base = out.len()` and transforms `out[base..]` in place, so no intermediate
//! per-query buffer exists.
//!
//! The derived forms the surface offers (`palindrome`, `iter`, `off`,
//! `every`, `early`) are lowered by `crates/fugue-compiler/src/lower.rs` into the
//! primitives above, not built here; `tests/oracle_tidal.rs` builds them the
//! same way and diffs them against Tidal.

use alloc::vec::Vec;
use crate::{Cycle, Event, EventBuf, ONE_DROP, Pattern, Span, State};
use alloc::sync::Arc;

// ─────────────────────────────────────────────────────────────────────────────
// pure — one event per cycle, constant value.
// ─────────────────────────────────────────────────────────────────────────────

/// Constant pattern. Emits one event per integer cycle overlapping the
/// query, each with `whole = [n, n+1)` and `value = v.clone()`.
#[derive(Clone, Debug)]
pub struct Pure<T> {
    value: T,
    src: Option<(u32, u32)>,
    seed_site: Option<u32>,
}

impl<T: Clone + Send + Sync + 'static> Pattern<T> for Pure<T> {
    fn query_into(&self, state: State, out: &mut EventBuf<T>) {
        for (n, part) in cycle_windows(state.span) {
            state.put(out, Event {
                whole: Some(Span::new(Cycle::from_int(n), Cycle::from_int(n + 1))),
                part,
                value: self.value.clone(),
                src: self.src,
                seed_site: self.seed_site,
                hold: Cycle::ONE,
            });
        }
    }
}

/// Construct a constant pattern emitting `v` once per cycle.
pub fn pure<T: Clone + Send + Sync + 'static>(value: T) -> Pure<T> {
    Pure { value, src: None, seed_site: None }
}

/// Like [`pure`] but stamps source provenance on every emitted event:
/// `src` is the atom's **absolute `.fugue` byte range** (so the playground
/// highlights the playing atom under any pattern transform), or `None` when
/// the quote's content doesn't map 1:1 to its source bytes (escapes) so no
/// reliable range exists. `seed_site` is which atom of its quote it is, the
/// decorrelation key for `?`/randomness (§4), and is always stamped regardless
/// of `src`.
pub fn pure_located<T: Clone + Send + Sync + 'static>(
    src: Option<(u32, u32)>,
    seed_site: u32,
    value: T,
) -> Pure<T> {
    Pure { value, src, seed_site: Some(seed_site) }
}

// ─────────────────────────────────────────────────────────────────────────────
// silence — no events.
// ─────────────────────────────────────────────────────────────────────────────

/// Empty pattern. `query` returns an empty buffer. Identity for
/// [`stack`].
#[derive(Debug)]
pub struct Silence<T> {
    _marker: core::marker::PhantomData<fn() -> T>,
}

impl<T> Default for Silence<T> {
    fn default() -> Self {
        Self {
            _marker: core::marker::PhantomData,
        }
    }
}

// `PhantomData<fn() -> T>` is `Send + Sync` for any `T` (function pointers
// are Send + Sync, and PhantomData inherits), so `Silence<T>: Send + Sync`
// is auto-derived. No `unsafe impl` needed.

impl<T: 'static> Pattern<T> for Silence<T> {
    fn query_into(&self, _state: State, _out: &mut EventBuf<T>) {}
}

/// Construct the empty pattern.
pub fn silence<T: 'static>() -> Silence<T> {
    Silence::default()
}

// ─────────────────────────────────────────────────────────────────────────────
// fastcat — equal-time slots across one cycle.
// ─────────────────────────────────────────────────────────────────────────────

/// Concatenate N patterns within one cycle. Each pattern plays in its
/// `1/N`-cycle slot at `N×` speed: a [`TimeCat`] whose weights are all 1.
/// Empty list = silence.
///
/// Named to match Tidal's idiom, where [`cat`] is the one-per-cycle
/// round-robin. In mini-notation a `fastcat` is `"a b c"`.
pub fn fastcat<T: 'static>(children: Vec<Arc<dyn Pattern<T>>>) -> TimeCat<T> {
    timecat(children.into_iter().map(|child| (1, child)).collect())
}

// ─────────────────────────────────────────────────────────────────────────────
// timecat — weighted fastcat (Tidal `timeCat`). Mini-notation `_` (tie) lowers
// here: a step followed by N `_` gets weight 1+N, occupying that share of the
// cycle as ONE event. With all weights == 1 it is exactly `fastcat`.
// ─────────────────────────────────────────────────────────────────────────────

/// Like [`fastcat`] but each child occupies a slot proportional to its integer
/// *weight* rather than an equal `1/n`. `"1 _ 2"` lowers to
/// `timecat([(2, pure(1)), (1, pure(2))])` — one event for `1` over `[0, ⅔)`,
/// one for `2` over `[⅔, 1)`. The tie is a single elongated event (one onset),
/// not two touching events — which is what distinguishes legato (`"1 _"`) from
/// a re-strike (`"1 1"`).
pub struct TimeCat<T> {
    children: Vec<(i64, Arc<dyn Pattern<T>>)>,
    total: i64,
}

impl<T: 'static> Pattern<T> for TimeCat<T> {
    fn query_into(&self, state: State, out: &mut EventBuf<T>) {
        let span = state.span;
        if self.children.is_empty() {
            return;
        }
        let total = self.total;
        for c in cycles_overlapping(span) {
            let c_cyc = Cycle::from_int(c);
            // Walk the weighted slots: child `i` owns `[acc/total, (acc+w)/total)`. What costs is a slot's
            // two instants, so the walk is in whole slots' units, and only a slot that the span touches gets them.
            let place = |t: Cycle| ((t - c_cyc) * Cycle::from_int(total)).floor_i64();
            let (first, last) = (place(span.start), place(span.end));
            let mut acc = 0i64;
            for (w, child) in &self.children {
                let from = acc;
                acc += *w;
                if acc <= first {
                    continue;
                }
                if from > last {
                    break;
                }
                let slot_start = c_cyc + Cycle::new(from, total);
                let slot_end = c_cyc + Cycle::new(acc, total);
                let slot = Span::new(slot_start, slot_end);
                let Some(query_window) = slot.intersect(&span) else {
                    continue;
                };
                // The child plays at `total/w`× speed inside its `w/total` slot AND
                // advances one of *its own* cycles per outer cycle, so a
                // cycle-varying child (a nested `<…>`) rotates instead of
                // freezing on its first value: the slot reads the child's cycle
                // `[c, c+1)`, and what it answers is compressed back into the slot.
                let stretch = Cycle::new(total, *w);
                let slot_width = Cycle::new(*w, total);
                let child_span = Span::new(
                    (query_window.start - slot_start) * stretch + c_cyc,
                    (query_window.end - slot_start) * stretch + c_cyc,
                );
                query_mapped(&**child, state.with_span(child_span), out, |t| slot_start + (t - c_cyc) * slot_width);
            }
        }
    }
}

/// Construct a weighted [`fastcat`]. See [`TimeCat`]. Empty list = silence.
pub fn timecat<T: 'static>(children: Vec<(i64, Arc<dyn Pattern<T>>)>) -> TimeCat<T> {
    let total = children.iter().map(|(w, _)| *w).sum::<i64>().max(1);
    TimeCat { children, total }
}

// ─────────────────────────────────────────────────────────────────────────────
// cat — one child per cycle, round-robin (Tidal-canonical).
// ─────────────────────────────────────────────────────────────────────────────

/// Cycle through N children, one per cycle: child `c mod N` plays on cycle
/// `c`, reading its own cycle `floor(c / N)` (Tidal `slowcat`). Empty list =
/// silence. Mini-notation `<a b c>`, `palindrome`, `iter` and `chunk` build
/// on it; whitespace-separated steps (`"a b c"`) are [`fastcat`] instead.
pub struct Cat<T> {
    children: Vec<Arc<dyn Pattern<T>>>,
}

impl<T: 'static> Pattern<T> for Cat<T> {
    fn query_into(&self, state: State, out: &mut EventBuf<T>) {
        let n = self.children.len() as i64;
        if n == 0 {
            return;
        }
        for (c, query_window) in cycle_windows(state.span) {
            // Positive-mod so negative cycle indices still pick a valid
            // child (`-1 mod 3 == 2`, not `-1`).
            let idx = c.rem_euclid(n) as usize;
            let Some(child) = self.children.get(idx) else { continue };

            // Tidal slowcat: child `idx` is queried at *its own* cycle —
            // `floor(c / n)`, the number of times it has come around — not at
            // the outer cycle `c`. Shift the query back by `offset = c −
            // floor(c/n)` and the results forward again. This is what makes
            // each child advance per appearance, so a cycle-varying child is
            // read at successive cycles (oracle: slowcat(<10 20>, 99) yields
            // 10 99 20 99, not 10 99 10 99).
            let offset = Cycle::from_int(c - c.div_euclid(n));
            let child_span = Span::new(
                query_window.start - offset,
                query_window.end - offset,
            );
            query_mapped(&**child, state.with_span(child_span), out, |t| t + offset);
        }
    }
}

/// Tidal-canonical `cat`: one child per cycle, round-robin. See [`Cat`].
pub fn cat<T: 'static>(children: Vec<Arc<dyn Pattern<T>>>) -> Cat<T> {
    Cat { children }
}

// ─────────────────────────────────────────────────────────────────────────────
// stack — parallel layer.
// ─────────────────────────────────────────────────────────────────────────────

/// Layer N patterns in parallel. Each child's events concatenate onto `out`
/// in child order (the arrangement keeps this order).
/// Empty list = silence.
pub struct Stack<T> {
    children: Vec<Arc<dyn Pattern<T>>>,
}

impl<T: 'static> Pattern<T> for Stack<T> {
    fn query_into(&self, state: State, out: &mut EventBuf<T>) {
        // Each child appends straight onto `out`, so a fanned-out pad
        // (`voicing |> off`) needs no buffer of its own (docs/DESIGN.md §13,
        // *Consumption*).
        for child in &self.children {
            child.query_into(state, out);
        }
    }
}

/// Construct a `stack` pattern. Empty list returns the empty pattern.
pub fn stack<T: 'static>(children: Vec<Arc<dyn Pattern<T>>>) -> Stack<T> {
    Stack { children }
}

// ─────────────────────────────────────────────────────────────────────────────
// fast / slow — time-scale.
// ─────────────────────────────────────────────────────────────────────────────

/// Time-scale a pattern. `factor > 1` makes it faster; `factor < 1`
/// makes it slower. Equivalent semantics: `slow(n, p) == fast(1/n, p)`.
/// A factor of zero or below is silence.
pub struct Speed<T> {
    factor: Cycle,
    inner: Arc<dyn Pattern<T>>,
}

impl<T: 'static> Pattern<T> for Speed<T> {
    fn query_into(&self, state: State, out: &mut EventBuf<T>) {
        let span = state.span;
        // Tidal: `fast 0` is silence. A negative factor is silence too (Tidal
        // reverses it; the surface does not produce one).
        if self.factor <= Cycle::ZERO {
            return;
        }
        // Query the inner over the *stretched* span: if we're playing at
        // 2× speed and the caller asks for [0, 1), the inner needs to be
        // queried over [0, 2). The inner events come back in inner-space;
        // map them to caller-space in place via division by factor.
        let inner_span = Span::new(span.start * self.factor, span.end * self.factor);
        query_mapped(&*self.inner, state.with_span(inner_span), out, |t| t / self.factor);
    }
}

/// Speed up by `factor`. `fast(2, p)` plays `p` twice per cycle.
pub fn fast<T: 'static>(factor: Cycle, inner: Arc<dyn Pattern<T>>) -> Speed<T> {
    Speed { factor, inner }
}

/// Slow down by `factor`. `slow(2, p)` plays `p` once per two cycles.
pub fn slow<T: 'static>(factor: Cycle, inner: Arc<dyn Pattern<T>>) -> Speed<T> {
    // Inversion is exact rational: reciprocal of a/b is b/a. `slow 0` is
    // silence (Tidal), kept as a zero factor rather than a zero denominator.
    let factor = if factor.num() == 0 {
        Cycle::ZERO
    } else {
        Cycle::new(factor.den(), factor.num())
    };
    Speed { factor, inner }
}

// ─────────────────────────────────────────────────────────────────────────────
// when — conditional transform per cycle (`every n f` is `when (c mod n == 0)`).
// ─────────────────────────────────────────────────────────────────────────────

/// Apply a transform only on the cycles a predicate selects: query the
/// transformed pattern when `test(cycle)` holds, the inner pattern otherwise.
/// Tidal's `when` — the per-cycle conditional the surface's `every` lowers to
/// (§2.4). The transform is captured once at construction.
pub struct When<T> {
    test: Arc<dyn Fn(i64) -> bool + Send + Sync>,
    transformed: Arc<dyn Pattern<T>>,
    inner: Arc<dyn Pattern<T>>,
}

impl<T: 'static> Pattern<T> for When<T> {
    fn query_into(&self, state: State, out: &mut EventBuf<T>) {
        for (c, window) in cycle_windows(state.span) {
            let child: &dyn Pattern<T> = if (self.test)(c) {
                &*self.transformed
            } else {
                &*self.inner
            };
            child.query_into(state.with_span(window), out);
        }
    }
}

/// `when test f p` — apply `f` to `p` on the cycles where `test(cycle)` holds.
pub fn when<T: 'static, Test, F>(test: Test, f: F, p: Arc<dyn Pattern<T>>) -> When<T>
where
    Test: Fn(i64) -> bool + Send + Sync + 'static,
    F: FnOnce(Arc<dyn Pattern<T>>) -> Arc<dyn Pattern<T>>,
{
    let transformed = f(Arc::clone(&p));
    When { test: Arc::new(test), transformed, inner: p }
}

// ─────────────────────────────────────────────────────────────────────────────
// Helpers shared by the combinators.
// ─────────────────────────────────────────────────────────────────────────────

/// Iterate the integer cycles that overlap `span`. Half-open: a span
/// ending exactly on an integer boundary does not include that cycle.
#[inline]
fn cycles_overlapping(span: Span) -> core::ops::Range<i64> {
    let cstart = span.start.floor_i64();
    let cend = if span.end == Cycle::from_int(span.end.floor_i64()) {
        span.end.floor_i64()
    } else {
        span.end.floor_i64() + 1
    };
    cstart..cend
}

/// Each cycle that overlaps `span`, with the part of `span` inside it.
fn cycle_windows(span: Span) -> impl Iterator<Item = (i64, Span)> {
    cycles_overlapping(span).filter_map(move |c| {
        let cycle = Span::new(Cycle::from_int(c), Cycle::from_int(c + 1));
        Some((c, cycle.intersect(&span)?))
    })
}

/// Append what `inner` answers to `state`, with every time in it moved by
/// `map`: from the inner pattern's timeline back to the caller's.
fn query_mapped<T: 'static>(inner: &dyn Pattern<T>, state: State, out: &mut EventBuf<T>, map: impl Fn(Cycle) -> Cycle) {
    let base = out.len();
    inner.query_into(state, out);
    for ev in out.iter_mut().skip(base) {
        ev.whole = ev.whole.map(|w| Span::new(map(w.start), map(w.end)));
        ev.part = Span::new(map(ev.part.start), map(ev.part.end));
    }
}

/// Keep the events of `out` from `base` on that `keep` says to, which may
/// change them: in place, with no buffer beside it.
fn retain_from<T>(out: &mut EventBuf<T>, base: usize, mut keep: impl FnMut(&mut Event<T>) -> bool) {
    let mut w = base;
    for r in base..out.len() {
        if out.get_mut(r).is_some_and(&mut keep) {
            out.swap(w, r);
            w += 1;
        }
    }
    out.truncate(w);
}

/// Mirror a span around the centre of cycle `cycle`, for [`rev`]: an event at
/// `cycle + a` lands at `cycle + 1 − a`.
#[inline]
fn mirror_in_cycle(s: Span, cycle: Cycle) -> Span {
    let one = Cycle::ONE;
    let new_start = cycle + one - (s.end - cycle);
    let new_end = cycle + one - (s.start - cycle);
    Span::new(new_start, new_end)
}

// ─────────────────────────────────────────────────────────────────────────────
// rev — time-reverse events within each cycle.
// ─────────────────────────────────────────────────────────────────────────────

/// Reverse the inner pattern within each cycle. Events at `c + t` land
/// at `c + (1 − t)`; the per-cycle event multiset is preserved but
/// re-ordered in time.
pub struct Rev<T> {
    inner: Arc<dyn Pattern<T>>,
}

impl<T: 'static> Pattern<T> for Rev<T> {
    fn query_into(&self, state: State, out: &mut EventBuf<T>) {
        let span = state.span;
        // Query each overlapping cycle in full, mirror the events in place, then
        // re-intersect with the caller's span (dropping the ones that fall
        // outside it). Cycles are independent so the inner sees a `[c, c+1)`
        // window every time.
        for c in cycles_overlapping(span) {
            let cycle = Cycle::from_int(c);
            let cycle_span = Span::new(cycle, Cycle::from_int(c + 1));
            let base = out.len();
            self.inner.query_into(state.with_span(cycle_span), out);
            retain_from(out, base, |ev| {
                let Some(clipped) = mirror_in_cycle(ev.part, cycle).intersect(&span) else { return false };
                ev.whole = ev.whole.map(|wh| mirror_in_cycle(wh, cycle));
                ev.part = clipped;
                true
            });
        }
    }
}

/// Construct a `rev` pattern.
pub fn rev<T: 'static>(inner: Arc<dyn Pattern<T>>) -> Rev<T> {
    Rev { inner }
}

// ─────────────────────────────────────────────────────────────────────────────
// degrade / degrade_by — cycle-stable event drop (§4).
// ─────────────────────────────────────────────────────────────────────────────

/// Drop inner events with probability `prob`. The keep/drop draw is keyed
/// by the event's onset and source site (`hash_time_site`), not a walked
/// generator.
///
/// Determinism is *query-level* and order-independent (§4): the same span
/// always yields the same drop set, and querying cycle 3 is independent of
/// whether earlier cycles were queried — so an edit elsewhere in the patch
/// never reshuffles this `?`'s draws. The site is the
/// atom's `seed_site`: which atom of its quote it is, so neither an edit elsewhere
/// nor the spacing inside the quote moves a draw. An event that is kept takes a
/// new site ([`ONE_DROP`]), so drops over one another draw apart and their
/// chances multiply.
pub struct Degrade<T> {
    prob: f32,
    /// The site every event draws at, in place of its own ([`degrade_chord`]).
    site: Option<u64>,
    inner: Arc<dyn Pattern<T>>,
}

impl<T: 'static> Pattern<T> for Degrade<T> {
    fn query_into(&self, state: State, out: &mut EventBuf<T>) {
        let base = out.len();
        self.inner.query_into(state, out);
        retain_from(out, base, |ev| {
            // Cycle-stable (§4): the keep/drop draw is a pure function of the
            // event's onset and its source site, so it reproduces per cycle
            // and never depends on query order. Each atom has its own stream
            // for each drop over it. Events with no `seed_site` use site 0.
            let own = ev.seed_site.unwrap_or(0);
            ev.seed_site = Some(own.wrapping_add(ONE_DROP));
            let draw = unit_f64(hash_time_site(ev.whole_or_part().start, self.site.unwrap_or(own.into()))) as f32;
            // A draw just under 1 rounds up to 1.0 as an `f32`, and probability 1 drops it too.
            self.prob < 1.0 && draw >= self.prob
        });
    }
}

/// Drop inner events with `prob` probability (per event). NaN inputs
/// clamp to 0 (no degradation) so a host-supplied NaN can't poison the
/// rhythm.
pub fn degrade_by<T: 'static>(prob: f32, inner: Arc<dyn Pattern<T>>) -> Degrade<T> {
    let clamped = if prob.is_nan() {
        0.0
    } else {
        prob.clamp(0.0, 1.0)
    };
    Degrade { prob: clamped, site: None, inner }
}

/// [`degrade_by`] with one draw an instant, keyed by `site`: events that start
/// together are kept or dropped together, as all of Tidal's are. `drops` is how
/// many drops `inner` has in it. They count for the whole chord, and not note by
/// note, or a note with a `?` of its own would draw apart from the others here.
pub fn degrade_chord<T: 'static>(prob: f32, site: u32, drops: u32, inner: Arc<dyn Pattern<T>>) -> Degrade<T> {
    Degrade { site: Some(u64::from(drops) << 32 | u64::from(site)), ..degrade_by(prob, inner) }
}

// ─────────────────────────────────────────────────────────────────────────────
// within / chunk — region-local transforms (§2.4).
//
// `within (b,e) f` applies `f` only to the slice of each cycle in `[b, e)`;
// `chunk n f = slowcat [within (i/n,(i+1)/n) f]` rotates a within-window across
// the cycle, matching Tidal.
// ─────────────────────────────────────────────────────────────────────────────

/// The position of `t` within its cycle, in `[0, 1)` — exact rational.
#[inline]
fn cyclepos(t: Cycle) -> Cycle {
    t - Cycle::from_int(t.floor_i64())
}

/// One pattern where an onset's place in its cycle lies in `[b, e)`, and
/// another outside it. See [`within`].
pub struct Within<T> {
    b: Cycle,
    e: Cycle,
    transformed: Arc<dyn Pattern<T>>,
    inner: Arc<dyn Pattern<T>>,
}

impl<T: 'static> Pattern<T> for Within<T> {
    fn query_into(&self, state: State, out: &mut EventBuf<T>) {
        for (pattern, in_region) in [(&self.transformed, true), (&self.inner, false)] {
            let base = out.len();
            pattern.query_into(state, out);
            retain_from(out, base, |ev| {
                let pos = cyclepos(ev.whole_or_part().start);
                (pos >= self.b && pos < self.e) == in_region
            });
        }
    }
}

/// `within (b, e) f p` — apply `f` to `p` but keep its result only where the
/// onset's cycle-position lies in `[b, e)`; outside that window the original
/// `p` plays through. `stack [filterWhen∈[b,e) (f p), filterWhen∉[b,e) p]`
/// (Tidal `within`).
pub fn within<T: 'static, F>(b: Cycle, e: Cycle, f: F, p: Arc<dyn Pattern<T>>) -> Within<T>
where
    F: FnOnce(Arc<dyn Pattern<T>>) -> Arc<dyn Pattern<T>>,
{
    Within { b, e, transformed: f(Arc::clone(&p)), inner: p }
}

/// `chunk n f p` — divide each cycle into `n` slots and apply `f` to one slot,
/// the slot advancing each cycle: `slowcat [within (i/n,(i+1)/n) f | i ← 0..n]`
/// (§2.4). The slowcat advances the within-windows (Tidal), so a per-cycle-
/// varying inner is read at successive cycles — the canonical Tidal `chunk`.
pub fn chunk<T: 'static, F>(n: i64, f: F, p: Arc<dyn Pattern<T>>) -> Cat<T>
where
    F: Fn(Arc<dyn Pattern<T>>) -> Arc<dyn Pattern<T>>,
{
    if n <= 0 {
        return cat(vec![p]);
    }
    let children = (0..n)
        .map(|i| {
            let b = Cycle::new(i, n);
            let e = Cycle::new(i + 1, n);
            Arc::new(within(b, e, &f, Arc::clone(&p))) as Arc<dyn Pattern<T>>
        })
        .collect();
    cat(children)
}

// ─────────────────────────────────────────────────────────────────────────────
// swing_by — push the off-beat of every pair of subdivisions (§2.4).
// ─────────────────────────────────────────────────────────────────────────────

/// `swing_by x n p` — swing feel: in an n-subdivision frame, delay the second
/// half of each pair by `x`: `inside n (within (1/2, 1) (late x)) p` (§2.4),
/// where `inside n f = fast n . f . slow n`.
/// `swing_by(1/3, 8, p)` puts each off-beat 5/6 through its pair (a triplet
/// shuffle is `swing_by(1/6, 8, p)`). Rational-exact; matches Tidal's
/// `swingBy` (`oracle_swing_by`).
pub fn swing_by<T: 'static>(x: Cycle, n: i64, p: Arc<dyn Pattern<T>>) -> Speed<T> {
    let n = Cycle::from_int(n);
    let off_beat_late = within(Cycle::new(1, 2), Cycle::ONE, |frame| Arc::new(late(x, frame)), Arc::new(slow(n, p)));
    fast(n, Arc::new(off_beat_late))
}

// ─────────────────────────────────────────────────────────────────────────────
// Cycle-stable randomness (§4).
//
// A draw is a *pure function of time + draw-site*, never a walked generator,
// so a draw at cycle 3 depends only on cycle 3: it is independent of whether
// earlier cycles were queried, and an edit elsewhere in the patch never
// reshuffles it. The hash is splitmix64 over the rational time's bit pattern
// and the draw-site, deliberately *not* Tidal's float `timeToRand`, so `?`
// drops different events than Tidal would (docs/DIVERGENCES.md); the
// structure is the same.
// ─────────────────────────────────────────────────────────────────────────────

/// splitmix64 finaliser (Steele/Lea/Flood 2014). Not cryptographic —
/// it only picks which events `?` drops.
#[inline]
fn splitmix64(seed: u64) -> u64 {
    let mut z = seed.wrapping_add(0x9E37_79B9_7F4A_7C15);
    z = (z ^ (z >> 30)).wrapping_mul(0xBF58_476D_1CE4_E5B9);
    z = (z ^ (z >> 27)).wrapping_mul(0x94D0_49BB_1331_11EB);
    z ^ (z >> 31)
}

/// Hash a `Cycle` (exact rational time) to a seed, then fold in a site seed.
/// Both num and den enter the hash so distinct rationals decorrelate.
#[inline]
fn hash_time_site(time: Cycle, site: u64) -> u64 {
    let t = splitmix64((time.num() as u64).rotate_left(32) ^ (time.den() as u64));
    splitmix64(t ^ splitmix64(site))
}

/// Map a hashed seed to a uniform `f64` in `[0, 1)` (top 53 bits).
#[inline]
fn unit_f64(hashed: u64) -> f64 {
    (hashed >> 11) as f64 * (1.0 / (1u64 << 53) as f64)
}

// ─────────────────────────────────────────────────────────────────────────────
// Sample-and-hold — discrete value-pattern → param (§3.2).
//
// The seam's control-rate rule: a discrete value-pattern routed to a param is a
// *stepped* control — at an event's onset the param latches `event.value` and
// holds it until the next onset. This is modular-synth sample-and-hold, more
// musical than a per-event resample: the value persists between notes (a rest
// holds the last value for free — no event, no update) and across block
// boundaries (the carried `held` covers a window whose only events are
// continuations of a note that began earlier). De-zipper at the target with
// `|> smooth(t)`.
//
// Latched at the *onset* (part.begin == whole.begin), NOT the query midpoint —
// discrete values step on the downbeat. One sampled value over
// [onset, next_onset) — never integrate over the part.
// ─────────────────────────────────────────────────────────────────────────────

/// True when `ev` is a note *onset* — a discrete event whose part begins
/// exactly at its whole. A clipped continuation (a note that began in an
/// earlier query window) is not an onset and never re-latches S&H; an event
/// with no `whole` is never an onset.
#[inline]
pub fn is_onset<T>(ev: &Event<T>) -> bool {
    matches!(ev.whole, Some(w) if w.start == ev.part.start)
}

// ─────────────────────────────────────────────────────────────────────────────
// late — time shift (Tidal `rotR` / `~>`, §2.4).
//
// `late(t)` nudges the whole pattern later by `t` cycles; a negative `t` is
// Tidal's `early` (`rotL`), which is how the surface lowers `early`. `off` and
// `swing_by` are one-liners over it (§2.4).
// ─────────────────────────────────────────────────────────────────────────────

/// Shift a pattern in time by `offset` cycles (positive = later).
pub struct Shift<T> {
    offset: Cycle,
    inner: Arc<dyn Pattern<T>>,
}

impl<T: 'static> Pattern<T> for Shift<T> {
    fn query_into(&self, state: State, out: &mut EventBuf<T>) {
        let span = state.span;
        let q = Span::new(span.start - self.offset, span.end - self.offset);
        query_mapped(&*self.inner, state.with_span(q), out, |t| t + self.offset);
    }
}

/// `late t p` — nudge `p` later in time by `t` cycles (earlier if negative).
pub fn late<T: 'static>(offset: Cycle, inner: Arc<dyn Pattern<T>>) -> Shift<T> {
    Shift { offset, inner }
}

// ─────────────────────────────────────────────────────────────────────────────
// legato — how long a note is held.
// ─────────────────────────────────────────────────────────────────────────────

/// `legato x p` — see [`legato`].
pub struct Legato<T> {
    factor: Cycle,
    inner: Arc<dyn Pattern<T>>,
}

impl<T: 'static> Pattern<T> for Legato<T> {
    fn query_into(&self, state: State, out: &mut EventBuf<T>) {
        let base = out.len();
        self.inner.query_into(state, out);
        for ev in out.iter_mut().skip(base) {
            ev.hold = ev.hold * self.factor;
        }
    }
}

/// Hold each note for `factor` of the time it had. The events stay where they
/// are: only [`Event::off`] moves.
pub fn legato<T: 'static>(factor: Cycle, inner: Arc<dyn Pattern<T>>) -> Legato<T> {
    Legato { factor, inner }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn one_cycle() -> Span {
        Span::new(Cycle::ZERO, Cycle::ONE)
    }

    // ── timecat ──────────────────────────────────────────────────────────

    #[test]
    fn timecat_answers_with_every_slot_the_span_touches_and_no_other() {
        for weights in [&[1; 16][..], &[1; 7], &[2, 1], &[5, 1, 3, 1]] {
            let total = weights.iter().sum::<i64>();
            let p = timecat(weights.iter().enumerate().map(|(i, w)| (*w, Arc::new(pure(i)) as Arc<dyn Pattern<usize>>)).collect());
            // On the slots' edges, a hair off them, and over the end of a cycle.
            let hair = Cycle::new(1, 1 << 24);
            let edges = (-total..=2 * total).map(|i| Cycle::new(i, total)).flat_map(|t| [t - hair, t, t + hair]);
            let edges: Vec<_> = edges.collect();
            for (i, &start) in edges.iter().enumerate() {
                for &end in &edges[i + 1..] {
                    let span = Span::new(start, end);
                    let mut want = Vec::new();
                    for c in -2..3 {
                        let mut acc = 0;
                        for (i, w) in weights.iter().enumerate() {
                            let at = |n| Cycle::from_int(c) + Cycle::new(n, total);
                            want.extend(Span::new(at(acc), at(acc + w)).intersect(&span).map(|part| (i, part)));
                            acc += w;
                        }
                    }
                    let got: Vec<_> = p.query(State::new(span)).iter().map(|e| (e.value, e.part)).collect();
                    assert_eq!(got, want, "{weights:?} over {span:?}");
                }
            }
        }
    }

    // ── pure ─────────────────────────────────────────────────────────────

    #[test]
    fn pure_one_event_per_cycle() {
        let p = pure(7_i32);
        let evs = p.query(State::new(one_cycle()));
        assert_eq!(evs.len(), 1);
        assert_eq!(evs[0].value, 7);
        assert_eq!(evs[0].whole, Some(one_cycle()));
        assert_eq!(evs[0].part, one_cycle());
    }

    #[test]
    fn pure_emits_per_cycle_across_multi_cycle_query() {
        let p = pure(7_i32);
        let evs = p.query(State::new(Span::new(Cycle::ZERO, Cycle::from_int(3))));
        assert_eq!(evs.len(), 3);
    }

    #[test]
    fn pure_partial_overlap_clips_part_extent() {
        let p = pure(1_i32);
        // Query [1/4, 3/4): cycle [0, 1) overlaps; part should be [1/4, 3/4).
        let q = Span::new(Cycle::new(1, 4), Cycle::new(3, 4));
        let evs = p.query(State::new(q));
        assert_eq!(evs.len(), 1);
        assert_eq!(evs[0].whole, Some(one_cycle()));
        assert_eq!(evs[0].part, q);
    }

    // ── silence ──────────────────────────────────────────────────────────

    #[test]
    fn silence_emits_nothing() {
        let s: Silence<i32> = silence();
        let evs = s.query(State::new(one_cycle()));
        assert!(evs.is_empty());
    }

    // ── fastcat ──────────────────────────────────────────────────────────

    #[test]
    fn fastcat_two_steps_split_cycle_in_half() {
        let p1: Arc<dyn Pattern<i32>> = Arc::new(pure(1));
        let p2: Arc<dyn Pattern<i32>> = Arc::new(pure(2));
        let c = fastcat(vec![p1, p2]);
        let evs = c.query(State::new(one_cycle()));
        assert_eq!(evs.len(), 2);
        // First slot [0, 1/2) carries 1; second slot [1/2, 1) carries 2.
        assert_eq!(evs[0].value, 1);
        assert_eq!(evs[0].part, Span::new(Cycle::ZERO, Cycle::new(1, 2)));
        assert_eq!(evs[1].value, 2);
        assert_eq!(evs[1].part, Span::new(Cycle::new(1, 2), Cycle::ONE));
    }

    #[test]
    fn fastcat_empty_returns_no_events() {
        let c: TimeCat<i32> = fastcat(vec![]);
        let evs = c.query(State::new(one_cycle()));
        assert!(evs.is_empty());
    }

    // ── cat (Tidal-canonical: one child per cycle) ──────────────────────

    #[test]
    fn cat_plays_one_child_per_cycle_round_robin() {
        let p1: Arc<dyn Pattern<i32>> = Arc::new(pure(1));
        let p2: Arc<dyn Pattern<i32>> = Arc::new(pure(2));
        let c = cat(vec![p1, p2]);
        // Cycle 0 → child 0 (value 1); cycle 1 → child 1 (value 2);
        // cycle 2 → child 0 (round-robin).
        let evs = c.query(State::new(Span::new(Cycle::ZERO, Cycle::from_int(3))));
        assert_eq!(evs.len(), 3);
        assert_eq!(evs[0].value, 1);
        assert_eq!(evs[0].part, Span::new(Cycle::ZERO, Cycle::ONE));
        assert_eq!(evs[1].value, 2);
        assert_eq!(evs[1].part, Span::new(Cycle::ONE, Cycle::from_int(2)));
        assert_eq!(evs[2].value, 1);
        assert_eq!(evs[2].part, Span::new(Cycle::from_int(2), Cycle::from_int(3)));
    }

    #[test]
    fn cat_empty_returns_no_events() {
        let c: Cat<i32> = cat(vec![]);
        let evs = c.query(State::new(one_cycle()));
        assert!(evs.is_empty());
    }

    #[test]
    fn cat_advances_each_child_per_appearance() {
        // Tidal slowcat: a cycle-varying child must show successive cycles
        // each time it comes around. child0 = cat([10, 20]) varies per
        // cycle; child1 = pure(99). Over [0,4): 10, 99, 20, 99 — child0's
        // cycle 0 then its cycle 1 (NOT cycle 0 again). Tidal-pinned by
        // `oracle_tidal::oracle_slowcat`.
        let child0: Arc<dyn Pattern<i32>> = Arc::new(cat(vec![
            Arc::new(pure(10_i32)) as Arc<dyn Pattern<i32>>,
            Arc::new(pure(20_i32)) as Arc<dyn Pattern<i32>>,
        ]));
        let child1: Arc<dyn Pattern<i32>> = Arc::new(pure(99_i32));
        let c = cat(vec![child0, child1]);
        let evs = c.query(State::new(Span::new(Cycle::ZERO, Cycle::from_int(4))));
        let mut sorted = evs.clone();
        sorted.sort_by_key(|e| e.part.start);
        let vals: Vec<i32> = sorted.iter().map(|e| e.value).collect();
        assert_eq!(vals, vec![10, 99, 20, 99]);
    }

    // ── stack ────────────────────────────────────────────────────────────

    #[test]
    fn stack_layers_emit_concurrently() {
        let p1: Arc<dyn Pattern<i32>> = Arc::new(pure(1));
        let p2: Arc<dyn Pattern<i32>> = Arc::new(pure(2));
        let s = stack(vec![p1, p2]);
        let evs = s.query(State::new(one_cycle()));
        assert_eq!(evs.len(), 2);
        let values: Vec<i32> = evs.iter().map(|e| e.value).collect();
        assert!(values.contains(&1));
        assert!(values.contains(&2));
    }

    // ── fast / slow ──────────────────────────────────────────────────────

    #[test]
    fn fast_two_doubles_pure_events_per_cycle() {
        let inner: Arc<dyn Pattern<i32>> = Arc::new(pure(5));
        let f = fast(Cycle::from_int(2), inner);
        let evs = f.query(State::new(one_cycle()));
        // fast(2, pure(v)) plays pure(v) twice as fast, so two pulses
        // per cycle. Each pulse's `whole` half the cycle width.
        assert_eq!(evs.len(), 2);
        for ev in &evs {
            assert_eq!(ev.value, 5);
        }
    }

    #[test]
    fn slow_two_emits_one_event_per_two_cycles() {
        let inner: Arc<dyn Pattern<i32>> = Arc::new(pure(5));
        let s = slow(Cycle::from_int(2), inner);
        let evs = s.query(State::new(Span::new(Cycle::ZERO, Cycle::from_int(2))));
        // slow(2, pure) means pure's natural cycle gets stretched over
        // two query cycles → one event covering both.
        assert_eq!(evs.len(), 1);
    }

    #[test]
    fn fast_or_slow_by_zero_or_less_is_silent() {
        // Tidal: `fast 0` and `slow 0` are silence. A negative factor is
        // silence here too.
        let inner = || Arc::new(pure(5_i32)) as Arc<dyn Pattern<i32>>;
        let two = State::new(Span::new(Cycle::ZERO, Cycle::from_int(2)));
        for f in [Cycle::ZERO, Cycle::from_int(-1), Cycle::new(-1, 2)] {
            assert!(fast(f, Arc::new(fastcat(vec![inner(), inner()]))).query(two).is_empty(), "fast({f:?})");
            assert!(slow(f, inner()).query(two).is_empty(), "slow({f:?})");
        }
    }

    // ── when (the surface's `every`) ─────────────────────────────────────

    /// `every n f p` exactly as `fugue_eval::pattern_build` builds it.
    fn every(n: i64, f: impl FnOnce(Arc<dyn Pattern<i32>>) -> Arc<dyn Pattern<i32>>, p: Arc<dyn Pattern<i32>>) -> When<i32> {
        when(move |c| c.rem_euclid(n) == 0, f, p)
    }

    #[test]
    fn every_three_swaps_on_cycle_zero_three_six() {
        // every(3, replace-with-pure(99), pure(1))
        //   cycle 0: transformed → 99
        //   cycle 1: inner → 1
        //   cycle 2: inner → 1
        //   cycle 3: transformed → 99
        let inner: Arc<dyn Pattern<i32>> = Arc::new(pure(1_i32));
        let e = every(
            3_i64,
            |_| Arc::new(pure(99_i32)) as Arc<dyn Pattern<i32>>,
            inner,
        );
        let evs = e.query(State::new(Span::new(Cycle::ZERO, Cycle::from_int(4))));
        assert_eq!(evs.len(), 4);
        assert_eq!(evs[0].value, 99);
        assert_eq!(evs[1].value, 1);
        assert_eq!(evs[2].value, 1);
        assert_eq!(evs[3].value, 99);
    }

    #[test]
    fn every_one_applies_to_every_cycle() {
        // every(1, _) replaces every cycle.
        let inner: Arc<dyn Pattern<i32>> = Arc::new(pure(1_i32));
        let e = every(
            1_i64,
            |_| Arc::new(pure(99_i32)) as Arc<dyn Pattern<i32>>,
            inner,
        );
        let evs = e.query(State::new(Span::new(Cycle::ZERO, Cycle::from_int(3))));
        assert_eq!(evs.len(), 3);
        for ev in &evs {
            assert_eq!(ev.value, 99);
        }
    }

    // ── rev ──────────────────────────────────────────────────────────────

    #[test]
    fn rev_swaps_two_step_cat_order() {
        // fastcat([1, 2]) → events at [0,1/2) and [1/2,1). After rev:
        // value 2 lands in [0,1/2), value 1 in [1/2,1).
        let inner: Arc<dyn Pattern<i32>> = Arc::new(fastcat(vec![
            Arc::new(pure(1_i32)) as Arc<dyn Pattern<i32>>,
            Arc::new(pure(2_i32)) as Arc<dyn Pattern<i32>>,
        ]));
        let r = rev(inner);
        let evs = r.query(State::new(one_cycle()));
        assert_eq!(evs.len(), 2);
        // Sorted by part.start.
        let mut sorted = evs.clone();
        sorted.sort_by_key(|e| e.part.start);
        assert_eq!(sorted[0].value, 2);
        assert_eq!(sorted[0].part, Span::new(Cycle::ZERO, Cycle::new(1, 2)));
        assert_eq!(sorted[1].value, 1);
        assert_eq!(sorted[1].part, Span::new(Cycle::new(1, 2), Cycle::ONE));
    }

    #[test]
    fn rev_is_involutive() {
        // rev(rev(p)) ≡ p for the events landing in a cycle.
        let inner: Arc<dyn Pattern<i32>> = Arc::new(fastcat(vec![
            Arc::new(pure(1_i32)) as Arc<dyn Pattern<i32>>,
            Arc::new(pure(2_i32)) as Arc<dyn Pattern<i32>>,
            Arc::new(pure(3_i32)) as Arc<dyn Pattern<i32>>,
        ]));
        let twice: Arc<dyn Pattern<i32>> = Arc::new(rev(Arc::new(rev(Arc::clone(&inner)))));
        let direct = inner.query(State::new(one_cycle()));
        let through_rev = twice.query(State::new(one_cycle()));
        let direct_vals: Vec<i32> = direct.iter().map(|e| e.value).collect();
        let rev_vals: Vec<i32> = through_rev.iter().map(|e| e.value).collect();
        assert_eq!(direct_vals, rev_vals);
    }

    // ── degrade / degrade_by ─────────────────────────────────────────────

    #[test]
    fn degrade_by_zero_keeps_every_event() {
        let inner: Arc<dyn Pattern<i32>> = Arc::new(fastcat(vec![
            Arc::new(pure(1_i32)) as Arc<dyn Pattern<i32>>,
            Arc::new(pure(2_i32)) as Arc<dyn Pattern<i32>>,
            Arc::new(pure(3_i32)) as Arc<dyn Pattern<i32>>,
            Arc::new(pure(4_i32)) as Arc<dyn Pattern<i32>>,
        ]));
        let d = degrade_by(0.0, inner);
        let evs = d.query(State::new(one_cycle()));
        assert_eq!(evs.len(), 4);
    }

    #[test]
    fn degrade_by_one_drops_every_event() {
        let inner: Arc<dyn Pattern<i32>> = Arc::new(fastcat(vec![
            Arc::new(pure(1_i32)) as Arc<dyn Pattern<i32>>,
            Arc::new(pure(2_i32)) as Arc<dyn Pattern<i32>>,
        ]));
        let d = degrade_by(1.0, inner);
        let evs = d.query(State::new(one_cycle()));
        assert!(evs.is_empty());
    }

    #[test]
    fn degrade_by_one_drops_a_draw_that_rounds_up_to_one() {
        // At this cycle the draw is below 1 as an `f64` and is 1.0 as an `f32`.
        const CYCLE: i64 = 3_849_682;
        let draw = unit_f64(hash_time_site(Cycle::from_int(CYCLE), 0));
        assert!(draw < 1.0 && draw as f32 == 1.0, "the draw is {draw}");
        let d = degrade_by(1.0, Arc::new(pure(1_i32)));
        let span = Span::new(Cycle::from_int(CYCLE), Cycle::from_int(CYCLE + 1));
        assert!(d.query(State::new(span)).is_empty());
    }

    fn degrade_n_step(n: usize) -> Arc<dyn Pattern<i32>> {
        let steps: Vec<Arc<dyn Pattern<i32>>> = (0..n)
            .map(|i| Arc::new(pure(i as i32)) as Arc<dyn Pattern<i32>>)
            .collect();
        Arc::new(fastcat(steps))
    }

    #[test]
    fn degrade_by_half_keeps_roughly_half_over_many_cycles() {
        // Statistical test of the `r >= prob` predicate under cycle-stable
        // RNG (§4): each event's keep/drop is keyed by its onset, so the
        // distribution is sampled across CYCLES (not seeds — there is no
        // seed). A 16-step pattern degraded at 0.5 over 200 cycles should
        // keep close to half its events. A flipped predicate, a hash-range
        // off-by-one, or a bias pushes the fraction out of band.
        const STEPS: usize = 16;
        const CYCLES: i64 = 200;
        let d = degrade_by(0.5, degrade_n_step(STEPS));
        let kept = d
            .query(State::new(Span::new(Cycle::ZERO, Cycle::from_int(CYCLES))))
            .len();
        let frac = kept as f64 / (STEPS as i64 * CYCLES) as f64;
        assert!(
            (0.42..=0.58).contains(&frac),
            "degrade_by(0.5) keep fraction {frac:.3} outside [0.42, 0.58]",
        );
    }

    #[test]
    fn degrade_trace_is_cycle_stable_and_discriminating() {
        // Cycle-stable: querying the same span twice gives a byte-identical
        // survivor trace, AND the predicate must discriminate — not pass-all, not drop-all —
        // proving `r >= prob` does real work at an intermediate probability.
        const STEPS: usize = 8;
        const CYCLES: i64 = 4;
        let trace = || -> Vec<(Cycle, i32)> {
            degrade_by(0.5, degrade_n_step(STEPS))
                .query(State::new(Span::new(Cycle::ZERO, Cycle::from_int(CYCLES))))
                .iter()
                .map(|e| (e.part.start, e.value))
                .collect()
        };
        let a = trace();
        let b = trace();
        assert_eq!(a, b, "same span must reproduce the survivor trace");
        let total = STEPS as i64 * CYCLES;
        assert!(
            !a.is_empty() && (a.len() as i64) < total,
            "predicate must discriminate: kept {} of {total}",
            a.len(),
        );
    }

    #[test]
    fn degrade_draws_are_invariant_to_absolute_offset() {
        // The `?` keep/drop draw keys on `seed_site` (which atom of the quote), NOT the
        // absolute `src` — so relocating the quote in the file (a different
        // `src_base`) must NOT reshuffle which events drop, while `src` itself
        // shifts by the base. This is the seed_site/src split that the absolute-
        // span highlight rework depends on; without it, an edit elsewhere would
        // silently reshuffle every `?`.
        // (t, value, absolute src) per surviving event — one degrade trace.
        type Trace = Vec<(Cycle, f32, Option<(u32, u32)>)>;
        let trace = |base: Option<u32>| -> Trace {
            let p = crate::mininotation::parse_located::<f32, _>(
                "1? 2? 3? 4? 5? 6? 7? 8?",
                base,
                &[],
                |a| a.parse::<f32>().map(Some).map_err(|_| "nan".to_string()),
            )
            .unwrap();
            p.query(State::new(Span::new(Cycle::ZERO, Cycle::from_int(4))))
                .iter()
                .map(|e| (e.part.start, e.value, e.src))
                .collect()
        };
        let at0 = trace(Some(0));
        let at1000 = trace(Some(1000));

        // Same survivors + values regardless of absolute base.
        let draws0: Vec<_> = at0.iter().map(|(t, v, _)| (*t, *v)).collect();
        let draws1000: Vec<_> = at1000.iter().map(|(t, v, _)| (*t, *v)).collect();
        assert_eq!(draws0, draws1000, "absolute offset must not reshuffle `?` draws");
        assert!(!at0.is_empty() && at0.len() < 32, "predicate must discriminate");

        // ...but the absolute `src` DID shift by the base (proving src is absolute).
        assert!(
            at0.iter().zip(&at1000).all(|((_, _, s0), (_, _, s1))| matches!(
                (s0, s1),
                (Some(a), Some(b)) if b.0 == a.0 + 1000 && b.1 == a.1 + 1000
            )),
            "src must be absolute — shifted by src_base"
        );
    }

    // ── chunk ────────────────────────────────────────────────────────────

    #[test]
    fn chunk_applies_rev_to_the_moving_target_slot() {
        // chunk(2, rev, fastcat([1, 2, 3, 4])): each cycle splits into two
        // 1/2-cycle slots; `rev` applies to slot `c % 2`.
        //
        //   cycle 0, target slot 0:
        //     slot 0 = rev([1 2 3 4]) clipped to [0, 1/2)   → [4, 3]
        //     slot 1 = inner          clipped to [1/2, 1)   → [3, 4]
        //   cycle 1, target slot 1:
        //     slot 0 = inner          clipped to [1, 3/2)   → [1, 2]
        //     slot 1 = rev([1 2 3 4]) clipped to [3/2, 2)   → [2, 1]
        //
        // This pins the actual semantics: `rev` is applied, it lands on
        // slot `c % n` (not slot 0 every cycle, not the inner), and the
        // non-target slots pass the inner through unchanged. A `rev` over
        // a multi-step inner *is* observable over a sub-cycle window
        // (unlike `pure(99)`, which emits nothing per sub-slot).
        let inner: Arc<dyn Pattern<i32>> = Arc::new(fastcat(vec![
            Arc::new(pure(1_i32)) as Arc<dyn Pattern<i32>>,
            Arc::new(pure(2_i32)) as Arc<dyn Pattern<i32>>,
            Arc::new(pure(3_i32)) as Arc<dyn Pattern<i32>>,
            Arc::new(pure(4_i32)) as Arc<dyn Pattern<i32>>,
        ]));
        let c = chunk(
            2_i64,
            |p| Arc::new(rev(p)) as Arc<dyn Pattern<i32>>,
            inner,
        );
        let evs = c.query(State::new(Span::new(Cycle::ZERO, Cycle::from_int(2))));
        let mut sorted = evs.clone();
        sorted.sort_by_key(|e| e.part.start);
        let vals: Vec<i32> = sorted.iter().map(|e| e.value).collect();
        // cycle 0: [4,3] (rev slot) ++ [3,4] (inner slot)
        // cycle 1: [1,2] (inner slot) ++ [2,1] (rev slot)
        assert_eq!(vals, vec![4, 3, 3, 4, 1, 2, 2, 1]);
    }

    #[test]
    fn chunk_zero_n_falls_through_to_inner() {
        // n <= 0 is a degenerate guard: the inner plays untouched.
        let inner: Arc<dyn Pattern<i32>> = Arc::new(fastcat(vec![
            Arc::new(pure(1_i32)) as Arc<dyn Pattern<i32>>,
            Arc::new(pure(2_i32)) as Arc<dyn Pattern<i32>>,
        ]));
        let c = chunk(0_i64, |p| Arc::new(rev(p)) as Arc<dyn Pattern<i32>>, inner);
        let evs = c.query(State::new(one_cycle()));
        let vals: Vec<i32> = evs.iter().map(|e| e.value).collect();
        assert_eq!(vals, vec![1, 2]);
    }

    // ── late ─────────────────────────────────────────────────────────────

    #[test]
    fn late_and_early_shift_in_opposite_directions() {
        // fastcat[1,2]: 1@[0,1/2), 2@[1/2,1). late by 1/4 → 1@[1/4,3/4),
        // and 2's onset moves to 3/4 with its tail wrapping past the cycle.
        let p: Arc<dyn Pattern<i32>> = Arc::new(fastcat(vec![
            Arc::new(pure(1_i32)) as Arc<dyn Pattern<i32>>,
            Arc::new(pure(2_i32)) as Arc<dyn Pattern<i32>>,
        ]));
        let q = Span::new(Cycle::ZERO, Cycle::ONE);
        let quarter = Cycle::new(1, 4);

        let lated = late(quarter, Arc::clone(&p)).query(State::new(q));
        // The event whose onset (whole.start) is 1/4 carries value 1.
        let one = lated
            .iter()
            .find(|e| e.whole.map(|w| w.start) == Some(quarter))
            .expect("value-1 whole shifted to 1/4");
        assert_eq!(one.value, 1);
        assert_eq!(one.whole, Some(Span::new(quarter, Cycle::new(3, 4))));

        // A negative shift (the surface's `early`) moves value 2's whole to [1/4,3/4).
        let earlied = late(Cycle::ZERO - quarter, Arc::clone(&p)).query(State::new(q));
        let two = earlied
            .iter()
            .find(|e| e.value == 2)
            .expect("value 2 present");
        assert_eq!(two.whole, Some(Span::new(quarter, Cycle::new(3, 4))));
    }

    #[test]
    fn events_without_a_whole_are_never_onsets() {
        // An event with no `whole` has no onset, so it never steps a knob.
        let evs = [Event { whole: None, part: one_cycle(), value: 0.5_f64, src: None, seed_site: None, hold: Cycle::ONE }];
        assert!(!evs.iter().any(is_onset));
    }
}
