//! Faust oracle: a hand-built Karplus-Strong loop (`noise(42)` plus `@218`
//! and `onepole_lp` in a `feedback` binding) matches Faust at two `decay`
//! values, 0.90 and 0.95. It does not exercise the `karplus` stage.
//!
//! Pre-condition for sample-match: fugue's `noise` uses the same
//! linear-congruential generator Faust's `noises.lib` ships
//! (`noise_env(seed)` recurrence
//! `state[n] = state[n-1] * 1103515245 + seed`, output
//! `state[n] / 2147483647.0`). `fugue_validate::to_faust` emits
//! `no.noise_env(seed).noise` so the seed flows through.

mod common;

const SR: u32 = 48_000;
/// Long enough to ring through several feedback periods of the
/// `@218`-sample delay line (about 37 cycles). The decay
/// difference shows up as a spectral shift in the tail.
const N_SAMPLES: usize = 8192;

/// KS-loop source, driven by a constant noise stream rather than a gated
/// burst: a `Bool` gate param emits as Faust's `checkbox`, which defaults to
/// false, so the Faust render of a gated pluck would be silent.
fn ks_source(decay: f32) -> String {
    format!(
        "process main {{\n\
        \x20   decay = param.lin(0.5, 0.99) {decay}\n\
        \x20   feedback y = noise(42) + (@218(y) |> onepole_lp(decay))\n\
        \x20   out = y\n\
         }}\n\
         main -> out\n",
    )
}

fn assert_matches_faust(decay: f32) {
    let label = format!("karplus_strong(decay={decay})");
    common::check_emitted(&label, &ks_source(decay), SR, &[0.0_f32; N_SAMPLES], common::GENERAL_DB);
}

#[test]
fn ks_loop_decay_090_matches_faust() {
    assert_matches_faust(0.90);
}

#[test]
fn ks_loop_decay_095_matches_faust() {
    assert_matches_faust(0.95);
}
