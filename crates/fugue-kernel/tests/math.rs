//! The short formulas of `fugue_kernel::math` against `libm`'s `f64` functions, in the terms of each use the
//! engine makes of them, and at the arguments where a formula could go wrong. Each limit is a
//! fraction of the smallest change heard in that use, and was set before any formula was measured. A
//! resonance's peak, harmonics and aliasing take a filter or a spectrum to measure, and are not tested here.

use core::f32::consts::{FRAC_PI_2, PI};
use core::f64::consts::{LN_10, TAU};
use fugue_kernel::math;

const SR: f32 = 48_000.0;
const INF: f32 = f32::INFINITY;
const NAN: f32 = f32::NAN;
/// The smallest number there is, a subnormal.
const TINY: f32 = f32::from_bits(1);

/// A sweep's worst error against its limit, and against `now`: what it measured when the formula was
/// adopted, rounded up. The limits are hundreds of times wider, too wide to see a slip in the last
/// digits of a coefficient.
#[track_caller]
fn within(what: &str, errors: impl Iterator<Item = f64>, now: f64, limit: f64) {
    let (mut worst, mut n) = (0.0_f64, 0);
    for e in errors {
        assert!(!e.is_nan(), "{what}: an error that is no number");
        (worst, n) = (worst.max(e.abs()), n + 1);
    }
    println!("{what}: {worst:.3e} at worst of {n} (limit {limit:e})");
    assert!(n > 10_000, "{what}: only {n} arguments");
    assert!(worst <= limit, "{what}: {worst:e} is over the limit, {limit:e}");
    assert!(worst <= now, "{what}: {worst:e}, and it was under {now:e}");
}

/// Every 97th `f32` from `lo` to `hi`, both above 0.
fn floats(lo: f32, hi: f32) -> impl Iterator<Item = f32> {
    (lo.to_bits()..=hi.to_bits()).step_by(97).map(f32::from_bits)
}

/// Both signs of [`floats`].
fn either(lo: f32, hi: f32) -> impl Iterator<Item = f32> {
    floats(lo, hi).flat_map(|x| [x, -x])
}

fn cents(ratio: f64) -> f64 {
    1200.0 * libm::log2(ratio)
}

fn decibels(ratio: f64) -> f64 {
    20.0 * libm::log10(ratio)
}

#[test]
fn a_cutoff_is_in_tune() {
    let angle = |hz: f32| PI * hz / SR;
    let off = |x| cents(libm::atan(math::tan(x).into()) / f64::from(x));
    within("tan, 20 Hz to 20 kHz, cents", floats(angle(20.0), angle(20_000.0)).map(off), 3e-4, 1.0);
}

#[test]
fn a_pitch_is_in_tune() {
    let octaves = |x| cents(math::pow(2.0, x).into()) - 1200.0 * f64::from(x);
    within("pow(2, x), five octaves each way, cents", either(1e-4, 5.0).map(octaves), 3.1e-4, 0.1);
    let e = |x| cents(f64::from(math::exp(x)) / libm::exp(x.into()));
    within("exp, five octaves each way, cents", either(1e-4, 3.4657).map(e), 3e-4, 0.1);
}

/// `exp(-1 / samples)`: how far off the time is, beyond what rounding the exact pole to `f32` costs already.
#[test]
fn a_decay_takes_its_time() {
    let off = |n: f32| {
        let x = -1.0 / n;
        let off = |pole: f32| 100.0 * (f64::from(x) / libm::log(pole.into()) - 1.0).abs();
        (off(math::exp(x)) - off(libm::exp(x.into()) as f32)).max(0.0)
    };
    within("exp(-1 / samples), 0.1 ms to 10 s, %", floats(1e-4 * SR, 10.0 * SR).map(off), 0.019, 1.0);
}

#[test]
fn a_gain_and_a_level_are_right() {
    // -60 to 24 dB, and as much for `exp`.
    let gain = |x| decibels(math::pow(10.0, x).into()) - 20.0 * f64::from(x);
    within("pow(10, x), dB", either(1e-4, 3.0).filter(|&x| x <= 1.2).map(gain), 4.6e-6, 0.05);
    let e = |x| decibels(f64::from(math::exp(x)) / libm::exp(x.into()));
    within("exp, dB", either(1e-4, 6.9).filter(|&x| x <= 2.8).map(e), 1.6e-6, 0.05);
    // `pow` where a patch may use it: any base, any whole range of an `f32`.
    let pairs = floats(1e-6, 1e6).zip(either(1e-3, 6.0));
    let any = |(b, x): (f32, f32)| decibels(f64::from(math::pow(b, x)) / libm::pow(b.into(), x.into()));
    within("pow(b, x), b from 1e-6 to 1e6, x to 6 each way, dB", pairs.map(any), 9.8e-6, 0.05);
    let normal = || floats(f32::MIN_POSITIVE, f32::MAX);
    within("log10 of every normal number, dB", normal().map(|x| 20.0 * f64::from(math::log10(x)) - decibels(x.into())), 1.4e-4, 0.05);
    within("ln of every normal number, dB", normal().map(|x| 20.0 / LN_10 * f64::from(math::ln(x)) - decibels(x.into())), 6.9e-5, 0.05);
    for (name, f, exact) in WAVES {
        let heard = floats(1e-3, FRAC_PI_2).filter(|&x| exact(x.into()) > 1e-3);
        within(&format!("{name} as a pan, down to -60 dB, dB"), heard.map(|x| decibels(f64::from(f(x)) / exact(x.into()))), 1.1e-6, 0.05);
    }
}

type One = fn(f32) -> f32;
type Wave = (&'static str, One, fn(f64) -> f64);
const WAVES: [Wave; 2] = [("sin", math::sin, libm::sin), ("cos", math::cos, libm::cos)];

/// How far under a sound of 997 Hz the error of `f` is, in dB. `drive` 0 is an oscillator, whose argument is a phase.
fn added((name, f, exact): Wave, drive: f64) -> f64 {
    let (mut error, mut sound) = (0.0, 0.0);
    for n in 0..48_000 {
        let at = TAU * f64::from(n * 997 % 48_000) / 48_000.0;
        let x = if drive == 0.0 { at as f32 } else { (drive * libm::sin(at)) as f32 };
        let (y, want) = (f64::from(f(x)), exact(x.into()));
        (error, sound) = (error + (y - want) * (y - want), sound + want * want);
    }
    let db = decibels(libm::sqrt(error / sound));
    println!("{name}, drive {drive}: adds {db:.1} dB");
    db
}

#[test]
fn an_oscillator_and_a_shaper_stay_clean() {
    for wave in WAVES {
        assert!(added(wave, 0.0) <= -100.0, "{} as an oscillator", wave.0);
    }
    for drive in [0.5, 1.0, 2.0, 5.0, 10.0, 30.0, 100.0] {
        assert!(added(("tanh", math::tanh, libm::tanh), drive) <= -80.0, "tanh at a drive of {drive}");
        assert!(drive > 10.0 || added(WAVES[0], drive) <= -80.0, "sin at a drive of {drive}");
    }
}

#[test]
fn tanh_is_odd_and_never_over_1_and_does_not_fold_back() {
    let (mut most, mut fall) = (0.0_f32, 0.0_f32);
    for x in floats(TINY, f32::MAX) {
        let y = math::tanh(x);
        assert_eq!(math::tanh(-x).to_bits(), (-y).to_bits(), "tanh({x}) is not odd");
        assert!(y <= 1.0, "tanh({x}) = {y}");
        fall = fall.max(most - y);
        most = most.max(y);
    }
    println!("tanh falls by {fall:e} at most");
    assert!(fall <= 1e-6, "tanh falls by {fall:e} as its argument grows");
    assert_eq!(most, 1.0);
}

/// Where the formulas could go wrong, and `libm` with them: zeros, the smallest and largest numbers, the ends of
/// each fitted range and one step past them, whole turns, the pole of `tan`.
const EDGES: [f32; 44] = [
    0.0, TINY, 1e-39, f32::MIN_POSITIVE, 1e-30, 1e-7, 0.5, core::f32::consts::FRAC_1_SQRT_2, 0.99999994, 1.0, 1.0000001,
    core::f32::consts::SQRT_2, 2.0, 3.0, 10.0, 1.5393804, 1.5395, 1.5395001, 1.5707961, FRAC_PI_2, PI, 4.712389, core::f32::consts::TAU,
    8.300037, 8.300038, 86.59999, 86.6, 86.60001, 88.72283, 88.72284, 88.72285, 103.97, 104.0, 125.99999, 126.0, 126.00001, 127.0, 128.0, 8192.0,
    8192.001, 1e10, 1e30, f32::MAX, INF,
];

fn kind(y: f32) -> &'static str {
    match y {
        _ if y.is_nan() => "NaN",
        INF => "infinite",
        f32::NEG_INFINITY => "minus infinite",
        _ => "finite",
    }
}

/// NaN for NaN, infinite for infinite, a number for a number: what `libm` says, at every edge and on a sweep of all
/// `f32`s, and no panic (a debug build checks the arithmetic).
#[test]
fn every_argument_has_the_kind_of_answer_that_libm_gives() {
    let all = || EDGES.into_iter().chain([NAN]).chain((0..=INF.to_bits()).step_by(9973).map(f32::from_bits)).flat_map(|x| [x, -x]);
    let ones: [(&str, One, One); 7] = [
        ("sin", math::sin, libm::sinf),
        ("cos", math::cos, libm::cosf),
        ("tan", math::tan, |x| libm::tan(x.into()) as f32),
        ("tanh", math::tanh, libm::tanhf),
        ("exp", math::exp, libm::expf),
        ("ln", math::ln, libm::logf),
        ("log10", math::log10, libm::log10f),
    ];
    for (name, short, exact) in ones {
        for x in all() {
            assert_eq!(kind(short(x)), kind(exact(x)), "{name}({x:e}) = {}, and libm's {}", short(x), exact(x));
        }
    }
    let some = || all().step_by(977).chain(EDGES).chain([NAN]).flat_map(|x| [x, -x]);
    for x in some() {
        for y in some() {
            let (short, exact) = (math::pow(x, y), libm::powf(x, y));
            assert_eq!(kind(short), kind(exact), "pow({x:e}, {y:e}) = {short}, and libm's {exact}");
        }
    }
}

/// The answers that a patch or a stage counts on being whole, and the two places where they are not `libm`'s.
#[test]
fn the_plain_answers_are_exact() {
    let same = |what: &str, y: f32, want: f32| assert_eq!(y.to_bits(), want.to_bits(), "{what} = {y:e}, not {want:e}");
    for zero in [0.0, -0.0] {
        same("tan(±0)", math::tan(zero), zero);
        same("tanh(±0)", math::tanh(zero), zero);
        same("cos(±0)", math::cos(zero), 1.0);
        same("exp(±0)", math::exp(zero), 1.0);
        same("ln(±0)", math::ln(zero), -INF);
        same("log10(±0)", math::log10(zero), -INF);
        // Not `libm`'s: it keeps the sign of the zero.
        same("sin(±0)", math::sin(zero), 0.0);
    }
    same("ln(1)", math::ln(1.0), 0.0);
    same("log10(1)", math::log10(1.0), 0.0);
    same("tanh(∞)", math::tanh(INF), 1.0);
    same("tanh(-∞)", math::tanh(-INF), -1.0);
    same("exp(∞)", math::exp(INF), INF);
    same("exp(-∞)", math::exp(-INF), 0.0);
    same("exp just over its top", math::exp(88.72285), INF);
    // Not `libm`'s: its goes on down to 1e-45, at -103.97.
    same("exp(-86.60001)", math::exp(-86.60001), 0.0);
    assert!(math::exp(-86.6) > 2e-38);
    for x in EDGES.into_iter().chain([NAN]).flat_map(|x| [x, -x]) {
        same("pow(x, 0)", math::pow(x, 0.0), 1.0);
        same("pow(x, -0)", math::pow(x, -0.0), 1.0);
        same("pow(1, x)", math::pow(1.0, x), 1.0);
        // A negative base is `libm`'s: a whole exponent has an answer, another has none.
        for y in [-3.0, -0.5, 0.5, 2.0, 3.0] {
            let (short, exact) = (math::pow(-x.abs(), y), libm::powf(-x.abs(), y));
            assert!(short.to_bits() == exact.to_bits() || (short.is_nan() && exact.is_nan()), "pow({}, {y}) = {short}, and libm's {exact}", -x.abs());
        }
    }
    same("pow(-2, 3)", math::pow(-2.0, 3.0), -8.0);
    assert!(math::pow(-2.0, 0.5).is_nan() && math::ln(-1.0).is_nan() && math::log10(-1.0).is_nan());
    for octave in -149..=127_i16 {
        same("pow(2, a whole number)", math::pow(2.0, octave.into()), libm::exp2(octave.into()) as f32);
    }
}

/// The formulas are arithmetic that IEEE 754 fixes to the last bit, so these bits are the same on every machine.
#[test]
fn the_bits_are_these() {
    let mut hash = 0xcbf2_9ce4_8422_2325_u64;
    for x in (0..=u32::MAX).step_by(99_991).map(f32::from_bits) {
        for y in [math::sin(x), math::cos(x), math::tan(x), math::tanh(x), math::exp(x), math::ln(x), math::log10(x), math::pow(2.0, x), math::pow(x, 0.3), math::pow(x, -2.5)] {
            let bits = if y.is_nan() { NAN.to_bits() } else { y.to_bits() };
            hash = (hash ^ u64::from(bits)).wrapping_mul(0x100_0000_01b3);
        }
    }
    assert_eq!(hash, 0x353e_7327_f2de_a31d, "{hash:#x}");
}
