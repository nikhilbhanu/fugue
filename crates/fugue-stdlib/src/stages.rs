//! The full stdlib stage table.
//!
//! Each line of the [`declare_stages!`](crate::declare_stages) invocation below
//! is a [`crate::registry::StageMeta`] row; [`crate::declare`] has the macro.

use crate::declare_stages;
use crate::stage::{BandPass, HighPass, LadderStage, LowPass};
use crate::{
    Adsr, AllpassFc, Ar, BinauralEar, DcBlock, Fdn8, ModulatedDelay, NoiseWhite, OnePoleLp,
    Sine, PinkNoise, SawBlep, SawNaive, SquareBlep, TanhDrive,
    Scan, Tape, ThiranDelay,
};
use fugue_kernel::{Allpass1, DelayFb, DelayFractional};

/// The longest ring, in samples, of the `delay` family (`delay`, `delay_fb`,
/// `allpass_1`, `delay_thiran`, `delay_mod`): 1.36 s at 48 kHz.
pub const DELAY_CAP: usize = 65536;

/// The time a stage keeps in a buffer: the arguments that add up to it, how a
/// message names them, and the most samples it holds. The lowerer refuses a
/// written time past that; the stage holds a signal at it as it plays.
pub fn held_time(name: &str) -> Option<(&'static [usize], &'static str, usize)> {
    // The two samples a fractional read takes past its delay.
    let line = DELAY_CAP - 2;
    match name {
        "delay" | "delay_fb" | "allpass_1" | "delay_thiran" => Some((&[1], "`time`", line)),
        "delay_mod" => Some((&[1, 2], "`time` plus `depth`", line)),
        "tape" => Some((&[2], "`len`", crate::tape::TAPE_CAP)),
        "scan" => Some((&[2], "`len`", crate::scan::SCAN_CAP)),
        _ => None,
    }
}

/// How long stage `name`'s buffer has to be, in samples, when `bound` gives the
/// least and the most each argument can be: the longest time it can be asked
/// for, the taps a fractional read takes past that and the rounding on the way,
/// up to the most the stage has. A power of two, as the buffer is; 0 for a
/// stage whose buffer has one length.
pub fn hold(name: &str, sr: f32, bound: impl Fn(usize) -> (f64, f64)) -> usize {
    let (ports, second, cap) = match name {
        "fdn8" => (&[1][..], crate::fdn8::LONGEST_S, crate::fdn8::LINE_CAP),
        _ => match held_time(name) {
            Some((ports, _, cap)) => (ports, 1.0, cap),
            None => return 0,
        },
    };
    let spare = if name == "scan" { crate::scan::SCAN_SPARE as f64 } else { 0.0 };
    // A time below zero is none; `delay_mod`'s depth swings both ways.
    let most = |&p: &usize| match bound(p) {
        (_, hi) if ports.first() == Some(&p) => hi.max(0.0),
        (lo, hi) => hi.max(-lo),
    };
    let asked = ports.iter().map(most).sum::<f64>() * second * f64::from(sr) + 3.0 + spare;
    (if asked < cap as f64 { asked as usize + 1 } else { cap }).next_power_of_two()
}

/// The samples stage `name` has on the heap, given its [`hold`].
pub fn samples(name: &str, hold: usize) -> usize {
    match name {
        "fdn8" => 8 * hold,
        "karplus" => crate::karplus::MAX_DELAY,
        "chorus" => 4096,
        "vibrato" => 2048,
        "flanger" => 1024,
        "binaural_ear" => 256,
        _ => hold,
    }
}

declare_stages! {
    "saw_naive" => [Identity], |sr, _, _| SawNaive::new(sr);
    "lpf" => [Identity, Identity, Identity], |sr, _, _| LowPass::new(sr);
    "hpf" => [Identity, Identity, Identity], |sr, _, _| HighPass::new(sr);
    "bpf" => [Identity, Identity, Identity], |sr, _, _| BandPass::new(sr);
    "phasor" => [Identity, Residue], |sr, _, _| crate::Phasor::new(sr);
    "sin" => [Identity], |_, _, _| crate::Sin;
    "cos" => [Identity], |_, _, _| crate::Cos;
    "exp" => [Identity], |_, _, _| crate::Exp;
    "env_follow" => [Identity, Identity], |sr, _, _| crate::EnvFollow::new(sr);
    "pulse" => [Identity, Identity], |sr, _, _| crate::Pulse::new(sr);
    "tri" => [Identity], |sr, _, _| crate::Tri::new(sr);
    // 4-port shape: [in, rate, depth, time]. Surface arity is 3; the
    // 4th `time` port is the auto-attached SampleClock.
    "tremolo" => [Identity, Identity, Identity, SampleClock], |sr, _, _| crate::Tremolo::new(sr);
    "smooth" => [Identity, Identity], |sr, _, _| crate::Smooth::new(sr);
    "tape_sat" => [Identity, Identity, Identity], |_, _, _| crate::TapeSat;
    "karplus" => [Identity, Identity, Identity], |sr, seed, _| crate::Karplus::new(sr, seed);
    "peak" => [Identity, Identity, Identity, Identity], |sr, _, _| crate::PeakEq::new(sr);
    "tanh" => [Identity, Identity], |_, _, _| TanhDrive;
    "ar" => [Identity, Identity, Identity], |sr, _, _| Ar::new(sr);
    "noise" => [ConstSeedU32], |_, seed, _| NoiseWhite::new(seed);
    "onepole_lp" => [Identity, Identity], |_, _, _| OnePoleLp::new();
    // One ear of the analytic spherical-head binaural model. Ports:
    // [in, az, el, side] — side (±1) is supplied by the `binaural` macro.
    "binaural_ear" => [Identity, Identity, Identity, Identity], |sr, _, _| BinauralEar::new(sr);
    "delay_fb" => [Identity, TimeToSamples, Identity], |_, _, hold| DelayFb::with_max_samples(hold);
    "allpass_1" => [Identity, TimeToSamples, Identity], |_, _, hold| Allpass1::with_max_samples(hold);
    "vibrato" => [Identity, Identity, Identity, SampleClock], |sr, _, _| crate::Vibrato::new(sr);
    "chorus" => [Identity, Identity, Identity, SampleClock], |sr, _, _| crate::Chorus::new(sr);
    "flanger" => [Identity, Identity, Identity, Identity, SampleClock], |sr, _, _| crate::Flanger::new(sr);
    "phaser" => [Identity, Identity, Identity, Identity, SampleClock], |sr, _, _| crate::Phaser::new(sr);
    // ── modulated-delay + reverb stages ─────────────────────────────────
    "delay_thiran" => [Identity, TimeToSamples], |_, _, hold| ThiranDelay::with_max_samples(hold);
    // 5-port shape: [audio, base, depth, rate, time]. Surface arity is 4;
    // the 5th `time` port is auto-attached by the lowering as an
    // `Op::SampleClock` reading the global outer-step sample counter.
    "delay_mod" => [Identity, Identity, Identity, Identity, SampleClock], |sr, _, hold| ModulatedDelay::with_max_samples(hold, sr);
    "tape" => [Identity, Identity, TimeToSamples, TimeToSamples, Identity, Identity], |_, _, hold| Tape::with_max_samples(hold);
    "scan" => [Identity, Identity, TimeToSamples, TimeToSamples], |_, _, hold| Scan::with_max_samples(hold);
    "allpass_fc" => [Identity, Identity], |sr, _, _| AllpassFc::new(sr);
    "fdn8" => [Identity, Identity, Identity, Identity], |sr, _, hold| Fdn8::with_max_samples(sr, hold);
    // ── filters, oscillators + dynamics ─────────────────────────────────
    "ladder" => [Identity, Identity, Identity], |sr, _, _| LadderStage::new(sr);
    "saw" => [Identity], |sr, _, _| SawBlep::new(sr);
    "square" => [Identity], |sr, _, _| SquareBlep::new(sr);
    "adsr" => [Identity, Identity, Identity, Identity, Identity, Identity], |sr, _, _| Adsr::new(sr);
    "dc_block" => [Identity], |sr, _, _| DcBlock::new(sr);
    "noise_pink" => [ConstSeedU32], |_, seed, _| PinkNoise::new(seed);
    // comp_gain(key, thresh, ratio, attack, release) — a gain, not audio.
    "comp_gain" => [Identity, Identity, Identity, Identity, Identity], |sr, _, _| crate::CompGain::new(sr);
    // ── sine + delay ────────────────────────────────────────────────────
    "sine" => [Identity], |sr, _, _| Sine::new(sr);
    "delay" => [Identity, TimeToSamples], |_, _, hold| DelayFractional::with_max_samples(hold);
}
