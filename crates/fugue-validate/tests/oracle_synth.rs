//! Oracle the synth chain piece by piece.
//!
//! `saw → lpf → tanh` is a basic subtractive voice. We compare
//! fugue's output against Faust at each link so divergences localise.
//! The AR envelope and `mul` are excluded from this file because the
//! gate signalling differs between fugue (param-driven) and Faust
//! (positional-input-driven) and would dominate any SNR measurement.
//!
//! Each test prints its SNR with `eprintln!` so a failing run shows the
//! actual divergence number, not just a pass/fail.

use fugue_validate::signals;

mod common;

const SR: u32 = 48_000;
const N: usize = 4096;

// ─── 1. Pure saw ──────────────────────────────────────────────────────────

#[test]
fn saw_220_matches_faust() {
    // saw has 0 inputs; only the length of the input matters.
    common::check_emitted(
        "saw_naive(220Hz)",
        "process main { out = saw_naive(220Hz) }\nmain -> out",
        SR,
        &[0.0_f32; N],
        common::GENERAL_DB,
    );
}

// ─── 2. lpf: a diagnostic matrix ─────────────────────────────────────
//
// An impulse at two settings, then a saw, to localise a divergence
// between fugue's TPT-SVF and Faust's `fi.svf.lp`.

#[test]
fn low_pass_impulse_q707_matches_faust() {
    // Cleanest case: impulse input, no resonance. If this diverges, the
    // SVF math fundamentally differs.
    let src = r#"
process main(in: audio) {
    fc = param.lin(20Hz, 20000Hz) 2000Hz
    q  = param.lin(0.1, 10.0) 0.707
    out = lpf(in, fc, q)
}
live -> main -> out
"#;
    common::check_emitted("LP(fc=2k, q=0.707) impulse", src, SR, &signals::impulse(N), common::LTI_DB);
}

#[test]
fn low_pass_impulse_q15_matches_faust() {
    // Resonant Q with impulse input: resonance amplifies float-op-ordering
    // noise, so this is the harder twin of the q707 case. A linear filter on
    // an impulse is the declared-LTI tier; held to `F32_TAN_DB` since `tan` is a short `f32` formula.
    let src = r#"
process main(in: audio) {
    fc = param.lin(20Hz, 20000Hz) 1200Hz
    q  = param.lin(0.1, 10.0) 1.5
    out = lpf(in, fc, q)
}
live -> main -> out
"#;
    common::check_emitted("LP(fc=1.2k, q=1.5) impulse", src, SR, &signals::impulse(N), common::F32_TAN_DB);
}

#[test]
fn saw_then_low_pass_q15_continuous() {
    // A resonant filter fed a continuous saw.
    let src = r#"
process main {
    fc = param.lin(20Hz, 20000Hz) 1200Hz
    q  = param.lin(0.1, 10.0) 1.5
    out = saw_naive(220Hz) |> lpf(fc, q)
}
main -> out
"#;
    common::check_emitted("saw → LP(fc=1.2k, q=1.5)", src, SR, &[0.0_f32; N], common::LTI_DB);
}

// ─── 3. Pure tanh waveshaper ──────────────────────────────────────────────
//
// Stateless and bounded — no accumulating divergence to fight. We drive
// with a saw input (built externally) so the test stays focused on the
// shaper alone, not the saw → shaper interaction.

#[test]
fn tanh_drive_matches_faust() {
    let src = r#"
process main(in: audio) {
    drive = param.lin(0.1, 10.0) 1.5
    out = tanh(in, drive)
}
live -> main -> out
"#;
    // Saw-shaped input via fugue's signals helper isn't there; emit one
    // inline. A shared test-signal helper is deferred.
    let input: Vec<f32> = (0..N)
        .map(|i| {
            let phase = (220.0 * i as f32 / SR as f32).fract();
            2.0 * phase - 1.0
        })
        .collect();
    common::check_emitted("tanh(saw, 1.5)", src, SR, &input, common::GENERAL_DB);
}
