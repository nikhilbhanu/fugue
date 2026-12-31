//! Faust oracle: 8-line FDN reverb (`fdn8`) matches a
//! hand-rolled Faust target at the 120 dB declared-LTI tier.
//!
//! Why not to the bit: the kernel multiplies the 1/√8 Hadamard
//! normalization through a chain of 8-way feedback delays with one-pole
//! damping. Even with operand-order matching, the cross-coupled feedback
//! amplifies ≤1 ULP per-step rounding drift over the reverb tail, so
//! per-sample bit-exactness against Faust's compiled form isn't realistic.
//!
//! What this test verifies: the cross-coupled topology, the Hadamard sign
//! pattern, the per-line `fi.lowpass1` coefficient form, the 1/√8 scale
//! factor, and the 0.125 output averaging all line up between the kernel
//! and Faust's compiled C++. Drift below 120 dB would indicate a real
//! topology mismatch (wrong sign in row k, missing scale, off-by-one
//! delay, etc.) rather than an arithmetic-order effect.

use fugue_validate::signals;

mod common;

const SRC: &str = r#"
process main(in: audio) {
    room_size = param.lin(0.1, 5.0) 1.2
    damp = param.lin(20Hz, 20000Hz) 5000Hz
    fbk = param.lin(0.0, 1.0) 0.85
    wet_mix = param.lin(0.0, 1.0) 0.5
    wet = fdn8(in, room_size, damp, fbk)
    out = in * (1.0 - wet_mix) + wet * wet_mix
}
live -> main -> out
"#;

#[test]
fn fdn8_matches_faust_oracle() {
    common::check_emitted("fdn8", SRC, 48_000, &signals::impulse(16384), common::LTI_DB);
}
