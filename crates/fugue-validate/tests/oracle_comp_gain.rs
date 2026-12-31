//! Faust oracle: `comp_gain` against Faust's envelope follower `an.amp_follower_ar`
//! and the hard-knee curve written out, applied to the audio it is keyed by.
//!
//! The input is noise in bursts whose level steps between -26 and 0 dB, so
//! the detector attacks, holds and releases across the threshold. Two
//! settings: a compressor (params, separate attack and release) and a
//! limiter (ratio 1000, instant attack).

use fugue_compiler::compile;
use fugue_validate::signals;
use fugue_validate::to_faust::to_faust;

mod common;

fn bursts(n: usize) -> Vec<f32> {
    const LEVELS: [f32; 8] = [0.05, 0.5, 1.0, 0.1, 0.8, 0.0, 0.3, 0.9];
    signals::white_noise(n, 11)
        .iter()
        .enumerate()
        .map(|(i, x)| x * LEVELS[(i / 3000) % LEVELS.len()])
        .collect()
}

fn check(label: &str, src: &str) {
    let lowered = compile(src).expect("fugue compile");
    let faust_src = to_faust(&lowered).expect("translate to Faust");
    assert!(faust_src.contains("an.amp_follower_ar("), "{faust_src}");
    let sr = 48_000_u32;
    let input = bursts(48_000);
    let fugue_out = common::render(&lowered, sr, &input);
    let Some(faust_out) = common::faust(label, &faust_src, sr, &input) else { return };
    common::assert_snr(label, &fugue_out, &faust_out, common::GENERAL_DB, &faust_src);
}

#[test]
fn comp_gain_compressor_matches_faust() {
    check(
        "comp_gain (thresh=-24dB, ratio=4, att=5ms, rel=120ms)",
        r#"
process main(in: audio) {
    ratio = param.lin(1.0, 20.0) 4.0
    att = param.lin(0ms, 100ms) 5ms
    rel = param.lin(1ms, 1s) 120ms
    out = in * comp_gain(in, -24dB, ratio, att, rel)
}
live -> main -> out
"#,
    );
}

#[test]
fn comp_gain_limiter_matches_faust() {
    check(
        "comp_gain (thresh=-12dB, ratio=1000, att=0, rel=50ms)",
        "process main(in: audio) { out = in * comp_gain(in, -12dB, 1000.0, 0ms, 50ms) }\nlive -> main -> out",
    );
}
