//! Faust oracle: `delay_thiran` matches `de.fdelay1a` at ≥120 dB SNR for an
//! impulse input. The kernel impl follows Faust's `fdelay1a` (`delays.lib`)
//! step for step (same `o =
//! 0.49999`, same `eta = (1 − fd)/(1 + fd)`, same difference equation), so
//! the oracle is exercising "did the Rust drift from it" rather than
//! "do these two algorithms agree at all."
//!
//! The delays are off a whole sample, one on each side of the allpass: its
//! coefficient `eta` is −1/6 at 5.3 ms (254.4 samples, `fd` 1.4) and +0.22 at
//! 5.305 ms (254.64 samples, `fd` 0.64). On a whole number of samples, such as
//! 4 ms, `fd` is 1 to within rounding and `eta` about 1e-5: a plain delay, and
//! a formula that is wrong anywhere else still gives the right one there.

use fugue_validate::signals;

mod common;

#[test]
fn delay_thiran_matches_faust_oracle() {
    for t in ["5.3ms", "5.305ms"] {
        common::check_emitted(
            &format!("delay_thiran (t={t})"),
            &format!("process main(in: audio) {{\n    t = param.lin(0ms, 100ms) {t}\n    out = delay_thiran(in, t)\n}}\nlive -> main -> out\n"),
            48_000,
            &signals::impulse(4096),
            common::LTI_DB,
        );
    }
}
