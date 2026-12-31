//! Pure math primitives.
//!
//! Each is a stateless 1-port `Sf<1, 1>` wrapping the function of
//! that name in `fugue_kernel::math`.
//!
//! Registry names: `sin`, `cos`, `exp`. One port: `x: Real`. Output is
//! the corresponding transcendental of the input.
//!
//! These are distinct from the oscillator family (`sine`, `phasor`).
//! `sine(freq)` integrates a frequency-driven phase accumulator; `sin(x)`
//! is just `f(x) = sin(x)` — a pure expression.

use fugue_kernel::math;
use fugue_kernel::Sf;

pub struct Sin;
pub struct Cos;
pub struct Exp;

impl Sf<1, 1> for Sin {
    #[inline(always)]
    fn step(&mut self, x: [f32; 1]) -> [f32; 1] {
        [math::sin(x[0])]
    }
}

impl Sf<1, 1> for Cos {
    #[inline(always)]
    fn step(&mut self, x: [f32; 1]) -> [f32; 1] {
        [math::cos(x[0])]
    }
}

impl Sf<1, 1> for Exp {
    #[inline(always)]
    fn step(&mut self, x: [f32; 1]) -> [f32; 1] {
        [math::exp(x[0])]
    }
}
