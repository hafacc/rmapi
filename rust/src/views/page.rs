//! what a page shows differently since a version, buffer kind 1
//!
//! The buffer answers [`changes_since`](Page::changes_since). It holds the steps a
//! reader applies in order, and every stroke and highlight those steps show, with its
//! points. A reset is a buffer whose steps show the whole page from nothing.
//!
//! ```text
//! header   0  preamble, kind 1
//!          8  u64  the number of the page version the steps bring a reader to
//!         16  u32  that version's stamp
//!         20  u8   1 for a reset: forget everything shown, then apply; 0 for a delta
//!         21       three zero bytes
//!         24  u32  how many steps
//!         28  u32  how many strokes
//!         32  u32  how many highlights
//!         36  u32  zero
//! steps   40  96 bytes each, in the order to apply them
//! strokes     96 bytes each, right after the steps
//! highlights  80 bytes each, right after the strokes
//! ```
//!
//! The number and the stamp together are the page version a reader passes back to ask for
//! the steps since it, as [`PageVersion::from_raw`] takes them.
//!
//! A step, where *index* counts the items its node shows as they stand when the step is
//! applied, and every text offset counts UTF-16 code units:
//!
//! ```text
//!  0  u8   which step, below
//!  1  u8   flags
//!  2  u16  zero
//!  4  u32  index
//!  8  id   node
//! 40  id   other
//! 72  u64  slot
//! 80  u32  first
//! 84  u32  second
//! 88  u32  third
//! 92  u32  fourth
//! ```
//!
//! | step | | fields |
//! |---|---|---|
//! | 0 | one this format version cannot say | skip it; only ever in a reset |
//! | 1 | a nested layer is shown | node: the layer holding it; index; other: the layer |
//! | 2 | a layer's name and visibility | node; first, second: its name as text; flags: whether it is shown, an optional bool |
//! | 3 | a stroke is shown | node; index; first: which stroke of the stroke table |
//! | 4 | a highlight is shown | node; index; first: which highlight of the highlight table |
//! | 5 | a text item is shown | node; index; slot: its slot |
//! | 6 | an item is no longer shown | node; index |
//! | 7 | a layer's items, all of them | node; first: a list of items |
//! | 8 | typed text is replaced | index: the offset where; first: how many code units go; second, third: what comes in their place, as text; fourth: a list of formats, at offsets into the text after the step |
//! | 9 | the typed text, all of it | flags: 1 when there is text, 0 when there is none; first: the offset of a text block |
//! | 10 | a paragraph's style | index: the paragraph, from 0; first: its style code, or [`ABSENT`] for none |
//! | 11 | the page's own settings | other: the selected layer, or no id; flags: bits 0–1 whether the template is shown, bits 2–3 whether the underlying document is shown, each an optional bool; third: 1 when first, second are the page's width and height, else 0 |
//!
//! A field a step does not use is zero, and an id it does not use is no id.
//!
//! An item of step 7's list is sixteen bytes:
//!
//! ```text
//!  0  u8   kind: 1 a nested layer; 2 a stroke; 3 a highlight; 4 a text item
//!  1       three zero bytes
//!  4  u32  for 1 the offset of the layer's id; for 2 its place in the stroke table; for 3
//!          its place in the highlight table; for 4 zero
//!  8  u64  for 4 its slot; for the others zero
//! ```
//!
//! A slot is the `u64` that names a stroke, a highlight or a text item for as long as the
//! page is open, as [`Slot::from_raw`] takes it. It names nothing on another page.
//!
//! A format is two `u32`s: its offset, and its code. A text block is forty bytes, at an
//! offset that is a multiple of eight:
//!
//! ```text
//!  0  f64   the text box's left edge
//!  8  f64   its top edge
//! 16  f32   its width
//! 20  u32   a list of formats, at offsets into the text
//! 24  text  the characters, paragraphs separated by newlines
//! 32  u32   a list of one u32 per paragraph: its style code, or ABSENT for none
//! 36  u32   zero
//! ```
//!
//! A stroke:
//!
//! ```text
//!   0  u64  its slot
//!   8  u32  pen code
//!  12  u32  color code
//!  16  u32  color as 0xAARRGGBB, when flag 1 is set
//!  20  f32  starting length
//!  24  f64  thickness scale
//!  32  u8   flags: 1 has a 0xAARRGGBB color; 2 has bounds; 4 erased since, so nothing
//!           but the slot is filled in
//!  33  u8   point encoding: 1 or 2; 0 for one this format version cannot say, whose
//!           points are left out
//!  34  u16  zero
//!  36  u32  how many points
//!  40  u32  the offset of the points, a multiple of eight
//!  44  f32  the least x of any point, then the least y, the greatest x, the greatest y,
//!           when flag 2 is set
//!  60  u32  zero
//!  64  id   the stroke's own id
//! ```
//!
//! Points are the bytes the page's file holds, but for the x and y of those in a group anchored
//! to the typed text, which are where the tablet shows them, as bounds and rectangles are.
//! Encoding 2 is fourteen bytes a point: `f32` x, `f32` y, `u16` speed, `u16` width, `u8`
//! direction, `u8` pressure.
//! Encoding 1 is twenty-four: `f32` x, y, speed, direction, width, pressure.
//!
//! A highlight:
//!
//! ```text
//!   0  u64   its slot
//!   8  u32   color code
//!  12  u32   color as 0xAARRGGBB, when flag 1 is set
//!  16  u32   the offset into the underlying text, when flag 2 is set
//!  20  u32   the length of the range, when flag 4 is set
//!  24  u8    flags: 1, 2, 4 as above; 8 erased since, so nothing but the slot is
//!            filled in
//!  25        three zero bytes
//!  28  u32   how many rectangles
//!  32  text  the highlighted text
//!  40  u32   the offset of the rectangles, a multiple of eight: four f64s each, x, y,
//!            width, height
//!  44  u32   zero
//!  48  id    the highlight's own id
//! ```
//!
//! A stroke or highlight a step shows may have been erased by a later step of the same
//! buffer. Its record is then marked erased and holds only its slot.
//!
//! A stroke's or highlight's own id is a [`DrawnId`] and a layer's a [`LayerId`]: either
//! names the same item in every copy of the page, across reads, merges and syncs, where a
//! slot does not.

use crate::files::page::{
    Bounds, Color, DrawnId, Highlight, InlineFormat, LayerId, Page, PageChange, PageChanges,
    PageVersion, ParagraphStyle, Pen, PointEncoding, Rectangle, Shown, Slot, TextOffset,
    TextSnapshot,
};
use crate::views::read::{Malformed, Reader, offset_by};
use crate::views::writer::{Bytes, Writer, index, optional_bool};
use crate::views::{ABSENT, ID, Kind, RAW_ID};
use std::cell::Cell;
use std::collections::HashMap;
use std::hash::{BuildHasherDefault, Hasher};

const HEADER: usize = 40;
const STEP: usize = 96;
const STROKE: usize = 96;
const HIGHLIGHT: usize = 80;
const ITEM: usize = 16;
const FORMAT: usize = 8;
const RECTANGLE: usize = 32;

const STROKE_HAS_RGBA: u8 = 1;
const STROKE_HAS_BOUNDS: u8 = 2;
const STROKE_ERASED: u8 = 4;

const HIGHLIGHT_HAS_RGBA: u8 = 1;
const HIGHLIGHT_HAS_START: u8 = 2;
const HIGHLIGHT_HAS_LENGTH: u8 = 4;
const HIGHLIGHT_ERASED: u8 = 8;

/// write an id, or no id
fn put_id(out: &mut Bytes, raw: Option<[u8; RAW_ID]>) {
    if let Some(raw) = raw {
        out.raw(&raw);
        out.u8(1);
    } else {
        out.zeros(RAW_ID);
        out.u8(0);
    }
    out.zeros(ID.saturating_sub(RAW_ID).saturating_sub(1));
}

/// the byte a point encoding is written as, 0 for one this version cannot say
const fn encoding_code(encoding: PointEncoding) -> u8 {
    match encoding {
        PointEncoding::Float => 1,
        PointEncoding::Packed => 2,
    }
}

/// a text offset as a `u32`
fn offset(at: TextOffset) -> u32 {
    index(at.to_raw())
}

/// a hasher for slots, which the page hands out and no caller picks
#[derive(Debug, Default)]
struct SlotHasher(u64);

impl Hasher for SlotHasher {
    fn finish(&self) -> u64 {
        // splitmix64's finish, so both halves of a slot reach the bits the table uses
        let mut value = self.0;
        value = (value ^ (value >> 30)).wrapping_mul(0xbf58_476d_1ce4_e5b9);
        value = (value ^ (value >> 27)).wrapping_mul(0x94d0_49bb_1331_11eb);
        value ^ (value >> 31)
    }

    fn write(&mut self, bytes: &[u8]) {
        for byte in bytes {
            self.write_u64(u64::from(*byte));
        }
    }

    fn write_u32(&mut self, value: u32) {
        self.write_u64(u64::from(value));
    }

    fn write_u64(&mut self, value: u64) {
        self.0 = self.0.rotate_left(32) ^ value;
    }
}

/// a map from slots
type SlotMap<T> = HashMap<Slot, T, BuildHasherDefault<SlotHasher>>;

/// the strokes and highlights a buffer's steps show, each once, in the order first shown
#[derive(Debug, Default)]
struct Tables {
    strokes: Vec<Slot>,
    stroke_at: SlotMap<usize>,
    highlights: Vec<Slot>,
    highlight_at: SlotMap<usize>,
}

impl Tables {
    fn stroke(&mut self, slot: Slot) -> usize {
        let next = self.strokes.len();
        *self.stroke_at.entry(slot).or_insert_with(|| {
            self.strokes.push(slot);
            next
        })
    }

    fn highlight(&mut self, slot: Slot) -> usize {
        let next = self.highlights.len();
        *self.highlight_at.entry(slot).or_insert_with(|| {
            self.highlights.push(slot);
            next
        })
    }

    fn of(changes: &[&PageChange]) -> Self {
        let mut tables = Self::default();
        let shown: usize = changes
            .iter()
            .map(|change| match change {
                PageChange::NodeReset { items, .. } => items.len(),
                _ => 1,
            })
            .sum();
        tables.strokes.reserve(shown);
        tables.stroke_at.reserve(shown);
        for change in changes {
            match change {
                PageChange::StrokeAdd { slot, .. } => {
                    tables.stroke(*slot);
                }
                PageChange::HighlightAdd { slot, .. } => {
                    tables.highlight(*slot);
                }
                PageChange::NodeReset { items, .. } => {
                    for item in items {
                        match item {
                            Shown::Stroke(slot) => {
                                tables.stroke(*slot);
                            }
                            Shown::Highlight(slot) => {
                                tables.highlight(*slot);
                            }
                            _ => {}
                        }
                    }
                }
                _ => {}
            }
        }
        tables
    }
}

/// whether this format version can say `change` whole
fn known(change: &PageChange) -> bool {
    match change {
        PageChange::NodeReset { items, .. } => items.iter().all(|item| {
            matches!(
                item,
                Shown::Node(_) | Shown::Stroke(_) | Shown::Highlight(_) | Shown::Text(_)
            )
        }),
        PageChange::NodeAdd { .. }
        | PageChange::NodeSet { .. }
        | PageChange::StrokeAdd { .. }
        | PageChange::HighlightAdd { .. }
        | PageChange::TextItemAdd { .. }
        | PageChange::ItemRemove { .. }
        | PageChange::TextSplice { .. }
        | PageChange::TextReset { .. }
        | PageChange::ParagraphStyle { .. }
        | PageChange::SceneInfo { .. } => true,
    }
}

/// one step's fields
#[derive(Debug, Default)]
struct Step {
    kind: u8,
    flags: u8,
    index: usize,
    node: Option<LayerId>,
    other: Option<LayerId>,
    slot: u64,
    first: u32,
    second: u32,
    third: u32,
    fourth: u32,
}

fn formats_list(writer: &mut Writer, formats: &[(TextOffset, InlineFormat)]) -> u32 {
    let list = writer.list(formats.len());
    for (at, format) in formats {
        writer.tail.u32(offset(*at));
        writer.tail.u32(format.code());
    }
    list
}

fn text_block(writer: &mut Writer, text: &TextSnapshot) -> u32 {
    let formats = formats_list(writer, &text.formats);
    let characters = writer.text(Some(&text.text));
    let styles = writer.list(text.styles.len());
    for style in &text.styles {
        writer
            .tail
            .u32(style.map_or(ABSENT, |style| u32::from(style.code())));
    }
    writer.align();
    let block = writer.tail_offset();
    writer.tail.f64(text.x);
    writer.tail.f64(text.y);
    writer.tail.f32(text.width);
    writer.tail.u32(formats);
    writer.tail.text(characters);
    writer.tail.u32(styles);
    writer.tail.u32(0);
    block
}

fn items_list(writer: &mut Writer, tables: &mut Tables, items: &[Shown]) -> u32 {
    let mut entries: Vec<(u8, u32, u64)> = Vec::with_capacity(items.len());
    for item in items {
        entries.push(match item {
            Shown::Node(node) => {
                writer.align();
                let at = writer.tail_offset();
                put_id(&mut writer.tail, Some(node.to_raw()));
                (1, at, 0)
            }
            Shown::Stroke(slot) => (2, index(tables.stroke(*slot)), 0),
            Shown::Highlight(slot) => (3, index(tables.highlight(*slot)), 0),
            Shown::Text(slot) => (4, 0, slot.to_raw()),
        });
    }
    let list = writer.list(entries.len());
    for (kind, value, slot) in entries {
        writer.tail.u8(kind);
        writer.tail.zeros(3);
        writer.tail.u32(value);
        writer.tail.u64(slot);
    }
    list
}

#[expect(
    clippy::too_many_lines,
    reason = "one arm for each step, which read best side by side"
)]
fn step(writer: &mut Writer, tables: &mut Tables, change: &PageChange) -> Step {
    match change {
        PageChange::NodeAdd {
            parent,
            index,
            node,
        } => Step {
            kind: 1,
            index: *index,
            node: Some(*parent),
            other: Some(*node),
            ..Step::default()
        },
        PageChange::NodeSet {
            node,
            label,
            visible,
        } => {
            let name = writer.text(label.as_deref());
            Step {
                kind: 2,
                flags: optional_bool(*visible),
                node: Some(*node),
                first: name.offset,
                second: name.len,
                ..Step::default()
            }
        }
        PageChange::StrokeAdd {
            node,
            index: at,
            slot,
        } => Step {
            kind: 3,
            index: *at,
            node: Some(*node),
            first: index(tables.stroke(*slot)),
            ..Step::default()
        },
        PageChange::HighlightAdd {
            node,
            index: at,
            slot,
        } => Step {
            kind: 4,
            index: *at,
            node: Some(*node),
            first: index(tables.highlight(*slot)),
            ..Step::default()
        },
        PageChange::TextItemAdd {
            node,
            index: at,
            slot,
        } => Step {
            kind: 5,
            index: *at,
            node: Some(*node),
            slot: slot.to_raw(),
            ..Step::default()
        },
        PageChange::ItemRemove { node, index } => Step {
            kind: 6,
            index: *index,
            node: Some(*node),
            ..Step::default()
        },
        PageChange::NodeReset { node, items } => Step {
            kind: 7,
            node: Some(*node),
            first: items_list(writer, tables, items),
            ..Step::default()
        },
        PageChange::TextSplice {
            start,
            removed,
            inserted,
            formats,
        } => {
            let text = writer.text(Some(inserted));
            Step {
                kind: 8,
                index: start.to_raw(),
                first: index(*removed),
                second: text.offset,
                third: text.len,
                fourth: formats_list(writer, formats),
                ..Step::default()
            }
        }
        PageChange::TextReset { text } => Step {
            kind: 9,
            flags: u8::from(text.is_some()),
            first: text
                .as_ref()
                .map_or(ABSENT, |text| text_block(writer, text)),
            ..Step::default()
        },
        PageChange::ParagraphStyle { paragraph, style } => Step {
            kind: 10,
            index: *paragraph,
            first: style.map_or(ABSENT, |style| u32::from(style.code())),
            ..Step::default()
        },
        PageChange::SceneInfo {
            current_layer,
            background_visible,
            root_document_visible,
            paper_size,
        } => {
            let (width, height) = paper_size.unwrap_or_default();
            Step {
                kind: 11,
                flags: optional_bool(*background_visible)
                    | (optional_bool(*root_document_visible) << 2),
                other: *current_layer,
                first: width,
                second: height,
                third: u32::from(paper_size.is_some()),
                ..Step::default()
            }
        }
    }
}

fn put_stroke(writer: &mut Writer, live: &Page, slot: Slot) {
    writer.fixed.u64(slot.to_raw());
    let Some(placed) = live.stroke(slot) else {
        let out = &mut writer.fixed;
        out.zeros(24);
        out.u8(STROKE_ERASED);
        out.zeros(STROKE.saturating_sub(33));
        return;
    };
    let stroke = placed.stroke();
    let encoding = encoding_code(stroke.points.encoding());
    let (count, points) = if encoding == 0 {
        (0, ABSENT)
    } else {
        writer.align();
        let points = writer.tail_offset();
        writer.tail.points(stroke.points);
        (stroke.points.len(), points)
    };
    let out = &mut writer.fixed;
    out.u32(stroke.pen.code());
    out.u32(stroke.color.code());
    out.u32(stroke.color_rgba.unwrap_or_default());
    out.f32(stroke.starting_length);
    out.f64(stroke.thickness_scale);
    let mut flags = 0;
    if stroke.color_rgba.is_some() {
        flags |= STROKE_HAS_RGBA;
    }
    if placed.bounds().is_some() {
        flags |= STROKE_HAS_BOUNDS;
    }
    out.u8(flags);
    out.u8(encoding);
    out.zeros(2);
    out.index(count);
    out.u32(points);
    let bounds = placed.bounds().unwrap_or(Bounds {
        min_x: 0.0,
        min_y: 0.0,
        max_x: 0.0,
        max_y: 0.0,
    });
    out.f32(bounds.min_x);
    out.f32(bounds.min_y);
    out.f32(bounds.max_x);
    out.f32(bounds.max_y);
    out.u32(0);
    put_id(out, Some(placed.id().to_raw()));
}

fn put_highlight(writer: &mut Writer, live: &Page, slot: Slot) {
    writer.fixed.u64(slot.to_raw());
    let Some(placed) = live.highlight(slot) else {
        let out = &mut writer.fixed;
        out.zeros(16);
        out.u8(HIGHLIGHT_ERASED);
        out.zeros(HIGHLIGHT.saturating_sub(25));
        return;
    };
    let text = writer.text(Some(placed.text()));
    writer.align();
    let rectangles = writer.tail_offset();
    let count = placed.rectangles().len();
    for rectangle in placed.rectangles() {
        writer.tail.f64(rectangle.x);
        writer.tail.f64(rectangle.y);
        writer.tail.f64(rectangle.width);
        writer.tail.f64(rectangle.height);
    }
    let out = &mut writer.fixed;
    out.u32(placed.color().code());
    out.u32(placed.color_rgba().unwrap_or_default());
    out.u32(placed.start().unwrap_or_default());
    out.u32(placed.length().unwrap_or_default());
    let mut flags = 0;
    if placed.color_rgba().is_some() {
        flags |= HIGHLIGHT_HAS_RGBA;
    }
    if placed.start().is_some() {
        flags |= HIGHLIGHT_HAS_START;
    }
    if placed.length().is_some() {
        flags |= HIGHLIGHT_HAS_LENGTH;
    }
    out.u8(flags);
    out.zeros(3);
    out.index(count);
    out.text(text);
    out.u32(rectangles);
    out.u32(0);
    put_id(out, Some(placed.id().to_raw()));
}

/// encode what `page` shows differently since `since`, or the whole page for `None`
///
/// A `since` the page cannot answer from, or whose changes this format version cannot
/// say, gives a reset.
#[must_use]
pub fn encode(page: &Page, since: Option<PageVersion>) -> Vec<u8> {
    let whole: Vec<PageChange>;
    let (reset, changes): (bool, Vec<&PageChange>) =
        match page.changes_since(since.unwrap_or_default()) {
            PageChanges::Delta(delta) if delta.clone().all(known) => (false, delta.collect()),
            PageChanges::Reset(all) => {
                whole = all;
                (true, whole.iter().collect())
            }
            PageChanges::Delta(_) => {
                whole = match page.changes_since(PageVersion::default()) {
                    PageChanges::Reset(all) => all,
                    PageChanges::Delta(delta) => delta.cloned().collect(),
                };
                (true, whole.iter().collect())
            }
        };
    let mut tables = Tables::of(&changes);
    let fixed = HEADER
        .saturating_add(STEP.saturating_mul(changes.len()))
        .saturating_add(STROKE.saturating_mul(tables.strokes.len()))
        .saturating_add(HIGHLIGHT.saturating_mul(tables.highlights.len()));
    let mut writer = Writer::new(Kind::Page, fixed);
    // the points are most of a page, each run padded to a multiple of eight bytes
    let points = tables
        .strokes
        .iter()
        .filter_map(|slot| page.stroke(*slot))
        .fold(0usize, |room, stroke| {
            room.saturating_add(stroke.stroke().points.stored().len())
                .saturating_add(8)
        });
    writer.reserve_tail(points);
    let (stamp, version) = page.version().to_raw();
    writer.fixed.u64(version);
    writer.fixed.u32(stamp);
    writer.fixed.u8(u8::from(reset));
    writer.fixed.zeros(3);
    writer.fixed.index(changes.len());
    writer.fixed.index(tables.strokes.len());
    writer.fixed.index(tables.highlights.len());
    writer.fixed.u32(0);
    for change in &changes {
        let step = step(&mut writer, &mut tables, change);
        let out = &mut writer.fixed;
        out.u8(step.kind);
        out.u8(step.flags);
        out.zeros(2);
        out.index(step.index);
        put_id(out, step.node.map(LayerId::to_raw));
        put_id(out, step.other.map(LayerId::to_raw));
        out.u64(step.slot);
        out.u32(step.first);
        out.u32(step.second);
        out.u32(step.third);
        out.u32(step.fourth);
    }
    for slot in &tables.strokes {
        put_stroke(&mut writer, page, *slot);
    }
    for slot in &tables.highlights {
        put_highlight(&mut writer, page, *slot);
    }
    writer.finish()
}

/// a stroke as a buffer holds it
#[derive(Debug, Clone, PartialEq)]
pub struct StrokeView {
    /// its slot
    pub slot: Slot,
    /// the stroke, or `None` for one erased since it was shown
    pub stroke: Option<StrokeFields>,
}

/// the fields of a stroke that has not been erased
#[derive(Debug, Clone, PartialEq)]
pub struct StrokeFields {
    /// the stroke's own id
    pub id: DrawnId,
    /// the tool
    pub pen: Pen,
    /// the color
    pub color: Color,
    /// the color as `0xAARRGGBB`
    pub color_rgba: Option<u32>,
    /// the width, scaled
    pub thickness_scale: f64,
    /// the length at which the stroke starts
    pub starting_length: f32,
    /// how `points` is encoded, or `None` for an encoding the buffer left the points out of
    pub encoding: Option<PointEncoding>,
    /// the points, as the page's file holds them
    pub points: Vec<u8>,
    /// the smallest rectangle holding the points
    pub bounds: Option<Bounds>,
}

/// a highlight as a buffer holds it
#[derive(Debug, Clone, PartialEq)]
pub struct HighlightView {
    /// its slot
    pub slot: Slot,
    /// the highlight with its own id, or `None` for one erased since it was shown
    pub highlight: Option<(DrawnId, Highlight)>,
}

/// the typed text a step shows
#[derive(Debug, Clone, PartialEq)]
pub struct TextView {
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

/// a step as a buffer holds it, named as the [`PageChange`] it says
#[derive(Debug, Clone, PartialEq)]
pub enum StepView {
    /// [`PageChange::NodeAdd`]
    NodeAdd {
        /// the layer holding it
        parent: LayerId,
        /// the index
        index: usize,
        /// the layer
        node: LayerId,
    },
    /// [`PageChange::NodeSet`]
    NodeSet {
        /// the layer
        node: LayerId,
        /// its name, if set
        label: Option<String>,
        /// whether it is shown, if set
        visible: Option<bool>,
    },
    /// [`PageChange::StrokeAdd`]
    StrokeAdd {
        /// the layer
        node: LayerId,
        /// the index
        index: usize,
        /// the stroke
        slot: Slot,
    },
    /// [`PageChange::HighlightAdd`]
    HighlightAdd {
        /// the layer
        node: LayerId,
        /// the index
        index: usize,
        /// the highlight
        slot: Slot,
    },
    /// [`PageChange::TextItemAdd`]
    TextItemAdd {
        /// the layer
        node: LayerId,
        /// the index
        index: usize,
        /// the item
        slot: Slot,
    },
    /// [`PageChange::ItemRemove`]
    ItemRemove {
        /// the layer
        node: LayerId,
        /// the index
        index: usize,
    },
    /// [`PageChange::NodeReset`]
    NodeReset {
        /// the layer
        node: LayerId,
        /// the items, in order
        items: Vec<Shown>,
    },
    /// [`PageChange::TextSplice`]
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
    /// [`PageChange::TextReset`]
    TextReset {
        /// the text, or `None` if the page has none
        text: Option<TextView>,
    },
    /// [`PageChange::ParagraphStyle`]
    ParagraphStyle {
        /// the paragraph, counted from zero
        paragraph: usize,
        /// its style, if set
        style: Option<ParagraphStyle>,
    },
    /// [`PageChange::SceneInfo`]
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

/// a buffer read back
#[derive(Debug, Clone, PartialEq)]
pub struct PageView {
    /// the page version the steps bring a reader to
    pub version: PageVersion,
    /// whether the steps start from nothing
    pub reset: bool,
    /// the steps, in order; `None` for a step this format version cannot say
    pub steps: Vec<Option<StepView>>,
    /// every stroke the steps show
    pub strokes: Vec<StrokeView>,
    /// every highlight the steps show
    pub highlights: Vec<HighlightView>,
}

/// the bytes a decoder may still copy out of a buffer, at first the buffer's length
// records may point at one region, and each would otherwise copy it
struct Budget(Cell<usize>);

impl Budget {
    /// take `len` bytes for what the field at `at` points at
    fn take(&self, at: usize, len: usize) -> Result<(), Malformed> {
        let left = self
            .0
            .get()
            .checked_sub(len)
            .ok_or(Malformed::Value { at })?;
        self.0.set(left);
        Ok(())
    }

    /// the entries of the list whose offset is at `at`
    fn list(&self, reader: &Reader<'_>, at: usize, entry: usize) -> Result<Vec<usize>, Malformed> {
        let entries = reader.list(at, entry)?;
        self.take(at, entries.len().saturating_mul(entry))?;
        Ok(entries)
    }

    /// the text whose offset and length are at `at`
    fn text<'bytes>(
        &self,
        reader: &Reader<'bytes>,
        at: usize,
    ) -> Result<Option<&'bytes str>, Malformed> {
        let text = reader.text(at)?;
        self.take(at, text.map_or(0, str::len))?;
        Ok(text)
    }
}

fn id(reader: &Reader<'_>, at: usize) -> Result<Option<[u8; RAW_ID]>, Malformed> {
    match reader.u8(offset_by(at, RAW_ID)?)? {
        0 => Ok(None),
        1 => Ok(Some(reader.id(at)?)),
        _ => Err(Malformed::Value { at }),
    }
}

fn required_id(reader: &Reader<'_>, at: usize) -> Result<[u8; RAW_ID], Malformed> {
    id(reader, at)?.ok_or(Malformed::Value { at })
}

fn layer(reader: &Reader<'_>, at: usize) -> Result<LayerId, Malformed> {
    required_id(reader, at).map(LayerId::from_raw)
}

fn text_offset(reader: &Reader<'_>, at: usize) -> Result<TextOffset, Malformed> {
    reader.index(at).map(TextOffset::from_raw)
}

fn formats(
    reader: &Reader<'_>,
    budget: &Budget,
    at: usize,
) -> Result<Vec<(TextOffset, InlineFormat)>, Malformed> {
    budget
        .list(reader, at, FORMAT)?
        .into_iter()
        .map(|entry| {
            let code = reader.u32(offset_by(entry, 4)?)?;
            Ok((text_offset(reader, entry)?, InlineFormat::from_code(code)))
        })
        .collect()
}

fn style(reader: &Reader<'_>, at: usize) -> Result<Option<ParagraphStyle>, Malformed> {
    let code = reader.u32(at)?;
    if code == ABSENT {
        Ok(None)
    } else {
        u8::try_from(code)
            .map(|code| Some(ParagraphStyle::from_code(code)))
            .map_err(|_| Malformed::Value { at })
    }
}

fn text_view(reader: &Reader<'_>, budget: &Budget, at: usize) -> Result<TextView, Malformed> {
    Ok(TextView {
        x: reader.f64(at)?,
        y: reader.f64(offset_by(at, 8)?)?,
        width: reader.f32(offset_by(at, 16)?)?,
        formats: formats(reader, budget, offset_by(at, 20)?)?,
        text: budget
            .text(reader, offset_by(at, 24)?)?
            .ok_or(Malformed::Value { at })?
            .to_owned(),
        styles: budget
            .list(reader, offset_by(at, 32)?, 4)?
            .into_iter()
            .map(|entry| style(reader, entry))
            .collect::<Result<_, _>>()?,
    })
}

/// the tables a step's fields point into
struct Read<'tables> {
    strokes: &'tables [StrokeView],
    highlights: &'tables [HighlightView],
}

impl Read<'_> {
    fn stroke(&self, reader: &Reader<'_>, at: usize) -> Result<Slot, Malformed> {
        let place = reader.index(at)?;
        self.strokes
            .get(place)
            .map(|view| view.slot)
            .ok_or(Malformed::Value { at })
    }

    fn highlight(&self, reader: &Reader<'_>, at: usize) -> Result<Slot, Malformed> {
        let place = reader.index(at)?;
        self.highlights
            .get(place)
            .map(|view| view.slot)
            .ok_or(Malformed::Value { at })
    }

    fn item(&self, reader: &Reader<'_>, at: usize) -> Result<Shown, Malformed> {
        let value_at = offset_by(at, 4)?;
        Ok(match reader.u8(at)? {
            1 => Shown::Node(layer(reader, reader.index(value_at)?)?),
            2 => Shown::Stroke(self.stroke(reader, value_at)?),
            3 => Shown::Highlight(self.highlight(reader, value_at)?),
            4 => Shown::Text(Slot::from_raw(reader.u64(offset_by(at, 8)?)?)),
            _ => return Err(Malformed::Value { at }),
        })
    }

    fn step(
        &self,
        reader: &Reader<'_>,
        budget: &Budget,
        at: usize,
    ) -> Result<Option<StepView>, Malformed> {
        let flags = reader.u8(offset_by(at, 1)?)?;
        let index = reader.index(offset_by(at, 4)?)?;
        let node_at = offset_by(at, 8)?;
        let other_at = offset_by(at, 40)?;
        let slot_at = offset_by(at, 72)?;
        let first_at = offset_by(at, 80)?;
        let second_at = offset_by(at, 84)?;
        let third_at = offset_by(at, 88)?;
        let fourth_at = offset_by(at, 92)?;
        let bad = Malformed::Value { at };
        Ok(Some(match reader.u8(at)? {
            0 => return Ok(None),
            1 => StepView::NodeAdd {
                parent: layer(reader, node_at)?,
                index,
                node: layer(reader, other_at)?,
            },
            2 => StepView::NodeSet {
                node: layer(reader, node_at)?,
                label: budget.text(reader, first_at)?.map(str::to_owned),
                visible: optional(flags & 3, at)?,
            },
            3 => StepView::StrokeAdd {
                node: layer(reader, node_at)?,
                index,
                slot: self.stroke(reader, first_at)?,
            },
            4 => StepView::HighlightAdd {
                node: layer(reader, node_at)?,
                index,
                slot: self.highlight(reader, first_at)?,
            },
            5 => StepView::TextItemAdd {
                node: layer(reader, node_at)?,
                index,
                slot: Slot::from_raw(reader.u64(slot_at)?),
            },
            6 => StepView::ItemRemove {
                node: layer(reader, node_at)?,
                index,
            },
            7 => StepView::NodeReset {
                node: layer(reader, node_at)?,
                items: budget
                    .list(reader, first_at, ITEM)?
                    .into_iter()
                    .map(|entry| self.item(reader, entry))
                    .collect::<Result<_, _>>()?,
            },
            8 => StepView::TextSplice {
                start: TextOffset::from_raw(index),
                removed: reader.index(first_at)?,
                inserted: budget.text(reader, second_at)?.ok_or(bad)?.to_owned(),
                formats: formats(reader, budget, fourth_at)?,
            },
            9 => StepView::TextReset {
                text: match flags {
                    0 => None,
                    1 => Some(text_view(reader, budget, reader.index(first_at)?)?),
                    _ => return Err(bad),
                },
            },
            10 => StepView::ParagraphStyle {
                paragraph: index,
                style: style(reader, first_at)?,
            },
            11 => StepView::SceneInfo {
                current_layer: id(reader, other_at)?.map(LayerId::from_raw),
                background_visible: optional(flags & 3, at)?,
                root_document_visible: optional((flags >> 2) & 3, at)?,
                paper_size: match reader.u32(third_at)? {
                    0 => None,
                    1 => Some((reader.u32(first_at)?, reader.u32(second_at)?)),
                    _ => return Err(bad),
                },
            },
            _ => return Err(bad),
        }))
    }
}

/// an optional bool held in two bits of the flags at `at`
const fn optional(bits: u8, at: usize) -> Result<Option<bool>, Malformed> {
    match bits {
        0 => Ok(Some(false)),
        1 => Ok(Some(true)),
        2 => Ok(None),
        _ => Err(Malformed::Value { at }),
    }
}

fn stroke(reader: &Reader<'_>, budget: &Budget, at: usize) -> Result<StrokeView, Malformed> {
    let slot = Slot::from_raw(reader.u64(at)?);
    let flags = reader.u8(offset_by(at, 32)?)?;
    if flags & STROKE_ERASED != 0 {
        return Ok(StrokeView { slot, stroke: None });
    }
    let encoding = match reader.u8(offset_by(at, 33)?)? {
        0 => None,
        1 => Some(PointEncoding::Float),
        2 => Some(PointEncoding::Packed),
        _ => return Err(Malformed::Value { at }),
    };
    let count = reader.index(offset_by(at, 36)?)?;
    let points = match encoding {
        Some(encoding) => {
            let length = count
                .checked_mul(encoding.point_size())
                .ok_or(Malformed::Value { at })?;
            let points_at = offset_by(at, 40)?;
            budget.take(points_at, length)?;
            reader.bytes(reader.index(points_at)?, length)?.to_vec()
        }
        None if count == 0 => Vec::new(),
        None => return Err(Malformed::Value { at }),
    };
    let bounds = if flags & STROKE_HAS_BOUNDS == 0 {
        None
    } else {
        Some(Bounds {
            min_x: reader.f32(offset_by(at, 44)?)?,
            min_y: reader.f32(offset_by(at, 48)?)?,
            max_x: reader.f32(offset_by(at, 52)?)?,
            max_y: reader.f32(offset_by(at, 56)?)?,
        })
    };
    Ok(StrokeView {
        slot,
        stroke: Some(StrokeFields {
            id: DrawnId::from_raw(required_id(reader, offset_by(at, 64)?)?),
            pen: Pen::from_code(reader.u32(offset_by(at, 8)?)?),
            color: Color::from_code(reader.u32(offset_by(at, 12)?)?),
            color_rgba: (flags & STROKE_HAS_RGBA != 0).then_some(reader.u32(offset_by(at, 16)?)?),
            starting_length: reader.f32(offset_by(at, 20)?)?,
            thickness_scale: reader.f64(offset_by(at, 24)?)?,
            encoding,
            points,
            bounds,
        }),
    })
}

fn highlight(reader: &Reader<'_>, budget: &Budget, at: usize) -> Result<HighlightView, Malformed> {
    let slot = Slot::from_raw(reader.u64(at)?);
    let flags = reader.u8(offset_by(at, 24)?)?;
    if flags & HIGHLIGHT_ERASED != 0 {
        return Ok(HighlightView {
            slot,
            highlight: None,
        });
    }
    let count = reader.index(offset_by(at, 28)?)?;
    let rectangles_at = offset_by(at, 40)?;
    budget.take(rectangles_at, count.saturating_mul(RECTANGLE))?;
    let rectangles = reader
        .table(reader.index(rectangles_at)?, count, RECTANGLE)?
        .into_iter()
        .map(|entry| {
            Ok(Rectangle {
                x: reader.f64(entry)?,
                y: reader.f64(offset_by(entry, 8)?)?,
                width: reader.f64(offset_by(entry, 16)?)?,
                height: reader.f64(offset_by(entry, 24)?)?,
            })
        })
        .collect::<Result<_, Malformed>>()?;
    let text = budget
        .text(reader, offset_by(at, 32)?)?
        .ok_or(Malformed::Value { at })?;
    let mut highlight = Highlight::new(
        Color::from_code(reader.u32(offset_by(at, 8)?)?),
        text,
        rectangles,
    );
    highlight.color_rgba =
        (flags & HIGHLIGHT_HAS_RGBA != 0).then_some(reader.u32(offset_by(at, 12)?)?);
    highlight.start = (flags & HIGHLIGHT_HAS_START != 0).then_some(reader.u32(offset_by(at, 16)?)?);
    highlight.length =
        (flags & HIGHLIGHT_HAS_LENGTH != 0).then_some(reader.u32(offset_by(at, 20)?)?);
    Ok(HighlightView {
        slot,
        highlight: Some((
            DrawnId::from_raw(required_id(reader, offset_by(at, 48)?)?),
            highlight,
        )),
    })
}

/// decode a buffer [`encode`] wrote
///
/// # Errors
/// [`Malformed`] if the bytes are not one.
pub fn decode(bytes: &[u8]) -> Result<PageView, Malformed> {
    let reader = Reader::open(bytes, Kind::Page)?;
    let budget = Budget(Cell::new(bytes.len()));
    let steps = reader.index(24)?;
    let stroke_count = reader.index(28)?;
    let highlight_count = reader.index(32)?;
    let steps = reader.table(HEADER, steps, STEP)?;
    let strokes_at = HEADER.saturating_add(steps.len().saturating_mul(STEP));
    let strokes = reader
        .table(strokes_at, stroke_count, STROKE)?
        .into_iter()
        .map(|at| stroke(&reader, &budget, at))
        .collect::<Result<Vec<_>, _>>()?;
    let highlights_at = strokes_at.saturating_add(strokes.len().saturating_mul(STROKE));
    let highlights = reader
        .table(highlights_at, highlight_count, HIGHLIGHT)?
        .into_iter()
        .map(|at| highlight(&reader, &budget, at))
        .collect::<Result<Vec<_>, _>>()?;
    let tables = Read {
        strokes: &strokes,
        highlights: &highlights,
    };
    let steps = steps
        .into_iter()
        .map(|at| tables.step(&reader, &budget, at))
        .collect::<Result<_, _>>()?;
    Ok(PageView {
        version: PageVersion::from_raw((reader.u32(16)?, reader.u64(8)?)),
        reset: match reader.u8(20)? {
            0 => false,
            1 => true,
            _ => return Err(Malformed::Value { at: 20 }),
        },
        steps,
        strokes,
        highlights,
    })
}
