//! Faust oracle for the frequency-shifter echo chain (examples/effects/frequency-shifter.fugue).
//!
//! frequency-shifter.fugue is a `voice + score` patch, which doesn't round-trip through
//! `fugue_validate::to_faust` (Faust has no concept of pattern-driven gates). This
//! test extracts the *effect chain* — Hilbert pair → SSB carrier mix →
//! feedback delay → wet/dry — into a plain `process(x)` form and oracles
//! that against Faust. The source generator (saw chord + AR + ladder)
//! is replaced by the test input; those stages are covered by
//! oracle_stages.
//!
//! Pass criterion: ≥100 dB SNR (the 100 dB general gate). The chain
//! is a composition of `allpass_fc`, `sine`, `delay_fb`, and pure
//! arithmetic — each primitive has its own dedicated oracle, so anything
//! lower than 100 dB here is a composition / lowering bug, not a primitive
//! divergence.
//!
//! Note: this oracle verifies that fugue's runtime of the effect chain
//! matches Faust's emission of the *same* chain. It does *not* validate
//! the Hilbert-pair design quality (the 90° differential phase target);
//! that's an analytic test, not an oracle test. Both fugue and Faust will
//! produce identical (bad) output if the design is bad.

use fugue_validate::signals;

mod common;

const SRC: &str = r#"
process main(in: audio) {
    shift = param.lin(20Hz, 200Hz) 47Hz
    echo_time = param.lin(0ms, 1000ms) 280ms
    echo_fb = param.lin(0.0, 1.0) 0.62
    sideband = param.lin(0.0, 1.0) 0.95
    wet = param.lin(0.0, 1.0) 0.78
    xi = in
        |> allpass_fc(52Hz)
        |> allpass_fc(146Hz)
        |> allpass_fc(480Hz)
        |> allpass_fc(1.7kHz)
        |> allpass_fc(5.7kHz)
        |> allpass_fc(19kHz)
    xq = in
        |> allpass_fc(21Hz)
        |> allpass_fc(72Hz)
        |> allpass_fc(300Hz)
        |> allpass_fc(890Hz)
        |> allpass_fc(3.2kHz)
        |> allpass_fc(10kHz)
    s_car = sine(shift)
    c_car = s_car |> allpass_fc(shift)
    sb = 1.0 - 2.0 * sideband
    shifted = xq * s_car * sb - xi * c_car
    echo = delay_fb(shifted * 0.9, echo_time, echo_fb)
    out = in * (1.0 - wet) + echo * wet
}
live -> main -> out
"#;

#[test]
fn frequency_shifter_chain_matches_faust_oracle() {
    // 32k samples @ 48 kHz ≈ 680 ms — long enough for the 280 ms delay
    // tap to wrap around twice, exercising the recursive feedback path.
    common::check_emitted("frequency shifter chain", SRC, 48_000, &signals::impulse(32_768), common::GENERAL_DB);
}
