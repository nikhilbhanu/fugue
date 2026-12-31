//! `fugue-validate` — the validation harness for fugue patches.
//!
//! The load-bearing slice: standard test signals, SNR comparison, and a
//! Faust reference oracle that renders a `.dsp` source
//! offline through `faust2sndfile`. With these three pieces, any fugue
//! patch with a Faust analog can be measured against the canonical
//! reference for the same input.
//!
//! ## Quick start
//!
//! ```no_run
//! use fugue_validate::{faust_oracle, signals, snr, to_faust::to_faust};
//!
//! let patch = fugue_compiler::compile("process main(in: audio) { out = @4(in) }\nlive -> main -> out").unwrap();
//! let input = signals::impulse(1024);
//! let faust_out = faust_oracle::faust_render(&to_faust(&patch).unwrap(), 48_000, &input)?;
//!
//! let mut engine = fugue_eval::Engine::build(&patch.ir, 48_000.0).unwrap();
//! let mut fugue_out = vec![0.0_f32; input.len()];
//! engine.step_block(&input, &mut fugue_out, input.len());
//!
//! assert!(snr::snr_db(&faust_out, &fugue_out) > 120.0);
//! # Ok::<(), faust_oracle::OracleError>(())
//! ```

pub mod faust_oracle;
pub mod signals;
pub mod snr;
pub mod to_faust;
