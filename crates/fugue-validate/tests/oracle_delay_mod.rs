//! Faust oracle: `delay_mod` matches Faust `de.fdelay2` at ≥140 dB SNR
//! for an impulse input.
//!
//! The kernel-body is hand-aligned to Faust's compiler-optimized operand
//! grouping of the delay value, `SR * (base + depth * sin)`: Faust's IR
//! optimizer factors SR through the addition, so even if we emit
//! `base*SR + depth*SR*sin` Faust folds it back to the post-scaled form.

use fugue_validate::signals;

mod common;

#[test]
fn delay_mod_matches_faust_oracle() {
    // Below 140 dB means the kernel's operand order has drifted from
    // Faust's optimizer-canonical grouping.
    common::check_emitted(
        "delay_mod (base=8ms, depth=2ms, rate=4Hz)",
        r#"
process main(in: audio) {
    base = param.lin(0ms, 100ms) 8ms
    depth = param.lin(0ms, 100ms) 2ms
    rate = param.lin(0Hz, 20Hz) 4Hz
    out = delay_mod(in, base, depth, rate)
}
live -> main -> out
"#,
        48_000,
        &signals::impulse(8192),
        140.0,
    );
}
