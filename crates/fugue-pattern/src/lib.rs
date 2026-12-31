//! **fugue-pattern** — the Tidal-canonical pattern algebra for fugue.
//!
//! The combinator library (`pure`, `silence`, `cat`/`fastcat`, `stack`,
//! `fast`/`slow`, `when`, `rev`, …) and the mini-notation parser that lowers
//! `~ * [ ] < > _ ?` onto it.
//!
//! # The contract
//!
//! [`Pattern<T>`] *appends* the events landing in a half-open time span onto a
//! caller-provided buffer ([`Pattern::query_into`]; [`Pattern::query`] is the
//! allocating convenience wrapper for off-thread / test callers). Queries are
//! `Send + Sync` (parallelisable in principle, on-thread today). Randomness is
//! cycle-stable — a pure function of time + draw-site (§4) — so re-running a
//! query produces byte-identical event traces *regardless of query order*.
//! `fugue-eval/tests/block_exactness.rs` holds the examples to it for queries cut
//! at other places, by rendering them at several block sizes. A bare § is a
//! section of `docs/DESIGN.md`.
//!
//! Time is exact rational. [`Cycle`] is a `Ratio<i64>` over the musical
//! cycle — float drift is unrepresentable. [`Span`] is a half-open
//! `[start, end)` range of them. (This is what the Tidal heritage calls an "arc";
//! we use `Span` to keep `alloc::sync::Arc` unambiguous in Rust code.)
//!
//! # Layout
//!
//! - [`Cycle`] / [`Span`] / [`Event`] — the time / event substrate.
//! - [`Pattern`] — the trait every combinator implements.
//! - [`combinators`] — the algebra; [`mininotation`] — the quote parser.

#![cfg_attr(not(any(test, feature = "std")), no_std)]
#![cfg_attr(not(test), warn(clippy::std_instead_of_core, clippy::std_instead_of_alloc, clippy::alloc_instead_of_core))]
#![cfg_attr(not(test), deny(clippy::indexing_slicing, clippy::string_slice, clippy::unwrap_used, clippy::expect_used, clippy::panic, clippy::unreachable))]
#![forbid(unsafe_code)]

#[macro_use]
extern crate alloc;

pub mod combinators;
pub mod mininotation;

use smallvec::SmallVec;

// ─────────────────────────────────────────────────────────────────────────────
// Cycle — exact rational time over the musical cycle.
// ─────────────────────────────────────────────────────────────────────────────

/// Exact rational representation of a time point on the musical cycle.
///
/// The algebra is exact-rational so float drift in `fast(n, p)` /
/// `slow(n, p)` is unrepresentable. Every constructor and arithmetic result
/// is reduced. Intermediate products are taken in `i64` when they provably
/// fit and in `i128` otherwise; both paths give the same result. A *reduced*
/// value past `i64` (groups of coprime sizes nested dozens deep) is rounded to
/// one that fits, or held at the end of the range.
///
/// Implements `Eq`, `Ord`, and basic arithmetic. The reduced form is unique
/// per value (gcd of num/den is always 1 after `new`), so comparing the two
/// fields is exact equality.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Cycle {
    num: i64,
    den: i64, // invariant: den > 0
}

impl Cycle {
    /// The cycle-zero start point.
    pub const ZERO: Self = Cycle { num: 0, den: 1 };

    /// One whole cycle.
    pub const ONE: Self = Cycle { num: 1, den: 1 };

    /// Construct a reduced rational. Panics on `den == 0` (debug-only;
    /// in release this returns `Cycle::ZERO` to keep audio-thread queries
    /// from unwinding under rtsan).
    #[inline]
    pub fn new(num: i64, den: i64) -> Self {
        debug_assert!(den != 0, "Cycle::new: denominator must be non-zero");
        Self::reduce(num, den)
    }

    /// [`reduce_wide`](Self::reduce_wide) for operands already in `i64`, in
    /// 64-bit arithmetic: the 128-bit divisions are software routines on
    /// every target, and pattern queries reduce several times per event.
    #[inline]
    fn reduce(num: i64, den: i64) -> Self {
        if den == 0 {
            return Self::ZERO;
        }
        // Unsigned magnitudes, so `i64::MIN` needs no special case.
        let (n, d) = (num.unsigned_abs(), den.unsigned_abs());
        let (n, d) = if d.is_power_of_two() {
            // Block boundaries sit on a 2⁻²⁴ grid (the engine's
            // `float_to_cycle`), so this is the usual case: the gcd is the
            // shared power of two. `n == 0` counts 64 zeros, giving `0 / 1`.
            let k = n.trailing_zeros().min(d.trailing_zeros());
            (n >> k, d >> k)
        } else {
            let g = gcd_u64(n, d);
            (n / g, d / g)
        };
        if (n | d) >> 63 != 0 {
            return Self::reduce_wide(num.into(), den.into()); // 2⁶³, of `i64::MIN`
        }
        let num = if (num < 0) != (den < 0) { n.wrapping_neg() } else { n };
        Cycle { num: num as i64, den: d as i64 }
    }

    /// Reduce `num / den` in `i128`, normalise the sign onto the numerator,
    /// then narrow. `den == 0` gives `ZERO` (callers assert it in debug).
    /// A value of 2⁶³ or more is held at the largest there is. The path for
    /// products past `i64`, and the reference `reduce` is tested against.
    #[cold]
    fn reduce_wide(num: i128, den: i128) -> Self {
        if den == 0 {
            return Self::ZERO;
        }
        let (n, d) = if den < 0 { (-num, -den) } else { (num, den) };
        let g = gcd_u128(n.unsigned_abs(), d.unsigned_abs()) as i128;
        let (n, d) = (n / g, d / g);
        // Bits past the 63 an `i64` magnitude has. Narrowed as it is, `d`
        // could come out zero, and `floor_i64` divides by it.
        match 65_u32.saturating_sub((n.unsigned_abs() | d.unsigned_abs()).leading_zeros()) {
            0 => Cycle { num: n as i64, den: d as i64 },
            _ if (n / d).unsigned_abs() > i64::MAX as u128 => {
                Cycle { num: if n < 0 { -i64::MAX } else { i64::MAX }, den: 1 }
            }
            over => Self::reduce_wide(n / (1 << over), (d >> over).max(1)),
        }
    }

    /// Lift an integer.
    #[inline]
    pub fn from_int(n: i64) -> Self {
        Cycle { num: n, den: 1 }
    }

    /// The numerator (always reduced).
    #[inline]
    pub fn num(&self) -> i64 {
        self.num
    }

    /// The denominator (always reduced, always positive).
    #[inline]
    pub fn den(&self) -> i64 {
        self.den
    }

    /// Floor of `self` as an integer: the index of the cycle `self` lies in.
    #[inline]
    pub fn floor_i64(&self) -> i64 {
        self.num.div_euclid(self.den)
    }

    /// Lossy cast to `f64`, for the engine's cycle → sample conversion. The
    /// exact value lives in `(num, den)`; this rounding is for the boundary
    /// of the pattern system only.
    #[inline]
    pub fn to_f64(&self) -> f64 {
        self.num as f64 / self.den as f64
    }
}

impl PartialOrd for Cycle {
    fn partial_cmp(&self, other: &Self) -> Option<core::cmp::Ordering> {
        Some(self.cmp(other))
    }
}

impl Ord for Cycle {
    fn cmp(&self, other: &Self) -> core::cmp::Ordering {
        // a/b cmp c/d == (a·d) cmp (c·b) when b·d > 0.
        // Both denominators are positive by invariant; products that may
        // not fit i64 widen to i128, so the cross-product can't overflow.
        if let (Some(lhs), Some(rhs)) =
            (small_product(self.num, other.den), small_product(other.num, self.den))
        {
            return lhs.cmp(&rhs);
        }
        let lhs = (self.num as i128) * (other.den as i128);
        let rhs = (other.num as i128) * (self.den as i128);
        lhs.cmp(&rhs)
    }
}

impl Cycle {
    /// `self + sign · rhs`, for `sign` 1 or -1.
    #[inline(always)]
    fn plus(self, sign: i64, rhs: Self) -> Self {
        // a/b ± c/d = (a·d ± c·b) / (b·d), reduced.
        if let (Some(ad), Some(cb), Some(bd)) = (
            small_product(self.num, rhs.den),
            small_product(rhs.num, self.den),
            small_product(self.den, rhs.den),
        ) {
            return Cycle::reduce(ad + sign * cb, bd);
        }
        let num = self.num as i128 * rhs.den as i128 + sign as i128 * (rhs.num as i128 * self.den as i128);
        Cycle::reduce_wide(num, self.den as i128 * rhs.den as i128)
    }

    /// `(a·b) / (c·d)`, reduced.
    #[inline]
    fn of_products([a, b]: [i64; 2], [c, d]: [i64; 2]) -> Self {
        if let (Some(num), Some(den)) = (small_product(a, b), small_product(c, d)) {
            return Cycle::reduce(num, den);
        }
        Cycle::reduce_wide(a as i128 * b as i128, c as i128 * d as i128)
    }
}

impl core::ops::Add for Cycle {
    type Output = Cycle;
    #[inline]
    fn add(self, rhs: Self) -> Cycle {
        self.plus(1, rhs)
    }
}

impl core::ops::Sub for Cycle {
    type Output = Cycle;
    #[inline]
    fn sub(self, rhs: Self) -> Cycle {
        self.plus(-1, rhs)
    }
}

impl core::ops::Mul for Cycle {
    type Output = Cycle;
    #[inline]
    fn mul(self, rhs: Self) -> Cycle {
        Cycle::of_products([self.num, rhs.num], [self.den, rhs.den])
    }
}

impl core::ops::Div for Cycle {
    type Output = Cycle;
    #[inline]
    fn div(self, rhs: Self) -> Cycle {
        debug_assert!(rhs.num != 0, "Cycle div by zero");
        if rhs.num == 0 {
            return Cycle::ZERO;
        }
        Cycle::of_products([self.num, rhs.den], [self.den, rhs.num])
    }
}

/// `a · b` when its magnitude is certain to be below 2⁶², so that the sum or
/// difference of two such products fits `i64` as well; `None` when it may not
/// be. The test is on operand widths (`|x| < 2^(64 − leading zeros)`) because
/// `checked_mul` on `i64` is itself a 128-bit multiply in WebAssembly.
#[inline]
fn small_product(a: i64, b: i64) -> Option<i64> {
    let zeros = a.unsigned_abs().leading_zeros() + b.unsigned_abs().leading_zeros();
    if zeros >= 66 { Some(a * b) } else { None }
}

/// [`gcd_u128`] in 64 bits.
#[inline]
fn gcd_u64(mut a: u64, mut b: u64) -> u64 {
    while b != 0 {
        (a, b) = (b, a % b);
    }
    a.max(1)
}

/// Greatest common divisor, at least 1 (so `0 / d` reduces to `0 / 1`).
#[inline]
fn gcd_u128(mut a: u128, mut b: u128) -> u128 {
    while b != 0 {
        let t = b;
        b = a % b;
        a = t;
    }
    a.max(1)
}

// ─────────────────────────────────────────────────────────────────────────────
// Span — half-open time range [start, end) over Cycles.
//
// Named `Span` rather than `Arc` (the Tidal heritage) so it doesn't clash
// with `alloc::sync::Arc` in Rust code. Patterns are stored behind
// `alloc::sync::Arc<dyn Pattern>` (the hot-swap boundary); keeping both names
// unambiguous matters.
// ─────────────────────────────────────────────────────────────────────────────

/// Half-open time range `[start, end)` over [`Cycle`]s. `start <= end` is an
/// invariant; `start == end` is the empty span. `Copy` (two `Cycle`s).
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct Span {
    pub start: Cycle,
    pub end: Cycle,
}

impl Span {
    /// Construct a span. Endpoints the wrong way round are swapped: two
    /// instants a rounding apart (see [`Cycle`]) can change places.
    #[inline]
    pub fn new(start: Cycle, end: Cycle) -> Self {
        if start <= end {
            Span { start, end }
        } else {
            Span {
                start: end,
                end: start,
            }
        }
    }

    /// Intersection: the [`Span`] common to `self` and `other`, or `None`
    /// if they are disjoint or touch at one point. Combinators clip each
    /// event's `part` to the query window with it.
    #[inline]
    pub fn intersect(&self, other: &Self) -> Option<Span> {
        let start = self.start.max(other.start);
        let end = self.end.min(other.end);
        (start < end).then_some(Span { start, end })
    }
}

// ─────────────────────────────────────────────────────────────────────────────
// Event — a value at a time span.
// ─────────────────────────────────────────────────────────────────────────────

/// A pattern event: an emitted value carrying its temporal extent.
///
/// `whole` is the event's *natural* span: the cycle-fraction the event would
/// occupy if the query window were unbounded. Every pattern this crate builds
/// is discrete, so `whole` is always `Some`; `None` is Tidal's continuous
/// event, which [`Event::whole_or_part`] and [`combinators::is_onset`] still
/// handle. `part` is the intersection of `whole` with the query window;
/// consumers walk events in query order (the arrangement's span prologue
/// deliberately preserves it — allocation order is part of byte-identity).
///
/// `T` is the typed payload: `f32` for the engine, `fugue_tonal::Chord` for
/// chord quotes.
///
/// `src` is the **absolute `.fugue` byte range** of the mini-notation atom
/// this event came from — `None` for events not built from located
/// mini-notation (plain `pure`). Leaf atoms stamp it via
/// [`combinators::pure_located`]; every re-timing combinator copies it
/// through unchanged, so a transformed event (`rev`, `when`, `chunk`, …)
/// still points at the atom that produced it. This is what lets the
/// playground highlight the playing step correctly under pattern transforms.
///
/// `seed_site` is the same atom's place among its quote's atoms (rests
/// counted), used only as the decorrelation key for `?`/randomness
/// (`Degrade`, §4). Moving the quote in the file, or spacing it out, shifts
/// `src` but not `seed_site`. `None` for events not built from a quote. Each
/// drop the event comes through adds [`ONE_DROP`], so that the next draws apart.
///
/// `hold` is how much of its `whole` a note is held for ([`combinators::legato`]),
/// 1 until something changes it. It is beside the `whole`, not in it, so that a
/// note may run on past its step and every re-timing still works on steps.
#[derive(Clone, Debug)]
pub struct Event<T> {
    pub whole: Option<Span>,
    pub part: Span,
    pub value: T,
    pub src: Option<(u32, u32)>,
    pub seed_site: Option<u32>,
    pub hold: Cycle,
}

/// One in the top byte of a `seed_site`, which counts the drops an event has come through.
pub const ONE_DROP: u32 = 1 << 24;

impl<T> Event<T> {
    /// The event's structural span: its `whole` if discrete, else its
    /// `part` (continuous events have `whole = None`). This is Tidal's
    /// `wholeOrPart` — the span the value side is queried over where one pattern
    /// gives the rhythm to another (`n`), so a discrete event's full natural
    /// extent (not just the clipped query window) structures the sub-query.
    #[inline]
    pub fn whole_or_part(&self) -> Span {
        self.whole.unwrap_or(self.part)
    }

    /// Where a note that starts with this event ends.
    #[inline]
    pub fn off(&self) -> Cycle {
        let Span { start, end } = self.whole_or_part();
        if self.hold == Cycle::ONE { end } else { start + (end - start) * self.hold }
    }
}

/// The inline capacity of an [`EventBuf`] before it spills to the heap.
///
/// It sizes the off-thread [`Pattern::query`] wrapper. It is **not** an upper bound on a block's events: `"<Cm11>" |> voicing |>
/// off(1/64, rev)` puts 18 events in one 128-frame block at 120 bpm / 48 kHz,
/// and every further `off` doubles that. The audio thread does not rely on it:
/// it calls [`Pattern::query_into`] with a buffer the arrangement reserved at
/// build time to the tree's event bound (`fugue_eval::pattern_build::event_bound`,
/// docs/DESIGN.md §13, *Consumption*), so a warmed query never grows. Pinned under rtsan by
/// `host/native/tests/rtsan_smoke.rs`, `chord_off_pad_spiller_steps_under_rtsan_clean`.
pub const EVENT_INLINE_CAP: usize = 16;

/// SmallVec specialisation used throughout the crate to avoid mentioning
/// the inline size at every site.
pub type EventBuf<T> = SmallVec<[Event<T>; EVENT_INLINE_CAP]>;

// ─────────────────────────────────────────────────────────────────────────────
// State — the query context (§2.1).
// ─────────────────────────────────────────────────────────────────────────────

/// The argument to [`Pattern::query`]: the half-open query [`Span`].
///
/// Randomness is a pure function of time + draw-site (cycle-stable, §4), so
/// no generator is threaded through the query and a draw never depends on
/// query order.
#[derive(Clone, Copy, Debug)]
pub struct State {
    /// The half-open `[start, end)` window to query.
    pub span: Span,
    /// Whether the caller's buffer may grow ([`State::in_room`]).
    grow: bool,
}

impl State {
    /// A query state over `span`.
    #[inline]
    pub fn new(span: Span) -> Self {
        State { span, grow: true }
    }

    /// The same, for a caller that must not allocate: an event the buffer has no
    /// room for is left out. The engine's buffers have room for what a pattern
    /// can hold, but for one with a dozen or more shifts like `late(355/977)`, whose
    /// times no longer fit a [`Cycle`]: rounded, they can touch a cycle more.
    #[inline]
    pub fn in_room(span: Span) -> Self {
        State { span, grow: false }
    }

    /// Add `event` to `out`, as every combinator that makes one does.
    #[inline]
    pub fn put<T>(self, out: &mut EventBuf<T>, event: Event<T>) {
        if self.grow || out.len() < out.capacity() {
            out.push(event);
        }
    }

    /// The same state with a different span — for sub-queries that re-time
    /// the window.
    #[inline]
    pub fn with_span(self, span: Span) -> Self {
        State { span, ..self }
    }
}

// ─────────────────────────────────────────────────────────────────────────────
// Pattern — the trait every combinator implements.
// ─────────────────────────────────────────────────────────────────────────────

/// A pure pattern: given a query [`State`] (a half-open span), appends the
/// events that land in that span onto a caller-provided buffer.
///
/// # Contract
///
/// - **`Send + Sync`** — patterns are built off the audio thread and moved
///   onto it inside the engine; the arrangement queries them there.
/// - **`'static`** — patterns outlive their construction site so they can
///   be stored in `Arc<dyn Pattern<T>>` for atomic hot-swap.
/// - **Determinism** — two calls with the same `State` produce byte-identical
///   events. Randomness is cycle-stable (§4), so this
///   holds *regardless of query order* — no walked generator to desync.
/// - **No audio-thread allocation** — [`query_into`](Pattern::query_into)
///   *appends*, so a combinator writes its children straight into the caller's
///   buffer and transforms `out[base..]` in place; there is no per-query
///   intermediate on the same-typed spine. Once the caller's buffer is reserved
///   to the tree's event bound (the arrangement does this at build), the query
///   never grows on the audio thread (N4 in `CLAUDE.md`). See [`EVENT_INLINE_CAP`].
pub trait Pattern<T>: Send + Sync + 'static {
    /// Append this pattern's events for `state`'s half-open span onto `out`
    /// (**appending**, not replacing — `out` may already hold a parent
    /// combinator's earlier children). Each event carries its natural `whole`
    /// extent (or `None` for continuous patterns) and its `part` extent (the
    /// intersection with the span). Appending is the whole design
    /// (docs/DESIGN.md §13, *Consumption*): no intermediate per-query buffer, and no
    /// audio-thread allocation once `out`'s capacity covers the build-time bound.
    fn query_into(&self, state: State, out: &mut EventBuf<T>);

    /// Query into a fresh buffer and return it — the allocating convenience
    /// wrapper for off-thread / test callers. The audio thread reuses a
    /// persistent buffer via [`query_into`](Pattern::query_into) instead (N4).
    fn query(&self, state: State) -> EventBuf<T> {
        let mut out = EventBuf::new();
        self.query_into(state, &mut out);
        out
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn cycle_reduces_on_construction() {
        let c = Cycle::new(6, 8);
        assert_eq!(c.num(), 3);
        assert_eq!(c.den(), 4);
    }

    #[test]
    fn cycle_negative_denominator_is_normalised() {
        let c = Cycle::new(1, -2);
        assert_eq!(c.num(), -1);
        assert_eq!(c.den(), 2);
    }

    #[test]
    fn cycle_arithmetic_stays_exact() {
        // 1/3 + 1/3 + 1/3 == 1 (exact in rational, drifts in f64).
        let third = Cycle::new(1, 3);
        let sum = third + third + third;
        assert_eq!(sum, Cycle::ONE);
    }

    #[test]
    fn cycle_floor_negative() {
        assert_eq!(Cycle::new(-1, 3).floor_i64(), -1);
        assert_eq!(Cycle::new(-3, 3).floor_i64(), -1);
        assert_eq!(Cycle::new(-4, 3).floor_i64(), -2);
    }

    #[test]
    fn cycle_ord_uses_cross_product() {
        // 1/3 < 1/2 should be true via cross-product comparison.
        assert!(Cycle::new(1, 3) < Cycle::new(1, 2));
        assert!(Cycle::new(2, 3) > Cycle::new(1, 2));
        assert_eq!(Cycle::new(2, 4), Cycle::new(1, 2));
    }

    #[test]
    fn span_intersect_overlapping() {
        let a = Span::new(Cycle::ZERO, Cycle::new(3, 4));
        let b = Span::new(Cycle::new(1, 2), Cycle::ONE);
        let i = a.intersect(&b).expect("overlapping spans intersect");
        assert_eq!(i.start, Cycle::new(1, 2));
        assert_eq!(i.end, Cycle::new(3, 4));
    }

    #[test]
    fn span_intersect_disjoint() {
        let a = Span::new(Cycle::ZERO, Cycle::new(1, 4));
        let b = Span::new(Cycle::new(1, 2), Cycle::ONE);
        assert!(a.intersect(&b).is_none());
    }

    #[test]
    fn span_intersect_touching_is_disjoint() {
        // [0, 1/2) and [1/2, 1) touch at 1/2 but the half-open semantics
        // mean they share no point.
        let a = Span::new(Cycle::ZERO, Cycle::new(1, 2));
        let b = Span::new(Cycle::new(1, 2), Cycle::ONE);
        assert!(a.intersect(&b).is_none());
    }

    #[test]
    fn cycle_arithmetic_reduces_before_narrowing() {
        // Products past i64 that reduce back into range stay exact: the
        // intermediate is i128. Narrowing first would wrap.
        let big = 1_i64 << 62;
        assert_eq!(Cycle::new(3, big) * Cycle::new(big, 3), Cycle::ONE);
        assert_eq!(Cycle::new(1, big) + Cycle::new(1, big), Cycle::new(1, big / 2));
        assert_eq!(Cycle::new(i64::MIN, i64::MIN), Cycle::ONE);
    }

    #[test]
    fn a_value_past_i64_rounds_to_one_that_fits() {
        let big = Cycle::from_int(1 << 62);
        let tiny = Cycle::new(1, 1 << 62);
        assert_eq!((tiny * Cycle::new(1, 4)).floor_i64(), 0);
        assert_eq!((big * Cycle::from_int(4)).den(), 1);
        assert_eq!((big + tiny).floor_i64(), 1 << 62);
        assert_eq!((Cycle::ONE + tiny * Cycle::new(1, 3)).floor_i64(), 1);
    }

    #[test]
    fn a_value_too_large_is_held_at_the_largest() {
        let big = Cycle::from_int(1 << 62);
        let (most, least) = (Cycle::from_int(i64::MAX), Cycle::from_int(-i64::MAX));
        for past in [big + big, big * Cycle::from_int(3), most + Cycle::ONE, most * most, most * Cycle::new(4, 3)] {
            assert_eq!(past, most);
            assert_eq!(Cycle::ZERO - past, least);
        }
        for past in [big * Cycle::from_int(-2), least - Cycle::ONE, least * most] {
            assert_eq!(past, least);
        }
        // Up to there a whole number is itself.
        assert_eq!(big + (big - Cycle::ONE), most);
    }

    /// Every operation against the same expression held in `i128` throughout
    /// and reduced by `reduce_wide`: the 64-bit path must be invisible.
    #[test]
    fn cycle_fast_path_matches_the_wide_path() {
        // Compare the fields, not `==`, and report the operands.
        fn same(what: &str, args: [i64; 4], got: Cycle, want: Cycle) {
            assert_eq!((got.num, got.den), (want.num, want.den), "{what} {args:?}");
        }
        fn check_new(n: i64, d: i64) -> Cycle {
            let c = Cycle::reduce(n, d);
            same("reduce", [n, d, 0, 0], c, Cycle::reduce_wide(n as i128, d as i128));
            if d != 0 {
                same("new", [n, d, 0, 0], Cycle::new(n, d), c);
            }
            c
        }
        fn check_ops(x: Cycle, y: Cycle) {
            let args = [x.num, x.den, y.num, y.den];
            let [a, b, c, d] = args.map(i128::from);
            same("add", args, x + y, Cycle::reduce_wide(a * d + c * b, b * d));
            same("sub", args, x - y, Cycle::reduce_wide(a * d - c * b, b * d));
            same("mul", args, x * y, Cycle::reduce_wide(a * c, b * d));
            if y.num != 0 {
                same("div", args, x / y, Cycle::reduce_wide(a * d, b * c));
            }
            assert_eq!(x.cmp(&y), (a * d).cmp(&(c * b)), "cmp {args:?}");
        }

        // Small, highly composite and prime values, the engine's 2²⁴ grid,
        // and both sides of every width a product check could get wrong.
        let mut edges = vec![0, 1, 2, 3, 5, 7, 12, 97, 360, 5040, 720_720, 1_000_003];
        for bit in [24, 30, 31, 32, 33, 46, 61, 62] {
            edges.extend([(1_i64 << bit) - 1, 1 << bit, (1 << bit) + 1]);
        }
        edges.push(i64::MAX);
        edges.extend(edges.clone().iter().map(|v| -v));
        edges.push(i64::MIN);

        let mut values = Vec::new();
        for &n in &edges {
            for &d in &edges {
                values.push(check_new(n, d));
            }
        }
        values.sort_by_key(|c| (c.num, c.den));
        values.dedup_by_key(|c| (c.num, c.den));
        // Every 17th partner, from a moving start: all pairs would take too long.
        for (i, &x) in values.iter().enumerate() {
            for &y in values.iter().skip(i % 17).step_by(17) {
                check_ops(x, y);
            }
        }

        // SplitMix64, each operand cut to a random width so that small and
        // boundary-sized products both turn up often.
        let mut state = 0x5EED_u64;
        let mut draw = || {
            state = state.wrapping_add(0x9E37_79B9_7F4A_7C15);
            let mut z = state;
            z = (z ^ (z >> 30)).wrapping_mul(0xBF58_476D_1CE4_E5B9);
            z = (z ^ (z >> 27)).wrapping_mul(0x94D0_49BB_1331_11EB);
            z ^ (z >> 31)
        };
        let mut operand = || {
            let shift = draw() % 64;
            (draw() as i64) >> shift
        };
        for _ in 0..300_000 {
            let x = check_new(operand(), operand());
            let y = check_new(operand(), operand());
            check_ops(x, y);
        }
    }
}
