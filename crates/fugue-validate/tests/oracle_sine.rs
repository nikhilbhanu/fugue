//! Faust oracle: `sine(freq)` matches Faust at the
//! general tier (≥100 dB SNR).
//!
//! `sine` is a phase-accumulator sine
//! whose `freq` port can vary sample-to-sample without phase
//! discontinuity. The Faust reference writes out the same `phase += freq/sr`
//! integrator and the same `sin(2π·phase)` body (`os.osc` reads a table), so
//! the streams match but for the last bits of `sin`: the stage calls
//! `fugue_kernel::math::sin`, Faust the platform's.

use fugue_validate::signals;

mod common;

fn run_one(freq_hz: f32) {
    run_one_n(freq_hz, 8192);
}

fn run_one_n(freq_hz: f32, n: usize) {
    // Range spans sub-Hz so the same harness covers LFO rates; the default
    // (`freq_hz`) is what renders, so widening the slider bounds doesn't move
    // the signal.
    let src = format!(
        "process main(in: audio) {{\n\
         \x20   f = param.lin(0.001Hz, 20000Hz) {freq_hz}Hz\n\
         \x20   out = sine(f) + in * 0.0\n\
         }}\n\
         live -> main -> out\n"
    );
    let label = format!("sine @ {freq_hz} Hz");
    common::check_emitted(&label, &src, 48_000, &signals::impulse(n), common::GENERAL_DB);
}

#[test]
fn sine_matches_faust_oracle_across_freqs() {
    for &freq in &[27.5_f32, 110.0, 440.0, 1_760.0, 8_000.0] {
        run_one(freq);
    }
}

#[test]
fn sine_matches_faust_oracle_sub_hz() {
    // LFO rates, over two cycles or 20 s (0.6 of a cycle at 0.03 Hz).
    // An LFO is `sine` at a low rate, so this is the regime every LFO relies on — and the one the audio test
    // above never reaches (8192 samples ≈ 0.17 s, less than one cycle at
    // these rates).
    let sr = 48_000usize;
    for &freq in &[0.03_f32, 0.3, 3.0] {
        let n = ((2.0 * sr as f32 / freq) as usize).min(20 * sr);
        run_one_n(freq, n);
    }
}
