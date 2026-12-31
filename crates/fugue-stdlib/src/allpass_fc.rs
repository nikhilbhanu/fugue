//! 1st-order frequency-parameterized allpass.
//!
//! Surface name: `allpass_fc(audio, fc)`.
//!
//! Bilinear-transform discretization of the analog allpass
//! `H_a(s) = (w_c - s) / (w_c + s)`. With frequency prewarp
//! `w_pw = (2/T) * tan(pi * fc / SR)`, the digital transfer function is:
//!
//! ```text
//! H(z) = (k + z^-1) / (1 + k * z^-1),    k = (t - 1) / (t + 1),
//!                                        t = tan(pi * fc / SR)
//! ```
//!
//! Difference equation: `y[n] = k * x[n] + x[n-1] - k * y[n-1]`.
//!
//! ## Why this exists alongside `allpass_1`
//!
//! `allpass_1` is a Schroeder allpass (delay-based): `H(z) = (−c + z^(−D−1))/(1 − c·z^(−D−1))`
//! — applies a delay-line-sized phase shift, useful in reverb diffusion.
//! `allpass_fc` is a 1st-order zero-delay allpass parameterized by break
//! frequency — applies a smoothly frequency-dependent phase shift, the
//! standard building block of analog-shaped phasers (MXR, Univibe, etc.).
//! At 0 Hz the phase shift is 0, at `SR/2` it is `−π`, and at `fc` it is
//! exactly `−π/2`.
//!
//! ## Stability
//!
//! The pole sits at `−k` on the real axis. For `fc ∈ (0, SR/2)`:
//!   - `t > 0` for `fc ∈ (0, SR/2)`, so `k ∈ (−1, 1)` ⇒ stable.
//!   - `fc = 0` ⇒ `t = 0` ⇒ `k = −1` ⇒ pole on unit circle (marginal).
//!   - `fc → SR/2` ⇒ `t → ∞` ⇒ `k → 1` ⇒ pole on unit circle (marginal).
//!
//! Past `SR/2`, `t` turns negative and `|k| > 1`: the pole leaves the unit
//! circle and the output runs away (without the clamp, 23 kHz at 44.1 kHz
//! goes non-finite). So `fc` is clamped to `[0, 0.49 · SR]` (the kernel's
//! `FC_NYQUIST_FRACTION`), with NaN read as 0. At `fc = 0` (`k = −1`) the
//! pole sits on the unit circle at `z = 1`, where the section is
//! `y = x[n−1] − x[n] + y[n−1]`: marginal, but driven only by input
//! differences, so it stays bounded.

use fugue_kernel::math;
use core::f32::consts::PI;
use fugue_kernel::filters::OnePoleOneZeroBody;
use fugue_kernel::svf::under_nyquist;
use fugue_kernel::{Rec, Sf};

/// 1st-order fc-parameterized allpass via bilinear transform.
///
/// `Sf<2, 1>` consuming `[audio, fc_hz]`. `fc_hz` may vary per step;
/// the stage recomputes `k` from `(fc, self.sr)` whenever `fc` moves (an
/// unchanged `fc` gives the same `k`, so skipping the `tan` is bit-identical).
///
/// The recursion is the shared first-order direct-form-I primitive
/// [`OnePoleOneZeroBody`] with `(b0, b1, a1) = (k, 1, k)` — the allpass is the
/// `b0 = a1` special case of the general 1-pole/1-zero section.
pub struct AllpassFc {
    inner: Rec<OnePoleOneZeroBody, 2, 1, 1>,
    sr: f32,
    /// The clamped cutoff the current `k` was computed for (NaN: none yet).
    fc: f32,
    k: f32,
}

impl AllpassFc {
    /// Construct an idle allpass. `sr` is baked at construction; the stage
    /// does not currently handle prepare()-time SR changes (consistent with
    /// the rest of the stdlib's SR contract — set up once, then step).
    pub fn new(sr: f32) -> Self {
        Self {
            inner: Rec::new(OnePoleOneZeroBody {
                b0: 0.0,
                b1: 0.0,
                a1: 0.0,
            }),
            sr,
            fc: f32::NAN,
            k: 0.0,
        }
    }

    /// The coefficient `k` at cutoff `fc`. A cascade that runs every section
    /// at one cutoff (`phaser`) calls this on the first section only and hands
    /// the result to each section's [`Self::step_k`].
    #[inline(always)]
    pub(crate) fn coef(&mut self, fc: f32) -> f32 {
        let fc_f32 = under_nyquist(fc, self.sr);

        // k = (tan(π · fc / SR) − 1) / (tan(π · fc / SR) + 1). Compute `t`
        // once; the Faust oracle's emission inlines `tan` twice (numerator
        // and denominator) so the two evaluations of `tan(...)` are
        // bit-identical inputs to one function — the resulting
        // `k` agrees with the Faust-side `k` to within the last bits of `tan`.
        if fc_f32 != self.fc {
            self.fc = fc_f32;
            let t = math::tan(PI * fc_f32 / self.sr);
            self.k = (t - 1.0) / (t + 1.0);
        }
        self.k
    }

    /// One sample of the section at coefficient `k` (from [`Self::coef`]).
    #[inline(always)]
    pub(crate) fn step_k(&mut self, x: f32, k: f32) -> f32 {
        // The allpass is the 1P1Z `(b0, b1, a1) = (k, 1, k)`:
        //   y[n] = k · x[n] + x[n−1] − k · y[n−1].
        // `b1 = 1.0` makes `b1 · x[n−1]` bit-identical to `x[n−1]` (IEEE
        // 1·v), so the recursion stays last-bit-equal to the Faust oracle.
        *self.inner.body_mut() = OnePoleOneZeroBody { b0: k, b1: 1.0, a1: k };
        Sf::<1, 1>::step(&mut self.inner, [x])[0]
    }
}

impl Sf<2, 1> for AllpassFc {
    #[inline(always)]
    fn step(&mut self, inputs: [f32; 2]) -> [f32; 1] {
        let k = self.coef(inputs[1]);
        [self.step_k(inputs[0], k)]
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn allpass_preserves_energy_at_mid_fc() {
        // Allpass: |H(e^jω)| = 1. Total impulse energy ≈ 1.
        let mut ap: AllpassFc = AllpassFc::new(48_000.0);
        let mut imp = vec![0.0_f32; 4096];
        imp[0] = 1.0;
        let out: Vec<f32> = imp.iter().map(|&x| ap.step([x, 1000.0])[0]).collect();
        let e: f32 = out.iter().map(|v| v * v).sum();
        assert!(
            (e - 1.0).abs() < 1e-3,
            "allpass should preserve energy: got {e}"
        );
    }

    #[test]
    fn dc_phase_shift_is_zero() {
        // At fc large, DC has phase shift 0 (it passes through unchanged
        // in steady state). Drive with constant 1.0 and verify output → 1.0
        // after the transient.
        let mut ap: AllpassFc = AllpassFc::new(48_000.0);
        let mut last = 0.0_f32;
        for _ in 0..512 {
            last = ap.step([1.0, 8_000.0])[0];
        }
        assert!(
            (last - 1.0).abs() < 1e-3,
            "DC steady-state should be 1.0; got {last}"
        );
    }

    /// Past Nyquist, below zero, NaN: the section stays an allpass-bounded output.
    #[test]
    fn out_of_range_cutoff_stays_bounded() {
        for sr in [44_100.0_f32, 48_000.0] {
            for fc in [23_000.0_f32, 0.5 * sr, sr, -100.0, f32::NAN, f32::INFINITY] {
                let mut ap = AllpassFc::new(sr);
                for n in 0..(sr as usize) {
                    let y = ap.step([math::sin(n as f32 * 0.05), fc])[0];
                    assert!(y.is_finite() && y.abs() <= 4.0, "allpass_fc({fc}) @ {sr}: y[{n}] = {y}");
                }
            }
        }
    }
}
