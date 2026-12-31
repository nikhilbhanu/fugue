//! Every registered stage stays finite and bounded when any one of its
//! parameters is pushed to an extreme: zero, negative, huge, NaN, ±∞, a
//! frequency at or past Nyquist, a resonance or feedback at and past the end
//! of its range, a zero or huge delay time. Run at 44.1 kHz and 48 kHz.
//!
//! The table walks `STAGES`, so a new stage fails here until it has a row in
//! [`roles`] saying what each of its ports carries. Signal ports (`A`) carry a
//! full-scale test tone and are not swept: a NaN *signal* is the upstream
//! patch's fault, and a stage may pass it on. Event ports (`T`, `G`) carry a
//! trigger train or a gate. Parameter ports (`P`) are swept one at a time
//! while the others sit at their nominal values.
//!
//! Each swept value runs for a block, then the port returns to its nominal
//! value for a block, so a stage that is poisoned by the extreme (a NaN or a
//! runaway latched into its state) fails on the way back too.

use fugue_kernel::math;
use fugue_stdlib::registry::{STAGES, build_stage};

/// What a port carries in this test.
#[derive(Clone, Copy)]
enum R {
    /// Audio signal: a full-scale 220 Hz tone with an impulse at sample 0.
    A,
    /// One-frame trigger every 0.25 s.
    T,
    /// Gate: high for 0.2 s, low for 0.05 s.
    G,
    /// The auto-attached sample clock.
    K,
    /// A parameter, with its nominal value.
    P(f32),
}
use R::*;

/// Port roles per stage, and the largest output magnitude the stage may
/// reach in this test. The bound is loose on purpose (a blow-up reaches
/// 1e6 or ∞ within a block); where a stage has a gain parameter, the bound
/// is the gain the stage is documented to allow at most.
fn roles(name: &str) -> Option<(&'static [R], f32)> {
    Some(match name {
        "saw_naive" | "saw" | "square" | "tri" | "sine" => (&[P(220.0)], 4.0),
        "phasor" => (&[P(220.0), P(1e-6)], 1.0),
        "pulse" => (&[P(220.0), P(0.3)], 4.0),
        "lpf" | "hpf" | "bpf" => (&[A, P(1000.0), P(0.707)], 16.0),
        "ladder" => (&[A, P(1000.0), P(0.5)], 4.0),
        "peak" => (&[A, P(1000.0), P(6.0), P(1.0)], 300.0),
        "allpass_fc" => (&[A, P(1000.0)], 4.0),
        "sin" | "cos" => (&[A], 1.0),
        "exp" => (&[A], 3.0),
        "env_follow" => (&[A, P(0.05)], 1.0),
        "smooth" => (&[A, P(0.02)], 1.0),
        "tremolo" | "vibrato" | "chorus" => (&[A, P(2.0), P(0.5), K], 2.0),
        "flanger" => (&[A, P(0.5), P(0.5), P(0.5), K], 4.0),
        "phaser" => (&[A, P(0.5), P(0.5), P(4.0), K], 2.0),
        "tape_sat" => (&[A, P(2.0), P(0.2)], 2.0),
        "tanh" => (&[A, P(2.0)], 1.0),
        "karplus" => (&[P(220.0), P(0.99), T], 4.0),
        "ar" => (&[P(0.005), P(0.1), G], 1.0),
        "adsr" => (&[P(0.005), P(0.05), P(0.5), P(0.1), G, T], 1.0),
        "noise" | "noise_pink" => (&[P(0.0)], 2.0),
        "onepole_lp" => (&[A, P(0.9)], 2.0),
        "binaural_ear" => (&[A, P(0.25), P(0.0), P(1.0)], 4.0),
        "delay" | "delay_thiran" => (&[A, P(0.01)], 2.0),
        "delay_fb" => (&[A, P(0.01), P(0.5)], 1100.0),
        "allpass_1" => (&[A, P(0.01), P(0.5)], 4.0),
        "delay_mod" => (&[A, P(0.008), P(0.002), P(2.0), K], 2.0),
        "scan" => (&[A, P(1.0), P(0.5), P(0.01)], 2.0),
        "tape" => (&[A, P(1.0), P(0.5), P(0.0), P(1.0), T], 4.0),
        "fdn8" => (&[A, P(1.0), P(4000.0), P(0.85)], 64.0),
        "dc_block" => (&[A], 4.0),
        "comp_gain" => (&[A, P(-20.0), P(4.0), P(0.005), P(0.1)], 1.0),
        _ => return None,
    })
}

fn extremes(sr: f32) -> Vec<f32> {
    vec![
        0.0, -0.0, 1e-9, -1.0, 0.5, 0.95, 0.99, 1.0, 1.01, 2.0, 4.0, 10.0, 24.0, 1e3, 1e6, 1e30,
        -1e30, f32::NAN, f32::INFINITY, f32::NEG_INFINITY, 0.49 * sr, 0.5 * sr, sr, 2.0 * sr,
    ]
}

const BLOCK: usize = 4096;

/// Value on a non-parameter port at sample `n`.
fn drive(role: R, n: usize, sr: f32) -> f32 {
    match role {
        A if n == 0 => 1.0,
        A => math::sin(core::f32::consts::TAU * 220.0 * n as f32 / sr),
        T => n.is_multiple_of(sr as usize / 4) as u8 as f32,
        G => ((n % (sr as usize / 4)) < sr as usize / 5) as u8 as f32,
        K => n as f32,
        P(v) => v,
    }
}

#[test]
fn every_stage_has_a_role_row() {
    let missing: Vec<&str> =
        STAGES.iter().map(|m| m.name).filter(|n| roles(n).is_none()).collect();
    assert!(missing.is_empty(), "add a `roles` row for: {missing:?}");
    for m in STAGES {
        let (r, _) = roles(m.name).unwrap();
        assert_eq!(r.len(), m.ports.len(), "`{}`: roles row has the wrong port count", m.name);
    }
}

/// Sweep port `p` through every extreme; the first failure, if any.
fn sweep(name: &str, roles: &[R], bound: f32, p: usize, nominal: f32, sr: f32) -> Option<String> {
    let mut st = build_stage(name, sr, Some(7)).expect("build");
    let mut ports = vec![0.0_f32; roles.len()];
    let mut n = 0usize;
    for v in extremes(sr) {
        for (phase, value) in [("at", v), ("after", nominal)] {
            for _ in 0..BLOCK {
                for (i, r) in roles.iter().enumerate() {
                    ports[i] = if i == p { value } else { drive(*r, n, sr) };
                }
                let y = st.step(&ports, sr);
                n += 1;
                if !(y.is_finite() && y.abs() <= bound) {
                    return Some(format!("{name} @ {sr} Hz: port {p} {phase} {v}: y = {y}"));
                }
            }
        }
    }
    None
}

#[test]
fn every_parameter_extreme_stays_finite_and_bounded() {
    let mut failures = Vec::new();
    for sr in [44_100.0_f32, 48_000.0] {
        for meta in STAGES {
            let Some((roles, bound)) = roles(meta.name) else { continue };
            for (p, role) in roles.iter().enumerate() {
                let P(nominal) = *role else { continue };
                let name = meta.name;
                // A panic on the audio thread is a failure too; record it and go on.
                let run = std::panic::catch_unwind(|| sweep(name, roles, bound, p, nominal, sr));
                match run {
                    Ok(Some(f)) => failures.push(f),
                    Ok(None) => {}
                    Err(_) => failures.push(format!("{name} @ {sr} Hz: port {p}: panicked")),
                }
            }
        }
    }
    assert!(failures.is_empty(), "{} failures:\n  {}", failures.len(), failures.join("\n  "));
}

/// The phase-accumulator oscillators at and past Nyquist, negative, zero:
/// each stays within its waveform's range.
#[test]
fn oscillators_stay_in_range_at_any_frequency() {
    for sr in [44_100.0_f32, 48_000.0] {
        for (name, bound) in
            [("saw", 1.5), ("saw_naive", 1.0), ("square", 2.0), ("pulse", 2.0), ("tri", 1.5), ("sine", 1.0), ("phasor", 1.0)]
        {
            for f in [0.0, -440.0, 0.5 * sr, 23_000.0, 50_000.0, -50_000.0, 1e5, 1e9] {
                let mut st = build_stage(name, sr, None).unwrap();
                let ports = [f, 0.5];
                let mut peak = 0.0_f32;
                for _ in 0..(2 * sr as usize) {
                    let y = st.step(&ports[..roles(name).unwrap().0.len()], sr);
                    peak = peak.max(if y.is_finite() { y.abs() } else { f32::INFINITY });
                }
                assert!(peak <= bound, "{name}({f} Hz) @ {sr}: peak {peak}");
            }
        }
    }
}

