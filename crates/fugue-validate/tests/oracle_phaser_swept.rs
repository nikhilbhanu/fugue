//! Faust oracle: swept-fc phaser (a slow `sine` modulating a 4-stage
//! `allpass_fc` cascade) matches Faust at the primitive's precision
//! class (>100 dB SNR).
//!
//! Composition under an LFO's control signal. The LFO is the `sine`
//! phase-accumulator (checked by `oracle_sine`,
//! incl. sub-Hz); `oracle_allpass_fc` checks one `allpass_fc` alone. If this fails while `oracle_sine` and
//! `oracle_allpass_fc` pass, the bug is in how the LFO's signal flows into the
//! allpass_fc port (probably an operand-order divergence in the Faust emission
//! of the `base + base · depth · sine(rate)` term).
//!
//! The stimulus is white noise over one full LFO cycle. An impulse at sample 0
//! has rung out within 128 samples, while the LFO is still under 0.007, so it
//! barely sees the sweep: a 1% error in `depth` or `rate` scored 110 dB and
//! passed. The second test holds the oracle to seeing those errors.

use fugue_validate::{signals, snr};

mod common;

const SRC: &str = r#"
process main(in: audio) {
    base = param.lin(20Hz, 20000Hz) 800Hz
    depth = param.lin(0.0, 1.0) 0.5
    rate = param.lin(0.01Hz, 20Hz) 0.4Hz
    wet_mix = param.lin(0.0, 1.0) 0.5
    fc = base + base * depth * sine(rate)
    y1 = allpass_fc(in, fc)
    y2 = allpass_fc(y1, fc)
    y3 = allpass_fc(y2, fc)
    y4 = allpass_fc(y3, fc)
    out = in * (1.0 - wet_mix) + y4 * wet_mix
}
live -> main -> out
"#;

const SR: u32 = 48_000;

/// One period of the 0.4 Hz LFO. Over a short render the LFO is a straight
/// line, and opposite errors in `depth` and `rate` nearly cancel.
fn stimulus() -> Vec<f32> {
    signals::white_noise(120_000, 1)
}

#[test]
fn phaser_swept_matches_faust_oracle() {
    common::check_emitted("phaser_swept", SRC, SR, &stimulus(), common::GENERAL_DB);
}

/// Negative control: a 1% error in the sweep must score below the gate.
#[test]
fn phaser_swept_oracle_sees_a_one_percent_sweep_error() {
    let label = "phaser_swept control";
    let input = stimulus();
    let faust_src = fugue_validate::to_faust::to_faust(&fugue_compiler::compile(SRC).unwrap()).unwrap();
    let Some(faust_out) = common::faust(label, &faust_src, SR, &input) else { return };
    for (from, to) in [
        ("depth = param.lin(0.0, 1.0) 0.5", "depth = param.lin(0.0, 1.0) 0.505"),
        ("depth = param.lin(0.0, 1.0) 0.5", "depth = param.lin(0.0, 1.0) 0.495"),
        ("0.4Hz", "0.404Hz"),
        ("0.4Hz", "0.396Hz"),
    ] {
        assert_eq!(SRC.matches(from).count(), 1, "{label}: `{from}` must name one literal");
        let mutant = fugue_compiler::compile(&SRC.replace(from, to)).unwrap();
        let snr = snr::snr_db(&faust_out, &common::render(&mutant, SR, &input));
        eprintln!("{label}: {from:?} -> {to:?}, SNR = {snr:.1} dB (needs < {} dB)", common::GENERAL_DB);
        assert!(snr < common::GENERAL_DB, "{label}: the oracle cannot see {from:?} -> {to:?} ({snr:.1} dB)");
    }
}
