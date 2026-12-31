//! 8-line Feedback Delay Network reverb (Jot 1991 / Stautner-Puckette 1982).
//!
//! Surface name: `fdn8(audio, room_size, damp_cf, fb)`.
//!
//! ## Topology
//!
//! Eight parallel delay lines with cross-coupled feedback through a
//! normalized 8×8 Sylvester-Hadamard mixing matrix and per-line one-pole
//! damping. Per Jot:
//!
//! ```text
//! m_i[n] = (1/√8) · Σ_j H_ij · y_j[n−1]         (8×8 Hadamard mix)
//! buf_i[wpos] = audio[n] + fb · m_i[n]          (cross-coupled write-back)
//! r_i[n] = buf_i[wpos − τ_i]                    (Lagrange-2 fractional read)
//! y_i[n] = b·r_i + (1−b)·y_i[n−1]               (fi.lowpass1 damper)
//! out[n]   = (Σ_i y_i[n]) · 0.125               (averaged output)
//! ```
//!
//! `H` is the normalized 8×8 Sylvester-Hadamard matrix (entries ±1, scaled
//! by 1/√8 ≈ 0.353553). It is orthogonal so feedback energy is preserved
//! across the matrix — tail decay comes from `fb` < 1 and the dampers, not
//! from leakage in the mix.
//!
//! Eight base delays are mutually-prime sample counts at 48 kHz (1559,
//! 1693, 1847, 2017, 2179, 2333, 2521, 2671). `room_size` scales them at
//! runtime via fractional read; every line's buffer is sized for the longest
//! delay at the largest `room_size` the patch can ask for.

use fugue_kernel::math;
use core::f32::consts::TAU;
use fugue_kernel::{Ring, Sf, Tap};

use crate::coef::clamp_or;

const N_LINES: usize = 8;

/// Base delays in seconds: 8 mutually-prime sample counts at 48 kHz
/// (1559, 1693, 1847, 2017, 2179, 2333, 2521, 2671), divided by 48000.
const BASE_DELAYS_S: [f32; N_LINES] = [
    1559.0 / 48_000.0,
    1693.0 / 48_000.0,
    1847.0 / 48_000.0,
    2017.0 / 48_000.0,
    2179.0 / 48_000.0,
    2333.0 / 48_000.0,
    2521.0 / 48_000.0,
    2671.0 / 48_000.0,
];

/// The longest line's delay at a room size of 1, and the most samples a line
/// holds: `room_size` 12 at 48 kHz.
pub(crate) const LONGEST_S: f64 = 2671.0 / 48_000.0;
pub(crate) const LINE_CAP: usize = 32768;

/// 1/√8 — Hadamard 8×8 row normalization, written out as in the Faust
/// helper (`FDN8_HELPER`), so both scale by the same `f32`.
const HADAMARD_SCALE: f32 = 0.353_553_39;

/// 8-line FDN reverb. See module docs for topology.
///
/// `Sf<4, 1>` consuming `[audio, room_size, damp_cf_hz, fb]`.
pub struct Fdn8 {
    pub lines: [Ring; N_LINES],
    damper_y: [f32; N_LINES],
    /// Damped outputs from the previous sample. The Hadamard mix at
    /// step n consumes `prev_y` (= y[n−1]); after damping at step n,
    /// the new y[n] values become `prev_y` for step n+1. This 1-sample
    /// shift mirrors the `~ si.bus(8)` latency Faust injects into the
    /// loopback path of the matching helper definition (`FDN8_HELPER`
    /// in `fugue_validate::to_faust`).
    prev_y: [f32; N_LINES],
    /// The damper cutoff `b` was computed for. Compared by bits, and `new`
    /// starts the pair in agreement, so no value needs a "none yet" meaning.
    damp_cf: f32,
    b: f32,
    /// The room size `taps` was computed for, kept the same way, and the lines' reach, which
    /// a hot swap can lengthen.
    room_size: f32,
    reach: usize,
    taps: [Tap; N_LINES],
    sr: f32,
}

/// A line's read offset `τ_i = base_i · room · sr` as a [`Tap`]. Same
/// stencil as DelayFractional / ModulatedDelay (matches `de.fdelay2`).
#[inline(always)]
fn line_tap(base: f32, room_size: f32, sr: f32, reach: usize) -> Tap {
    // Past the buffer, read its far end (NaN reads the near end).
    Tap::new(base * room_size * sr, reach, 0.499995)
}

fn taps(room_size: f32, sr: f32, reach: usize) -> [Tap; N_LINES] {
    BASE_DELAYS_S.map(|base| line_tap(base, room_size, sr, reach))
}

/// The dampers' coefficient `b = 1 - exp(-2π·cf/SR)`, matching the inline
/// `damp(sig) = sig : *(b) : +~*(1-b)` helper Faust emits.
#[inline]
fn damper(damp_cf: f32, sr: f32) -> f32 {
    1.0 - math::exp(-TAU * damp_cf / sr)
}

impl Fdn8 {
    /// Lines of `max_samples` each.
    pub fn with_max_samples(sr: f32, max_samples: usize) -> Option<Self> {
        let line = || Ring::new(max_samples);
        let lines = [line()?, line()?, line()?, line()?, line()?, line()?, line()?, line()?];
        Some(Self {
            damper_y: [0.0; N_LINES],
            prev_y: [0.0; N_LINES],
            damp_cf: 0.0,
            b: damper(0.0, sr),
            room_size: 1.0,
            reach: lines[0].reach(),
            taps: taps(1.0, sr, lines[0].reach()),
            lines,
            sr,
        })
    }
}

impl Sf<4, 1> for Fdn8 {
    #[inline(always)]
    #[allow(clippy::indexing_slicing, reason = "`i` counts to `N_LINES`, as long as every list here")]
    fn step(&mut self, inputs: [f32; 4]) -> [f32; 1] {
        let x = inputs[0];
        let room_size = inputs[1];
        // Floor damp_cf at 0: a negative cutoff drives b = 1 - exp(-2π·cf/sr)
        // above 1, pushing the damper pole outside the unit circle → NaN.
        let damp_cf = inputs[2].max(0.0);
        // The orthogonal Hadamard mix is energy-preserving, so |fb| *is* the
        // loop gain — clamp below 1 to keep the tail bounded; NaN reads as 0.
        let fb = clamp_or(inputs[3], -0.999, 0.999, 0.0);

        let sr = self.sr;

        // 1. 8×8 Sylvester Hadamard mix on *previous* damped signals.
        //    Using `prev_y` (= y[n−1]) here mirrors Faust's `~ si.bus(8)`,
        //    which inserts a 1-sample delay on the loopback. Operand
        //    order matches the Faust helper's `(f1 ± f2 ± ... ± f8)`
        //    sum so each row's left-fold sum bit-aligns. Row index is
        //    the binary expansion (i, j) → sign = (−1)^popcount(i & j).
        let scale_s = HADAMARD_SCALE;
        let p = &self.prev_y;
        let m0 = (p[0] + p[1] + p[2] + p[3] + p[4] + p[5] + p[6] + p[7]) * scale_s;
        let m1 = (p[0] - p[1] + p[2] - p[3] + p[4] - p[5] + p[6] - p[7]) * scale_s;
        let m2 = (p[0] + p[1] - p[2] - p[3] + p[4] + p[5] - p[6] - p[7]) * scale_s;
        let m3 = (p[0] - p[1] - p[2] + p[3] + p[4] - p[5] - p[6] + p[7]) * scale_s;
        let m4 = (p[0] + p[1] + p[2] + p[3] - p[4] - p[5] - p[6] - p[7]) * scale_s;
        let m5 = (p[0] - p[1] + p[2] - p[3] - p[4] + p[5] - p[6] + p[7]) * scale_s;
        let m6 = (p[0] + p[1] - p[2] - p[3] - p[4] - p[5] + p[6] + p[7]) * scale_s;
        let m7 = (p[0] - p[1] - p[2] + p[3] - p[4] + p[5] + p[6] - p[7]) * scale_s;
        let m = [m0, m1, m2, m3, m4, m5, m6, m7];

        // 2. Per-line: write `x + fb·m_i` into the line's buffer, then
        //    Lagrange-2 fractional read at offset τ_i (see `taps`); operand
        //    order preserved for bit-alignment.
        let reach = self.lines[0].reach();
        if room_size.to_bits() != self.room_size.to_bits() || reach != self.reach {
            (self.room_size, self.reach) = (room_size, reach);
            // In place: an array made by `taps` is copied twice on its way here.
            for (tap, base) in self.taps.iter_mut().zip(BASE_DELAYS_S) {
                *tap = line_tap(base, room_size, sr, reach);
            }
        }

        let mut r = [0.0_f32; N_LINES];
        for i in 0..N_LINES {
            // Write current input into the line, then read at τ_i from
            // the same wpos (the just-written value is at offset 0, so
            // for τ_i ≥ 1 the read returns the value written τ_i
            // samples ago — matching `: de.fdelay2(N, τ_i)` semantics
            // applied to the input signal `x + fb·m_i`).
            let line = &mut self.lines[i];
            line.write(x + fb * m[i]);

            r[i] = line.tap(0, self.taps[i]);
            line.advance();
        }

        // 3. Per-line damping. Operand `b·r + (1−b)·y_prev` left-fold matches
        //    the `: *(b) : +~*(1-b)` schedule of Faust's `damp` helper.
        if damp_cf.to_bits() != self.damp_cf.to_bits() {
            self.damp_cf = damp_cf;
            self.b = damper(damp_cf, sr);
        }
        let b_s = self.b;
        let omb_s = 1.0 - self.b;
        let mut y = [0.0_f32; N_LINES];
        for i in 0..N_LINES {
            let yi = b_s * r[i] + omb_s * self.damper_y[i];
            self.damper_y[i] = yi;
            y[i] = yi;
        }

        // 4. Save y[n] for next step's prev_y, output averaged sum.
        self.prev_y = y;
        let one_eighth = 0.125_f32;
        let sum = y[0] + y[1] + y[2] + y[3] + y[4] + y[5] + y[6] + y[7];
        [sum * one_eighth]
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn impulse_response_is_finite_and_non_silent() {
        let mut fdn: Fdn8 = Fdn8::with_max_samples(48_000.0, LINE_CAP).unwrap();
        let mut imp = vec![0.0_f32; 8192];
        imp[0] = 1.0;
        let mut out = Vec::with_capacity(imp.len());
        let mut any_nonfinite = false;
        let mut energy = 0.0_f64;
        for &x in &imp {
            let [y] = fdn.step([x, 1.0, 4000.0, 0.85]);
            if !y.is_finite() {
                any_nonfinite = true;
            }
            energy += (y as f64) * (y as f64);
            out.push(y);
        }
        assert!(!any_nonfinite, "FDN produced non-finite output");
        assert!(energy > 1e-3, "FDN tail energy too low: {energy}");
    }

    /// Reusing the damper coefficient and the read taps gives the bits of a
    /// reverb that computes both every sample: inputs that never change,
    /// change once, and change every sample, through NaN, −0 and the range
    /// ends, from the first sample on.
    #[test]
    fn cached_coefficients_match_recomputing_every_sample() {
        let sr = 48_000.0;
        let wave = |i: usize, w: f32| math::sin(i as f32 * w);
        let sweeps: [&dyn Fn(usize) -> [f32; 3]; 7] = [
            &|_| [1.2, 3_000.0, 0.8],
            &|_| [f32::NAN, 3_000.0, f32::NAN],
            &|i| if i < 5_000 { [1.2, 3_000.0, 0.8] } else { [0.7, 3_000.0, 0.8] },
            &|i| if i < 5_000 { [1.2, 3_000.0, 0.8] } else { [1.2, 900.0, 0.8] },
            &|i| if i < 5_000 { [1.2, 3_000.0, 0.8] } else { [1.2, 3_000.0, -0.5] },
            &|i| [1.2 + wave(i, 1e-3), 3_000.0 + 4_000.0 * wave(i, 7e-4), wave(i, 3e-4)],
            &|i| [[1.0, -0.0, 0.0, f32::NAN, 1e9, -1.0][i / 700 % 6], [0.0, -0.0, f32::NAN, 1e9, -5.0][i / 500 % 5], 0.9],
        ];
        for (k, sweep) in sweeps.iter().enumerate() {
            let (mut fdn, mut want) = (Fdn8::with_max_samples(sr, LINE_CAP).unwrap(), Fdn8::with_max_samples(sr, LINE_CAP).unwrap());
            for i in 0..12_000 {
                let [room, damp, fb] = sweep(i);
                let x = if i % 3_000 < 40 { wave(i, 0.3) } else { 0.0 };
                want.room_size = room;
                want.taps = taps(room, sr, LINE_CAP - 1);
                want.damp_cf = damp.max(0.0);
                want.b = damper(damp.max(0.0), sr);
                let (y, w) = (fdn.step([x, room, damp, fb])[0], want.step([x, room, damp, fb])[0]);
                assert_eq!(y.to_bits(), w.to_bits(), "sweep {k}, sample {i}: {y} vs {w}");
            }
        }
    }

    /// Lines that a hot swap made longer are read at the room size asked for, though it
    /// has not moved, and not at the end of the old ones.
    #[test]
    fn lines_that_grow_are_read_as_far_back_as_was_asked() {
        // The first echo of an impulse, with no feedback: the shortest line's delay.
        let echo = |fdn: &mut Fdn8| {
            let y: Vec<f32> = (0..6_000).map(|i| fdn.step([f32::from(i == 0), 1.0, 20_000.0, 0.0])[0]).collect();
            y.iter().position(|y| y.abs() > 1e-3)
        };
        let made = |samples| Fdn8::with_max_samples(48_000.0, samples).unwrap();
        let (mut fdn, want) = (made(1024), echo(&mut made(4096)));
        assert_ne!(echo(&mut fdn), want, "the short lines hold it all, so this shows nothing");
        for (line, longer) in fdn.lines.iter_mut().zip(&mut made(4096).lines) {
            line.grow_into(longer);
        }
        // What the old lines held goes by first.
        (0..6_000).for_each(|_| { fdn.step([0.0, 1.0, 20_000.0, 0.0]); });
        assert_eq!(echo(&mut fdn), want);
    }

    #[test]
    fn high_feedback_does_not_blow_up() {
        let mut fdn: Fdn8 = Fdn8::with_max_samples(48_000.0, LINE_CAP).unwrap();
        let mut imp = vec![0.0_f32; 48_000]; // 1 second
        imp[0] = 1.0;
        let mut max_abs = 0.0_f32;
        for (n, &x) in imp.iter().enumerate() {
            let [y] = fdn.step([x, 1.5, 6000.0, 0.95]);
            assert!(y.is_finite(), "non-finite at n={n}");
            max_abs = max_abs.max(y.abs());
        }
        // With orthogonal Hadamard and fb=0.95 + lowpass damping, peak
        // should stay well below an order of magnitude above input.
        assert!(max_abs < 5.0, "FDN runaway: |max|={max_abs}");
    }
}
