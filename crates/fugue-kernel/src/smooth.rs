//! Parameter smoothing — a one-pole low-pass on the target value, ticked once
//! per audio sample.
//!
//! Set `target` from outside (host UI, MIDI, automation); the smoother
//! exponentially approaches it sample-by-sample. Its time is the time to
//! arrive: that long after a step the value has gone 99% of the way (pinned by
//! `tests/smooth.rs`). It is the one meaning of `smooth(t)`: a knob's
//! `param … |> smooth(t)` and the stage on a wire are both this.

use crate::math;

/// Time constants to 99% of a step: a one-pole is `1 - exp(-t/τ)` of the way after `t`.
const LN_100: f32 = core::f32::consts::LN_10 * 2.0;

/// One-pole exponential smoother. `tick` advances by one sample.
pub struct SmoothedParam {
    /// External target value. Set by the host via `set_target`.
    target: f32,
    /// Internal smoothed state. Approaches `target` exponentially.
    current: f32,
    /// `exp(-ln 100 / (time · sr))`, by `prepare`. Defaults to
    /// `0.0` (no smoothing — `current` snaps to `target` at the next tick).
    coef: f32,
}

impl SmoothedParam {
    /// New smoother with both `target` and `current` set to the initial value.
    /// Coefficient defaults to `0` so that until `prepare` is called the
    /// smoother passes targets through unchanged on the next tick.
    #[inline(always)]
    pub fn new(initial: f32) -> Self {
        Self {
            target: initial,
            current: initial,
            coef: 0.0, // exp(-∞) ⇒ 0; tick passes target straight through
        }
    }

    /// Arrive in `time` seconds: 99% of a step is done that long after it, at `sr` Hz.
    ///
    /// A time that is zero, negative or NaN gives `coef = 0` (instant
    /// follow): a negative one would put the coefficient above 1 and the
    /// smoother would run away.
    #[inline(always)]
    pub fn prepare(&mut self, time: f32, sr: f32) {
        let tau_samples = time / LN_100 * sr;
        self.coef = if tau_samples > 0.0 { math::exp(-1.0 / tau_samples) } else { 0.0 };
    }

    /// Set the target value. The smoother will approach it on subsequent ticks.
    #[inline(always)]
    pub fn set_target(&mut self, v: f32) {
        self.target = v;
    }

    /// Snap both `target` and `current` to `v`. The smoother behaves as
    /// if it had been smoothing toward `v` forever — no audible glide on
    /// the next tick. Used by hot-swap to carry slider state across an
    /// engine rebuild *without* re-introducing the smoother's default-
    /// to-user sweep on every keystroke.
    #[inline(always)]
    pub fn snap(&mut self, v: f32) {
        self.target = v;
        self.current = v;
    }

    /// The most recent target value (what `set_target` last wrote). Reads
    /// the value, not the smoothed current — used by hot-swap to carry
    /// user-set params across an engine rebuild.
    #[inline(always)]
    pub fn target(&self) -> f32 {
        self.target
    }

    /// The smoothed value: what the last `tick` returned.
    #[inline(always)]
    pub fn current(&self) -> f32 {
        self.current
    }

    /// Advance one sample and return the new current value.
    ///
    /// Update rule: `current ← coef · current + (1 − coef) · target`.
    ///
    /// At `coef = 0`: `current = target` (instant; default until `prepare`).
    /// At `coef → 1`: very slow follow (sluggish but smooth).
    #[inline(always)]
    pub fn tick(&mut self) -> f32 {
        let one = 1.0_f32;
        self.current = self.coef * self.current + (one - self.coef) * self.target;
        self.current
    }
}
