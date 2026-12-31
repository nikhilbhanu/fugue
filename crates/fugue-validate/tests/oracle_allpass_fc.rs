//! Faust oracle: `allpass_fc` matches its bilinear-transform Faust
//! emission at ≥120 dB SNR for an impulse input.
//!
//! Both sides compute `k = (tan(π·fc/SR) − 1) / (tan(π·fc/SR) + 1)` from
//! the same parameter. The Faust emission inlines `tan(...)` twice
//! (numerator and denominator), and both copies give the same `k`; it can
//! differ from the stage's in the last bit of `tan`, because the stage
//! calls `fugue_kernel::math::tan` and Faust the platform's.

use fugue_validate::signals;

mod common;

#[test]
fn allpass_fc_matches_faust_oracle() {
    common::check_emitted(
        "allpass_fc (fc=1500Hz)",
        r#"
process main(in: audio) {
    fc = param.lin(20Hz, 20000Hz) 1500Hz
    out = allpass_fc(in, fc)
}
live -> main -> out
"#,
        48_000,
        &signals::impulse(4096),
        common::LTI_DB,
    );
}
