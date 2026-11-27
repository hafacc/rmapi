//! a `.rm` page of a document, read, edited and merged
//!
//! A [`Page`] is one page of a document; start there. A stroke to add is an
//! [`EncodedStroke`], and a page names a stroke or highlight by a [`Slot`] while it is held
//! and by a [`DrawnId`] in every copy. [`blocks`] has the blocks a version 6 file stores, and
//! the [`CrdtId`](blocks::CrdtId) that names an item in every copy of a page.
//!
//! # Examples
//!
//! Read a page, list its layers and strokes, draw a stroke and write the page.
//!
//! ```
//! use rmapi::files::page::{
//!     At, Color, DeviceModel, EncodedStroke, InstallId, Page, Pen, PointBytes,
//! };
//!
//! # let bytes = Page::blank(DeviceModel::Rm110).to_bytes();
//! let mut page = Page::read(&bytes)?;
//! for layer in page.layers() {
//!     println!("{} has {} strokes", layer.name(), layer.strokes().count());
//!     for stroke in layer.strokes() {
//!         let drawn = stroke.stroke();
//!         println!("{:?} with {} points", drawn.pen, drawn.points.len());
//!     }
//! }
//!
//! let mut edit = page.edit_as(InstallId::parse("0f1e2d3c-4b5a-4968-8778-695a4b3c2d1e")?)?;
//! let points = [[0_u8; 14]]; // one packed point
//! let stroke = EncodedStroke::new(Pen::Fineliner2, Color::Black, PointBytes::Packed(&points));
//! edit.drawing_layer()?.add_stroke(At::End, &stroke)?;
//!
//! let written = page.to_bytes();
//! assert_eq!(Page::read(&written)?.layers().next().unwrap().strokes().count(), 1);
//! # Ok::<(), Box<dyn std::error::Error>>(())
//! ```

pub mod blocks;
mod codes;
mod edit;
mod editable;
mod error;
mod extent;
mod frame;
mod ids;
mod layer;
mod legacy;
mod merge;
mod model;
mod op;
mod scene;
mod text;
mod v6;
mod v6_write;
mod wire;

pub use crate::crdt::AuthorError;
pub use crate::entities::InstallId;
pub use codes::{Color, DeviceModel, DeviceScreen, InlineFormat, Pen, Tool, UnknownCode};
pub use edit::PageMut;
pub use editable::{
    At, EncodedStroke, FIRST_LAYER_NAME, Page, PageChange, PageChanges, PageDelta, PageVersion,
    PointBytes, Shown, StrokePoint, TextSnapshot,
};
#[cfg(test)]
pub(crate) use error::OpError;
pub use error::{EditError, LayerError, ReadError, TextError};
pub use frame::{Over, PageGeometry, Transform};
pub use layer::{DrawnId, Highlight, HighlightRef, Layer, LayerId, LayerMut, StrokeRef};
pub use legacy::{LegacyLayer, LegacyPage, LegacyStroke, LegacyVersion};
#[cfg(feature = "library")]
pub(crate) use merge::merge_bytes_into;
#[cfg(any(test, fuzzing))]
pub(crate) use merge::merge_pages;
pub use merge::{MergeError, MergePart, MergeSide};
pub use model::{Bounds, PointEncoding, Slot, Slots};
#[cfg(any(feature = "library", test, fuzzing))]
pub(crate) use op::EditOp;
#[cfg(test)]
pub(crate) use op::TextInsert;
pub use scene::{MAX_BLOCKS, MAX_NESTING, MAX_TEXT_CHARS, ResolveError};
pub use text::{Text, TextBox, TextEntry, TextFormat, TextMut, TextOffset, TextWidth, VacantText};
pub use v6::{ParagraphStyle, Rectangle};

#[cfg(test)]
pub(crate) mod tests;
