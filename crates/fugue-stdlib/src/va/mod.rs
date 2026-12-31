//! `fugue_stdlib::va` — Layer-1 virtual-analog DSP primitives.
//!
//! Stages in `fugue-stdlib` (Layer-2) compose these primitives into
//! finished filters/oscillators/envelopes; the Layer-1 primitives
//! themselves are the algebraic ground floor below Layer-2 and above
//! the kernel's pure-algebra operators.
//!
//! ## The shipping primitives
//!
//! | Name | Shape | Purpose |
//! |---|---|---|
//! | [`ZdfSolve<T, X, IN, OUT>`](zdf_solve::ZdfSolve) | `Sf<IN, OUT>` | Closed-form resolver for instantaneously-coupled feedback. Topology trait powers the Moog ladder (the plain SVF uses the kernel's `Svf`). |
//! | [`StateSpace<X, IN, OUT>`](state_space::StateSpace) | `Sf<IN, OUT>` | General LTI state-space block, behind the `peak` stage via [`state_space::biquad_tdf2_matrices`]. |

pub mod state_space;
pub mod zdf_solve;

pub use state_space::{StateSpace, biquad_tdf2_matrices};
pub use zdf_solve::{LadderTopo, ZdfSolve};
