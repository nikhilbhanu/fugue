//! Faust oracle: flanger (`feedback w = x + fbk · delay_mod(w, …)`)
//! matches Faust at ≥140 dB SNR.
//!
//! Topology: a named feedback binding wraps `delay_mod`. This
//! exercises `feedback` lowering interacting with `delay_mod`'s LFO
//! state on both backends.
//!
//! The single-body `feedback` form computes `w[t]` directly, so the
//! `delay_mod` inside the body runs at outer time `t` with no
//! clock offset — matching Faust's `body ~ _`, where the body (and its
//! `ba.time`) is also evaluated at `t`.

use fugue_validate::signals;

mod common;

const SRC: &str = r#"
process main(in: audio) {
    base = param.lin(0ms, 100ms) 3ms
    depth = param.lin(0ms, 100ms) 1.5ms
    rate = param.lin(0Hz, 20Hz) 0.3Hz
    fbk = param.lin(0.0, 1.0) 0.6
    wet_mix = param.lin(0.0, 1.0) 0.5
    feedback w = in + fbk * delay_mod(w, base, depth, rate)
    out = in * (1.0 - wet_mix) + w * wet_mix
}
live -> main -> out
"#;

#[test]
fn flanger_matches_faust_oracle() {
    common::check_emitted("flanger", SRC, 48_000, &signals::impulse(8192), 140.0);
}
