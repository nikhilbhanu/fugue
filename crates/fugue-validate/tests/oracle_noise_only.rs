//! Regression gate: fugue's `noise` matches Faust's
//! `no.noise_env(seed).noise` sample-for-sample. The two MUST agree
//! exactly because fugue's `NoiseWhite` implements the same LCG Faust
//! ships in `noises.lib` (multiplier 1103515245, RANDMAX = 2^31 - 1,
//! initial state = 0 from `~` feedback). If this divergence regresses,
//! every noise-driven Faust oracle (`oracle_karplus_strong.rs` etc.)
//! breaks downstream — so the noise-only oracle gate is the
//! first-line check.

mod common;

const SR: u32 = 48_000;
const N_SAMPLES: usize = 1024;

#[test]
fn noise_white_seed_42_matches_faust_no_noise_env_42() {
    common::check_emitted(
        "noise-only",
        "process main { out = noise(42) }\nmain -> out",
        SR,
        &[0.0_f32; N_SAMPLES],
        common::GENERAL_DB,
    );
}
