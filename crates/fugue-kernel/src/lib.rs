//! **fugue-kernel** — the Faust box algebra as a traced symmetric monoidal category in Rust.
//!
//! Processors are Mealy coalgebras `Sf<IN, OUT>` over `f32` samples; the kernel ships
//! the trace (one-sample feedback) and a few primitives.
//!
//! Unguarded recursion is a type error: `Rec` mandates the z⁻¹ guard at the type level.
//!
//! After Y. Orlarey, D. Fober and S. Letz, *An Algebra for Block Diagram Languages* (ICMC 2002).
//!
//! # Layout
//!
//! - [`core`] — the interface every consumer touches. [`Sf`], [`Rec`], [`RecBody`].
//! - [`prim`] — concrete primitives stdlib stages embed. Fractional
//!   delay, feedback comb, all-pass section.
//! - Sibling modules: [`filters`], [`smooth`], [`svf`].
//! - [`math`] — the transcendental functions every stage and the engine call,
//!   the same bits on every platform.
//!
//! Composition (sequence, parallel, split) is not spelled here: it lives in
//! the `fugue-module` graph the front end builds.

#![cfg_attr(not(any(test, feature = "std")), no_std)]
#![cfg_attr(not(test), warn(clippy::std_instead_of_core, clippy::std_instead_of_alloc, clippy::alloc_instead_of_core))]
#![cfg_attr(not(test), deny(clippy::indexing_slicing, clippy::string_slice, clippy::unwrap_used, clippy::expect_used, clippy::panic, clippy::unreachable))]
#![forbid(unsafe_code)]

extern crate alloc;

pub mod core;
pub mod filters;
pub mod math;
pub mod prim;
pub mod smooth;
pub mod svf;

// ── Public re-exports ──────────────────────────────────────────────────────

pub use crate::core::{Rec, RecBody, Sf};

pub use crate::prim::{Allpass1, DelayFb, DelayFractional, Ring, Tap};
