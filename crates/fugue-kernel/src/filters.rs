//! Two first-order filter bodies, each wrapped in [`Rec`](crate::Rec) by
//! the stdlib stages that use them (`onepole_lp`, `allpass_fc`, `binaural`).

use crate::RecBody;

/// Body of a one-pole low-pass: `y[n] = (1 − c) · x[n] + c · y[n−1]`.
///
/// **Not a TPT/VA filter.** `c` is a *raw* exponential-smoothing coefficient
/// in `[0, 1)`, **not** a prewarped `g = tan(π·fc/fs)`: the body of the
/// `onepole_lp` stage, which takes `c` directly. For a cutoff-tuned filter
/// use [`crate::svf::Svf`] or the ladder.
///
/// Wrap in `Rec<OnePoleBody, 1, 1, 1>` to get an `Sf<1, 1>`.
/// The body is the structure map of the joint Mealy machine — it takes
/// the prior feedback state `z = [y[n-1]]` and the input `x = [x[n]]`,
/// and returns `(z' = [y[n]], y = [y[n]])`.
pub struct OnePoleBody {
    pub c: f32,
}

impl RecBody<1, 1, 1> for OnePoleBody {
    #[inline(always)]
    fn body(&mut self, z: [f32; 1], x: [f32; 1]) -> ([f32; 1], [f32; 1]) {
        let y = (1.0 - self.c) * x[0] + self.c * z[0];
        ([y], [y])
    }
}

/// Body of a streamed first-order transfer function (one pole, one zero):
///
/// `y[n] = b0·x[n] + b1·x[n−1] − a1·y[n−1]`
///
/// The three coefficients are *fields*, refreshed per sample by the wrapping
/// stage — this is the streamed analogue of [`OnePoleBody`]'s single `c`. Two
/// state slots are carried: `z = [x[n−1], y[n−1]]`.
///
/// This is the general first-order direct-form-I building block. It subsumes
/// the one-pole low-pass (`b1 = 0`, `b0 = 1−c`, `a1 = −c`), the first-order
/// allpass, and — its motivating use — the Brown-Duda head-shadow shelving
/// filter, where independent DC gain `(b0+b1)/(1+a1) = 1` and HF gain
/// `(b0−b1)/(1−a1) = α` need all three coefficients (a normalized two-coeff
/// form cannot express both). Wrap in `Rec<OnePoleOneZeroBody, 2, 1, 1>`.
pub struct OnePoleOneZeroBody {
    pub b0: f32,
    pub b1: f32,
    pub a1: f32,
}

impl RecBody<2, 1, 1> for OnePoleOneZeroBody {
    #[inline(always)]
    fn body(&mut self, z: [f32; 2], x: [f32; 1]) -> ([f32; 2], [f32; 1]) {
        // z = [x[n−1], y[n−1]].
        let xn = x[0];
        let y = self.b0 * xn + self.b1 * z[0] - self.a1 * z[1];
        ([xn, y], [y])
    }
}
