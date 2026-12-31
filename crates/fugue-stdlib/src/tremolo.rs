//! `tremolo(in, rate, depth)` — amplitude modulator.
//!
//! Output: `y = in · ((1 − depth) + depth · (sin(2π·rate·t) · 0.5 + 0.5))`.
//! With `depth = 0` the input passes through unchanged; with `depth = 1`
//! the amplitude swings between 0 and `in`. The LFO is `coef::Lfo`: its phase
//! goes on when `rate` moves.
//!
//! Registry shape: 4-port runtime [in, rate, depth, time]; surface
//! arity 3. The `time` port is the auto-attached SampleClock.

use fugue_kernel::Sf;

use crate::coef::{Lfo, clamp_or};

pub struct Tremolo {
    sr: f32,
    lfo: Lfo,
}

impl Tremolo {
    pub fn new(sr: f32) -> Self {
        Self {
            sr: sr.max(1.0),
            lfo: Lfo::new(),
        }
    }
}

impl Sf<4, 1> for Tremolo {
    #[inline(always)]
    fn step(&mut self, inputs: [f32; 4]) -> [f32; 1] {
        let audio = inputs[0];
        let rate = inputs[1];
        let depth = clamp_or(inputs[2], 0.0, 1.0, 0.0);
        let unipolar = 0.5 * self.lfo.sin(rate, inputs[3], self.sr) + 0.5; // [0, 1]
        let gain = (1.0 - depth) + depth * unipolar;
        [audio * gain]
    }
}
