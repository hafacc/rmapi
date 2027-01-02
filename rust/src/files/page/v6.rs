//! version 6 pages, a header followed by tagged blocks

use super::ReadError;
use super::codes::{Color, Pen, UnknownCode};
use super::scene::MAX_BLOCKS;
use super::v6_write::writes_back;
use super::wire::{BlockError, Parse, Reader, TAG_BYTE1, TAG_BYTE4, TAG_ID, TAG_LENGTH4, Writer};
use std::fmt::{self, Display, Formatter};
use std::ops::Range;

/// the length of the header every `.rm` file starts with
pub const HEADER_LENGTH: usize = 43;

/// the start of a version 6 header
pub(crate) const V6_HEADER: &[u8] = b"reMarkable .lines file, version=6";

/// the length of a block's header
pub(crate) const BLOCK_HEADER_LENGTH: usize = 8;

/// the id of a node or item in a page, made of an author number and that author's counter
///
/// Ordered as writes are: by counter, then by author, so of two register writes the greater
/// id is the one that wins.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Default)]
pub struct CrdtId {
    /// the author's number in the page's author table
    pub author: u8,
    /// the author's counter
    pub counter: u64,
}

impl CrdtId {
    /// `0:0`, the end of a sequence when named as a neighbor
    pub const END: Self = Self::new(0, 0);

    /// `0:1`, the scene tree's root node
    pub const ROOT: Self = Self::new(0, 1);

    /// the mark of the first line of the typed text in an anchor, which is no item's id
    pub(crate) const FIRST_LINE: Self = Self::new(0, 0xffff_ffff_fffe);

    /// the mark of the last line of the typed text in an anchor, which is no item's id
    pub(crate) const LAST_LINE: Self = Self::new(0, 0xffff_ffff_ffff);

    /// the id minted by `author` at `counter`
    #[must_use]
    pub const fn new(author: u8, counter: u64) -> Self {
        Self { author, counter }
    }

    /// the id as a key in id order
    pub(crate) const fn key(self) -> IdKey {
        IdKey(self)
    }
}

impl PartialOrd for CrdtId {
    fn partial_cmp(&self, other: &Self) -> Option<std::cmp::Ordering> {
        Some(self.cmp(other))
    }
}

impl Ord for CrdtId {
    fn cmp(&self, other: &Self) -> std::cmp::Ordering {
        crate::crdt::register_rank(u64::from(self.author), self.counter).cmp(
            &crate::crdt::register_rank(u64::from(other.author), other.counter),
        )
    }
}

/// a [`CrdtId`] ordered by author and then counter, which keeps each author's run of ids
/// together, unlike the write order of [`CrdtId`]'s own [`Ord`]
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Default)]
pub(crate) struct IdKey(pub(crate) CrdtId);

impl IdKey {
    /// the id
    pub(crate) const fn id(self) -> CrdtId {
        self.0
    }
}

impl PartialOrd for IdKey {
    fn partial_cmp(&self, other: &Self) -> Option<std::cmp::Ordering> {
        Some(self.cmp(other))
    }
}

impl Ord for IdKey {
    fn cmp(&self, other: &Self) -> std::cmp::Ordering {
        (self.0.author, self.0.counter).cmp(&(other.0.author, other.0.counter))
    }
}

impl Display for CrdtId {
    fn fmt(&self, formatter: &mut Formatter<'_>) -> fmt::Result {
        write!(formatter, "{}:{}", self.author, self.counter)
    }
}

/// a register holding a value and the id of the write that set it
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub struct LwwValue<T> {
    /// the id of the write that set the value
    pub timestamp: CrdtId,
    /// the value
    pub value: T,
}

impl LwwValue<CrdtId> {
    /// the write with its value as a key, so a tie between writes breaks in id order
    pub(crate) const fn keyed(self) -> LwwValue<IdKey> {
        LwwValue {
            timestamp: self.timestamp,
            value: self.value.key(),
        }
    }
}

/// a string as the file stores it
#[derive(Debug, Clone, PartialEq, Eq, Hash, Default)]
pub struct WireString {
    /// the text
    pub text: String,
    /// the byte that says whether the text is ascii, as read
    pub is_ascii: u8,
}

impl WireString {
    /// a string of `text`, flagged as the tablet flags it
    #[must_use]
    pub fn new(text: impl Into<String>) -> Self {
        Self {
            text: text.into(),
            is_ascii: 1,
        }
    }
}

/// a version 6 page as the blocks it was read from, in file order
#[derive(Debug, Clone, PartialEq)]
#[expect(
    clippy::partial_pub_fields,
    reason = "the header and the trailing bytes are written back as they were read"
)]
pub struct BlocksPage {
    pub(crate) header: [u8; HEADER_LENGTH],
    /// every block, in file order
    pub blocks: Vec<Block>,
    pub(crate) trailing: Vec<u8>,
}

impl BlocksPage {
    /// a version 6 page of `blocks`
    #[must_use]
    pub fn new(blocks: Vec<Block>) -> Self {
        let mut header = [b' '; HEADER_LENGTH];
        if let Some(start) = header.get_mut(..V6_HEADER.len()) {
            start.copy_from_slice(V6_HEADER);
        }
        Self {
            header,
            blocks,
            trailing: Vec::new(),
        }
    }

    /// the header as read
    #[must_use]
    pub const fn header(&self) -> &[u8; HEADER_LENGTH] {
        &self.header
    }

    /// the bytes after the last block
    #[must_use]
    pub fn trailing(&self) -> &[u8] {
        &self.trailing
    }
}

/// a block of a version 6 page
#[derive(Debug, Clone, PartialEq)]
pub struct Block {
    /// the reserved header byte, normally zero
    pub reserved: u8,
    /// the oldest reader version that understands the block
    pub min_version: u8,
    /// the version that wrote it
    pub current_version: u8,
    /// the contents
    pub body: BlockBody,
    /// bytes after the last field read
    pub tail: Vec<u8>,
}

/// the contents of a block, by type
#[derive(Debug, Clone, PartialEq)]
#[non_exhaustive]
pub enum BlockBody {
    /// `0x00`, the page's migration record
    MigrationInfo(MigrationInfo),
    /// `0x01`, a node's place in the scene tree
    SceneTree(SceneTree),
    /// `0x02`, a node's name and visibility
    TreeNode(TreeNode),
    /// `0x03`, a highlight of underlying text
    Highlight(SceneItem<WireHighlight>),
    /// `0x04`, a child node in a node's sequence
    Group(SceneItem<CrdtId>),
    /// `0x05`, a stroke
    Stroke(SceneItem<Stroke>),
    /// `0x06`, a text item with an undecoded value
    Text(SceneItem<UnparsedItem>),
    /// `0x07`, the page's typed text
    RootText(RootText),
    /// `0x08`, an erased item
    Tombstone(SceneItem<UnparsedItem>),
    /// `0x09`, the author table
    AuthorIds(Vec<AuthorId>),
    /// `0x0a`, counts the tablet keeps about the page
    PageInfo(PageInfo),
    /// `0x0d`, the page's own registers
    SceneInfo(SceneInfo),
    /// a block of an unknown type, or one that did not parse
    Unparsed(Unparsed),
}

impl BlockBody {
    /// the block's type byte
    #[must_use]
    pub const fn block_type(&self) -> u8 {
        match self {
            Self::MigrationInfo(_) => 0x00,
            Self::SceneTree(_) => 0x01,
            Self::TreeNode(_) => 0x02,
            Self::Highlight(_) => 0x03,
            Self::Group(_) => 0x04,
            Self::Stroke(_) => 0x05,
            Self::Text(_) => 0x06,
            Self::RootText(_) => 0x07,
            Self::Tombstone(_) => 0x08,
            Self::AuthorIds(_) => 0x09,
            Self::PageInfo(_) => 0x0a,
            Self::SceneInfo(_) => 0x0d,
            Self::Unparsed(unparsed) => unparsed.block_type,
        }
    }
}

/// a block kept as bytes
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Unparsed {
    /// the type byte
    pub block_type: u8,
    /// the body
    pub data: Vec<u8>,
    /// the length the header declared, if it ran past the end of the file
    pub declared_length: Option<u32>,
}

/// `0x00`, the page's migration record
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[non_exhaustive]
pub struct MigrationInfo {
    /// the migration's id
    pub migration_id: CrdtId,
    /// whether the migration ran on the device
    pub is_device: bool,
    /// a flag whose meaning is unconfirmed against the tablet
    pub unknown_flag: Option<bool>,
}

impl MigrationInfo {
    /// the record of migration `migration_id`, with no flag
    #[must_use]
    pub const fn new(migration_id: CrdtId, is_device: bool) -> Self {
        Self {
            migration_id,
            is_device,
            unknown_flag: None,
        }
    }
}

/// `0x01`, a node's place in the scene tree
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[non_exhaustive]
pub struct SceneTree {
    /// the tree entry's id
    pub tree_id: CrdtId,
    /// the node it describes
    pub node_id: CrdtId,
    /// whether this updates an earlier entry
    pub is_update: bool,
    /// the parent node
    pub parent_id: CrdtId,
}

impl SceneTree {
    /// entry `tree_id` placing `node_id` under `parent_id`
    #[must_use]
    pub const fn new(tree_id: CrdtId, node_id: CrdtId, is_update: bool, parent_id: CrdtId) -> Self {
        Self {
            tree_id,
            node_id,
            is_update,
            parent_id,
        }
    }
}

/// `0x02`, a node's name and visibility
#[derive(Debug, Clone, PartialEq)]
#[non_exhaustive]
pub struct TreeNode {
    /// the node
    pub node_id: CrdtId,
    /// the layer name
    pub label: LwwValue<WireString>,
    /// whether the layer is shown
    pub visible: LwwValue<bool>,
    /// where the node is anchored, if anywhere
    pub anchor: Option<Anchor>,
}

impl TreeNode {
    /// node `node_id` with `label` and `visible`, anchored nowhere
    #[must_use]
    pub const fn new(
        node_id: CrdtId,
        label: LwwValue<WireString>,
        visible: LwwValue<bool>,
    ) -> Self {
        Self {
            node_id,
            label,
            visible,
            anchor: None,
        }
    }
}

/// the registers of a node anchored to a line of the typed text
///
/// The coordinates its items store are from `origin_x` and that line's baseline, or as they are
/// shown on a page with no typed text.
/// [`Page`](super::Page) gives them placed on the page.
#[derive(Debug, Clone, Copy, PartialEq)]
#[non_exhaustive]
pub struct Anchor {
    /// the character whose line it is anchored to, which may be erased, with
    /// `0:281474976710654` for the first line and `0:281474976710655` for the last
    pub id: LwwValue<CrdtId>,
    /// the anchor type, where `1` counts x from the character's left edge and not `origin_x`
    pub kind: LwwValue<u8>,
    /// the anchor threshold, which changes nothing in where the node is
    pub threshold: LwwValue<f32>,
    /// the anchor's horizontal origin
    pub origin_x: LwwValue<f32>,
}

impl Anchor {
    /// an anchor to `id`
    #[must_use]
    pub const fn new(
        id: LwwValue<CrdtId>,
        kind: LwwValue<u8>,
        threshold: LwwValue<f32>,
        origin_x: LwwValue<f32>,
    ) -> Self {
        Self {
            id,
            kind,
            threshold,
            origin_x,
        }
    }
}

/// an item in a node's sequence
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SceneItem<V> {
    /// the node whose sequence this is in
    pub parent_id: CrdtId,
    /// the item
    pub item: SequenceItem<V>,
}

/// an element of a sequence, placed between the neighbors it was inserted between
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SequenceItem<V> {
    /// the item's own id
    pub item_id: CrdtId,
    /// the neighbor to its left at insertion
    pub left_id: CrdtId,
    /// the neighbor to its right at insertion
    pub right_id: CrdtId,
    /// how many ids an erased item takes
    pub deleted_length: u32,
    /// the value, or `None` for an erased item
    pub value: Option<V>,
}

/// an item value kept as bytes
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct UnparsedItem {
    /// the value's type byte
    pub item_type: u8,
    /// the value
    pub data: Vec<u8>,
}

/// a stroke
#[derive(Debug, Clone, PartialEq)]
#[non_exhaustive]
pub struct Stroke {
    /// the tool
    pub pen: Pen,
    /// the color
    pub color: Color,
    /// the pen size it was drawn at, which scales its width (default `1.0`)
    pub thickness_scale: f64,
    /// how far along the stroke its first point lies (default `0.0`)
    pub starting_length: f32,
    /// the sampled points
    pub points: Points,
    /// the stroke's timestamp, if any
    pub timestamp_id: Option<CrdtId>,
    /// the stroke's move id, if any
    pub move_id: Option<CrdtId>,
    /// the color of a highlighter stroke as `0xAARRGGBB`
    pub color_rgba: Option<u32>,
}

impl Stroke {
    /// a stroke of `points` drawn with `pen` in `color`
    #[must_use]
    pub const fn new(pen: Pen, color: Color, points: Points) -> Self {
        Self {
            pen,
            color,
            thickness_scale: 1.0,
            starting_length: 0.0,
            points,
            timestamp_id: None,
            move_id: None,
            color_rgba: None,
        }
    }
}

/// a stroke's points
#[derive(Debug, Clone, PartialEq)]
#[non_exhaustive]
pub enum Points {
    /// six floats per point, in version 1 blocks
    Float(Vec<FloatPoint>),
    /// packed points, in blocks of version 2 and later
    Packed(Vec<PackedPoint>),
}

impl Points {
    /// the number of points
    #[must_use]
    pub const fn len(&self) -> usize {
        match self {
            Self::Float(points) => points.len(),
            Self::Packed(points) => points.len(),
        }
    }

    /// whether there are no points
    #[must_use]
    pub const fn is_empty(&self) -> bool {
        self.len() == 0
    }

    /// the `(x, y)` position of each point, in order
    pub fn xy(&self) -> impl ExactSizeIterator<Item = (f32, f32)> + DoubleEndedIterator + '_ {
        Positions(match self {
            Self::Float(points) => PositionsOf::Float(points.iter()),
            Self::Packed(points) => PositionsOf::Packed(points.iter()),
        })
    }
}

/// the positions of [`Points`], which hold one encoding
struct Positions<'points>(PositionsOf<'points>);

enum PositionsOf<'points> {
    Float(std::slice::Iter<'points, FloatPoint>),
    Packed(std::slice::Iter<'points, PackedPoint>),
}

impl Iterator for Positions<'_> {
    type Item = (f32, f32);

    fn next(&mut self) -> Option<(f32, f32)> {
        match &mut self.0 {
            PositionsOf::Float(points) => points.next().map(|point| (point.x, point.y)),
            PositionsOf::Packed(points) => points.next().map(|point| (point.x, point.y)),
        }
    }

    fn size_hint(&self) -> (usize, Option<usize>) {
        match &self.0 {
            PositionsOf::Float(points) => points.size_hint(),
            PositionsOf::Packed(points) => points.size_hint(),
        }
    }
}

impl DoubleEndedIterator for Positions<'_> {
    fn next_back(&mut self) -> Option<(f32, f32)> {
        match &mut self.0 {
            PositionsOf::Float(points) => points.next_back().map(|point| (point.x, point.y)),
            PositionsOf::Packed(points) => points.next_back().map(|point| (point.x, point.y)),
        }
    }
}

impl ExactSizeIterator for Positions<'_> {}

/// a point as six floats
///
/// Over a document page, a version 6 page measures 227/72 units per PDF point whatever the
/// page's size or zoom (unverified on Paper Pro), and a version 3 or 5 page measures device
/// pixels of the page fitted to the 1404×1872 screen, `min(1404 / width, 1872 / height)` per
/// point. A notebook page measures device pixels of the screen.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct FloatPoint {
    /// horizontal position, from the page's center line on a version 6 page and from its
    /// left edge on a version 3 or 5 page
    pub x: f32,
    /// vertical position, from the page's top
    pub y: f32,
    /// pen speed
    pub speed: f32,
    /// pen direction
    pub direction: f32,
    /// stroke width
    pub width: f32,
    /// pen pressure
    pub pressure: f32,
}

/// a point as two floats and six packed bytes
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct PackedPoint {
    /// horizontal position from the page's center line, in the units of [`FloatPoint`]
    pub x: f32,
    /// vertical position from the page's top, in the units of [`FloatPoint`]
    pub y: f32,
    /// pen speed, times four
    pub speed: u16,
    /// stroke width, times four
    pub width: u16,
    /// pen direction, 0–255 over a full turn
    pub direction: u8,
    /// pen pressure, 0–255
    pub pressure: u8,
}

/// a highlight over underlying text, as the file stores it
#[derive(Debug, Clone, PartialEq)]
#[non_exhaustive]
pub struct WireHighlight {
    /// the offset into the underlying text, if any
    pub start: Option<u32>,
    /// the length, if any
    pub length: Option<u32>,
    /// the color
    pub color: Color,
    /// the highlighted text
    pub text: WireString,
    /// the highlight's rectangles
    pub rectangles: Vec<Rectangle>,
    /// the color as `0xAARRGGBB`, if any
    pub color_rgba: Option<u32>,
}

impl WireHighlight {
    /// a highlight of `text` in `color` over `rectangles`, with no offset, length or rgba
    #[must_use]
    pub const fn new(color: Color, text: WireString, rectangles: Vec<Rectangle>) -> Self {
        Self {
            start: None,
            length: None,
            color,
            text,
            rectangles,
            color_rgba: None,
        }
    }
}

/// an axis-aligned rectangle a highlight covers
///
/// One on a [`Page`](super::Page) is placed like its points, x from the page's center line and
/// y from its top, one in a block as its node's [`Anchor`] says, and one of a `.highlights` file as
/// [`Transform::highlight_rect`](super::Transform::highlight_rect) says.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Rectangle {
    /// the left edge
    pub x: f64,
    /// the top edge
    pub y: f64,
    /// the width
    pub width: f64,
    /// the height
    pub height: f64,
}

/// `0x07`, the page's typed text
#[derive(Debug, Clone, PartialEq)]
#[non_exhaustive]
pub struct RootText {
    /// the block's id
    pub block_id: CrdtId,
    /// the text as runs, each a string or a format code
    pub items: Vec<SequenceItem<TextRun>>,
    /// paragraph styles, keyed by the character that starts the paragraph
    pub styles: Vec<TextStyle>,
    /// the text box's left edge
    pub pos_x: f64,
    /// the text box's top edge
    pub pos_y: f64,
    /// the text box's width
    pub width: f32,
    /// the text box's width with the id of the write that set it, if written
    pub stamped_width: Option<LwwValue<f32>>,
}

impl RootText {
    /// block `block_id` of text `items` styled by `styles`, in a box at `pos_x`, `pos_y`
    /// `width` wide, with no stamped width
    #[must_use]
    pub const fn new(
        block_id: CrdtId,
        items: Vec<SequenceItem<TextRun>>,
        styles: Vec<TextStyle>,
        pos_x: f64,
        pos_y: f64,
        width: f32,
    ) -> Self {
        Self {
            block_id,
            items,
            styles,
            pos_x,
            pos_y,
            width,
            stamped_width: None,
        }
    }
}

/// the value of a text run, whose characters take consecutive ids from the item's id
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct TextRun {
    /// the text, empty for a format code
    pub text: WireString,
    /// an inline format code
    pub format: Option<u32>,
}

/// a paragraph style register
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct TextStyle {
    /// the character the paragraph starts after, or [`CrdtId::END`] for the first
    pub char_id: CrdtId,
    /// the style
    pub style: LwwValue<StyleValue>,
}

/// a paragraph style as stored
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct StyleValue {
    /// the byte before the style, normally `17`
    pub marker: u8,
    /// the style
    pub style: ParagraphStyle,
}

/// the style of a paragraph of typed text
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
#[non_exhaustive]
pub enum ParagraphStyle {
    /// the default
    Basic,
    /// plain text
    Plain,
    /// a heading
    Heading,
    /// bold
    Bold,
    /// a bullet point
    Bullet,
    /// a second-level bullet point
    Bullet2,
    /// an unticked checkbox
    Checkbox,
    /// a ticked checkbox
    CheckboxChecked,
    /// a code this crate does not know, which only a value made from a code gives
    Other(UnknownCode<u8>),
}

impl ParagraphStyle {
    /// the style for `code`
    #[must_use]
    pub const fn from_code(code: u8) -> Self {
        match code {
            0 => Self::Basic,
            1 => Self::Plain,
            2 => Self::Heading,
            3 => Self::Bold,
            4 => Self::Bullet,
            5 => Self::Bullet2,
            6 => Self::Checkbox,
            7 => Self::CheckboxChecked,
            other => Self::Other(UnknownCode(other)),
        }
    }

    /// the code stored in the file
    #[must_use]
    pub const fn code(self) -> u8 {
        match self {
            Self::Basic => 0,
            Self::Plain => 1,
            Self::Heading => 2,
            Self::Bold => 3,
            Self::Bullet => 4,
            Self::Bullet2 => 5,
            Self::Checkbox => 6,
            Self::CheckboxChecked => 7,
            Self::Other(other) => other.get(),
        }
    }
}

impl From<u8> for ParagraphStyle {
    fn from(code: u8) -> Self {
        Self::from_code(code)
    }
}

impl From<ParagraphStyle> for u8 {
    fn from(style: ParagraphStyle) -> Self {
        style.code()
    }
}

/// a row of a page's author table
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub struct AuthorId {
    /// the author's uuid as the page stores it, with its first three fields little-endian
    pub uuid: [u8; 16],
    /// the author number
    pub author: u16,
}

impl AuthorId {
    /// a row giving the install id `install` the author number `author`
    #[must_use]
    pub const fn new(install: crate::entities::InstallId, author: u16) -> Self {
        Self {
            uuid: uuid::Uuid::from_bytes(*install.as_bytes()).to_bytes_le(),
            author,
        }
    }

    /// the author's install id
    #[must_use]
    pub const fn install(&self) -> crate::entities::InstallId {
        crate::entities::InstallId::from_bytes(uuid::Uuid::from_bytes_le(self.uuid).into_bytes())
    }
}

/// `0x0a`, counts the tablet keeps about the page
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
#[non_exhaustive]
pub struct PageInfo {
    /// how many times the page has been loaded
    pub loads_count: u32,
    /// how many times the page has been merged
    pub merges_count: u32,
    /// the number of typed characters
    pub text_chars_count: u32,
    /// the number of typed lines
    pub text_lines_count: u32,
    /// the type-folio use count, if any
    pub type_folio_use_count: Option<u32>,
}

/// `0x0d`, the page's own registers
#[derive(Debug, Clone, Copy, PartialEq)]
#[non_exhaustive]
pub struct SceneInfo {
    /// the selected layer
    pub current_layer: LwwValue<CrdtId>,
    /// whether the template is shown, if set
    pub background_visible: Option<LwwValue<bool>>,
    /// whether the underlying document is shown, if set
    pub root_document_visible: Option<LwwValue<bool>>,
    /// the page size in device pixels as whole numbers, if written
    pub paper_size: Option<(u32, u32)>,
    /// a rectangle, if written, whose meaning is unconfirmed against the tablet
    pub unidentified_rectangle: Option<LwwValue<Rectangle>>,
    /// the page size in device pixels, if written
    pub paper_size_f64: Option<(f64, f64)>,
    /// the page size with the id of the write that set it, if written
    pub stamped_paper_size: Option<LwwValue<(f64, f64)>>,
    /// the byte of the typed text's width setting, if written
    pub text_width_setting: Option<LwwValue<u8>>,
}

impl SceneInfo {
    /// registers with `current_layer` selected and nothing else set
    #[must_use]
    pub const fn new(current_layer: LwwValue<CrdtId>) -> Self {
        Self {
            current_layer,
            background_visible: None,
            root_document_visible: None,
            paper_size: None,
            unidentified_rectangle: None,
            paper_size_f64: None,
            stamped_paper_size: None,
            text_width_setting: None,
        }
    }

    /// add the registers today's tablet writes after the whole-number size, where absent
    // stamped as a tablet stamps what it adds to an old page
    pub(crate) fn fill_as_tablet(&mut self) {
        self.unidentified_rectangle.get_or_insert(LwwValue {
            timestamp: CrdtId::END,
            value: Rectangle {
                x: 0.0,
                y: 0.0,
                width: 0.0,
                height: 0.0,
            },
        });
        if let Some(size) = self.size() {
            self.paper_size_f64.get_or_insert(size.value);
            self.stamped_paper_size.get_or_insert(size);
        }
    }

    /// the page size with the id of the write that set it, [`CrdtId::END`] for one written without
    #[must_use]
    pub fn size(&self) -> Option<LwwValue<(f64, f64)>> {
        let plain = self.paper_size_f64.or_else(|| {
            let (width, height) = self.paper_size?;
            Some((f64::from(width), f64::from(height)))
        });
        self.stamped_paper_size.or_else(|| {
            Some(LwwValue {
                timestamp: CrdtId::END,
                value: plain?,
            })
        })
    }
}

/// a size in whole device pixels
#[expect(
    clippy::cast_possible_truncation,
    clippy::cast_sign_loss,
    reason = "a page size, which the cast keeps within what a u32 holds"
)]
pub(crate) const fn whole_size((width, height): (f64, f64)) -> (u32, u32) {
    (width.round() as u32, height.round() as u32)
}

impl BlocksPage {
    /// read a version 6 page
    ///
    /// # Errors
    /// [`ReadError`] if `bytes` do not start with a version 6 header or hold more than
    /// [`MAX_BLOCKS`] blocks.
    pub fn read(bytes: &[u8]) -> Result<Self, ReadError> {
        Self::read_into(bytes, None, true)
    }

    /// read a version 6 page, with the range of `bytes` each block was read from
    /// a version 6 page and the range of `bytes` of each block, where `check_strokes` false
    /// takes each stroke that parses as writing back, as one this crate wrote does
    pub(crate) fn read_spans(
        bytes: &[u8],
        check_strokes: bool,
    ) -> Result<(Self, Vec<Range<usize>>), ReadError> {
        let mut spans = Vec::new();
        let page = Self::read_into(bytes, Some(&mut spans), check_strokes)?;
        Ok((page, spans))
    }

    /// read a version 6 page, adding the range of `bytes` of each block to `spans`
    fn read_into(
        bytes: &[u8],
        mut spans: Option<&mut Vec<Range<usize>>>,
        check_strokes: bool,
    ) -> Result<Self, ReadError> {
        let Some((header, mut rest)) = bytes.split_first_chunk::<HEADER_LENGTH>() else {
            return Err(ReadError::NotVersion6);
        };
        if !header.starts_with(V6_HEADER) {
            return Err(ReadError::NotVersion6);
        }
        let mut blocks = Vec::new();
        let mut scratch = Writer::default();
        while let Some((block_header, after)) = rest.split_first_chunk::<BLOCK_HEADER_LENGTH>() {
            // an empty block is 8 bytes of file and some 30 times that in memory
            if blocks.len() >= MAX_BLOCKS {
                return Err(ReadError::TooManyBlocks);
            }
            let start = bytes.len().saturating_sub(rest.len());
            let [
                length_0,
                length_1,
                length_2,
                length_3,
                reserved,
                min_version,
                current_version,
                block_type,
            ] = *block_header;
            let declared = u32::from_le_bytes([length_0, length_1, length_2, length_3]);
            let length = usize::try_from(declared).unwrap_or(usize::MAX);
            if let Some((data, remaining)) = after.split_at_checked(length) {
                rest = remaining;
                let (body, tail) = read_body(block_type, current_version, data)
                    .ok()
                    .filter(|(body, tail)| {
                        (!check_strokes && block_type == 0x05)
                            || writes_back(&mut scratch, body, tail, data)
                    })
                    .unwrap_or_else(|| {
                        (
                            BlockBody::Unparsed(Unparsed {
                                block_type,
                                data: data.to_vec(),
                                declared_length: None,
                            }),
                            Vec::new(),
                        )
                    });
                blocks.push(Block {
                    reserved,
                    min_version,
                    current_version,
                    body,
                    tail,
                });
            } else {
                blocks.push(Block {
                    reserved,
                    min_version,
                    current_version,
                    body: BlockBody::Unparsed(Unparsed {
                        block_type,
                        data: after.to_vec(),
                        declared_length: Some(declared),
                    }),
                    tail: Vec::new(),
                });
                rest = &[];
            }
            if let Some(spans) = spans.as_deref_mut() {
                spans.push(start..bytes.len().saturating_sub(rest.len()));
            }
        }
        Ok(Self {
            header: *header,
            blocks,
            trailing: rest.to_vec(),
        })
    }
}

/// read a block's body, returning it and the bytes after its last known field
pub(crate) fn read_body(block_type: u8, version: u8, data: &[u8]) -> Parse<(BlockBody, Vec<u8>)> {
    let mut reader = Reader::new(data);
    let body = match block_type {
        0x00 => BlockBody::MigrationInfo(MigrationInfo {
            migration_id: reader.tagged_id(1)?,
            is_device: reader.tagged_bool(2)?,
            unknown_flag: optional_bool(&mut reader, 3)?,
        }),
        0x01 => BlockBody::SceneTree(SceneTree {
            tree_id: reader.tagged_id(1)?,
            node_id: reader.tagged_id(2)?,
            is_update: reader.tagged_bool(3)?,
            parent_id: reader.subblock(4, |inner| inner.tagged_id(1))?,
        }),
        0x02 => BlockBody::TreeNode(read_tree_node(&mut reader)?),
        0x03 => BlockBody::Highlight(read_scene_item(&mut reader, 0x01, read_highlight)?),
        0x04 => BlockBody::Group(read_scene_item(&mut reader, 0x02, |inner| {
            inner.tagged_id(2)
        })?),
        0x05 => BlockBody::Stroke(read_scene_item(&mut reader, 0x03, |inner| {
            read_line(inner, version)
        })?),
        0x06 => BlockBody::Text(read_raw_scene_item(&mut reader)?),
        0x07 => BlockBody::RootText(read_root_text(&mut reader)?),
        0x08 => BlockBody::Tombstone(read_raw_scene_item(&mut reader)?),
        0x09 => BlockBody::AuthorIds(read_author_ids(&mut reader)?),
        0x0a => BlockBody::PageInfo(PageInfo {
            loads_count: reader.tagged_u32(1)?,
            merges_count: reader.tagged_u32(2)?,
            text_chars_count: reader.tagged_u32(3)?,
            text_lines_count: reader.tagged_u32(4)?,
            type_folio_use_count: optional_u32(&mut reader, 5)?,
        }),
        0x0d => BlockBody::SceneInfo(read_scene_info(&mut reader)?),
        _ => return Err(BlockError::UnknownBlockType),
    };
    Ok((body, reader.rest().to_vec()))
}

pub(crate) fn optional_u32(reader: &mut Reader<'_>, index: u64) -> Parse<Option<u32>> {
    if reader.has_tag(index, TAG_BYTE4) {
        reader.tagged_u32(index).map(Some)
    } else {
        Ok(None)
    }
}

fn optional_bool(reader: &mut Reader<'_>, index: u64) -> Parse<Option<bool>> {
    if reader.has_tag(index, TAG_BYTE1) {
        reader.tagged_bool(index).map(Some)
    } else {
        Ok(None)
    }
}

pub(crate) fn optional_id(reader: &mut Reader<'_>, index: u64) -> Parse<Option<CrdtId>> {
    if reader.has_tag(index, TAG_ID) {
        reader.tagged_id(index).map(Some)
    } else {
        Ok(None)
    }
}

fn read_lww<T>(
    reader: &mut Reader<'_>,
    index: u64,
    read: impl FnOnce(&mut Reader<'_>) -> Parse<T>,
) -> Parse<LwwValue<T>> {
    reader.subblock(index, |inner| {
        let timestamp = inner.tagged_id(1)?;
        let value = read(inner)?;
        Ok(LwwValue { timestamp, value })
    })
}

fn optional_lww<T>(
    reader: &mut Reader<'_>,
    index: u64,
    read: impl FnOnce(&mut Reader<'_>) -> Parse<T>,
) -> Parse<Option<LwwValue<T>>> {
    if reader.has_tag(index, TAG_LENGTH4) {
        read_lww(reader, index, read).map(Some)
    } else {
        Ok(None)
    }
}

/// read the body of a string
fn read_string_body(reader: &mut Reader<'_>) -> Parse<WireString> {
    let length = reader.length()?;
    let is_ascii = reader.u8()?;
    let text = str::from_utf8(reader.bytes(length)?).map_err(|_| BlockError::StringNotUtf8)?;
    Ok(WireString {
        text: text.to_owned(),
        is_ascii,
    })
}

fn read_string(reader: &mut Reader<'_>, index: u64) -> Parse<WireString> {
    reader.subblock(index, read_string_body)
}

fn read_tree_node(reader: &mut Reader<'_>) -> Parse<TreeNode> {
    let node_id = reader.tagged_id(1)?;
    let label = read_lww(reader, 2, |inner| read_string(inner, 2))?;
    let visible = read_lww(reader, 3, |inner| inner.tagged_bool(2))?;
    let anchor = if reader.has_tag(7, TAG_LENGTH4) {
        Some(Anchor {
            id: read_lww(reader, 7, |inner| inner.tagged_id(2))?,
            kind: read_lww(reader, 8, |inner| inner.tagged_u8(2))?,
            threshold: read_lww(reader, 9, |inner| inner.tagged_f32(2))?,
            origin_x: read_lww(reader, 10, |inner| inner.tagged_f32(2))?,
        })
    } else {
        None
    };
    Ok(TreeNode {
        node_id,
        label,
        visible,
        anchor,
    })
}

/// read an item block with a value of `item_type` read by `read_value`
pub(in crate::files::page) fn read_scene_item<'data, V>(
    reader: &mut Reader<'data>,
    item_type: u8,
    read_value: impl FnOnce(&mut Reader<'data>) -> Parse<V>,
) -> Parse<SceneItem<V>> {
    let parent_id = reader.tagged_id(1)?;
    let item_id = reader.tagged_id(2)?;
    let left_id = reader.tagged_id(3)?;
    let right_id = reader.tagged_id(4)?;
    let deleted_length = reader.tagged_u32(5)?;
    let value = if reader.has_tag(6, TAG_LENGTH4) {
        Some(reader.subblock(6, |inner| {
            let found = inner.u8()?;
            if found == item_type {
                read_value(inner)
            } else {
                Err(BlockError::ItemType)
            }
        })?)
    } else {
        None
    };
    Ok(SceneItem {
        parent_id,
        item: SequenceItem {
            item_id,
            left_id,
            right_id,
            deleted_length,
            value,
        },
    })
}

/// read an item block, keeping its value as bytes
fn read_raw_scene_item(reader: &mut Reader<'_>) -> Parse<SceneItem<UnparsedItem>> {
    let parent_id = reader.tagged_id(1)?;
    let item_id = reader.tagged_id(2)?;
    let left_id = reader.tagged_id(3)?;
    let right_id = reader.tagged_id(4)?;
    let deleted_length = reader.tagged_u32(5)?;
    let value = if reader.has_tag(6, TAG_LENGTH4) {
        Some(reader.subblock(6, |inner| {
            Ok(UnparsedItem {
                item_type: inner.u8()?,
                data: inner.rest().to_vec(),
            })
        })?)
    } else {
        None
    };
    Ok(SceneItem {
        parent_id,
        item: SequenceItem {
            item_id,
            left_id,
            right_id,
            deleted_length,
            value,
        },
    })
}

/// the bytes in a version 1 point
const FLOAT_POINT_LENGTH: usize = 24;
/// the bytes in a version 2 point
const PACKED_POINT_LENGTH: usize = 14;

fn read_line(reader: &mut Reader<'_>, version: u8) -> Parse<Stroke> {
    let pen = Pen::from_code(reader.tagged_u32(1)?);
    let color = Color::from_code(reader.tagged_u32(2)?);
    let thickness_scale = reader.tagged_f64(3)?;
    let starting_length = reader.tagged_f32(4)?;
    let points = reader.subblock(5, |inner| {
        if version == 1 {
            let count = inner.remaining() / FLOAT_POINT_LENGTH;
            let mut points = Vec::with_capacity(count);
            for _ in 0..count {
                points.push(read_float_point(inner)?);
            }
            Ok(Points::Float(points))
        } else {
            let count = inner.remaining() / PACKED_POINT_LENGTH;
            let mut points = Vec::with_capacity(count);
            for _ in 0..count {
                points.push(PackedPoint {
                    x: inner.f32()?,
                    y: inner.f32()?,
                    speed: inner.u16()?,
                    width: inner.u16()?,
                    direction: inner.u8()?,
                    pressure: inner.u8()?,
                });
            }
            Ok(Points::Packed(points))
        }
    })?;
    Ok(Stroke {
        pen,
        color,
        thickness_scale,
        starting_length,
        points,
        timestamp_id: optional_id(reader, 6)?,
        move_id: optional_id(reader, 7)?,
        color_rgba: optional_u32(reader, 8)?,
    })
}

pub(crate) fn read_float_point(reader: &mut Reader<'_>) -> Parse<FloatPoint> {
    Ok(FloatPoint {
        x: reader.f32()?,
        y: reader.f32()?,
        speed: reader.f32()?,
        direction: reader.f32()?,
        width: reader.f32()?,
        pressure: reader.f32()?,
    })
}

fn read_highlight(reader: &mut Reader<'_>) -> Parse<WireHighlight> {
    let start = optional_u32(reader, 2)?;
    let length = optional_u32(reader, 3)?;
    let color = Color::from_code(reader.tagged_u32(4)?);
    let text = read_string(reader, 5)?;
    let rectangles = reader.subblock(6, |inner| {
        let count = inner.varuint()?;
        let mut rectangles = Vec::new();
        for _ in 0..count {
            rectangles.push(Rectangle {
                x: inner.f64()?,
                y: inner.f64()?,
                width: inner.f64()?,
                height: inner.f64()?,
            });
        }
        Ok(rectangles)
    })?;
    Ok(WireHighlight {
        start,
        length,
        color,
        text,
        rectangles,
        color_rgba: optional_u32(reader, 10)?,
    })
}

fn read_root_text(reader: &mut Reader<'_>) -> Parse<RootText> {
    let block_id = reader.tagged_id(1)?;
    let (items, styles) = reader.subblock(2, |text| {
        let items = text.subblock(1, |outer| {
            outer.subblock(1, |inner| {
                let count = inner.varuint()?;
                let mut items = Vec::new();
                for _ in 0..count {
                    items.push(inner.subblock(0, read_text_item)?);
                }
                Ok(items)
            })
        })?;
        let styles = text.subblock(2, |outer| {
            outer.subblock(1, |inner| {
                let count = inner.varuint()?;
                let mut styles = Vec::new();
                for _ in 0..count {
                    let char_id = inner.id()?;
                    let timestamp = inner.tagged_id(1)?;
                    let value = inner.subblock(2, |style| {
                        Ok(StyleValue {
                            marker: style.u8()?,
                            style: ParagraphStyle::from_code(style.u8()?),
                        })
                    })?;
                    styles.push(TextStyle {
                        char_id,
                        style: LwwValue { timestamp, value },
                    });
                }
                Ok(styles)
            })
        })?;
        Ok((items, styles))
    })?;
    let (pos_x, pos_y) = reader.subblock(3, |inner| Ok((inner.f64()?, inner.f64()?)))?;
    let width = reader.tagged_f32(4)?;
    let stamped_width = if reader.has_tag(5, TAG_LENGTH4) {
        Some(reader.subblock(5, |outer| read_lww(outer, 1, |inner| inner.tagged_f32(2)))?)
    } else {
        None
    };
    Ok(RootText {
        block_id,
        items,
        styles,
        pos_x,
        pos_y,
        width,
        stamped_width,
    })
}

fn read_text_item(reader: &mut Reader<'_>) -> Parse<SequenceItem<TextRun>> {
    let item_id = reader.tagged_id(2)?;
    let left_id = reader.tagged_id(3)?;
    let right_id = reader.tagged_id(4)?;
    let deleted_length = reader.tagged_u32(5)?;
    let value = if reader.has_tag(6, TAG_LENGTH4) {
        Some(reader.subblock(6, |inner| {
            let text = read_string_body(inner)?;
            let format = optional_u32(inner, 2)?;
            Ok(TextRun { text, format })
        })?)
    } else {
        None
    };
    Ok(SequenceItem {
        item_id,
        left_id,
        right_id,
        deleted_length,
        value,
    })
}

fn read_author_ids(reader: &mut Reader<'_>) -> Parse<Vec<AuthorId>> {
    let count = reader.varuint()?;
    let mut authors = Vec::new();
    for _ in 0..count {
        authors.push(reader.subblock(0, |inner| {
            let length = inner.length()?;
            let uuid = inner
                .bytes(length)?
                .try_into()
                .map_err(|_| BlockError::AuthorUuidLength)?;
            let author = inner.u16()?;
            Ok(AuthorId { uuid, author })
        })?);
    }
    Ok(authors)
}

fn read_scene_info(reader: &mut Reader<'_>) -> Parse<SceneInfo> {
    let current_layer = read_lww(reader, 1, |inner| inner.tagged_id(2))?;
    let background_visible = optional_lww(reader, 2, |inner| inner.tagged_bool(2))?;
    let root_document_visible = optional_lww(reader, 3, |inner| inner.tagged_bool(2))?;
    let paper_size = if reader.has_tag(5, TAG_LENGTH4) {
        Some(reader.subblock(5, |inner| Ok((inner.u32()?, inner.u32()?)))?)
    } else {
        None
    };
    let unidentified_rectangle = optional_lww(reader, 6, |inner| {
        inner.subblock(2, |rectangle| {
            Ok(Rectangle {
                x: rectangle.f64()?,
                y: rectangle.f64()?,
                width: rectangle.f64()?,
                height: rectangle.f64()?,
            })
        })
    })?;
    let paper_size_f64 = if reader.has_tag(7, TAG_LENGTH4) {
        Some(reader.subblock(7, |inner| Ok((inner.f64()?, inner.f64()?)))?)
    } else {
        None
    };
    let stamped_paper_size = optional_lww(reader, 8, |inner| {
        inner.subblock(2, |size| Ok((size.f64()?, size.f64()?)))
    })?;
    let text_width_setting = optional_lww(reader, 9, |inner| inner.subblock(2, Reader::u8))?;
    Ok(SceneInfo {
        current_layer,
        background_visible,
        root_document_visible,
        paper_size,
        unidentified_rectangle,
        paper_size_f64,
        stamped_paper_size,
        text_width_setting,
    })
}
