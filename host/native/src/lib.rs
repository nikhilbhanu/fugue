//! `fugue-host` — the native player for fugue patches.
//!
//! Bridges fugue patches to [`cpal`] so the user can run
//! `cargo run --release -p fugue-host --bin fugue-play examples/synths/filtered-saw.fugue`
//! and hear the patch through their default audio output, or render it to a
//! WAV file with `--render`.
//!
//! A `.fugue` source file is compiled to a `fugue_module::Module`, built into a
//! `fugue_eval::arrangement::ArrangementEngine` (the engine the browser
//! runs), driven from a cpal audio callback, and rebuilt on save.
//! [`play::play_fugue_file`] does all of this; [`play::render_fugue_file`]
//! is the offline twin.

pub mod fits;
pub mod load;
pub mod midi;
pub mod play;
pub mod rt_effect;
pub mod swap;
