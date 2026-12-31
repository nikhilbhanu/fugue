//! Analytic test: one-pole low-pass magnitude response matches the
//! closed-form `|H(ω)| = (1 − c) / sqrt(1 − 2c·cos(ω) + c²)`.
//!
//! Where the Faust oracle catches "implementation drifted from Faust",
//! this asserts "implementation matches the docstring claim"
//! independently of any external reference. Required because a
//! coordinated fugue + Faust transcription bug passes the oracle but
//! diverges from the closed-form transfer function this kernel
//! advertises.
//!
//! The body is `y[n] = (1 − c)·x[n] + c·y[n−1]` (fugue_kernel::filters::
//! OnePoleBody). For c ∈ (0, 1) the transfer function is
//! `H(z) = (1 − c) / (1 − c·z^{−1})` with the canonical magnitude form
//! above.

use std::f32::consts::PI;

use fugue_kernel::filters::OnePoleBody;
use fugue_kernel::{Rec, Sf};

fn analytic_magnitude(c: f32, omega: f32) -> f32 {
    let num = 1.0 - c;
    let den = (1.0 - 2.0 * c * omega.cos() + c * c).sqrt();
    num / den
}

fn measure_steady_state_rms(c: f32, fs: f32, freq: f32, n: usize, warmup: usize) -> f32 {
    let body: OnePoleBody = OnePoleBody { c };
    let mut filter: Rec<_, 1, 1, 1> = Rec::new(body);
    let mut sum_sq = 0.0_f32;
    for i in 0..n {
        let phase = 2.0 * PI * freq * (i as f32) / fs;
        let [y] = filter.step([phase.sin()]);
        if i >= warmup {
            sum_sq += y * y;
        }
    }
    (sum_sq / (n - warmup) as f32).sqrt()
}

#[test]
fn onepole_magnitude_response_matches_closed_form_across_band() {
    let fs = 48_000.0_f32;
    let c = 0.95_f32; // moderate smoothing — meaningful rolloff across band
    // Test points spread across audible band, well below Nyquist.
    let test_freqs = [50.0_f32, 200.0, 1_000.0, 4_000.0, 12_000.0];
    let n = 8192;
    let warmup = 2048;

    for &freq in &test_freqs {
        let omega = 2.0 * PI * freq / fs;
        let expected = analytic_magnitude(c, omega);
        let rms_out = measure_steady_state_rms(c, fs, freq, n, warmup);
        // Sine input RMS = 1/√2; |H| = (output RMS) / (input RMS).
        let measured = rms_out * (2.0_f32).sqrt();
        let err_db = 20.0 * (measured / expected).log10();
        assert!(
            err_db.abs() < 0.1,
            "onepole(c={c}) |H| at {freq} Hz: expected {expected:.6}, measured {measured:.6} ({err_db:+.4} dB)",
        );
    }
}

#[test]
fn onepole_dc_gain_is_unity() {
    // |H(0)| = (1 − c) / sqrt(1 − 2c + c²) = (1 − c) / (1 − c) = 1 by limit.
    let c = 0.5_f32;
    let body: OnePoleBody = OnePoleBody { c };
    let mut filter: Rec<_, 1, 1, 1> = Rec::new(body);
    // Step input; after settling, output should reach 1.0.
    let mut last = 0.0_f32;
    for _ in 0..4096 {
        last = filter.step([1.0])[0];
    }
    assert!(
        (last - 1.0).abs() < 1e-4,
        "onepole DC gain expected 1.0, got {last}",
    );
}
