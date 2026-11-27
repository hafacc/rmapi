//! why a page could not be read or edited

use super::model::Slot;
use super::scene::ResolveError;
use super::text::TextOffset;
use super::v6::CrdtId;
use crate::crdt::AuthorError;
use std::error::Error as StdError;
use std::fmt::{self, Display, Formatter};

/// why bytes could not be read as a `.rm` page
#[derive(Debug, Clone, PartialEq, Eq)]
#[non_exhaustive]
pub enum ReadError {
    /// shorter than a `.rm` header, or a version 3 or 5 page that ends inside a stroke
    TooShort,
    /// the header is not a `.rm` header
    NotRm {
        /// the bytes where a header would be
        header: [u8; super::v6::HEADER_LENGTH],
    },
    /// the header is not a version 6 `.rm` header
    NotVersion6,
    /// the page holds more than [`MAX_BLOCKS`](super::MAX_BLOCKS) blocks
    TooManyBlocks,
    /// a `.rm` header of a version this crate does not read
    UnsupportedVersion {
        /// the version character in the header
        version: char,
    },
    /// a version 3 or 5 page counts more layers, strokes or points than its bytes can hold
    CountTooLarge {
        /// the count
        count: u32,
        /// the bytes left
        remaining: usize,
    },
}

impl Display for ReadError {
    fn fmt(&self, formatter: &mut Formatter<'_>) -> fmt::Result {
        match self {
            Self::TooShort => formatter.write_str("the bytes are too short to be a .rm file"),
            Self::NotRm { .. } => formatter.write_str("the bytes are not a .rm file"),
            Self::NotVersion6 => formatter.write_str("the bytes are not a version 6 .rm file"),
            Self::TooManyBlocks => write!(
                formatter,
                "the page holds more than {} blocks",
                super::MAX_BLOCKS
            ),
            Self::UnsupportedVersion { version } => {
                write!(formatter, ".rm version {version} is not supported")
            }
            Self::CountTooLarge { count, remaining } => write!(
                formatter,
                "a count of {count} needs more than the {remaining} bytes left"
            ),
        }
    }
}

impl StdError for ReadError {}

/// why an edit of a [`Page`](super::Page) could not start
#[derive(Debug, Clone, PartialEq, Eq)]
#[non_exhaustive]
pub enum EditError {
    /// the page can only be read
    ReadOnly,
    /// the author table has no free author number, or is damaged
    Authors(AuthorError),
    /// the page holds as many blocks as a page may, so no author can be added
    TooLarge,
}

impl Display for EditError {
    fn fmt(&self, formatter: &mut Formatter<'_>) -> fmt::Result {
        match self {
            Self::ReadOnly => formatter.write_str("the page can only be read"),
            Self::Authors(_) => formatter.write_str("the page's author table takes no author"),
            Self::TooLarge => formatter.write_str("the page has no room for another author"),
        }
    }
}

impl StdError for EditError {
    fn source(&self) -> Option<&(dyn StdError + 'static)> {
        match self {
            Self::Authors(error) => Some(error),
            Self::ReadOnly | Self::TooLarge => None,
        }
    }
}

/// why an edit of a layer of a [`Page`](super::Page) failed
#[derive(Debug, Clone, PartialEq, Eq)]
#[non_exhaustive]
pub enum LayerError {
    /// the page already uses the highest id
    CountersUsedUp,
    /// more blocks than a page may hold
    TooLarge,
    /// a handle names no item of the layer
    SlotNotFound(Slot),
    /// the page is damaged, with why its items give no order if that is the damage
    Damaged(Option<ResolveError>),
}

impl Display for LayerError {
    fn fmt(&self, formatter: &mut Formatter<'_>) -> fmt::Result {
        match self {
            Self::CountersUsedUp => formatter.write_str("the page's counters are used up"),
            Self::TooLarge => formatter.write_str("the edit is more than a page may hold"),
            Self::SlotNotFound(slot) => {
                write!(formatter, "handle {slot} names no item of the layer")
            }
            Self::Damaged(_) => formatter.write_str("the page is damaged"),
        }
    }
}

impl StdError for LayerError {
    fn source(&self) -> Option<&(dyn StdError + 'static)> {
        match self {
            Self::Damaged(Some(error)) => Some(error),
            _ => None,
        }
    }
}

/// why an edit of the typed text of a [`Page`](super::Page) failed
#[derive(Debug, Clone, PartialEq, Eq)]
#[non_exhaustive]
pub enum TextError {
    /// the page already uses the highest id
    CountersUsedUp,
    /// more blocks or characters of typed text than a page may hold
    TooLarge,
    /// a range that is backward or outside the typed text
    BadTextRange {
        /// its start
        start: TextOffset,
        /// its end
        end: TextOffset,
        /// the end of the text
        end_of_text: TextOffset,
    },
    /// an offset inside a character
    NotOnCharBoundary(TextOffset),
    /// the page is damaged, with why its items give no order if that is the damage
    Damaged(Option<ResolveError>),
}

impl Display for TextError {
    fn fmt(&self, formatter: &mut Formatter<'_>) -> fmt::Result {
        match self {
            Self::CountersUsedUp => formatter.write_str("the page's counters are used up"),
            Self::TooLarge => formatter.write_str("the edit is more than a page may hold"),
            Self::BadTextRange {
                start,
                end,
                end_of_text,
            } => write!(
                formatter,
                "{}..{} is not a range of text {} code units long",
                start.units(),
                end.units(),
                end_of_text.units()
            ),
            Self::NotOnCharBoundary(offset) => {
                write!(formatter, "offset {} splits a character", offset.units())
            }
            Self::Damaged(_) => formatter.write_str("the page is damaged"),
        }
    }
}

impl StdError for TextError {
    fn source(&self) -> Option<&(dyn StdError + 'static)> {
        match self {
            Self::Damaged(Some(error)) => Some(error),
            _ => None,
        }
    }
}

/// why an edit or an op did not apply to a page
#[derive(Debug, Clone, PartialEq)]
pub(crate) enum OpError {
    /// more blocks or characters of typed text than a page may hold
    TooLarge,
    /// the page cannot be edited
    ReadOnly,
    /// an edit came before an author was claimed
    NoAuthor,
    /// no author slot is free
    Authors(AuthorError),
    /// the page has no such node
    NodeNotFound(CrdtId),
    /// the page has no such item
    ItemNotFound(CrdtId),
    /// a handle names no item of the layer
    SlotNotFound(Slot),
    /// an id the edit would add is already in the page
    Taken(CrdtId),
    /// the page's items do not give one order
    Damaged(ResolveError),
    /// the page already uses the highest counter
    CountersUsedUp,
    /// the points' length is not a whole number of points
    BadPoints {
        /// the length
        length: usize,
        /// the size of one point
        point_size: usize,
    },
    /// the page has no typed text
    NoText,
    /// the page already has typed text
    TextExists,
    /// a range that is backward or outside the typed text
    BadTextRange {
        /// its start
        start: usize,
        /// its end
        end: usize,
        /// the text's length in UTF-16 code units
        len: usize,
    },
    /// an offset inside a UTF-16 surrogate pair
    NotOnCharBoundary(usize),
}

#[cfg(test)]
impl Display for OpError {
    #[expect(clippy::use_debug, reason = "a test's failure message")]
    fn fmt(&self, formatter: &mut Formatter<'_>) -> fmt::Result {
        write!(formatter, "{self:?}")
    }
}

#[cfg(test)]
impl StdError for OpError {}

#[cfg(test)]
impl From<EditError> for OpError {
    fn from(error: EditError) -> Self {
        match error {
            EditError::ReadOnly => Self::ReadOnly,
            EditError::Authors(error) => Self::Authors(error),
            EditError::TooLarge => Self::TooLarge,
        }
    }
}

impl From<OpError> for LayerError {
    fn from(error: OpError) -> Self {
        match error {
            OpError::CountersUsedUp => Self::CountersUsedUp,
            OpError::TooLarge => Self::TooLarge,
            OpError::SlotNotFound(slot) => Self::SlotNotFound(slot),
            OpError::Damaged(error) => Self::Damaged(Some(error)),
            // a layer handle names only what the page holds, so the rest say that the page
            // is missing a part
            OpError::ReadOnly
            | OpError::NoAuthor
            | OpError::Authors(_)
            | OpError::NodeNotFound(_)
            | OpError::ItemNotFound(_)
            | OpError::Taken(_)
            | OpError::BadPoints { .. }
            | OpError::NoText
            | OpError::TextExists
            | OpError::BadTextRange { .. }
            | OpError::NotOnCharBoundary(_) => Self::Damaged(None),
        }
    }
}

impl From<OpError> for TextError {
    fn from(error: OpError) -> Self {
        match error {
            OpError::CountersUsedUp => Self::CountersUsedUp,
            OpError::TooLarge => Self::TooLarge,
            OpError::BadTextRange { start, end, len } => Self::BadTextRange {
                start: TextOffset::from_units(start),
                end: TextOffset::from_units(end),
                end_of_text: TextOffset::from_units(len),
            },
            OpError::NotOnCharBoundary(offset) => {
                Self::NotOnCharBoundary(TextOffset::from_units(offset))
            }
            OpError::Damaged(error) => Self::Damaged(Some(error)),
            // a text handle names only what the page holds, so the rest say that the page is
            // missing a part
            OpError::ReadOnly
            | OpError::NoAuthor
            | OpError::Authors(_)
            | OpError::NodeNotFound(_)
            | OpError::ItemNotFound(_)
            | OpError::SlotNotFound(_)
            | OpError::Taken(_)
            | OpError::BadPoints { .. }
            | OpError::NoText
            | OpError::TextExists => Self::Damaged(None),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::ReadError;

    #[test]
    fn every_variant_renders_its_message() {
        let cases = [
            (
                ReadError::TooShort,
                "the bytes are too short to be a .rm file",
            ),
            (
                ReadError::NotRm {
                    header: [b'h'; crate::files::page::blocks::HEADER_LENGTH],
                },
                "the bytes are not a .rm file",
            ),
            (
                ReadError::NotVersion6,
                "the bytes are not a version 6 .rm file",
            ),
            (
                ReadError::UnsupportedVersion { version: '9' },
                ".rm version 9 is not supported",
            ),
            (
                ReadError::CountTooLarge {
                    count: 9,
                    remaining: 4,
                },
                "a count of 9 needs more than the 4 bytes left",
            ),
            (
                ReadError::TooManyBlocks,
                "the page holds more than 262144 blocks",
            ),
        ];
        for (error, rendered) in cases {
            assert_eq!(error.to_string(), rendered);
        }
    }
}
