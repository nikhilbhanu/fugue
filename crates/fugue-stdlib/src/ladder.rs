//! Moog ZDF ladder filter.
//!
//! Layer-2 stage composed from one [`crate::va::ZdfSolve`] holding a
//! [`crate::va::LadderTopo`]. Four cascaded TPT one-poles with global
//! negative feedback; the instantaneous loop is resolved in closed form
//! (Zavalishin §6.5). This is the **linear** TPT ladder — Huovilainen
//! 2004's per-stage `tanh` nonlinearity is *not* implemented; the
//! closed-form resolve here follows Faust's linear `ve.moogLadder` (the
//! oracle compares it with `ve.lowpassLadder4`), except
//! that each integrator state is soft-limited past ±4 (see
//! [`crate::va::LadderTopo`]), which only a self-oscillating or heavily
//! overdriven ladder reaches.
//!
//! Per-step the audio sample plus current `fc` and `q` ports refresh the
//! topology's `g = tan(π·fc/fs)` and `k = 4·q` (the analog ladder
//! convention: q ∈ [0, 1] maps to self-oscillation at q = 1).

use fugue_kernel::math;
use fugue_kernel::svf::under_nyquist;
use fugue_kernel::Sf;
use crate::va::{LadderTopo, ZdfSolve};

/// Resonant 4-pole low-pass in the Moog ladder topology, ZDF form.
///
/// `Sf<1, 1>` after per-step `set_params`. The stage-level wrapper
/// passes `(audio, fc, q)` ports each sample; this struct's `Sf` impl
/// itself only consumes the audio sample, with `fc`/`q` arriving via
/// [`Ladder::set_params`].
///
/// `set_params` clamps `fc` to `[0, FC_NYQUIST_FRACTION · fs]` and `k` to
/// `[0, 4]`; a NaN reads as 0.
pub struct Ladder {
    inner: ZdfSolve<LadderTopo, 4, 1, 1>,
}

impl Ladder {
    /// Construct at the given cutoff (Hz), normalised resonance `q ∈ [0, 1]`,
    /// and sample rate (Hz). State starts at zero.
    pub fn new(fc: f32, q: f32, fs: f32) -> Self {
        Self { inner: ZdfSolve::new(topology(fc, q, fs)) }
    }

    /// Recompute `g` and `k` from `(fc, q, fs)` without disturbing state.
    ///
    /// `q ∈ [0, 1]` — 0 is no resonance, 1 is self-oscillation — scales
    /// to the topology's `k = 4·q` convention. Both `fc` and `k` are
    /// clamped: `fc` to `[0, FC_NYQUIST_FRACTION · fs]` (keeps
    /// `tan(π·fc/fs)` finite), `k` to `[0, 4]` (k = 4 is the linear loop's
    /// self-oscillation point; past it the poles leave the unit circle). A
    /// NaN `fc` or `q` reads as 0, so it cannot poison the state.
    #[inline]
    pub fn set_params(&mut self, fc: f32, q: f32, fs: f32) {
        *self.inner.topology_mut() = topology(fc, q, fs);
    }
}

/// The loop's coefficients at the settings of [`Ladder::set_params`].
#[inline]
fn topology(fc: f32, q: f32, fs: f32) -> LadderTopo {
    let fc_safe = under_nyquist(fc, fs);
    let pi = core::f32::consts::PI;
    let four = 4.0_f32;
    let g = math::tan(pi * fc_safe / fs);
    let k_raw = four * q;
    let k = if k_raw > 4.0 {
        four
    } else if k_raw >= 0.0 {
        k_raw
    } else {
        0.0
    };
    LadderTopo::new(g, k)
}

impl Sf<1, 1> for Ladder {
    #[inline(always)]
    fn step(&mut self, x: [f32; 1]) -> [f32; 1] {
        Sf::step(&mut self.inner, x)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn ladder_dc_gain_is_unity_at_zero_resonance() {
        let mut l: Ladder = Ladder::new(1_000.0, 0.0, 48_000.0);
        let mut y = 0.0_f32;
        for _ in 0..8192 {
            y = Sf::<1, 1>::step(&mut l, [1.0])[0];
        }
        assert!((y - 1.0).abs() < 1e-3, "DC gain @ q=0: expected 1, got {y}");
    }

    #[test]
    fn ladder_attenuates_signal_above_cutoff() {
        let fs = 48_000.0_f32;
        let mut l: Ladder = Ladder::new(500.0, 0.3, fs);
        let f_test = 8_000.0_f32;
        let mut peak = 0.0_f32;
        for n in 0..(fs as usize) {
            let phase = 2.0 * core::f32::consts::PI * f_test * (n as f32) / fs;
            let x = math::sin(phase);
            let [y] = Sf::<1, 1>::step(&mut l, [x]);
            assert!(y.is_finite());
            if n > 4096 {
                peak = peak.max(y.abs());
            }
        }
        assert!(peak < 0.2, "ladder should attenuate 8 kHz at fc=500: peak={peak}");
    }

    #[test]
    fn ladder_self_oscillates_at_q_one_and_stays_bounded() {
        // q=1 → topology k=4 (self-osc threshold): 2 seconds of silence
        // after an impulse perturbation neither diverge nor fully decay.
        let fs = 48_000.0_f32;
        let mut l: Ladder = Ladder::new(440.0, 1.0, fs);
        Sf::<1, 1>::step(&mut l, [1.0]);
        let mut peak = 0.0_f32;
        for n in 0..(fs as usize * 2) {
            let [y] = Sf::<1, 1>::step(&mut l, [0.0]);
            assert!(y.is_finite(), "ladder diverged at sample {n}");
            if n > 4096 {
                peak = peak.max(y.abs());
            }
        }
        assert!(
            peak > 1e-4 && peak < 100.0,
            "ladder at q=1 should self-oscillate (bounded, non-trivial): peak={peak}",
        );
    }

    #[test]
    fn ladder_set_params_retunes_without_resetting_state() {
        // Drive the ladder, then retune the cutoff. State persists; output
        // remains finite across the retune.
        let mut l: Ladder = Ladder::new(1_000.0, 0.5, 48_000.0);
        for _ in 0..1000 {
            Sf::<1, 1>::step(&mut l, [0.1]);
        }
        l.set_params(200.0, 0.5, 48_000.0);
        for _ in 0..1000 {
            let [y] = Sf::<1, 1>::step(&mut l, [0.1]);
            assert!(y.is_finite(), "non-finite after retune");
        }
    }

    /// Full resonance does not run away. A full-scale saw through the ladder
    /// at q = 1 (and past it) stays at or under ±2.5 (a minute for the
    /// first pair, 20 s for the rest); the bare linear ladder reaches 785
    /// after 20 s at `saw(440Hz) |> ladder(440Hz, 1.0)` and keeps growing.
    #[test]
    fn ladder_at_full_resonance_stays_bounded() {
        use crate::SawBlep;
        for fs in [44_100.0_f32, 48_000.0] {
            let pairs = [(440.0_f32, 440.0_f32), (55.0, 55.0), (110.0, 6_271.0), (1_760.0, 3_520.0), (110.0, 0.49 * fs)];
            for (i, (f0, fc)) in pairs.into_iter().enumerate() {
                let secs = if i == 0 { 60.0 } else { 20.0 };
                for q in [1.0_f32, 5.0] {
                    let mut saw = SawBlep::new(fs);
                    let mut l = Ladder::new(fc, q, fs);
                    let mut peak = 0.0_f32;
                    for _ in 0..(fs * secs) as usize {
                        let x = Sf::<1, 1>::step(&mut saw, [f0])[0];
                        let y = Sf::<1, 1>::step(&mut l, [x])[0];
                        peak = peak.max(if y.is_finite() { y.abs() } else { f32::INFINITY });
                    }
                    assert!(peak <= 2.5, "saw({f0}) |> ladder({fc}, {q}) @ {fs}: peak {peak}");
                }
            }
        }
    }

    #[test]
    fn ladder_at_nyquist_does_not_produce_nan() {
        // fc above 0.49·fs must clamp.
        let mut l: Ladder = Ladder::new(24_000.0, 0.5, 48_000.0);
        for _ in 0..256 {
            let [y] = Sf::<1, 1>::step(&mut l, [0.5]);
            assert!(y.is_finite(), "ladder emitted non-finite at fc=Nyquist: {y}");
        }
    }

    #[test]
    fn ladder_negative_fc_clamps_to_zero() {
        let mut l: Ladder = Ladder::new(-100.0, 0.0, 48_000.0);
        for _ in 0..256 {
            let [y] = Sf::<1, 1>::step(&mut l, [0.5]);
            assert!(y.is_finite(), "ladder emitted non-finite at fc<0: {y}");
        }
    }

    #[test]
    fn ladder_clamps_loop_gain_for_out_of_range_q() {
        // q far above 1 would give k = 4·q ≫ 4 unclamped — past the
        // closed-form resolve's documented [0, 4] stability ceiling. With
        // the k clamp, q = 5 behaves as k = 4 (self-oscillation) and the
        // output stays bounded after an impulse perturbation.
        let fs = 48_000.0_f32;
        let mut hot: Ladder = Ladder::new(440.0, 5.0, fs);
        Sf::<1, 1>::step(&mut hot, [1.0]);
        let mut peak = 0.0_f32;
        for n in 0..(fs as usize) {
            let [y] = Sf::<1, 1>::step(&mut hot, [0.0]);
            assert!(
                y.is_finite(),
                "ladder diverged at q=5 (k clamp failed), sample {n}",
            );
            if n > 4096 {
                peak = peak.max(y.abs());
            }
        }
        assert!(peak < 100.0, "q=5 must clamp to k=4 and stay bounded: peak={peak}");

        // Negative q clamps to k = 0 — a plain 4-pole low-pass.
        let mut neg: Ladder = Ladder::new(1_000.0, -2.0, fs);
        for _ in 0..256 {
            let [y] = Sf::<1, 1>::step(&mut neg, [0.5]);
            assert!(y.is_finite(), "ladder non-finite at q<0: {y}");
        }
    }
}
