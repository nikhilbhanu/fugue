//! Units of measure for fugue.
//!
//! A `Monomial` is `Hz^a · dB^b` with integer exponents. Multiplying
//! quantities adds exponents and dividing subtracts them. A second is `Hz^-1`,
//! so `1 / bar` is a rate and `1kHz * 2ms` a plain number.
//! Dimensionless is the zero exponent vector.
//!
//! The suffixes a literal can carry: `Hz`/`kHz`, `s`/`ms`/`us`, `dB`
//! (`bpm` is the tempo's alone). Fractional exponents are
//! not supported — every unit a user can express is a monomial of integer
//! powers.

#![allow(clippy::should_implement_trait)] // `Monomial::mul`/`div` are unit ops, not core::ops::*
#![allow(clippy::needless_range_loop)] // exponent loops are clearer indexed

use crate::token::UnitSuffix;

/// Number of base units. Keep in sync with `BASE_NAMES`.
pub const N_BASES: usize = 2;

/// Pretty-print names for each base, in the order of `Monomial::exps`.
pub const BASE_NAMES: [&str; N_BASES] = ["Hz", "dB"];

/// Powers stop here: far past any that means something, and few enough to try.
const MAX_EXP: i32 = 64;

/// A unit monomial: integer exponents over the base units.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Default)]
pub struct Monomial {
    pub exps: [i32; N_BASES],
}

impl Monomial {
    pub const DIMLESS: Self = Self { exps: [0; N_BASES] };
    pub const HZ: Self = Self::base(0, 1);
    pub const S: Self = Self::base(0, -1);
    pub const DB: Self = Self::base(1, 1);

    const fn base(i: usize, exp: i32) -> Self {
        let mut exps = [0; N_BASES];
        exps[i] = exp;
        Self { exps }
    }

    /// Convert a literal's [`UnitSuffix`] to its type-system `Monomial`.
    /// `bpm` is a transport unit, not a type-system base — it has no
    /// monomial, and the parser refuses it outside `tempo`.
    pub fn from_suffix(s: UnitSuffix) -> Option<Self> {
        Some(match s {
            UnitSuffix::Hz | UnitSuffix::Khz => Self::HZ,
            UnitSuffix::S | UnitSuffix::Ms | UnitSuffix::Us => Self::S,
            UnitSuffix::Db => Self::DB,
            UnitSuffix::Bpm => return None,
        })
    }

    /// `u · v`: exponents add.
    pub fn mul(self, other: Self) -> Self {
        let mut exps = [0; N_BASES];
        for i in 0..N_BASES {
            exps[i] = (self.exps[i] + other.exps[i]).clamp(-MAX_EXP, MAX_EXP);
        }
        Self { exps }
    }

    /// `u / v`: exponents subtract.
    pub fn div(self, other: Self) -> Self {
        let mut exps = [0; N_BASES];
        for i in 0..N_BASES {
            exps[i] = (self.exps[i] - other.exps[i]).clamp(-MAX_EXP, MAX_EXP);
        }
        Self { exps }
    }

    /// Whether a unit has run away, as the one in `feedback y = y * 2Hz` does.
    pub fn ran_away(&self) -> bool {
        self.exps.iter().any(|e| e.abs() == MAX_EXP)
    }

    /// Dimensionless iff every exponent is zero.
    pub fn is_dimless(&self) -> bool {
        self.exps.iter().all(|&e| e == 0)
    }
}

impl core::fmt::Display for Monomial {
    fn fmt(&self, f: &mut core::fmt::Formatter<'_>) -> core::fmt::Result {
        if self.is_dimless() {
            return f.write_str("1");
        }
        let mut wrote = false;
        for i in 0..N_BASES {
            let e = self.exps[i];
            if e == 0 {
                continue;
            }
            if wrote {
                f.write_str("·")?;
            }
            // Whole powers of a second read as seconds.
            let (name, e) = if i == 0 && e < 0 { ("s", -e) } else { (BASE_NAMES[i], e) };
            f.write_str(name)?;
            if e != 1 {
                write!(f, "^{e}")?;
            }
            wrote = true;
        }
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn dimless_is_zero_vector() {
        assert!(Monomial::DIMLESS.is_dimless());
        assert_eq!(Monomial::default(), Monomial::DIMLESS);
    }

    #[test]
    fn a_second_is_one_over_a_hertz() {
        assert!(Monomial::HZ.mul(Monomial::S).is_dimless());
        assert_eq!(Monomial::DIMLESS.div(Monomial::HZ), Monomial::S);
        assert_eq!(Monomial::DIMLESS.div(Monomial::S), Monomial::HZ);
    }

    #[test]
    fn hz_squared_div_hz_is_hz() {
        let r = Monomial::HZ.mul(Monomial::HZ).div(Monomial::HZ);
        assert_eq!(r, Monomial::HZ);
    }

    #[test]
    fn display_formats() {
        assert_eq!(format!("{}", Monomial::DIMLESS), "1");
        assert_eq!(format!("{}", Monomial::HZ), "Hz");
        assert_eq!(format!("{}", Monomial::S), "s");
        assert_eq!(format!("{}", Monomial::HZ.mul(Monomial::DB)), "Hz·dB");
        assert_eq!(format!("{}", Monomial::HZ.mul(Monomial::HZ)), "Hz^2");
        assert_eq!(format!("{}", Monomial::S.mul(Monomial::S)), "s^2");
        assert_eq!(format!("{}", Monomial::DIMLESS.div(Monomial::DB)), "dB^-1");
    }
}
