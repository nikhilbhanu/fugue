//! PolyBLEP square wave — 50% duty pulse with two BLEP corrections per cycle
//! (one at each edge). Same suppression approach as [`crate::SawBlep`].

use fugue_kernel::Sf;

use crate::coef::{next_phase, phase_inc};
use crate::saw_blep::polyblep;

/// The square at `phase`, which moves `dt` a sample.
#[inline(always)]
fn square(phase: f32, dt: f32) -> f32 {
    // Naive square: +1 in first half, −1 in second.
    let base = if phase < 0.5 { 1.0 } else { -1.0 };
    // BLEP at phase=0 (rising edge): add correction.
    // BLEP at phase=0.5 (falling edge): subtract correction. We shift
    // the phase by 0.5 so the same polynomial fires at the falling edge.
    let phase_shifted = if phase + 0.5 >= 1.0 {
        phase - 0.5
    } else {
        phase + 0.5
    };
    base + polyblep(phase, dt) - polyblep(phase_shifted, dt)
}

/// 50%-duty square wave with PolyBLEP edge correction. One audio input
/// (frequency in Hz), one audio output in `[-1, 1]`.
pub struct SquareBlep {
    phase: f32,
    sr: f32,
}

impl SquareBlep {
    pub fn new(sr: f32) -> Self {
        Self {
            phase: 0.0,
            sr: sr.max(1.0),
        }
    }
}

impl Sf<1, 1> for SquareBlep {
    #[inline(always)]
    fn step(&mut self, x: [f32; 1]) -> [f32; 1] {
        let inc = phase_inc(x[0], self.sr);
        let y = square(self.phase, inc.abs());
        self.phase = next_phase(self.phase, inc);
        [y]
    }
}

#[cfg(test)]
mod tests {
    use fugue_kernel::math;
    use super::*;

    #[test]
    fn square_blep_stays_in_a_reasonable_range() {
        // Naive square is in [-1, 1]; BLEP corrections add up to ~±1 near
        // edges, so |y| ≤ ~2 is the loose bound. (Tight bound: ≤ ~1.5.)
        let mut s = SquareBlep::new(48_000.0);
        for _ in 0..8192 {
            let [y] = Sf::<1, 1>::step(&mut s, [220.0_f32]);
            assert!(y.is_finite() && y.abs() <= 2.0, "out of bounds: {y}");
        }
    }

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
    fn square_blep_suppresses_alias_energy_vs_naive_square() {
        // A 50%-duty naive square contains only odd harmonics (1, 3, 5, ...).
        // At f0 = 9 kHz, fs = 48 kHz the odd harmonics land at 9 / 27 / 45 /
        // 63 / 81 ... kHz.
        // Reflection pattern for odd harmonics × fs=48k:
        //   3·9=27   → 48−27 = 21
        //   5·9=45   → 48−45 = 3
        //   7·9=63   → 63−48 = 15
        //   9·9=81   → 96−81 = 15  (overlapping with 7th harmonic)
        //   11·9=99  → 99−96 = 3   (overlapping with 5th)
        // Pick three distinct alias bins where the naive square has
        // measurable energy and BLEP should reduce it.
        const N: usize = 8192;
        const FS: f32 = 48_000.0;
        const F0: f32 = 9_000.0;

        let mut blep_samples = vec![0.0_f32; N];
        let mut naive_samples = vec![0.0_f32; N];
        let mut blep = SquareBlep::new(FS);
        let mut naive_phase = 0.0_f32;
        for i in 0..N {
            blep_samples[i] = Sf::<1, 1>::step(&mut blep, [F0])[0];
            naive_samples[i] = if naive_phase < 0.5 { 1.0 } else { -1.0 };
            naive_phase += F0 / FS;
            if naive_phase >= 1.0 {
                naive_phase -= 1.0;
            }
        }

        let alias_freqs = [3_000.0_f32, 15_000.0, 21_000.0];
        let mut worst_db_below = f32::INFINITY;
        let mut best_db_below = f32::NEG_INFINITY;
        for &af in &alias_freqs {
            let m_naive = dft_mag(&naive_samples, af, FS).max(1e-12);
            let m_blep = dft_mag(&blep_samples, af, FS).max(1e-12);
            let db = 20.0 * math::log10(m_blep / m_naive);
            worst_db_below = worst_db_below.min(-db);
            best_db_below = best_db_below.max(-db);
        }
        // Worst bin (near Nyquist) holds a 6 dB floor; best bin must reach the
        // literature range (≥ 12 dB; Välimäki & Huovilainen 2007) so the test
        // gates genuine correction quality, not mere non-zero suppression.
        assert!(
            worst_db_below >= 6.0,
            "PolyBLEP square should suppress alias energy by ≥ 6 dB at the worst alias bin; \
             got {worst_db_below:.2} dB",
        );
        assert!(
            best_db_below >= 12.0,
            "PolyBLEP square should reach ≥ 12 dB suppression at its best alias bin; \
             got {best_db_below:.2} dB",
        );
    }

    #[test]
    fn square_blep_has_zero_dc_offset_over_one_period() {
        // 50%-duty square has zero DC. PolyBLEP corrections are antisymmetric
        // across each edge so they don't introduce DC. Average over many
        // periods should be ≈0.
        let fs = 48_000.0_f32;
        let f = 100.0_f32;
        let mut s = SquareBlep::new(fs);
        let n = (fs / f * 4.0) as usize; // 4 full periods
        let mut sum = 0.0_f32;
        for _ in 0..n {
            sum += Sf::<1, 1>::step(&mut s, [f])[0];
        }
        let mean = sum / n as f32;
        assert!(mean.abs() < 0.05, "DC offset: {mean}");
    }
}
