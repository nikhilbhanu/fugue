//! `phasor` — frequency-driven ramp `[0, 1)`.
//!
//! Useful as an LFO building block: a sawtooth-shaped output that
//! callers can shape (`* TAU` → cosine arg, `* 2 - 1` → bipolar saw,
//! etc.) and a clock: `steps[phasor(1 / bar) * 8]`. A clock must not lose
//! time, so the phase is a whole number that wraps by overflow, 2^64 to the
//! turn, and adding to it rounds nothing. With 2^32 `phasor(1 / bar)` at 100 bpm
//! could be 48 ms off in an hour. Nor may `freq` be rounded: as an `f32` alone
//! that `1 / bar` is 4 samples late by then (`phasor_takes_what_its_rate_lost`), so
//! a `freq` the compiler can work out comes in two numbers.
//!
//! Registry name: `phasor`. Two ports: `freq: Freq` and, attached by the lowering,
//! what a constant `freq` lost when it was rounded
//! ([`PortKind::Residue`](crate::registry::PortKind::Residue)). Output `[0, 1)`.

use fugue_kernel::Sf;

pub struct Phasor {
    /// 2^64 to the turn. It starts half a step of the output in, so that cutting
    /// it to 24 bits rounds to the nearest, and a turn that ends on a sample ends
    /// there whichever way the increment was rounded.
    phase: u64,
    /// What a sample adds at `freq`, whose bits are kept beside it, `fine` included.
    turn: u64,
    freq: u32,
    /// What it adds for the residue of `freq`, whose bits are kept beside it.
    fine: u64,
    residue: u32,
    /// The sample rate is `s · 2^k` with `s` in `[1, 2)`: this is `2^64 / s`.
    per_sr: u64,
    /// `k + 126`: the exponent of a `freq` that needs no shift.
    unshifted: u32,
}

impl Phasor {
    pub fn new(sr: f32) -> Self {
        let sr = sr.max(1.0).to_bits();
        let s = f32::from_bits((sr & 0x007f_ffff) | 0x3f80_0000);
        Self { phase: 1 << 39, turn: 0, freq: 0, fine: 0, residue: 0, per_sr: (18_446_744_073_709_551_616.0 / f64::from(s)) as u64, unshifted: (sr >> 23) - 1 }
    }

    /// `freq / sr` of a turn, to 2^-64 of one. The bits past the top are whole
    /// turns and fall off, so a `freq` over the sample rate folds. A NaN or
    /// infinite one gives 0 (its exponent shifts everything out): the ramp holds still.
    fn turn(&self, freq: u32) -> u64 {
        let mantissa = u64::from((freq << 8) | 0x8000_0000);
        let exponent = (freq >> 23) & 0xff;
        let product = mantissa * (self.per_sr >> 32) + ((mantissa * (self.per_sr & 0xffff_ffff)) >> 32);
        let turn = if exponent <= self.unshifted {
            product.checked_shr(self.unshifted - exponent)
        } else {
            product.checked_shl(exponent - self.unshifted)
        };
        let turn = turn.unwrap_or(0);
        if freq >> 31 == 0 { turn } else { turn.wrapping_neg() }
    }

    /// Take what `freq` lost when it was rounded.
    #[inline]
    pub(crate) fn refine(&mut self, residue: f32) {
        let residue = residue.to_bits();
        if residue != self.residue {
            let fine = self.turn(residue);
            self.turn = self.turn.wrapping_sub(self.fine).wrapping_add(fine);
            (self.residue, self.fine) = (residue, fine);
        }
    }
}

impl Sf<1, 1> for Phasor {
    #[inline(always)]
    fn step(&mut self, x: [f32; 1]) -> [f32; 1] {
        let freq = x[0].to_bits();
        if freq != self.freq {
            (self.freq, self.turn) = (freq, self.turn(freq).wrapping_add(self.fine));
        }
        self.phase = self.phase.wrapping_add(self.turn);
        // The top 24 bits, which an `f32` holds exactly: the most is 1 - 2^-24.
        [(self.phase >> 40) as u32 as f32 / 16_777_216.0]
    }
}
