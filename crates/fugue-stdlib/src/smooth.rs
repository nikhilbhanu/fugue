//! `smooth(in, time)` — one-pole exponential smoother.
//!
//! Drops a one-pole IIR onto an arbitrary signal so callers can smooth
//! a stepwise param signal (or hand-build a control-rate envelope)
//! without ditching the audio-rate sample loop. It is the smoother of a
//! knob ([`SmoothedParam`]), with a `time` that may move: the
//! time-to-99% of a unit step in seconds, as `Ar` / `Adsr` / `EnvFollow`
//! also count.

use fugue_kernel::{Sf, smooth::SmoothedParam};

pub struct Smooth {
    sp: SmoothedParam,
    sr: f32,
    /// The `time` that `sp` was last prepared for.
    time: f32,
}

impl Smooth {
    pub fn new(sr: f32) -> Self {
        Self { sp: SmoothedParam::new(0.0), sr: sr.max(1.0), time: 0.0 }
    }
}

impl Sf<2, 1> for Smooth {
    #[inline(always)]
    fn step(&mut self, [target, time]: [f32; 2]) -> [f32; 1] {
        if time != self.time {
            self.sp.prepare(time, self.sr);
            self.time = time;
        }
        self.sp.set_target(target);
        [self.sp.tick()]
    }
}
