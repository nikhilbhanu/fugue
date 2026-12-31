//! Small helpers shared by several stage bodies: the one-pole coefficient
//! cache of `ar` and `adsr`, the oscillators' phase
//! increment, a NaN-safe clamp for parameters, and the effects' LFO.

use fugue_kernel::math;

/// Per-sample phase increment `freq / sr` for the phase-accumulator
/// oscillators (`saw`, `saw_naive`, `square`, `pulse`, `tri`, `sine`).
///
/// Inside `[-0.5, 0.5]` cycles per sample (|freq| up to Nyquist) the
/// increment is returned untouched. Past Nyquist it is folded to the alias it would sound as
/// anyway, `inc − round(inc)`, which keeps the accumulator's one-step wrap
/// valid. A NaN or infinite frequency gives 0 (the oscillator holds still)
/// instead of poisoning the phase for good.
#[inline]
pub(crate) fn phase_inc(freq: f32, sr: f32) -> f32 {
    let inc = freq / sr;
    if inc.abs() <= 0.5 {
        inc
    } else if inc.is_finite() {
        inc - math::floor(inc + 0.5)
    } else {
        0.0
    }
}

/// `phase + inc` back in `[0, 1)`, for an `inc` from [`phase_inc`].
#[inline(always)]
pub(crate) fn next_phase(phase: f32, inc: f32) -> f32 {
    let phase = phase + inc;
    if phase >= 1.0 {
        phase - 1.0
    } else if phase < 0.0 {
        // A sum just under 0 rounds up to 1.0, a whole turn.
        if phase + 1.0 < 1.0 { phase + 1.0 } else { 0.0 }
    } else {
        phase
    }
}

/// `ln(100) ≈ 4.6052`. Turns "time-to-99%" (the attack and release semantics
/// audio engineers expect) into a one-pole's time constant `τ` (its
/// time-to-63%): `t_99 = -τ · ln(0.01) = τ · ln(100)`, so `τ = t_99 / ln(100)`.
pub(crate) const LN_100: f32 = core::f32::consts::LN_10 * 2.0;

/// Caches a one-pole smoothing coefficient `coef = exp(-1/(τ·sr))`,
/// recomputing only when one of its inputs (`τ` or `sr`) changes.
///
/// The envelope stages (`ar` and `adsr`) would recompute this `exp()`
/// **every sample**. For a fixed time-constant — the common case: a voice with a constant attack/release
/// — that work is redundant. The
/// coefficient is a pure function of `(τ, sr)`, so memoizing on that exact
/// pair lets us reuse the last value.
///
/// The cache keys on **both** inputs, so it is correct regardless of how the
/// caller varies them: recomputed on any change, reused on exact equality
/// ⇒ output is bit-identical. A `NaN` sentinel forces the first compute
/// (and a `NaN` input simply never caches).
#[derive(Clone, Copy)]
pub(crate) struct OnePoleCoef {
    last_tau: f32,
    last_sr: f32,
    coef: f32,
}

impl OnePoleCoef {
    #[inline]
    pub(crate) fn new() -> Self {
        Self {
            last_tau: f32::NAN,
            last_sr: f32::NAN,
            coef: 0.0,
        }
    }

    /// One-pole coefficient `exp(-1/(τ·sr))`, recomputed only when `τ` or
    /// `sr` moves.
    #[inline]
    pub(crate) fn get(&mut self, tau: f32, sr: f32) -> f32 {
        if tau != self.last_tau || sr != self.last_sr {
            self.coef = math::exp(-1.0_f32 / (tau * sr));
            self.last_tau = tau;
            self.last_sr = sr;
        }
        self.coef
    }
}

/// `v.clamp(lo, hi)`, except that a NaN `v` gives `nan` instead of passing
/// through. For parameters: a NaN cutoff, depth or feedback must not reach a
/// coefficient or a recursion, where it would stay for good.
#[inline(always)]
pub(crate) fn clamp_or(v: f32, lo: f32, hi: f32, nan: f32) -> f32 {
    if v.is_nan() { nan } else { v.clamp(lo, hi) }
}

/// The LFO of the stages that take an auto-attached `SampleClock` port
/// (`tremolo`, `vibrato`, `chorus`, `flanger`, `phaser`, `delay_mod`): a sine
/// whose phase goes on from where it is when `rate` turns.
///
/// The phase is `from + rate·n/sr`, `n` samples after the rate last changed. While
/// the rate holds there is no sum to drift: it is Faust's `sin(2π·rate·n/sr)` in
/// `f64`, however long it runs (in `f32` a vibrato's noise floor rose 17 dB over
/// six minutes at 44.1 kHz). While it moves, each sample adds one rounding of a
/// phase under 1, 2e-8 of a cycle in an hour at worst.
///
/// The clock, the engine's sample counter, is read once, on the first sample: a
/// stage that an edit adds mid-song starts where it would be had it always been
/// there. A NaN or infinite rate holds the LFO where it is.
#[derive(Clone, Copy)]
pub(crate) struct Lfo {
    /// NaN until the first sample.
    rate: f32,
    from: f64,
    n: f64,
}

impl Lfo {
    pub(crate) fn new() -> Self {
        Self { rate: f32::NAN, from: 0.0, n: 0.0 }
    }

    /// In cycles, `[0, 1)`.
    #[inline]
    fn phase(&self, sr: f32) -> f64 {
        let cycles = self.from + self.rate as f64 * self.n / sr as f64;
        cycles - math::floor64(cycles)
    }

    /// The LFO value for this sample; call once per sample.
    #[inline]
    pub(crate) fn sin(&mut self, rate: f32, clock: f32, sr: f32) -> f32 {
        let rate = if rate.is_finite() { rate } else { 0.0 };
        if self.rate.is_nan() {
            self.n = clock as f64;
        } else if rate == self.rate {
            self.n += 1.0;
        } else {
            (self.from, self.n) = (self.phase(sr), 1.0);
        }
        self.rate = rate;
        math::sin((core::f64::consts::TAU * self.phase(sr)) as f32)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// A step back from 0 too small for an `f32` to tell from a whole turn.
    #[test]
    fn next_phase_never_reads_one() {
        for inc in [-f32::EPSILON / 4.0, -1e-9, -f32::MIN_POSITIVE] {
            let phase = next_phase(0.0, inc);
            assert!((0.0..1.0).contains(&phase), "a step of {inc} from 0 gave {phase}");
        }
    }
}
