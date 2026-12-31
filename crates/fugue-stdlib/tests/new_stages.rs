//! Behavioural tests of the stages through `build_stage` and `Stage::step`.

use fugue_kernel::math;
use fugue_stdlib::registry::build_stage;
use fugue_stdlib::stage::RUN;

const SR: f32 = 48_000.0;

/// Drive a stage `n` times with constant ports and return the last
/// output sample. Used for "the stage actually runs and produces a
/// finite number" smoke checks.
fn drive_n(name: &str, ports: &[f32], n: usize) -> f32 {
    let mut stage = build_stage(name, SR, None).expect("build_stage");
    let mut y = 0.0;
    for _ in 0..n {
        y = stage.step(ports, SR);
    }
    y
}

// ── hpf ──────────────────────────────────────────────────────────────

#[test]
fn hpf_dispatches_and_outputs_finite() {
    // DC input through a high-pass should converge near zero.
    let y = drive_n("hpf", &[1.0, 1000.0, 0.707], 4_000);
    assert!(y.is_finite(), "hpf output is NaN/Inf: {y}");
    assert!(y.abs() < 1e-2, "hpf on DC should approach 0, got {y}");
}

// ── bpf ──────────────────────────────────────────────────────────────

#[test]
fn bpf_dispatches_and_outputs_finite() {
    // DC input through a band-pass should also converge near zero.
    let y = drive_n("bpf", &[1.0, 1000.0, 0.707], 4_000);
    assert!(y.is_finite(), "bpf output is NaN/Inf: {y}");
    assert!(y.abs() < 1e-2, "bpf on DC should approach 0, got {y}");
}

// ── phasor ───────────────────────────────────────────────────────────

#[test]
fn phasor_outputs_unipolar_ramp() {
    // Drive at 1 Hz so one full cycle takes SR samples. After a quarter
    // cycle the phase should be near 0.25; after a full cycle, back near 0.
    let mut stage = build_stage("phasor", SR, None).expect("build_stage phasor");
    let quarter = SR as usize / 4;
    let mut y = 0.0;
    for _ in 0..quarter {
        y = stage.step(&[1.0, 0.0], SR);
    }
    assert!(y.is_finite(), "phasor at q-cycle: {y}");
    assert!(
        (y - 0.25).abs() < 0.01,
        "phasor at quarter cycle expected ≈0.25, got {y}",
    );
}

#[test]
fn phasor_stays_in_unit_interval() {
    let mut stage = build_stage("phasor", SR, None).expect("build_stage phasor");
    // 2 seconds of driving — many wraps. Phase must never escape [0, 1).
    for _ in 0..(2 * SR as usize) {
        let y = stage.step(&[440.0, 0.0], SR);
        assert!(
            (0.0..1.0).contains(&y),
            "phasor escaped [0,1): {y}",
        );
    }
}

/// The sample on which each turn of `phasor(rate)` ends, against whole-number
/// arithmetic on the `f32` the stage is given: turn `k` ends on the first sample
/// `n` with `n · rate / SR >= k`. Rates of a bar, of eight and of 64 at 100 bpm, of
/// a triplet across it, and two where a turn ends on a sample exactly.
#[test]
fn phasor_ends_every_turn_of_an_hour_on_its_sample() {
    let bar = 60.0_f32 / 100.0 * 4.0;
    for (name, rate) in [("1 / bar", 1.0 / bar), ("1 / (bar * 8)", 1.0 / (bar * 8.0)), ("1 / (bar * 64)", 1.0 / (bar * 64.0)),
        ("3 / bar", 3.0 / bar), ("1 Hz", 1.0), ("220 Hz", 220.0)] {
        // An `f32` in this range is a whole number of 2^-40: `rate = r / 2^40`.
        let r = (f64::from(rate) * (1_u64 << 40) as f64) as u128;
        let turn = u128::from(SR as u32) << 40;
        let mut stage = build_stage("phasor", SR, None).expect("build_stage phasor");
        let (mut last, mut turns, mut worst) = (0.0_f32, 0_u128, 0_i128);
        for n in 1..=3600 * SR as u128 {
            let y = stage.step(&[rate, 0.0], SR);
            if y < last {
                turns += 1;
                let off = n as i128 - (turns * turn).div_ceil(r) as i128;
                if off.abs() > worst.abs() {
                    worst = off;
                }
            }
            last = y;
        }
        assert!(worst.abs() <= 1, "{name}: a turn ended {worst} samples from where it should");
        assert!(turns.abs_diff(3600 * SR as u128 * r / turn) <= 1, "{name}: {turns} turns");
        assert!(rate.fract() != 0.0 || worst == 0, "{name}: a turn that ends on a sample ended {worst} from it");
    }
}

/// `1 / bar` at 100 bpm in the two numbers the compiler makes of it: every turn of an
/// hour ends on the bar line, 115,200 samples from the last. As one `f32` it is 4 late by then.
/// In whole runs, as the engine steps it, and with one residue taken for another halfway:
/// one that takes the whole rate back, so that the ramp stands still for that run.
#[test]
fn phasor_takes_what_its_rate_lost() {
    let exact = 1.0 / 2.4_f64;
    let (rate, residue) = (exact as f32, (exact - f64::from(exact as f32)) as f32);
    let mut stage = build_stage("phasor", SR, None).expect("build_stage phasor");
    let (mut last, mut out, mut turns) = (0.0, [0.0; RUN], Vec::new());
    let hour = 3600 * SR as usize;
    for n in (0..hour).step_by(RUN) {
        if n == hour / 2 {
            stage.run(&[[rate; RUN], [-rate; RUN]], &[0, 1], 0, &mut [0.0; RUN], SR);
        }
        stage.run(&[[rate; RUN], [residue; RUN]], &[0, 1], 0, &mut out, SR);
        for (i, y) in out.into_iter().enumerate() {
            if y < last {
                turns.push(n + i + 1);
            }
            last = y;
        }
    }
    assert_eq!(turns.len(), 1500);
    assert!((1..).zip(&turns).all(|(k, &n)| n == k * 115_200), "the last ended at {:?}", turns.last());
}

/// The phase nearest a whole turn is the largest number under 1.
#[test]
fn phasor_never_reads_one() {
    for rate in [-1e-6, -0.01, -1.0, -220.0, 0.001, 23_999.0, 1e9, f32::MAX, f32::NAN, f32::INFINITY] {
        let mut stage = build_stage("phasor", SR, None).expect("build_stage phasor");
        for n in 0..200_000 {
            let y = stage.step(&[rate, 0.0], SR);
            assert!((0.0..1.0).contains(&y), "phasor({rate}) gave {y} on sample {n}");
        }
    }
}

/// Backwards it is the ramp from 1 to 0, and over the sample rate the alias.
#[test]
fn phasor_runs_backwards_and_folds() {
    let after = |rate: f32| drive_n("phasor", &[rate, 0.0], 1);
    assert_eq!(after(-12_000.0), 0.75);
    assert_eq!(after(48_000.0 + 12_000.0), 0.25);
    assert_eq!(after(-480_000.0 - 12_000.0), 0.75);
    assert_eq!(after(24_000.0), 0.5);
    assert_eq!(after(f32::NAN), 0.0);
    assert_eq!(drive_n("phasor", &[-1.0, 0.0], SR as usize), 0.0);
}

/// A rate that moves is followed on every sample, and back at an old one the
/// ramp goes on at that one's slope.
#[test]
fn phasor_follows_a_rate_that_moves() {
    let mut stage = build_stage("phasor", SR, None).expect("build_stage phasor");
    let mut exact = 0.0_f64;
    for n in 0..480_000 {
        let rate = if n % 3 == 0 { 100.0 } else { 100.0 + 50.0 * math::sin(n as f32 * 0.001) };
        exact = (exact + f64::from(rate) / f64::from(SR)).fract();
        let off = (f64::from(stage.step(&[rate, 0.0], SR)) - exact).abs();
        // One step of the output; rounding to the nearest takes half of it.
        assert!(off.min(1.0 - off) < 1.0 / 16_777_216.0, "sample {n}: {off} of a turn off");
    }
}

// ── pure math primitives (sin, cos, exp) ─────────────────────────────

#[test]
fn sin_dispatches_to_the_kernel() {
    let mut stage = build_stage("sin", SR, None).expect("build_stage sin");
    for &x in &[-3.0_f32, -1.0, 0.0, 0.5, 1.0, 2.71, core::f32::consts::PI] {
        let y = stage.step(&[x], SR);
        assert!((y - math::sin(x)).abs() < 1e-6, "sin({x}) = {y}, want {}", math::sin(x));
    }
}

#[test]
fn cos_dispatches_to_the_kernel() {
    let mut stage = build_stage("cos", SR, None).expect("build_stage cos");
    for &x in &[-3.0_f32, -1.0, 0.0, 0.5, 1.0, 2.71, core::f32::consts::PI] {
        let y = stage.step(&[x], SR);
        assert!((y - math::cos(x)).abs() < 1e-6, "cos({x}) = {y}, want {}", math::cos(x));
    }
}

#[test]
fn exp_dispatches_to_the_kernel() {
    let mut stage = build_stage("exp", SR, None).expect("build_stage exp");
    for &x in &[-2.0_f32, -0.5, 0.0, 0.5, 1.0, 2.5] {
        let y = stage.step(&[x], SR);
        assert!(
            (y - math::exp(x)).abs() < 1e-5,
            "exp({x}) = {y}, want {}",
            math::exp(x)
        );
    }
}

// ── env_follow ───────────────────────────────────────────────────────

#[test]
fn env_follow_tracks_rectified_amplitude() {
    let mut stage = build_stage("env_follow", SR, None).expect("build_stage env_follow");
    // Drive a DC of -0.7 for 1 second with a 50ms follower.
    let mut y = 0.0;
    for _ in 0..(SR as usize) {
        y = stage.step(&[-0.7, 0.050], SR);
    }
    // Envelope should converge to abs(-0.7) = 0.7 (within smoother tolerance).
    assert!(
        (y - 0.7).abs() < 1e-2,
        "env_follow on DC -0.7 expected 0.7, got {y}",
    );
}

// ── smooth ───────────────────────────────────────────────────────────

#[test]
fn smooth_converges_to_step_target() {
    let mut stage = build_stage("smooth", SR, None).expect("build_stage smooth");
    // 50 ms smoother to reach 99% of a unit step.
    let mut y = 0.0;
    for _ in 0..(SR as usize / 20) {
        y = stage.step(&[1.0, 0.050], SR);
    }
    assert!(
        (y - 1.0).abs() < 0.02,
        "smooth at t=50ms (=time) should be ≈ 1.0 (99%), got {y}",
    );
}

#[test]
fn smooth_tracks_dc_change() {
    let mut stage = build_stage("smooth", SR, None).expect("build_stage smooth");
    // Warm up to 0.5 with a 10 ms smoother.
    for _ in 0..(SR as usize / 50) {
        let _ = stage.step(&[0.5, 0.010], SR);
    }
    // Now step the target to -0.5 and let it converge.
    let mut y = 0.0;
    for _ in 0..(SR as usize / 25) {
        y = stage.step(&[-0.5, 0.010], SR);
    }
    assert!(
        (y - (-0.5)).abs() < 0.05,
        "smooth did not track step to -0.5: {y}",
    );
}

// ── modulation effect (tremolo) ──────────────────────────────────────

#[test]
fn tremolo_depth_zero_passes_through() {
    let mut stage = build_stage("tremolo", SR, None).expect("build_stage tremolo");
    // depth = 0 → gain stays at 1 → output equals input.
    for n in 0..32 {
        // ports: [in, rate, depth, time]
        let y = stage.step(&[0.5, 4.0, 0.0, n as f32], SR);
        assert!((y - 0.5).abs() < 1e-6, "tremolo at depth=0 didn't pass through: {y}");
    }
}

#[test]
fn tremolo_depth_one_sweeps_amplitude_to_zero() {
    // depth = 1, rate = SR/64 → one cycle per 64 samples; at the
    // negative peak of the bipolar LFO (3·64/4 = sample 48) the
    // unipolar gain reaches 0 → output = 0 regardless of input.
    let mut stage = build_stage("tremolo", SR, None).expect("build_stage tremolo");
    let rate = SR / 64.0;
    let mut min_abs = f32::INFINITY;
    let mut max_abs = 0.0_f32;
    for n in 0..128 {
        let y = stage.step(&[1.0, rate, 1.0, n as f32], SR);
        min_abs = min_abs.min(y.abs());
        max_abs = max_abs.max(y.abs());
    }
    assert!(min_abs < 0.01, "tremolo never reached gain ≈ 0 (min |y| = {min_abs})");
    assert!(max_abs > 0.95, "tremolo never reached gain ≈ 1 (max |y| = {max_abs})");
}

/// The LFO keeps its phase however long the session runs.
/// `tremolo(1.0, rate, 1)` reads the LFO out directly as `0.5·sin + 0.5`;
/// starting the clock at 6 and at 8 minutes (past 2^24 samples, where the
/// `f32` clock stops resolving single samples) it must match an `f64`
/// reference to 1e-6. The `f32` closed form is 3.3e-5 off at 6 minutes.
#[test]
#[allow(clippy::disallowed_methods, reason = "the reference, not the audio path")]
fn an_lfo_keeps_its_phase_after_minutes() {
    for sr in [44_100.0_f32, 48_000.0] {
        for start_s in [360.0_f64, 480.0] {
            let rate = 0.37_f32;
            let mut stage = build_stage("tremolo", sr, None).expect("build_stage tremolo");
            let n0 = (start_s * sr as f64) as u64;
            let mut worst = 0.0_f64;
            for i in 0..(sr as u64) {
                let n = n0 + i;
                let y = stage.step(&[1.0, rate, 1.0, n as f32], sr) as f64;
                let want = 0.5 * (std::f64::consts::TAU * rate as f64 * n as f64 / sr as f64).sin() + 0.5;
                worst = worst.max((y - want).abs());
            }
            assert!(worst < 1e-6, "tremolo LFO at {start_s} s, {sr} Hz: off by {worst:e}");
        }
    }
}

/// A turn of `rate` goes on from where the LFO is. On a 440 Hz sine, `rate` goes
/// between 0.5 and 3 Hz in one sample; the third difference takes the sine out
/// (74 dB down) and leaves three times a step. The limit, 50 dB under the peak, stands
/// between two measurements: the largest of the six steps is 57 dB under, a bend in
/// the delay and not a jump, and with a phase of the clock times `rate` they are from
/// 42 dB under (`phaser`) to 1 dB over (`vibrato`).
#[test]
fn turning_an_lfos_rate_does_not_jump_its_phase() {
    let mut jumps = Vec::new();
    for name in ["delay_mod", "chorus", "tremolo", "vibrato", "flanger", "phaser"] {
        let mut stage = build_stage(name, SR, None).unwrap();
        let (mut y, mut step, mut peak) = ([0.0_f32; 4], 0.0_f32, 0.0_f32);
        for n in 0..96_000 {
            let x = math::sin(std::f32::consts::TAU * (n % 1_200) as f32 * 440.0 / SR);
            // Thirteen turns, wherever the two sines are: one alone can fall
            // where the step is not heard, on a zero of the sine say.
            let (rate, clock) = (if n / 7_001 % 2 == 0 { 0.5 } else { 3.0 }, n as f32);
            let out = match name {
                "delay_mod" => stage.step(&[x, 0.008, 0.004, rate, clock], SR),
                "flanger" => stage.step(&[x, rate, 0.9, 0.5, clock], SR),
                "phaser" => stage.step(&[x, rate, 0.9, 4.0, clock], SR),
                _ => stage.step(&[x, rate, 0.9, clock], SR),
            };
            y = [out, y[0], y[1], y[2]];
            peak = peak.max(out.abs());
            if n > 4_800 {
                step = step.max((y[0] - 3.0 * y[1] + 3.0 * y[2] - y[3]).abs() / 3.0);
            }
        }
        let db = 20.0 * math::ln(step / peak) / std::f32::consts::LN_10;
        if db > -50.0 {
            jumps.push(format!("{name}: a step at {db:.1} dB of its peak"));
        }
    }
    assert!(jumps.is_empty(), "{jumps:#?}");
}

// ── oscillator family (pulse, tri) ───────────────────────────────────

#[test]
fn pulse_with_duty_05_is_square() {
    // To the bit, and with no DC over many cycles.
    let mut stage = build_stage("pulse", SR, None).expect("build_stage pulse");
    let mut square = build_stage("square", SR, None).expect("build_stage square");
    let n = (SR as usize) / 10; // 100 ms = ~22 cycles at 220 Hz
    let mut sum = 0.0_f32;
    for i in 0..n {
        let (y, want) = (stage.step(&[220.0, 0.5], SR), square.step(&[220.0], SR));
        assert_eq!(y.to_bits(), want.to_bits(), "sample {i}: pulse {y}, square {want}");
        sum += y;
    }
    let mean = sum / (n as f32);
    assert!(mean.abs() < 0.05, "pulse at duty=0.5 DC offset = {mean}");
}

#[test]
fn pulse_with_short_duty_is_mostly_low() {
    // duty = 0.1 means 10% high, 90% low — average should be ≈ -0.8.
    let mut stage = build_stage("pulse", SR, None).expect("build_stage pulse");
    let n = (SR as usize) / 10;
    let mut sum = 0.0_f32;
    for _ in 0..n {
        sum += stage.step(&[220.0, 0.1], SR);
    }
    let mean = sum / (n as f32);
    assert!(
        (mean - (-0.8)).abs() < 0.05,
        "pulse at duty=0.1 mean expected ≈ -0.8, got {mean}",
    );
}

#[test]
fn tri_stays_in_bounded_range() {
    let mut stage = build_stage("tri", SR, None).expect("build_stage tri");
    // A triangle in [-1, 1]; `tri_level_is_one_at_every_rate` holds it tightly.
    for _ in 0..(SR as usize / 2) {
        let _ = stage.step(&[220.0], SR);
    }
    let mut max_abs = 0.0_f32;
    for _ in 0..(SR as usize / 10) {
        let y = stage.step(&[220.0], SR);
        assert!(y.is_finite(), "tri output NaN/Inf: {y}");
        max_abs = max_abs.max(y.abs());
    }
    assert!(
        (0.5..=1.5).contains(&max_abs),
        "tri peak amplitude out of expected band [0.5, 1.5]: {max_abs}",
    );
}

// ── vibrato ──────────────────────────────────────────────────────────

#[test]
fn vibrato_passes_dc_when_depth_zero() {
    // depth=0 collapses the modulation to a constant 5ms delay; after
    // settling the DC input should pass through unchanged.
    let mut stage = build_stage("vibrato", SR, None).expect("build_stage");
    let mut y = 0.0_f32;
    for n in 0..4096 {
        y = stage.step(&[1.0, 5.0, 0.0, n as f32], SR);
    }
    assert!((y - 1.0).abs() < 1e-2, "vibrato at depth=0 should pass DC; got {y}");
}

// ── allpass ──────────────────────────────────────────────────────────

#[test]
fn allpass_preserves_dc_energy() {
    // First-order Schroeder allpass: magnitude is unity at all
    // frequencies (it only shifts phase). Drive with a steady DC of
    // amplitude 1 for 4096 samples; the output should converge to 1
    // after the transient.
    let mut stage = build_stage("allpass_1", SR, None).expect("build_stage");
    let mut y = 0.0_f32;
    for _ in 0..4096 {
        y = stage.step(&[1.0, 0.005, 0.7], SR);
    }
    assert!(
        (y - 1.0).abs() < 1e-2,
        "allpass DC magnitude should converge to 1; got {y}",
    );
}

/// Impulse response of `allpass_1(in, time, gain)` with `time` in seconds.
fn allpass_impulse(gain: f32, time_s: f32, n: usize) -> Vec<f32> {
    let mut stage = build_stage("allpass_1", SR, None).expect("build_stage");
    (0..n).map(|i| stage.step(&[if i == 0 { 1.0 } else { 0.0 }, time_s, gain], SR)).collect()
}

#[test]
fn allpass_time_port_is_seconds() {
    // `time` passed through raw (seconds used as a sample count) would make
    // every `time` sound the same.
    // The DC test above can't see that — DC is unity whatever the delay.
    // Lattice impulse response: y[0] = -g, then the first echo lands at
    // D + 1 samples (the lattice's own unit delay) with weight 1 - g².
    // (`time * sr` rounds a hair off 48.0 in f32, so the fractional delay
    // leaks ~1e-6 into neighbours; the 1e-3 threshold ignores that.)
    let g = 0.5;
    for (time_s, d) in [(0.001_f32, 48_usize), (0.002, 96)] {
        let h = allpass_impulse(g, time_s, 256);
        assert!((h[0] + g).abs() < 1e-6, "h[0] should be -g; got {}", h[0]);
        let first_echo = h.iter().skip(1).position(|y| y.abs() > 1e-3).map(|i| i + 1);
        assert_eq!(first_echo, Some(d + 1), "time={time_s}s: first echo at wrong sample");
        assert!((h[d + 1] - (1.0 - g * g)).abs() < 1e-4, "echo weight; got {}", h[d + 1]);
    }
    assert_ne!(allpass_impulse(g, 0.001, 2048), allpass_impulse(g, 0.020, 2048));
}

// ── peak ─────────────────────────────────────────────────────────────

#[test]
fn peak_boosts_at_centre_and_unity_off_band() {
    // 12 dB boost at 1 kHz. Drive two independent EQ instances with a
    // 1 kHz and a 100 Hz sine; the centre instance should peak well
    // above the off-band one. (12 dB ≈ 4x gain; unity
    // off-resonance plus the on-band boost should give
    // ≥ 2x ratio.)
    let fs = 48_000.0_f32;
    let mut on = build_stage("peak", fs, None).expect("build_stage");
    let mut off = build_stage("peak", fs, None).expect("build_stage");
    let mut on_peak = 0.0_f32;
    let mut off_peak = 0.0_f32;
    for n in 0..fs as usize {
        let p_on = 2.0 * core::f32::consts::PI * 1000.0 * (n as f32) / fs;
        let p_off = 2.0 * core::f32::consts::PI * 100.0 * (n as f32) / fs;
        let y_on = on.step(&[math::sin(p_on), 1000.0, 12.0, 1.0], fs);
        let y_off = off.step(&[math::sin(p_off), 1000.0, 12.0, 1.0], fs);
        if n > 4096 {
            on_peak = on_peak.max(y_on.abs());
            off_peak = off_peak.max(y_off.abs());
        }
    }
    assert!(
        on_peak > off_peak * 2.0,
        "peak should boost on-band ≥2×; on={on_peak}, off={off_peak}",
    );
}

// ── karplus ──────────────────────────────────────────────────────────

#[test]
fn karplus_rings_after_gate_pulse_and_eventually_decays() {
    // One-sample gate pulse triggers the noise burst; the string
    // rings, and with decay=0.9 stays under half of its peak from
    // 100 ms on.
    let mut stage = build_stage("karplus", SR, None).expect("build_stage");
    // Pulse gate high for 1 sample.
    let _ = stage.step(&[220.0, 0.9, 1.0], SR);
    // Drive without gate; capture peak energy in the first 100 ms.
    let mut peak = 0.0_f32;
    for _ in 0..4800 {
        let y = stage.step(&[220.0, 0.9, 0.0], SR);
        peak = peak.max(y.abs());
    }
    // After another ~900 ms (44_000 samples), tail amplitude.
    let mut tail = 0.0_f32;
    for _ in 0..44_000 {
        let y = stage.step(&[220.0, 0.9, 0.0], SR);
        tail = tail.max(y.abs());
    }
    assert!(peak > 0.05, "karplus must ring after pluck; got peak {peak}");
    assert!(
        tail < peak * 0.5,
        "karplus should decay over 1 s; peak={peak}, tail={tail}",
    );
}

// ── tape_sat ─────────────────────────────────────────────────────────

#[test]
fn tape_sat_dc_response_is_zero_when_input_is_zero() {
    // `y = tanh(drive·x + bias) - tanh(bias)` — at x=0 the two tanhs
    // cancel exactly, so non-zero bias does not introduce DC offset.
    let mut stage = build_stage("tape_sat", SR, None).expect("build_stage");
    let y = stage.step(&[0.0, 1.0, 0.7], SR);
    assert!(y.abs() < 1e-6, "tape_sat at zero input must output 0, got {y}");
}

#[test]
fn tape_sat_with_unit_drive_no_bias_equals_tanh() {
    let mut stage = build_stage("tape_sat", SR, None).expect("build_stage");
    let y = stage.step(&[0.5_f32, 1.0, 0.0], SR);
    assert!((y - math::tanh(0.5_f32)).abs() < 1e-6);
}

#[test]
fn math_primitives_are_stateless() {
    // Calling the same stage twice with the same input must yield the
    // same output — no accumulator, no internal RNG.
    for name in ["sin", "cos", "exp"] {
        let mut stage = build_stage(name, SR, None).expect("build_stage");
        let a = stage.step(&[0.5], SR);
        // run a few unrelated values in between to flush any imagined
        // state, then re-check.
        for &v in &[1.0_f32, 2.0, 0.3, -1.0] {
            let _ = stage.step(&[v], SR);
        }
        let b = stage.step(&[0.5], SR);
        assert_eq!(a, b, "{name} appears stateful: {a} != {b}");
    }
}
