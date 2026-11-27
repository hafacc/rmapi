//! writing a [`PageModel`] to bytes

use super::{BlockRef, Form, Item, ItemValue, OtherBody, PageModel, Run, TextMeta};
use crate::files::page::v6::{BlockBody, WireString};
use crate::files::page::v6_write::{
    write_body, write_highlight, write_stamped_width, write_string_body,
};
use crate::files::page::wire::Writer;

/// write a block's header, then what `body` writes, then its tail
fn frame(
    writer: &mut Writer,
    form: &Form,
    block_type: u8,
    declared: Option<u32>,
    body: impl FnOnce(&mut Writer),
) {
    let at = writer.out.len();
    writer.u32(0);
    writer.u8(form.reserved);
    writer.u8(form.min_version);
    writer.u8(form.current_version);
    writer.u8(block_type);
    let start = writer.out.len();
    body(writer);
    writer.bytes(&form.tail);
    let length = declared
        .or_else(|| u32::try_from(writer.out.len().saturating_sub(start)).ok())
        .unwrap_or(u32::MAX);
    if let Some(slot) = writer.out.get_mut(at..at.saturating_add(4)) {
        slot.copy_from_slice(&length.to_le_bytes());
    }
}

fn write_item(writer: &mut Writer, item: &Item, points: &[u8]) {
    writer.tagged_id(1, item.parent);
    writer.tagged_id(2, item.id);
    writer.tagged_id(3, item.left);
    writer.tagged_id(4, item.right);
    writer.tagged_u32(5, item.deleted_length);
    let Some(value) = &item.value else {
        return;
    };
    writer.subblock(6, |inner| match value {
        ItemValue::Stroke(stroke) => {
            inner.u8(0x03);
            inner.tagged_u32(1, stroke.pen.code());
            inner.tagged_u32(2, stroke.color.code());
            inner.tagged_f64(3, stroke.thickness_scale);
            inner.tagged_f32(4, stroke.starting_length);
            let encoded = stroke
                .points_at
                .checked_add(stroke.points_len)
                .and_then(|end| points.get(stroke.points_at..end))
                .unwrap_or(&[]);
            inner.subblock(5, |points| points.bytes(encoded));
            if let Some(id) = stroke.timestamp_id {
                inner.tagged_id(6, id);
            }
            if let Some(id) = stroke.move_id {
                inner.tagged_id(7, id);
            }
            if let Some(rgba) = stroke.color_rgba {
                inner.tagged_u32(8, rgba);
            }
        }
        ItemValue::Highlight(highlight) => {
            inner.u8(0x01);
            write_highlight(inner, &highlight.fields());
        }
        ItemValue::Group(node) => {
            inner.u8(0x02);
            inner.tagged_id(2, *node);
        }
        ItemValue::Raw(raw) => {
            inner.u8(raw.item_type);
            inner.bytes(&raw.data);
        }
    });
}

fn write_run(writer: &mut Writer, run: &Run) {
    writer.tagged_id(2, run.id);
    writer.tagged_id(3, run.left);
    writer.tagged_id(4, run.right);
    writer.tagged_u32(5, run.deleted_length);
    if let Some(value) = &run.value {
        writer.subblock(6, |inner| {
            let text: String = value.chars.iter().collect();
            write_string_body(
                inner,
                &WireString {
                    text,
                    is_ascii: value.is_ascii,
                },
            );
            if let Some(format) = value.format {
                inner.tagged_u32(2, format);
            }
        });
    }
}

fn write_text<'run>(
    writer: &mut Writer,
    meta: &TextMeta,
    runs: impl ExactSizeIterator<Item = &'run Run>,
) {
    writer.tagged_id(1, meta.block_id);
    writer.subblock(2, |body| {
        body.subblock(1, |outer| {
            outer.subblock(1, |inner| {
                inner.length(runs.len());
                for run in runs {
                    inner.subblock(0, |item| write_run(item, run));
                }
            });
        });
        body.subblock(2, |outer| {
            outer.subblock(1, |inner| {
                inner.length(meta.styles.len());
                for style in &meta.styles {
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
        position.f64(meta.pos_x);
        position.f64(meta.pos_y);
    });
    writer.tagged_f32(4, meta.width);
    if let Some(stamped) = &meta.stamped_width {
        write_stamped_width(writer, stamped);
    }
}

/// write an item block's body, then `tail`
pub(super) fn write_item_with_tail(writer: &mut Writer, item: &Item, tail: &[u8], points: &[u8]) {
    write_item(writer, item, points);
    writer.bytes(tail);
}

/// write the typed text block's body, then `tail`
pub(super) fn write_text_with_tail<'run>(
    writer: &mut Writer,
    meta: &TextMeta,
    runs: impl ExactSizeIterator<Item = &'run Run>,
    tail: &[u8],
) {
    write_text(writer, meta, runs);
    writer.bytes(tail);
}

impl PageModel {
    /// an estimate of the bytes the page is written as, which a page of strokes stays under
    fn written_size(&self) -> usize {
        // more than a block's header and the fields of a stroke take
        const FRAME: usize = 64;
        // more than the ids and lengths of a run of typed text take
        const RUN: usize = 32;
        let blocks = self.items.len().saturating_add(self.others.len());
        let unparsed: usize = self
            .others
            .iter()
            .flatten()
            .map(|other| match &other.body {
                OtherBody::Body(BlockBody::Unparsed(unparsed)) => unparsed.data.len(),
                OtherBody::Body(_) | OtherBody::Text(_) => 0,
            })
            .sum();
        let text: usize = self
            .runs
            .iter()
            .flatten()
            .filter_map(|run| run.value.as_ref())
            .flat_map(|value| &value.chars)
            .map(|character| character.len_utf8())
            .sum();
        [
            self.points.len(),
            blocks.saturating_mul(FRAME),
            self.runs.len().saturating_mul(RUN),
            unparsed,
            text,
            self.header.len(),
            self.trailing.len(),
        ]
        .into_iter()
        .fold(0, usize::saturating_add)
    }

    /// the page as bytes
    pub(crate) fn to_bytes(&self) -> Vec<u8> {
        let mut writer = Writer::default();
        writer.out.reserve(self.written_size());
        writer.bytes(&self.header);
        let mut write = |block: BlockRef| match block {
            BlockRef::Item(slot) => {
                if let Some(item) = self.item(slot) {
                    frame(
                        &mut writer,
                        &item.form,
                        item.kind.block_type(),
                        None,
                        |inner| {
                            write_item(inner, item, &self.points);
                        },
                    );
                }
            }
            BlockRef::Other(index) => {
                let Some(other) = self.other(index) else {
                    return;
                };
                match &other.body {
                    OtherBody::Body(body) => {
                        let declared = match body {
                            BlockBody::Unparsed(unparsed) => unparsed.declared_length,
                            _ => None,
                        };
                        frame(
                            &mut writer,
                            &other.form,
                            body.block_type(),
                            declared,
                            |inner| {
                                write_body(inner, body);
                            },
                        );
                    }
                    OtherBody::Text(meta) => {
                        let runs = self.written_runs();
                        frame(&mut writer, &other.form, 0x07, None, |inner| {
                            write_text(inner, meta, runs.iter().map(AsRef::as_ref));
                        });
                    }
                }
            }
        };
        match &self.file_order {
            Some(order) => order.iter().copied().for_each(&mut write),
            None => self.blocks.values().copied().for_each(&mut write),
        }
        writer.bytes(&self.trailing);
        writer.out
    }
}
