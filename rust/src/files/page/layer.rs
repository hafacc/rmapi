//! the layers of a [`Page`], and the strokes and highlights on them

use super::codes::Color;
use super::editable::{At, EncodedStroke, Page, PointBytes, StrokePoint};
use super::error::LayerError;
use super::model::{Bounds, Shift, Slot, Slots, encode_points};
use super::v6::{CrdtId, Rectangle, Stroke, WireHighlight};
use crate::entities::InstallId;
use std::borrow::Borrow;

/// an item of a page named by the install that made it and that install's counter, which holds
/// when a merge gives the install another author number
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, PartialOrd, Ord)]
pub(crate) struct LastingId {
    author: Maker,
    counter: u64,
}

/// who made an item, as a [`LastingId`] names them
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, PartialOrd, Ord)]
enum Maker {
    /// an author the page's author table lists
    Install(InstallId),
    /// an author number the page's author table does not list
    Unlisted(u8),
}

impl LastingId {
    /// the id of the item `item`, made by `install` where the author table lists one
    pub(crate) const fn of(item: CrdtId, install: Option<InstallId>) -> Self {
        let author = match install {
            Some(install) => Maker::Install(install),
            None => Maker::Unlisted(item.author),
        };
        Self {
            author,
            counter: item.counter,
        }
    }

    /// the install that made the item, if the page's author table lists it
    pub(crate) const fn install(self) -> Option<InstallId> {
        match self.author {
            Maker::Install(install) => Some(install),
            Maker::Unlisted(_) => None,
        }
    }

    /// the author number of an author the table does not list
    pub(crate) const fn unlisted(self) -> Option<u8> {
        match self.author {
            Maker::Install(_) => None,
            Maker::Unlisted(author) => Some(author),
        }
    }

    /// the making author's counter for the item
    pub(crate) const fn counter(self) -> u64 {
        self.counter
    }

    /// the id as bytes: a tag, the install's bytes or the unlisted author number, the counter
    #[cfg(feature = "bindings")]
    fn to_raw(self) -> [u8; RAW_LEN] {
        let (tag, author) = match self.author {
            Maker::Install(install) => (0, *install.as_bytes()),
            Maker::Unlisted(author) => {
                let mut bytes = [0; 16];
                if let Some(first) = bytes.first_mut() {
                    *first = author;
                }
                (UNLISTED_TAG, bytes)
            }
        };
        let mut raw = [0; RAW_LEN];
        let bytes = std::iter::once(tag)
            .chain(author)
            .chain(self.counter.to_le_bytes());
        for (into, byte) in raw.iter_mut().zip(bytes) {
            *into = byte;
        }
        raw
    }

    /// the id `raw` from [`to_raw`](Self::to_raw) spells
    #[cfg(feature = "bindings")]
    fn from_raw(raw: [u8; RAW_LEN]) -> Self {
        let (tag, rest) = raw.split_at(1);
        let (author, counter) = rest.split_at(16);
        let author = if tag == [UNLISTED_TAG] {
            Maker::Unlisted(author.first().copied().unwrap_or_default())
        } else {
            Maker::Install(InstallId::from_bytes(author.try_into().unwrap_or_default()))
        };
        Self {
            author,
            counter: u64::from_le_bytes(counter.try_into().unwrap_or_default()),
        }
    }
}

/// the length of an id as [`LayerId::to_raw`] and [`DrawnId::to_raw`] give it
#[cfg(feature = "bindings")]
const RAW_LEN: usize = 25;

/// the first byte of a raw id whose author the page's author table does not list
#[cfg(feature = "bindings")]
const UNLISTED_TAG: u8 = 1;

impl std::fmt::Display for LastingId {
    fn fmt(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self.author {
            Maker::Install(install) => write!(formatter, "{install}:{}", self.counter),
            Maker::Unlisted(author) => write!(formatter, "{author}:{}", self.counter),
        }
    }
}

/// the id of a layer, which names the same layer in every copy of a page, across reads, merges
/// and syncs
///
/// Like a [`DrawnId`], it is made from the install that added the layer, so it holds when a
/// merge gives that install another author number, and names nothing on a page whose author
/// table does not list that install.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, PartialOrd, Ord)]
pub struct LayerId(LastingId);

impl LayerId {
    /// the page's root, which holds its layers and is not one itself
    pub const ROOT: Self = Self(LastingId::of(CrdtId::ROOT, None));

    /// the id of a layer named as `lasting`
    pub(crate) const fn of(lasting: LastingId) -> Self {
        Self(lasting)
    }

    /// the layer as its makers name it
    pub(crate) const fn lasting(self) -> LastingId {
        self.0
    }

    /// the id as bytes, for a language binding to carry
    #[cfg(feature = "bindings")]
    #[must_use]
    pub fn to_raw(self) -> [u8; RAW_LEN] {
        self.0.to_raw()
    }

    /// the id for bytes from [`to_raw`](Self::to_raw)
    #[cfg(feature = "bindings")]
    #[must_use]
    pub fn from_raw(raw: [u8; RAW_LEN]) -> Self {
        Self(LastingId::from_raw(raw))
    }
}

impl std::fmt::Display for LayerId {
    fn fmt(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        std::fmt::Display::fmt(&self.0, formatter)
    }
}

/// the id of a stroke or highlight, which names the same one with the same points in every copy
/// of a page, across reads, merges and syncs
///
/// Unlike a [`Slot`], it is made from the install that drew the item and that install's counter,
/// so it holds when a merge gives the install another author number. An item whose author the
/// page's author table does not list is named by its author number, until a merge lists one.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub struct DrawnId(LastingId);

impl DrawnId {
    /// the id of an item named as `lasting`
    pub(crate) const fn of(lasting: LastingId) -> Self {
        Self(lasting)
    }

    /// the install that drew the item, if the page's author table lists it
    #[must_use]
    pub const fn install(self) -> Option<InstallId> {
        self.0.install()
    }

    /// the drawing author's counter for the item
    #[must_use]
    pub const fn counter(self) -> u64 {
        self.0.counter()
    }

    /// the id as bytes, for a language binding to carry
    #[cfg(feature = "bindings")]
    #[must_use]
    pub fn to_raw(self) -> [u8; RAW_LEN] {
        self.0.to_raw()
    }

    /// the id for bytes from [`to_raw`](Self::to_raw)
    #[cfg(feature = "bindings")]
    #[must_use]
    pub fn from_raw(raw: [u8; RAW_LEN]) -> Self {
        Self(LastingId::from_raw(raw))
    }
}

impl std::fmt::Display for DrawnId {
    fn fmt(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        std::fmt::Display::fmt(&self.0, formatter)
    }
}

/// a stroke on a page
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct StrokeRef<'page> {
    pub(crate) handle: Slot,
    pub(crate) id: DrawnId,
    pub(crate) stroke: EncodedStroke<'page>,
    pub(crate) bounds: Option<Bounds>,
}

impl<'page> StrokeRef<'page> {
    /// the handle that names the stroke while the page is held
    #[must_use]
    #[expect(
        clippy::missing_const_for_fn,
        reason = "const would promise that the handle stays a plain borrow of its page"
    )]
    pub fn slot(&self) -> Slot {
        self.handle
    }

    /// the id that names the stroke in every copy of the page
    #[must_use]
    #[expect(
        clippy::missing_const_for_fn,
        reason = "const would promise that the handle stays a plain borrow of its page"
    )]
    pub fn id(&self) -> DrawnId {
        self.id
    }

    /// the stroke
    #[must_use]
    #[expect(
        clippy::missing_const_for_fn,
        reason = "const would promise that the handle stays a plain borrow of its page"
    )]
    pub fn stroke(&self) -> EncodedStroke<'page> {
        self.stroke
    }

    /// the points, decoded to the same units whichever the encoding or the page's version
    pub fn points(
        &self,
    ) -> impl ExactSizeIterator<Item = StrokePoint> + DoubleEndedIterator + use<'page> {
        self.stroke.points.points()
    }

    /// the smallest rectangle holding the points whose coordinates are finite, or `None` if
    /// none are
    #[must_use]
    #[expect(
        clippy::missing_const_for_fn,
        reason = "const would promise that the handle stays a plain borrow of its page"
    )]
    pub fn bounds(&self) -> Option<Bounds> {
        self.bounds
    }
}

/// a highlight over underlying text
#[derive(Debug, Clone, PartialEq)]
#[non_exhaustive]
pub struct Highlight {
    /// the offset into the underlying text, if any
    pub start: Option<u32>,
    /// the length, if any
    pub length: Option<u32>,
    /// the color
    pub color: Color,
    /// the highlighted text
    pub text: String,
    /// the highlight's rectangles
    pub rectangles: Vec<Rectangle>,
    /// the color as `0xAARRGGBB`, if any
    pub color_rgba: Option<u32>,
}

impl Highlight {
    /// a highlight of `text` in `color` over `rectangles`
    #[must_use]
    pub fn new(color: Color, text: impl Into<String>, rectangles: Vec<Rectangle>) -> Self {
        Self {
            start: None,
            length: None,
            color,
            text: text.into(),
            rectangles,
            color_rgba: None,
        }
    }

    /// the highlight a file stores as `highlight`
    pub(crate) fn of_wire(highlight: WireHighlight) -> Self {
        Self {
            start: highlight.start,
            length: highlight.length,
            color: highlight.color,
            text: highlight.text.text,
            rectangles: highlight.rectangles,
            color_rgba: highlight.color_rgba,
        }
    }
}

/// a highlight on a page
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct HighlightRef<'page> {
    pub(crate) handle: Slot,
    pub(crate) id: DrawnId,
    pub(crate) highlight: &'page Highlight,
    /// how far from their stored places its rectangles are
    pub(crate) shift: Shift,
}

impl<'page> HighlightRef<'page> {
    /// the handle that names the highlight while the page is held
    #[must_use]
    #[expect(
        clippy::missing_const_for_fn,
        reason = "const would promise that the handle stays a plain borrow of its page"
    )]
    pub fn slot(&self) -> Slot {
        self.handle
    }

    /// the id that names the highlight in every copy of the page
    #[must_use]
    #[expect(
        clippy::missing_const_for_fn,
        reason = "const would promise that the handle stays a plain borrow of its page"
    )]
    pub fn id(&self) -> DrawnId {
        self.id
    }

    /// the highlighted text
    #[must_use]
    pub fn text(&self) -> &'page str {
        &self.highlight.text
    }

    /// the offset into the underlying text, if any
    #[must_use]
    pub const fn start(&self) -> Option<u32> {
        self.highlight.start
    }

    /// the length, if any
    #[must_use]
    pub const fn length(&self) -> Option<u32> {
        self.highlight.length
    }

    /// the color
    #[must_use]
    pub const fn color(&self) -> Color {
        self.highlight.color
    }

    /// the color as `0xAARRGGBB`, if any
    #[must_use]
    pub const fn color_rgba(&self) -> Option<u32> {
        self.highlight.color_rgba
    }

    /// the highlight's rectangles, where the tablet shows them
    pub fn rectangles(
        &self,
    ) -> impl ExactSizeIterator<Item = Rectangle> + DoubleEndedIterator + use<'page> {
        let shift = self.shift;
        self.highlight
            .rectangles
            .iter()
            .map(move |rectangle| shift.rectangle(*rectangle))
    }

    /// a copy to change or to add to a page
    #[must_use]
    pub fn to_highlight(&self) -> Highlight {
        Highlight {
            rectangles: self.rectangles().collect(),
            ..self.highlight.clone()
        }
    }
}

/// a layer of a page
#[derive(Debug, Clone, Copy)]
pub struct Layer<'page> {
    page: &'page Page,
    node: CrdtId,
}

/// two layers are equal if they are the same layer of the same page value
impl PartialEq for Layer<'_> {
    fn eq(&self, other: &Self) -> bool {
        std::ptr::eq(self.page, other.page) && self.node == other.node
    }
}

impl Eq for Layer<'_> {}

impl<'page> Layer<'page> {
    pub(crate) const fn new(page: &'page Page, node: CrdtId) -> Self {
        Layer { page, node }
    }

    /// the id that names the layer in every copy of the page
    #[must_use]
    pub fn id(&self) -> LayerId {
        self.page.layer_id(self.node)
    }

    /// the node the layer is in this page
    #[cfg(test)]
    pub(crate) const fn node(&self) -> CrdtId {
        self.node
    }

    /// the layer's name, which is empty if it has none
    #[must_use]
    pub fn name(&self) -> &'page str {
        self.registers().0.unwrap_or_default()
    }

    /// whether the layer is shown
    #[must_use]
    pub fn is_visible(&self) -> bool {
        self.registers().1.unwrap_or(true)
    }

    /// whether the layer is the page's selected layer
    #[must_use]
    pub fn is_current(&self) -> bool {
        self.page
            .model()
            .and_then(|model| model.scene_registers().current_layer)
            == Some(self.node)
    }

    /// the layer's strokes, in drawing order
    pub fn strokes(&self) -> impl Iterator<Item = StrokeRef<'page>> + use<'page> {
        let page = self.page;
        self.drawn()
            .into_iter()
            .filter_map(|slot| page.stroke(slot))
    }

    /// the layer's highlights, in order
    pub fn highlights(&self) -> impl Iterator<Item = HighlightRef<'page>> + use<'page> {
        let page = self.page;
        self.drawn()
            .into_iter()
            .filter_map(|slot| page.highlight(slot))
    }

    /// whether a handle names a stroke or highlight of this layer, erased or not
    #[must_use]
    pub fn contains(&self, handle: Slot) -> bool {
        if let Some(held) = self.page.held_legacy() {
            held.holds(self.node, handle)
        } else {
            self.page
                .model()
                .is_some_and(|model| model.holds(self.node, handle))
        }
    }

    fn registers(&self) -> (Option<&'page str>, Option<bool>) {
        self.page
            .model()
            .map_or((None, None), |model| model.node_registers(self.node))
    }

    pub(crate) fn drawn(&self) -> Vec<Slot> {
        if let Some(held) = self.page.held_legacy() {
            held.slots(self.node).collect()
        } else {
            self.page
                .model()
                .map_or_default(|model| model.drawn(self.node))
        }
    }
}

/// a layer of a page, to edit
///
/// # Errors
/// Every edit fails with [`LayerError::CountersUsedUp`] on a page with no id left, and with
/// [`LayerError::Damaged`] on a damaged page. An edit that adds a stroke or highlight fails
/// with [`LayerError::TooLarge`] if the page would hold more than a page may.
#[derive(Debug)]
pub struct LayerMut<'page> {
    page: &'page mut Page,
    node: CrdtId,
}

impl<'page> LayerMut<'page> {
    pub(crate) const fn new(page: &'page mut Page, node: CrdtId) -> Self {
        LayerMut { page, node }
    }

    /// the id that names the layer in every copy of the page
    #[must_use]
    pub fn id(&self) -> LayerId {
        self.page.layer_id(self.node)
    }

    /// the node the layer is in this page
    #[cfg(test)]
    pub(crate) const fn node(&self) -> CrdtId {
        self.node
    }

    /// the layer, to read
    #[must_use]
    #[expect(
        clippy::missing_const_for_fn,
        reason = "const would promise that the handle stays a plain borrow of its page"
    )]
    pub fn layer(&self) -> Layer<'_> {
        Layer::new(self.page, self.node)
    }

    /// draw a stroke
    ///
    /// # Errors
    /// As for [`LayerMut`], or [`LayerError::SlotNotFound`] for an [`At::After`] handle that
    /// names no item placed in this layer.
    pub fn add_stroke(&mut self, at: At, stroke: &EncodedStroke<'_>) -> Result<Slot, LayerError> {
        Ok(self.page.draw(self.node, at, stroke)?)
    }

    /// draw a copy of a stroke read from a page's blocks, under new ids
    ///
    /// Its points are taken as places on the page. A block of a group anchored to the typed
    /// text stores them from there, so copy such a stroke as [`StrokeRef::stroke`] gives it.
    ///
    /// # Errors
    /// As for [`add_stroke`](Self::add_stroke).
    pub fn add_stroke_from(&mut self, at: At, stroke: &Stroke) -> Result<Slot, LayerError> {
        let (encoding, points) = encode_points(&stroke.points);
        let drawn = EncodedStroke {
            pen: stroke.pen,
            color: stroke.color,
            color_rgba: stroke.color_rgba,
            thickness_scale: stroke.thickness_scale,
            starting_length: stroke.starting_length,
            points: PointBytes::of(encoding, &points),
        };
        self.add_stroke(at, &drawn)
    }

    /// draw strokes, the first at `at` and each after the one before, and return their handles
    ///
    /// # Errors
    /// As for [`add_stroke`](Self::add_stroke). On an error no stroke is drawn.
    pub fn add_strokes<'points>(
        &mut self,
        at: At,
        strokes: impl IntoIterator<Item = impl Borrow<EncodedStroke<'points>>>,
    ) -> Result<Slots, LayerError> {
        Ok(self.page.add_strokes(self.node, at, strokes)?)
    }

    /// add a highlight
    ///
    /// Its rectangles are taken as places on the page. A block of a group anchored to the typed
    /// text stores them from there, so copy such a highlight as [`HighlightRef::to_highlight`]
    /// gives it.
    ///
    /// # Errors
    /// As for [`add_stroke`](Self::add_stroke).
    pub fn add_highlight(&mut self, at: At, highlight: Highlight) -> Result<Slot, LayerError> {
        let (slot, op) = self.page.add_highlight(self.node, at, highlight)?;
        self.page.made(op);
        Ok(slot)
    }

    /// erase strokes and highlights of this layer, all or none
    ///
    /// # Errors
    /// As for [`LayerMut`], or [`LayerError::SlotNotFound`] for a handle that names no item
    /// of this layer.
    pub fn erase(
        &mut self,
        items: impl IntoIterator<Item = impl Borrow<Slot>>,
    ) -> Result<(), LayerError> {
        let slots = items.into_iter().map(|slot| *slot.borrow());
        let op = self.page.erase_in(self.node, slots)?;
        self.page.made(op);
        Ok(())
    }

    /// rename the layer
    ///
    /// # Errors
    /// As for [`LayerMut`].
    pub fn rename(&mut self, name: &str) -> Result<(), LayerError> {
        let op = self.page.rename_layer(self.node, name)?;
        self.page.made(op);
        Ok(())
    }

    /// show or hide the layer
    ///
    /// # Errors
    /// As for [`LayerMut`].
    pub fn set_visible(&mut self, visible: bool) -> Result<(), LayerError> {
        let op = self.page.set_layer_visible(self.node, visible)?;
        self.page.made(op);
        Ok(())
    }

    /// make the layer the page's selected layer
    ///
    /// # Errors
    /// As for [`LayerMut`].
    pub fn make_current(&mut self) -> Result<(), LayerError> {
        let op = self.page.set_current_layer(self.node)?;
        self.page.made(op);
        Ok(())
    }
}

#[cfg(all(test, feature = "bindings"))]
mod tests {
    use super::{DrawnId, LastingId, LayerId};
    use crate::entities::InstallId;
    use crate::files::page::v6::CrdtId;

    #[test]
    fn a_raw_id_reads_back_as_the_id_it_was_whether_its_author_is_listed_or_not() {
        let install = InstallId::from_bytes([7; 16]);
        let listed = LastingId::of(CrdtId::new(9, 1 << 40), Some(install));
        let unlisted = LastingId::of(CrdtId::new(9, 1 << 40), None);
        for lasting in [listed, unlisted] {
            let layer = LayerId::of(lasting);
            assert_eq!(LayerId::from_raw(layer.to_raw()), layer);
            let drawn = DrawnId::of(lasting);
            assert_eq!(DrawnId::from_raw(drawn.to_raw()), drawn);
        }
        assert_ne!(LayerId::of(listed).to_raw(), LayerId::of(unlisted).to_raw());
        let nil = LastingId::of(CrdtId::new(0, 1), Some(InstallId::from_bytes([0; 16])));
        assert_ne!(LayerId::of(nil).to_raw(), LayerId::ROOT.to_raw());
    }
}
