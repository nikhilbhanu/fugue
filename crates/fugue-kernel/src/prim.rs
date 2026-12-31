//! **`fugue_kernel::prim`** — the concrete primitives layer.
//!
//! Building blocks that stdlib stages embed directly: delay lines, fractional
//! delays, feedback combs, all-pass sections. Each is `Sf<_, _>`-shaped.
//!
//! Other primitive families live in their own modules: [`crate::svf`] for the
//! state-variable filter, [`crate::filters`] for the one-pole low-pass body,
//! [`crate::smooth`] for parameter smoothing.
//!
//! `fugue-stdlib` wraps each one as a stage.

use alloc::{boxed::Box, vec::Vec};
use crate::core::Sf;

/// A power-of-two ring of samples, wrapped with a mask (CLAUDE.md P1). It is
/// allocated once, when it is made, and what holds one cannot be made where there
/// is no memory for it.
pub struct Ring {
    buf: Box<[f32]>,
    mask: usize,
    /// The longest reach back: the length asked for, less one.
    reach: usize,
    /// The next slot written.
    at: usize,
}

/// A fractional read of a [`Ring`]: the whole-sample offset and the Lagrange-2
/// weights of the three samples from there. It holds while the delay does.
#[derive(Clone, Copy)]
pub struct Tap {
    id: usize,
    h: [f32; 3],
}

impl Tap {
    /// `d` samples back in a ring that reaches `reach` back. `o` is the least
    /// distance the three samples are weighed at, which places the stencil.
    #[inline(always)]
    pub fn new(d: f32, reach: usize, o: f32) -> Self {
        // Past the longest tap every stencil tap saturates there anyway;
        // clamping first keeps `id + 2` from overflowing and `d − id` finite.
        // (A comparison, not `f32::min`, so NaN passes on to read as `o`.)
        let max_d = reach as f32;
        let d_s = if d > max_d { max_d } else { d };

        // Integer tap index.
        let dmo = (d_s - o).max(0.0);
        // Not below 0 and within the ring, so the cast is the floor, in one instruction where
        // `math::floor` can be a call.
        let id = dmo as usize;
        let id_floor = id as f32;

        // Algebra: fd = o + frac(dmo) = o + dmo - floor(dmo)
        //            = o + (d - o) - floor(dmo) = d - floor(dmo)
        // (the o cancels, leaving fd_s = d_s - id_floor in the unclamped case).
        // When the clamp engages (d < o), fd is the constant `o`.
        let fd_s: f32 = if dmo > 0.0 { d_s - id_floor } else { o };

        // Lagrange weights: (fd-1)(fd-2)/2, fd(2-fd), fd(fd-1)/2.
        let h0 = (fd_s - 1.0) * (fd_s - 2.0) * 0.5;
        let h1 = fd_s * (2.0 - fd_s);
        let h2 = fd_s * (fd_s - 1.0) * 0.5;
        Tap { id, h: [h0, h1, h2] }
    }
}

#[allow(clippy::indexing_slicing, reason = "`buf` is `mask + 1` long, and `at` and every place asked for are masked")]
impl Ring {
    /// At least `len` slots, rounded up to a power of two.
    pub fn new(len: usize) -> Option<Self> {
        let slots = len.checked_next_power_of_two()?;
        let mut buf = Vec::new();
        buf.try_reserve_exact(slots).ok()?;
        buf.resize(slots, 0.0);
        Some(Self { buf: buf.into_boxed_slice(), mask: slots - 1, reach: len.max(1) - 1, at: 0 })
    }

    #[inline(always)]
    pub fn reach(&self) -> usize {
        self.reach
    }

    /// A slot by its place, for a user that keeps its own heads (a tape loop)
    /// and so never calls [`Ring::advance`].
    #[inline(always)]
    pub fn slot(&mut self, i: usize) -> &mut f32 {
        &mut self.buf[i & self.mask]
    }

    #[inline(always)]
    pub fn read(&self, i: usize) -> f32 {
        self.buf[i & self.mask]
    }

    /// The slot written `n` samples from now.
    #[inline(always)]
    pub fn coming(&mut self, n: usize) -> &mut f32 {
        self.slot(self.at.wrapping_add(n))
    }

    #[inline(always)]
    pub fn write(&mut self, x: f32) {
        self.buf[self.at] = x;
    }

    /// The sample `off` before the one last written, before [`Ring::advance`].
    #[inline(always)]
    pub fn back(&self, off: usize) -> f32 {
        self.ahead(0, off)
    }

    /// [`Ring::back`] as it will be `n` samples from now, which is known if `off > n`.
    #[inline(always)]
    pub fn ahead(&self, n: usize, off: usize) -> f32 {
        self.buf[self.at.wrapping_add(n).wrapping_sub(off) & self.mask]
    }

    /// Lagrange-2 at `d` samples back, `n` samples from now (see [`DelayFractional`]).
    #[inline(always)]
    pub fn lagrange(&self, n: usize, d: f32) -> f32 {
        self.tap(n, Tap::new(d, self.reach, 0.5))
    }

    /// The three samples from `tap`, each held to the longest tap, by its
    /// weights, `n` samples from now.
    #[inline(always)]
    pub fn tap(&self, n: usize, Tap { id, h: [h0, h1, h2] }: Tap) -> f32 {
        let read = |off: usize| self.ahead(n, off.min(self.reach));
        read(id) * h0 + read(id + 1) * h1 + read(id + 2) * h2
    }

    /// The nearest tap [`Ring::lagrange`] reads for `d`: what comes in shows in
    /// what comes out that many samples later, and no sooner.
    #[inline(always)]
    pub fn nearest(d: f32) -> f32 {
        crate::math::floor((d - 0.5).max(0.0))
    }

    #[inline(always)]
    pub fn advance(&mut self) {
        self.at = (self.at + 1) & self.mask;
    }

    /// Move to `other`'s buffer if it is longer, with all that is in this one, and reach as
    /// far back as the farther of the two. For a hot swap that lengthens a delay; no allocation.
    pub fn grow_into(&mut self, other: &mut Ring) {
        if other.buf.len() <= self.buf.len() {
            // Both reach less than their own length, and this one is as long.
            self.reach = self.reach.max(other.reach);
            return;
        }
        // The oldest sample is the next one overwritten.
        for (i, to) in other.buf[..=self.mask].iter_mut().enumerate() {
            *to = self.buf[(self.at + i) & self.mask];
        }
        other.at = self.buf.len();
        core::mem::swap(self, other);
    }
}

// ─────────────────────────────────────────────────────────────────────────────
// Variable-rate fractional delay (the `delay` stage, and the ring inside
// `delay_fb`, `allpass_1` and `binaural`).
//
// Lagrange-2 interpolation, sample-equivalent to Faust's `de.fdelay2`. The
// stencil is three taps: `id`, `id+1`, `id+2` from the most-recently-written
// position, with weights derived from the Lagrange basis polynomials at the
// fractional position `fd ∈ [0.5, 1.5)`. Faust's spelling (delays.lib):
//
//   o = (N−1)/2          // N=2 ⇒ o = 0.5
//   dmo = max(0, d − o)
//   id = floor(dmo)
//   fd = o + frac(dmo)
//   y  = x[t−id]·h0 + x[t−id−1]·h1 + x[t−id−2]·h2
//   h0 = (fd−1)(fd−2)/2 ;  h1 = fd(2−fd) ;  h2 = fd(fd−1)/2
//
// The buffer is a [`Ring`], its length rounded up to a power of two (`fugue-stdlib`
// caps it, at `DELAY_CAP`); the longest tap stays the length the caller asked for.
// ─────────────────────────────────────────────────────────────────────────────

/// Variable-rate feedforward delay with Lagrange-2 fractional interpolation.
///
/// `Sf<2, 1>` consuming `[audio_in, delay_in_samples]`. Delay can vary per
/// step. Delays below `0.5` read as `0.5` (the Faust convention, so a delay
/// of 0 is not the dry input); the longest exact delay is `max_samples − 2`
/// (the stencil straddles three taps), and anything longer, including ∞,
/// saturates at the tap `max_samples − 1`. NaN reads as `0.5`.
pub struct DelayFractional {
    pub ring: Ring,
}

impl DelayFractional {
    /// Heap-allocate a ring buffer holding `max_samples` slots (at least 3, so
    /// the Lagrange-2 stencil always fits).
    pub fn with_max_samples(max_samples: usize) -> Option<Self> {
        Some(Self { ring: Ring::new(max_samples.max(3))? })
    }
}

impl Sf<2, 1> for DelayFractional {
    #[inline(always)]
    fn step(&mut self, inputs: [f32; 2]) -> [f32; 1] {
        // Write the current sample first, so offset 0 reads it.
        self.ring.write(inputs[0]);
        let y = self.ring.lagrange(0, inputs[1]);
        self.ring.advance();
        [y]
    }
}

// ─────────────────────────────────────────────────────────────────────────────
// Variable-rate compositions over `DelayFractional` — `delay_fb` and
// `allpass_1`. Both stdlib stages reduce to a
// fractional delay plus a tiny stateful glue, so the kernel ships them
// directly.
//
// Each stage's transfer function is annotated where it lives; the corresponding
// Faust expression in `crates/fugue-validate/src/to_faust` realises the same `H(z)`.
// ─────────────────────────────────────────────────────────────────────────────

/// `y[n] = x[n] + coef · y[n − 1 − D]`. Feedback (IIR) comb at fractional
/// delay `D = time · sr` samples.
///
/// One step per sample. The `+1` in the feedback delay is structural: the
/// inner `DelayFractional` writes-then-reads, so feeding `last_y` (= y[n−1])
/// in and asking for offset `D` returns `y[n − 1 − D]`. The Faust
/// counterpart `(x + c * _) ~ de.fdelay2(N, t·SR)` matches this exactly —
/// Faust's `~` injects the same one-sample feedback latency.
///
/// `Sf<3, 1>` consuming `[audio, delay_samples, coef]`.
pub struct DelayFb {
    pub inner: DelayFractional,
    last_y: f32,
}

impl DelayFb {
    pub fn with_max_samples(max_samples: usize) -> Option<Self> {
        Some(Self {
            inner: DelayFractional::with_max_samples(max_samples)?,
            last_y: 0.0,
        })
    }
}

impl Sf<3, 1> for DelayFb {
    #[inline(always)]
    fn step(&mut self, inputs: [f32; 3]) -> [f32; 1] {
        let x = inputs[0];
        let d_s = inputs[1];
        let coef = inputs[2];

        // Feed last_y through the fractional delay; the write-then-read
        // semantics of DelayFractional turn this into y[n − 1 − D].
        let [y_old] = self.inner.step([self.last_y, d_s]);
        let y = x + coef * y_old;
        self.last_y = y;
        [y]
    }
}

/// First-order Schroeder all-pass section in lattice form.
///
/// `H(z) = (−c + z^{−D−1}) / (1 − c · z^{−D−1})` for fractional delay
/// `D = time · sr` samples (the `+1` is the structural feedback latency, as
/// in [`DelayFb`]).
///
/// Implementation uses the single-delay-line lattice trick (Smith, PASP):
/// one inner state `v[n] = (1 − c²)·x[n] + c · v[n − 1 − D]` flows through
/// the delay; the output is `y[n] = −c · x[n] + v[n − 1 − D]`. Substituting
/// confirms the allpass transfer function above. Costs one
/// [`DelayFractional`] buffer plus a single sample of state — half the
/// memory of the naive two-buffer direct form.
///
/// At integer `D ≥ 1` this is the canonical Schroeder allpass. Below
/// `D = 1` the inner read sits at the Lagrange-2 stencil minimum
/// (`fd = 0.5`) and the response is no longer exactly allpass; nothing
/// clamps `D`, the caller is expected to stay at `D ≥ 1` (logged in
/// `docs/DIVERGENCES.md`, "`allpass_1` below one sample of delay").
///
/// `Sf<3, 1>` consuming `[audio, delay_samples, coef]`.
pub struct Allpass1 {
    pub inner: DelayFractional,
    last_v: f32,
}

impl Allpass1 {
    pub fn with_max_samples(max_samples: usize) -> Option<Self> {
        Some(Self {
            inner: DelayFractional::with_max_samples(max_samples)?,
            last_v: 0.0,
        })
    }
}

impl Sf<3, 1> for Allpass1 {
    #[inline(always)]
    fn step(&mut self, inputs: [f32; 3]) -> [f32; 1] {
        let x = inputs[0];
        let d_s = inputs[1];
        let coef = inputs[2];

        // v[n − 1 − D] via write-then-read of last_v through the fractional
        // delay. Same trick as DelayFb — `inner.step([last_v, D])` returns
        // last_v shifted D samples back in time.
        let [v_old] = self.inner.step([self.last_v, d_s]);

        let one = 1.0_f32;
        let v_n = (one - coef * coef) * x + coef * v_old;
        let y = 0.0 - coef * x + v_old;
        self.last_v = v_n;
        [y]
    }
}
