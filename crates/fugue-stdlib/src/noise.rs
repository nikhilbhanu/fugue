//! Noise generators.

use fugue_kernel::Sf;

/// White noise via the linear congruential generator Faust ships in its
/// `noises.lib` (`no.noise_env`).
/// `Sf<0, 1>` — no streamed inputs, one audio output per step.
///
/// ## Why this exact PRNG
///
/// fugue's noise generator MUST produce the same stream as Faust's
/// `no.noise_env(seed).noise` so the Faust reference oracle is exact
/// for any patch driven by noise. The recurrence is:
///
/// ```text
/// state[n] = state[n-1] * 1103515245 + seed     (mod 2^32, signed)
/// output[n] = state[n] / 2147483647.0           (≈ RANDMAX = 2^31 - 1)
/// ```
///
/// Initial state is 0, matching Faust's `~` operator (feedback starts
/// at 0). For `seed = 0` the state stays at 0 forever → silent output.
/// This is Faust's exact behaviour; we do not remap (a "fixed silent
/// seed" is a useful sentinel for tests).
///
/// Both fugue and Faust perform the multiplication/addition in
/// `int32_t` with wrapping arithmetic and the final divide as a single
/// `f32` operation. IEEE-754 round-to-nearest-even on the divide gives
/// byte-identical results across compilers/runtimes.
///
/// Output range is approximately `[-1.0, 1.0]` — the minimum
/// representable `i32` (`-2^31`) divided by `2147483647` is
/// `-1.0000000004…`, which rounds to exactly `-1.0` in f32. The
/// maximum (`2^31 - 1`) divides to exactly `1.0`.
pub struct NoiseWhite {
    state: i32,
    seed: i32,
}

impl NoiseWhite {
    pub fn new(seed: u32) -> Self {
        Self {
            state: 0,
            seed: seed as i32,
        }
    }
}

/// LCG multiplier from `noise_env`. Match-bit-for-bit with Faust.
const FAUST_LCG_MULT: i32 = 1103515245;
/// `RANDMAX` from `noise_env` — `2^31 - 1`, divided through as `f32`.
const FAUST_RANDMAX: f32 = 2147483647.0;

impl Sf<0, 1> for NoiseWhite {
    #[inline(always)]
    fn step(&mut self, _: [f32; 0]) -> [f32; 1] {
        self.state = self
            .state
            .wrapping_mul(FAUST_LCG_MULT)
            .wrapping_add(self.seed);
        let f = (self.state as f32) / FAUST_RANDMAX;
        [f]
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn deterministic_for_same_seed() {
        let mut a = NoiseWhite::new(42);
        let mut b = NoiseWhite::new(42);
        for _ in 0..1024 {
            assert_eq!(
                Sf::<0, 1>::step(&mut a, []),
                Sf::<0, 1>::step(&mut b, [])
            );
        }
    }

    #[test]
    fn output_is_in_unit_interval() {
        // Faust's `random / RANDMAX` reaches exactly ±1.0 at the
        // i32 endpoints (after f32 round-to-nearest). Accept the
        // closed interval [-1, 1] — a tiny slop above ±1 would be
        // a real divergence from Faust and worth catching.
        let mut n = NoiseWhite::new(1);
        for _ in 0..4096 {
            let [y] = Sf::<0, 1>::step(&mut n, []);
            assert!(y.is_finite() && y.abs() <= 1.0, "noise out of range: {y}");
        }
    }

    #[test]
    fn zero_seed_is_silent_matching_faust() {
        // With Faust's LCG and feedback initial = 0, seed = 0 gives
        // state ≡ 0 → silent output. This matches Faust's
        // `noise_env(0).noise` and is the documented behaviour. Tests
        // that need audible noise pass a non-zero seed.
        let mut n = NoiseWhite::new(0);
        for _ in 0..32 {
            let [y] = Sf::<0, 1>::step(&mut n, []);
            assert_eq!(y, 0.0, "zero-seed must be silent (matches Faust)");
        }
    }

    #[test]
    fn mean_is_near_zero_over_many_samples() {
        // The LCG is a poor statistical noise source by modern standards
        // but its first moment is close to zero over a long enough run.
        // We match Faust's PRNG choice for oracle reasons, not noise
        // quality reasons.
        let mut n = NoiseWhite::new(0xDEAD_BEEF);
        let mut sum = 0.0_f32;
        const N: usize = 8192;
        for _ in 0..N {
            let [y] = Sf::<0, 1>::step(&mut n, []);
            sum += y;
        }
        let mean = sum / N as f32;
        assert!(mean.abs() < 0.05, "mean drifted: {mean}");
    }

    #[test]
    fn faust_lcg_first_values_match_known_recurrence() {
        // Regression gate on the exact recurrence. If anyone changes the
        // multiplier or the initial-state-zero convention by mistake,
        // these literal values flip.
        //
        // state[0] = 0 * 1103515245 + 42 = 42
        // state[1] = 42 * 1103515245 + 42 = wrapping_i32(46347640290 + 42)
        //          = wrapping_i32(46347640332) = -896999924
        // state[2] = (-896999924) * 1103515245 + 42 (wrapping)
        //          = ... worked out via i32 wrapping arithmetic
        let mut n = NoiseWhite::new(42);
        let s0 = 0i32.wrapping_mul(1103515245).wrapping_add(42);
        let s1 = s0.wrapping_mul(1103515245).wrapping_add(42);
        let s2 = s1.wrapping_mul(1103515245).wrapping_add(42);
        let [y0] = Sf::<0, 1>::step(&mut n, []);
        let [y1] = Sf::<0, 1>::step(&mut n, []);
        let [y2] = Sf::<0, 1>::step(&mut n, []);
        assert_eq!(y0, s0 as f32 / 2147483647.0);
        assert_eq!(y1, s1 as f32 / 2147483647.0);
        assert_eq!(y2, s2 as f32 / 2147483647.0);
    }
}
