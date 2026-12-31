//! LFO-modulated fractional delay: building block for chorus / flanger /
//! tape-warble effects.
//!
//! Surface name: `delay_mod(audio, base_time, depth_time, rate_hz)`.
//!
//! Output: `x[n − D(n)]` via Lagrange-2 fractional interpolation, where
//! `D(n) = (base_time + depth_time · sin(2π · rate · n / SR)) · SR`.
//!
//! ## The clock port
//!
//! The registry declares a 5th `PortKind::SampleClock` port; the lowering
//! auto-attaches an `Op::SampleClock` to it. See
//! `fugue_module::Op::SampleClock`.
//!
//! That formula is for a `rate` that holds; the phase goes on from where it is
//! when `rate` moves (`coef::Lfo`).

use fugue_kernel::{Ring, Sf, Tap};

use crate::coef::Lfo;

/// LFO-modulated fractional delay.
///
/// `Sf<5, 1>` consuming `[audio, base_seconds, depth_seconds, rate_hz,
/// time]`. All ports raw (Identity); `time` comes from an externally-
/// sourced `Op::SampleClock` (sample counter as `f32`). The kernel-body
/// matches Faust's optimizer-canonical operand grouping:
///
/// - `d_samples = SR * (base_sec + depth_sec * sin(phase))`
/// - `phase = TAU * rate_hz * time / SR` while `rate_hz` holds
pub struct ModulatedDelay {
    pub ring: Ring,
    /// Sample rate baked at construction. The body multiplies
    /// `(base + depth·sin)` by SR in Faust's operand order.
    sr: f32,
    lfo: Lfo,
}

impl ModulatedDelay {
    /// Heap-allocate a ring of at least `max_samples` slots, rounded up to
    /// a power of two (and to at least 4, so the Lagrange-2 stencil fits at
    /// any delay including the minimum). `sr` is baked for the lifetime of
    /// the instance.
    pub fn with_max_samples(max_samples: usize, sr: f32) -> Option<Self> {
        Some(Self { ring: Ring::new(max_samples.max(4))?, sr, lfo: Lfo::new() })
    }
}

impl Sf<5, 1> for ModulatedDelay {
    #[inline(always)]
    fn step(&mut self, inputs: [f32; 5]) -> [f32; 1] {
        let x = inputs[0];
        let base_sec = inputs[1];
        let depth_sec = inputs[2];
        let mod_sig = self.lfo.sin(inputs[3], inputs[4], self.sr);

        // d = SR * (base + depth * sin) — Faust's optimized operand order.
        // A delay past the ring reads its far end; NaN reads the near end.
        let d_s: f32 = self.sr * (base_sec + depth_sec * mod_sig);

        // Lagrange-2 stencil: follows Faust's `de.fdelayltv` at N = 2
        // (`delays.lib`) step for step.
        // The split constant `o = (N − 1.00001) / 2 = 0.499995` matches
        // Faust's; using `0.5` would shift the read window by 1 sample
        // at unit-fraction boundaries.
        self.ring.write(x);
        let y = self.ring.tap(0, Tap::new(d_s, self.ring.reach(), 0.499995));
        self.ring.advance();
        [y]
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    // Inputs to `Sf::step` arrive *post* port-kind transform: base/depth in
    // SECONDS (Identity-kind — body multiplies by self.sr), rate in Hz,
    // time as the sample counter (f32). Tests below construct with
    // `sr = 1.0` so seconds-domain delay numerics map 1:1 to samples-
    // domain. The `time` input is supplied manually as the loop index.

    #[test]
    fn zero_depth_is_static_delay() {
        let mut md: ModulatedDelay = ModulatedDelay::with_max_samples(128, 1.0).unwrap();
        let mut imp = vec![0.0_f32; 64];
        imp[0] = 1.0;
        let out: Vec<f32> = imp
            .iter()
            .enumerate()
            .map(|(n, &x)| md.step([x, 10.0, 0.0, 0.001, n as f32])[0])
            .collect();
        let (peak_idx, peak_val) = out
            .iter()
            .enumerate()
            .map(|(i, &v)| (i, v.abs()))
            .max_by(|a, b| a.1.partial_cmp(&b.1).unwrap())
            .unwrap();
        assert_eq!(peak_idx, 10, "zero-depth should sit at base delay");
        assert!(
            (peak_val - 1.0).abs() < 1e-6,
            "amplitude unchanged: {peak_val}"
        );
    }

    #[test]
    fn nonzero_depth_modulates_delay() {
        let mut md: ModulatedDelay = ModulatedDelay::with_max_samples(256, 1.0).unwrap();
        let mut imp = vec![0.0_f32; 128];
        imp[0] = 1.0;
        let out: Vec<f32> = imp
            .iter()
            .enumerate()
            .map(|(n, &x)| md.step([x, 20.0, 5.0, 0.005, n as f32])[0])
            .collect();
        let energy: f32 = out[15..26].iter().map(|v| v * v).sum();
        assert!(energy > 1e-4, "no energy in sweep band: {energy}");
    }
}
