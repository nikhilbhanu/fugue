//! Analytic test: SVF low-pass output magnitude at `f = fc` matches the
//! closed-form `|H_LP(ωc)| = Q`.
//!
//! For a state-variable filter the LP transfer function is
//! `|H_LP(ω)|² = 1 / ((1 − (ω/ωc)²)² + (ω/ωc)²/Q²)`. At ω = ωc the
//! magnitude collapses to exactly `Q`. The Butterworth case `Q = 1/√2`
//! gives the canonical −3.01 dB at cutoff.
//!
//! Independent of the Faust oracle: a coordinated transcription bug
//! affecting both sides would pass `oracle_synth` while diverging from
//! the textbook formula. Pirkle, *Audio Effect Plug-Ins* §6, gives
//! the same closed form.

use std::f32::consts::PI;

use fugue_kernel::Sf;
use fugue_kernel::svf::Svf;

fn measure_lp_rms_at_freq(fc: f32, q: f32, fs: f32, drive_freq: f32, n: usize, warmup: usize) -> f32 {
    let mut filter: Svf = Svf::new(fc, q, fs);
    let mut sum_sq = 0.0_f32;
    for i in 0..n {
        let phase = 2.0 * PI * drive_freq * (i as f32) / fs;
        // SVF outputs 3 channels: [LP, BP, HP]. Take LP.
        let y = Sf::<1, 3>::step(&mut filter, [phase.sin()])[0];
        if i >= warmup {
            sum_sq += y * y;
        }
    }
    (sum_sq / (n - warmup) as f32).sqrt()
}

#[test]
fn svf_lp_butterworth_is_minus_3db_at_fc() {
    let fs = 48_000.0_f32;
    let fc = 1_000.0_f32;
    let q = 1.0 / 2.0_f32.sqrt(); // 0.7071…
    let n = 16384;
    let warmup = 4096;

    let rms_out = measure_lp_rms_at_freq(fc, q, fs, fc, n, warmup);
    let measured = rms_out * (2.0_f32).sqrt();
    let expected = q;
    let err_db = 20.0 * (measured / expected).log10();
    assert!(
        err_db.abs() < 0.1,
        "SVF LP at fc={fc} with Q={q:.4}: |H(fc)| expected {expected:.4} (={:.2} dB), measured {measured:.4} ({err_db:+.4} dB)",
        20.0 * expected.log10(),
    );
}

#[test]
fn svf_lp_magnitude_at_cutoff_equals_q_across_q_values() {
    // Property: |H_LP(ωc)| = Q regardless of Q (within the safe range).
    // Sweep Q across the practical range and verify each holds.
    let fs = 48_000.0_f32;
    let fc = 1_000.0_f32;
    let n = 16384;
    let warmup = 4096;

    for &q in &[0.6_f32, std::f32::consts::FRAC_1_SQRT_2, 1.0, 2.0, 5.0] {
        let rms_out = measure_lp_rms_at_freq(fc, q, fs, fc, n, warmup);
        let measured = rms_out * (2.0_f32).sqrt();
        let err_db = 20.0 * (measured / q).log10();
        assert!(
            err_db.abs() < 0.1,
            "SVF LP at fc with Q={q}: |H| expected {q:.4}, measured {measured:.4} ({err_db:+.4} dB)",
        );
    }
}

#[test]
fn svf_lp_dc_gain_is_unity() {
    // |H_LP(0)| = 1 / sqrt(1) = 1 for any Q.
    let mut filter: Svf = Svf::new(1_000.0, std::f32::consts::FRAC_1_SQRT_2, 48_000.0);
    let mut last = 0.0_f32;
    for _ in 0..8192 {
        last = Sf::<1, 3>::step(&mut filter, [1.0])[0];
    }
    assert!(
        (last - 1.0).abs() < 1e-3,
        "SVF LP DC gain expected 1.0, got {last}",
    );
}
