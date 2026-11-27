//! an [`EditOp`] as the bytes the library's log holds

use super::{EditOp, StrokeData, TextInsert};
use crate::entities::InstallId;
use crate::files::page::codes::{Color, Pen};
use crate::files::page::layer::Highlight;
use crate::files::page::model::PointEncoding;
use crate::files::page::text::TextWidth;
use crate::files::page::v6::{CrdtId, ParagraphStyle, Rectangle};
use serde::{Deserialize, Serialize};
use std::borrow::Cow;

/// more than the bytes of an op take besides a stroke's points
const OP_ROOM: usize = 96;

type Id = (u8, u64);

const fn id(id: CrdtId) -> Id {
    (id.author, id.counter)
}

const fn crdt((author, counter): Id) -> CrdtId {
    CrdtId::new(author, counter)
}

#[derive(Serialize, Deserialize)]
struct Stroke<'op> {
    pen: u32,
    color: u32,
    color_rgba: Option<u32>,
    thickness_scale: f64,
    starting_length: f32,
    packed: bool,
    points: Cow<'op, [u8]>,
    timestamp_id: Option<Id>,
    move_id: Option<Id>,
}

#[derive(Serialize, Deserialize)]
struct HighlightRecord {
    start: Option<u32>,
    length: Option<u32>,
    color: u32,
    text: String,
    rectangles: Vec<(f64, f64, f64, f64)>,
    color_rgba: Option<u32>,
}

// postcard names a variant by its place, so new variants go at the end
#[derive(Serialize, Deserialize)]
enum Saved<'op> {
    Author {
        slot: u8,
        uuid: InstallId,
    },
    AddStroke {
        node: Id,
        id: Id,
        left: Id,
        right: Id,
        stroke: Stroke<'op>,
    },
    AddHighlight {
        node: Id,
        id: Id,
        left: Id,
        right: Id,
        highlight: HighlightRecord,
    },
    Erase {
        items: Vec<Id>,
    },
    AddLayer {
        node: Id,
        label: String,
        label_timestamp: Id,
        item: Id,
        left: Id,
        right: Id,
    },
    Label {
        node: Id,
        timestamp: Id,
        label: String,
    },
    Visible {
        node: Id,
        timestamp: Id,
        visible: bool,
    },
    CurrentLayer {
        timestamp: Id,
        layer: Id,
    },
    CreateText {
        pos_x: f64,
        pos_y: f64,
        width: f32,
        stamp: Option<Id>,
    },
    Text {
        erased: Vec<(Id, u64)>,
        inserted: Option<(Id, Id, Id, String)>,
    },
    Format {
        id: Id,
        left: Id,
        right: Id,
        code: u32,
    },
    ParagraphStyle {
        char_id: Id,
        timestamp: Id,
        style: u8,
    },
    TextWidth {
        setting: u8,
        timestamp: Id,
        width: f32,
        width_timestamp: Id,
    },
}

impl<'op> Saved<'op> {
    #[expect(
        clippy::too_many_lines,
        reason = "a match with one arm for each kind of op"
    )]
    fn of(op: &'op EditOp) -> Self {
        match op {
            EditOp::Author { author, install } => Saved::Author {
                slot: *author,
                uuid: *install,
            },
            EditOp::AddStroke {
                node,
                id: item,
                left,
                right,
                stroke,
            } => Saved::AddStroke {
                node: id(*node),
                id: id(*item),
                left: id(*left),
                right: id(*right),
                stroke: Stroke {
                    pen: stroke.pen.code(),
                    color: stroke.color.code(),
                    color_rgba: stroke.color_rgba,
                    thickness_scale: stroke.thickness_scale,
                    starting_length: stroke.starting_length,
                    packed: stroke.encoding == PointEncoding::Packed,
                    points: Cow::Borrowed(&stroke.points),
                    timestamp_id: stroke.timestamp_id.map(id),
                    move_id: stroke.move_id.map(id),
                },
            },
            EditOp::AddHighlight {
                node,
                id: item,
                left,
                right,
                highlight,
            } => Saved::AddHighlight {
                node: id(*node),
                id: id(*item),
                left: id(*left),
                right: id(*right),
                highlight: HighlightRecord {
                    start: highlight.start,
                    length: highlight.length,
                    color: highlight.color.code(),
                    text: highlight.text.clone(),
                    rectangles: highlight
                        .rectangles
                        .iter()
                        .map(|rectangle| {
                            (rectangle.x, rectangle.y, rectangle.width, rectangle.height)
                        })
                        .collect(),
                    color_rgba: highlight.color_rgba,
                },
            },
            EditOp::Erase { items } => Saved::Erase {
                items: items.iter().copied().map(id).collect(),
            },
            EditOp::AddLayer {
                node,
                label,
                label_timestamp,
                item,
                left,
                right,
            } => Saved::AddLayer {
                node: id(*node),
                label: label.clone(),
                label_timestamp: id(*label_timestamp),
                item: id(*item),
                left: id(*left),
                right: id(*right),
            },
            EditOp::Label {
                node,
                timestamp,
                label,
            } => Saved::Label {
                node: id(*node),
                timestamp: id(*timestamp),
                label: label.clone(),
            },
            EditOp::Visible {
                node,
                timestamp,
                visible,
            } => Saved::Visible {
                node: id(*node),
                timestamp: id(*timestamp),
                visible: *visible,
            },
            EditOp::CurrentLayer { timestamp, layer } => Saved::CurrentLayer {
                timestamp: id(*timestamp),
                layer: id(*layer),
            },
            EditOp::CreateText { x, y, width, stamp } => Saved::CreateText {
                pos_x: *x,
                pos_y: *y,
                width: *width,
                stamp: stamp.map(id),
            },
            EditOp::Text { erased, inserted } => Saved::Text {
                erased: erased
                    .iter()
                    .map(|(first, count)| (id(*first), *count))
                    .collect(),
                inserted: inserted.as_ref().map(|insert| {
                    (
                        id(insert.id),
                        id(insert.left),
                        id(insert.right),
                        insert.text.clone(),
                    )
                }),
            },
            EditOp::Format {
                id: item,
                left,
                right,
                code,
            } => Saved::Format {
                id: id(*item),
                left: id(*left),
                right: id(*right),
                code: *code,
            },
            EditOp::ParagraphStyle {
                char_id,
                timestamp,
                style,
            } => Saved::ParagraphStyle {
                char_id: id(*char_id),
                timestamp: id(*timestamp),
                style: style.code(),
            },
            EditOp::TextWidth {
                setting,
                timestamp,
                width,
                width_timestamp,
            } => Saved::TextWidth {
                setting: setting.code(),
                timestamp: id(*timestamp),
                width: *width,
                width_timestamp: id(*width_timestamp),
            },
        }
    }

    #[expect(
        clippy::too_many_lines,
        reason = "a match with one arm for each kind of op"
    )]
    fn into_op(self) -> EditOp {
        match self {
            Saved::Author { slot, uuid } => EditOp::Author {
                author: slot,
                install: uuid,
            },
            Saved::AddStroke {
                node,
                id,
                left,
                right,
                stroke,
            } => EditOp::AddStroke {
                node: crdt(node),
                id: crdt(id),
                left: crdt(left),
                right: crdt(right),
                stroke: StrokeData {
                    pen: Pen::from_code(stroke.pen),
                    color: Color::from_code(stroke.color),
                    color_rgba: stroke.color_rgba,
                    thickness_scale: stroke.thickness_scale,
                    starting_length: stroke.starting_length,
                    encoding: if stroke.packed {
                        PointEncoding::Packed
                    } else {
                        PointEncoding::Float
                    },
                    points: stroke.points.into_owned(),
                    timestamp_id: stroke.timestamp_id.map(crdt),
                    move_id: stroke.move_id.map(crdt),
                },
            },
            Saved::AddHighlight {
                node,
                id,
                left,
                right,
                highlight,
            } => EditOp::AddHighlight {
                node: crdt(node),
                id: crdt(id),
                left: crdt(left),
                right: crdt(right),
                highlight: Highlight {
                    start: highlight.start,
                    length: highlight.length,
                    color: Color::from_code(highlight.color),
                    text: highlight.text,
                    rectangles: highlight
                        .rectangles
                        .into_iter()
                        .map(|(x, y, width, height)| Rectangle {
                            x,
                            y,
                            width,
                            height,
                        })
                        .collect(),
                    color_rgba: highlight.color_rgba,
                },
            },
            Saved::Erase { items } => EditOp::Erase {
                items: items.into_iter().map(crdt).collect(),
            },
            Saved::AddLayer {
                node,
                label,
                label_timestamp,
                item,
                left,
                right,
            } => EditOp::AddLayer {
                node: crdt(node),
                label,
                label_timestamp: crdt(label_timestamp),
                item: crdt(item),
                left: crdt(left),
                right: crdt(right),
            },
            Saved::Label {
                node,
                timestamp,
                label,
            } => EditOp::Label {
                node: crdt(node),
                timestamp: crdt(timestamp),
                label,
            },
            Saved::Visible {
                node,
                timestamp,
                visible,
            } => EditOp::Visible {
                node: crdt(node),
                timestamp: crdt(timestamp),
                visible,
            },
            Saved::CurrentLayer { timestamp, layer } => EditOp::CurrentLayer {
                timestamp: crdt(timestamp),
                layer: crdt(layer),
            },
            Saved::CreateText {
                pos_x,
                pos_y,
                width,
                stamp,
            } => EditOp::CreateText {
                x: pos_x,
                y: pos_y,
                width,
                stamp: stamp.map(crdt),
            },
            Saved::Text { erased, inserted } => EditOp::Text {
                erased: erased
                    .into_iter()
                    .map(|(first, count)| (crdt(first), count))
                    .collect(),
                inserted: inserted.map(|(id, left, right, text)| TextInsert {
                    id: crdt(id),
                    left: crdt(left),
                    right: crdt(right),
                    text,
                }),
            },
            Saved::Format {
                id,
                left,
                right,
                code,
            } => EditOp::Format {
                id: crdt(id),
                left: crdt(left),
                right: crdt(right),
                code,
            },
            Saved::ParagraphStyle {
                char_id,
                timestamp,
                style,
            } => EditOp::ParagraphStyle {
                char_id: crdt(char_id),
                timestamp: crdt(timestamp),
                style: ParagraphStyle::from_code(style),
            },
            Saved::TextWidth {
                setting,
                timestamp,
                width,
                width_timestamp,
            } => EditOp::TextWidth {
                setting: TextWidth::from_code(setting),
                timestamp: crdt(timestamp),
                width,
                width_timestamp: crdt(width_timestamp),
            },
        }
    }
}

impl EditOp {
    /// the op as bytes
    pub(crate) fn to_bytes(&self) -> Vec<u8> {
        let points = match self {
            Self::AddStroke { stroke, .. } => stroke.points.len(),
            _ => 0,
        };
        let out = Vec::with_capacity(points.saturating_add(OP_ROOM));
        postcard::to_extend(&Saved::of(self), out).unwrap_or_default()
    }

    /// the op that [`to_bytes`](Self::to_bytes) wrote, or `None` for any other bytes
    pub(crate) fn from_bytes(bytes: &[u8]) -> Option<Self> {
        let (saved, rest) = postcard::take_from_bytes::<Saved<'_>>(bytes).ok()?;
        rest.is_empty().then(|| saved.into_op())
    }
}
