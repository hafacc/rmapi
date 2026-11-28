//! the blocks of a version 6 page, what they resolve to, and version 3 and 5 pages, as plain
//! JavaScript objects
//!
//! Each core type has a mirror here that serde moves across the boundary: an id's counter is
//! a `bigint`, bytes are a `Uint8Array`, a code is its number, and an enum is an object with
//! a `type` and a `value`.

use crate::convert::{JsError, named, type_error, with_field, with_reason};
use rmapi::files::page::blocks::{
    Anchor, AuthorId, Block, BlockBody, BlocksPage, CrdtId, FloatPoint, HEADER_LENGTH, LwwValue,
    MigrationInfo, NodeItem, PackedPoint, PageInfo, Paragraph, Points, RootText, Scene, SceneInfo,
    SceneItem, SceneNode, SceneText, SceneTree, Sequence, SequenceItem, Stroke, StyleValue,
    TextRun, TextStyle, TreeNode, Unparsed, UnparsedItem, WireHighlight, WireString,
};
use rmapi::files::page::{
    AuthorError, Color, InstallId, LegacyLayer, LegacyPage, LegacyStroke, LegacyVersion,
    MAX_BLOCKS, MAX_NESTING, MAX_TEXT_CHARS, MergePart, ParagraphStyle, Pen, Rectangle,
    ResolveError,
};
use serde::de::DeserializeOwned;
use serde::{Deserialize, Serialize};
use std::convert::identity as same;
use wasm_bindgen::prelude::*;

mod bytes;

/// a value as a plain object, with every `u64` a `bigint` and bytes a `Uint8Array`
pub(crate) fn plain<T: Serialize + ?Sized>(value: &T) -> Result<JsValue, JsValue> {
    value
        .serialize(
            &serde_wasm_bindgen::Serializer::new().serialize_large_number_types_as_bigints(true),
        )
        .map_err(|error| named("TypeError", &error))
}

/// a plain object read as `T`
fn unplain<T: DeserializeOwned>(value: JsValue) -> Result<T, JsValue> {
    serde_wasm_bindgen::from_value(value).map_err(|error| named("TypeError", &error))
}

/// a [`CrdtId`]
#[derive(Serialize, Deserialize, Clone, Copy)]
pub(crate) struct Id {
    author: u8,
    counter: u64,
}

impl From<CrdtId> for Id {
    fn from(id: CrdtId) -> Self {
        Self {
            author: id.author,
            counter: id.counter,
        }
    }
}

impl From<Id> for CrdtId {
    fn from(id: Id) -> Self {
        Self::new(id.author, id.counter)
    }
}

/// a [`LwwValue`]
#[derive(Serialize, Deserialize)]
struct Lww<T> {
    timestamp: Id,
    value: T,
}

impl<T> Lww<T> {
    fn of<C>(value: LwwValue<C>, convert: impl FnOnce(C) -> T) -> Self {
        Self {
            timestamp: value.timestamp.into(),
            value: convert(value.value),
        }
    }

    fn core<C>(self, convert: impl FnOnce(T) -> C) -> LwwValue<C> {
        LwwValue {
            timestamp: self.timestamp.into(),
            value: convert(self.value),
        }
    }
}

/// a [`WireString`]
#[derive(Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
struct Wire {
    text: String,
    is_ascii: u8,
}

impl From<WireString> for Wire {
    fn from(string: WireString) -> Self {
        Self {
            text: string.text,
            is_ascii: string.is_ascii,
        }
    }
}

impl From<Wire> for WireString {
    fn from(string: Wire) -> Self {
        let mut made = Self::new(string.text);
        made.is_ascii = string.is_ascii;
        made
    }
}

/// a [`Rectangle`]
#[derive(Serialize, Deserialize, Clone, Copy)]
struct Rect {
    x: f64,
    y: f64,
    width: f64,
    height: f64,
}

impl From<Rectangle> for Rect {
    fn from(rectangle: Rectangle) -> Self {
        let Rectangle {
            x,
            y,
            width,
            height,
        } = rectangle;
        Self {
            x,
            y,
            width,
            height,
        }
    }
}

impl From<Rect> for Rectangle {
    fn from(rectangle: Rect) -> Self {
        let Rect {
            x,
            y,
            width,
            height,
        } = rectangle;
        Self {
            x,
            y,
            width,
            height,
        }
    }
}

/// a [`Block`]
#[derive(Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
struct JsBlock {
    reserved: u8,
    min_version: u8,
    current_version: u8,
    body: Body,
    #[serde(with = "bytes")]
    tail: Vec<u8>,
}

/// a [`BlockBody`]
#[derive(Serialize, Deserialize)]
#[serde(tag = "type", content = "value", rename_all = "camelCase")]
enum Body {
    MigrationInfo(Migration),
    SceneTree(Tree),
    TreeNode(Node),
    Highlight(Item<Marked>),
    Group(Item<Id>),
    Stroke(Item<Line>),
    Text(Item<Raw>),
    RootText(Typed),
    Tombstone(Item<Raw>),
    AuthorIds(Vec<Author>),
    PageInfo(Info),
    SceneInfo(Registers),
    Unparsed(Kept),
}

/// a [`MigrationInfo`]
#[derive(Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
#[expect(clippy::struct_field_names, reason = "named as the core's fields")]
struct Migration {
    migration_id: Id,
    is_device: bool,
    unknown_flag: Option<bool>,
}

/// a [`SceneTree`]
#[derive(Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
#[expect(clippy::struct_field_names, reason = "named as the core's fields")]
struct Tree {
    tree_id: Id,
    node_id: Id,
    is_update: bool,
    parent_id: Id,
}

/// a [`TreeNode`]
#[derive(Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
#[expect(clippy::struct_field_names, reason = "named as the core's fields")]
struct Node {
    node_id: Id,
    label: Lww<Wire>,
    visible: Lww<bool>,
    anchor: Option<Anchored>,
}

/// an [`Anchor`]
#[derive(Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
struct Anchored {
    id: Lww<Id>,
    kind: Lww<u8>,
    threshold: Lww<f32>,
    origin_x: Lww<f32>,
}

/// a [`SceneItem`]
#[derive(Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
struct Item<V> {
    parent_id: Id,
    item: Element<V>,
}

/// a [`SequenceItem`]
#[derive(Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
struct Element<V> {
    item_id: Id,
    left_id: Id,
    right_id: Id,
    deleted_length: u32,
    value: Option<V>,
}

impl<V> Element<V> {
    fn of<C>(item: SequenceItem<C>, convert: impl FnOnce(C) -> V) -> Self {
        Self {
            item_id: item.item_id.into(),
            left_id: item.left_id.into(),
            right_id: item.right_id.into(),
            deleted_length: item.deleted_length,
            value: item.value.map(convert),
        }
    }

    fn core<C>(self, convert: impl FnOnce(V) -> C) -> SequenceItem<C> {
        SequenceItem {
            item_id: self.item_id.into(),
            left_id: self.left_id.into(),
            right_id: self.right_id.into(),
            deleted_length: self.deleted_length,
            value: self.value.map(convert),
        }
    }
}

impl<V> Item<V> {
    fn of<C>(item: SceneItem<C>, convert: impl FnOnce(C) -> V) -> Self {
        Self {
            parent_id: item.parent_id.into(),
            item: Element::of(item.item, convert),
        }
    }

    fn core<C>(self, convert: impl FnOnce(V) -> C) -> SceneItem<C> {
        SceneItem {
            parent_id: self.parent_id.into(),
            item: self.item.core(convert),
        }
    }
}

/// an [`UnparsedItem`]
#[derive(Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
struct Raw {
    item_type: u8,
    #[serde(with = "bytes")]
    data: Vec<u8>,
}

impl From<UnparsedItem> for Raw {
    fn from(item: UnparsedItem) -> Self {
        Self {
            item_type: item.item_type,
            data: item.data,
        }
    }
}

impl From<Raw> for UnparsedItem {
    fn from(item: Raw) -> Self {
        Self {
            item_type: item.item_type,
            data: item.data,
        }
    }
}

/// a [`WireHighlight`]
#[derive(Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
struct Marked {
    start: Option<u32>,
    length: Option<u32>,
    color: u32,
    text: Wire,
    rectangles: Vec<Rect>,
    color_rgba: Option<u32>,
}

impl From<WireHighlight> for Marked {
    fn from(highlight: WireHighlight) -> Self {
        Self {
            start: highlight.start,
            length: highlight.length,
            color: highlight.color.code(),
            text: highlight.text.into(),
            rectangles: highlight.rectangles.into_iter().map(Rect::from).collect(),
            color_rgba: highlight.color_rgba,
        }
    }
}

impl From<Marked> for WireHighlight {
    fn from(highlight: Marked) -> Self {
        let mut made = Self::new(
            Color::from_code(highlight.color),
            highlight.text.into(),
            highlight
                .rectangles
                .into_iter()
                .map(Rectangle::from)
                .collect(),
        );
        made.start = highlight.start;
        made.length = highlight.length;
        made.color_rgba = highlight.color_rgba;
        made
    }
}

/// a [`Stroke`]
#[derive(Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
struct Line {
    pen: u32,
    color: u32,
    thickness_scale: f64,
    starting_length: f32,
    points: Samples,
    timestamp_id: Option<Id>,
    move_id: Option<Id>,
    color_rgba: Option<u32>,
}

impl From<&Stroke> for Line {
    fn from(stroke: &Stroke) -> Self {
        Self {
            pen: stroke.pen.code(),
            color: stroke.color.code(),
            thickness_scale: stroke.thickness_scale,
            starting_length: stroke.starting_length,
            points: Samples::from(&stroke.points),
            timestamp_id: stroke.timestamp_id.map(Id::from),
            move_id: stroke.move_id.map(Id::from),
            color_rgba: stroke.color_rgba,
        }
    }
}

impl From<Line> for Stroke {
    fn from(stroke: Line) -> Self {
        let mut made = Self::new(
            Pen::from_code(stroke.pen),
            Color::from_code(stroke.color),
            stroke.points.into(),
        );
        made.thickness_scale = stroke.thickness_scale;
        made.starting_length = stroke.starting_length;
        made.timestamp_id = stroke.timestamp_id.map(CrdtId::from);
        made.move_id = stroke.move_id.map(CrdtId::from);
        made.color_rgba = stroke.color_rgba;
        made
    }
}

/// a stroke's [`Points`]
#[derive(Serialize, Deserialize)]
#[serde(tag = "type", content = "value", rename_all = "camelCase")]
enum Samples {
    Float(Vec<Float>),
    Packed(Vec<Packed>),
}

impl From<&Points> for Samples {
    fn from(points: &Points) -> Self {
        match points {
            Points::Packed(points) => Self::Packed(points.iter().map(Packed::from).collect()),
            Points::Float(points) => Self::Float(points.iter().map(Float::from).collect()),
            // a newer core's encoding, which this binding reads as positions
            _ => Self::Float(
                points
                    .xy()
                    .map(|(x, y)| Float {
                        x,
                        y,
                        speed: 0.0,
                        direction: 0.0,
                        width: 0.0,
                        pressure: 0.0,
                    })
                    .collect(),
            ),
        }
    }
}

impl From<Samples> for Points {
    fn from(points: Samples) -> Self {
        match points {
            Samples::Float(points) => {
                Self::Float(points.into_iter().map(FloatPoint::from).collect())
            }
            Samples::Packed(points) => {
                Self::Packed(points.into_iter().map(PackedPoint::from).collect())
            }
        }
    }
}

/// a [`FloatPoint`]
#[derive(Serialize, Deserialize, Clone, Copy)]
struct Float {
    x: f32,
    y: f32,
    speed: f32,
    direction: f32,
    width: f32,
    pressure: f32,
}

impl From<&FloatPoint> for Float {
    fn from(point: &FloatPoint) -> Self {
        Self {
            x: point.x,
            y: point.y,
            speed: point.speed,
            direction: point.direction,
            width: point.width,
            pressure: point.pressure,
        }
    }
}

impl From<Float> for FloatPoint {
    fn from(point: Float) -> Self {
        Self {
            x: point.x,
            y: point.y,
            speed: point.speed,
            direction: point.direction,
            width: point.width,
            pressure: point.pressure,
        }
    }
}

/// a [`PackedPoint`]
#[derive(Serialize, Deserialize, Clone, Copy)]
struct Packed {
    x: f32,
    y: f32,
    speed: u16,
    width: u16,
    direction: u8,
    pressure: u8,
}

impl From<&PackedPoint> for Packed {
    fn from(point: &PackedPoint) -> Self {
        Self {
            x: point.x,
            y: point.y,
            speed: point.speed,
            width: point.width,
            direction: point.direction,
            pressure: point.pressure,
        }
    }
}

impl From<Packed> for PackedPoint {
    fn from(point: Packed) -> Self {
        Self {
            x: point.x,
            y: point.y,
            speed: point.speed,
            width: point.width,
            direction: point.direction,
            pressure: point.pressure,
        }
    }
}

/// a [`RootText`]
#[derive(Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
struct Typed {
    block_id: Id,
    items: Vec<Element<Run>>,
    styles: Vec<Style>,
    pos_x: f64,
    pos_y: f64,
    width: f32,
    stamped_width: Option<Lww<f32>>,
}

/// a [`TextRun`]
#[derive(Serialize, Deserialize)]
struct Run {
    text: Wire,
    format: Option<u32>,
}

/// a [`TextStyle`]
#[derive(Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
struct Style {
    char_id: Id,
    style: Lww<StyleCode>,
}

/// a [`StyleValue`]
#[derive(Serialize, Deserialize)]
struct StyleCode {
    marker: u8,
    style: u8,
}

/// an [`AuthorId`]
#[derive(Serialize, Deserialize)]
struct Author {
    #[serde(with = "bytes")]
    uuid: Vec<u8>,
    author: u16,
}

impl From<AuthorId> for Author {
    fn from(author: AuthorId) -> Self {
        Self {
            uuid: author.uuid.to_vec(),
            author: author.author,
        }
    }
}

impl TryFrom<Author> for AuthorId {
    type Error = JsValue;

    fn try_from(author: Author) -> Result<Self, JsValue> {
        Ok(Self {
            uuid: sixteen(&author.uuid)?,
            author: author.author,
        })
    }
}

/// sixteen bytes of a uuid
fn sixteen(bytes: &[u8]) -> Result<[u8; 16], JsValue> {
    <[u8; 16]>::try_from(bytes).map_err(|_| type_error("an author's uuid is sixteen bytes"))
}

/// a [`PageInfo`]
#[derive(Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
#[expect(clippy::struct_field_names, reason = "named as the core's fields")]
struct Info {
    loads_count: u32,
    merges_count: u32,
    text_chars_count: u32,
    text_lines_count: u32,
    type_folio_use_count: Option<u32>,
}

/// a [`SceneInfo`]
#[derive(Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
struct Registers {
    current_layer: Lww<Id>,
    background_visible: Option<Lww<bool>>,
    root_document_visible: Option<Lww<bool>>,
    paper_size: Option<(u32, u32)>,
    unidentified_rectangle: Option<Lww<Rect>>,
    paper_size_f64: Option<(f64, f64)>,
    stamped_paper_size: Option<Lww<(f64, f64)>>,
    text_width_setting: Option<Lww<u8>>,
}

/// an [`Unparsed`] block
#[derive(Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
struct Kept {
    block_type: u8,
    #[serde(with = "bytes")]
    data: Vec<u8>,
    declared_length: Option<u32>,
}

impl From<Block> for JsBlock {
    #[expect(clippy::too_many_lines, reason = "one arm for each type of block")]
    fn from(block: Block) -> Self {
        let body = match block.body {
            BlockBody::MigrationInfo(info) => Body::MigrationInfo(Migration {
                migration_id: info.migration_id.into(),
                is_device: info.is_device,
                unknown_flag: info.unknown_flag,
            }),
            BlockBody::SceneTree(tree) => Body::SceneTree(Tree {
                tree_id: tree.tree_id.into(),
                node_id: tree.node_id.into(),
                is_update: tree.is_update,
                parent_id: tree.parent_id.into(),
            }),
            BlockBody::TreeNode(node) => Body::TreeNode(Node {
                node_id: node.node_id.into(),
                label: Lww::of(node.label, Wire::from),
                visible: Lww::of(node.visible, same),
                anchor: node.anchor.map(|anchor| Anchored {
                    id: Lww::of(anchor.id, Id::from),
                    kind: Lww::of(anchor.kind, same),
                    threshold: Lww::of(anchor.threshold, same),
                    origin_x: Lww::of(anchor.origin_x, same),
                }),
            }),
            BlockBody::Highlight(item) => Body::Highlight(Item::of(item, Marked::from)),
            BlockBody::Group(item) => Body::Group(Item::of(item, Id::from)),
            BlockBody::Stroke(item) => Body::Stroke(Item::of(item, |stroke| Line::from(&stroke))),
            BlockBody::Text(item) => Body::Text(Item::of(item, Raw::from)),
            BlockBody::RootText(text) => Body::RootText(Typed {
                block_id: text.block_id.into(),
                items: text
                    .items
                    .into_iter()
                    .map(|item| {
                        Element::of(item, |run| Run {
                            text: run.text.into(),
                            format: run.format,
                        })
                    })
                    .collect(),
                styles: text
                    .styles
                    .into_iter()
                    .map(|style| Style {
                        char_id: style.char_id.into(),
                        style: Lww::of(style.style, |value| StyleCode {
                            marker: value.marker,
                            style: value.style.code(),
                        }),
                    })
                    .collect(),
                pos_x: text.pos_x,
                pos_y: text.pos_y,
                width: text.width,
                stamped_width: text.stamped_width.map(|width| Lww::of(width, same)),
            }),
            BlockBody::Tombstone(item) => Body::Tombstone(Item::of(item, Raw::from)),
            BlockBody::AuthorIds(authors) => {
                Body::AuthorIds(authors.into_iter().map(Author::from).collect())
            }
            BlockBody::PageInfo(info) => Body::PageInfo(Info {
                loads_count: info.loads_count,
                merges_count: info.merges_count,
                text_chars_count: info.text_chars_count,
                text_lines_count: info.text_lines_count,
                type_folio_use_count: info.type_folio_use_count,
            }),
            BlockBody::SceneInfo(info) => Body::SceneInfo(Registers {
                current_layer: Lww::of(info.current_layer, Id::from),
                background_visible: info.background_visible.map(|value| Lww::of(value, same)),
                root_document_visible: info.root_document_visible.map(|value| Lww::of(value, same)),
                paper_size: info.paper_size,
                unidentified_rectangle: info
                    .unidentified_rectangle
                    .map(|value| Lww::of(value, Rect::from)),
                paper_size_f64: info.paper_size_f64,
                stamped_paper_size: info.stamped_paper_size.map(|value| Lww::of(value, same)),
                text_width_setting: info.text_width_setting.map(|value| Lww::of(value, same)),
            }),
            BlockBody::Unparsed(unparsed) => Body::Unparsed(Kept {
                block_type: unparsed.block_type,
                data: unparsed.data,
                declared_length: unparsed.declared_length,
            }),
            // a block a newer core reads, kept as the bytes it writes
            other => {
                let block_type = other.block_type();
                let written = BlocksPage::new(vec![Block {
                    body: other,
                    tail: Vec::new(),
                    ..block
                }])
                .to_bytes();
                let skip = HEADER_LENGTH + 8;
                return Self {
                    reserved: block.reserved,
                    min_version: block.min_version,
                    current_version: block.current_version,
                    body: Body::Unparsed(Kept {
                        block_type,
                        data: written.get(skip..).unwrap_or_default().to_vec(),
                        declared_length: None,
                    }),
                    tail: block.tail,
                };
            }
        };
        Self {
            reserved: block.reserved,
            min_version: block.min_version,
            current_version: block.current_version,
            body,
            tail: block.tail,
        }
    }
}

impl TryFrom<JsBlock> for Block {
    type Error = JsValue;

    #[expect(clippy::too_many_lines, reason = "one arm for each type of block")]
    fn try_from(block: JsBlock) -> Result<Self, JsValue> {
        let body = match block.body {
            Body::MigrationInfo(info) => {
                let mut made = MigrationInfo::new(info.migration_id.into(), info.is_device);
                made.unknown_flag = info.unknown_flag;
                BlockBody::MigrationInfo(made)
            }
            Body::SceneTree(tree) => BlockBody::SceneTree(SceneTree::new(
                tree.tree_id.into(),
                tree.node_id.into(),
                tree.is_update,
                tree.parent_id.into(),
            )),
            Body::TreeNode(node) => {
                let mut made = TreeNode::new(
                    node.node_id.into(),
                    node.label.core(WireString::from),
                    node.visible.core(same),
                );
                made.anchor = node.anchor.map(|anchor| {
                    Anchor::new(
                        anchor.id.core(CrdtId::from),
                        anchor.kind.core(same),
                        anchor.threshold.core(same),
                        anchor.origin_x.core(same),
                    )
                });
                BlockBody::TreeNode(made)
            }
            Body::Highlight(item) => BlockBody::Highlight(item.core(WireHighlight::from)),
            Body::Group(item) => BlockBody::Group(item.core(CrdtId::from)),
            Body::Stroke(item) => BlockBody::Stroke(item.core(Stroke::from)),
            Body::Text(item) => BlockBody::Text(item.core(UnparsedItem::from)),
            Body::RootText(text) => {
                let items = text
                    .items
                    .into_iter()
                    .map(|item| {
                        item.core(|run| TextRun {
                            text: run.text.into(),
                            format: run.format,
                        })
                    })
                    .collect();
                let styles = text
                    .styles
                    .into_iter()
                    .map(|style| TextStyle {
                        char_id: style.char_id.into(),
                        style: style.style.core(|value| StyleValue {
                            marker: value.marker,
                            style: ParagraphStyle::from_code(value.style),
                        }),
                    })
                    .collect();
                let mut made = RootText::new(
                    text.block_id.into(),
                    items,
                    styles,
                    text.pos_x,
                    text.pos_y,
                    text.width,
                );
                made.stamped_width = text.stamped_width.map(|width| width.core(same));
                BlockBody::RootText(made)
            }
            Body::Tombstone(item) => BlockBody::Tombstone(item.core(UnparsedItem::from)),
            Body::AuthorIds(authors) => BlockBody::AuthorIds(
                authors
                    .into_iter()
                    .map(AuthorId::try_from)
                    .collect::<Result<_, _>>()?,
            ),
            Body::PageInfo(info) => {
                let mut made = PageInfo::default();
                made.loads_count = info.loads_count;
                made.merges_count = info.merges_count;
                made.text_chars_count = info.text_chars_count;
                made.text_lines_count = info.text_lines_count;
                made.type_folio_use_count = info.type_folio_use_count;
                BlockBody::PageInfo(made)
            }
            Body::SceneInfo(info) => {
                let mut made = SceneInfo::new(info.current_layer.core(CrdtId::from));
                made.background_visible = info.background_visible.map(|value| value.core(same));
                made.root_document_visible =
                    info.root_document_visible.map(|value| value.core(same));
                made.paper_size = info.paper_size;
                made.unidentified_rectangle = info
                    .unidentified_rectangle
                    .map(|value| value.core(Rectangle::from));
                made.paper_size_f64 = info.paper_size_f64;
                made.stamped_paper_size = info.stamped_paper_size.map(|value| value.core(same));
                made.text_width_setting = info.text_width_setting.map(|value| value.core(same));
                BlockBody::SceneInfo(made)
            }
            Body::Unparsed(kept) => BlockBody::Unparsed(Unparsed {
                block_type: kept.block_type,
                data: kept.data,
                declared_length: kept.declared_length,
            }),
        };
        Ok(Self {
            reserved: block.reserved,
            min_version: block.min_version,
            current_version: block.current_version,
            body,
            tail: block.tail,
        })
    }
}

/// a [`BlocksPage`] as its header, blocks and trailing bytes
#[derive(Serialize)]
struct Held {
    #[serde(with = "bytes")]
    header: Vec<u8>,
    blocks: Vec<JsBlock>,
    #[serde(with = "bytes")]
    trailing: Vec<u8>,
}

/// `page` as a plain object of its header, blocks and trailing bytes
pub(crate) fn held(page: BlocksPage) -> Result<JsValue, JsValue> {
    let header = page.header().to_vec();
    let trailing = page.trailing().to_vec();
    plain(&Held {
        header,
        blocks: page.blocks.into_iter().map(JsBlock::from).collect(),
        trailing,
    })
}

/// blocks read from JavaScript
fn core_blocks(blocks: JsValue) -> Result<Vec<Block>, JsValue> {
    unplain::<Vec<JsBlock>>(blocks)?
        .into_iter()
        .map(Block::try_from)
        .collect()
}

/// read a version 6 page as its header, blocks and trailing bytes
///
/// # Errors
/// A `ReadError` if the bytes are not a version 6 page.
#[wasm_bindgen(js_name = blocksRead)]
pub fn blocks_read(bytes: &[u8]) -> Result<JsValue, JsValue> {
    held(BlocksPage::read(bytes).map_err(|error| error.to_js())?)
}

/// the header a page made of blocks starts with
#[wasm_bindgen(js_name = blocksHeader)]
#[must_use]
pub fn blocks_header() -> Vec<u8> {
    BlocksPage::new(Vec::new()).header().to_vec()
}

/// a version 6 page of `header`, then `blocks`, then `trailing`
///
/// # Errors
/// A `ReadError` if `header` is not a version 6 header, and a `TypeError` for a block that is
/// not one.
#[wasm_bindgen(js_name = blocksWrite)]
pub fn blocks_write(header: &[u8], blocks: JsValue, trailing: &[u8]) -> Result<Vec<u8>, JsValue> {
    if header.len() != HEADER_LENGTH {
        return Err(type_error("a header is the 43 bytes a page starts with"));
    }
    let mut page = BlocksPage::read(header).map_err(|error| error.to_js())?;
    page.blocks = core_blocks(blocks)?;
    let mut bytes = page.to_bytes();
    bytes.extend_from_slice(trailing);
    Ok(bytes)
}

/// what `blocks` show
///
/// # Errors
/// A `ResolveError` if the items' neighbors do not give one order, and a `TypeError` for a
/// block that is not one.
#[wasm_bindgen(js_name = blocksResolve)]
pub fn blocks_resolve(blocks: JsValue) -> Result<JsValue, JsValue> {
    let page = BlocksPage::new(core_blocks(blocks)?);
    let scene = page.resolve().map_err(|error| error.to_js())?;
    plain(&Shown::try_from(&scene)?)
}

/// the ids in `node`'s sequence of `blocks` in order, erased items included
///
/// # Errors
/// A `ResolveError` if the items' neighbors do not give one order, and a `TypeError` for a
/// block that is not one.
#[wasm_bindgen(js_name = blocksSequence)]
pub fn blocks_sequence(blocks: JsValue, node: JsValue) -> Result<JsValue, JsValue> {
    let page = BlocksPage::new(core_blocks(blocks)?);
    let node: Id = unplain(node)?;
    let ids = page.sequence(node.into()).map_err(|error| error.to_js())?;
    plain(&ids.into_iter().map(Id::from).collect::<Vec<_>>())
}

/// the page limits `[MAX_NESTING, MAX_BLOCKS, MAX_TEXT_CHARS]`, which `rmapi-js` spells out
/// and checks against these
#[wasm_bindgen(js_name = pageLimits)]
#[must_use]
pub fn page_limits() -> Vec<u32> {
    [MAX_NESTING, MAX_BLOCKS, MAX_TEXT_CHARS]
        .map(|limit| u32::try_from(limit).unwrap_or(u32::MAX))
        .to_vec()
}

/// the author table row giving `install` the number `author`
///
/// # Errors
/// A `TypeError` if `install` is not a uuid.
#[wasm_bindgen(js_name = authorIdOf)]
pub fn author_id_of(install: &str, author: u16) -> Result<JsValue, JsValue> {
    let install = InstallId::parse(install).map_err(|error| named("TypeError", &error))?;
    plain(&Author::from(AuthorId::new(install, author)))
}

/// the install id of an author table row's `uuid`
///
/// # Errors
/// A `TypeError` if `uuid` is not sixteen bytes.
#[wasm_bindgen(js_name = authorIdInstall)]
pub fn author_id_install(uuid: &[u8]) -> Result<String, JsValue> {
    let row = AuthorId {
        uuid: sixteen(uuid)?,
        author: 0,
    };
    Ok(row.install().to_string())
}

/// a [`Scene`]
#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
struct Shown {
    root: ShownNode,
    text: Option<ShownText>,
    current_layer: Option<Id>,
    background_visible: Option<bool>,
    root_document_visible: Option<bool>,
    paper_size: Option<(u32, u32)>,
}

/// a [`SceneNode`]
#[derive(Serialize)]
struct ShownNode {
    id: Id,
    label: Option<String>,
    visible: Option<bool>,
    items: Vec<ShownItem>,
}

/// a [`NodeItem`]
#[derive(Serialize)]
#[serde(tag = "kind", rename_all = "camelCase")]
enum ShownItem {
    Node { node: ShownNode },
    Stroke { id: Id, stroke: Line },
    Highlight { id: Id, highlight: Marked },
    Text { id: Id, value: Raw },
}

/// a [`SceneText`]
#[derive(Serialize)]
struct ShownText {
    paragraphs: Vec<ShownParagraph>,
    x: f64,
    y: f64,
    width: f32,
}

/// a [`Paragraph`]
#[derive(Serialize)]
struct ShownParagraph {
    start: Id,
    text: String,
    formats: Vec<(u32, u32)>,
    style: Option<u8>,
}

impl TryFrom<&Scene<'_>> for Shown {
    type Error = JsValue;

    fn try_from(scene: &Scene<'_>) -> Result<Self, JsValue> {
        Ok(Self {
            root: (&scene.root).into(),
            text: scene.text.as_ref().map(ShownText::try_from).transpose()?,
            current_layer: scene.current_layer.map(Id::from),
            background_visible: scene.background_visible,
            root_document_visible: scene.root_document_visible,
            paper_size: scene.paper_size,
        })
    }
}

impl From<&SceneNode<'_>> for ShownNode {
    fn from(node: &SceneNode<'_>) -> Self {
        Self {
            id: node.id.into(),
            label: node.label.map(str::to_owned),
            visible: node.visible,
            items: node.items.iter().filter_map(ShownItem::of).collect(),
        }
    }
}

impl ShownItem {
    fn of(item: &NodeItem<'_>) -> Option<Self> {
        Some(match item {
            NodeItem::Node(node) => Self::Node { node: node.into() },
            NodeItem::Stroke { id, stroke } => Self::Stroke {
                id: (*id).into(),
                stroke: Line::from(*stroke),
            },
            NodeItem::Highlight { id, highlight } => Self::Highlight {
                id: (*id).into(),
                highlight: Marked::from((*highlight).clone()),
            },
            NodeItem::Text { id, value } => Self::Text {
                id: (*id).into(),
                value: Raw::from((*value).clone()),
            },
            _ => return None,
        })
    }
}

impl TryFrom<&SceneText> for ShownText {
    type Error = JsValue;

    fn try_from(text: &SceneText) -> Result<Self, JsValue> {
        Ok(Self {
            paragraphs: text
                .paragraphs
                .iter()
                .map(ShownParagraph::try_from)
                .collect::<Result<_, _>>()?,
            x: text.x,
            y: text.y,
            width: text.width,
        })
    }
}

impl TryFrom<&Paragraph> for ShownParagraph {
    type Error = JsValue;

    fn try_from(paragraph: &Paragraph) -> Result<Self, JsValue> {
        let formats = paragraph
            .formats
            .iter()
            .map(|&(before, code)| {
                u32::try_from(before)
                    .map(|before| (before, code))
                    .map_err(|_| type_error("a paragraph has more characters than a u32 holds"))
            })
            .collect::<Result<_, _>>()?;
        Ok(Self {
            start: paragraph.start.into(),
            text: paragraph.text.clone(),
            formats,
            style: paragraph.style.map(ParagraphStyle::code),
        })
    }
}

/// a [`LegacyPage`]
#[derive(Serialize, Deserialize)]
pub(crate) struct Legacy {
    #[serde(with = "bytes")]
    header: Vec<u8>,
    version: u8,
    layers: Vec<OldLayer>,
    #[serde(with = "bytes")]
    trailing: Vec<u8>,
}

/// a [`LegacyLayer`]
#[derive(Serialize, Deserialize)]
struct OldLayer {
    strokes: Vec<OldStroke>,
}

/// a [`LegacyStroke`]
#[derive(Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
struct OldStroke {
    pen: u32,
    color: u32,
    reserved: u32,
    width: f32,
    reserved_v5: u32,
    points: Vec<Float>,
}

/// `page` as a plain object
pub(crate) fn legacy(page: &LegacyPage) -> Result<JsValue, JsValue> {
    plain(&Legacy {
        header: page.header.to_vec(),
        version: page.version.number(),
        layers: page
            .layers
            .iter()
            .map(|layer| OldLayer {
                strokes: layer
                    .strokes
                    .iter()
                    .map(|stroke| OldStroke {
                        pen: stroke.pen.code(),
                        color: stroke.color.code(),
                        reserved: stroke.reserved,
                        width: stroke.width,
                        reserved_v5: stroke.reserved_v5,
                        points: stroke.points.iter().map(Float::from).collect(),
                    })
                    .collect(),
            })
            .collect(),
        trailing: page.trailing.clone(),
    })
}

/// the header the tablet writes for a page of version `version`, 3 or 5
///
/// # Errors
/// A `TypeError` for a version other than 3 or 5.
#[wasm_bindgen(js_name = legacyHeader)]
pub fn legacy_header(version: u8) -> Result<Vec<u8>, JsValue> {
    Ok(LegacyPage::new(legacy_version(version)?, Vec::new())
        .header
        .to_vec())
}

/// the legacy version of number `version`
fn legacy_version(version: u8) -> Result<LegacyVersion, JsValue> {
    match version {
        3 => Ok(LegacyVersion::V3),
        5 => Ok(LegacyVersion::V5),
        _ => Err(type_error("a legacy page is of version 3 or 5")),
    }
}

/// a version 3 or 5 page as bytes
///
/// # Errors
/// A `TypeError` for a page that is not one: a version other than 3 or 5, or a header that is
/// not 43 bytes.
#[wasm_bindgen(js_name = legacyWrite)]
pub fn legacy_write(page: JsValue) -> Result<Vec<u8>, JsValue> {
    let page: Legacy = unplain(page)?;
    let version = legacy_version(page.version)?;
    let layers = page
        .layers
        .into_iter()
        .map(|layer| {
            LegacyLayer::new(
                layer
                    .strokes
                    .into_iter()
                    .map(|stroke| {
                        let mut made = LegacyStroke::new(
                            Pen::from_code(stroke.pen),
                            Color::from_code(stroke.color),
                            stroke.width,
                            stroke.points.into_iter().map(FloatPoint::from).collect(),
                        );
                        made.reserved = stroke.reserved;
                        made.reserved_v5 = stroke.reserved_v5;
                        made
                    })
                    .collect(),
            )
        })
        .collect();
    let mut made = LegacyPage::new(version, layers);
    made.header = page
        .header
        .try_into()
        .map_err(|_| type_error("a header is 43 bytes"))?;
    made.trailing = page.trailing;
    Ok(made.to_bytes())
}

/// a [`Sequence`]
#[derive(Serialize)]
#[serde(tag = "kind", rename_all = "camelCase")]
enum Order {
    Node { node: Id },
    Text,
}

impl From<Sequence> for Order {
    fn from(sequence: Sequence) -> Self {
        match sequence {
            Sequence::Node(node) => Self::Node { node: node.into() },
            Sequence::Text => Self::Text,
        }
    }
}

/// a [`MergePart`]
#[derive(Serialize)]
#[serde(tag = "kind", rename_all = "camelCase")]
enum Part {
    Header,
    Trailing,
    AuthorIds,
    MigrationInfo,
    PageInfo,
    SceneInfo,
    SceneTree { node: Id },
    TreeNode { node: Id },
    Text,
    Item { sequence: Order, item: Id },
    Unknown,
}

impl From<MergePart> for Part {
    fn from(part: MergePart) -> Self {
        match part {
            MergePart::Header => Self::Header,
            MergePart::Trailing => Self::Trailing,
            MergePart::AuthorIds => Self::AuthorIds,
            MergePart::MigrationInfo => Self::MigrationInfo,
            MergePart::PageInfo => Self::PageInfo,
            MergePart::SceneInfo => Self::SceneInfo,
            MergePart::SceneTree(node) => Self::SceneTree { node: node.into() },
            MergePart::TreeNode(node) => Self::TreeNode { node: node.into() },
            MergePart::Text => Self::Text,
            MergePart::Item { sequence, item } => Self::Item {
                sequence: sequence.into(),
                item: item.into(),
            },
            _ => Self::Unknown,
        }
    }
}

/// `error` with `key` set to `value` as a plain object
fn with_plain(error: JsValue, key: &str, value: &impl Serialize) -> JsValue {
    match plain(value) {
        Ok(value) => with_field(error, key, &value),
        Err(_) => error,
    }
}

/// `error` with `sequence` set to the sequence and `item` to the item
pub(crate) fn with_item(error: JsValue, sequence: Sequence, item: CrdtId) -> JsValue {
    with_plain(
        with_plain(error, "sequence", &Order::from(sequence)),
        "item",
        &Id::from(item),
    )
}

/// `error` with `part` set to the part
pub(crate) fn with_part(error: JsValue, part: MergePart) -> JsValue {
    with_plain(error, "part", &Part::from(part))
}

impl JsError for ResolveError {
    fn to_js(&self) -> JsValue {
        let made = with_reason(named("ResolveError", self), self);
        match self {
            Self::MissingNeighbor {
                sequence,
                item,
                neighbor,
            } => with_plain(
                with_item(made, *sequence, *item),
                "neighbor",
                &Id::from(*neighbor),
            ),
            Self::DuplicateItem { sequence, item } => with_item(made, *sequence, *item),
            Self::Cycle { sequence } => with_plain(made, "sequence", &Order::from(*sequence)),
            Self::NestedCycle { node }
            | Self::NodePlacedTwice { node }
            | Self::NestedTooDeep { node } => with_plain(made, "node", &Id::from(*node)),
            _ => made,
        }
    }
}

impl JsError for AuthorError {
    fn to_js(&self) -> JsValue {
        let made = with_reason(named("AuthorError", self), self);
        match self {
            Self::Damaged { author } | Self::Unmovable { author } => {
                with_field(made, "author", &JsValue::from(*author))
            }
            Self::Moved { uuid } => with_field(made, "uuid", &JsValue::from_str(&uuid.to_string())),
            _ => made,
        }
    }
}

/// `error` with `error` and `cause` set to `inner`
pub(crate) fn with_inner(error: JsValue, inner: &JsValue) -> JsValue {
    with_field(with_field(error, "error", inner), "cause", inner)
}
