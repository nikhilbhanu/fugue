//! Discrete-time LTI state-space block (`x[n+1] = A·x[n] + B·u[n]`,
//! `y[n] = C·x[n] + D·u[n]`).
//!
//! General-purpose Layer-1 primitive for any linear time-invariant system.
//! Its consumer is the `peak` stage (`X=2, IN=1, OUT=1`).
//!
//! ## Mealy convention
//!
//! Output is computed from the *current* state and the current input
//! (`y = C·x + D·u`); the state advances *after* (`x[n+1] = A·x[n] + B·u[n]`).
//! This is the standard Mealy form Faust's `~`-rec gives you when you wire
//! a feedforward path around a delayed accumulator — no instantaneous
//! state-output coupling, no algebraic loop. Filters that *do* need
//! instantaneous feedback (e.g. ZDF lowpass) use [`crate::va::ZdfSolve`]
//! instead, which resolves the loop in closed form.
//!
//! ## Why a generic block
//!
//! This is Layer-1 because the RBJ-cookbook biquad is the
//! single dominant 2nd-order section: factor the matrices once and refresh
//! them whenever coefficients change.

use fugue_kernel::Sf;

/// A discrete-time LTI block in state-space form.
///
/// `A` is `X×X`, `B` is `X×IN`, `C` is `OUT×X`, `D` is `OUT×IN`. Layout is
/// row-major in the natural mathematical sense: `a[i][j]` is the entry at
/// row `i`, column `j`. The dimensions are all `const`-generic, so every
/// shape shares the same code path with no boxing.
///
/// Coefficient updates: assign directly to the public matrices, or use
/// [`StateSpace::set_matrices`] to write all four atomically.
pub struct StateSpace<const X: usize, const IN: usize, const OUT: usize> {
    pub a: [[f32; X]; X],
    pub b: [[f32; IN]; X],
    pub c: [[f32; X]; OUT],
    pub d: [[f32; IN]; OUT],
    state: [f32; X],
}

impl<const X: usize, const IN: usize, const OUT: usize> StateSpace<X, IN, OUT> {
    /// Construct with all matrices and zero initial state.
    pub fn new(
        a: [[f32; X]; X],
        b: [[f32; IN]; X],
        c: [[f32; X]; OUT],
        d: [[f32; IN]; OUT],
    ) -> Self {
        Self {
            a,
            b,
            c,
            d,
            state: [0.0_f32; X],
        }
    }

    /// Replace all four matrices in one call. The state is *not* reset —
    /// callers retuning coefficients during playback typically want the
    /// existing accumulator to continue, just under new dynamics.
    pub fn set_matrices(
        &mut self,
        a: [[f32; X]; X],
        b: [[f32; IN]; X],
        c: [[f32; X]; OUT],
        d: [[f32; IN]; OUT],
    ) {
        self.a = a;
        self.b = b;
        self.c = c;
        self.d = d;
    }
}

impl<const X: usize, const IN: usize, const OUT: usize> Sf<IN, OUT>
    for StateSpace<X, IN, OUT>
{
    #[inline(always)]
    #[allow(clippy::needless_range_loop, clippy::indexing_slicing, reason = "the counts are the arrays' own lengths")]
    fn step(&mut self, x: [f32; IN]) -> [f32; OUT] {
        // y = C·state + D·x  (Mealy: output uses current state + current input)
        let mut y = [0.0_f32; OUT];
        for i in 0..OUT {
            for j in 0..X {
                y[i] += self.c[i][j] * self.state[j];
            }
            for j in 0..IN {
                y[i] += self.d[i][j] * x[j];
            }
        }
        // state' = A·state + B·x
        let mut next = [0.0_f32; X];
        for i in 0..X {
            for j in 0..X {
                next[i] += self.a[i][j] * self.state[j];
            }
            for j in 0..IN {
                next[i] += self.b[i][j] * x[j];
            }
        }
        self.state = next;
        y
    }
}

/// The `(A, B, C, D)` matrix tuple of a 2nd-order (`X=2, IN=1, OUT=1`)
/// state-space block — the shape a biquad realises.
pub type BiquadMatrices = ([[f32; 2]; 2], [[f32; 1]; 2], [[f32; 2]; 1], [[f32; 1]; 1]);

/// The `(A, B, C, D)` matrices for a biquad in transposed direct-form II,
/// from *normalised* (post-divide-by-`a0`) RBJ coefficients.
///
/// Difference equation (RBJ cookbook normalised, `a0 = 1`):
///
/// ```text
///   y[n] = b0·x[n] + s1[n]
///   s1[n+1] = b1·x[n] - a1·y[n] + s2[n]
///   s2[n+1] = b2·x[n] - a2·y[n]
/// ```
///
/// Substituting `y[n] = b0·x[n] + s1[n]`:
///
/// ```text
///   s1[n+1] = -a1·s1[n] + s2[n] + (b1 - a1·b0)·x[n]
///   s2[n+1] = -a2·s1[n]         + (b2 - a2·b0)·x[n]
///   y[n]    =     1·s1[n] + 0·s2[n] + b0·x[n]
/// ```
///
/// which is exactly the state-space form with state `[s1, s2]`. The
/// `peak` stage retunes per sample by feeding these to
/// [`StateSpace::set_matrices`], which keeps the state.
#[inline]
pub fn biquad_tdf2_matrices(
    b0: f32,
    b1: f32,
    b2: f32,
    a1: f32,
    a2: f32,
) -> BiquadMatrices {
    let zero = 0.0_f32;
    let one = 1.0_f32;
    let a = [[-a1, one], [-a2, zero]];
    let b = [[b1 - a1 * b0], [b2 - a2 * b0]];
    let c = [[one, zero]];
    let d = [[b0]];
    (a, b, c, d)
}

#[cfg(test)]
mod tests {
    use fugue_kernel::math;
    use super::*;

    /// A fresh TDF-II biquad block (zero state) from normalised coefficients.
    fn biquad_tdf2(b0: f32, b1: f32, b2: f32, a1: f32, a2: f32) -> StateSpace<2, 1, 1> {
        let (a, b, c, d) = biquad_tdf2_matrices(b0, b1, b2, a1, a2);
        StateSpace::new(a, b, c, d)
    }

    #[test]
    fn identity_block_passes_input_through_unchanged() {
        // x[n+1] = 0, y[n] = 0·x[n] + 1·u[n].  Pure feedthrough.
        let mut ss: StateSpace<1, 1, 1> =
            StateSpace::new([[0.0]], [[0.0]], [[0.0]], [[1.0]]);
        for n in 0..32 {
            let u = (n as f32) * 0.1;
            let [y] = Sf::<1, 1>::step(&mut ss, [u]);
            assert!((y - u).abs() < 1e-6, "step {n}: expected {u}, got {y}");
        }
    }

    #[test]
    fn integrator_emits_running_sum_with_one_sample_delay() {
        // X=1: x[n+1] = x[n] + u[n], y[n] = x[n]. y is the running-sum
        // *before* the current input is folded in. y[0]=0, y[1]=u[0],
        // y[2]=u[0]+u[1], ...
        let mut ss: StateSpace<1, 1, 1> =
            StateSpace::new([[1.0]], [[1.0]], [[1.0]], [[0.0]]);
        let xs = [1.0_f32, 2.0, 3.0, 4.0];
        let mut got = Vec::new();
        for u in xs {
            let [y] = Sf::<1, 1>::step(&mut ss, [u]);
            got.push(y);
        }
        assert_eq!(got, vec![0.0, 1.0, 3.0, 6.0]);
    }

    #[test]
    fn biquad_tdf2_with_unity_b0_only_passes_through() {
        // (b0, b1, b2, a1, a2) = (1, 0, 0, 0, 0): the trivial biquad. y=x.
        let mut bq = biquad_tdf2(1.0_f32, 0.0, 0.0, 0.0, 0.0);
        for n in 0..32 {
            let u = math::sin((n as f32) * 0.3);
            let [y] = Sf::<1, 1>::step(&mut bq, [u]);
            assert!((y - u).abs() < 1e-6, "step {n}");
        }
    }

    #[test]
    fn biquad_tdf2_two_pole_lowpass_attenuates_high_band() {
        // RBJ low-pass cookbook formula: fc=1 kHz, Q=0.707, fs=48 kHz.
        // The coefficients here are the standard analytic ones — same
        // formula every RBJ biquad implementation uses.
        let fs = 48_000.0_f32;
        let fc = 1_000.0_f32;
        let q = 0.707_f32;
        let omega = 2.0 * core::f32::consts::PI * fc / fs;
        let cos_w = math::cos(omega);
        let sin_w = math::sin(omega);
        let alpha = sin_w / (2.0 * q);

        // Pre-normalised: divide by a0 = 1 + alpha.
        let a0 = 1.0 + alpha;
        let b0 = (1.0 - cos_w) * 0.5 / a0;
        let b1 = (1.0 - cos_w) / a0;
        let b2 = (1.0 - cos_w) * 0.5 / a0;
        let a1 = -2.0 * cos_w / a0;
        let a2 = (1.0 - alpha) / a0;
        let mut bq = biquad_tdf2(b0, b1, b2, a1, a2);

        let f_test = 10_000.0_f32;
        let mut peak = 0.0_f32;
        for n in 0..(fs as usize) {
            let phase = 2.0 * core::f32::consts::PI * f_test * (n as f32) / fs;
            let x = math::sin(phase);
            let [y] = Sf::<1, 1>::step(&mut bq, [x]);
            if n > 4096 {
                peak = peak.max(y.abs());
            }
        }
        assert!(
            peak < 0.1,
            "RBJ biquad LP should attenuate 10 kHz at fc=1 kHz; peak was {peak}",
        );
    }

    #[test]
    fn set_matrices_swaps_coefficients_without_resetting_state() {
        // Drive a non-zero state, then retune. The state is preserved across
        // the retune, so the very next output reflects the new C·state+D·u
        // computed against the retained state.
        let mut ss: StateSpace<1, 1, 1> =
            StateSpace::new([[0.5]], [[0.5]], [[1.0]], [[0.0]]);
        for _ in 0..16 {
            Sf::<1, 1>::step(&mut ss, [1.0]);
        }
        let state_pre = ss.state;
        ss.set_matrices([[0.0]], [[0.0]], [[2.0]], [[0.0]]);
        assert_eq!(state_pre, ss.state, "state should not change on retune");
        // First sample with new coefs: y = 2·state + 0·u.
        let [y] = Sf::<1, 1>::step(&mut ss, [0.0]);
        assert!((y - 2.0 * state_pre[0]).abs() < 1e-6);
    }
}
