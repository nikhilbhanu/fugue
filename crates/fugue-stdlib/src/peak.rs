//! `peak(in, fc, gain_db, q)` — RBJ-cookbook peaking parametric EQ.
//!
//! Boost or cut a band centred at `fc` Hz by `gain_db` dB with bandwidth
//! controlled by `q`. Coefficients per the RBJ cookbook
//! (`A = 10^(gain_db / 40)`); at `gain_db = 0` the section is unity at
//! all frequencies. Common production presets land at `q ∈ [0.7, 2.0]`.
//!
//! Coefficients are rebuilt when a parameter moves, every sample if need be,
//! so the controls can be modulated.
//!
//! Edges: `fc` is clamped to `[20 Hz, 0.49 · SR]` (past Nyquist the
//! section goes non-finite; at 0 Hz both poles sit on `z = 1` and a leftover state grows
//! without bound), `q` to at least [`Q_MIN`] (`q = 0` divides by zero),
//! `gain_db` to ±[`GAIN_DB_MAX`]; a NaN reads as the lower clamp, or 0 dB
//! for the gain.

use fugue_kernel::math;
use fugue_kernel::Sf;
use fugue_kernel::svf::FC_NYQUIST_FRACTION;
use crate::coef::clamp_or;
use crate::va::{StateSpace, biquad_tdf2_matrices};

/// Lowest centre frequency, the same floor as the other filter stages.
pub const FC_MIN: f32 = 20.0;
/// Smallest `q`: below it the bell is wider than the spectrum anyway.
pub const Q_MIN: f32 = 0.01;
/// Largest boost or cut, in dB. 40 dB is a 100× gain, past any EQ use.
pub const GAIN_DB_MAX: f32 = 40.0;

pub struct PeakEq {
    inner: StateSpace<2, 1, 1>,
    /// The clamped `[fc, gain_db, q]` the matrices were computed for (NaN,
    /// which the clamps never produce: none yet).
    last: [f32; 3],
    sr: f32,
}

impl PeakEq {
    pub fn new(sr: f32) -> Self {
        let zero = 0.0_f32;
        let one = 1.0_f32;
        Self {
            inner: StateSpace::new(
                [[zero, zero], [zero, zero]],
                [[zero], [zero]],
                [[one, zero]],
                [[one]],
            ),
            last: [f32::NAN; 3],
            sr: sr.max(1.0),
        }
    }

    /// Recompute the section's matrices from the clamped parameters.
    fn retune(&mut self, [fc, gain_db, q]: [f32; 3]) {
        // RBJ peaking coefficients → TDF-II state-space matrices. `A =
        // 10^(gain_db/40)`; at gain_db = 0 the section is unity everywhere
        // (and unity at DC/Nyquist for any gain).
        let fs = self.sr;
        let pi = core::f32::consts::PI;
        let two = 2.0_f32;
        let one = 1.0_f32;
        let a_amp = math::pow(10.0_f32, gain_db / 40.0);
        let omega = two * pi * fc / fs;
        let cos_w = math::cos(omega);
        let alpha = math::sin(omega) / (two * q);
        let a0 = one + alpha / a_amp;
        let b0 = (one + alpha * a_amp) / a0;
        let b1 = (-two * cos_w) / a0;
        let b2 = (one - alpha * a_amp) / a0;
        let a1 = (-two * cos_w) / a0;
        let a2 = (one - alpha / a_amp) / a0;
        let (a, b, c, d) = biquad_tdf2_matrices(b0, b1, b2, a1, a2);
        self.inner.set_matrices(a, b, c, d);
    }
}

impl Sf<4, 1> for PeakEq {
    #[inline(always)]
    fn step(&mut self, x: [f32; 4]) -> [f32; 1] {
        let params = [
            clamp_or(x[1], FC_MIN, FC_NYQUIST_FRACTION * self.sr, FC_MIN),
            clamp_or(x[2], -GAIN_DB_MAX, GAIN_DB_MAX, 0.0),
            clamp_or(x[3], Q_MIN, f32::INFINITY, Q_MIN),
        ];
        if params.map(f32::to_bits) != self.last.map(f32::to_bits) {
            self.last = params;
            self.retune(params);
        }
        Sf::step(&mut self.inner, [x[0]])
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Reusing the matrices gives the bits of a section retuned every sample:
    /// each parameter changing alone, all of them every sample, and none.
    #[test]
    fn cached_matrices_match_retuning_every_sample() {
        let wave = |i: usize, w: f32| math::sin(i as f32 * w);
        let sweeps: [&dyn Fn(usize) -> [f32; 3]; 6] = [
            &|_| [1_000.0, 6.0, 1.0],
            &|_| [f32::NAN; 3],
            &|i| [[1_000.0, 2_000.0, f32::NAN, 1e9][i / 900 % 4], 6.0, 1.0],
            &|i| [1_000.0, [6.0, -9.0, 0.0, -0.0, f32::NAN][i / 900 % 5], 1.0],
            &|i| [1_000.0, 6.0, [1.0, 4.0, 0.0, f32::INFINITY][i / 900 % 4]],
            &|i| [2_000.0 + 1_900.0 * wave(i, 1e-3), 12.0 * wave(i, 7e-4), 2.0 + wave(i, 3e-4)],
        ];
        for (k, sweep) in sweeps.iter().enumerate() {
            let (mut peak, mut want) = (PeakEq::new(48_000.0), PeakEq::new(48_000.0));
            for i in 0..10_000 {
                let [fc, g, q] = sweep(i);
                let x = [wave(i, 0.11), fc, g, q];
                want.last = [
                    clamp_or(fc, FC_MIN, FC_NYQUIST_FRACTION * want.sr, FC_MIN),
                    clamp_or(g, -GAIN_DB_MAX, GAIN_DB_MAX, 0.0),
                    clamp_or(q, Q_MIN, f32::INFINITY, Q_MIN),
                ];
                want.retune(want.last);
                let (y, w) = (peak.step(x)[0], want.step(x)[0]);
                assert_eq!(y.to_bits(), w.to_bits(), "sweep {k}, sample {i}: {y} vs {w}");
            }
        }
    }

    /// Without the clamps the section goes non-finite past Nyquist and at `q = 0`.
    #[test]
    fn edges_stay_finite() {
        for sr in [44_100.0_f32, 48_000.0] {
            for [fc, gain, q] in [[30_000.0, 6.0, 1.0], [1_000.0, 6.0, 0.0], [1_000.0, 6.0, -1.0], [-50.0, 6.0, 1.0], [0.0, 6.0, 1.0]] {
                let mut p = PeakEq::new(sr);
                // Ring the section at 1 kHz first, so a marginal pole has state to grow from.
                for n in 0..4096 {
                    p.step([math::sin(n as f32 * 0.05), 1_000.0, 6.0, 1.0]);
                }
                for n in 0..(sr as usize) {
                    let x = math::sin(n as f32 * 0.05);
                    let y = p.step([x, fc, gain, q])[0];
                    assert!(y.is_finite() && y.abs() < 10.0, "peak({fc}, {gain}, {q}) @ {sr}: y[{n}] = {y}");
                }
            }
        }
    }
}
