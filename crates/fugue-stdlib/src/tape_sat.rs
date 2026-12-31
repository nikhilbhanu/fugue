//! `tape_sat(in, drive, bias)` — asymmetric tape-style saturation.
//!
//! `y = tanh(drive · x + bias) - tanh(bias)`. Subtracting `tanh(bias)`
//! removes the DC offset that `bias` would otherwise introduce, so the
//! stage's gain at DC stays zero when the input is zero — matching the
//! analog tape model where bias only shapes the curve, not the rest
//! state. `drive = 1.0`, `bias = 0.0` recovers a symmetric `tanh`.
//! `drive` and `bias` are held finite (a NaN reads as 0), so an infinite
//! one cannot make a NaN from a finite input.

use fugue_kernel::math;
use fugue_kernel::Sf;

use crate::coef::clamp_or;

pub struct TapeSat;

impl Sf<3, 1> for TapeSat {
    #[inline(always)]
    fn step(&mut self, x: [f32; 3]) -> [f32; 1] {
        let drive = clamp_or(x[1], -f32::MAX, f32::MAX, 0.0);
        let bias = clamp_or(x[2], -f32::MAX, f32::MAX, 0.0);
        [math::tanh(drive * x[0] + bias) - math::tanh(bias)]
    }
}
