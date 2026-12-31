//! Sine-wave oscillator with phase-accumulator for varying frequency.
//!
//! One stage serves audio and sub-audio rates; an LFO is `sine` at a low
//! frequency. The accumulator integrates
//! `phase += freq / SR`, so a `freq` that is itself a signal (envelope-
//! modulated, vibrato'd, pitch-bent, or a live rate knob) stays phase-
//! continuous. A closed-form `sin(2π · rate · n)` would instead jump phase on
//! any rate change, since `rate` multiplies absolute time `n`. `oracle_sine`
//! holds the stage to at least 100 dB against the same accumulator and `sin` written out
//! in Faust, not against `os.osc`, which reads a table.
//!
//! Registry name: `sine`. One port: `freq: Freq`. Output `[-1, 1]`.

use fugue_kernel::math;
use fugue_kernel::Sf;

use crate::coef::phase_inc;

pub struct Sine {
    phase: f32,
    sr: f32,
}

impl Sine {
    pub fn new(sr: f32) -> Self {
        Self {
            phase: 0.0,
            sr: sr.max(1.0),
        }
    }
}

impl Sf<1, 1> for Sine {
    #[inline(always)]
    fn step(&mut self, x: [f32; 1]) -> [f32; 1] {
        // Match Faust's emitted phase recursion bit-for-bit:
        //   fRec0[0] = fConst0 + (fRec0[1] - floor(fConst0 + fRec0[1]));
        //   y         = sin(2π · fRec0[0]);
        // where fConst0 = freq/SR. The algebra `a + (p - floor(a+p))` and
        // `(a+p) - floor(a+p)` are identical mathematically but differ in
        // last-bit f32 (catastrophic-cancellation at wrap); copying the
        // exact operand order keeps the oracle at the 100 dB tier across
        // the audible band.
        let a = phase_inc(x[0], self.sr);
        let floored = math::floor(a + self.phase);
        self.phase = a + (self.phase - floored);
        let y = math::sin(core::f32::consts::TAU * self.phase);
        [y]
    }
}
