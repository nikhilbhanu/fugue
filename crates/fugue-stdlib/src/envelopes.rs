//! The `env_follow` stage: a purely causal amplitude tracker, a rectifier into
//! a one-pole low-pass with "time-to-99%" semantics.

use fugue_kernel::Sf;

use crate::Smooth;

// ── env_follow ───────────────────────────────────────────────────────

/// Amplitude envelope follower. Inputs: `[audio, time_seconds]`. Output
/// is the rectified-and-smoothed amplitude of `audio` with a one-pole
/// low-pass whose time constant is `time` / ln(100) (time-to-99%).
///
/// Symmetric: it rises and falls with one time (`comp_gain`'s detector has
/// two). For RMS, square the input and take the square root of the output.
pub struct EnvFollow(Smooth);

impl EnvFollow {
    pub fn new(sr: f32) -> Self {
        Self(Smooth::new(sr))
    }
}

impl Sf<2, 1> for EnvFollow {
    #[inline(always)]
    fn step(&mut self, x: [f32; 2]) -> [f32; 1] {
        self.0.step([x[0].abs(), x[1]])
    }
}
