//! the representation of a version 6 page that reading, editing, merging and writing share

mod edit;
pub(crate) mod order;
mod placement;
mod read;
mod render;
mod text;
pub(crate) mod tree;
mod write;

use placement::Placement;
pub(crate) use placement::Shift;
pub(crate) use read::Unholdable;
pub(crate) use text::TextPiece;

use super::codes::{Color, Pen};
use super::editable::PageChange;
use super::ids::{BlockRank, item_rank};
use super::layer::Highlight;
use super::scene::{MAX_NESTING, Placed, ResolveError, RunShape, newer, reading_parts, run_rights};
#[cfg(test)]
use super::scene::{state_run_rights, text_items_in_reading_order};
use super::v6::{
    Block, BlockBody, CrdtId, HEADER_LENGTH, IdKey, LwwValue, ParagraphStyle, Points, SequenceItem,
    StyleValue, TextRun, TextStyle, UnparsedItem, WireHighlight, whole_size,
};
use super::v6_write::HighlightFields;
use order::{Order, RecordInfo, Records, offset_id};
use std::borrow::Cow;
use std::collections::{BTreeMap, BTreeSet};
use std::ops::Range;
use std::sync::atomic::{AtomicU32, Ordering};
use tree::Counts;

/// the handle of a stroke or highlight on the [`Page`](super::Page) that gave it and on clones made
/// after it was given
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub struct Slot {
    /// the stamp of the page that gave the handle
    pub(crate) page: u32,
    /// the item's place in that page
    pub(crate) index: u32,
}

impl Slot {
    /// the handle as a number, for a language binding to carry
    #[cfg(feature = "bindings")]
    #[must_use]
    pub fn to_raw(self) -> u64 {
        (u64::from(self.page) << 32) | u64::from(self.index)
    }

    /// the handle for a number from [`to_raw`](Slot::to_raw)
    #[cfg(feature = "bindings")]
    #[must_use]
    pub fn from_raw(raw: u64) -> Self {
        let [page, index] = [raw >> 32, raw & u64::from(u32::MAX)]
            .map(|half| u32::try_from(half).unwrap_or(u32::MAX));
        Self { page, index }
    }
}

impl std::fmt::Display for Slot {
    fn fmt(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(formatter, "{}:{}", self.page, self.index)
    }
}

/// the stamp of the next page read or made
static NEXT_STAMP: AtomicU32 = AtomicU32::new(1);

/// a stamp for a page, which no other page read or made by this process has
pub(crate) fn next_stamp() -> u32 {
    NEXT_STAMP.fetch_add(1, Ordering::Relaxed)
}

/// the stamps of a page's handles by item index, where a clone stamps the items it adds anew
#[derive(Debug)]
pub(crate) struct Stamps {
    /// the stamp of the items from index 0
    first: u32,
    /// the first index and the stamp of each later run of items, in order
    later: Vec<(u32, u32)>,
    /// the stamp for the items this copy adds, until it adds its first
    fresh: Option<u32>,
}

impl Stamps {
    /// the stamps of a page read or made
    pub(crate) fn new() -> Self {
        Self {
            first: next_stamp(),
            later: Vec::new(),
            fresh: None,
        }
    }

    /// the stamp of the item at `index`
    fn of(&self, index: u32) -> u32 {
        let after = self.later.partition_point(|(start, _)| *start <= index);
        match after.checked_sub(1).and_then(|at| self.later.get(at)) {
            Some((_, stamp)) => *stamp,
            None => self.first,
        }
    }

    /// start a run of this copy at `index`, the next item it adds, if it has none yet
    fn claim(&mut self, index: u32) {
        if let Some(stamp) = self.fresh.take() {
            self.later.push((index, stamp));
        }
    }
}

impl Clone for Stamps {
    fn clone(&self) -> Self {
        Self {
            first: self.first,
            later: self.later.clone(),
            fresh: Some(next_stamp()),
        }
    }
}

/// the handles of the strokes one call drew, in order
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Slots {
    /// the stamp of the page that drew them
    pub(crate) page: u32,
    /// their places in that page
    pub(crate) range: Range<u32>,
}

impl Slots {
    const fn slot(&self, index: u32) -> Slot {
        Slot {
            page: self.page,
            index,
        }
    }
}

impl Iterator for Slots {
    type Item = Slot;

    fn next(&mut self) -> Option<Slot> {
        let index = self.range.next()?;
        Some(self.slot(index))
    }

    fn size_hint(&self) -> (usize, Option<usize>) {
        self.range.size_hint()
    }
}

impl DoubleEndedIterator for Slots {
    fn next_back(&mut self) -> Option<Slot> {
        let index = self.range.next_back()?;
        Some(self.slot(index))
    }
}

impl ExactSizeIterator for Slots {}

impl std::iter::FusedIterator for Slots {}

/// how a stroke's points are encoded
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
#[non_exhaustive]
pub enum PointEncoding {
    /// six `f32`s a point, 24 bytes, as in a version 1 stroke block
    Float,
    /// two `f32`s, two `u16`s and two bytes a point, 14 bytes, as in a version 2 stroke block
    Packed,
}

impl PointEncoding {
    /// the bytes in one point
    #[must_use]
    pub const fn point_size(self) -> usize {
        match self {
            Self::Float => 24,
            Self::Packed => 14,
        }
    }

    /// the encoding a stroke block of `version` holds
    pub(crate) const fn of_version(version: u8) -> Self {
        if version == 1 {
            Self::Float
        } else {
            Self::Packed
        }
    }

    /// the `(min, current)` versions a new stroke block is written with
    pub(crate) const fn versions(self) -> (u8, u8) {
        match self {
            Self::Float => (1, 1),
            Self::Packed => (2, 2),
        }
    }
}

/// a rectangle in page units, by its least and greatest x and y
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Bounds {
    /// the least x
    pub min_x: f32,
    /// the least y
    pub min_y: f32,
    /// the greatest x
    pub max_x: f32,
    /// the greatest y
    pub max_y: f32,
}

impl Bounds {
    /// the bounds of encoded points, each with a coordinate that is not finite left out, or
    /// `None` if none is left
    pub(crate) fn of(points: &[u8], encoding: PointEncoding) -> Option<Self> {
        let mut bounds = Self {
            min_x: f32::INFINITY,
            min_y: f32::INFINITY,
            max_x: f32::NEG_INFINITY,
            max_y: f32::NEG_INFINITY,
        };
        let mut seen = false;
        for point in points.chunks_exact(encoding.point_size()) {
            let Some((x, rest)) = point.split_first_chunk::<4>() else {
                continue;
            };
            let Some(y) = rest.first_chunk::<4>() else {
                continue;
            };
            let (x, y) = (f32::from_le_bytes(*x), f32::from_le_bytes(*y));
            if !x.is_finite() || !y.is_finite() {
                continue;
            }
            seen = true;
            bounds.min_x = bounds.min_x.min(x);
            bounds.min_y = bounds.min_y.min(y);
            bounds.max_x = bounds.max_x.max(x);
            bounds.max_y = bounds.max_y.max(y);
        }
        seen.then_some(bounds)
    }
}

/// a block's header bytes and the bytes after its last known field
#[derive(Debug, Clone, PartialEq, Eq, PartialOrd, Ord, Default)]
pub(crate) struct Form {
    pub(crate) reserved: u8,
    pub(crate) min_version: u8,
    pub(crate) current_version: u8,
    pub(crate) tail: Vec<u8>,
}

impl Form {
    pub(crate) const fn new((min_version, current_version): (u8, u8)) -> Self {
        Self {
            reserved: 0,
            min_version,
            current_version,
            tail: Vec::new(),
        }
    }

    pub(crate) fn of(block: &Block) -> Self {
        Self {
            reserved: block.reserved,
            min_version: block.min_version,
            current_version: block.current_version,
            tail: block.tail.clone(),
        }
    }

    pub(crate) fn block(&self, body: BlockBody) -> Block {
        Block {
            reserved: self.reserved,
            min_version: self.min_version,
            current_version: self.current_version,
            body,
            tail: self.tail.clone(),
        }
    }
}

/// the block type an item is written as
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum ItemKind {
    Highlight,
    Group,
    Stroke,
    Text,
    Tombstone,
}

impl ItemKind {
    pub(crate) const fn block_type(self) -> u8 {
        match self {
            Self::Highlight => 0x03,
            Self::Group => 0x04,
            Self::Stroke => 0x05,
            Self::Text => 0x06,
            Self::Tombstone => 0x08,
        }
    }
}

/// a stroke, with its points in the model's buffer
#[derive(Debug, Clone, PartialEq)]
pub(crate) struct StoredStroke {
    pub(crate) pen: Pen,
    pub(crate) color: Color,
    pub(crate) thickness_scale: f64,
    pub(crate) starting_length: f32,
    pub(crate) points_at: usize,
    pub(crate) points_len: usize,
    pub(crate) timestamp_id: Option<CrdtId>,
    pub(crate) move_id: Option<CrdtId>,
    pub(crate) color_rgba: Option<u32>,
    pub(crate) bounds: Option<Bounds>,
}

/// a highlight, with the ascii byte its text is written with
#[derive(Debug, Clone, PartialEq)]
pub(crate) struct StoredHighlight {
    pub(crate) highlight: Highlight,
    pub(crate) is_ascii: u8,
}

impl StoredHighlight {
    /// a highlight an edit adds, its text flagged as the tablet flags it
    pub(crate) const fn added(highlight: Highlight) -> Self {
        Self {
            highlight,
            is_ascii: 1,
        }
    }

    /// a highlight read from a file, its text flagged as read
    pub(crate) fn read(highlight: WireHighlight) -> Self {
        let is_ascii = highlight.text.is_ascii;
        Self {
            highlight: Highlight::of_wire(highlight),
            is_ascii,
        }
    }

    /// the fields to write
    pub(crate) fn fields(&self) -> HighlightFields<'_> {
        let highlight = &self.highlight;
        HighlightFields {
            start: highlight.start,
            length: highlight.length,
            color: highlight.color,
            text: &highlight.text,
            is_ascii: self.is_ascii,
            rectangles: &highlight.rectangles,
            color_rgba: highlight.color_rgba,
        }
    }
}

/// an item's value
#[derive(Debug, Clone, PartialEq)]
pub(crate) enum ItemValue {
    Stroke(StoredStroke),
    Highlight(Box<StoredHighlight>),
    Group(CrdtId),
    /// a `0x06` text item's value, or one a `0x08` block still carries
    Raw(UnparsedItem),
}

/// a block of a node's sequence
#[derive(Debug, Clone, PartialEq)]
pub(crate) struct Item {
    pub(crate) form: Form,
    pub(crate) seq: u64,
    pub(crate) kind: ItemKind,
    pub(crate) parent: CrdtId,
    pub(crate) id: CrdtId,
    pub(crate) left: CrdtId,
    pub(crate) right: CrdtId,
    pub(crate) deleted_length: u32,
    pub(crate) value: Option<ItemValue>,
}

impl Item {
    /// whether it is shown
    pub(crate) fn live(&self) -> bool {
        self.kind != ItemKind::Tombstone && self.value.is_some() && self.deleted_length == 0
    }

    /// whether it is a stroke or highlight, erased or not
    pub(crate) const fn is_drawn(&self) -> bool {
        matches!(
            self.kind,
            ItemKind::Stroke | ItemKind::Highlight | ItemKind::Tombstone
        )
    }

    /// the number of ids it takes
    pub(crate) fn span(&self) -> u64 {
        if self.live() {
            1
        } else {
            u64::from(self.deleted_length.max(1))
        }
    }
}

/// a run of the typed text, either characters, a format code or erased
#[derive(Debug, Clone)]
pub(crate) struct Run {
    pub(crate) id: CrdtId,
    pub(crate) left: CrdtId,
    pub(crate) right: CrdtId,
    pub(crate) deleted_length: u32,
    pub(crate) value: Option<RunValue>,
}

#[derive(Debug, Clone)]
pub(crate) struct RunValue {
    pub(crate) chars: Vec<char>,
    pub(crate) is_ascii: u8,
    pub(crate) format: Option<u32>,
}

impl Run {
    pub(crate) const fn live(&self) -> bool {
        self.value.is_some() && self.deleted_length == 0
    }

    /// the characters, if it is a live run of them
    pub(crate) fn live_chars(&self) -> Option<&[char]> {
        match &self.value {
            Some(value) if self.deleted_length == 0 && value.format.is_none() => Some(&value.chars),
            _ => None,
        }
    }

    pub(crate) fn span(&self) -> u64 {
        match &self.value {
            Some(value) if self.deleted_length == 0 => {
                if value.format.is_some() {
                    1
                } else {
                    u64::try_from(value.chars.len()).unwrap_or(u64::MAX)
                }
            }
            _ => u64::from(self.deleted_length.max(1)),
        }
    }

    fn of(item: &SequenceItem<TextRun>) -> Self {
        Self {
            id: item.item_id,
            left: item.left_id,
            right: item.right_id,
            deleted_length: item.deleted_length,
            value: item.value.as_ref().map(|run| RunValue {
                chars: run.text.text.chars().collect(),
                is_ascii: run.text.is_ascii,
                format: run.format,
            }),
        }
    }

    /// the run as a text item
    #[cfg(test)]
    fn to_item(&self) -> SequenceItem<TextRun> {
        SequenceItem {
            item_id: self.id,
            left_id: self.left,
            right_id: self.right,
            deleted_length: self.deleted_length,
            value: self.value.as_ref().map(|value| TextRun {
                text: super::v6::WireString {
                    text: value.chars.iter().collect(),
                    is_ascii: value.is_ascii,
                },
                format: value.format,
            }),
        }
    }

    /// the run as reading order and right neighbors see it
    fn shape(&self) -> RunShape {
        RunShape {
            id: self.id,
            span: self.span(),
            left: self.left,
            right: self.right,
            uncut: self.deleted_length > 0 && self.value.is_some(),
        }
    }

    /// `run`, written with `right` as its right neighbor
    fn with_right(run: Cow<'_, Self>, right: CrdtId) -> Cow<'_, Self> {
        if run.right == right {
            run
        } else {
            let mut moved = run.into_owned();
            moved.right = right;
            Cow::Owned(moved)
        }
    }

    /// the ids `ids` of the run, written with `right` as its right neighbor
    fn part(&self, ids: Range<u64>, right: CrdtId) -> Self {
        let live = self.deleted_length == 0;
        let chars = |value: &RunValue| {
            if live && value.format.is_none() {
                let start = usize::try_from(ids.start).unwrap_or(usize::MAX);
                let end = usize::try_from(ids.end).unwrap_or(usize::MAX);
                value.chars.get(start..end).unwrap_or_default().to_vec()
            } else {
                value.chars.clone()
            }
        };
        Self {
            id: offset_id(self.id, ids.start),
            left: match ids.start.checked_sub(1) {
                Some(before) => offset_id(self.id, before),
                None => self.left,
            },
            right,
            deleted_length: if live {
                0
            } else {
                u32::try_from(ids.end.saturating_sub(ids.start)).unwrap_or(u32::MAX)
            },
            value: self.value.as_ref().map(|value| RunValue {
                chars: chars(value),
                is_ascii: value.is_ascii,
                format: value.format,
            }),
        }
    }

    /// whether `next` is written as part of this run
    fn continued_by(&self, next: &Self) -> bool {
        let last = offset_id(self.id, self.span().saturating_sub(1));
        let alike = match (&self.value, &next.value) {
            (None, None) => {
                self.deleted_length > 0
                    && next.deleted_length > 0
                    && self
                        .deleted_length
                        .checked_add(next.deleted_length)
                        .is_some()
            }
            (Some(one), Some(other)) => {
                self.deleted_length == 0
                    && next.deleted_length == 0
                    && one.format.is_none()
                    && other.format.is_none()
                    && one.is_ascii == other.is_ascii
            }
            _ => false,
        };
        alike && next.id == offset_id(last, 1) && self.right == next.id && next.left == last
    }

    /// make `next`, which [continues](Run::continued_by) this run, part of it
    fn take_in(&mut self, next: &Self) {
        self.right = next.right;
        match (&mut self.value, &next.value) {
            (Some(value), Some(more)) => value.chars.extend(&more.chars),
            _ => self.deleted_length = self.deleted_length.saturating_add(next.deleted_length),
        }
    }
}

/// the typed text block, apart from its runs
#[derive(Debug, Clone)]
pub(crate) struct TextMeta {
    pub(crate) block_id: CrdtId,
    pub(crate) styles: Vec<TextStyle>,
    pub(crate) pos_x: f64,
    pub(crate) pos_y: f64,
    pub(crate) width: f32,
    pub(crate) stamped_width: Option<LwwValue<f32>>,
}

impl TextMeta {
    /// the width and the id of the write that set it, [`CrdtId::END`] for one written without
    pub(crate) fn width_write(&self) -> LwwValue<f32> {
        self.stamped_width.unwrap_or(LwwValue {
            timestamp: CrdtId::END,
            value: self.width,
        })
    }
}

/// a block that is neither an item nor the text
#[derive(Debug, Clone)]
pub(crate) enum OtherBody {
    Body(BlockBody),
    Text(TextMeta),
}

#[derive(Debug, Clone)]
pub(crate) struct Other {
    pub(crate) form: Form,
    pub(crate) seq: u64,
    pub(crate) body: OtherBody,
}

impl Other {
    const fn rank(&self) -> BlockRank {
        match &self.body {
            OtherBody::Body(body) => super::ids::canonical_rank(body),
            OtherBody::Text(_) => (5, CrdtId::END, CrdtId::END),
        }
    }
}

/// a block, by the arena that holds it
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum BlockRef {
    Item(Slot),
    Other(u32),
}

/// a block's place in the tablet's order
type BlockKey = (u8, CrdtId, CrdtId, u64);

/// the typed text
#[derive(Debug, Clone)]
pub(crate) struct TextState {
    pub(crate) block: u32,
    pub(crate) order: Order,
    /// runs by first id, the order they are written in once the text is edited
    pub(crate) by_id: BTreeSet<(IdKey, u32)>,
    /// the runs in the order the file held them, until the text is edited
    pub(crate) file_order: Option<Vec<u32>>,
    /// each paragraph's newest style, by the character that starts it
    pub(crate) styles: BTreeMap<IdKey, ParagraphStyle>,
}

/// the records of a node's sequence, for its [`Order`]
pub(crate) struct ItemRecords<'page>(pub(crate) &'page [Option<Item>]);

impl Records for ItemRecords<'_> {
    fn info(&self, record: u32) -> Option<RecordInfo> {
        let item = self.0.get(record as usize)?.as_ref()?;
        Some(RecordInfo {
            id: item.id,
            span: item.span(),
            left: item.left,
            right: item.right,
        })
    }

    fn counts(&self, record: u32, _start: u64, len: u64) -> Counts {
        let live = self
            .0
            .get(record as usize)
            .and_then(Option::as_ref)
            .is_some_and(Item::live);
        Counts {
            elements: len,
            visible: if live { len } else { 0 },
            utf16: 0,
            newlines: 0,
        }
    }
}

/// the runs of the typed text, for its [`Order`]
pub(crate) struct RunRecords<'page>(pub(crate) &'page [Option<Run>]);

impl Records for RunRecords<'_> {
    fn info(&self, record: u32) -> Option<RecordInfo> {
        let run = self.0.get(record as usize)?.as_ref()?;
        Some(RecordInfo {
            id: run.id,
            span: run.span(),
            left: run.left,
            right: run.right,
        })
    }

    fn counts(&self, record: u32, start: u64, len: u64) -> Counts {
        let chars = self
            .0
            .get(record as usize)
            .and_then(Option::as_ref)
            .and_then(Run::live_chars);
        let mut counts = Counts {
            elements: len,
            ..Counts::default()
        };
        let (Some(chars), Ok(start), Ok(len)) =
            (chars, usize::try_from(start), usize::try_from(len))
        else {
            return counts;
        };
        for character in chars.iter().skip(start).take(len) {
            counts.visible = counts.visible.saturating_add(1);
            counts.utf16 = counts
                .utf16
                .saturating_add(u64::try_from(character.len_utf16()).unwrap_or(2));
            if *character == '\n' {
                counts.newlines = counts.newlines.saturating_add(1);
            }
        }
        counts
    }
}

/// a version 6 page
#[derive(Debug, Clone)]
pub(crate) struct PageModel {
    /// what marks a [`Slot`] as this page's
    pub(crate) stamps: Stamps,
    pub(crate) header: [u8; HEADER_LENGTH],
    pub(crate) trailing: Vec<u8>,
    pub(crate) items: Vec<Option<Item>>,
    pub(crate) others: Vec<Option<Other>>,
    pub(crate) runs: Vec<Option<Run>>,
    pub(crate) points: Vec<u8>,
    /// every block in the tablet's order
    pub(crate) blocks: BTreeMap<BlockKey, BlockRef>,
    /// the blocks in file order, until one is added
    pub(crate) file_order: Option<Vec<BlockRef>>,
    /// the next block's place among blocks that rank alike
    pub(crate) next_seq: u64,
    /// items by first id
    pub(crate) by_id: BTreeMap<IdKey, Slot>,
    /// each node's sequence
    pub(crate) sequences: BTreeMap<IdKey, Order>,
    pub(crate) text: Option<TextState>,
    pub(crate) author_table: Option<u32>,
    pub(crate) scene_info: Vec<u32>,
    /// whether it holds a block or an id twice, and so cannot be edited
    pub(crate) read_only: bool,
    /// scene tree entries by the node they make
    pub(crate) trees: BTreeMap<IdKey, Vec<u32>>,
    /// tree node blocks by node
    pub(crate) tree_nodes: BTreeMap<IdKey, Vec<u32>>,
    /// the items that place each node, which an erased one among them no longer does
    placings: BTreeMap<IdKey, Vec<Slot>>,
    /// where the anchored groups are placed
    placement: Placement,
    /// the highest counter of the ids that stay in the page
    pub(crate) max_counter: u64,
    /// the slots of those ids and of the author table
    pub(crate) used_slots: BTreeSet<u16>,
    /// the ids of values and register writes, which can leave the page
    pub(crate) values: Values,
}

impl PageModel {
    /// the handle of the item at `index`
    pub(crate) fn slot(&self, index: u32) -> Slot {
        Slot {
            page: self.stamps.of(index),
            index,
        }
    }

    /// the handle of the next item added
    pub(crate) fn next_slot(&mut self) -> Slot {
        let index = u32::try_from(self.items.len()).unwrap_or(u32::MAX);
        self.stamps.claim(index);
        self.slot(index)
    }

    /// the item a handle of this page names
    pub(crate) fn item(&self, slot: Slot) -> Option<&Item> {
        if slot.page == self.stamps.of(slot.index) {
            self.items.get(slot.index as usize)?.as_ref()
        } else {
            None
        }
    }

    pub(crate) fn other(&self, index: u32) -> Option<&Other> {
        self.others.get(index as usize)?.as_ref()
    }

    pub(crate) fn other_mut(&mut self, index: u32) -> Option<&mut Other> {
        self.others.get_mut(index as usize)?.as_mut()
    }

    pub(crate) fn run(&self, index: u32) -> Option<&Run> {
        self.runs.get(index as usize)?.as_ref()
    }

    pub(crate) fn points_of(&self, stroke: &StoredStroke) -> &[u8] {
        stroke
            .points_at
            .checked_add(stroke.points_len)
            .and_then(|end| self.points.get(stroke.points_at..end))
            .unwrap_or(&[])
    }

    /// the item holding `id`
    pub(crate) fn slot_of(&self, id: CrdtId) -> Option<Slot> {
        let (_, slot) = self.by_id.range(..=id.key()).next_back()?;
        let item = self.item(*slot)?;
        let offset = (item.id.author == id.author)
            .then(|| id.counter.checked_sub(item.id.counter))
            .flatten()?;
        (offset < item.span()).then_some(*slot)
    }

    /// whether the page has a node
    pub(crate) fn has_node(&self, node: CrdtId) -> bool {
        node == CrdtId::ROOT || self.trees.contains_key(&node.key())
    }

    /// the next block's key among blocks of `rank`
    const fn key(&mut self, rank: BlockRank) -> BlockKey {
        let seq = self.next_seq;
        self.next_seq = seq.saturating_add(1);
        let (class, first, second) = rank;
        (class, first, second, seq)
    }

    /// add a block in the tablet's order
    fn place_block(&mut self, rank: BlockRank, block: BlockRef) -> u64 {
        let key = self.key(rank);
        self.blocks.insert(key, block);
        self.file_order = None;
        key.3
    }

    /// add an item, returning its slot
    pub(crate) fn add_item(&mut self, mut item: Item) -> Slot {
        let slot = self.next_slot();
        item.seq = self.place_block(item_rank(item.parent, item.id), BlockRef::Item(slot));
        self.by_id.insert(item.id.key(), slot);
        self.note_item_ids(&item);
        self.note_placing(&item, slot);
        self.items.push(Some(item));
        slot
    }

    /// add a block that is not an item, returning its index
    pub(crate) fn add_other(&mut self, form: Form, body: OtherBody) -> u32 {
        let index = u32::try_from(self.others.len()).unwrap_or(u32::MAX);
        let mut other = Other { form, seq: 0, body };
        let rank = other.rank();
        other.seq = self.place_block(rank, BlockRef::Other(index));
        self.note_other_ids(&other);
        self.others.push(Some(other));
        index
    }

    /// keep which node an item places, if it places one
    pub(crate) fn note_placing(&mut self, item: &Item, slot: Slot) {
        if let Some(ItemValue::Group(node)) = item.value {
            self.placings.entry(node.key()).or_default().push(slot);
        }
    }

    /// count the ids an item names
    pub(crate) fn note_item_ids(&mut self, item: &Item) {
        for id in [item.parent, item.id, item.left, item.right] {
            self.note_id(id);
        }
        let last = item
            .id
            .counter
            .saturating_add(item.span().saturating_sub(1));
        self.max_counter = self.max_counter.max(last);
        self.values.add(item_value_ids(item));
    }

    pub(crate) fn note_run_ids(&mut self, run: &Run) {
        for id in [run.id, run.left, run.right] {
            self.note_id(id);
        }
        let last = run.id.counter.saturating_add(run.span().saturating_sub(1));
        self.max_counter = self.max_counter.max(last);
    }

    pub(crate) fn note_other_ids(&mut self, other: &Other) {
        let mut ids = Vec::new();
        match &other.body {
            OtherBody::Body(BlockBody::AuthorIds(rows)) => {
                self.used_slots.extend(rows.iter().map(|row| row.author));
            }
            OtherBody::Body(BlockBody::TreeNode(node)) => ids.push(node.node_id),
            OtherBody::Body(BlockBody::SceneInfo(_)) => {}
            OtherBody::Body(body) => {
                super::ids::visit_block_ids_shared(body, &mut |id| ids.push(*id));
            }
            OtherBody::Text(meta) => {
                ids.push(meta.block_id);
                ids.extend(meta.styles.iter().map(|style| style.char_id));
            }
        }
        for id in ids {
            self.note_id(id);
        }
        self.values.add(other_value_ids(other));
    }

    pub(crate) fn note_id(&mut self, id: CrdtId) {
        self.max_counter = self.max_counter.max(id.counter);
        self.used_slots.insert(u16::from(id.author));
    }

    /// the highest counter any id in the page names or takes
    pub(crate) fn highest_counter(&self) -> u64 {
        self.max_counter.max(self.values.highest())
    }

    /// every author slot the page uses, in its ids or its author table
    pub(crate) fn slots_in_use(&self) -> BTreeSet<u16> {
        let mut slots = self.used_slots.clone();
        slots.extend(self.values.slots());
        slots
    }

    /// change a block that is not an item
    pub(crate) fn rewrite_other<T>(
        &mut self,
        index: u32,
        change: impl FnOnce(&mut Other) -> T,
    ) -> Option<T> {
        let other = self.others.get_mut(index as usize)?.as_mut()?;
        self.values.remove(other_value_ids(other));
        let out = change(other);
        self.values.add(other_value_ids(other));
        Some(out)
    }

    /// change an item
    pub(crate) fn rewrite_item<T>(
        &mut self,
        slot: Slot,
        change: impl FnOnce(&mut Item) -> T,
    ) -> Option<T> {
        if slot.page != self.stamps.of(slot.index) {
            return None;
        }
        let item = self.items.get_mut(slot.index as usize)?.as_mut()?;
        self.values.remove(item_value_ids(item));
        let out = change(item);
        self.values.add(item_value_ids(item));
        Some(out)
    }

    /// the newest label and visibility of a node
    pub(crate) fn node_registers(&self, node: CrdtId) -> (Option<&str>, Option<bool>) {
        let mut label: Option<LwwValue<&str>> = None;
        let mut visible: Option<LwwValue<bool>> = None;
        for index in self.tree_nodes.get(&node.key()).into_iter().flatten() {
            if let Some(Other {
                body: OtherBody::Body(BlockBody::TreeNode(found)),
                ..
            }) = self.other(*index)
            {
                let found_label = LwwValue {
                    timestamp: found.label.timestamp,
                    value: found.label.value.text.as_str(),
                };
                label = Some(match label {
                    Some(held) => *newer(&held, &found_label),
                    None => found_label,
                });
                visible = Some(match visible {
                    Some(held) => *newer(&held, &found.visible),
                    None => found.visible,
                });
            }
        }
        (
            label.map(|write| write.value),
            visible.map(|write| write.value),
        )
    }

    /// the page's own registers
    pub(crate) fn scene_registers(&self) -> SceneRegisters {
        let mut registers = SceneRegisters::default();
        let mut current: Option<LwwValue<IdKey>> = None;
        let mut background: Option<LwwValue<bool>> = None;
        let mut document: Option<LwwValue<bool>> = None;
        let mut size: Option<LwwValue<(f64, f64)>> = None;
        let mut setting: Option<LwwValue<u8>> = None;
        for index in &self.scene_info {
            if let Some(Other {
                body: OtherBody::Body(BlockBody::SceneInfo(info)),
                ..
            }) = self.other(*index)
            {
                current = newest(current, Some(info.current_layer.keyed()));
                background = newest(background, info.background_visible);
                document = newest(document, info.root_document_visible);
                size = newest(size, info.size());
                setting = newest(setting, info.text_width_setting);
            }
        }
        registers.current_layer = current.map(|write| write.value.id());
        registers.background_visible = background.map(|write| write.value);
        registers.root_document_visible = document.map(|write| write.value);
        registers.paper_size = size.map(|write| whole_size(write.value));
        registers.text_width_setting = setting;
        registers
    }

    /// the ids of a node's sequence in order, erased ones included
    pub(crate) fn sequence_ids(&self, node: CrdtId) -> Vec<CrdtId> {
        self.sequences.get(&node.key()).map_or_default(Order::ids)
    }

    /// a node's shown items in order
    fn shown_slots(&self, node: CrdtId) -> impl Iterator<Item = Slot> + '_ {
        self.sequences
            .get(&node.key())
            .into_iter()
            .flat_map(Order::pieces)
            .filter(|(_, piece)| piece.counts.visible > 0)
            .map(|(_, piece)| self.slot(piece.record))
    }

    /// a node's shown items in order
    pub(crate) fn shown(&self, node: CrdtId) -> Vec<Slot> {
        self.shown_slots(node).collect()
    }

    /// the nodes the root shows, which are the page's layers
    pub(crate) fn layer_nodes(&self) -> impl Iterator<Item = CrdtId> + '_ {
        self.shown_slots(CrdtId::ROOT)
            .filter_map(|slot| match self.item(slot)?.value {
                Some(ItemValue::Group(layer)) => Some(layer),
                _ => None,
            })
    }

    /// the strokes and highlights a node shows in order, those of nested nodes included
    pub(crate) fn drawn(&self, node: CrdtId) -> Vec<Slot> {
        let mut out = Vec::new();
        self.collect_drawn(node, MAX_NESTING, &mut out);
        out
    }

    fn collect_drawn(&self, node: CrdtId, depth: usize, out: &mut Vec<Slot>) {
        for slot in self.shown_slots(node) {
            match self.item(slot).and_then(|item| item.value.as_ref()) {
                Some(ItemValue::Group(child)) => {
                    if let Some(depth) = depth.checked_sub(1) {
                        self.collect_drawn(*child, depth, out);
                    }
                }
                Some(ItemValue::Stroke(_) | ItemValue::Highlight(_)) => out.push(slot),
                _ => {}
            }
        }
    }

    /// whether `node` is `outer` or is nested in it
    // up from the node, as a layer can show far more items than the nodes around one
    pub(crate) fn is_in(&self, node: CrdtId, outer: CrdtId) -> bool {
        let mut walked = BTreeSet::new();
        let mut unwalked = vec![node];
        while let Some(next) = unwalked.pop() {
            if next == outer {
                return true;
            }
            if walked.insert(next.key()) {
                unwalked.extend(
                    self.placings
                        .get(&next.key())
                        .into_iter()
                        .flatten()
                        .filter_map(|slot| self.item(*slot))
                        .filter(|item| {
                            item.live()
                                && matches!(item.value, Some(ItemValue::Group(placed)) if placed == next)
                        })
                        .map(|item| item.parent),
                );
            }
        }
        false
    }

    /// whether `slot` holds a stroke or highlight of `node` or of a node nested in it
    pub(crate) fn holds(&self, node: CrdtId, slot: Slot) -> bool {
        let Some(parent) = self.item(slot).map(|item| item.parent) else {
            return false;
        };
        if parent == node {
            self.item(slot).is_some_and(Item::is_drawn)
        } else if parent == CrdtId::ROOT || self.layer_nodes().any(|layer| layer == parent) {
            false
        } else {
            self.item(slot).is_some_and(Item::is_drawn) && self.is_in(parent, node)
        }
    }

    /// the runs of the typed text in the order they are written
    fn run_order(&self) -> Vec<u32> {
        match &self.text {
            Some(TextState {
                file_order: Some(order),
                ..
            }) => order.clone(),
            Some(text) => text.by_id.iter().map(|(_, run)| *run).collect(),
            None => Vec::new(),
        }
    }

    /// the runs of the typed text as they are written
    // once edited, a run that follows on from the one before is written as part of it, and the
    // runs are written in reading order, as a tablet lists them and as a merge writes them
    pub(crate) fn written_runs(&self) -> Vec<Cow<'_, Run>> {
        let order = self.run_order();
        let Some(TextState {
            file_order: None,
            order: reading,
            ..
        }) = &self.text
        else {
            return order
                .into_iter()
                .filter_map(|index| self.run(index).map(Cow::Borrowed))
                .collect();
        };
        let mut runs: Vec<Cow<'_, Run>> = Vec::with_capacity(order.len());
        // each record's written run, and where in it the record's first id is
        let mut placed: Vec<Option<(usize, u64)>> = vec![None; self.runs.len()];
        for index in order {
            let Some(run) = self.run(index) else {
                continue;
            };
            let place = match runs.last_mut() {
                Some(last) if last.continued_by(run) => {
                    let offset = last.span();
                    last.to_mut().take_in(run);
                    (runs.len().saturating_sub(1), offset)
                }
                _ => {
                    runs.push(Cow::Borrowed(run));
                    (runs.len().saturating_sub(1), 0)
                }
            };
            if let Some(slot) = placed.get_mut(index as usize) {
                *slot = Some(place);
            }
        }
        let shapes: Vec<RunShape> = runs.iter().map(|run| run.shape()).collect();
        let rights = run_rights(&shapes);
        let visits: Option<Vec<(usize, u64, u64)>> = reading
            .pieces()
            .map(|(_, piece)| {
                let (written, base) = placed.get(piece.record as usize).copied().flatten()?;
                let first = base.saturating_add(piece.start);
                Some((
                    written,
                    first,
                    first.saturating_add(piece.len.saturating_sub(1)),
                ))
            })
            .collect();
        match visits.and_then(|visits| reading_parts(&shapes, visits)) {
            Some(parts) => {
                let mut whole: Vec<Option<Cow<'_, Run>>> = runs.into_iter().map(Some).collect();
                parts
                    .into_iter()
                    .filter_map(|(index, ids)| {
                        let right = *rights.get(index)?;
                        let span = shapes.get(index)?.span;
                        if ids.start == 0 && ids.end >= span {
                            Some(Run::with_right(whole.get_mut(index)?.take()?, right))
                        } else {
                            let run = whole.get(index)?.as_ref()?;
                            Some(Cow::Owned(run.part(ids, right)))
                        }
                    })
                    .collect()
            }
            None => runs
                .into_iter()
                .zip(rights)
                .map(|(run, right)| Run::with_right(run, right))
                .collect(),
        }
    }

    /// the runs of the typed text as [`written_runs`](Self::written_runs) wrote them by sorting
    /// every character
    #[cfg(test)]
    pub(crate) fn written_runs_by_sort(&self) -> Vec<Run> {
        let as_read = matches!(
            &self.text,
            Some(TextState {
                file_order: Some(_),
                ..
            })
        );
        let mut runs: Vec<Cow<'_, Run>> = Vec::new();
        for run in self
            .run_order()
            .into_iter()
            .filter_map(|index| self.run(index))
        {
            match runs.last_mut() {
                Some(last) if !as_read && last.continued_by(run) => last.to_mut().take_in(run),
                _ => runs.push(Cow::Borrowed(run)),
            }
        }
        if as_read {
            return runs.into_iter().map(Cow::into_owned).collect();
        }
        let mut items: Vec<SequenceItem<TextRun>> = runs.iter().map(|run| run.to_item()).collect();
        state_run_rights(&mut items);
        if let Some(read) = text_items_in_reading_order(&items) {
            items = read;
        }
        items.iter().map(Run::of).collect()
    }

    /// check that the nodes shown under the root nest as resolving a page allows
    pub(crate) fn check_nesting(&self) -> Result<(), ResolveError> {
        let mut placed = Placed::default();
        placed.enter(CrdtId::ROOT)?;
        let mut path: Vec<Vec<CrdtId>> = vec![self.child_nodes(CrdtId::ROOT)];
        while let Some(children) = path.last_mut() {
            if let Some(child) = children.pop() {
                placed.enter(child)?;
                path.push(self.child_nodes(child));
            } else {
                placed.leave();
                path.pop();
            }
        }
        Ok(())
    }

    /// the nodes a node's shown items place, last first
    fn child_nodes(&self, node: CrdtId) -> Vec<CrdtId> {
        let mut out: Vec<CrdtId> = self
            .shown_slots(node)
            .filter_map(|slot| match &self.item(slot)?.value {
                Some(ItemValue::Group(child)) => Some(*child),
                _ => None,
            })
            .collect();
        out.reverse();
        out
    }

    /// the newest style of each paragraph start
    pub(crate) fn style_index(styles: &[TextStyle]) -> BTreeMap<IdKey, ParagraphStyle> {
        let mut newest: BTreeMap<IdKey, LwwValue<u8>> = BTreeMap::new();
        for style in styles {
            let write = LwwValue {
                timestamp: style.style.timestamp,
                value: style.style.value.style.code(),
            };
            let entry = newest.entry(style.char_id.key()).or_insert(write);
            *entry = *newer(entry, &write);
        }
        newest
            .into_iter()
            .map(|(id, write)| (id, ParagraphStyle::from_code(write.value)))
            .collect()
    }
}

/// the ids an item's value holds
fn item_value_ids(item: &Item) -> impl Iterator<Item = CrdtId> {
    let (node, stroke) = match &item.value {
        Some(ItemValue::Group(node)) => (Some(*node), None),
        Some(ItemValue::Stroke(stroke)) => (None, Some(stroke)),
        _ => (None, None),
    };
    node.into_iter()
        .chain(stroke.and_then(|stroke| stroke.timestamp_id))
        .chain(stroke.and_then(|stroke| stroke.move_id))
}

/// the ids a block's registers hold
fn other_value_ids(other: &Other) -> Vec<CrdtId> {
    match &other.body {
        OtherBody::Body(BlockBody::TreeNode(node)) => {
            let mut ids = vec![node.label.timestamp, node.visible.timestamp];
            if let Some(anchor) = &node.anchor {
                let marks_a_line =
                    [CrdtId::FIRST_LINE, CrdtId::LAST_LINE].contains(&anchor.id.value);
                ids.extend((!marks_a_line).then_some(anchor.id.value));
                ids.extend([
                    anchor.id.timestamp,
                    anchor.kind.timestamp,
                    anchor.threshold.timestamp,
                    anchor.origin_x.timestamp,
                ]);
            }
            ids
        }
        OtherBody::Body(BlockBody::SceneInfo(info)) => {
            let mut ids = vec![info.current_layer.timestamp, info.current_layer.value];
            ids.extend(info.background_visible.map(|write| write.timestamp));
            ids.extend(info.root_document_visible.map(|write| write.timestamp));
            ids.extend(info.unidentified_rectangle.map(|write| write.timestamp));
            ids.extend(info.stamped_paper_size.map(|write| write.timestamp));
            ids.extend(info.text_width_setting.map(|write| write.timestamp));
            ids
        }
        OtherBody::Text(meta) => meta
            .styles
            .iter()
            .map(|style| style.style.timestamp)
            .chain(meta.stamped_width.map(|write| write.timestamp))
            .collect(),
        OtherBody::Body(_) => Vec::new(),
    }
}

/// a count of the ids that can leave a page
#[derive(Debug, Clone, Default)]
pub(crate) struct Values {
    counters: BTreeMap<u64, u32>,
    slots: BTreeMap<u16, u32>,
}

impl Values {
    fn add(&mut self, ids: impl IntoIterator<Item = CrdtId>) {
        for id in ids {
            let count = self.counters.entry(id.counter).or_default();
            *count = count.saturating_add(1);
            let count = self.slots.entry(u16::from(id.author)).or_default();
            *count = count.saturating_add(1);
        }
    }

    fn remove(&mut self, ids: impl IntoIterator<Item = CrdtId>) {
        fn take<K: Ord>(map: &mut BTreeMap<K, u32>, key: &K) {
            if let Some(count) = map.get_mut(key) {
                *count = count.saturating_sub(1);
                if *count == 0 {
                    map.remove(key);
                }
            }
        }
        for id in ids {
            take(&mut self.counters, &id.counter);
            take(&mut self.slots, &u16::from(id.author));
        }
    }

    fn highest(&self) -> u64 {
        self.counters.keys().next_back().copied().unwrap_or(0)
    }

    fn slots(&self) -> impl Iterator<Item = u16> + '_ {
        self.slots.keys().copied()
    }
}

/// the newer of two optional writes to one register
fn newest<T: PartialOrd + Copy>(
    held: Option<LwwValue<T>>,
    write: Option<LwwValue<T>>,
) -> Option<LwwValue<T>> {
    match (held, write) {
        (Some(held), Some(write)) => Some(*newer(&held, &write)),
        (held, write) => held.or(write),
    }
}

/// a page's own registers
#[derive(Debug, Clone, Copy, Default)]
pub(crate) struct SceneRegisters {
    pub(crate) current_layer: Option<CrdtId>,
    pub(crate) background_visible: Option<bool>,
    pub(crate) root_document_visible: Option<bool>,
    pub(crate) paper_size: Option<(u32, u32)>,
    pub(crate) text_width_setting: Option<LwwValue<u8>>,
}

impl PageModel {
    /// the change that shows the page's own registers
    pub(crate) fn scene_change(&self) -> PageChange {
        let registers = self.scene_registers();
        PageChange::SceneInfo {
            current_layer: registers.current_layer.map(|layer| self.layer_id(layer)),
            background_visible: registers.background_visible,
            root_document_visible: registers.root_document_visible,
            paper_size: registers.paper_size,
        }
    }
}

/// encoded points as [`Points`]
#[cfg(test)]
pub(crate) fn decode_points(bytes: &[u8], encoding: PointEncoding) -> Points {
    use super::v6::{FloatPoint, PackedPoint};
    let f32_at = |point: &[u8], at: usize| {
        point
            .get(at..at.saturating_add(4))
            .and_then(|bytes| <[u8; 4]>::try_from(bytes).ok())
            .map_or(0.0, f32::from_le_bytes)
    };
    match encoding {
        PointEncoding::Float => Points::Float(
            bytes
                .chunks_exact(encoding.point_size())
                .map(|point| FloatPoint {
                    x: f32_at(point, 0),
                    y: f32_at(point, 4),
                    speed: f32_at(point, 8),
                    direction: f32_at(point, 12),
                    width: f32_at(point, 16),
                    pressure: f32_at(point, 20),
                })
                .collect(),
        ),
        PointEncoding::Packed => Points::Packed(
            bytes
                .chunks_exact(encoding.point_size())
                .map(|point| {
                    let u16_at = |at: usize| {
                        point
                            .get(at..at.saturating_add(2))
                            .and_then(|bytes| <[u8; 2]>::try_from(bytes).ok())
                            .map_or(0, u16::from_le_bytes)
                    };
                    PackedPoint {
                        x: f32_at(point, 0),
                        y: f32_at(point, 4),
                        speed: u16_at(8),
                        width: u16_at(10),
                        direction: point.get(12).copied().unwrap_or_default(),
                        pressure: point.get(13).copied().unwrap_or_default(),
                    }
                })
                .collect(),
        ),
    }
}

/// [`Points`] as encoded bytes
pub(crate) fn encode_points(points: &Points) -> (PointEncoding, Vec<u8>) {
    let mut writer = super::wire::Writer::default();
    match points {
        Points::Float(points) => {
            for point in points {
                super::v6_write::write_float_point(&mut writer, point);
            }
            (PointEncoding::Float, writer.out)
        }
        Points::Packed(points) => {
            for point in points {
                writer.f32(point.x);
                writer.f32(point.y);
                writer.u16(point.speed);
                writer.u16(point.width);
                writer.u8(point.direction);
                writer.u8(point.pressure);
            }
            (PointEncoding::Packed, writer.out)
        }
    }
}

/// a style register's value as the tablet writes it
pub(crate) const fn style_value(style: ParagraphStyle) -> StyleValue {
    StyleValue { marker: 17, style }
}
