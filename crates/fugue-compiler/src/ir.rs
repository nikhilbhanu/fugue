//! The checker's types: [`Ty`] and the stage signature [`StageSig`].
//!
//! The type lattice is flat: `Gate`, `Trig` and `Quantity(Monomial)` (with the
//! dimensionless monomial standing in for `Real`). There is no separate
//! `Audio` type — audio signals are sample-streams of typed quantities, and
//! the streaming nature is a property of execution, not of the type.

use alloc::{string::{String, ToString}, vec::Vec};
use crate::units::Monomial;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum Ty {
    /// A 0 / 1 level held while a note sounds: the `gate` port. Cannot smooth.
    Gate,
    /// A one-sample impulse at each onset: the `trig` port. Cannot smooth.
    Trig,
    /// Unit-tagged scalar/sample. `Quantity(Monomial::DIMLESS)` is `Real`.
    Quantity(Monomial),
}

impl Ty {
    pub const REAL: Self = Self::Quantity(Monomial::DIMLESS);
    pub const FREQ: Self = Self::Quantity(Monomial::HZ);
    pub const TIME: Self = Self::Quantity(Monomial::S);

    /// What it is in arithmetic, where a gate and a strike are 1 or 0.
    pub fn number(self) -> Self {
        if matches!(self, Self::Quantity(_)) { self } else { Self::REAL }
    }

    /// Whether dB is any part of the unit.
    pub fn in_db(&self) -> bool {
        matches!(self, Self::Quantity(m) if m.exps.iter().zip(Monomial::DB.exps).any(|(&e, db)| e * db != 0))
    }
}

impl core::fmt::Display for Ty {
    fn fmt(&self, f: &mut core::fmt::Formatter<'_>) -> core::fmt::Result {
        match self {
            Ty::Gate => f.write_str("Gate"),
            Ty::Trig => f.write_str("Trig"),
            Ty::Quantity(m) => {
                if m.is_dimless() {
                    f.write_str("Real")
                } else {
                    write!(f, "Quantity<{m}>")
                }
            }
        }
    }
}

/// The signature of a stage that ships with fugue. `|>` supplies the first
/// argument.
#[derive(Debug, Clone)]
pub struct StageSig {
    /// Each argument's name and type, in call order.
    pub args: Vec<(&'static str, Ty)>,
    pub result: Ty,
}

impl StageSig {
    /// The call as a user writes it, each argument carrying its unit:
    /// `adsr(attack:s, …)`, or `|> lpf(fc:Hz, q)` when the pipe supplies the
    /// first argument. The cheat sheet and the arity errors both print this.
    pub fn call(&self, name: &str, piped: bool) -> String {
        let args: Vec<String> = self.args[usize::from(piped)..]
            .iter()
            .map(|(arg, ty)| match ty {
                Ty::Quantity(m) if !m.is_dimless() => format!("{arg}:{m}"),
                _ => arg.to_string(),
            })
            .collect();
        format!("{}{name}({})", if piped { "|> " } else { "" }, args.join(", "))
    }
}
