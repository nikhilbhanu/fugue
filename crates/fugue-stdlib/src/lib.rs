//! fugue stdlib.
//!
//! Each module exposes Rust structs that implement `fugue_kernel::Sf<IN, OUT>`.
//! The [`registry`] maps stage names from fugue source (e.g., `saw(freq)`)
//! to these structs; the `fugue-eval` interpreter builds them via
//! [`registry::build_stage`].
//!
//! Every stage is plain `f32` implementing `fugue_kernel::Sf<IN, OUT>`.

#![cfg_attr(not(any(test, feature = "std")), no_std)]
#![cfg_attr(not(test), warn(clippy::std_instead_of_core, clippy::std_instead_of_alloc, clippy::alloc_instead_of_core))]
#![cfg_attr(not(test), deny(clippy::indexing_slicing, clippy::string_slice, clippy::unwrap_used, clippy::expect_used, clippy::panic, clippy::unreachable))]
#![forbid(unsafe_code)]

extern crate alloc;

pub mod adsr;
pub mod allpass_fc;
pub mod binaural;
mod coef;
pub mod comp_gain;
pub mod dc_block;
pub mod declare;
pub mod dynamics;
pub mod env;
pub mod envelopes;
pub mod fdn8;
pub mod filters;
pub mod karplus;
pub mod ladder;
pub mod math;
pub mod midi;
pub mod mix;
pub mod modulated_delay;
pub mod modulation;
pub mod noise;
pub mod saw_naive;
pub mod sine;
pub mod pulse_tri;
pub mod peak;
pub mod phaser;
pub mod phasor;
pub mod pink_noise;
pub mod registry;
pub mod saw_blep;
pub mod smooth;
pub mod square_blep;
pub mod stage;
pub mod stages;
pub mod scan;
pub mod tape;
pub mod tape_sat;
pub mod thiran_delay;
pub mod tremolo;
pub mod va;

// Re-export at crate root.
pub use adsr::Adsr;
pub use allpass_fc::AllpassFc;
pub use comp_gain::CompGain;
pub use dc_block::DcBlock;
pub use dynamics::TanhDrive;
pub use env::Ar;
pub use envelopes::EnvFollow;
pub use fdn8::Fdn8;
pub use binaural::BinauralEar;
pub use filters::OnePoleLp;
pub use karplus::Karplus;
pub use ladder::Ladder;
pub use math::{Cos, Exp, Sin};
pub use modulated_delay::ModulatedDelay;
pub use modulation::{Chorus, Flanger, Vibrato};
pub use noise::NoiseWhite;
pub use saw_naive::SawNaive;
pub use sine::Sine;
pub use pulse_tri::{Pulse, Tri};
pub use peak::PeakEq;
pub use phaser::Phaser;
pub use phasor::Phasor;
pub use pink_noise::PinkNoise;
pub use saw_blep::SawBlep;
pub use smooth::Smooth;
pub use square_blep::SquareBlep;
pub use scan::Scan;
pub use tape::Tape;
pub use tape_sat::TapeSat;
pub use thiran_delay::ThiranDelay;
pub use tremolo::Tremolo;
