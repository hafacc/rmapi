//! the flat buffers that rmapi's language bindings pass pages and listings in
//!
//! A result is written into one buffer that crosses the language boundary in one copy, and
//! the platform's view classes read fields from it.
//!
//! # Buffers
//!
//! | kind | buffer | written by | module |
//! |---|---|---|---|
//! | 1 | what a page shows differently: its strokes with their points, highlights and typed text | the core | [`page`] |
//! | 2 | strokes to draw | the caller | [`strokes`] |
//! | 3 | the offline library's items, all of them or the ones that changed | the core | [`library`] |
//! | 4 | the account's items with their `.metadata` and `.content` | the core | [`items`] |
//! | 5 | a template laid out for a page: its shapes and text | the core | [`template`] |
//!
//! Each module documents its layout and has an encoder and a decoder. A decoder returns an
//! error for bytes that are not a buffer.
//!
//! # Conventions
//!
//! Every number is little-endian. Every offset is a `u32` counted from the start of the
//! buffer. Every buffer starts with the same eight bytes:
//!
//! ```text
//! 0  u8   'R'
//! 1  u8   'M'
//! 2  u8   kind, from the table above
//! 3  u8   format version, 3
//! 4  u32  the length of the whole buffer
//! ```
//!
//! A reader refuses a kind it did not ask for and a version it does not know. A layout
//! changes only with its version.
//!
//! After that come the kind's header and its tables of fixed-size records, and after the
//! last table whatever the records point at. These shapes recur.
//!
//! - A text is two `u32`s, the offset of its UTF-8 bytes and their length. An offset of
//!   [`ABSENT`] is no text, which differs from empty text.
//! - A list is a `u32` offset to a `u32` count followed by that many entries. An offset of
//!   [`ABSENT`] is an empty list.
//! - An optional bool is a `u8` of 0, 1, or 2 for none.
//! - An id is a page's lasting id of a layer, a stroke or a highlight in thirty-two bytes:
//!   the twenty-five bytes `to_raw` gives, a `u8` of 1 when there is an id and 0 when there
//!   is none, and six zero bytes. A reader compares the twenty-five bytes and passes them
//!   back as they are; two ids are the same when their bytes are. Byte 0 is 0 when bytes
//!   1–16 are the uuid of the install that made the item, or 1 when byte 1 is the number
//!   of an author the page's author table does not list and bytes 2–16 are zero; bytes
//!   17–24 are a `u64` counter. The goldens under `testdata/views/` show an id as the uuid
//!   or the number, a colon, and the counter.
//! - A slot is a `u64`, the number that names an item of a page while the page is open.
//! - A version is a `u64` number and a `u32` stamp, which a reader passes back as they are.
//! - An item id is a uuid's sixteen bytes, in the order its text spells them. A page id is
//!   the same.
//! - A hash is a SHA-256's thirty-two bytes.
//!
//! Bytes described as zero are written as zero and not read.

pub mod content;
#[cfg(test)]
mod fixtures;
pub mod items;
pub mod library;
pub mod page;
pub mod read;
pub mod strokes;
pub mod template;
#[cfg(test)]
mod tests;
mod writer;

/// the offset that says there is no text, or an empty list
pub const ABSENT: u32 = u32::MAX;

/// the format version of every buffer
pub const FORMAT_VERSION: u8 = 3;

/// the bytes of an id as a buffer holds it
pub const ID: usize = 32;

/// the bytes of a lasting id of a page, as `to_raw` gives them
pub const RAW_ID: usize = 25;

/// the two bytes every buffer starts with
pub const MAGIC: [u8; 2] = *b"RM";

/// the size of the bytes every buffer starts with
pub const PREAMBLE: usize = 8;

/// the kind of a buffer, its third byte
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Kind {
    /// [`page`]
    Page,
    /// [`strokes`]
    Strokes,
    /// [`library`]
    Library,
    /// [`items`]
    Items,
    /// [`template`]
    Template,
}

impl Kind {
    /// the byte written for the kind
    #[must_use]
    pub const fn code(self) -> u8 {
        match self {
            Self::Page => 1,
            Self::Strokes => 2,
            Self::Library => 3,
            Self::Items => 4,
            Self::Template => 5,
        }
    }
}
