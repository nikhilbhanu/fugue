//! Pink (1/f) noise via Voss-McCartney additive method.
//!
//! Sums seven independent random generators that update at
//! exponentially-spaced rates; the superposition approximates a 1/f power
//! spectrum (a fitted slope within 1.5 dB/octave of −3 dB/octave from 80 Hz
//! to 10 kHz: `pink_noise_spectral_slope_is_near_minus_three_db_per_octave`).
//!
//! Output is in `[-1, 1]`, to rounding.

use fugue_kernel::Sf;

const N_GENS: usize = 7;

pub struct PinkNoise {
    state: u32,
    counter: u32,
    rows: [f32; N_GENS],
    running_sum: f32,
}

impl PinkNoise {
    pub fn new(seed: u32) -> Self {
        Self {
            state: if seed == 0 { 0x9E37_79B9 } else { seed },
            counter: 0,
            rows: [0.0; N_GENS],
            running_sum: 0.0,
        }
    }

    #[inline]
    fn next_uniform(&mut self) -> f32 {
        // xorshift32, then map to [-1, 1).
        let mut x = self.state;
        x ^= x << 13;
        x ^= x >> 17;
        x ^= x << 5;
        self.state = x;
        (x as f32) / (u32::MAX as f32) * 2.0 - 1.0
    }
}

impl Sf<0, 1> for PinkNoise {
    #[inline(always)]
    #[allow(clippy::indexing_slicing, reason = "`idx` is checked against the length")]
    fn step(&mut self, _: [f32; 0]) -> [f32; 1] {
        // Voss-McCartney: each row updates when its trailing-zero index
        // matches the count's low bits. Row 0 updates every
        // two samples, row 1 every four, row 2 every eight, etc.
        self.counter = self.counter.wrapping_add(1);
        let idx = self.counter.trailing_zeros() as usize;
        if idx < N_GENS {
            let new = self.next_uniform();
            self.running_sum += new - self.rows[idx];
            self.rows[idx] = new;
        }
        // Divide by the row count, so the sum stays in ±1.
        let y = self.running_sum / (N_GENS as f32);
        [y]
    }
}

#[cfg(test)]
mod tests {
    use fugue_kernel::math;
    use super::*;

    #[test]
    fn pink_noise_stays_in_bounded_range() {
        let mut p = PinkNoise::new(42);
        for _ in 0..8192 {
            let [y] = Sf::<0, 1>::step(&mut p, []);
            assert!(y.is_finite() && y.abs() < 2.0, "pink out of range: {y}");
        }
    }

    /// Goertzel-style point-DFT magnitude at one frequency.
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

    /// Linear-regression slope (dB-per-octave) of log-magnitude vs log-freq.
    /// Returns the spectral slope in dB/octave.
    fn slope_db_per_octave(freqs: &[f32], mags: &[f32]) -> f32 {
        // y_db = 20·log10(mag); x = log2(freq).
        let n = freqs.len() as f64;
        let xs: Vec<f64> = freqs.iter().map(|f| math::log2_64(*f as f64)).collect();
        let ys: Vec<f64> = mags
            .iter()
            .map(|m| 20.0 * math::log10_64((*m as f64).max(1e-30)))
            .collect();
        let x_mean = xs.iter().sum::<f64>() / n;
        let y_mean = ys.iter().sum::<f64>() / n;
        let mut num = 0.0_f64;
        let mut den = 0.0_f64;
        for (x, y) in xs.iter().zip(ys.iter()) {
            num += (x - x_mean) * (y - y_mean);
            den += (x - x_mean) * (x - x_mean);
        }
        (num / den) as f32
    }

    #[test]
    fn pink_noise_spectral_slope_is_near_minus_three_db_per_octave() {
        // Pink noise is defined by a power spectral density ∝ 1/f, which
        // gives a magnitude spectrum ∝ 1/√f. In log-log terms that's −10
        // dB/decade ≈ −3.01 dB/octave. Voss-McCartney is the additive
        // approximation: it should hit ≈ −3 dB/oct within ~1.5 dB across
        // the bulk of the audio band.
        //
        // Procedure: render 32k samples; measure magnitudes at 8 log-
        // spaced frequencies from 80 Hz to ~10 kHz; least-squares fit the
        // dB-vs-octave slope.
        const N: usize = 32_768;
        const FS: f32 = 48_000.0;
        let mut p = PinkNoise::new(0xC0FF_EE42);
        let mut samples = vec![0.0_f32; N];
        for s in samples.iter_mut() {
            *s = Sf::<0, 1>::step(&mut p, [])[0];
        }
        let freqs: Vec<f32> = (0..8).map(|i| 80.0 * (1u32 << i) as f32).collect();
        let mags: Vec<f32> = freqs.iter().map(|&f| dft_mag(&samples, f, FS)).collect();
        let slope = slope_db_per_octave(&freqs, &mags);
        assert!(
            (slope - (-3.0)).abs() < 1.5,
            "Voss-McCartney slope should be ≈ −3 dB/octave; got {slope:.2}",
        );
    }

    #[test]
    fn pink_noise_is_deterministic_for_same_seed() {
        let mut a = PinkNoise::new(7);
        let mut b = PinkNoise::new(7);
        for _ in 0..1024 {
            let ya = Sf::<0, 1>::step(&mut a, [])[0];
            let yb = Sf::<0, 1>::step(&mut b, [])[0];
            assert_eq!(ya, yb);
        }
    }
}
