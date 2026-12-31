//! The `tanh` waveshaper.

use fugue_kernel::math;
use fugue_kernel::Sf;

use crate::coef::clamp_or;

/// `tanh`-based soft saturator: `y = tanh(drive · x)`.
/// At low `drive` the output is nearly linear; as `drive` rises the soft
/// clipping increases. Output is bounded in `[−1, 1]` regardless of input.
/// `drive` is held finite (a NaN reads as 0), so an infinite one cannot make
/// a NaN from a finite input.
///
/// Not oversampled: a rich input aliases the harmonics it generates above
/// Nyquist.
///
/// Stateless.
pub struct TanhDrive;

impl Sf<2, 1> for TanhDrive {
    #[inline(always)]
    fn step(&mut self, x: [f32; 2]) -> [f32; 1] {
        let drive = clamp_or(x[1], -f32::MAX, f32::MAX, 0.0);
        [math::tanh(drive * x[0])]
    }
}
