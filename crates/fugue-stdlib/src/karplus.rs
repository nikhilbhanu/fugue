//! `karplus(freq, decay, trig)` — Karplus-Strong plucked string.
//!
//! On the rising edge of `trig`, fill a delay line of length `≈ SR/freq`
//! with white-noise excitation. Each subsequent sample, read the delay
//! line (fractionally, see below), run it through a two-tap averaging
//! low-pass (`(x + x_prev) / 2`),
//! scale by `decay`, and write the result back into the line. The
//! averaging filter has its zero at fs/2, so the high partials
//! die off first, which is what gives KS its plucked-string character.
//!
//! The burst is given without its mean. The averaging passes 0 Hz whole, so an
//! offset would ring in the loop as a partial of its own, longer than the note.
//!
//! `decay` controls sustain — values near 1 ring out for several
//! seconds; 0.85 is "typical guitar pluck." It is held to `[0, 0.999]`: at 1
//! the averaging passes 0 Hz whole, so an offset would never die away. `freq`
//! is clamped to `[20 Hz, SR/3]` so the buffer length stays sane; a NaN `freq`
//! reads as 20 Hz and a NaN `decay` as 0.

use fugue_kernel::{Ring, Sf};

use crate::coef::clamp_or;

/// Ring length: holds one period at 20 Hz, the lowest pitch, at sample rates
/// up to 163 kHz (a power of two, so the wrap is a mask).
pub const MAX_DELAY: usize = 8192;

pub struct Karplus {
    ring: Ring,
    last: f32,
    burst_remaining: usize,
    rng: u32,
    /// What the burst's noise averages to.
    mean: f32,
    prev_gate: f32,
    sr: f32,
}

impl Karplus {
    /// `seed` picks the burst's noise: strings struck together on one seed are one string.
    pub fn new(sr: f32, seed: u32) -> Option<Self> {
        Some(Self {
            ring: Ring::new(MAX_DELAY)?,
            last: 0.0,
            burst_remaining: 0,
            rng: 0x1234_5678 ^ seed,
            mean: 0.0,
            prev_gate: 0.0,
            sr: sr.max(1.0),
        })
    }
}

fn turned(rng: u32) -> u32 {
    rng.wrapping_mul(1_664_525).wrapping_add(1_013_904_223)
}

/// The burst's next sample, in -1 to 1.
fn white(rng: &mut u32) -> f32 {
    *rng = turned(*rng);
    ((*rng >> 8) as f32 / 8_388_608.0) - 1.0
}

/// What the next `n` of [`white`] average to. All `n` are summed within one sample of audio,
/// so a turn does no more than it must, and the bits are the same: a sample is a whole number of
/// 2^-23, and that scale can wait for the end, since a power of two moves no rounding; and with its
/// top bit flipped the generator counts from -1, and stays flipped, its factor being odd.
fn burst_mean(rng: u32, n: usize) -> f32 {
    let mut rng = rng ^ (1_u32 << 31);
    let sum = (0..n).map(|_| {
        rng = turned(rng);
        (rng as i32 >> 8) as f32
    }).sum::<f32>();
    sum / 8_388_608.0 / n as f32
}

impl Sf<3, 1> for Karplus {
    #[inline(always)]
    fn step(&mut self, x: [f32; 3]) -> [f32; 1] {
        let freq = clamp_or(x[0], 20.0, self.sr / 3.0, 20.0);
        let decay = clamp_or(x[1], 0.0, 0.999, 0.0);
        let gate = x[2];
        // Total loop delay must equal SR/freq for correct pitch. The two-tap
        // averaging LP below adds ~0.5 sample of group delay, so the delay-line
        // read targets `SR/freq − 0.5` samples; the fractional part is tuned by
        // linear interpolation between integer taps. Without this, the integer
        // floor plus the filter delay detune the string by up to tens of cents
        // at high pitch (KS pitch quantisation).
        let delay = (self.sr / freq - 0.5).clamp(2.0, (MAX_DELAY - 1) as f32);
        let n = fugue_kernel::math::floor(delay) as usize;
        let frac = delay - n as f32;

        // Rising-edge: kick off a noise burst of ~N samples, run through once
        // ahead for its mean.
        if gate > 0.5 && self.prev_gate <= 0.5 {
            self.burst_remaining = n;
            self.mean = burst_mean(self.rng, n);
        }
        self.prev_gate = gate;

        // Fractional read: linear-interpolate between the n-back and
        // (n+1)-back taps for sub-sample tuning.
        let s = self.ring.back(n) * (1.0 - frac) + self.ring.back(n + 1) * frac;

        // Two-tap averaging LP + damping.
        let filt = (s + self.last) * 0.5 * decay;
        self.last = s;

        // Inject excitation if we're still inside the noise burst.
        let excite = if self.burst_remaining > 0 {
            self.burst_remaining -= 1;
            white(&mut self.rng) - self.mean
        } else {
            0.0
        };

        self.ring.write(filt + excite);
        self.ring.advance();
        [s]
    }
}

#[cfg(test)]
mod tests {
    use fugue_kernel::math;
    use super::*;

    /// The mean is that of the burst's own samples, added up in their order, to the bit: at
    /// every period there is, up to the whole ring.
    #[test]
    fn the_mean_is_the_bursts_to_the_bit() {
        for seed in [0, 1, 0x9E37_79B9] {
            let start = 0x1234_5678 ^ seed;
            let (mut rng, mut sum) = (start, 0.0_f32);
            for n in 1..MAX_DELAY {
                sum += white(&mut rng);
                assert_eq!(burst_mean(start, n).to_bits(), (sum / n as f32).to_bits(), "seed {seed}, {n} samples");
            }
        }
    }

    /// Four turns of the string average to nothing, however long after the strike:
    /// what the burst averaged to rang at 0 Hz.
    #[test]
    fn a_string_has_no_offset() {
        for (f, turn) in [(100.0, 480), (400.0, 120)] {
            let mut k = Karplus::new(48_000.0, 0).unwrap();
            for strike in 0..20 {
                let y: Vec<f32> = (0..24_000).map(|i| Sf::<3, 1>::step(&mut k, [f, 0.996, f32::from(i == 0)])[0]).collect();
                let peak = y.iter().fold(0.0_f32, |m, s| m.max(s.abs()));
                let mean = |at: usize| y[at..at + 4 * turn].iter().sum::<f32>() / (4 * turn) as f32;
                let worst = [turn, 6_000, 20_000].map(|at| mean(at).abs()).into_iter().fold(0.0, f32::max);
                assert!(worst < 0.002 * peak, "{f} Hz, strike {strike}: {worst} under a peak of {peak}");
            }
        }
    }

    /// A `decay` that gets to 1 or over as it plays is held at 0.999, to the bit.
    #[test]
    fn a_decay_of_one_or_more_is_held_at_0_999() {
        let play = |decay: f32| -> Vec<u32> {
            let mut k = Karplus::new(48_000.0, 0).unwrap();
            (0..8_000).map(|i| Sf::<3, 1>::step(&mut k, [220.0, decay, f32::from(i % 4_000 == 0)])[0].to_bits()).collect()
        };
        let held = play(0.999);
        assert_ne!(held, play(0.998), "the stimulus does not hear `decay`");
        for decay in [1.0, 1.5, f32::INFINITY] {
            let first = play(decay).iter().zip(&held).position(|(a, b)| a != b);
            assert_eq!(first, None, "a decay of {decay} parts from 0.999 at this sample");
        }
    }

    /// Pluck the string and estimate its pitch by autocorrelation (with a
    /// parabolic peak refine for sub-sample lag). The fractional-delay tuning
    /// should hold within ~20 cents across the melodic range; an
    /// integer read would be tens of cents off at high pitch.
    #[test]
    fn karplus_tracks_pitch_within_twenty_cents() {
        let fs = 48_000.0_f32;
        for &f in &[110.0_f32, 220.0, 440.0, 880.0] {
            let mut k = Karplus::new(fs, 0).unwrap();
            // Rising-edge pluck, then let it ring with near-unity sustain.
            Sf::<3, 1>::step(&mut k, [f, 0.999, 1.0]);
            let n = (fs * 0.3) as usize;
            let mut buf = vec![0.0_f32; n];
            for b in buf.iter_mut() {
                *b = Sf::<3, 1>::step(&mut k, [f, 0.999, 0.0])[0];
            }
            // Analyse a settled window (skip the noisy attack transient).
            let w = &buf[buf.len() / 3..];
            let expected = fs / f;
            let lo = (expected * 0.6) as usize;
            let hi = ((expected * 1.6) as usize).min(w.len() - 2);
            let corr = |lag: usize| -> f32 {
                let mut c = 0.0_f32;
                for i in 0..(w.len() - lag) {
                    c += w[i] * w[i + lag];
                }
                c
            };
            let mut best_lag = lo;
            let mut best = f32::NEG_INFINITY;
            for lag in lo..=hi {
                let c = corr(lag);
                if c > best {
                    best = c;
                    best_lag = lag;
                }
            }
            // Parabolic interpolation around the integer peak.
            let lag = if best_lag > lo && best_lag < hi {
                let c0 = corr(best_lag - 1);
                let c1 = best;
                let c2 = corr(best_lag + 1);
                let denom = c0 - 2.0 * c1 + c2;
                let delta = if denom.abs() > 1e-12 {
                    0.5 * (c0 - c2) / denom
                } else {
                    0.0
                };
                best_lag as f32 + delta
            } else {
                best_lag as f32
            };
            let measured = fs / lag;
            let cents = 1200.0 * math::log2(measured / f);
            assert!(
                cents.abs() < 20.0,
                "karplus pitch off at {f} Hz: measured {measured:.1} Hz ({cents:.1} cents)",
            );
        }
    }
}
