//! The pan law.

use fugue_kernel::math;

use crate::coef::clamp_or;

/// Equal-power pan law: position `p ∈ [-1, 1]` → `(left, right)` channel gains.
/// `θ = (clamp(p, −1, 1) + 1)·π/4`; `L = cos θ`, `R = sin θ`. `p = −1` → (1, 0),
/// `0` → (√½, √½), `+1` → (0, 1); the power sum `L² + R²` is 1 at every position,
/// so panning a mono point source across the field holds perceived loudness.
/// A NaN position pans to the centre.
///
/// The **single source of truth** for the pan curve, consumed by both the
/// compile-time const-fold in `fugue_compiler::lower` (baking the gains into two `Gain`
/// nodes for a literal position) and the runtime route mixer in
/// `fugue_eval::arrangement` (per-block `mix.pan`), so the curve can never drift
/// between the two layers.
#[inline]
pub fn equal_power_pan(p: f32) -> (f32, f32) {
    let theta = (clamp_or(p, -1.0, 1.0, 0.0) + 1.0) * core::f32::consts::FRAC_PI_4;
    (math::cos(theta), math::sin(theta))
}
