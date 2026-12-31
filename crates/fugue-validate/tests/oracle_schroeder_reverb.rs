//! Faust oracle: canonical Schroeder reverb (4 parallel `delay_fb` combs
//! into 2 series `allpass_1` Schroeder allpasses) matches Faust
//! at ≥140 dB SNR.
//!
//! Both building blocks already pass their own oracle gates: `delay_fb` is
//! a direct kernel-to-`(x+c·_) ~ de.fdelay2` mapping, `allpass_1` is the
//! lattice form covered by `crates/fugue-validate/tests/oracle_*.rs`. The
//! composition is just `+`, `*` and named values.
//!
//! If this fails while the comb/allpass primitives pass independently,
//! the bug is in the lowering of named values or `fugue_validate::to_faust`'s composition
//! emission, not in the reverb topology.

use fugue_validate::signals;

mod common;

const SRC: &str = r#"
process main(in: audio) {
    decay = param.lin(0.0, 1.0) 0.8
    ap_g = param.lin(0.0, 1.0) 0.7
    wet_mix = param.lin(0.0, 1.0) 0.3
    c1 = delay_fb(in, 29.7ms, decay)
    c2 = delay_fb(in, 37.1ms, decay)
    c3 = delay_fb(in, 41.1ms, decay)
    c4 = delay_fb(in, 43.7ms, decay)
    combs = (c1 + c2 + c3 + c4) * 0.25
    ap1 = allpass_1(combs, 5.0ms, ap_g)
    ap2 = allpass_1(ap1, 1.7ms, ap_g)
    out = in * (1.0 - wet_mix) + ap2 * wet_mix
}
live -> main -> out
"#;

#[test]
fn schroeder_reverb_matches_faust_oracle() {
    common::check_emitted("schroeder reverb", SRC, 48_000, &signals::impulse(16384), 140.0);
}
