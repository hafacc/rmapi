//! the blocks of a version 6 page as the file stores them, and what they resolve to
//!
//! [`BlocksPage::read`] keeps every block of a file in order, and
//! [`BlocksPage::resolve`] gives the [`Scene`] they show. A [`CrdtId`] names an item in
//! every copy of a page. To edit a page, use a [`Page`](super::Page).
//!
//! # Examples
//!
//! ```
//! use rmapi::files::page::blocks::BlocksPage;
//! use rmapi::files::page::{DeviceModel, Page};
//!
//! let page = BlocksPage::read(&Page::blank(DeviceModel::Rm110).to_bytes())?;
//! let scene = page.resolve()?;
//! assert_eq!(scene.layers().count(), 1);
//! # Ok::<(), Box<dyn std::error::Error>>(())
//! ```

pub use super::scene::{NodeItem, Paragraph, Scene, SceneNode, SceneText, Sequence};
pub use super::v6::{
    Anchor, AuthorId, Block, BlockBody, BlocksPage, CrdtId, FloatPoint, HEADER_LENGTH, LwwValue,
    MigrationInfo, PackedPoint, PageInfo, Points, RootText, SceneInfo, SceneItem, SceneTree,
    SequenceItem, Stroke, StyleValue, TextRun, TextStyle, TreeNode, Unparsed, UnparsedItem,
    WireHighlight, WireString,
};
