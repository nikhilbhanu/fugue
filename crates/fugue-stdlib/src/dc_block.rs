//! First-order DC blocker (high-pass at very low fc).
//!
//! Classic difference equation `y[n] = x[n] − x[n−1] + R · y[n−1]` with
//! `R ≈ 1 − 2π·fc/fs`. Removes DC and sub-audio drift without colouring
//! the audible band — the canonical post-processing step on any voice
//! that could accumulate an offset (envelopes-times-audio, biased
//! distortion, etc.).
//!
//! `R` is fixed at construction from `fc = 20 Hz`; for retunable DC
//! blocking, use a SVF high-pass at low fc instead.

use fugue_kernel::Sf;

pub struct DcBlock {
    last_x: f32,
    last_y: f32,
    r: f32,
}

impl DcBlock {
    /// `sr` sets the time constant for the −3 dB point at ~20 Hz. The
    /// formula `R = 1 − 2π·fc/fs` is good for `fc ≪ fs/4`.
    pub fn new(sr: f32) -> Self {
        let two_pi = 2.0 * core::f32::consts::PI;
        let fc = 20.0_f32;
        let fs = sr.max(1.0);
        let one = 1.0_f32;
        Self {
            last_x: 0.0,
            last_y: 0.0,
            r: one - two_pi * fc / fs,
        }
    }
}

impl Sf<1, 1> for DcBlock {
    #[inline(always)]
    fn step(&mut self, x: [f32; 1]) -> [f32; 1] {
        let y = x[0] - self.last_x + self.r * self.last_y;
        self.last_x = x[0];
        self.last_y = y;
        [y]
    }
}

#[cfg(test)]
mod tests {
    use fugue_kernel::math;
    use super::*;

    #[test]
    fn dc_block_removes_dc() {
        let mut d: DcBlock = DcBlock::new(48_000.0);
        let mut y = 0.0_f32;
        for _ in 0..96_000 {
            y = Sf::<1, 1>::step(&mut d, [1.0])[0];
        }
        // After 2 seconds, the DC offset is well below 1%.
        assert!(y.abs() < 0.01, "DC blocker leakage: {y}");
    }

    #[test]
    fn dc_block_preserves_audio_band() {
        // 1 kHz sine should pass with near-unity gain (DC blocker −3 dB at 20 Hz).
        let fs = 48_000.0_f32;
        let mut d: DcBlock = DcBlock::new(fs);
        let f_test = 1_000.0_f32;
        // Settle.
        for n in 0..4096 {
            let phase = 2.0 * core::f32::consts::PI * f_test * (n as f32) / fs;
            Sf::<1, 1>::step(&mut d, [math::sin(phase)]);
        }
        let mut peak = 0.0_f32;
        for n in 4096..8192 {
            let phase = 2.0 * core::f32::consts::PI * f_test * (n as f32) / fs;
            let [y] = Sf::<1, 1>::step(&mut d, [math::sin(phase)]);
            peak = peak.max(y.abs());
        }
        assert!(peak > 0.95, "1 kHz peak should be near 1, got {peak}");
    }
}
