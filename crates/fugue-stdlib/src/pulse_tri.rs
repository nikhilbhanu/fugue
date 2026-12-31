//! Oscillators: `tri`, `pulse`.
//!
//! - `tri(freq)` — triangle of level 1 at every rate: the naive triangle of
//!   the phase with a two-sample polyBLAMP at each corner.
//! - `pulse(freq, duty)` — variable-duty BLEP pulse. Reduces to
//!   `square_blep` at duty=0.5. Both rising (phase=0) and falling
//!   (phase=duty) edges get BLEP corrections.

use fugue_kernel::Sf;

use crate::coef::{next_phase, phase_inc};
use crate::saw_blep::polyblep;

// ── pulse ────────────────────────────────────────────────────────────

/// Variable-duty pulse with PolyBLEP edge correction. Inputs:
/// `[freq_hz, duty]`. `duty ∈ (0, 1)` is the fraction of the cycle the
/// pulse spends high; `duty = 0.5` matches `square_blep`. Output `[-1, 1]`.
pub struct Pulse {
    phase: f32,
    sr: f32,
}

impl Pulse {
    pub fn new(sr: f32) -> Self {
        Self {
            phase: 0.0,
            sr: sr.max(1.0),
        }
    }
}

impl Sf<2, 1> for Pulse {
    #[inline(always)]
    fn step(&mut self, x: [f32; 2]) -> [f32; 1] {
        let inc = phase_inc(x[0], self.sr);
        // NaN duty reads as a square; `clamp` alone would pass the NaN on.
        let duty = if x[1].is_nan() { 0.5 } else { x[1].clamp(1e-4, 1.0 - 1e-4) };
        let dt = inc.abs();

        // Naive: +1 in first `duty` fraction, −1 in remainder.
        let base = if self.phase < duty { 1.0 } else { -1.0 };
        // BLEP at phase=0 (rising), and at phase=duty (falling). Shift
        // phase so the same polyblep polynomial covers each.
        let shifted = if self.phase >= duty {
            self.phase - duty
        } else {
            self.phase + (1.0 - duty)
        };
        let y = base + polyblep(self.phase, dt) - polyblep(shifted, dt);

        self.phase = next_phase(self.phase, inc);
        [y]
    }
}

// ── tri ──────────────────────────────────────────────────────────────

/// Triangle of amplitude 1, band-limited at its two corners. One input,
/// `freq` in Hz; output in `[-1, 1]`.
///
/// The wave is `1 − 4·|p − ½|` of the phase `p` in cycles: −1 at 0, rising
/// to +1 at ½. Each corner gets the two-sample polyBLAMP, the integral of the
/// polyBLEP (Esqueda, Välimäki and Bilbao, "Rounding corners with BLAMP",
/// DAFx-16). In short:
/// a ramp `max(t, 0)` seen through the kernel `1 − |t|` differs from the ramp
/// by `(1 − |t|)³ / 6`, `t` in samples from the corner and `|t| < 1`; the
/// slope changes by `±8·|inc|` a sample at a corner, so the wave gets
/// `±4/3·|inc|·(1 − |t|)³`, up at the low corner and down at the high one.
///
/// | param | type | range | default | unit |
/// |---|---|---|---|---|
/// | `freq` | signal | any; past `sr/2` it folds, NaN and ∞ read as 0 | none | Hz |
///
/// At the edges:
/// - level: the highest point is `1 − 4·|freq| / (3·sr)`, so 1 within 0.01 dB
///   up to 41 Hz at 48 kHz, −0.1 dB at 440 Hz; 1/3 at `sr/2`.
/// - `freq = 0`: the output holds.
/// - `freq < 0`: the phase runs backwards, as `saw`'s does.
/// - harmonic `k` is `sinc²(k·freq/sr)` of the mathematical triangle's.
///
/// The phase starts a quarter turn in, and a sample reads the wave half a step
/// ahead of it, so the first sample is half a step up from 0. It is summed as `saw`'s is,
/// so the two stay together at one `freq`. Below `sr/4096` (11.7 Hz at
/// 48 kHz) what the 32-bit sum drops is also carried to the next sample: left
/// to round, a triangle of 0.01 Hz would take 108 s a turn and its two halves
/// unequal times, a mean of up to 2·10⁻⁴.
///
/// Listen for: `tri(1Hz)` on a filter's cutoff sweeps the whole range.
pub struct Tri {
    phase: f32,
    /// What the last sum added to `phase` beyond its step, below `SLOW`.
    over: f32,
    sr: f32,
}

/// Turns a sample below which the phase's rounding is carried.
const SLOW: f32 = 1.0 / 4096.0;

impl Tri {
    pub fn new(sr: f32) -> Self {
        Self {
            phase: 0.25,
            over: 0.0,
            sr: sr.max(1.0),
        }
    }
}

impl Sf<1, 1> for Tri {
    #[inline(always)]
    fn step(&mut self, x: [f32; 1]) -> [f32; 1] {
        let inc = phase_inc(x[0], self.sr);
        let dt = inc.abs();
        let at = next_phase(self.phase, 0.5 * inc);
        if dt < SLOW {
            // Compensated (Kahan) summation.
            let step = inc - self.over;
            let sum = self.phase + step;
            self.over = (sum - self.phase) - step;
            self.phase = next_phase(sum, 0.0);
        } else {
            self.over = 0.0;
            self.phase = next_phase(self.phase, inc);
        }

        // Turns from the high corner (`at` = ½) and from the low one (0).
        let high = (at - 0.5).abs();
        let low = 0.5 - high;
        let mut y = 1.0 - 4.0 * high;
        if low < dt {
            let u = 1.0 - low / dt;
            y += (4.0 / 3.0) * dt * (u * u * u);
        }
        if high < dt {
            let u = 1.0 - high / dt;
            y -= (4.0 / 3.0) * dt * (u * u * u);
        }
        [y]
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn run(f: f32, fs: f32, n: usize) -> impl Iterator<Item = f32> {
        let mut t = Tri::new(fs);
        (0..n).map(move |_| Sf::<1, 1>::step(&mut t, [f])[0])
    }

    /// The highest and lowest points are `±(1 − 4f / 3fs)`: full level at
    /// every slow rate, and a corner rounded off at a fast one.
    #[test]
    fn tri_level_is_one_at_every_rate() {
        let fs = 48_000.0_f32;
        for f in [0.1_f32, 1.0, 5.0, 20.0, 109.97, 439.9, 997.0, 9_973.0] {
            let n = (fs * (2.0 / f).max(1.0)) as usize;
            let (lo, hi) = run(f, fs, n).fold((0.0_f32, 0.0_f32), |(lo, hi), y| (lo.min(y), hi.max(y)));
            let want = 1.0 - 4.0 * f / (3.0 * fs);
            assert!((hi - want).abs() < 1e-3 && (lo + want).abs() < 1e-3, "tri({f}): {lo} to {hi}, wanted ±{want}");
        }
    }

    /// The first sample is half a step up from 0, and a negative frequency
    /// runs the phase backwards.
    #[test]
    fn tri_starts_at_zero_and_runs_backwards() {
        for f in [110.0_f32, -110.0] {
            let mut y = run(f, 48_000.0, 100);
            let first = y.next().unwrap();
            assert!((first - 2.0 * f / 48_000.0).abs() < 1e-6, "tri({f}) starts at {first}");
            assert!(y.last().unwrap() * f > 0.0);
        }
    }

    /// A slow triangle keeps its period and has no mean: at 0.5 Hz the 32-bit
    /// sum left to round has a mean of -1.8e-4.
    #[test]
    fn tri_keeps_time_and_has_no_mean_when_slow() {
        for f in [0.1_f32, 0.5, -0.5] {
            let turn = (48_000.0 / f.abs()) as usize;
            let mean = run(f, 48_000.0, turn).map(f64::from).sum::<f64>() / turn as f64;
            assert!(mean.abs() < 1e-5, "tri({f}) has a mean of {mean}");
        }
    }

    /// Above `SLOW` the phase is `saw`'s own sum, a quarter turn on.
    #[test]
    fn tri_stays_with_saw() {
        let (mut t, mut s) = (Tri::new(48_000.0), crate::SawBlep::new(48_000.0));
        for n in 0..10 * 48_000 {
            let y = Sf::<1, 1>::step(&mut t, [440.0])[0];
            let saw = Sf::<1, 1>::step(&mut s, [440.0])[0];
            // Away from both waves' corners each gives the phase.
            let p = (0.5 * (saw + 1.0) + 0.25 + 220.0 / 48_000.0).rem_euclid(1.0);
            let near = (n as f64 * 440.0 / 48_000.0).fract();
            if (0.05..0.95).contains(&near) && (p - 0.5).abs() > 0.1 && (p - 0.5).abs() < 0.4 {
                let off = y - (1.0 - 4.0 * (p - 0.5).abs());
                assert!(off.abs() < 1e-4, "apart at sample {n} by {off}: saw {saw}, tri {y}");
            }
        }
    }

    /// At 0 Hz the output is the value the phase stands on, and stays there.
    #[test]
    fn tri_holds_at_zero_hertz() {
        let mut t = Tri::new(48_000.0);
        for _ in 0..1_000 {
            Sf::<1, 1>::step(&mut t, [110.0]);
        }
        let [held] = Sf::<1, 1>::step(&mut t, [0.0]);
        assert!(held != 0.0 && (0..1_000).all(|_| Sf::<1, 1>::step(&mut t, [0.0])[0] == held));
    }
}
