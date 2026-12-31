//! 1st-order Thiran-allpass fractional delay.
//!
//! Follows Faust's `de.fdelay1a` (`delays.lib`) step for step, with the same
//! constants: integer delay line followed by a 1st-order allpass section that
//! approximates the fractional part of the delay.
//!
//! ## Why this exists alongside `DelayFractional`
//!
//! `delay` (kernel `DelayFractional`) interpolates with the
//! Lagrange-2 stencil: smooth magnitude response, ripply phase near Nyquist.
//! `delay_thiran` interpolates with a 1st-order allpass: exactly flat
//! magnitude (it's an allpass), smoother phase. Trade-off:
//!
//! - Lagrange (`delay`): better for transient fidelity;
//!   small amplitude ripple near Nyquist.
//! - Thiran (this stage): better for energy-preserving delay-line networks
//!   (Karplus-Strong loops, waveguide string models, allpass-based reverbs),
//!   where the inner loop must be norm-bounded for stability.
//!
//! ## Coefficient convention
//!
//! `eta = (1 − fd)/(1 + fd)` with `fd ∈ [0.5, 1.5]`. Total delay `D = id + fd`
//! where `id = ⌊D − 0.49999⌋` is the integer part. The `0.49999` offset is
//! Faust's convention — it shifts the allpass operating range from `[0, 1]`
//! (where the allpass approaches zero delay via pole-zero cancellation and
//! becomes unstable) to `[0.5, 1.5]` (where it is well-behaved). Matching
//! this constant exactly is what makes the Faust oracle hit >100 dB SNR.
//!
//! ## Stability caveat
//!
//! The Thiran allpass is recursive. Under rapidly time-varying delay the
//! recursion produces clicks; Faust's docs flag this explicitly. For
//! modulated delays prefer Lagrange (`delay`); for fixed or
//! slowly-varying delays Thiran wins on phase fidelity.

use fugue_kernel::{Ring, Sf};

/// 1st-order Thiran-allpass fractional delay.
///
/// `Sf<2, 1>` consuming `[audio_in, delay_in_samples]`. Delay can vary per
/// step. Minimum effective delay is `0.5` samples (the allpass becomes
/// ill-conditioned below that); maximum is the ring length − 1.
pub struct ThiranDelay {
    pub ring: Ring,
    last_xd: f32,
    last_y: f32,
}

impl ThiranDelay {
    /// Heap-allocate a ring buffer of at least `max_samples` slots, rounded
    /// up to a power of two (and to at least 2, so the integer-delay read
    /// always has a valid offset).
    pub fn with_max_samples(max_samples: usize) -> Option<Self> {
        Some(Self { ring: Ring::new(max_samples.max(2))?, last_xd: 0.0, last_y: 0.0 })
    }
}

impl Sf<2, 1> for ThiranDelay {
    #[inline(always)]
    fn step(&mut self, inputs: [f32; 2]) -> [f32; 1] {
        let x = inputs[0];
        // Past the ring, read its far end; an infinite delay would otherwise
        // give `fd = ∞ − ∞`. NaN falls through to the `max(0.0)` below.
        let max_off = self.ring.reach() as f32;
        let d_s = if inputs[1] > max_off { max_off } else { inputs[1] };
        let d_f32 = d_s;

        // Faust convention from `de.fdelay1a`: o = 0.49999.
        let o_f32 = 0.49999_f32;
        let dmo_f32 = (d_f32 - o_f32).max(0.0);
        let id_floor = fugue_kernel::math::floor(dmo_f32);
        let id = id_floor as usize;

        // Faust: fd = o + frac(dmo). Algebra: o + (dmo − floor(dmo)) =
        // d − floor(dmo). The `o` cancels in the unclamped case; when the
        // clamp engages (d < o) fd is the constant `o`.
        let fd_s: f32 = if dmo_f32 > 0.0 {
            d_s - id_floor
        } else {
            o_f32
        };

        // Write current sample; then read x[n − id] from the same buffer.
        self.ring.write(x);
        let xd = self.ring.back(id.min(self.ring.reach()));

        // 1st-order Thiran allpass: H(z) = (eta + z⁻¹) / (1 + eta·z⁻¹).
        // Difference equation: y[n] = eta·xd[n] + xd[n−1] − eta·y[n−1].
        let one = 1.0_f32;
        let eta = (one - fd_s) / (one + fd_s);
        let y = eta * xd + self.last_xd - eta * self.last_y;

        self.last_xd = xd;
        self.last_y = y;
        self.ring.advance();
        [y]
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn delay_of_four_and_a_half_peaks_at_sample_five() {
        // d = 4.5 gives id = 4 and fd = 0.5, so eta = 1/3: an impulse comes
        // out as 1/3 at sample 4 and 8/9 at sample 5, the largest.
        let mut t: ThiranDelay = ThiranDelay::with_max_samples(64).unwrap();
        let mut imp = [0.0_f32; 32];
        imp[0] = 1.0;
        let out: Vec<f32> = imp.iter().map(|&x| t.step([x, 4.5])[0]).collect();
        // Peak sample should be at index 5 (id = 4 + 1-sample-allpass shift).
        let (peak_idx, _) = out
            .iter()
            .enumerate()
            .map(|(i, &v)| (i, v.abs()))
            .max_by(|a, b| a.1.partial_cmp(&b.1).unwrap())
            .unwrap();
        assert_eq!(peak_idx, 5, "expected peak at sample 5; got {peak_idx}");
    }

    #[test]
    fn allpass_preserves_energy() {
        // Total energy in vs out is preserved for an allpass (within a small
        // tolerance for the truncated impulse response tail).
        let mut t: ThiranDelay = ThiranDelay::with_max_samples(64).unwrap();
        let mut imp = vec![0.0_f32; 2048];
        imp[0] = 1.0;
        let out: Vec<f32> = imp.iter().map(|&x| t.step([x, 2.3])[0]).collect();
        let e_out: f32 = out.iter().map(|v| v * v).sum();
        // Allpass passes all energy; input had energy = 1.
        assert!(
            (e_out - 1.0).abs() < 1e-3,
            "allpass should preserve energy: got {e_out}"
        );
    }
}
