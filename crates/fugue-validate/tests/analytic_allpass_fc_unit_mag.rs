//! Analytic test: first-order allpass section preserves magnitude at
//! every frequency.
//!
//! The defining property of an allpass is `|H(ω)| = 1` for all ω. The
//! filter shapes phase, not magnitude. This is the textbook claim
//! (Smith, *Physical Audio Signal Processing*, allpass section) and
//! holds independent of `fc` since the magnitude is identically 1.
//!
//! Independent of the Faust oracle: catches a transcription that
//! accidentally introduces a magnitude term (a sign flip in the
//! reciprocal, an `abs` where there shouldn't be one).

use std::f32::consts::PI;

use fugue_eval::Engine;

const SRC: &str = r#"
process main(in: audio) {
    fc = param.lin(20Hz, 20000Hz) 1500Hz
    out = allpass_fc(in, fc)
}
live -> main -> out
"#;

fn measure_rms(engine: &mut Engine, fs: f32, freq: f32, n: usize, warmup: usize) -> f32 {
    let tone: Vec<f32> = (0..n).map(|i| (2.0 * PI * freq * (i as f32) / fs).sin()).collect();
    let mut out = vec![0.0_f32; n];
    engine.step_block(&tone, &mut out, n);
    let sum_sq: f32 = out[warmup..].iter().map(|y| y * y).sum();
    (sum_sq / (n - warmup) as f32).sqrt()
}

#[test]
fn allpass_fc_has_unit_magnitude_across_band() {
    let fs = 48_000.0_f32;
    let n = 16384;
    let warmup = 4096;
    // Frequencies spread across audible band, well clear of Nyquist.
    let test_freqs = [80.0_f32, 250.0, 1_000.0, 4_000.0, 12_000.0];
    let input_rms = 1.0 / (2.0_f32).sqrt(); // sine RMS

    let lowered = fugue_compiler::compile(SRC).expect("fugue compile");
    for &freq in &test_freqs {
        let mut engine = Engine::build(&lowered.ir, fs).expect("engine build");
        let rms_out = measure_rms(&mut engine, fs, freq, n, warmup);
        let err_db = 20.0 * (rms_out / input_rms).log10();
        assert!(
            err_db.abs() < 0.1,
            "allpass_fc |H| at {freq} Hz: expected unity, measured {rms_out:.6} ({err_db:+.4} dB from unity)",
        );
    }
}
