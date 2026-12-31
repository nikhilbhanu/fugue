//! The interpreter (`fugue_eval::Engine`) matches Faust at its tier
//! on gate-free, input-driven patches: fugue source → fugue-module → Engine →
//! audio output ≅ Faust reference.
//!
//! Covers onepole_lp and IR-primitive math; saw, lpf, `@`, allpass_1 and
//! delay_fb are covered by `oracle_synth`, `oracle_delay` and
//! `oracle_delay_family` through the same interpreter. Gate-driven
//! patches need a Faust source rewrite to pre-bake the trigger; deferred
//! until faust_render gets a param-override API.

use fugue_compiler::compile;
use fugue_validate::signals;
use fugue_validate::to_faust::to_faust;

mod common;

const SR: u32 = 48_000;
const N: usize = 4096;

// ─────────────────────────────────────────────────────────────────────────────
// Filters on impulse
// ─────────────────────────────────────────────────────────────────────────────

#[test]
fn interpreter_onepole_lp_matches_faust() {
    let src = r#"
process main(in: audio) {
    c = param.lin(0.0, 0.999) 0.5
    out = onepole_lp(in, c)
}
live -> main -> out
"#;
    common::check_emitted("interp.onepole_lp(impulse, c=0.5)", src, SR, &signals::impulse(N), common::LTI_DB);
}

// ─────────────────────────────────────────────────────────────────────────────
// IR-primitive math (`floor` included), comparisons and `sr` (the number 48000 at any rate), at 44.1 kHz.
// ─────────────────────────────────────────────────────────────────────────────

#[test]
fn interpreter_prim_math_and_sr_match_faust() {
    let src = r#"
process main(in: audio) {
    m = abs(in) + sqrt(abs(in)) + ln(1.0 + abs(in)) + tan(in * 0.5) + pow(abs(in), 1.5)
    k = (in > 0.1) + (in < -0.1) - (in >= 0.5) + (in <= 0.0) + min(in, 0.3) + max(in, -0.3) + floor(in * 4.0)
    out = m + k + 720Hz / sr
}
live -> main -> out
"#;
    let lowered = compile(src).unwrap();
    let faust_src = to_faust(&lowered).unwrap();
    for piece in ["abs(", "floor(", "sqrt(", "log(", "tan(", " ^ ", " > ", "48000"] {
        assert!(faust_src.contains(piece), "missing `{piece}` in:\n{faust_src}");
    }
    let label = "interp.prim_math";
    let sr = 44_100;
    let input = signals::white_noise(N, 7);
    let Some(faust_out) = common::faust(label, &faust_src, sr, &input) else { return };
    common::assert_snr(label, &common::render(&lowered, sr, &input), &faust_out, common::GENERAL_DB, &faust_src);
}
