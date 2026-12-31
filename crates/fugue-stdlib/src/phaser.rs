//! `phaser(in, rate, depth, stages)` — cascaded-allpass phaser.
//!
//! Cascade up to 6 [`AllpassFc`] sections driven by a shared modulated
//! cutoff. The LFO sweeps `fc` exponentially around 800 Hz with depth-
//! controlled amplitude (`depth = 1` → ±1 octave). `stages` is rounded
//! to the nearest integer in `[1, 6]`. Dry + wet are summed 50/50.
//!
//! Internal arity: 5 (in, rate, depth, stages, time). Surface arity 4;
//! the 5th port is the auto-attached SampleClock.

use fugue_kernel::math;
use crate::AllpassFc;
use crate::coef::{Lfo, clamp_or};
use fugue_kernel::Sf;

pub struct Phaser {
    aps: [AllpassFc; 6],
    sr: f32,
    lfo: Lfo,
}

impl Phaser {
    pub fn new(sr: f32) -> Self {
        Self {
            aps: [
                AllpassFc::new(sr), AllpassFc::new(sr),
                AllpassFc::new(sr), AllpassFc::new(sr),
                AllpassFc::new(sr), AllpassFc::new(sr),
            ],
            sr,
            lfo: Lfo::new(),
        }
    }
}

impl Sf<5, 1> for Phaser {
    #[inline(always)]
    fn step(&mut self, x: [f32; 5]) -> [f32; 1] {
        let audio = x[0];
        let rate = x[1];
        let depth = clamp_or(x[2], 0.0, 1.0, 0.0);
        let n = (math::round(x[3]) as usize).clamp(1, 6);
        let lfo = self.lfo.sin(rate, x[4], self.sr);
        let fc = 800.0 * math::pow(2.0_f32, depth * lfo);
        // One cutoff for every section, so one `tan`: the first section's.
        let k = self.aps[0].coef(fc);
        let mut wet = audio;
        for ap in self.aps.iter_mut().take(n) {
            wet = ap.step_k(wet, k);
        }
        [0.5 * (audio + wet)]
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use fugue_kernel::{Rec, filters::OnePoleOneZeroBody};

    /// Sharing one coefficient gives the bits of a cascade whose sections
    /// each derive their own every sample, at every section count, and with
    /// the count changing as it runs.
    #[test]
    fn shared_coefficient_matches_one_per_section() {
        let sr = 48_000.0_f32;
        for stages in 0..=6 {
            let mut ph = Phaser::new(sr);
            let mut aps: [Rec<OnePoleOneZeroBody, 2, 1, 1>; 6] =
                core::array::from_fn(|_| Rec::new(OnePoleOneZeroBody { b0: 0.0, b1: 1.0, a1: 0.0 }));
            let mut lfo = Lfo::new();
            for i in 0..48_000 {
                // 0: walk through all six counts, 1000 samples each.
                let n = if stages == 0 { 1 + i / 1000 % 6 } else { stages };
                // A chirp in; the sweep's rate and depth move too, with a
                // stretch at depth 0 where the cutoff holds still.
                let audio = math::sin(i as f32 * i as f32 * 1e-5);
                let rate = 3.0 + math::sin(i as f32 * 1e-3);
                let depth = (math::sin(i as f32 * 3e-4)).max(0.0);
                let fc = 800.0 * math::pow(2.0_f32, depth * lfo.sin(rate, i as f32, sr));
                let wet = aps.iter_mut().take(n).fold(audio, |w, ap| {
                    let t = math::tan(core::f32::consts::PI * fc / sr);
                    let body = ap.body_mut();
                    body.b0 = (t - 1.0) / (t + 1.0);
                    body.a1 = body.b0;
                    Sf::<1, 1>::step(ap, [w])[0]
                });
                let want = 0.5 * (audio + wet);
                let got = ph.step([audio, rate, depth, n as f32, i as f32])[0];
                assert_eq!(got.to_bits(), want.to_bits(), "{n} sections, sample {i}: {got} vs {want}");
            }
        }
    }
}
