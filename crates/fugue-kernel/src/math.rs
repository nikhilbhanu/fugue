//! The transcendental functions the audio path uses, the same bits on every target.
//!
//! `f32::sin`, `f32::exp`, `f32::tanh` and the rest call the platform's maths
//! library on native targets (Apple's, glibc's, the MSVC runtime's) and a Rust
//! port of musl's on `wasm32`. They differ in the last bit now and then, and a
//! patch with gain or feedback magnifies that until the browser and the
//! native player no longer render the same samples. Every stage, the engine
//! and the note tables call these instead. `clippy.toml` refuses the std methods
//! in the crates that reach the audio.
//!
//! `sin`, `cos`, `tan`, `tanh`, `exp`, `ln`, `log10` and `pow` are short `f32`
//! formulas: `+ - * /`, comparisons and moves of bits, which IEEE 754 and Rust
//! specify to the last bit. No `mul_add`, no table, no `f64`. They are wrong in the
//! last few bits, by thousands of times less than can be heard: `tests/math.rs`
//! holds each to a limit set by its use: a cutoff within 1 cent, a pitch within
//! 0.1 cent, a decay within 1 % of its time, a gain or a level within 0.05 dB, an
//! oscillator's error 100 dB under it and a shaper's 80 dB. An argument a formula was not made for (past the
//! range a filter, a pitch or a phase has, a subnormal, a negative base) goes to
//! the pure-Rust `libm` crate, and so does every function not in that list.
//! Each formula's coefficients are a fit in `f64` with the smallest largest error over its range.
//!
//! `tan`, `exp` and `ln` are kept out of line. A filter calls them only while its cutoff
//! moves, and inlined they made its step too large to be inlined itself, which cost a
//! patch on a board more of the processor.
//!
//! `sqrt`, `abs`, `floor`, `ceil`, `trunc`, `round`, `%`, `rem_euclid` and
//! `fract` are exactly specified by IEEE 754, so any correct one will do. `core`
//! has only `abs` and `%`; the others the engine uses are at the end, the std
//! method where there is one and `libm`'s where there is not.

use core::f32::consts::{FRAC_1_PI, FRAC_1_SQRT_2, LN_2, LOG2_E, LOG10_2, LOG10_E};

/// Added to a small `f32` and taken off again, it leaves the nearest whole number, which is
/// also in the low bits of the sum.
const ROUND: f32 = 12_582_912.0;

/// `a + b z + c z^2 + …`
macro_rules! poly {
    ($z:expr; $a:expr) => { $a };
    ($z:expr; $a:expr, $($rest:expr),+) => { $a + $z * poly!($z; $($rest),+) };
}

/// `libm`'s answer for an argument that a short formula is not made for.
macro_rules! far {
    ($($name:ident($($x:ident),*) = $e:expr;)*) => {$(
        #[cold]
        #[inline(never)]
        fn $name($($x: f32),*) -> f32 { $e }
    )*};
}
far! {
    far_sin(x) = libm::sinf(x);
    far_cos(x) = libm::cosf(x);
    far_tan(x) = libm::tan(f64::from(x)) as f32;
    far_ln(x) = libm::logf(x);
    far_pow(x, y) = libm::powf(x, y);
}

/// From here out `sin` and `cos` are `libm`'s: [`fold`] is out of bits.
const FOLD_MAX: f32 = 8192.0;

/// `x - k pi`, pi in three parts; the first two times any `k` under [`FOLD_MAX`] are exact.
#[inline(always)]
fn fold(x: f32, k: f32) -> f32 {
    ((x - k * 3.140625) - k * 9.675026e-4) - k * 1.509958e-7
}

/// `sin(r)` for `r` in ±pi/2, its sign flipped by the top bit of `sign`.
#[inline(always)]
fn half_turn(r: f32, sign: u32) -> f32 {
    let z = r * r;
    f32::from_bits((r * z * poly!(z; -0.1666666, 8.333067e-3, -1.980959e-4, 2.6057508e-6) + r).to_bits() ^ sign)
}

/// `sin(x)`, `x` in radians.
#[inline]
pub fn sin(x: f32) -> f32 {
    if !(-FOLD_MAX..=FOLD_MAX).contains(&x) {
        return far_sin(x);
    }
    let t = x * FRAC_1_PI + ROUND;
    half_turn(fold(x, t - ROUND), t.to_bits() << 31)
}

/// `cos(x)`, `x` in radians: the sine, a quarter of a turn on.
#[inline]
pub fn cos(x: f32) -> f32 {
    if !(-FOLD_MAX..=FOLD_MAX).contains(&x) {
        return far_cos(x);
    }
    let t = (x * FRAC_1_PI - 0.5) + ROUND;
    half_turn(fold(x, (t - ROUND) + 0.5), !t.to_bits() << 31)
}

/// Where a filter's cutoff stops, 0.49 pi, and a little.
const TAN_END: f32 = 1.5395;

/// `tan(x)`, `x` in radians.
#[inline(never)]
pub fn tan(x: f32) -> f32 {
    if !(-TAN_END..=TAN_END).contains(&x) {
        return far_tan(x);
    }
    let z = x * x;
    x * poly!(z; 1.0, -0.112006664, 1.1213183e-3) / poly!(z; 1.0, -0.44533977, 0.01623371)
}

/// `tanh(x)`. Held at ±8.3, where the ratio is 1; a NaN stays one.
#[inline]
pub fn tanh(x: f32) -> f32 {
    let x = x.clamp(-8.300037, 8.300037);
    let z = x * x;
    let y = x * poly!(z; 1.0, 0.13379717, 3.494034e-3, 2.0583479e-5, 1.3319076e-8)
        / poly!(z; 1.0, 0.46713033, 0.02587107, 3.2830928e-4, 7.7620217e-7);
    // The ratio rounds to a last bit over 1 at some arguments near its end.
    y.clamp(-1.0, 1.0)
}

/// `e^r` for `r` in ±ln(2)/2: `1 + r + r^2 q(r)`, so near 0 its error is `r^2` of next to
/// nothing. A smoother's pole is `exp(-1 / samples)`, and what a decay hangs on is how
/// far that is from 1.
#[inline(always)]
fn exp_near(r: f32) -> f32 {
    r * r * poly!(r; 0.4999923, 0.16667114, 0.041890115, 8.312525e-3) + r + 1.0
}

/// `e^x`. Under -86.6, where it is less than 2.5e-38, it is 0.
#[inline(never)]
pub fn exp(x: f32) -> f32 {
    if x < -86.6 {
        return 0.0;
    }
    if x > 88.72284 {
        return f32::INFINITY;
    }
    let t = x * LOG2_E + ROUND;
    let k = t - ROUND;
    // ln(2) in two parts, the first times any `k` here exact.
    let r = (x - k * 0.6933594) + k * 2.1219444e-4;
    // Half of 2^k, then twice it: 2^128 is no `f32`. A NaN falls through to here.
    exp_near(r) * f32::from_bits(t.to_bits().wrapping_add(126) << 23) * 2.0
}

/// Whether [`split`] can take `x`: above 0, not a subnormal, finite, a number.
#[inline(always)]
fn is_normal_positive(x: f32) -> bool {
    (f32::MIN_POSITIVE..=f32::MAX).contains(&x)
}

/// `(e, f)` with `x = 2^e (1 + f)` and `1 + f` in [sqrt(1/2), sqrt(2)).
#[inline(always)]
fn split(x: f32) -> (f32, f32) {
    let e = (x.to_bits().wrapping_sub(FRAC_1_SQRT_2.to_bits()) as i32) >> 23;
    (e as f32, f32::from_bits(x.to_bits().wrapping_sub((e as u32) << 23)) - 1.0)
}

/// `ln(1 + f)` for the `f` of [`split`], without a divide. The terms go in pairs, so that a
/// processor need not wait for each before it starts the next.
#[inline(always)]
fn ln_near(f: f32) -> f32 {
    let g = f * f;
    f + g * poly!(g; -0.50000286 + 0.3333509 * f, -0.24973385 + 0.19893996 * f, -0.17201559 + 0.16278991 * f, -0.10347994)
}

/// Natural logarithm.
#[inline(never)]
pub fn ln(x: f32) -> f32 {
    if !is_normal_positive(x) {
        return far_ln(x);
    }
    let (e, f) = split(x);
    e * LN_2 + ln_near(f)
}

/// Base-10 logarithm: a level in decibels, for which two terms fewer than [`ln_near`]'s do.
#[inline]
pub fn log10(x: f32) -> f32 {
    if !is_normal_positive(x) {
        return far_ln(x) * LOG10_E;
    }
    let (e, f) = split(x);
    let g = f * f;
    let l = f + g * poly!(g; -0.499931 + 0.3326732 * f, -0.25340593 + 0.22021429 * f, -0.14590445);
    e * LOG10_2 + l * LOG10_E
}

/// `x^y`. A whole power of 2 is exact, so an octave is one.
#[inline]
pub fn pow(x: f32, y: f32) -> f32 {
    if !is_normal_positive(x) {
        return far_pow(x, y);
    }
    let (e, f) = split(x);
    let (whole, part) = (y * e, y * (ln_near(f) * LOG2_E));
    let n = whole + part;
    if !(-126.0..=126.0).contains(&n) {
        return far_pow(x, y);
    }
    let t = n + ROUND;
    let r = ((whole - (t - ROUND)) + part) * LN_2;
    exp_near(r) * f32::from_bits(t.to_bits().wrapping_add(127) << 23)
}

/// `acos(x)`, in radians.
#[inline]
pub fn acos(x: f32) -> f32 {
    libm::acosf(x)
}

/// Base-2 logarithm.
#[inline]
pub fn log2(x: f32) -> f32 {
    libm::log2f(x)
}

/// `x^y` in `f64`.
#[inline]
pub fn pow64(x: f64, y: f64) -> f64 {
    libm::pow(x, y)
}

/// Base-2 logarithm in `f64`.
#[inline]
pub fn log2_64(x: f64) -> f64 {
    libm::log2(x)
}

/// Base-10 logarithm in `f64`.
#[inline]
pub fn log10_64(x: f64) -> f64 {
    libm::log10(x)
}

macro_rules! exact {
    ($($(#[$doc:meta])* $name:ident($t:ty) = $method:ident, $libm:ident;)*) => {$(
        $(#[$doc])*
        #[inline]
        pub fn $name(x: $t) -> $t {
            #[cfg(feature = "std")]
            return x.$method();
            #[cfg(not(feature = "std"))]
            return libm::$libm(x);
        }
    )*};
}

exact! {
    /// The whole number at or below `x`.
    floor(f32) = floor, floorf;
    /// The whole number at or below `x`, in `f64`.
    floor64(f64) = floor, floor;
    /// The nearest whole number, halves away from zero.
    round(f32) = round, roundf;
    /// The nearest whole number, halves away from zero, in `f64`.
    round64(f64) = round, round;
    /// Square root.
    sqrt(f32) = sqrt, sqrtf;
    /// Square root in `f64`.
    sqrt64(f64) = sqrt, sqrt;
}
