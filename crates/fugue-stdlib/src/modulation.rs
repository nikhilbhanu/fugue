//! Modulated-delay family: `vibrato`, `chorus`, `flanger`.
//!
//! All three are thin wrappers over `ModulatedDelay`. They differ in
//! base delay, dry/wet mix and feedback.
//!
//! - `vibrato(in, rate, depth)` — pure wet, no dry mix; 5 ms base.
//! - `chorus(in, rate, depth)` — 50/50 dry + wet; 10 ms base.
//! - `flanger(in, rate, depth, fb)` — 50/50 dry + wet plus feedback;
//!   2 ms base.

use crate::ModulatedDelay;
use crate::coef::clamp_or;
use fugue_kernel::Sf;

pub struct Vibrato { inner: ModulatedDelay }
pub struct Chorus  { inner: ModulatedDelay }
pub struct Flanger { inner: ModulatedDelay, last_wet: f32 }

// Each ring holds the stage's longest delay (base + full depth: 10, 20 and
// 4 ms) at 192 kHz.
impl Vibrato {
    pub fn new(sr: f32) -> Option<Self> {
        Some(Self { inner: ModulatedDelay::with_max_samples(2048, sr)? })
    }
}
impl Chorus {
    pub fn new(sr: f32) -> Option<Self> {
        Some(Self { inner: ModulatedDelay::with_max_samples(4096, sr)? })
    }
}
impl Flanger {
    pub fn new(sr: f32) -> Option<Self> {
        Some(Self { inner: ModulatedDelay::with_max_samples(1024, sr)?, last_wet: 0.0 })
    }
}

impl Sf<4, 1> for Vibrato {
    #[inline(always)]
    fn step(&mut self, x: [f32; 4]) -> [f32; 1] {
        let audio = x[0];
        let rate = x[1];
        let depth = clamp_or(x[2], 0.0, 1.0, 0.0);
        let t = x[3];
        let [y] = self.inner.step([audio, 0.005, 0.005 * depth, rate, t]);
        [y]
    }
}

impl Sf<4, 1> for Chorus {
    #[inline(always)]
    fn step(&mut self, x: [f32; 4]) -> [f32; 1] {
        let audio = x[0];
        let rate = x[1];
        let depth = clamp_or(x[2], 0.0, 1.0, 0.0);
        let t = x[3];
        let [wet] = self.inner.step([audio, 0.010, 0.010 * depth, rate, t]);
        [0.5 * (audio + wet)]
    }
}

/// Adds a feedback tap to the chorus path.
impl Sf<5, 1> for Flanger {
    #[inline(always)]
    fn step(&mut self, x: [f32; 5]) -> [f32; 1] {
        let audio = x[0];
        let rate = x[1];
        let depth = clamp_or(x[2], 0.0, 1.0, 0.0);
        let fb = clamp_or(x[3], -0.99, 0.99, 0.0);
        let t = x[4];
        let drive = audio + fb * self.last_wet;
        let [wet] = self.inner.step([drive, 0.002, 0.002 * depth, rate, t]);
        self.last_wet = wet;
        [0.5 * (audio + wet)]
    }
}
