//! a page that can be read, edited and merged

use super::codes::{Color, DeviceModel, DeviceScreen, InlineFormat, Pen};
use super::edit::PageMut;
use super::error::{EditError, OpError, ReadError};
use super::layer::{Highlight, HighlightRef, LastingId, Layer, LayerId, StrokeRef};
use super::legacy::{HeldLegacy, LegacyPage, legacy_version};
#[cfg(feature = "client")]
use super::merge::merge_into_blocks;
use super::merge::{MergeError, MergeSide, ReadSide, merge_read};
use super::model::{ItemValue, PageModel, PointEncoding, Shift, Slot, Slots, Unholdable};
use super::op::{EditOp, StrokeView};
use super::scene::ResolveError;
use super::text::{Text, TextBox, TextOffset, TextWidth};
use super::v6::{
    AuthorId, Block, BlockBody, BlocksPage, CrdtId, HEADER_LENGTH, LwwValue, ParagraphStyle,
    SceneInfo,
};
use crate::entities::InstallId;
use bytes::Bytes;
use std::borrow::Borrow;
use std::collections::VecDeque;
use std::ops::Range;

/// where a new item goes in a node's sequence
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum At {
    /// before every item
    Start,
    /// after every item
    End,
    /// after an item placed in the same layer, which may be erased, and in its group if it has
    /// one, which then moves the new item with it
    After(Slot),
}

/// a version 6 header, padded with spaces
fn v6_header() -> [u8; HEADER_LENGTH] {
    *BlocksPage::new(Vec::new()).header()
}

// read from a page a Paper Pro made, and unconfirmed against the tablet for other models
/// the blocks of a new page as a tablet writes them, up to the scene info
#[rustfmt::skip]
const TABLET_BLANK_START: &[u8] = &[
    // migration info
    0x01, 0x00, 0x00, 0x00, 0x00, 0x01, 0x01, 0x09, 0x00,
    // author ids
    0x07, 0x00, 0x00, 0x00, 0x00, 0x01, 0x01, 0x00, 0x1f, 0x01, 0x01, 0x21, 0x01, 0x31, 0x00,
    // page info
    0x19, 0x00, 0x00, 0x00, 0x00, 0x00, 0x01, 0x0a, 0x14, 0x01, 0x00, 0x00, 0x00, 0x24, 0x00, 0x00,
    0x00, 0x00, 0x34, 0x00, 0x00, 0x00, 0x00, 0x44, 0x00, 0x00, 0x00, 0x00, 0x54, 0x00, 0x00, 0x00,
    0x00,
];

/// the scene info of a new page as a tablet with `screen` writes it
fn tablet_scene_info(screen: DeviceScreen) -> Block {
    let unset = CrdtId::END;
    let size = (f64::from(screen.width), f64::from(screen.height));
    let mut info = SceneInfo::new(LwwValue {
        timestamp: unset,
        value: unset,
    });
    let shown = LwwValue {
        timestamp: unset,
        value: true,
    };
    info.background_visible = Some(shown);
    info.root_document_visible = Some(shown);
    info.paper_size = Some((screen.width, screen.height));
    info.fill_as_tablet();
    info.stamped_paper_size = Some(LwwValue {
        timestamp: FIRST_PAGE_SIZE,
        value: size,
    });
    info.text_width_setting = Some(LwwValue {
        timestamp: FIRST_TEXT_WIDTH,
        value: TextWidth::Wide.code(),
    });
    Block {
        reserved: 0,
        min_version: 0,
        current_version: 1,
        body: BlockBody::SceneInfo(info),
        tail: Vec::new(),
    }
}

/// the blocks of a new page as a tablet writes them, after the scene info
#[rustfmt::skip]
const TABLET_BLANK_END: &[u8] = &[
    // the layer's tree
    0x10, 0x00, 0x00, 0x00, 0x00, 0x01, 0x01, 0x01, 0x1f, 0x00, 0x0b, 0x2f, 0x00, 0x00, 0x31, 0x01,
    0x4c, 0x03, 0x00, 0x00, 0x00, 0x1f, 0x00, 0x01,
    // the root node
    0x1c, 0x00, 0x00, 0x00, 0x00, 0x01, 0x02, 0x02, 0x1f, 0x00, 0x01, 0x2c, 0x0a, 0x00, 0x00, 0x00,
    0x1f, 0x00, 0x00, 0x2c, 0x02, 0x00, 0x00, 0x00, 0x00, 0x01, 0x3c, 0x05, 0x00, 0x00, 0x00, 0x1f,
    0x00, 0x00, 0x21, 0x01,
    // the layer's node, named "Layer 1"
    0x23, 0x00, 0x00, 0x00, 0x00, 0x01, 0x02, 0x02, 0x1f, 0x00, 0x0b, 0x2c, 0x11, 0x00, 0x00, 0x00,
    0x1f, 0x00, 0x0c, 0x2c, 0x09, 0x00, 0x00, 0x00, 0x07, 0x01, 0x4c, 0x61, 0x79, 0x65, 0x72, 0x20,
    0x31, 0x3c, 0x05, 0x00, 0x00, 0x00, 0x1f, 0x00, 0x00, 0x21, 0x01,
    // the layer, placed in the root
    0x1a, 0x00, 0x00, 0x00, 0x00, 0x01, 0x01, 0x04, 0x1f, 0x00, 0x01, 0x2f, 0x00, 0x0d, 0x3f, 0x00,
    0x00, 0x4f, 0x00, 0x00, 0x54, 0x00, 0x00, 0x00, 0x00, 0x6c, 0x04, 0x00, 0x00, 0x00, 0x02, 0x2f,
    0x00, 0x0b,
];

/// the points of a stroke as encoded bytes
///
/// Points read from a page are placed on it: those a group anchored to the typed text holds
/// are moved to where the tablet shows them, whatever the file stores.
#[derive(Debug, Clone, Copy)]
pub struct PointBytes<'points> {
    stored: Encoded<'points>,
    /// how far from `stored` the points are placed
    shift: Shift,
}

/// whole points in one of the two encodings
#[derive(Debug, Clone, Copy)]
enum Encoded<'points> {
    /// points of 24 bytes, as in a version 1 stroke block
    Float(&'points [[u8; 24]]),
    /// points of 14 bytes, as in a version 2 stroke block
    Packed(&'points [[u8; 14]]),
}

impl<'points> PointBytes<'points> {
    const fn unmoved(stored: Encoded<'points>) -> Self {
        Self {
            stored,
            shift: Shift::NONE,
        }
    }

    /// packed points of 14 bytes, as in a version 2 stroke block, or `None` if `bytes` is not
    /// a whole number of them
    #[must_use]
    pub const fn packed(bytes: &'points [u8]) -> Option<Self> {
        match bytes.as_chunks() {
            (points, []) => Some(Self::unmoved(Encoded::Packed(points))),
            _ => None,
        }
    }

    /// float points of 24 bytes, as in a version 1 stroke block, or `None` if `bytes` is not a
    /// whole number of them
    #[must_use]
    pub const fn float(bytes: &'points [u8]) -> Option<Self> {
        match bytes.as_chunks() {
            (points, []) => Some(Self::unmoved(Encoded::Float(points))),
            _ => None,
        }
    }

    /// the whole points of `bytes` a page holds in `encoding`
    pub(crate) const fn of(encoding: PointEncoding, bytes: &'points [u8]) -> Self {
        Self::unmoved(match encoding {
            PointEncoding::Float => Encoded::Float(bytes.as_chunks().0),
            PointEncoding::Packed => Encoded::Packed(bytes.as_chunks().0),
        })
    }

    /// these points placed `shift` from where they are stored
    pub(crate) const fn moved(self, shift: Shift) -> Self {
        Self { shift, ..self }
    }

    pub(crate) const fn shift(&self) -> Shift {
        self.shift
    }

    /// how the points are encoded
    #[must_use]
    pub const fn encoding(&self) -> PointEncoding {
        match self.stored {
            Encoded::Float(_) => PointEncoding::Float,
            Encoded::Packed(_) => PointEncoding::Packed,
        }
    }

    /// the points as stored, before they are placed
    pub(crate) const fn stored(&self) -> &'points [u8] {
        match self.stored {
            Encoded::Float(points) => points.as_flattened(),
            Encoded::Packed(points) => points.as_flattened(),
        }
    }

    /// append the points to `buffer`, encoded as [`encoding`](Self::encoding) says
    pub fn write_to(&self, buffer: &mut Vec<u8>) {
        let start = buffer.len();
        buffer.extend_from_slice(self.stored());
        if !self.shift.is_none() {
            self.shift.encoded(
                buffer.get_mut(start..).unwrap_or_default(),
                self.encoding().point_size(),
            );
        }
    }

    /// the number of points
    #[must_use]
    pub const fn len(&self) -> usize {
        match self.stored {
            Encoded::Float(points) => points.len(),
            Encoded::Packed(points) => points.len(),
        }
    }

    /// whether there are no points
    #[must_use]
    pub const fn is_empty(&self) -> bool {
        self.len() == 0
    }

    /// the points, decoded to the same units whichever the encoding
    pub fn points(
        &self,
    ) -> impl ExactSizeIterator<Item = StrokePoint> + DoubleEndedIterator + use<'points> {
        Decoded(*self)
    }
}

/// equal if [`write_to`](PointBytes::write_to) writes the same points
impl PartialEq for PointBytes<'_> {
    fn eq(&self, other: &Self) -> bool {
        let encoding = self.encoding();
        encoding == other.encoding()
            && if self.shift == other.shift {
                self.stored() == other.stored()
            } else {
                let placed = |points: &PointBytes<'_>| {
                    let mut bytes = Vec::with_capacity(points.stored().len());
                    points.write_to(&mut bytes);
                    bytes
                };
                self.len() == other.len() && placed(self) == placed(other)
            }
    }
}

impl Eq for PointBytes<'_> {}

/// the points of [`PointBytes`], decoded one at a time
struct Decoded<'points>(PointBytes<'points>);

impl Decoded<'_> {
    fn placed(&self, point: StrokePoint) -> StrokePoint {
        let (x, y) = self.0.shift.point(point.x, point.y);
        StrokePoint { x, y, ..point }
    }
}

impl Iterator for Decoded<'_> {
    type Item = StrokePoint;

    fn next(&mut self) -> Option<StrokePoint> {
        let point = match &mut self.0.stored {
            Encoded::Float(points) => {
                let (first, rest) = points.split_first()?;
                *points = rest;
                float_point(first)
            }
            Encoded::Packed(points) => {
                let (first, rest) = points.split_first()?;
                *points = rest;
                packed_point(first)
            }
        };
        Some(self.placed(point))
    }

    fn size_hint(&self) -> (usize, Option<usize>) {
        (self.0.len(), Some(self.0.len()))
    }
}

impl DoubleEndedIterator for Decoded<'_> {
    fn next_back(&mut self) -> Option<StrokePoint> {
        let point = match &mut self.0.stored {
            Encoded::Float(points) => {
                let (last, rest) = points.split_last()?;
                *points = rest;
                float_point(last)
            }
            Encoded::Packed(points) => {
                let (last, rest) = points.split_last()?;
                *points = rest;
                packed_point(last)
            }
        };
        Some(self.placed(point))
    }
}

impl ExactSizeIterator for Decoded<'_> {}

fn float_point(bytes: &[u8; 24]) -> StrokePoint {
    let mut values = [0.0; 6];
    for (value, field) in values.iter_mut().zip(bytes.as_chunks::<4>().0) {
        *value = f32::from_le_bytes(*field);
    }
    let [x, y, speed, direction, width, pressure] = values;
    StrokePoint {
        x,
        y,
        speed,
        direction,
        width,
        pressure,
    }
}

// rmscene's scales: speed and width in quarters, direction and pressure out of 255
fn packed_point(bytes: &[u8; 14]) -> StrokePoint {
    let [
        x0,
        x1,
        x2,
        x3,
        y0,
        y1,
        y2,
        y3,
        s0,
        s1,
        w0,
        w1,
        direction,
        pressure,
    ] = *bytes;
    StrokePoint {
        x: f32::from_le_bytes([x0, x1, x2, x3]),
        y: f32::from_le_bytes([y0, y1, y2, y3]),
        speed: f32::from(u16::from_le_bytes([s0, s1])) / 4.0,
        direction: f32::from(direction) * std::f32::consts::TAU / 255.0,
        width: f32::from(u16::from_le_bytes([w0, w1])) / 4.0,
        pressure: f32::from(pressure) / 255.0,
    }
}

/// a point of a stroke, in the same units whichever way the file encodes it
///
/// Its place is in the page's own coordinates; [`Page::frame`] maps it onto the page as it
/// is shown.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct StrokePoint {
    /// horizontal position, from the page's center line on a version 6 page and from its
    /// left edge on a version 3 or 5 page
    pub x: f32,
    /// vertical position, from the page's top
    pub y: f32,
    /// pen speed
    pub speed: f32,
    /// pen direction, in radians
    pub direction: f32,
    /// the width the stroke is drawn at here, in the units of `x`
    pub width: f32,
    /// pen pressure, from 0 to 1
    pub pressure: f32,
}

/// a stroke with its points as encoded bytes
#[derive(Debug, Clone, Copy, PartialEq)]
#[non_exhaustive]
pub struct EncodedStroke<'points> {
    /// the tool
    pub pen: Pen,
    /// the color
    pub color: Color,
    /// the color as `0xAARRGGBB`, for a highlighter
    pub color_rgba: Option<u32>,
    /// the pen size it was drawn at, which scales its width (default `1.0`)
    pub thickness_scale: f64,
    /// how far along the stroke its first point lies (default `0.0`)
    pub starting_length: f32,
    /// the encoded points
    pub points: PointBytes<'points>,
}

impl<'points> EncodedStroke<'points> {
    /// a stroke of `points`, drawn with `pen` in `color`
    #[must_use]
    pub const fn new(pen: Pen, color: Color, points: PointBytes<'points>) -> Self {
        EncodedStroke {
            pen,
            color,
            color_rgba: None,
            thickness_scale: 1.0,
            starting_length: 0.0,
            points,
        }
    }
}

/// an item a node shows
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
#[non_exhaustive]
pub enum Shown {
    /// a layer or group, by its id
    Node(LayerId),
    /// a stroke
    Stroke(Slot),
    /// a highlight
    Highlight(Slot),
    /// a text item with an undecoded value
    Text(Slot),
}

/// the typed text a page shows
#[derive(Debug, Clone, PartialEq)]
#[non_exhaustive]
pub struct TextSnapshot {
    /// the characters, paragraphs separated by newlines
    pub text: String,
    /// inline formats in order, each with its offset in `text`
    pub formats: Vec<(TextOffset, InlineFormat)>,
    /// each paragraph's style, if set
    pub styles: Vec<Option<ParagraphStyle>>,
    /// the text box's left edge
    pub x: f64,
    /// the text box's top edge
    pub y: f64,
    /// the text box's width
    pub width: f32,
}

/// a change to what a page shows, where an offset into text counts UTF-16 code units
#[derive(Debug, Clone, PartialEq)]
#[non_exhaustive]
pub enum PageChange {
    /// a layer or group is shown in `parent` at `index`
    NodeAdd {
        /// the layer holding it, or [`LayerId::ROOT`]
        parent: LayerId,
        /// the index
        index: usize,
        /// the layer
        node: LayerId,
    },
    /// a node's name and visibility were set
    #[non_exhaustive]
    NodeSet {
        /// the node
        node: LayerId,
        /// its name, if set
        label: Option<String>,
        /// whether it is shown, if set
        visible: Option<bool>,
    },
    /// a stroke is shown in `node` at `index`
    StrokeAdd {
        /// the node
        node: LayerId,
        /// the index
        index: usize,
        /// the stroke, read with [`Page::stroke`]
        slot: Slot,
    },
    /// a highlight is shown in `node` at `index`
    HighlightAdd {
        /// the node
        node: LayerId,
        /// the index
        index: usize,
        /// the highlight, read with [`Page::highlight`]
        slot: Slot,
    },
    /// a text item is shown in `node` at `index`
    TextItemAdd {
        /// the node
        node: LayerId,
        /// the index
        index: usize,
        /// the item
        slot: Slot,
    },
    /// the item at `index` of `node` is no longer shown
    ItemRemove {
        /// the node
        node: LayerId,
        /// the index
        index: usize,
    },
    /// a node's shown items were replaced, or moved with the typed text its group is anchored to
    NodeReset {
        /// the node
        node: LayerId,
        /// the items, in order
        items: Vec<Shown>,
    },
    /// the typed text lost `removed` code units at `start` and gained `inserted` there
    TextSplice {
        /// the offset
        start: TextOffset,
        /// the number of code units removed
        removed: usize,
        /// the text inserted
        inserted: String,
        /// new formats, each with its offset into the text after the change
        formats: Vec<(TextOffset, InlineFormat)>,
    },
    /// the typed text was replaced
    TextReset {
        /// the text, or `None` if the page has none
        text: Option<TextSnapshot>,
    },
    /// a paragraph's style was set
    ParagraphStyle {
        /// the paragraph, counted from zero
        paragraph: usize,
        /// its style, if set
        style: Option<ParagraphStyle>,
    },
    /// the page's own settings were set, such as its selected layer or its size
    #[non_exhaustive]
    SceneInfo {
        /// the selected layer
        current_layer: Option<LayerId>,
        /// whether the template is shown
        background_visible: Option<bool>,
        /// whether the underlying document is shown
        root_document_visible: Option<bool>,
        /// the page size in device pixels
        paper_size: Option<(u32, u32)>,
    },
}

/// the changes to what a page shows since a version
#[derive(Debug, Clone)]
pub enum PageChanges<'page> {
    /// the changes since that version, in order, as the page keeps them
    Delta(PageDelta<'page>),
    /// everything the page shows, as changes from an empty page
    Reset(Vec<PageChange>),
}

/// the changes a page kept since a version, in order
#[derive(Debug, Clone)]
pub struct PageDelta<'page> {
    frames: std::collections::vec_deque::Iter<'page, Frame>,
    current: std::slice::Iter<'page, PageChange>,
    left: usize,
}

impl<'page> Iterator for PageDelta<'page> {
    type Item = &'page PageChange;

    fn next(&mut self) -> Option<&'page PageChange> {
        loop {
            if let Some(change) = self.current.next() {
                self.left = self.left.saturating_sub(1);
                return Some(change);
            }
            let frame = self.frames.next()?;
            self.current = frame.changes.as_deref().unwrap_or_default().iter();
        }
    }

    fn size_hint(&self) -> (usize, Option<usize>) {
        (self.left, Some(self.left))
    }
}

impl ExactSizeIterator for PageDelta<'_> {}

impl std::iter::FusedIterator for PageDelta<'_> {}

/// the name the tablet gives a page's first layer
pub const FIRST_LAYER_NAME: &str = "Layer 1";

// the ids the tablet gives the first layer of a page, as in `TABLET_BLANK_END`
const FIRST_LAYER: CrdtId = CrdtId::new(0, 11);
const FIRST_LAYER_LABEL: CrdtId = CrdtId::new(0, 12);
const FIRST_LAYER_ITEM: CrdtId = CrdtId::new(0, 13);
// the id a Paper Pro stamps the width of new typed text with
const TABLET_WIDTH_STAMP: CrdtId = CrdtId::new(0, 2);
// the ids a Paper Pro stamps a new page's size and text width setting with
const FIRST_PAGE_SIZE: CrdtId = CrdtId::new(0, 14);
const FIRST_TEXT_WIDTH: CrdtId = CrdtId::new(0, 15);

/// a page's version, which moves with every change and which only that page understands
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
#[cfg_attr(any(test, feature = "bindings"), derive(Default))]
pub struct PageVersion {
    /// the stamp of the page it is a version of
    page: u32,
    /// the version within that page, which starts at 1
    version: u64,
}

impl PageVersion {
    /// the version a pair from [`to_raw`](Self::to_raw) stands for
    #[cfg(feature = "bindings")]
    #[must_use]
    pub const fn from_raw((page, version): (u32, u64)) -> Self {
        Self { page, version }
    }

    /// the version as the stamp of its page and a number, for a binding to pass through
    #[cfg(feature = "bindings")]
    #[must_use]
    pub const fn to_raw(self) -> (u32, u64) {
        (self.page, self.version)
    }
}

#[cfg(test)]
impl std::ops::Add<u64> for PageVersion {
    type Output = Self;

    fn add(self, more: u64) -> Self {
        Self {
            page: self.page,
            version: self.version + more,
        }
    }
}

#[cfg(test)]
impl std::ops::Sub<u64> for PageVersion {
    type Output = Self;

    fn sub(self, less: u64) -> Self {
        Self {
            page: self.page,
            version: self.version - less,
        }
    }
}

/// the stamp a page's versions carry, which a clone takes anew
#[derive(Debug)]
struct VersionStamp(u32);

impl Clone for VersionStamp {
    fn clone(&self) -> Self {
        Self(super::model::next_stamp())
    }
}

/// the number of versions back that [`Page::changes_since`] answers with a delta
const KEPT_VERSIONS: usize = 1024;

/// the changes one version made, or `None` if they were not recorded
#[derive(Debug, Clone)]
struct Frame {
    version: u64,
    changes: Option<Vec<PageChange>>,
}

#[derive(Debug, Clone)]
enum State {
    /// held in the model, where `read_only` means it cannot be edited
    Held {
        model: Box<PageModel>,
        read_only: bool,
    },
    /// written as read and shown as nothing
    Unheld {
        bytes: Bytes,
        damage: Option<ResolveError>,
    },
    /// a version 3 or 5 page
    Legacy(HeldLegacy),
}

/// a page of a document
///
/// Create one with [`Page::read`] or [`Page::blank`], fetch one with
/// [`ClientFiles::page`][crate::ClientFiles::page], whose [`ClientPage`][crate::ClientPage] holds it,
/// or open one in a library with
/// [`DocumentPage::open`][crate::library::DocumentPage::open].
/// - [`layers`](Self::layers) lists its layers and [`text`](Self::text) reads its typed text.
/// - [`edit_as`](Self::edit_as) gives the [`PageMut`] that draws and types on it, and
///   [`authors`](Self::authors) lists the install ids that edited it.
/// - [`changes_since`](Self::changes_since) lists what the page shows differently since
///   an earlier [`version`](Self::version).
/// - [`merge`](Self::merge) merges two copies that were edited apart.
///
/// A version 6 page can be edited. A version 3 or 5 page is read only: its layers and
/// strokes read through [`layers`](Self::layers) as a version 6 page's do, with ids from
/// their place in the file, no names or highlights, and each stroke's width as its thickness
/// scale, and [`legacy`](Self::legacy) gives the file as read.
///
/// # Examples
///
/// ```
/// use rmapi::files::page::{
///     At, Color, DeviceModel, EncodedStroke, InstallId, Page, PageChanges, Pen, PointBytes,
///     TextOffset,
/// };
///
/// let mut page = Page::blank(DeviceModel::Rm110);
/// let mut edit = page.edit_as(InstallId::parse("0f1e2d3c-4b5a-4968-8778-695a4b3c2d1e")?)?;
/// let mut layer = edit.drawing_layer()?;
/// let points = PointBytes::packed(&[0; 14]).unwrap();
/// let mut drawn = EncodedStroke::new(Pen::Fineliner2, Color::Black, points);
/// drawn.thickness_scale = 2.0;
/// let stroke = layer.add_stroke(At::End, &drawn)?;
/// let shown = edit.page().version();
/// edit.text().or_create(DeviceModel::Rm110)?.insert(TextOffset::START, "typed")?;
/// std::assert_matches!(page.changes_since(shown), PageChanges::Delta(changes) if changes.len() == 2);
/// assert_eq!(page.stroke(stroke).unwrap().stroke().thickness_scale, 2.0);
/// assert_eq!(page.text().unwrap().to_string(), "typed");
/// # Ok::<(), Box<dyn std::error::Error>>(())
/// ```
#[cfg_attr(
    not(feature = "client"),
    doc = "",
    doc = "[crate::ClientFiles::page]: crate#features"
)]
#[cfg_attr(
    not(feature = "client"),
    doc = "",
    doc = "[crate::ClientPage]: crate#features"
)]
#[cfg_attr(
    not(feature = "library"),
    doc = "",
    doc = "[crate::library::DocumentPage::open]: crate#features"
)]
#[derive(Clone)]
pub struct Page {
    state: State,
    /// the slot edits are made under, and the install that claimed it
    author: Option<(u8, InstallId)>,
    stamp: VersionStamp,
    version: u64,
    frames: VecDeque<Frame>,
    /// the ops of the edits made through the page's objects, if they are kept
    kept_ops: Option<Vec<EditOp>>,
    /// whether the author was added to the author table, which is kept with the first op made
    claimed: bool,
}

/// a summary of the page, without its blocks or the install it is edited as
impl std::fmt::Debug for Page {
    fn fmt(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        formatter
            .debug_struct("Page")
            .field("version", &self.version())
            .field("layers", &self.layers().count())
            .field("text", &self.text().is_some())
            .field("read_only", &self.is_read_only())
            .finish_non_exhaustive()
    }
}

/// an editable copy of a page held as blocks, if their header is a version 6 header
impl TryFrom<&BlocksPage> for Page {
    type Error = ReadError;

    fn try_from(blocks: &BlocksPage) -> Result<Self, ReadError> {
        Self::read(&blocks.to_bytes())
    }
}

impl Page {
    /// read a page of version 3, 5 or 6
    ///
    /// # Errors
    /// [`ReadError`] if the header is not a `.rm` header of version 3, 5 or 6, a version
    /// 3 or 5 page is malformed, or a version 6 page holds more than
    /// [`MAX_BLOCKS`](super::MAX_BLOCKS) blocks.
    pub fn read(bytes: &[u8]) -> Result<Self, ReadError> {
        if let Some(version) = legacy_version(bytes)? {
            let legacy = LegacyPage::read(bytes, version)?;
            Ok(Self::of(State::Legacy(HeldLegacy::new(legacy))))
        } else {
            Self::read_v6(bytes)
        }
    }

    fn of(state: State) -> Self {
        Self {
            state,
            author: None,
            stamp: VersionStamp(super::model::next_stamp()),
            version: 1,
            frames: VecDeque::new(),
            kept_ops: None,
            claimed: false,
        }
    }

    fn read_v6(bytes: &[u8]) -> Result<Self, ReadError> {
        let state = match PageModel::read(bytes) {
            Ok(model) => State::Held {
                read_only: model.is_read_only(),
                model: Box::new(model),
            },
            Err(Unholdable::NotVersion6) => return Err(ReadError::NotVersion6),
            Err(Unholdable::TooManyBlocks) => return Err(ReadError::TooManyBlocks),
            Err(Unholdable::Resolve(error)) => State::Unheld {
                bytes: Bytes::copy_from_slice(bytes),
                damage: Some(error),
            },
            Err(Unholdable::Ambiguous) => State::Unheld {
                bytes: Bytes::copy_from_slice(bytes),
                damage: None,
            },
        };
        Ok(Self::of(state))
    }

    /// the version 3 or 5 page as read, or `None` for a version 6 page
    #[must_use]
    pub fn legacy(&self) -> Option<&LegacyPage> {
        self.held_legacy().map(|held| &held.page)
    }

    pub(crate) const fn held_legacy(&self) -> Option<&HeldLegacy> {
        match &self.state {
            State::Legacy(held) => Some(held),
            State::Held { .. } | State::Unheld { .. } => None,
        }
    }

    /// a page with a version 6 header and no blocks
    #[cfg(test)]
    pub(crate) fn empty() -> Self {
        Self::of_written(v6_header().to_vec())
    }

    /// the page of bytes this crate wrote, held unread should it fail to read them
    fn of_written(bytes: Vec<u8>) -> Self {
        Self::read(&bytes).unwrap_or_else(|_| {
            Self::of(State::Unheld {
                bytes: bytes.into(),
                damage: None,
            })
        })
    }

    /// a new page as a tablet of `model` writes it, with one layer named [`FIRST_LAYER_NAME`]
    #[must_use]
    pub fn blank(model: DeviceModel) -> Self {
        let scene_info = BlocksPage {
            header: v6_header(),
            blocks: vec![tablet_scene_info(model.screen())],
            trailing: Vec::new(),
        }
        .to_bytes();
        let mut bytes = v6_header().to_vec();
        bytes.extend_from_slice(TABLET_BLANK_START);
        bytes.extend_from_slice(scene_info.get(HEADER_LENGTH..).unwrap_or_default());
        bytes.extend_from_slice(TABLET_BLANK_END);
        Self::of_written(bytes)
    }

    /// whether [`edit_as`](Self::edit_as) fails with [`EditError::ReadOnly`]
    #[must_use]
    #[expect(
        clippy::missing_const_for_fn,
        reason = "const would promise that this stays the read of a plain field"
    )]
    pub fn is_read_only(&self) -> bool {
        !matches!(
            self.state,
            State::Held {
                read_only: false,
                ..
            }
        )
    }

    /// why the page shows nothing, if its items do not give one order
    #[must_use]
    #[expect(
        clippy::missing_const_for_fn,
        reason = "const would promise that this stays the read of a plain field"
    )]
    pub fn damage(&self) -> Option<&ResolveError> {
        match &self.state {
            State::Unheld { damage, .. } => damage.as_ref(),
            State::Held { .. } | State::Legacy(_) => None,
        }
    }

    pub(crate) fn model(&self) -> Option<&PageModel> {
        match &self.state {
            State::Held { model, .. } => Some(model),
            State::Unheld { .. } | State::Legacy(_) => None,
        }
    }

    fn editable(&mut self) -> Result<&mut PageModel, OpError> {
        match &mut self.state {
            State::Held {
                model,
                read_only: false,
            } => Ok(model),
            _ => Err(OpError::ReadOnly),
        }
    }

    /// the page as bytes
    #[must_use]
    pub fn to_bytes(&self) -> Vec<u8> {
        match &self.state {
            State::Held { model, .. } => model.to_bytes(),
            State::Unheld { bytes, .. } => bytes.to_vec(),
            State::Legacy(held) => held.page.to_bytes(),
        }
    }

    /// the page as bytes, shared with the page where it holds them as read
    #[cfg(feature = "client")]
    pub(crate) fn written_bytes(&self) -> Bytes {
        match &self.state {
            State::Unheld { bytes, .. } => bytes.clone(),
            State::Held { .. } | State::Legacy(_) => self.to_bytes().into(),
        }
    }

    /// merge `other`, another copy of this page, into this one
    ///
    /// Both copies' edits are kept, and the merged page is the same whichever copy is merged
    /// into the other. The page's versions number on, so
    /// [`changes_since`](Self::changes_since) an earlier version gives a reset.
    ///
    /// # Errors
    /// [`MergeError`] if a copy holds something a merge cannot write back, a part with no
    /// merge rule differs, or the merged page does not resolve; the page is left as it was.
    pub fn merge(&mut self, other: &Self) -> Result<(), MergeError> {
        let (ours, theirs) = (self.to_bytes(), other.to_bytes());
        if ours != theirs {
            let merged = merge_read(
                ReadSide::read_written(ours, MergeSide::Ours)?,
                ReadSide::read_written(theirs, MergeSide::Theirs)?,
            )?;
            let mut merged = Self::of_merged(&merged)?;
            merged.replace(self);
            *self = merged;
        }
        Ok(())
    }

    /// merge the account's copy, read from `account`, into this page, moving our authors,
    /// never the account's
    #[cfg(feature = "client")]
    pub(crate) fn merge_account_bytes(&mut self, account: Bytes) -> Result<(), MergeError> {
        let ours = self.written_bytes();
        let mut merged = if ours == account {
            self.copied()
        } else {
            Self::of_merged(&merge_into_blocks(
                ReadSide::read(ours, MergeSide::Ours)?,
                ReadSide::read(account, MergeSide::Theirs)?,
            )?)?
        };
        merged.replace(self);
        *self = merged;
        Ok(())
    }

    /// this page merged with the account's copy `account`, moving our authors, never the account's
    #[cfg(any(feature = "library", all(test, feature = "client")))]
    pub(crate) fn merge_into(&self, account: &Self) -> Result<Self, MergeError> {
        let (ours, theirs) = (self.to_bytes(), account.to_bytes());
        if ours == theirs {
            Ok(self.copied())
        } else {
            Self::of_merged(&merge_into_blocks(
                ReadSide::read_written(ours, MergeSide::Ours)?,
                ReadSide::read_written(theirs, MergeSide::Theirs)?,
            )?)
        }
    }

    /// a copy with no author and no kept ops, which is what merging two copies of the same
    /// bytes gives
    #[cfg(feature = "client")]
    fn copied(&self) -> Self {
        Self::of(self.state.clone())
    }

    /// the page that merged blocks make, held without writing and reading them
    pub(crate) fn of_merged(merged: &BlocksPage) -> Result<Self, MergeError> {
        match PageModel::of_blocks(merged) {
            Some(Ok(model)) => Ok(Self::of(State::Held {
                read_only: model.is_read_only(),
                model: Box::new(model),
            })),
            // a page the model does not hold as blocks is read from its bytes, which says how
            _ => Self::read(&merged.to_bytes()).map_err(|error| MergeError::Unreadable {
                side: MergeSide::Ours,
                error,
            }),
        }
    }

    /// the page as blocks, which are none for a version 3 or 5 page
    #[must_use]
    pub fn to_blocks(&self) -> BlocksPage {
        // the bytes of a page always start with the header, so the read cannot fail
        BlocksPage::read(&self.to_bytes()).unwrap_or_else(|_| BlocksPage {
            header: v6_header(),
            blocks: Vec::new(),
            trailing: Vec::new(),
        })
    }

    /// the version, which starts at 1 and moves with every change
    #[must_use]
    #[expect(
        clippy::missing_const_for_fn,
        reason = "const would promise that this stays the read of a plain field"
    )]
    pub fn version(&self) -> PageVersion {
        PageVersion {
            page: self.stamp.0,
            version: self.version,
        }
    }

    fn record(&mut self, changes: Option<Vec<PageChange>>) {
        self.version = self.version.saturating_add(1);
        self.frames.push_back(Frame {
            version: self.version,
            changes,
        });
        while self.frames.len() > KEPT_VERSIONS {
            self.frames.pop_front();
        }
    }

    /// place the groups an op may have moved, and record the changes it shows, if they were
    /// worked out, and then those of the groups that moved
    fn record_placed(&mut self, mut changes: Option<Vec<PageChange>>) {
        let moved = self.place_groups();
        if let Some(changes) = &mut changes {
            changes.extend(moved);
        }
        self.record(changes);
    }

    /// place the groups the edits since the last call may have moved, returning the changes that
    /// show those that did
    fn place_groups(&mut self) -> Vec<PageChange> {
        self.editable().map_or_else(
            |_| Vec::new(),
            |model| {
                let moved = model.place_groups();
                model.moved_changes(moved)
            },
        )
    }

    /// start a new version that earlier versions get a reset for
    #[cfg(feature = "library")]
    pub(crate) fn show_afresh(&mut self) {
        self.record(None);
    }

    /// number this page's versions on from `earlier`'s, which it replaces
    pub(crate) fn replace(&mut self, earlier: &Self) {
        self.stamp = VersionStamp(earlier.stamp.0);
        self.version = earlier.version;
        self.frames.clear();
        self.record(None);
    }

    /// the changes since `version`, or a reset with the whole page if they are not kept
    #[must_use]
    pub fn changes_since(&self, version: PageVersion) -> PageChanges<'_> {
        if version.page != self.stamp.0 {
            return PageChanges::Reset(self.shown());
        }
        let version = version.version;
        let oldest = self.frames.front().map_or(u64::MAX, |frame| frame.version);
        let kept = version == self.version || oldest <= version.saturating_add(1);
        if version > self.version || !kept {
            return PageChanges::Reset(self.shown());
        }
        let first = self
            .frames
            .iter()
            .position(|frame| frame.version > version)
            .unwrap_or(self.frames.len());
        let frames = self.frames.range(first..);
        let mut left = 0usize;
        for frame in frames.clone() {
            match &frame.changes {
                Some(changes) => left = left.saturating_add(changes.len()),
                None => return PageChanges::Reset(self.shown()),
            }
        }
        PageChanges::Delta(PageDelta {
            frames,
            current: [].iter(),
            left,
        })
    }

    /// everything the page shows, as changes from an empty page
    fn shown(&self) -> Vec<PageChange> {
        if let Some(held) = self.held_legacy() {
            let layers: Vec<CrdtId> = held.layer_nodes().collect();
            let mut changes = vec![PageChange::NodeReset {
                node: LayerId::ROOT,
                items: layers
                    .iter()
                    .map(|node| Shown::Node(self.layer_id(*node)))
                    .collect(),
            }];
            changes.extend(layers.iter().map(|node| PageChange::NodeReset {
                node: self.layer_id(*node),
                items: held.slots(*node).map(Shown::Stroke).collect(),
            }));
            changes
        } else {
            self.model().map_or_default(|model| model.render().reset())
        }
    }

    /// keep the op of each edit made through the page's objects
    #[cfg(any(feature = "library", test))]
    pub(crate) fn keep_ops(&mut self) {
        self.kept_ops.get_or_insert_default();
    }

    /// the highest counter of the ids the page holds or was told of, or 0 if it is not held to
    /// edit
    #[cfg(feature = "library")]
    pub(crate) fn highest_counter(&self) -> u64 {
        self.model().map_or(0, PageModel::highest_counter)
    }

    /// give new ids counters past `counter`, as if the page held an id of it
    #[cfg(feature = "library")]
    pub(crate) fn mint_past(&mut self, counter: u64) {
        if let Ok(model) = self.editable() {
            model.max_counter = model.max_counter.max(counter);
        }
    }

    /// whether an op is kept that [`take_ops`](Self::take_ops) has not handed out
    #[cfg(feature = "library")]
    pub(crate) fn has_ops(&self) -> bool {
        self.kept_ops.as_ref().is_some_and(|ops| !ops.is_empty())
    }

    /// the ops kept since the last call, in the order they were made
    #[cfg(any(feature = "library", test))]
    pub(crate) fn take_ops(&mut self) -> impl Iterator<Item = EditOp> + '_ {
        self.kept_ops.iter_mut().flat_map(|ops| ops.drain(..))
    }

    /// keep the op of an edit, if ops are kept
    pub(crate) fn made(&mut self, op: EditOp) {
        if let Some(ops) = &mut self.kept_ops {
            if std::mem::take(&mut self.claimed)
                && let Some((author, install)) = self.author
            {
                ops.push(EditOp::Author { author, install });
            }
            ops.push(op);
        }
    }

    /// make edits as `install`, returning its slot and the op that added it if it is new
    pub(crate) fn claim_author(
        &mut self,
        install: InstallId,
    ) -> Result<(u8, Option<EditOp>), EditError> {
        let model = self.editable().map_err(|_| EditError::ReadOnly)?;
        let (slot, op) = model.claim(install)?;
        if op.is_some() {
            self.record(Some(Vec::new()));
        }
        self.author = Some((slot, install));
        Ok((slot, op))
    }

    /// the page to edit as the install id `install`, which the page lists as an author
    ///
    /// # Errors
    /// [`EditError::ReadOnly`] if the page cannot be edited, [`EditError::Authors`] if its
    /// author table has no free author number or is damaged, and [`EditError::TooLarge`] if
    /// the page has no room to list another author.
    pub fn edit_as(&mut self, install: InstallId) -> Result<PageMut<'_>, EditError> {
        if !matches!(self.author, Some((_, held)) if held == install) {
            // kept so that a replay of the kept ops lists the install that made them
            self.claimed = self.claim_author(install)?.1.is_some();
        }
        Ok(PageMut::new(self))
    }

    /// the install ids that edited the page, as its author table lists them
    pub fn authors(&self) -> impl ExactSizeIterator<Item = InstallId> + DoubleEndedIterator + '_ {
        self.model()
            .map_or(&[][..], PageModel::author_rows)
            .iter()
            .map(AuthorId::install)
    }

    fn author_slot(&self) -> Result<u8, OpError> {
        if self.is_read_only() {
            Err(OpError::ReadOnly)
        } else {
            self.author
                .as_ref()
                .map(|(slot, _)| *slot)
                .ok_or(OpError::NoAuthor)
        }
    }

    /// apply an op that this page or another copy made, or leave the page unchanged
    #[cfg(any(test, fuzzing))]
    pub(crate) fn apply(&mut self, op: &EditOp) -> Result<(), OpError> {
        let changes = self.editable()?.apply(op, None)?;
        self.record_placed(changes);
        Ok(())
    }

    /// apply ops in order until one is refused, with the error of that one
    #[cfg(any(feature = "library", test))]
    pub(crate) fn replay<E>(
        &mut self,
        ops: impl IntoIterator<Item = Result<EditOp, E>>,
        refused: impl Fn(OpError) -> E,
    ) -> Result<(), E> {
        let replayed = ops.into_iter().try_for_each(|op| {
            let op = op?;
            let changes = self
                .editable()
                .and_then(|model| model.apply(&op, None))
                .map_err(&refused)?;
            self.record(changes);
            Ok(())
        });
        // once, as placing them lays out the whole text
        let moved = self.place_groups();
        if !moved.is_empty() {
            self.record(Some(moved));
        }
        replayed
    }

    fn apply_own(&mut self, op: EditOp, hint: Option<Vec<PageChange>>) -> Result<EditOp, OpError> {
        let changes = self.editable()?.apply(&op, hint)?;
        self.record_placed(changes);
        Ok(op)
    }

    /// draw a stroke on a node, returning its slot, and keep its op if ops are kept
    pub(crate) fn draw(
        &mut self,
        layer: CrdtId,
        at: At,
        stroke: &EncodedStroke<'_>,
    ) -> Result<Slot, OpError> {
        let author = self.author_slot()?;
        let keeps = self.kept_ops.is_some();
        let model = self.editable()?;
        let node = model.node_at(layer, at);
        let (left, right) = model.neighbors(node, at)?;
        let id = model.mint(author)?;
        let stroke = StrokeView::from(stroke).stored_in(model.shift_of(node));
        let changes = model.draw(node, (id, left, right), stroke)?;
        self.record(Some(changes));
        if keeps {
            self.made(EditOp::AddStroke {
                node,
                id,
                left,
                right,
                stroke: stroke.to_data(),
            });
        }
        self.slot_of(id).ok_or(OpError::ItemNotFound(id))
    }

    /// add strokes to a node, the first at `at` and each after the one before, all or none
    pub(crate) fn add_strokes<'points>(
        &mut self,
        layer: CrdtId,
        at: At,
        strokes: impl IntoIterator<Item = impl Borrow<EncodedStroke<'points>>>,
    ) -> Result<Slots, OpError> {
        let strokes: Vec<_> = strokes.into_iter().collect();
        // only the first stroke can fail on its own, so checking the room first leaves
        // nothing drawn when one would be refused
        self.editable()?.room_for_strokes(strokes.len())?;
        // found once, as every later stroke goes in the first one's node
        let node = self.editable()?.node_at(layer, at);
        let mut at = at;
        let mut drawn: Option<Range<u32>> = None;
        let mut page = 0;
        for stroke in strokes {
            let slot = self.draw(node, at, stroke.borrow())?;
            at = At::After(slot);
            page = slot.page;
            let first = drawn.map_or(slot.index, |drawn| drawn.start);
            drawn = Some(first..slot.index.saturating_add(1));
        }
        Ok(Slots {
            page,
            range: drawn.unwrap_or(0..0),
        })
    }

    /// add a highlight to a node, returning its slot
    pub(crate) fn add_highlight(
        &mut self,
        layer: CrdtId,
        at: At,
        mut highlight: Highlight,
    ) -> Result<(Slot, EditOp), OpError> {
        let author = self.author_slot()?;
        let model = self.editable()?;
        let node = model.node_at(layer, at);
        let (left, right) = model.neighbors(node, at)?;
        let id = model.mint(author)?;
        let stored = Shift::NONE.less(model.shift_of(node));
        for rectangle in &mut highlight.rectangles {
            *rectangle = stored.rectangle(*rectangle);
        }
        let op = self.apply_own(
            EditOp::AddHighlight {
                node,
                id,
                left,
                right,
                highlight,
            },
            None,
        )?;
        let slot = self.slot_of(id).ok_or(OpError::ItemNotFound(id))?;
        Ok((slot, op))
    }

    /// erase items of `node` or of a node nested in it
    pub(crate) fn erase_in(
        &mut self,
        node: CrdtId,
        slots: impl IntoIterator<Item = Slot>,
    ) -> Result<EditOp, OpError> {
        let items = self.editable()?.ids_in(node, slots)?;
        self.apply_own(EditOp::Erase { items }, None)
    }

    /// add a layer after the root's last item, returning its node id
    pub(crate) fn add_layer_node(
        &mut self,
        label: impl Into<String>,
    ) -> Result<(CrdtId, EditOp), OpError> {
        let author = self.author_slot()?;
        let model = self.editable()?;
        let (left, right) = model.neighbors(CrdtId::ROOT, At::End)?;
        let node = model.mint(author)?;
        let label_timestamp = PageModel::mint_after(node)?;
        let item = PageModel::mint_after(label_timestamp)?;
        let op = self.apply_own(
            EditOp::AddLayer {
                node,
                label: label.into(),
                label_timestamp,
                item,
                left,
                right,
            },
            None,
        )?;
        Ok((node, op))
    }

    /// the layer to draw on, with the op that added it if the page had none
    pub(crate) fn drawing_layer_node(&mut self) -> Result<(CrdtId, Option<EditOp>), OpError> {
        let held = self.model().and_then(|model| {
            model
                .scene_registers()
                .current_layer
                .filter(|current| model.layer_nodes().any(|layer| layer == *current))
                .or_else(|| model.layer_nodes().next())
        });
        if let Some(layer) = held {
            Ok((layer, None))
        } else if let Some(op) = self.add_first_layer()? {
            Ok((FIRST_LAYER, Some(op)))
        } else {
            let (layer, op) = self.add_layer_node(FIRST_LAYER_NAME)?;
            Ok((layer, Some(op)))
        }
    }

    /// add the layer the tablet makes on a new page, if the root is empty and its ids are free
    fn add_first_layer(&mut self) -> Result<Option<EditOp>, OpError> {
        self.author_slot()?;
        let model = self.editable()?;
        if !model.sequence_ids(CrdtId::ROOT).is_empty() {
            return Ok(None);
        }
        let op = EditOp::AddLayer {
            node: FIRST_LAYER,
            label: FIRST_LAYER_NAME.to_owned(),
            label_timestamp: FIRST_LAYER_LABEL,
            item: FIRST_LAYER_ITEM,
            left: CrdtId::END,
            right: CrdtId::END,
        };
        match self.apply_own(op, None) {
            Ok(op) => Ok(Some(op)),
            Err(OpError::Taken(_)) => Ok(None),
            Err(error) => Err(error),
        }
    }

    /// rename a layer
    pub(crate) fn rename_layer(
        &mut self,
        layer: CrdtId,
        label: impl Into<String>,
    ) -> Result<EditOp, OpError> {
        let author = self.author_slot()?;
        let model = self.editable()?;
        if !model.tree_nodes.contains_key(&layer.key()) {
            return Err(OpError::NodeNotFound(layer));
        }
        let timestamp = model.mint(author)?;
        self.apply_own(
            EditOp::Label {
                node: layer,
                timestamp,
                label: label.into(),
            },
            None,
        )
    }

    /// show or hide a layer
    pub(crate) fn set_layer_visible(
        &mut self,
        layer: CrdtId,
        visible: bool,
    ) -> Result<EditOp, OpError> {
        let author = self.author_slot()?;
        let model = self.editable()?;
        if !model.tree_nodes.contains_key(&layer.key()) {
            return Err(OpError::NodeNotFound(layer));
        }
        let timestamp = model.mint(author)?;
        self.apply_own(
            EditOp::Visible {
                node: layer,
                timestamp,
                visible,
            },
            None,
        )
    }

    /// select a layer
    pub(crate) fn set_current_layer(&mut self, layer: CrdtId) -> Result<EditOp, OpError> {
        let author = self.author_slot()?;
        let model = self.editable()?;
        if !model.has_node(layer) {
            return Err(OpError::NodeNotFound(layer));
        }
        let timestamp = model.mint(author)?;
        self.apply_own(EditOp::CurrentLayer { timestamp, layer }, None)
    }

    /// add empty typed text in the box a tablet of `model` gives it
    pub(crate) fn create_text(&mut self, model: DeviceModel) -> Result<EditOp, OpError> {
        let registers = self.editable()?.scene_registers();
        let page_width = registers
            .paper_size
            .map_or_else(|| model.screen().width, |(width, _)| width);
        let setting = registers
            .text_width_setting
            .map_or(TextWidth::Wide, |setting| {
                TextWidth::from_code(setting.value)
            });
        let TextBox { x, y, width } = TextBox::of_tablet(page_width, setting);
        let stamp = Some(TABLET_WIDTH_STAMP);
        self.apply_own(EditOp::CreateText { x, y, width, stamp }, None)
    }

    /// set the typed text's width setting, and the box to the width a tablet gives it
    pub(crate) fn set_text_width(&mut self, setting: TextWidth) -> Result<EditOp, OpError> {
        let author = self.author_slot()?;
        let model = self.editable()?;
        if model.text.is_none() {
            return Err(OpError::NoText);
        }
        // only tablets 1404 wide wrote pages that record no size
        let page_width = model
            .scene_registers()
            .paper_size
            .map_or(1404, |(width, _)| width);
        let width = setting.width_on(page_width);
        // a tablet stamps the setting and then the width
        let timestamp = model.mint(author)?;
        let width_timestamp = PageModel::mint_after(timestamp)?;
        self.apply_own(
            EditOp::TextWidth {
                setting,
                timestamp,
                width,
                width_timestamp,
            },
            None,
        )
    }

    /// the page size in device pixels, if the page records one
    #[must_use]
    pub fn paper_size(&self) -> Option<(u32, u32)> {
        self.model()?.scene_registers().paper_size
    }

    /// replace the typed text in `range`, counted in UTF-16 code units, with `text`
    pub(crate) fn replace_text(
        &mut self,
        range: Range<usize>,
        text: &str,
    ) -> Result<EditOp, OpError> {
        let author = self.author_slot()?;
        let model = self.editable()?;
        let (op, changes) = model.plan_replace_text(author, range, text)?;
        self.apply_own(op, Some(changes))
    }

    /// insert an inline format code at `offset`, counted in UTF-16 code units
    pub(crate) fn insert_format(&mut self, offset: usize, code: u32) -> Result<EditOp, OpError> {
        let author = self.author_slot()?;
        let model = self.editable()?;
        let (op, changes) = model.plan_format(author, offset, code)?;
        self.apply_own(op, Some(changes))
    }

    /// insert `text` at `offset` between the codes `on` and `off`, and keep the ops if ops are kept
    pub(crate) fn insert_formatted(
        &mut self,
        offset: usize,
        text: &str,
        codes: (u32, u32),
    ) -> Result<(), OpError> {
        let author = self.author_slot()?;
        let planned = self
            .editable()?
            .plan_formatted(author, offset, text, codes)?;
        for (op, hint) in planned {
            let model = self.editable()?;
            let shown = model.apply(&op, hint)?.unwrap_or_else(|| {
                vec![PageChange::TextReset {
                    text: model.text_snapshot(),
                }]
            });
            self.record_placed(Some(shown));
            self.made(op);
        }
        Ok(())
    }

    /// set the style of the paragraph holding UTF-16 `offset`
    pub(crate) fn set_paragraph_style(
        &mut self,
        offset: usize,
        style: ParagraphStyle,
    ) -> Result<EditOp, OpError> {
        let author = self.author_slot()?;
        let model = self.editable()?;
        let char_id = model.paragraph_start(offset)?;
        let timestamp = model.mint(author)?;
        self.apply_own(
            EditOp::ParagraphStyle {
                char_id,
                timestamp,
                style,
            },
            None,
        )
    }

    /// the id of the item at a slot
    #[cfg(any(test, fuzzing))]
    pub(crate) fn id_of(&self, slot: Slot) -> Option<CrdtId> {
        Some(self.model()?.item(slot)?.id)
    }

    /// the slot of the item holding `id`
    pub(crate) fn slot_of(&self, id: CrdtId) -> Option<Slot> {
        self.model()?.slot_of(id)
    }

    /// the items a node shows, in order
    #[cfg(any(test, fuzzing))]
    pub(crate) fn items(&self, node: CrdtId) -> Vec<Shown> {
        self.model().map_or_default(|model| model.item_refs(node))
    }

    /// the ids of a node's sequence in order, erased items included
    #[cfg(any(test, fuzzing))]
    pub(crate) fn sequence(&self, node: CrdtId) -> Vec<CrdtId> {
        self.model()
            .map_or_default(|model| model.sequence_ids(node))
    }

    /// the typed text as one value, if any
    #[cfg(test)]
    pub(crate) fn text_snapshot(&self) -> Option<TextSnapshot> {
        self.model()?.text_snapshot()
    }

    /// the page's layers, in order
    pub fn layers(&self) -> impl Iterator<Item = Layer<'_>> {
        let legacy = self
            .held_legacy()
            .into_iter()
            .flat_map(HeldLegacy::layer_nodes);
        self.model()
            .into_iter()
            .flat_map(PageModel::layer_nodes)
            .chain(legacy)
            .map(|node| Layer::new(self, node))
    }

    /// the layer with this id
    #[must_use]
    pub fn layer(&self, id: LayerId) -> Option<Layer<'_>> {
        if self.held_legacy().is_some() {
            return self.layers().find(|layer| layer.id() == id);
        }
        let model = self.model()?;
        let node = model.node_of(id)?;
        let node = model.layer_nodes().find(|found| *found == node)?;
        Some(Layer::new(self, node))
    }

    /// the id that names the node `node` in every copy of the page
    pub(crate) fn layer_id(&self, node: CrdtId) -> LayerId {
        self.model().map_or_else(
            || LayerId::of(LastingId::of(node, None)),
            |model| model.layer_id(node),
        )
    }

    /// the node `layer` names in this page
    #[cfg(any(test, fuzzing))]
    pub(crate) fn node_of(&self, layer: LayerId) -> Option<CrdtId> {
        self.model()?.node_of(layer)
    }

    /// the stroke a handle names, if it names one
    #[must_use]
    pub fn stroke(&self, handle: Slot) -> Option<StrokeRef<'_>> {
        if let Some(held) = self.held_legacy() {
            return held.stroke(handle);
        }
        let model = self.model()?;
        let item = model.item(handle).filter(|item| item.live())?;
        let Some(ItemValue::Stroke(stroke)) = &item.value else {
            return None;
        };
        let shift = model.shift_of(item.parent);
        Some(StrokeRef {
            handle,
            id: model.drawn_id(item.id),
            stroke: EncodedStroke {
                pen: stroke.pen,
                color: stroke.color,
                color_rgba: stroke.color_rgba,
                thickness_scale: stroke.thickness_scale,
                starting_length: stroke.starting_length,
                points: PointBytes::of(
                    PointEncoding::of_version(item.form.current_version),
                    model.points_of(stroke),
                )
                .moved(shift),
            },
            bounds: stroke.bounds.map(|bounds| shift.bounds(bounds)),
        })
    }

    /// the highlight a handle names, if it names one
    #[must_use]
    pub fn highlight(&self, handle: Slot) -> Option<HighlightRef<'_>> {
        let model = self.model()?;
        let item = model.item(handle).filter(|item| item.live())?;
        match &item.value {
            Some(ItemValue::Highlight(stored)) => Some(HighlightRef {
                handle,
                id: model.drawn_id(item.id),
                highlight: &stored.highlight,
                shift: model.shift_of(item.parent),
            }),
            _ => None,
        }
    }

    /// the typed text, if the page has any
    #[must_use]
    pub fn text(&self) -> Option<Text<'_>> {
        self.model()?.text.as_ref()?;
        Some(Text::new(self))
    }
}
