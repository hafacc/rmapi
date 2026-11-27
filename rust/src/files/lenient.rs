//! readers for `.content` fields that other writers leave out, write as null, or write as a
//! whole number with a fraction, such as `1.0`

use serde::de::{Error as DeError, Visitor};
use serde::{Deserialize, Deserializer};
use std::fmt::{self, Formatter};

/// a whole number, read from an integer or from a fraction with nothing after the point
#[derive(Debug, Clone, Copy)]
pub(crate) struct Whole(i64);

impl From<Whole> for i64 {
    fn from(whole: Whole) -> Self {
        whole.0
    }
}

impl<'de> Deserialize<'de> for Whole {
    fn deserialize<D: Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
        struct Read;

        impl Visitor<'_> for Read {
            type Value = Whole;

            fn expecting(&self, formatter: &mut Formatter<'_>) -> fmt::Result {
                formatter.write_str("a whole number")
            }

            fn visit_i64<E: DeError>(self, number: i64) -> Result<Whole, E> {
                Ok(Whole(number))
            }

            fn visit_u64<E: DeError>(self, number: u64) -> Result<Whole, E> {
                i64::try_from(number)
                    .map(Whole)
                    .map_err(|_| E::custom("a whole number past i64"))
            }

            #[expect(
                clippy::cast_possible_truncation,
                reason = "the number is checked to be whole and within i64 first"
            )]
            fn visit_f64<E: DeError>(self, number: f64) -> Result<Whole, E> {
                // `i64::MAX as f64` rounds up to 2^63, which is past the range
                let within = number >= -(2f64.powi(63)) && number < 2f64.powi(63);
                if number.fract() == 0.0 && within {
                    Ok(Whole(number as i64))
                } else {
                    Err(E::custom(format_args!("{number} is not a whole number")))
                }
            }
        }

        deserializer.deserialize_any(Read)
    }
}

/// an optional whole number, null as `None`
pub(crate) fn whole_or_none<'de, D: Deserializer<'de>>(
    deserializer: D,
) -> Result<Option<i64>, D::Error> {
    Ok(Option::<Whole>::deserialize(deserializer)?.map(i64::from))
}

/// an optional list of whole numbers, null as `None`
pub(crate) fn wholes_or_none<'de, D: Deserializer<'de>>(
    deserializer: D,
) -> Result<Option<Vec<i64>>, D::Error> {
    Ok(Option::<Vec<Whole>>::deserialize(deserializer)?
        .map(|numbers| numbers.into_iter().map(i64::from).collect()))
}

/// a whole number that must be there
pub(crate) fn whole<'de, D: Deserializer<'de>>(deserializer: D) -> Result<i64, D::Error> {
    Whole::deserialize(deserializer).map(i64::from)
}

/// readers named `$reader` that read a field as `$read`, null as the field `$field` of
/// `$missing()`, which a container's `default` also gives a field that is left out
macro_rules! null_as_missing {
    ($missing:expr; $($reader:ident: $field:ident as $read:ty => $out:ty,)*) => {
        $(
            fn $reader<'de, D: serde::Deserializer<'de>>(
                deserializer: D,
            ) -> Result<$out, D::Error> {
                let read = <Option<$read> as serde::Deserialize>::deserialize(deserializer)?;
                Ok(match read {
                    Some(read) => read.into(),
                    None => $missing().$field,
                })
            }
        )*
    };
}
pub(crate) use null_as_missing;

#[cfg(test)]
mod tests {
    use super::Whole;

    #[test]
    fn reads_whole_numbers_in_any_form() {
        let read = |text: &str| serde_json::from_str::<Whole>(text).map(i64::from).ok();
        assert_eq!(read("3"), Some(3));
        assert_eq!(read("-1"), Some(-1));
        assert_eq!(read("1.0"), Some(1));
        assert_eq!(read("-2.0"), Some(-2));
        assert_eq!(read("1.5"), None);
        assert_eq!(read("1e30"), None);
        assert_eq!(read("18446744073709551615"), None);
        assert_eq!(read("\"1\""), None);
    }
}
