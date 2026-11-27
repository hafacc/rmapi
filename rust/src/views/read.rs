//! a buffer reader that checks every offset

use crate::views::{ABSENT, FORMAT_VERSION, Kind, MAGIC, PREAMBLE, RAW_ID};
use std::error::Error;
use std::fmt::{self, Display, Formatter};

/// why bytes are not the buffer asked for
#[derive(Debug, Clone, PartialEq, Eq)]
#[non_exhaustive]
pub enum Malformed {
    /// they do not start with the preamble of a buffer of that kind
    NotThisKind,
    /// they are in a format version this does not read
    Version(u8),
    /// the length they declare is not their length
    Length {
        /// the length declared
        declared: usize,
        /// the length given
        actual: usize,
    },
    /// something points outside them
    OutOfBounds {
        /// where it points
        at: usize,
        /// how many bytes it wants there
        len: usize,
    },
    /// a text is not UTF-8
    NotUtf8 {
        /// where its bytes are
        at: usize,
    },
    /// a field holds a value its layout does not allow
    Value {
        /// where the field is
        at: usize,
    },
}

impl Display for Malformed {
    fn fmt(&self, formatter: &mut Formatter<'_>) -> fmt::Result {
        match self {
            Self::NotThisKind => formatter.write_str("the bytes are not a buffer of this kind"),
            Self::Version(version) => write!(formatter, "format version {version} is not read"),
            Self::Length { declared, actual } => {
                write!(
                    formatter,
                    "the buffer is {actual} bytes and declares {declared}"
                )
            }
            Self::OutOfBounds { at, len } => {
                write!(formatter, "{len} bytes at {at} are outside the buffer")
            }
            Self::NotUtf8 { at } => write!(formatter, "the text at {at} is not UTF-8"),
            Self::Value { at } => write!(formatter, "the value at {at} is not allowed"),
        }
    }
}

impl Error for Malformed {}

/// a buffer of one kind, read by offset
#[derive(Debug, Clone, Copy)]
pub struct Reader<'bytes> {
    bytes: &'bytes [u8],
}

impl<'bytes> Reader<'bytes> {
    /// open a buffer of `kind`, checking its preamble
    ///
    /// # Errors
    /// [`Malformed`] if the bytes are another kind, another version, or not as long as
    /// they say.
    pub fn open(bytes: &'bytes [u8], kind: Kind) -> Result<Self, Malformed> {
        let reader = Reader { bytes };
        if bytes.get(..2) != Some(&MAGIC) || reader.u8(2)? != kind.code() {
            return Err(Malformed::NotThisKind);
        }
        let version = reader.u8(3)?;
        if version != FORMAT_VERSION {
            return Err(Malformed::Version(version));
        }
        let declared = reader.index(4)?;
        if declared != bytes.len() || declared < PREAMBLE {
            return Err(Malformed::Length {
                declared,
                actual: bytes.len(),
            });
        }
        Ok(reader)
    }

    /// `len` bytes at `at`
    ///
    /// # Errors
    /// [`Malformed::OutOfBounds`].
    pub fn bytes(&self, at: usize, len: usize) -> Result<&'bytes [u8], Malformed> {
        at.checked_add(len)
            .and_then(|end| self.bytes.get(at..end))
            .ok_or(Malformed::OutOfBounds { at, len })
    }

    fn array<const N: usize>(&self, at: usize) -> Result<[u8; N], Malformed> {
        <[u8; N]>::try_from(self.bytes(at, N)?).map_err(|_| Malformed::OutOfBounds { at, len: N })
    }

    /// the byte at `at`
    ///
    /// # Errors
    /// [`Malformed::OutOfBounds`].
    pub fn u8(&self, at: usize) -> Result<u8, Malformed> {
        self.array::<1>(at).map(|[byte]| byte)
    }

    /// the `u32` at `at`
    ///
    /// # Errors
    /// [`Malformed::OutOfBounds`].
    pub fn u32(&self, at: usize) -> Result<u32, Malformed> {
        self.array(at).map(u32::from_le_bytes)
    }

    /// the `u32` at `at`, as a count, an index or an offset
    ///
    /// # Errors
    /// [`Malformed::OutOfBounds`].
    pub fn index(&self, at: usize) -> Result<usize, Malformed> {
        let value = self.u32(at)?;
        usize::try_from(value).map_err(|_| Malformed::Value { at })
    }

    /// the `u64` at `at`
    ///
    /// # Errors
    /// [`Malformed::OutOfBounds`].
    pub fn u64(&self, at: usize) -> Result<u64, Malformed> {
        self.array(at).map(u64::from_le_bytes)
    }

    /// the `f32` at `at`
    ///
    /// # Errors
    /// [`Malformed::OutOfBounds`].
    pub fn f32(&self, at: usize) -> Result<f32, Malformed> {
        self.array(at).map(f32::from_le_bytes)
    }

    /// the `f64` at `at`
    ///
    /// # Errors
    /// [`Malformed::OutOfBounds`].
    pub fn f64(&self, at: usize) -> Result<f64, Malformed> {
        self.array(at).map(f64::from_le_bytes)
    }

    /// the sixteen bytes of an item id at `at`
    ///
    /// # Errors
    /// [`Malformed::OutOfBounds`].
    pub fn item_id(&self, at: usize) -> Result<[u8; 16], Malformed> {
        self.array(at)
    }

    /// the bytes of a page's lasting id at `at`
    ///
    /// # Errors
    /// [`Malformed::OutOfBounds`].
    pub fn id(&self, at: usize) -> Result<[u8; RAW_ID], Malformed> {
        self.array(at)
    }

    /// the thirty-two bytes of a hash at `at`
    ///
    /// # Errors
    /// [`Malformed::OutOfBounds`].
    pub fn hash(&self, at: usize) -> Result<[u8; 32], Malformed> {
        self.array(at)
    }

    /// the optional bool at `at`
    ///
    /// # Errors
    /// [`Malformed::OutOfBounds`], or [`Malformed::Value`] for a byte above 2.
    pub fn flag(&self, at: usize) -> Result<Option<bool>, Malformed> {
        match self.u8(at)? {
            0 => Ok(Some(false)),
            1 => Ok(Some(true)),
            2 => Ok(None),
            _ => Err(Malformed::Value { at }),
        }
    }

    /// the text whose offset and length are at `at`
    ///
    /// # Errors
    /// [`Malformed::OutOfBounds`] or [`Malformed::NotUtf8`].
    pub fn text(&self, at: usize) -> Result<Option<&'bytes str>, Malformed> {
        if self.u32(at)? == ABSENT {
            return Ok(None);
        }
        let offset = self.index(at)?;
        let len = self.index(offset_by(at, 4)?)?;
        std::str::from_utf8(self.bytes(offset, len)?)
            .map(Some)
            .map_err(|_| Malformed::NotUtf8 { at: offset })
    }

    /// the start of each entry of `entry` bytes in the list whose offset is at `at`
    ///
    /// # Errors
    /// [`Malformed::OutOfBounds`] if the list or any entry is outside the buffer.
    pub fn list(&self, at: usize, entry: usize) -> Result<Vec<usize>, Malformed> {
        if self.u32(at)? == ABSENT {
            return Ok(Vec::new());
        }
        let offset = self.index(at)?;
        let count = self.index(offset)?;
        self.table(offset_by(offset, 4)?, count, entry)
    }

    /// the start of each of `count` records of `record` bytes, the first at `at`
    ///
    /// # Errors
    /// [`Malformed::OutOfBounds`] if any is outside the buffer.
    pub fn table(&self, at: usize, count: usize, record: usize) -> Result<Vec<usize>, Malformed> {
        let len = count.checked_mul(record).ok_or(Malformed::OutOfBounds {
            at,
            len: usize::MAX,
        })?;
        self.bytes(at, len)?;
        Ok((0..count)
            .map(|index| at.saturating_add(index.saturating_mul(record)))
            .collect())
    }
}

/// `at` moved on by `by`
///
/// # Errors
/// [`Malformed::OutOfBounds`] if that is past any buffer.
pub fn offset_by(at: usize, by: usize) -> Result<usize, Malformed> {
    at.checked_add(by)
        .ok_or(Malformed::OutOfBounds { at, len: by })
}
