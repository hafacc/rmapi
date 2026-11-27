//! a number of a json file, kept in the form the file has it

use serde::de::{Error as DeError, Visitor};
use serde::{Deserialize, Deserializer, Serialize, Serializer};
use std::fmt::{self, Display, Formatter};

/// a number of a file, written back as a whole number or a fraction as it was read
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Number(Form);

#[derive(Debug, Clone, Copy, PartialEq)]
enum Form {
    Whole(i64),
    // a whole number above `i64::MAX`
    Large(u64),
    Fraction(f64),
}

impl Number {
    /// the number as a fraction
    #[must_use]
    #[expect(
        clippy::cast_precision_loss,
        reason = "a whole number past 2^53 is read as the nearest fraction, as json readers do"
    )]
    pub const fn as_f64(self) -> f64 {
        match self.0 {
            Form::Whole(whole) => whole as f64,
            Form::Large(whole) => whole as f64,
            Form::Fraction(fraction) => fraction,
        }
    }

    /// the number, if the file has it as a whole number an `i64` holds
    #[must_use]
    pub const fn as_i64(self) -> Option<i64> {
        match self.0 {
            Form::Whole(whole) => Some(whole),
            Form::Large(_) | Form::Fraction(_) => None,
        }
    }

    /// the number, if the file has it as a whole number a `u64` holds
    #[must_use]
    pub const fn as_u64(self) -> Option<u64> {
        match self.0 {
            Form::Whole(whole) if whole >= 0 => Some(whole.unsigned_abs()),
            Form::Large(whole) => Some(whole),
            Form::Whole(_) | Form::Fraction(_) => None,
        }
    }
}

/// the number in the form the file has it, as `1`, `1.0` or `1.5`
impl Display for Number {
    fn fmt(&self, formatter: &mut Formatter<'_>) -> fmt::Result {
        match self.0 {
            Form::Whole(whole) => Display::fmt(&whole, formatter),
            Form::Large(whole) => Display::fmt(&whole, formatter),
            // `Debug` keeps the `.0` of a whole fraction, as json writers do
            Form::Fraction(fraction) => fmt::Debug::fmt(&fraction, formatter),
        }
    }
}

/// `fraction` as a number, as from an `f64`
impl From<f32> for Number {
    fn from(fraction: f32) -> Self {
        Self::from(f64::from(fraction))
    }
}

/// a whole number, from each integer type an `i64` holds
macro_rules! from_whole {
    ($($whole:ty),*) => {
        $(
            impl From<$whole> for Number {
                fn from(whole: $whole) -> Self {
                    Self(Form::Whole(i64::from(whole)))
                }
            }
        )*
    };
}

from_whole!(i8, i16, i32, u8, u16, u32);

/// `fraction` as a number, where a NaN or an infinity, which json cannot hold, is zero
impl From<f64> for Number {
    fn from(fraction: f64) -> Self {
        Self(Form::Fraction(if fraction.is_finite() {
            fraction
        } else {
            0.0
        }))
    }
}

impl From<i64> for Number {
    fn from(whole: i64) -> Self {
        Self(Form::Whole(whole))
    }
}

impl From<u64> for Number {
    fn from(whole: u64) -> Self {
        Self(i64::try_from(whole).map_or(Form::Large(whole), Form::Whole))
    }
}

impl Serialize for Number {
    fn serialize<S: Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        match self.0 {
            Form::Whole(whole) => serializer.serialize_i64(whole),
            Form::Large(whole) => serializer.serialize_u64(whole),
            Form::Fraction(fraction) => serializer.serialize_f64(fraction),
        }
    }
}

impl<'de> Deserialize<'de> for Number {
    fn deserialize<D: Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
        struct Written;

        impl Visitor<'_> for Written {
            type Value = Number;

            fn expecting(&self, formatter: &mut Formatter<'_>) -> fmt::Result {
                formatter.write_str("a number")
            }

            fn visit_i64<E: DeError>(self, whole: i64) -> Result<Number, E> {
                Ok(Number(Form::Whole(whole)))
            }

            fn visit_u64<E: DeError>(self, whole: u64) -> Result<Number, E> {
                Ok(Number::from(whole))
            }

            fn visit_f64<E: DeError>(self, fraction: f64) -> Result<Number, E> {
                Ok(Number(Form::Fraction(fraction)))
            }
        }

        deserializer.deserialize_any(Written)
    }
}

#[cfg(test)]
mod tests {
    use super::Number;

    #[test]
    fn a_fraction_json_cannot_hold_is_written_as_zero() {
        for fraction in [f64::NAN, f64::INFINITY, f64::NEG_INFINITY] {
            let number = Number::from(fraction);
            assert_eq!(number.as_f64(), 0.0);
            let written = serde_json::to_string(&number).unwrap();
            assert_eq!(written, "0.0");
            assert_eq!(serde_json::from_str::<Number>(&written).unwrap(), number);
        }
    }

    #[test]
    fn a_number_is_written_in_the_form_it_was_read() {
        for text in [
            "1",
            "-1",
            "1.0",
            "-1.0",
            "0",
            "1700000000000",
            "18446744073709551615",
            "1.5",
            "1e300",
        ] {
            let number: Number = serde_json::from_str(text).unwrap();
            let written = serde_json::to_string(&number).unwrap();
            let expected: serde_json::Value = serde_json::from_str(text).unwrap();
            assert_eq!(written, expected.to_string(), "{text}");
        }
    }

    #[test]
    fn an_integer_literal_is_a_whole_number_and_shows_as_the_file_has_it() {
        assert_eq!(Number::from(1_700_000_000), Number::from(1_700_000_000i64));
        assert_eq!(Number::from(7u8).as_i64(), Some(7));
        assert_eq!(Number::from(0.5f32).as_f64(), 0.5);
        for text in ["1", "-1", "1.0", "1.5", "18446744073709551615"] {
            let number: Number = serde_json::from_str(text).unwrap();
            assert_eq!(number.to_string(), serde_json::to_string(&number).unwrap());
        }
        let large: Number = serde_json::from_str("18446744073709551615").unwrap();
        assert_eq!(large.as_u64(), Some(u64::MAX));
        assert_eq!(Number::from(-1).as_u64(), None);
        assert_eq!(Number::from(1.0).as_u64(), None);
    }

    #[test]
    fn a_number_reads_as_a_fraction_whichever_form_it_has() {
        let whole: Number = serde_json::from_str("-1").unwrap();
        let fraction: Number = serde_json::from_str("-1.0").unwrap();
        assert!((whole.as_f64() - fraction.as_f64()).abs() < f64::EPSILON);
        assert_eq!(whole.as_i64(), Some(-1));
        assert_eq!(fraction.as_i64(), None);
        assert_ne!(whole, fraction);
    }
}
