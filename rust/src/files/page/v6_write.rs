//! writing version 6 pages

use super::codes::Color;
use super::v6::{
    AuthorId, Block, BlockBody, BlocksPage, FloatPoint, LwwValue, Points, Rectangle, RootText,
    SceneInfo, SceneItem, SequenceItem, Stroke, TextRun, TreeNode, UnparsedItem, WireHighlight,
    WireString,
};
use super::wire::Writer;

impl BlocksPage {
    /// the page as bytes
    #[must_use]
    pub fn to_bytes(&self) -> Vec<u8> {
        let mut writer = Writer::default();
        let blocks: usize = self.blocks.iter().map(written_size).sum();
        writer.out.reserve(
            blocks
                .saturating_add(self.header.len())
                .saturating_add(self.trailing.len()),
        );
        writer.bytes(&self.header);
        for block in &self.blocks {
            write_block(&mut writer, block);
        }
        writer.bytes(&self.trailing);
        writer.out
    }
}

/// an estimate of the bytes a block is written as
pub(crate) fn written_size(block: &Block) -> usize {
    // more than a block's header and the fields of a stroke take
    const FRAME: usize = 64;
    const FLOAT_POINT: usize = 24;
    const PACKED_POINT: usize = 14;
    let body = match &block.body {
        BlockBody::Stroke(item) => {
            item.item
                .value
                .as_ref()
                .map_or(0, |stroke| match &stroke.points {
                    Points::Float(points) => points.len().saturating_mul(FLOAT_POINT),
                    Points::Packed(points) => points.len().saturating_mul(PACKED_POINT),
                })
        }
        BlockBody::Unparsed(unparsed) => unparsed.data.len(),
        _ => 0,
    };
    body.saturating_add(FRAME)
}

/// write a block with its header
pub(crate) fn write_block(writer: &mut Writer, block: &Block) {
    let at = writer.out.len();
    writer.u32(0);
    writer.u8(block.reserved);
    writer.u8(block.min_version);
    writer.u8(block.current_version);
    writer.u8(block.body.block_type());
    let start = writer.out.len();
    write_body(writer, &block.body);
    writer.bytes(&block.tail);
    let length = match &block.body {
        BlockBody::Unparsed(unparsed) if unparsed.declared_length.is_some() => {
            unparsed.declared_length
        }
        _ => u32::try_from(writer.out.len().saturating_sub(start)).ok(),
    };
    if let Some(slot) = writer.out.get_mut(at..at.saturating_add(4)) {
        slot.copy_from_slice(&length.unwrap_or(u32::MAX).to_le_bytes());
    }
}

/// whether a block's body and tail write back to `data`, written into `scratch`
pub(crate) fn writes_back(
    scratch: &mut Writer,
    body: &BlockBody,
    tail: &[u8],
    data: &[u8],
) -> bool {
    scratch.out.clear();
    write_body(scratch, body);
    scratch.bytes(tail);
    scratch.out == data
}

pub(crate) fn write_body(writer: &mut Writer, body: &BlockBody) {
    match body {
        BlockBody::MigrationInfo(info) => {
            writer.tagged_id(1, info.migration_id);
            writer.tagged_bool(2, info.is_device);
            if let Some(flag) = info.unknown_flag {
                writer.tagged_bool(3, flag);
            }
        }
        BlockBody::SceneTree(tree) => {
            writer.tagged_id(1, tree.tree_id);
            writer.tagged_id(2, tree.node_id);
            writer.tagged_bool(3, tree.is_update);
            writer.subblock(4, |inner| inner.tagged_id(1, tree.parent_id));
        }
        BlockBody::TreeNode(node) => write_tree_node(writer, node),
        BlockBody::Highlight(item) => write_scene_item(writer, item, 0x01, |inner, highlight| {
            write_highlight(inner, &HighlightFields::of_wire(highlight));
        }),
        BlockBody::Group(item) => {
            write_scene_item(writer, item, 0x02, |inner, node| inner.tagged_id(2, *node));
        }
        BlockBody::Stroke(item) => write_scene_item(writer, item, 0x03, write_line),
        BlockBody::Text(item) | BlockBody::Tombstone(item) => write_raw_scene_item(writer, item),
        BlockBody::RootText(text) => write_root_text(writer, text),
        BlockBody::AuthorIds(authors) => write_author_ids(writer, authors),
        BlockBody::PageInfo(info) => {
            writer.tagged_u32(1, info.loads_count);
            writer.tagged_u32(2, info.merges_count);
            writer.tagged_u32(3, info.text_chars_count);
            writer.tagged_u32(4, info.text_lines_count);
            if let Some(count) = info.type_folio_use_count {
                writer.tagged_u32(5, count);
            }
        }
        BlockBody::SceneInfo(info) => write_scene_info(writer, info),
        BlockBody::Unparsed(unparsed) => writer.bytes(&unparsed.data),
    }
}

fn write_lww<T>(
    writer: &mut Writer,
    index: u64,
    lww: &LwwValue<T>,
    write: impl FnOnce(&mut Writer, &T),
) {
    writer.subblock(index, |inner| {
        inner.tagged_id(1, lww.timestamp);
        write(inner, &lww.value);
    });
}

pub(crate) fn write_string_body(writer: &mut Writer, string: &WireString) {
    write_text_body(writer, &string.text, string.is_ascii);
}

/// write `text` as a string's body, with `is_ascii` as its ascii byte
fn write_text_body(writer: &mut Writer, text: &str, is_ascii: u8) {
    writer.length(text.len());
    writer.u8(is_ascii);
    writer.bytes(text.as_bytes());
}

fn write_string(writer: &mut Writer, index: u64, string: &WireString) {
    writer.subblock(index, |inner| write_string_body(inner, string));
}

fn write_tree_node(writer: &mut Writer, node: &TreeNode) {
    writer.tagged_id(1, node.node_id);
    write_lww(writer, 2, &node.label, |inner, label| {
        write_string(inner, 2, label);
    });
    write_lww(writer, 3, &node.visible, |inner, visible| {
        inner.tagged_bool(2, *visible);
    });
    if let Some(anchor) = &node.anchor {
        write_lww(writer, 7, &anchor.id, |inner, id| inner.tagged_id(2, *id));
        write_lww(writer, 8, &anchor.kind, |inner, kind| {
            inner.tagged_u8(2, *kind);
        });
        write_lww(writer, 9, &anchor.threshold, |inner, threshold| {
            inner.tagged_f32(2, *threshold);
        });
        write_lww(writer, 10, &anchor.origin_x, |inner, origin| {
            inner.tagged_f32(2, *origin);
        });
    }
}

fn write_envelope<V>(writer: &mut Writer, item: &SceneItem<V>) {
    writer.tagged_id(1, item.parent_id);
    writer.tagged_id(2, item.item.item_id);
    writer.tagged_id(3, item.item.left_id);
    writer.tagged_id(4, item.item.right_id);
    writer.tagged_u32(5, item.item.deleted_length);
}

fn write_scene_item<V>(
    writer: &mut Writer,
    item: &SceneItem<V>,
    item_type: u8,
    write_value: impl FnOnce(&mut Writer, &V),
) {
    write_envelope(writer, item);
    if let Some(value) = &item.item.value {
        writer.subblock(6, |inner| {
            inner.u8(item_type);
            write_value(inner, value);
        });
    }
}

fn write_raw_scene_item(writer: &mut Writer, item: &SceneItem<UnparsedItem>) {
    write_envelope(writer, item);
    if let Some(value) = &item.item.value {
        writer.subblock(6, |inner| {
            inner.u8(value.item_type);
            inner.bytes(&value.data);
        });
    }
}

fn write_line(writer: &mut Writer, line: &Stroke) {
    writer.tagged_u32(1, line.pen.code());
    writer.tagged_u32(2, line.color.code());
    writer.tagged_f64(3, line.thickness_scale);
    writer.tagged_f32(4, line.starting_length);
    writer.subblock(5, |inner| match &line.points {
        Points::Float(points) => {
            for point in points {
                write_float_point(inner, point);
            }
        }
        Points::Packed(points) => {
            for point in points {
                inner.f32(point.x);
                inner.f32(point.y);
                inner.u16(point.speed);
                inner.u16(point.width);
                inner.u8(point.direction);
                inner.u8(point.pressure);
            }
        }
    });
    if let Some(id) = line.timestamp_id {
        writer.tagged_id(6, id);
    }
    if let Some(id) = line.move_id {
        writer.tagged_id(7, id);
    }
    if let Some(rgba) = line.color_rgba {
        writer.tagged_u32(8, rgba);
    }
}

pub(crate) fn write_float_point(writer: &mut Writer, point: &FloatPoint) {
    writer.f32(point.x);
    writer.f32(point.y);
    writer.f32(point.speed);
    writer.f32(point.direction);
    writer.f32(point.width);
    writer.f32(point.pressure);
}

/// the fields of a highlight as they are written, whichever form holds them
pub(crate) struct HighlightFields<'highlight> {
    pub(crate) start: Option<u32>,
    pub(crate) length: Option<u32>,
    pub(crate) color: Color,
    pub(crate) text: &'highlight str,
    pub(crate) is_ascii: u8,
    pub(crate) rectangles: &'highlight [Rectangle],
    pub(crate) color_rgba: Option<u32>,
}

impl<'highlight> HighlightFields<'highlight> {
    /// the fields of a highlight read from a file
    fn of_wire(highlight: &'highlight WireHighlight) -> Self {
        Self {
            start: highlight.start,
            length: highlight.length,
            color: highlight.color,
            text: &highlight.text.text,
            is_ascii: highlight.text.is_ascii,
            rectangles: &highlight.rectangles,
            color_rgba: highlight.color_rgba,
        }
    }
}

pub(crate) fn write_highlight(writer: &mut Writer, highlight: &HighlightFields<'_>) {
    if let Some(start) = highlight.start {
        writer.tagged_u32(2, start);
    }
    if let Some(length) = highlight.length {
        writer.tagged_u32(3, length);
    }
    writer.tagged_u32(4, highlight.color.code());
    writer.subblock(5, |inner| {
        write_text_body(inner, highlight.text, highlight.is_ascii);
    });
    writer.subblock(6, |inner| {
        inner.length(highlight.rectangles.len());
        for rectangle in highlight.rectangles {
            inner.f64(rectangle.x);
            inner.f64(rectangle.y);
            inner.f64(rectangle.width);
            inner.f64(rectangle.height);
        }
    });
    if let Some(rgba) = highlight.color_rgba {
        writer.tagged_u32(10, rgba);
    }
}

fn write_root_text(writer: &mut Writer, text: &RootText) {
    writer.tagged_id(1, text.block_id);
    writer.subblock(2, |body| {
        body.subblock(1, |outer| {
            outer.subblock(1, |inner| {
                inner.length(text.items.len());
                for item in &text.items {
                    inner.subblock(0, |run| write_text_item(run, item));
                }
            });
        });
        body.subblock(2, |outer| {
            outer.subblock(1, |inner| {
                inner.length(text.styles.len());
                for style in &text.styles {
                    inner.id(style.char_id);
                    inner.tagged_id(1, style.style.timestamp);
                    inner.subblock(2, |value| {
                        value.u8(style.style.value.marker);
                        value.u8(style.style.value.style.code());
                    });
                }
            });
        });
    });
    writer.subblock(3, |position| {
        position.f64(text.pos_x);
        position.f64(text.pos_y);
    });
    writer.tagged_f32(4, text.width);
    if let Some(stamped) = &text.stamped_width {
        write_stamped_width(writer, stamped);
    }
}

pub(crate) fn write_stamped_width(writer: &mut Writer, stamped: &LwwValue<f32>) {
    writer.subblock(5, |outer| {
        write_lww(outer, 1, stamped, |inner, width| {
            inner.tagged_f32(2, *width);
        });
    });
}

fn write_text_item(writer: &mut Writer, item: &SequenceItem<TextRun>) {
    writer.tagged_id(2, item.item_id);
    writer.tagged_id(3, item.left_id);
    writer.tagged_id(4, item.right_id);
    writer.tagged_u32(5, item.deleted_length);
    if let Some(run) = &item.value {
        writer.subblock(6, |inner| {
            write_string_body(inner, &run.text);
            if let Some(format) = run.format {
                inner.tagged_u32(2, format);
            }
        });
    }
}

fn write_author_ids(writer: &mut Writer, authors: &[AuthorId]) {
    writer.length(authors.len());
    for author in authors {
        writer.subblock(0, |inner| {
            inner.length(author.uuid.len());
            inner.bytes(&author.uuid);
            inner.u16(author.author);
        });
    }
}

fn write_scene_info(writer: &mut Writer, info: &SceneInfo) {
    write_lww(writer, 1, &info.current_layer, |inner, layer| {
        inner.tagged_id(2, *layer);
    });
    if let Some(visible) = &info.background_visible {
        write_lww(writer, 2, visible, |inner, value| {
            inner.tagged_bool(2, *value);
        });
    }
    if let Some(visible) = &info.root_document_visible {
        write_lww(writer, 3, visible, |inner, value| {
            inner.tagged_bool(2, *value);
        });
    }
    if let Some((width, height)) = info.paper_size {
        writer.subblock(5, |inner| {
            inner.u32(width);
            inner.u32(height);
        });
    }
    if let Some(rectangle) = &info.unidentified_rectangle {
        write_lww(writer, 6, rectangle, |inner, value| {
            inner.subblock(2, |out| {
                out.f64(value.x);
                out.f64(value.y);
                out.f64(value.width);
                out.f64(value.height);
            });
        });
    }
    if let Some((width, height)) = info.paper_size_f64 {
        writer.subblock(7, |inner| {
            inner.f64(width);
            inner.f64(height);
        });
    }
    if let Some(size) = &info.stamped_paper_size {
        write_lww(writer, 8, size, |inner, (width, height)| {
            inner.subblock(2, |out| {
                out.f64(*width);
                out.f64(*height);
            });
        });
    }
    if let Some(setting) = &info.text_width_setting {
        write_lww(writer, 9, setting, |inner, value| {
            inner.subblock(2, |out| out.u8(*value));
        });
    }
}
