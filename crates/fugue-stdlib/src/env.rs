//! Envelopes.

use fugue_kernel::Sf;

use crate::coef::{LN_100, OnePoleCoef};

/// Attack-Release envelope: gate-driven exponential follower.
///
/// Inputs: `[attack_seconds, release_seconds, gate]`.
///
/// - `attack`/`release` are **time-to-99%** in seconds. `attack=5ms` reaches
///   ~99% in 5 ms — the convention audio engineers expect when they say
///   "5 ms attack." Internally we convert to the one-pole `τ = t_99 / ln(100)`.
/// - `gate > 0.5` ⇒ rise toward 1.
/// - `gate ≤ 0.5` ⇒ fall toward 0.
///
/// First-order exponential, naive AR — there's a discontinuity in the *target*
/// at gate edges that propagates to a discontinuity in the envelope's first
/// derivative (audible as a click for sustained tones).
pub struct Ar {
    env: f32,
    sr: f32,
    /// Caches `coef = exp(-1/(τ·sr))`; τ moves only at attack↔release flips
    /// or when the attack/release *times* change. See [`OnePoleCoef`].
    coef_cache: OnePoleCoef,
}

impl Ar {
    pub fn new(sr: f32) -> Self {
        Self {
            env: 0.0,
            sr: sr.max(1.0),
            coef_cache: OnePoleCoef::new(),
        }
    }
}

impl Sf<3, 1> for Ar {
    #[inline(always)]
    fn step(&mut self, x: [f32; 3]) -> [f32; 1] {
        // Convert user-facing "time-to-99%" → internal one-pole τ.
        let attack_t99 = x[0].max(1e-9_f32);
        let release_t99 = x[1].max(1e-9_f32);
        let attack_tau = attack_t99 / LN_100;
        let release_tau = release_t99 / LN_100;

        let target = if x[2] > 0.5 {
            1.0_f32
        } else {
            0.0_f32
        };
        let tau = if target > self.env {
            attack_tau
        } else {
            release_tau
        };
        let coef = self.coef_cache.get(tau, self.sr);
        self.env = coef * self.env + (1.0 - coef) * target;
        // Flush the release tail to zero before it decays into subnormals.
        // WebAssembly cannot flush those in hardware and the native player
        // does, so without this the two would part there.
        // The threshold is -240 dB — inaudible, far below what the
        // oracle resolves — and `env` only reaches it while releasing
        // (a held attack jumps to `1 - coef` ≫ this on its first sample),
        // so the audible envelope is unchanged. `adsr` flushes similarly.
        if self.env < 1e-12 {
            self.env = 0.0;
        }
        [self.env]
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn attack_5ms_reaches_99_percent_in_5ms() {
        // The whole point of the time-to-99% conversion: when the user writes
        // `attack=5ms`, the envelope should be ~99% open after 5 ms of gate-on.
        let fs = 48_000.0_f32;
        let mut ar = Ar::new(fs);
        let attack_t99 = 0.005_f32; // 5 ms
        let release_t99 = 0.200_f32;

        let n = (fs * attack_t99) as usize; // exactly 5 ms of samples
        let mut last = 0.0_f32;
        for _ in 0..n {
            let [y] = ar.step([attack_t99, release_t99, 1.0_f32]);
            last = y;
        }
        // Should be very close to 0.99 — exact value depends on integer-sample
        // truncation (5 ms × 48 kHz = 240 samples; the IIR continues for one
        // more sample before exact equality). Tolerance ±2%.
        assert!(
            (last - 0.99_f32).abs() < 0.02,
            "after 5ms with attack=5ms (time-to-99%), env should be ~0.99, got {last}"
        );
    }

    #[test]
    fn release_decays_toward_zero() {
        let fs = 48_000.0_f32;
        let mut ar = Ar::new(fs);
        // Hold gate high until env saturates near 1.
        for _ in 0..(fs as usize / 10) {
            ar.step([0.005_f32, 0.050_f32, 1.0_f32]);
        }
        // Gate off; let it release.
        let release_t99 = 0.050_f32;
        let n = (fs * release_t99) as usize;
        let mut last = 1.0_f32;
        for _ in 0..n {
            let [y] = ar.step([0.005_f32, release_t99, 0.0_f32]);
            last = y;
        }
        // After 50 ms with release=50ms, should be ~0.01 (1 - 0.99 = 0.01).
        assert!(
            last < 0.02_f32,
            "after release_t99=50ms, env should be ~0.01, got {last}"
        );
    }
}
