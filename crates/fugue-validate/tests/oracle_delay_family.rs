//! Faust oracle: the three stdlib stages built on `DelayFractional`
//! match Faust at ≥120 dB SNR for an impulse input.
//!
//! - `delay_fb`  = `(x + coef * _) ~ de.fdelay2(N, time*SR)`
//! - `comb_ff`   = `x + coef * (x : de.fdelay2(N, time*SR))`
//! - `allpass_1` = lattice-form Schroeder allpass realising
//!   `H(z) = (-c + z^{-D-1}) / (1 - c · z^{-D-1})`
//!
//! All three reduce to a fractional delay plus simple algebra, so the same
//! oracle pipeline used for `delay` carries over: render the Faust
//! source via `faust2sndfile`, compare sample-by-sample.
//!
//! Time literals are picked to land on integer sample counts at sr = 48 kHz
//! (e.g. 4 ms → 192 samples). At integer D the Lagrange-2 stencil collapses
//! to a pure delay on both sides, so the comparison is exact rather than
//! "exact within Lagrange-weight rounding."

use fugue_validate::signals;

mod common;

// ─── delay_fb ──────────────────────────────────────────────────────────────

#[test]
fn delay_fb_matches_faust_oracle() {
    common::check_emitted(
        "delay_fb (t=4ms, c=0.6)",
        r#"
process main(in: audio) {
    t = param.lin(0ms, 100ms) 4ms
    c = param.lin(0.0, 0.95) 0.6
    out = delay_fb(in, t, c)
}
live -> main -> out
"#,
        48_000,
        &signals::impulse(4096),
        common::LTI_DB,
    );
}

// ─── comb_ff ───────────────────────────────────────────────────────────────

#[test]
fn comb_ff_matches_faust_oracle() {
    common::check_emitted(
        "comb_ff (t=5ms, c=0.5)",
        r#"
process main(in: audio) {
    t = param.lin(0ms, 100ms) 5ms
    c = param.lin(0.0, 0.99) 0.5
    out = comb_ff(in, t, c)
}
live -> main -> out
"#,
        48_000,
        &signals::impulse(2048),
        common::LTI_DB,
    );
}

// ─── allpass_1 ─────────────────────────────────────────────────────────────

#[test]
fn allpass_1_matches_faust_oracle() {
    common::check_emitted(
        "allpass_1 (t=2ms, c=0.4)",
        r#"
process main(in: audio) {
    t = param.lin(0ms, 100ms) 2ms
    c = param.lin(0.0, 0.9) 0.4
    out = allpass_1(in, t, c)
}
live -> main -> out
"#,
        48_000,
        &signals::impulse(4096),
        common::LTI_DB,
    );
}
