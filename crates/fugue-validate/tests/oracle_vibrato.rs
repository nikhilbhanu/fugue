//! Faust oracle: vibrato (`delay(x, base + depth · sine(rate))`)
//! matches Faust at ≥140 dB SNR.
//!
//! Composition of `sine`, arithmetic, and `delay`. The interesting thing here is
//! the `Time + Real · Time` dimensional arithmetic flowing into
//! `delay`'s time port — exercises the surface type system's
//! quantity algebra end-to-end. If this passes while
//! `oracle_delay_mod` also passes, then vibrato-via-primitives and
//! vibrato-via-`delay_mod` are interchangeable surface forms.

use fugue_validate::signals;

mod common;

const SRC: &str = r#"
process main(in: audio) {
    base = param.lin(0ms, 100ms) 6ms
    depth = param.lin(0ms, 100ms) 2ms
    rate = param.lin(0Hz, 100Hz) 6Hz
    d = base + depth * sine(rate)
    out = delay(in, d)
}
live -> main -> out
"#;

#[test]
fn vibrato_matches_faust_oracle() {
    common::check_emitted("vibrato", SRC, 48_000, &signals::impulse(8192), 140.0);
}
