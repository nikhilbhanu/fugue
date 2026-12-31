//! SVF frequency-response sanity tests.
//!
//! Tunes the filter to 1 kHz at 48 kHz fs with Butterworth Q (1/√2) and verifies:
//!   - 100 Hz (decade below cutoff): LP passes, HP heavily attenuated
//!   - 10 kHz (decade above cutoff): HP passes, LP heavily attenuated
//!   - 1 kHz (at cutoff): |LP| = |HP| ≈ 1/√2 (Butterworth -3 dB point)

use fugue_kernel::math;
use fugue_kernel::Sf;
use fugue_kernel::svf::Svf;

const FS: f32 = 48_000.0;
const FC: f32 = 1_000.0;
const Q_BUTTERWORTH: f32 = 0.707_106_77; // 1/√2

/// Drive a sine of `freq` Hz through the SVF for `n` samples, discarding the first
/// `skip` samples as transient. Returns RMS of [lp, bp, hp].
fn measure_rms(svf: &mut Svf, freq: f32, n: usize, skip: usize) -> [f32; 3] {
    let mut s_lp = 0.0;
    let mut s_bp = 0.0;
    let mut s_hp = 0.0;
    let mut k = 0u32;
    for i in 0..n {
        let t = i as f32 / FS;
        let x = math::sin(2.0 * std::f32::consts::PI * freq * t);
        let [lp, bp, hp] = svf.step([x]);
        if i >= skip {
            s_lp += lp * lp;
            s_bp += bp * bp;
            s_hp += hp * hp;
            k += 1;
        }
    }
    let n = k as f32;
    [(s_lp / n).sqrt(), (s_bp / n).sqrt(), (s_hp / n).sqrt()]
}

const SINE_RMS: f32 = 0.707_106_77;

#[test]
fn lp_passes_far_below_cutoff() {
    let mut svf = Svf::new(FC, Q_BUTTERWORTH, FS);
    let [lp, _bp, hp] = measure_rms(&mut svf, 100.0, 4096, 1024);
    let lp_gain = lp / SINE_RMS;
    let hp_gain = hp / SINE_RMS;
    assert!(
        lp_gain > 0.95,
        "LP at 100 Hz (fc=1 kHz) should be ~1.0, got {lp_gain}"
    );
    assert!(
        hp_gain < 0.05,
        "HP at 100 Hz (fc=1 kHz) should be ~0, got {hp_gain}"
    );
}

#[test]
fn hp_passes_far_above_cutoff() {
    let mut svf = Svf::new(FC, Q_BUTTERWORTH, FS);
    let [lp, _bp, hp] = measure_rms(&mut svf, 10_000.0, 4096, 1024);
    let lp_gain = lp / SINE_RMS;
    let hp_gain = hp / SINE_RMS;
    assert!(
        lp_gain < 0.05,
        "LP at 10 kHz (fc=1 kHz) should be ~0, got {lp_gain}"
    );
    assert!(
        hp_gain > 0.85,
        "HP at 10 kHz (fc=1 kHz) should be ~1.0, got {hp_gain}"
    );
}

#[test]
fn lp_hp_balanced_at_cutoff() {
    let mut svf = Svf::new(FC, Q_BUTTERWORTH, FS);
    let [lp, _bp, hp] = measure_rms(&mut svf, FC, 8192, 2048);
    let lp_gain = lp / SINE_RMS;
    let hp_gain = hp / SINE_RMS;
    // Butterworth -3 dB: |H| = 1/√2 at cutoff.
    assert!(
        (lp_gain - SINE_RMS).abs() < 0.05,
        "LP at cutoff should be ~1/√2, got {lp_gain}"
    );
    assert!(
        (hp_gain - SINE_RMS).abs() < 0.05,
        "HP at cutoff should be ~1/√2, got {hp_gain}"
    );
}

#[test]
fn output_is_finite_under_high_q() {
    // Resonant filter, Q=10, at cutoff. Should not blow up or NaN.
    let mut svf = Svf::new(FC, 10.0, FS);
    let [lp, bp, hp] = measure_rms(&mut svf, FC, 8192, 2048);
    assert!(lp.is_finite() && bp.is_finite() && hp.is_finite());
    // BP at cutoff with Q=10 should have substantial gain.
    assert!(
        bp / SINE_RMS > 1.0,
        "BP at resonance should peak, got {}",
        bp / SINE_RMS
    );
}

// ─── safety clamps ────────────────────────────────────────────────────────

#[test]
fn q_zero_does_not_produce_nan() {
    // `q = 0` would divide by zero in the coefficients and make `hp` NaN;
    // `q` below 0.5 is raised to 0.5.
    let mut svf = Svf::new(1000.0, 0.0, FS);
    let [lp, bp, hp] = svf.step([0.5]);
    assert!(lp.is_finite(), "lp must be finite, got {lp}");
    assert!(bp.is_finite(), "bp must be finite, got {bp}");
    assert!(hp.is_finite(), "hp must be finite, got {hp}");
}

#[test]
fn fc_above_nyquist_does_not_produce_nan() {
    // 22 kHz at fs = 44.1 kHz is above Nyquist; `tan(π · fc / fs)` would
    // diverge. Clamped to 0.49 · fs = 21.609 kHz.
    let mut svf = Svf::new(22_000.0, 0.7, 44_100.0);
    let [lp, bp, hp] = svf.step([0.5]);
    assert!(lp.is_finite() && bp.is_finite() && hp.is_finite());
}

#[test]
fn fc_negative_does_not_produce_nan() {
    let mut svf = Svf::new(-100.0, 0.7, FS);
    let [lp, bp, hp] = svf.step([0.5]);
    assert!(lp.is_finite() && bp.is_finite() && hp.is_finite());
}

#[test]
fn nan_cutoff_or_q_does_not_produce_nan() {
    for (fc, q) in [(f32::NAN, 0.7), (1000.0, f32::NAN), (f32::NAN, f32::NAN)] {
        let mut svf = Svf::new(fc, q, FS);
        let [lp, bp, hp] = svf.step([0.5]);
        assert!(lp.is_finite() && bp.is_finite() && hp.is_finite(), "fc={fc} q={q}");
    }
}
