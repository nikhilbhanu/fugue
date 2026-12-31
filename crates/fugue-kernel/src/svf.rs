//! State-variable filter (Zavalishin / Simper "TPT" form), built on the kernel.
//!
//! The two-integrator feedback is lifted into `Rec` (the trace operator `Tr^X`
//! with X=2), so the recursion is type-guarded. The body remains a hand-rolled
//! `RecBody<2, 1, 3>` because the dense data-flow DAG (3-way fan-out on
//! `ic1`/`ic2`, 2-way on `x`, multiple consumers of `v1`/`v2`/`v3`) doesn't
//! benefit from a categorical wiring layer — production composition lives in
//! `fugue-module::Patch` instead.
//!
//! References:
//!   V. Zavalishin, *The Art of VA Filter Design*, 2012/2018.
//!   A. Simper, "Linear Trapezoidal State Variable Filter SVF in state increment
//!   form for direct form discrete time implementation," Cytomic, 2014.

use crate::math;
use crate::{Rec, RecBody, Sf};

/// Floor on `q`: at `q = 0` the coefficient computation divides by zero.
/// 0.5 is critical damping (no resonant peak).
const Q_MIN: f32 = 0.5;

/// Maximum `fc` as a fraction of `fs`. Above this the bilinear pre-warp
/// `tan(π · fc / fs)` blows up. 0.49 leaves a safety margin below 0.5
/// (Nyquist) so user-driven sweeps to "20 kHz" at 44.1 kHz don't NaN.
pub const FC_NYQUIST_FRACTION: f32 = 0.49;

/// A cutoff in `[0, FC_NYQUIST_FRACTION · fs]`; NaN reads as 0.
#[inline(always)]
pub fn under_nyquist(fc: f32, fs: f32) -> f32 {
    let fc_max = FC_NYQUIST_FRACTION * fs;
    if fc > fc_max {
        fc_max
    } else if fc >= 0.0 {
        fc
    } else {
        0.0
    }
}

/// The body of the SVF recursion: takes `(z = [ic1eq, ic2eq], x = [input])` and
/// returns `(z' = [ic1eq', ic2eq'], y = [lp, bp, hp])`. No state is owned here —
/// the unit-delay feedback is owned by the enclosing `Rec`.
struct SvfBody {
    a1: f32,
    a2: f32,
    a3: f32,
    k: f32,
}

impl SvfBody {
    fn new(fc: f32, q: f32, fs: f32) -> Self {
        // Clamp inputs to numerically safe ranges. Without these the host can
        // make `Svf` emit NaN by sweeping a slider through `q = 0` (1/q
        // diverges) or `fc → fs/2` (tan(π/2) diverges). NaN takes the
        // lower bound.
        let q_safe = if q >= Q_MIN { q } else { Q_MIN };
        let fc_safe = under_nyquist(fc, fs);

        // Pre-warped cutoff: g = tan(π · fc / fs).
        let pi = core::f32::consts::PI;
        let g = math::tan(pi * fc_safe / fs);
        let k = 1.0 / q_safe;
        let a1 = 1.0 / (1.0 + g * (g + k));
        let a2 = g * a1;
        let a3 = g * a2;
        Self { a1, a2, a3, k }
    }
}

impl RecBody<2, 1, 3> for SvfBody {
    #[inline(always)]
    fn body(&mut self, z: [f32; 2], x: [f32; 1]) -> ([f32; 2], [f32; 3]) {
        let ic1 = z[0];
        let ic2 = z[1];
        let xv = x[0];
        let v3 = xv - ic2;
        let v1 = self.a1 * ic1 + self.a2 * v3;
        let v2 = ic2 + self.a2 * ic1 + self.a3 * v3;
        let two = 2.0_f32;
        let next_ic1 = two * v1 - ic1;
        let next_ic2 = two * v2 - ic2;
        let lp = v2;
        let bp = v1;
        let hp = xv - self.k * v1 - v2;
        ([next_ic1, next_ic2], [lp, bp, hp])
    }
}

/// State-variable filter, exposed as `Sf<1, 3>` (in: audio; out: lp, bp, hp).
///
/// Internally: `Rec<SvfBody, X=2, IN=1, OUT=3>` — the kernel's trace operator
/// with two feedback wires (the integrator equivalent-circuit registers).
pub struct Svf {
    inner: Rec<SvfBody, 2, 1, 3>,
}

impl Svf {
    pub fn new(fc: f32, q: f32, fs: f32) -> Self {
        Self {
            inner: Rec::new(SvfBody::new(fc, q, fs)),
        }
    }

    pub fn set_params(&mut self, fc: f32, q: f32, fs: f32) {
        *self.inner.body_mut() = SvfBody::new(fc, q, fs);
    }
}

impl Sf<1, 3> for Svf {
    #[inline(always)]
    fn step(&mut self, x: [f32; 1]) -> [f32; 3] {
        self.inner.step(x)
    }
}
