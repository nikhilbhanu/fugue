//! Oscillators.

use fugue_kernel::Sf;

use crate::coef::{next_phase, phase_inc};

/// Naive sawtooth oscillator: phase counter, output = `2·phase − 1`.
///
/// **Aliases** (no band-limiting at the wrap). Kept for its raw aliased
/// bite and as the exact twin of Faust's `os.lf_sawpos * 2 - 1`. Use [`SawBlep`](crate::SawBlep)
/// (PolyBLEP, Välimäki & Huovilainen 2007) for alias-suppressed audio.
///
/// One audio input (frequency in Hz), one audio output (sample in [-1, 1]).
pub struct SawNaive {
    phase: f32,
    sr: f32,
}

impl SawNaive {
    pub fn new(sr: f32) -> Self {
        Self {
            phase: 0.0,
            sr: sr.max(1.0),
        }
    }
}

impl Sf<1, 1> for SawNaive {
    #[inline(always)]
    fn step(&mut self, x: [f32; 1]) -> [f32; 1] {
        // Mealy convention: emit the current state's output, then advance.
        // Faust's `lf_sawpos` (`oscillators.lib`) uses the same ordering via
        // its `~` recursion — the 1-sample delay on the feedback wire
        // means y[t] is computed from z[t] (the prior frame's update),
        // and z[t+1] is what we write next. Matching this lets fugue's
        // SawNaive be sample-exact-equivalent to Faust's `os.lf_sawpos * 2 - 1`.
        let y = 2.0 * self.phase - 1.0;
        self.phase = next_phase(self.phase, phase_inc(x[0], self.sr));
        [y]
    }
}
