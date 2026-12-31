//! PolyBLEP sawtooth oscillator (Välimäki & Huovilainen 2007).
//!
//! A naive sawtooth aliases because the hard discontinuity at phase-wrap has
//! infinite bandwidth. PolyBLEP applies a closed-form correction to the two
//! samples adjacent to the discontinuity, which suppresses the alias energy
//! (by at least 6 dB at the worst alias bin and 12 dB at the best, an
//! 11 kHz saw at 48 kHz: `saw_blep_suppresses_alias_energy_vs_naive_saw`).
//! Same `Sf<1, 1>` shape as the naive [`SawNaive`](crate::SawNaive).

use fugue_kernel::Sf;

use crate::coef::{next_phase, phase_inc};

/// PolyBLEP correction kernel near a unit-period discontinuity.
///
/// `t ∈ [0, 1)`: the current phase. `dt`: phase increment per sample
/// (`freq/fs`). Returns the correction for a rising edge of height 2 at
/// the wrap: add it there, subtract it at a falling one. Zero in the interior. Shared
/// by every BLEP oscillator (`saw`, `square`, `pulse`).
#[inline]
pub(crate) fn polyblep(t: f32, dt: f32) -> f32 {
    if t < dt {
        let u = t / dt;
        2.0 * u - u * u - 1.0
    } else if t > 1.0 - dt {
        let u = (t - 1.0) / dt;
        u * u + 2.0 * u + 1.0
    } else {
        0.0
    }
}

/// PolyBLEP-corrected sawtooth. One audio input (frequency in Hz), one
/// audio output in `[-1, 1]`.
pub struct SawBlep {
    phase: f32,
    sr: f32,
}

impl SawBlep {
    pub fn new(sr: f32) -> Self {
        Self {
            phase: 0.0,
            sr: sr.max(1.0),
        }
    }
}

impl Sf<1, 1> for SawBlep {
    #[inline(always)]
    fn step(&mut self, x: [f32; 1]) -> [f32; 1] {
        let inc = phase_inc(x[0], self.sr);
        let dt = inc.abs();
        // Naive saw, then subtract the BLEP correction.
        let y = 2.0 * self.phase - 1.0 - polyblep(self.phase, dt);
        self.phase = next_phase(self.phase, inc);
        [y]
    }
}

#[cfg(test)]
mod tests {
    use fugue_kernel::math;
    use super::*;

    #[test]
    fn saw_blep_output_stays_in_unit_interval() {
        let mut s = SawBlep::new(48_000.0);
        for _ in 0..8192 {
            let [y] = Sf::<1, 1>::step(&mut s, [440.0]);
            assert!(y.is_finite() && y.abs() <= 1.0, "out of bounds: {y}");
        }
    }

    /// Goertzel-style point-DFT magnitude at a target frequency. No FFT
    /// dependency; O(N) per query and we only need a few queries.
    fn dft_mag(samples: &[f32], freq: f32, fs: f32) -> f32 {
        let n = samples.len();
        let omega = 2.0 * core::f32::consts::PI * freq / fs;
        let (mut re, mut im) = (0.0_f64, 0.0_f64);
        for (i, &x) in samples.iter().enumerate() {
            let phase = omega * (i as f32);
            re += x as f64 * math::cos(phase) as f64;
            im -= x as f64 * math::sin(phase) as f64;
        }
        ((re * re + im * im).sqrt() / n as f64) as f32
    }

    #[test]
    fn saw_blep_suppresses_alias_energy_vs_naive_saw() {
        // Drive at f0 = 11 kHz, fs = 48 kHz. The naive saw's harmonics
        // land at 11 / 22 / 33 / 44 / 55 kHz; everything above Nyquist
        // (24 kHz) folds back as alias:
        //   33 kHz → fs − 33 = 15 kHz
        //   44 kHz → fs − 44 =  4 kHz
        //   55 kHz → 55 − fs =  7 kHz
        // We measure the DFT magnitude at the three alias landing
        // frequencies for both naive Saw and SawBlep; assert that BLEP
        // attenuates the alias energy by ≥ 6 dB at the strongest alias.
        //
        // (PolyBLEP literature reports ~12–20 dB asymptotic suppression
        // for the single-stage variant; 6 dB is the floor this test
        // holds across compiler/host variations.)
        const N: usize = 8192;
        const FS: f32 = 48_000.0;
        const F0: f32 = 11_000.0;

        let mut blep_samples = vec![0.0_f32; N];
        let mut naive_samples = vec![0.0_f32; N];
        let mut blep = SawBlep::new(FS);
        let mut naive_phase = 0.0_f32;
        for i in 0..N {
            blep_samples[i] = Sf::<1, 1>::step(&mut blep, [F0])[0];
            naive_samples[i] = 2.0 * naive_phase - 1.0;
            naive_phase += F0 / FS;
            if naive_phase >= 1.0 {
                naive_phase -= 1.0;
            }
        }

        let alias_freqs = [4_000.0_f32, 7_000.0, 15_000.0];
        let mut worst_blep_db_below = f32::INFINITY;
        let mut best_blep_db_below = f32::NEG_INFINITY;
        for &af in &alias_freqs {
            let m_naive = dft_mag(&naive_samples, af, FS).max(1e-12);
            let m_blep = dft_mag(&blep_samples, af, FS).max(1e-12);
            let db = 20.0 * math::log10(m_blep / m_naive);
            // We want m_blep < m_naive ⇒ db < 0. Track both the worst-case
            // (least-suppressed) and best-case alias suppression.
            worst_blep_db_below = worst_blep_db_below.min(-db);
            best_blep_db_below = best_blep_db_below.max(-db);
        }
        // Worst bin is near Nyquist where PolyBLEP is weakest: hold a 6 dB
        // floor there (stable across compiler/host FP variation). The best
        // bin must reach the literature range (≥ 12 dB; Välimäki & Huovilainen
        // 2007 report 12–20 dB) — proving the correction is genuinely working,
        // not merely nonzero.
        assert!(
            worst_blep_db_below >= 6.0,
            "PolyBLEP saw should suppress alias energy by ≥ 6 dB at the worst alias bin; \
             got {worst_blep_db_below:.2} dB",
        );
        assert!(
            best_blep_db_below >= 12.0,
            "PolyBLEP saw should reach ≥ 12 dB suppression at its best alias bin; \
             got {best_blep_db_below:.2} dB",
        );

        // Sanity: the fundamental should be roughly preserved (BLEP is a
        // boundary correction, not a band-limit). Loose bound: within 3 dB.
        let m_fund_naive = dft_mag(&naive_samples, F0, FS);
        let m_fund_blep = dft_mag(&blep_samples, F0, FS);
        let fund_db = 20.0 * math::log10(m_fund_blep / m_fund_naive);
        assert!(
            fund_db.abs() < 3.0,
            "fundamental should be ≈ preserved; got {fund_db:.2} dB difference",
        );
    }
}
