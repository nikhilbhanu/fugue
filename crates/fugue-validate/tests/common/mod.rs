//! Shared by the oracle tests: render a compiled patch through the
//! interpreter (`fugue_eval::Engine`, the engine that ships), render the
//! Faust reference, and compare the two.
//!
//! When `faust2sndfile` is not on `PATH` an oracle test is SKIPPED, not
//! passed: it says so on stderr past cargo's output capture, and it fails
//! outright when `FUGUE_REQUIRE_FAUST` is set (the K-Oracle gate sets
//! it, so a missing Faust can never turn the gate green).

#![allow(dead_code)] // each test binary uses its own subset

use std::io::Write;

use fugue_compiler::lower::LoweredPatch;
use fugue_eval::Engine;
use fugue_validate::{faust_oracle, snr};

/// The general tier: every stage against its Faust reference (CLAUDE.md, principle 1).
pub const GENERAL_DB: f32 = 100.0;
/// The declared-LTI tier: a linear time-invariant stage on an impulse.
pub const LTI_DB: f32 = 120.0;
/// A resonant filter whose coefficient is `tan` in `f32`: one last bit of it is 116.5 dB under the
/// filter at 1200 Hz, where the `f64` `tan` read 126.6 (docs/DIVERGENCES.md, the transcendentals' row).
pub const F32_TAN_DB: f32 = 110.0;

/// Render `lowered` at `sr` for `input.len()` samples, the way a host does, and
/// collect output 0. A patch with inputs gets the sample on every input.
///
/// The engine computes a node for up to 32 samples at a time, so a block of 109
/// is three full runs and a short one of 13; the last block is what is left.
pub fn render(lowered: &LoweredPatch, sr: u32, input: &[f32]) -> Vec<f32> {
    let mut engine = Engine::build(&lowered.ir, sr as f32).expect("engine build");
    let (ins, outs) = (engine.input_arity(), engine.output_arity());
    let mut out = Vec::with_capacity(input.len());
    for block in input.chunks(109) {
        let frames: Vec<f32> = block.iter().flat_map(|&x| std::iter::repeat_n(x, ins)).collect();
        let mut buf = vec![0.0_f32; block.len() * outs];
        engine.step_block(&frames, &mut buf, block.len());
        out.extend(buf.iter().step_by(outs));
    }
    out
}

/// Render `faust_src` against `input`; `None` when Faust is missing and
/// `FUGUE_REQUIRE_FAUST` is unset (the caller returns early: SKIPPED).
pub fn faust(label: &str, faust_src: &str, sr: u32, input: &[f32]) -> Option<Vec<f32>> {
    rendered(label, faust_src, faust_oracle::faust_render(faust_src, sr, input))
}

/// [`faust`] in double precision.
pub fn faust_double(label: &str, faust_src: &str, sr: u32, input: &[f32]) -> Option<Vec<f32>> {
    rendered(label, faust_src, faust_oracle::faust_render_double(faust_src, sr, input))
}

fn rendered(label: &str, faust_src: &str, out: Result<Vec<f32>, faust_oracle::OracleError>) -> Option<Vec<f32>> {
    match out {
        Ok(out) => Some(out),
        Err(faust_oracle::OracleError::FaustNotInstalled) => {
            if std::env::var_os("FUGUE_REQUIRE_FAUST").is_some() {
                panic!("{label}: FUGUE_REQUIRE_FAUST is set and faust2sndfile is not on PATH");
            }
            // Straight to the stream: cargo's test harness captures
            // `eprintln!`, so a skip printed that way would never be seen.
            let _ = writeln!(
                std::io::stderr(),
                "SKIPPED {label}: faust2sndfile not on PATH (brew install faust libsndfile lame)"
            );
            None
        }
        Err(e) => panic!("{label}: oracle pipeline failed: {e}\n--- Faust ---\n{faust_src}"),
    }
}

/// SNR of `fugue_out` against `faust_out`, printed, and asserted to be at least
/// `min_db`. The two must be the same length: Faust renders as many samples as
/// it is given, so a short one is a render that stopped, not a shorter test.
pub fn assert_snr(label: &str, fugue_out: &[f32], faust_out: &[f32], min_db: f32, faust_src: &str) -> f32 {
    let n = faust_out.len();
    assert!(fugue_out.len() == n, "{label}: {} samples from fugue and {n} from Faust\n--- Faust ---\n{faust_src}", fugue_out.len());
    assert!(n > 0, "{label}: nothing to compare");
    assert!(
        faust_out.iter().any(|&x| x != 0.0),
        "{label}: the Faust reference is silent; an SNR against silence proves nothing\n--- Faust ---\n{faust_src}"
    );
    let snr = snr::snr_db(faust_out, fugue_out);
    eprintln!("{label}: {n} samples, SNR = {snr:.1} dB (needs {min_db} dB)");
    assert!(
        snr >= min_db,
        "{label}: SNR {snr:.1} dB is below {min_db} dB\n--- Faust ---\n{faust_src}"
    );
    snr
}

/// The whole round trip for a patch `to_faust` can emit: compile `src`,
/// render it through the engine and through Faust, assert the SNR.
pub fn check_emitted(label: &str, src: &str, sr: u32, input: &[f32], min_db: f32) {
    let lowered = fugue_compiler::compile(src).expect("fugue compile");
    let faust_src = fugue_validate::to_faust::to_faust(&lowered).expect("translate to Faust");
    let fugue_out = render(&lowered, sr, input);
    let Some(faust_out) = faust(label, &faust_src, sr, input) else { return };
    assert_snr(label, &fugue_out, &faust_out, min_db, &faust_src);
}
