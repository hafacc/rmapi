//! reading a page's bytes into a [`PageModel`]

use super::order::{Member, Order};
use super::write::{write_item_with_tail, write_text_with_tail};
use super::{
    BlockKey, BlockRef, Bounds, Form, Item, ItemKind, ItemRecords, ItemValue, Other, OtherBody,
    PageModel, PointEncoding, Run, RunRecords, Slot, StoredHighlight, StoredStroke, TextMeta,
    TextState,
};
use crate::files::page::codes::{Color, Pen};
use crate::files::page::ids::{canonical_rank, item_rank};
use crate::files::page::scene::{MAX_BLOCKS, MAX_TEXT_CHARS, ResolveError, Sequence};
use crate::files::page::v6::{
    BLOCK_HEADER_LENGTH, BlockBody, BlocksPage, CrdtId, HEADER_LENGTH, IdKey, Points, SceneItem,
    Stroke, Unparsed, V6_HEADER, optional_id, optional_u32, read_body, read_scene_item,
};
use crate::files::page::v6_write::write_float_point;
use crate::files::page::wire::{BlockError, Parse, Reader, Writer};
use std::collections::{BTreeMap, BTreeSet};

/// why a page cannot be held for editing
#[derive(Debug)]
pub(crate) enum Unholdable {
    /// not a version 6 page
    NotVersion6,
    /// it has too many blocks
    TooManyBlocks,
    /// it does not resolve
    Resolve(ResolveError),
    /// it has a block or an id twice
    Ambiguous,
}

/// a block as read
enum Parsed {
    Item(Item),
    Text(TextMeta, Vec<Run>),
    Other(BlockBody),
}

/// a stroke block's fields with its points as encoded
struct RawLine<'points> {
    pen: u32,
    color: u32,
    thickness_scale: f64,
    starting_length: f32,
    points: &'points [u8],
    timestamp_id: Option<CrdtId>,
    move_id: Option<CrdtId>,
    color_rgba: Option<u32>,
}

/// read a stroke block, keeping its points as bytes
fn read_line(data: &[u8], version: u8) -> Parse<(SceneItem<RawLine<'_>>, Vec<u8>)> {
    let mut reader = Reader::new(data);
    let item = read_scene_item(&mut reader, 0x03, |inner| {
        let pen = inner.tagged_u32(1)?;
        let color = inner.tagged_u32(2)?;
        let thickness_scale = inner.tagged_f64(3)?;
        let starting_length = inner.tagged_f32(4)?;
        let size = PointEncoding::of_version(version).point_size();
        let points = inner.subblock(5, |points| {
            let unread = points.remaining().checked_rem(size).unwrap_or(0);
            if unread == 0 {
                Ok(points.rest())
            } else {
                Err(BlockError::SubblockUnread)
            }
        })?;
        Ok(RawLine {
            pen,
            color,
            thickness_scale,
            starting_length,
            points,
            timestamp_id: optional_id(inner, 6)?,
            move_id: optional_id(inner, 7)?,
            color_rgba: optional_u32(inner, 8)?,
        })
    })?;
    Ok((item, reader.rest().to_vec()))
}

fn item_of<V>(kind: ItemKind, item: SceneItem<V>, value: impl FnOnce(V) -> ItemValue) -> Item {
    Item {
        form: Form::default(),
        seq: 0,
        kind,
        parent: item.parent_id,
        id: item.item.item_id,
        left: item.item.left_id,
        right: item.item.right_id,
        deleted_length: item.item.deleted_length,
        value: item.item.value.map(value),
    }
}

/// read a block's body, or `None` if it is to be kept as bytes
fn parse(
    block_type: u8,
    version: u8,
    data: &[u8],
    points: &mut Vec<u8>,
    scratch: &mut Writer,
) -> Option<(Parsed, Vec<u8>)> {
    if block_type == 0x05 {
        let (line, tail) = read_line(data, version).ok()?;
        let encoding = PointEncoding::of_version(version);
        let points_at = points.len();
        let item = item_of(ItemKind::Stroke, line, |raw| {
            points.extend_from_slice(raw.points);
            ItemValue::Stroke(StoredStroke {
                pen: Pen::from_code(raw.pen),
                color: Color::from_code(raw.color),
                thickness_scale: raw.thickness_scale,
                starting_length: raw.starting_length,
                points_at,
                points_len: raw.points.len(),
                timestamp_id: raw.timestamp_id,
                move_id: raw.move_id,
                color_rgba: raw.color_rgba,
                bounds: Bounds::of(raw.points, encoding),
            })
        });
        return Some((Parsed::Item(item), tail));
    }
    let (body, tail) = read_body(block_type, version, data).ok()?;
    let parsed = match body {
        BlockBody::Highlight(item) => {
            Parsed::Item(item_of(ItemKind::Highlight, item, |highlight| {
                ItemValue::Highlight(Box::new(StoredHighlight::read(highlight)))
            }))
        }
        BlockBody::Group(item) => Parsed::Item(item_of(ItemKind::Group, item, ItemValue::Group)),
        BlockBody::Text(item) => Parsed::Item(item_of(ItemKind::Text, item, ItemValue::Raw)),
        BlockBody::Tombstone(item) => {
            Parsed::Item(item_of(ItemKind::Tombstone, item, ItemValue::Raw))
        }
        BlockBody::RootText(text) => Parsed::Text(
            TextMeta {
                block_id: text.block_id,
                styles: text.styles,
                pos_x: text.pos_x,
                pos_y: text.pos_y,
                width: text.width,
                stamped_width: text.stamped_width,
            },
            text.items.iter().map(Run::of).collect(),
        ),
        other => {
            // the same check `BlocksPage::read` makes
            if !crate::files::page::v6_write::writes_back(scratch, &other, &tail, data) {
                return None;
            }
            Parsed::Other(other)
        }
    };
    Some((parsed, tail))
}

/// whether a parsed block with this tail writes back to `data`, written into `scratch`
fn writes_back(
    parsed: &Parsed,
    tail: &[u8],
    data: &[u8],
    points: &[u8],
    scratch: &mut Writer,
) -> bool {
    scratch.out.clear();
    match parsed {
        Parsed::Item(item) => write_item_with_tail(scratch, item, tail, points),
        Parsed::Text(meta, runs) => write_text_with_tail(scratch, meta, runs.iter(), tail),
        Parsed::Other(_) => return true,
    }
    scratch.out == data
}

/// the blocks as read, before they are put together
struct Read {
    header: [u8; HEADER_LENGTH],
    blocks: Vec<(Form, Parsed)>,
    trailing: Vec<u8>,
    points: Vec<u8>,
}

/// the room a block written back usually fits in
const SCRATCH_ROOM: usize = 1024;

/// the number of blocks whose headers `rest` holds, counted by their declared lengths
fn block_count(mut rest: &[u8]) -> usize {
    let mut count = 0usize;
    while let Some((header, after)) = rest.split_first_chunk::<BLOCK_HEADER_LENGTH>() {
        count = count.saturating_add(1);
        let [length_0, length_1, length_2, length_3, ..] = *header;
        let length = u32::from_le_bytes([length_0, length_1, length_2, length_3]);
        rest = after
            .get(usize::try_from(length).unwrap_or(usize::MAX)..)
            .unwrap_or_default();
    }
    count
}

fn read_blocks(bytes: &[u8]) -> Result<Read, Unholdable> {
    let Some((header, mut rest)) = bytes.split_first_chunk::<HEADER_LENGTH>() else {
        return Err(Unholdable::NotVersion6);
    };
    if !header.starts_with(V6_HEADER) {
        return Err(Unholdable::NotVersion6);
    }
    // a page is mostly points
    let mut points = Vec::with_capacity(bytes.len());
    let mut blocks = Vec::with_capacity(block_count(rest).min(MAX_BLOCKS));
    let mut scratch = Writer::default();
    scratch.out.reserve(SCRATCH_ROOM);
    while let Some((block_header, after)) = rest.split_first_chunk::<BLOCK_HEADER_LENGTH>() {
        if blocks.len() >= MAX_BLOCKS {
            return Err(Unholdable::TooManyBlocks);
        }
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
        let form = Form {
            reserved,
            min_version,
            current_version,
            tail: Vec::new(),
        };
        let Some((data, remaining)) = after.split_at_checked(length) else {
            blocks.push((
                form,
                Parsed::Other(BlockBody::Unparsed(Unparsed {
                    block_type,
                    data: after.to_vec(),
                    declared_length: Some(declared),
                })),
            ));
            rest = &[];
            break;
        };
        rest = remaining;
        let points_before = points.len();
        let parsed = parse(block_type, current_version, data, &mut points, &mut scratch).and_then(
            |(parsed, tail)| {
                writes_back(&parsed, &tail, data, &points, &mut scratch).then(|| {
                    let form = Form {
                        tail,
                        ..form.clone()
                    };
                    (parsed, form)
                })
            },
        );
        if let Some((parsed, form)) = parsed {
            blocks.push((form, parsed));
        } else {
            points.truncate(points_before);
            blocks.push((
                form,
                Parsed::Other(BlockBody::Unparsed(Unparsed {
                    block_type,
                    data: data.to_vec(),
                    declared_length: None,
                })),
            ));
        }
    }
    Ok(Read {
        header: *header,
        blocks,
        trailing: rest.to_vec(),
        points,
    })
}

/// an item of a block, with the value it holds
fn item_from<V>(kind: ItemKind, item: &SceneItem<V>, value: Option<ItemValue>) -> Item {
    Item {
        form: Form::default(),
        seq: 0,
        kind,
        parent: item.parent_id,
        id: item.item.item_id,
        left: item.item.left_id,
        right: item.item.right_id,
        deleted_length: item.item.deleted_length,
        value,
    }
}

/// a page's blocks as the model reads them, or `None` past the most blocks a page may hold
/// or for a stroke whose points are not in its block's encoding
fn read_of(page: &BlocksPage) -> Option<Read> {
    if page.blocks.len() > MAX_BLOCKS {
        return None;
    }
    let point_bytes: usize = page
        .blocks
        .iter()
        .filter_map(|block| match &block.body {
            BlockBody::Stroke(item) => item.item.value.as_ref().map(|stroke| {
                let size = PointEncoding::of_version(block.current_version).point_size();
                stroke.points.xy().len().saturating_mul(size)
            }),
            _ => None,
        })
        .sum();
    let mut points = Writer::default();
    points.out.reserve_exact(point_bytes);
    let mut blocks = Vec::with_capacity(page.blocks.len());
    for block in &page.blocks {
        let form = Form {
            reserved: block.reserved,
            min_version: block.min_version,
            current_version: block.current_version,
            tail: block.tail.clone(),
        };
        let parsed = match &block.body {
            BlockBody::Stroke(item) => {
                let encoding = PointEncoding::of_version(block.current_version);
                let value = match &item.item.value {
                    Some(stroke) => Some(stored_stroke(stroke, encoding, &mut points)?),
                    None => None,
                };
                Parsed::Item(item_from(ItemKind::Stroke, item, value))
            }
            BlockBody::Highlight(item) => {
                let value = item.item.value.clone().map(|highlight| {
                    ItemValue::Highlight(Box::new(StoredHighlight::read(highlight)))
                });
                Parsed::Item(item_from(ItemKind::Highlight, item, value))
            }
            BlockBody::Group(item) => {
                let value = item.item.value.map(ItemValue::Group);
                Parsed::Item(item_from(ItemKind::Group, item, value))
            }
            BlockBody::Text(item) => {
                let value = item.item.value.clone().map(ItemValue::Raw);
                Parsed::Item(item_from(ItemKind::Text, item, value))
            }
            BlockBody::Tombstone(item) => {
                let value = item.item.value.clone().map(ItemValue::Raw);
                Parsed::Item(item_from(ItemKind::Tombstone, item, value))
            }
            BlockBody::RootText(text) => Parsed::Text(
                TextMeta {
                    block_id: text.block_id,
                    styles: text.styles.clone(),
                    pos_x: text.pos_x,
                    pos_y: text.pos_y,
                    width: text.width,
                    stamped_width: text.stamped_width,
                },
                text.items.iter().map(Run::of).collect(),
            ),
            other => Parsed::Other(other.clone()),
        };
        blocks.push((form, parsed));
    }
    Some(Read {
        header: page.header,
        blocks,
        trailing: page.trailing.clone(),
        points: points.out,
    })
}

/// a stroke's value as the model holds it, its points appended to `points`, or `None` if they
/// are not in `encoding`
fn stored_stroke(
    stroke: &Stroke,
    encoding: PointEncoding,
    points: &mut Writer,
) -> Option<ItemValue> {
    let points_at = points.out.len();
    match (&stroke.points, encoding) {
        (Points::Float(floats), PointEncoding::Float) => {
            for point in floats {
                write_float_point(points, point);
            }
        }
        (Points::Packed(packed), PointEncoding::Packed) => {
            for point in packed {
                points.f32(point.x);
                points.f32(point.y);
                points.u16(point.speed);
                points.u16(point.width);
                points.u8(point.direction);
                points.u8(point.pressure);
            }
        }
        _ => return None,
    }
    let written = points.out.get(points_at..)?;
    Some(ItemValue::Stroke(StoredStroke {
        pen: stroke.pen,
        color: stroke.color,
        thickness_scale: stroke.thickness_scale,
        starting_length: stroke.starting_length,
        points_at,
        points_len: written.len(),
        timestamp_id: stroke.timestamp_id,
        move_id: stroke.move_id,
        color_rgba: stroke.color_rgba,
        bounds: Bounds::of(written, encoding),
    }))
}

impl PageModel {
    /// read a page
    pub(crate) fn read(bytes: &[u8]) -> Result<Self, Unholdable> {
        Self::assemble(read_blocks(bytes)?)
    }

    /// hold a page's blocks without writing and reading them, or `None` if they cannot be
    /// held as they are, where [`read`](Self::read) of their bytes says why
    pub(crate) fn of_blocks(page: &BlocksPage) -> Option<Result<Self, Unholdable>> {
        read_of(page).map(Self::assemble)
    }

    /// put blocks as read together
    #[expect(
        clippy::too_many_lines,
        reason = "one pass over the blocks, read top to bottom"
    )]
    fn assemble(read: Read) -> Result<Self, Unholdable> {
        let item_count = read
            .blocks
            .iter()
            .filter(|(_, parsed)| matches!(parsed, Parsed::Item(_)))
            .count();
        let mut model = Self {
            stamps: super::Stamps::new(),
            header: read.header,
            trailing: read.trailing,
            items: Vec::with_capacity(item_count),
            others: Vec::with_capacity(read.blocks.len().saturating_sub(item_count)),
            runs: Vec::new(),
            points: read.points,
            blocks: BTreeMap::new(),
            file_order: None,
            next_seq: 0,
            by_id: BTreeMap::new(),
            sequences: BTreeMap::new(),
            text: None,
            author_table: None,
            scene_info: Vec::new(),
            read_only: false,
            trees: BTreeMap::new(),
            tree_nodes: BTreeMap::new(),
            placings: BTreeMap::new(),
            placement: super::Placement::default(),
            max_counter: 0,
            used_slots: BTreeSet::new(),
            values: super::Values::default(),
        };
        let mut order: Vec<(BlockKey, BlockRef)> = Vec::with_capacity(read.blocks.len());
        let mut ids: Vec<(IdKey, Slot)> = Vec::with_capacity(item_count);
        let mut text_block = None;
        let mut anchored = false;
        for (seq, (form, parsed)) in (0u64..).zip(read.blocks) {
            match parsed {
                Parsed::Item(mut item) => {
                    item.form = form;
                    item.seq = seq;
                    let slot = model.next_slot();
                    model.items.push(None);
                    let (class, first, second) = item_rank(item.parent, item.id);
                    order.push(((class, first, second, seq), BlockRef::Item(slot)));
                    model.note_item_ids(&item);
                    model.note_placing(&item, slot);
                    ids.push((item.id.key(), slot));
                    if let Some(entry) = model.items.get_mut(slot.index as usize) {
                        *entry = Some(item);
                    }
                }
                Parsed::Text(meta, runs) => {
                    if text_block.is_some() {
                        return Err(Unholdable::Ambiguous);
                    }
                    let shown: usize = runs
                        .iter()
                        .filter_map(Run::live_chars)
                        .map(<[char]>::len)
                        .sum();
                    if shown > MAX_TEXT_CHARS {
                        return Err(Unholdable::Resolve(ResolveError::TextTooLong));
                    }
                    let index = u32::try_from(model.others.len()).unwrap_or(u32::MAX);
                    let other = Other {
                        form,
                        seq,
                        body: OtherBody::Text(meta),
                    };
                    let (class, first, second) = other.rank();
                    order.push(((class, first, second, seq), BlockRef::Other(index)));
                    model.note_other_ids(&other);
                    model.others.push(Some(other));
                    let mut file_order = Vec::with_capacity(runs.len());
                    model.runs.reserve(runs.len());
                    for run in runs {
                        model.note_run_ids(&run);
                        file_order.push(u32::try_from(model.runs.len()).unwrap_or(u32::MAX));
                        model.runs.push(Some(run));
                    }
                    text_block = Some((index, file_order));
                }
                Parsed::Other(body) => {
                    let index = u32::try_from(model.others.len()).unwrap_or(u32::MAX);
                    match &body {
                        BlockBody::AuthorIds(_) => {
                            if model.author_table.is_some() {
                                model.read_only = true;
                            } else {
                                model.author_table = Some(index);
                            }
                        }
                        // an author table that could not be read
                        BlockBody::Unparsed(unread) if unread.block_type == 0x09 => {
                            model.read_only = true;
                        }
                        BlockBody::SceneInfo(_) => {
                            if !model.scene_info.is_empty() {
                                model.read_only = true;
                            }
                            model.scene_info.push(index);
                        }
                        BlockBody::SceneTree(tree) => {
                            model
                                .trees
                                .entry(tree.tree_id.key())
                                .or_default()
                                .push(index);
                        }
                        BlockBody::TreeNode(node) => {
                            anchored |= node.anchor.is_some();
                            model
                                .tree_nodes
                                .entry(node.node_id.key())
                                .or_default()
                                .push(index);
                        }
                        _ => {}
                    }
                    let (class, first, second) = canonical_rank(&body);
                    order.push(((class, first, second, seq), BlockRef::Other(index)));
                    let other = Other {
                        form,
                        seq,
                        body: OtherBody::Body(body),
                    };
                    model.note_other_ids(&other);
                    model.others.push(Some(other));
                }
            }
        }
        model.next_seq = u64::try_from(order.len()).unwrap_or(u64::MAX);
        let canonical = order.windows(2).all(|pair| match pair {
            [(first, _), (second, _)] => {
                (first.0, first.1, first.2) <= (second.0, second.1, second.2)
            }
            _ => true,
        });
        if !canonical {
            model.file_order = Some(order.iter().map(|(_, block)| *block).collect());
        }
        model.blocks = order.into_iter().collect();
        // the first item read with an id keeps it
        ids.sort_by_key(|(key, _)| *key);
        let before = ids.len();
        ids.dedup_by_key(|(key, _)| *key);
        if ids.len() < before {
            model.read_only = true;
        }
        model.by_id = ids.into_iter().collect();
        model.check_ids();
        model.build_orders(text_block)?;
        model.check_nesting().map_err(Unholdable::Resolve)?;
        if anchored {
            model.find_groups();
            model.place_groups();
        }
        Ok(model)
    }

    /// mark read-only a page whose items' ids overlap
    fn check_ids(&mut self) {
        let mut previous: Option<(CrdtId, u64)> = None;
        for (key, slot) in &self.by_id {
            let id = key.id();
            let span = self.item(*slot).map_or(0, Item::span);
            if let Some((start, length)) = previous
                && start.author == id.author
                && start.counter.saturating_add(length) > id.counter
            {
                self.read_only = true;
            }
            previous = Some((id, span));
        }
    }

    fn build_orders(&mut self, text_block: Option<(u32, Vec<u32>)>) -> Result<(), Unholdable> {
        let mut members: BTreeMap<IdKey, Vec<Member>> = BTreeMap::new();
        for (index, item) in self.items.iter().enumerate() {
            if let Some(item) = item {
                members.entry(item.parent.key()).or_default().push(Member {
                    record: u32::try_from(index).unwrap_or(u32::MAX),
                    dense: item.live(),
                });
            }
        }
        let records = ItemRecords(&self.items);
        for (node, members) in members {
            let order = Order::build(Sequence::Node(node.id()), &records, &members)
                .map_err(Unholdable::Resolve)?;
            self.sequences.insert(node, order);
        }
        if let Some((block, file_order)) = text_block {
            let members: Vec<Member> = file_order
                .iter()
                .map(|index| Member {
                    record: *index,
                    dense: self.run(*index).is_some_and(Run::live),
                })
                .collect();
            let order = Order::build(Sequence::Text, &RunRecords(&self.runs), &members)
                .map_err(Unholdable::Resolve)?;
            let by_id = file_order
                .iter()
                .filter_map(|index| Some((self.run(*index)?.id.key(), *index)))
                .collect();
            let styles = match self.other(block) {
                Some(Other {
                    body: OtherBody::Text(meta),
                    ..
                }) => Self::style_index(&meta.styles),
                _ => BTreeMap::new(),
            };
            self.text = Some(TextState {
                block,
                order,
                by_id,
                file_order: Some(file_order),
                styles,
            });
        }
        Ok(())
    }
}
