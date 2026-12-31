//! Filter stages built on the kernel's primitive bodies.

use fugue_kernel::filters::OnePoleBody;
use fugue_kernel::{Rec, Sf};

use crate::coef::clamp_or;

/// One-pole low-pass with a streamed feedback coefficient.
///
/// `y[n] = (1 − c[n]) · x[n] + c[n] · y[n−1]`
///
/// `Sf<2, 1>`: input + coefficient streamed each sample. Holds the
/// kernel's `Rec<OnePoleBody, 1, 1, 1>` and updates the body's `c`
/// from the streamed input before delegating. Single source of truth
/// for the one-pole math = kernel `OnePoleBody`.
///
/// `c` is clamped to `[0, 1]` (NaN reads as 0): past 1 the pole leaves the
/// unit circle, and below 0 the gain at Nyquist, `(1 − c)/(1 + c)`, grows
/// without bound as `c → −1`.
pub struct OnePoleLp {
    inner: Rec<OnePoleBody, 1, 1, 1>,
}

impl OnePoleLp {
    pub fn new() -> Self {
        Self {
            inner: Rec::new(OnePoleBody { c: 0.0 }),
        }
    }
}

impl Default for OnePoleLp {
    fn default() -> Self {
        Self::new()
    }
}

impl Sf<2, 1> for OnePoleLp {
    #[inline(always)]
    fn step(&mut self, x: [f32; 2]) -> [f32; 1] {
        // Refresh the body's coef from the streamed second input, then run
        // the recursion on the audio input alone.
        self.inner.body_mut().c = clamp_or(x[1], 0.0, 1.0, 0.0);
        Sf::step(&mut self.inner, [x[0]])
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn step_response_converges_to_dc() {
        // c=0.9 ⇒ slow LP. Step input → output → 1.0 in the limit.
        let mut lp: OnePoleLp = OnePoleLp::new();
        let mut last = 0.0_f32;
        for _ in 0..2000 {
            let [y] = lp.step([1.0, 0.9]);
            last = y;
        }
        assert!((last - 1.0).abs() < 1e-3, "step → DC: got {last}");
    }

    #[test]
    fn impulse_decays_geometrically_at_constant_coef() {
        // c=0.5: closed form y[0]=0.5, y[n]=0.5·c^n for n≥0 with one-tap recursion.
        let mut lp: OnePoleLp = OnePoleLp::new();
        let [y0] = lp.step([1.0, 0.5]);
        let [y1] = lp.step([0.0, 0.5]);
        let [y2] = lp.step([0.0, 0.5]);
        assert!((y0 - 0.5).abs() < 1e-6, "y[0]={y0}");
        assert!((y1 - 0.25).abs() < 1e-6, "y[1]={y1}");
        assert!((y2 - 0.125).abs() < 1e-6, "y[2]={y2}");
    }

    #[test]
    fn coef_can_change_per_sample() {
        // Streamed coef. y[0] with c=0 is just (1-0)·1 + 0 = 1. y[1] with
        // c=0.9 is (1-0.9)·0 + 0.9·1 = 0.9.
        let mut lp: OnePoleLp = OnePoleLp::new();
        let [y0] = lp.step([1.0, 0.0]);
        let [y1] = lp.step([0.0, 0.9]);
        assert!((y0 - 1.0).abs() < 1e-6);
        assert!((y1 - 0.9).abs() < 1e-6);
    }
}
