//! applying an [`EditOp`] to a [`PageModel`]

use super::order::{Order, offset_id};
use super::{
    Bounds, Form, Item, ItemKind, ItemRecords, ItemValue, OtherBody, PageModel, Slot,
    StoredHighlight, StoredStroke,
};
use crate::crdt::{AuthorError, joining_slot};
use crate::entities::InstallId;
use crate::files::page::editable::{At, PageChange, Shown};
use crate::files::page::error::{EditError, OpError};
use crate::files::page::layer::{DrawnId, LastingId, LayerId};
use crate::files::page::op::{EditOp, StrokeView};
use crate::files::page::scene::{MAX_BLOCKS, Sequence, second_is_newer};
use crate::files::page::text::centered_x;
use crate::files::page::v6::{
    AuthorId, BlockBody, CrdtId, LwwValue, SceneInfo, SceneTree, TreeNode, WireString,
};

/// the `(min, current)` versions of a new scene tree block
const TREE_VERSIONS: (u8, u8) = (1, 1);
/// the `(min, current)` versions of a new tree node block
const NODE_VERSIONS: (u8, u8) = (1, 2);
/// the `(min, current)` versions of a new highlight or group block
const ITEM_VERSIONS: (u8, u8) = (1, 1);
/// the `(min, current)` versions of a new author table block
const AUTHOR_VERSIONS: (u8, u8) = (1, 1);
/// the `(min, current)` versions of a new scene info block
const SCENE_INFO_VERSIONS: (u8, u8) = (0, 1);
/// the blocks a new layer takes, which is the most any op adds
const MOST_BLOCKS_AN_OP_ADDS: usize = 3;

/// whether applying `op` can add a block to a page
const fn adds_blocks(op: &EditOp) -> bool {
    matches!(
        op,
        EditOp::Author { .. }
            | EditOp::AddStroke { .. }
            | EditOp::AddHighlight { .. }
            | EditOp::AddLayer { .. }
            | EditOp::CurrentLayer { .. }
            | EditOp::CreateText { .. }
            | EditOp::TextWidth { .. }
    )
}

impl PageModel {
    /// whether the page cannot be edited
    pub(crate) const fn is_read_only(&self) -> bool {
        self.read_only
    }

    /// a new id for `author`, one past the highest counter in the page
    pub(crate) fn mint(&self, author: u8) -> Result<CrdtId, OpError> {
        Self::mint_after(CrdtId::new(author, self.highest_counter()))
    }

    /// the id after `id`
    pub(crate) fn mint_after(id: CrdtId) -> Result<CrdtId, OpError> {
        let counter = id
            .counter
            .checked_add(1)
            .filter(|counter| *counter < u64::MAX)
            .ok_or(OpError::CountersUsedUp)?;
        Ok(CrdtId::new(id.author, counter))
    }

    /// the author table's rows
    pub(crate) fn author_rows(&self) -> &[AuthorId] {
        match self.author_table.and_then(|index| self.other(index)) {
            Some(super::Other {
                body: OtherBody::Body(BlockBody::AuthorIds(rows)),
                ..
            }) => rows,
            _ => &[],
        }
    }

    /// the item `item` as the install that made it names it
    fn lasting_id(&self, item: CrdtId) -> LastingId {
        let install = self
            .author_rows()
            .iter()
            .find(|row| row.author == u16::from(item.author))
            .map(AuthorId::install);
        LastingId::of(item, install)
    }

    /// the id that names the stroke or highlight `item` in every copy of the page
    pub(crate) fn drawn_id(&self, item: CrdtId) -> DrawnId {
        DrawnId::of(self.lasting_id(item))
    }

    /// the id that names the node `node` in every copy of the page
    pub(crate) fn layer_id(&self, node: CrdtId) -> LayerId {
        LayerId::of(self.lasting_id(node))
    }

    /// the node `layer` names in this page, which [`layer_id`](Self::layer_id) gives it
    pub(crate) fn node_of(&self, layer: LayerId) -> Option<CrdtId> {
        let lasting = layer.lasting();
        let author = if let Some(install) = lasting.install() {
            u8::try_from(self.slot_of_install(install)?).ok()?
        } else {
            let author = lasting.unlisted()?;
            let listed = self
                .author_rows()
                .iter()
                .any(|row| row.author == u16::from(author));
            (!listed).then_some(author)?
        };
        Some(CrdtId::new(author, lasting.counter()))
    }

    /// the slot the table gives `install`
    fn slot_of_install(&self, install: InstallId) -> Option<u16> {
        let row = AuthorId::new(install, 0);
        self.author_rows()
            .iter()
            .find(|found| found.uuid == row.uuid)
            .map(|found| found.author)
    }

    /// the slot `install` edits under, adding it to the table if it is new
    pub(crate) fn claim(&mut self, install: InstallId) -> Result<(u8, Option<EditOp>), EditError> {
        let to_u8 = |slot: u16| {
            u8::try_from(slot)
                .map_err(|_| EditError::Authors(AuthorError::Damaged { author: slot }))
        };
        if let Some(slot) = self.slot_of_install(install) {
            return Ok((to_u8(slot)?, None));
        }
        let text = install.to_string();
        let slot = joining_slot(&text, &self.slots_in_use(), u16::from(u8::MAX))
            .map_err(EditError::Authors)?;
        let author = to_u8(slot)?;
        // the check `apply` makes of the op, which other copies apply
        if self.blocks.len().saturating_add(MOST_BLOCKS_AN_OP_ADDS) > MAX_BLOCKS {
            return Err(EditError::TooLarge);
        }
        self.add_author(slot, install).map_err(EditError::Authors)?;
        Ok((author, Some(EditOp::Author { author, install })))
    }

    /// the node a new item at `at` in the layer `layer` goes in, which is the group of the item
    /// it goes after
    pub(crate) fn node_at(&self, layer: CrdtId, at: At) -> CrdtId {
        match at {
            At::Start | At::End => layer,
            At::After(slot) => self
                .item(slot)
                .filter(|item| item.parent != layer && self.holds(layer, slot))
                .map_or(layer, |item| item.parent),
        }
    }

    /// the neighbors a new item at `at` in `node` goes between
    pub(crate) fn neighbors(&mut self, node: CrdtId, at: At) -> Result<(CrdtId, CrdtId), OpError> {
        if !self.has_node(node) {
            return Err(OpError::NodeNotFound(node));
        }
        let order = self.sequences.get(&node.key());
        match at {
            At::Start => Ok((
                CrdtId::END,
                order.and_then(Order::first).unwrap_or(CrdtId::END),
            )),
            At::End => {
                let left = order
                    .and_then(Order::last)
                    .map_or(CrdtId::END, |last| self.run_end(last));
                Ok((left, CrdtId::END))
            }
            At::After(slot) => {
                let item = self
                    .item(slot)
                    .filter(|item| item.parent == node)
                    .ok_or(OpError::SlotNotFound(slot))?;
                let left = offset_id(item.id, item.span().saturating_sub(1));
                self.ensure_element(node, left)?;
                let right = self
                    .sequences
                    .get(&node.key())
                    .and_then(|order| order.follower(&ItemRecords(&self.items), left))
                    .unwrap_or(CrdtId::END);
                Ok((left, right))
            }
        }
    }

    /// the last id of the erased run holding `id`, or `id` itself
    fn run_end(&self, id: CrdtId) -> CrdtId {
        self.slot_of(id)
            .and_then(|slot| self.item(slot))
            .filter(|item| !item.live() && item.span() > 1)
            .map_or(id, |item| offset_id(item.id, item.span().saturating_sub(1)))
    }

    /// make `id` an element of `node`'s sequence if an item of the node holds it
    fn ensure_element(&mut self, node: CrdtId, id: CrdtId) -> Result<(), OpError> {
        if id == CrdtId::END {
            return Ok(());
        }
        let order = self
            .sequences
            .entry(node.key())
            .or_insert_with(|| Order::empty(Sequence::Node(node)));
        if order.contains(id) {
            return Ok(());
        }
        let slot = self
            .by_id
            .range(..=id.key())
            .next_back()
            .map(|(_, slot)| *slot)
            .ok_or(OpError::ItemNotFound(id))?;
        let held = self
            .items
            .get(slot.index as usize)
            .and_then(Option::as_ref)
            .is_some_and(|item| {
                item.parent == node
                    && item.id.author == id.author
                    && id.counter.saturating_sub(item.id.counter) < item.span()
            });
        if !held {
            return Err(OpError::ItemNotFound(id));
        }
        let records = ItemRecords(&self.items);
        order
            .materialize(&records, slot.index, id)
            .map_err(OpError::Damaged)
    }

    /// apply an op, returning the changes it shows if they were worked out
    ///
    /// The groups it may move stay where they were until they are
    /// [placed](Self::place_groups).
    #[expect(
        clippy::too_many_lines,
        reason = "a match with one arm for each kind of op"
    )]
    pub(crate) fn apply(
        &mut self,
        op: &EditOp,
        hint: Option<Vec<PageChange>>,
    ) -> Result<Option<Vec<PageChange>>, OpError> {
        if adds_blocks(op) && self.blocks.len().saturating_add(MOST_BLOCKS_AN_OP_ADDS) > MAX_BLOCKS
        {
            return Err(OpError::TooLarge);
        }
        match op {
            EditOp::CreateText { .. }
            | EditOp::Text { .. }
            | EditOp::ParagraphStyle { .. }
            | EditOp::TextWidth { .. } => self.unplace_groups(),
            // a code is no character and moves none, but it can be what a group is anchored to
            EditOp::Format { id, .. } if self.anchors_to(*id) => self.unplace_groups(),
            _ => {}
        }
        match op {
            EditOp::Author { author, install } => self
                .add_author(u16::from(*author), *install)
                .map(|()| Some(Vec::new()))
                .map_err(OpError::Authors),
            EditOp::AddStroke {
                node,
                id,
                left,
                right,
                stroke,
            } => self
                .add_stroke(*node, *id, *left, *right, stroke.into())
                .map(Some),
            EditOp::AddHighlight {
                node,
                id,
                left,
                right,
                highlight,
            } => self
                .insert_item(
                    *node,
                    ItemKind::Highlight,
                    Form::new(ITEM_VERSIONS),
                    (*id, *left, *right),
                    ItemValue::Highlight(Box::new(StoredHighlight::added(highlight.clone()))),
                )
                .map(|(_, changes)| Some(changes)),
            EditOp::Erase { items } => self.erase(items).map(Some),
            EditOp::AddLayer {
                node,
                label,
                label_timestamp,
                item,
                left,
                right,
            } => self
                .add_layer(*node, label, *label_timestamp, (*item, *left, *right))
                .map(Some),
            EditOp::Label {
                node,
                timestamp,
                label,
            } => self
                .write_node(*node, |found| {
                    let write = LwwValue {
                        timestamp: *timestamp,
                        value: WireString::new(label.as_str()),
                    };
                    if second_is_newer(&found.label, &write, |one, other| {
                        (&one.text, one.is_ascii) > (&other.text, other.is_ascii)
                    }) {
                        found.label = write;
                    }
                })
                .map(Some),
            EditOp::Visible {
                node,
                timestamp,
                visible,
            } => self
                .write_node(*node, |found| {
                    let write = LwwValue {
                        timestamp: *timestamp,
                        value: *visible,
                    };
                    if second_is_newer(&found.visible, &write, |one, other| one > other) {
                        found.visible = write;
                    }
                })
                .map(Some),
            EditOp::CurrentLayer { timestamp, layer } => {
                Ok(Some(self.write_current_layer(*timestamp, *layer)))
            }
            EditOp::CreateText { x, y, width, stamp } => {
                self.create_text(*x, *y, *width, *stamp).map(Some)
            }

            EditOp::Text { erased, inserted } => {
                self.edit_text(erased, inserted.as_ref())?;
                Ok(self.text_shown(hint))
            }
            EditOp::Format {
                id,
                left,
                right,
                code,
            } => {
                self.insert_format(*id, *left, *right, *code)?;
                Ok(self.text_shown(hint))
            }
            EditOp::ParagraphStyle {
                char_id,
                timestamp,
                style,
            } => self.write_style(*char_id, *timestamp, *style).map(Some),
            EditOp::TextWidth {
                setting,
                timestamp,
                width,
                width_timestamp,
            } => self
                .write_text_width((*timestamp, setting.code()), (*width_timestamp, *width))
                .map(Some),
        }
    }

    fn add_author(&mut self, slot: u16, install: InstallId) -> Result<(), AuthorError> {
        let row = AuthorId::new(install, slot);
        if let Some(index) = self.author_table {
            let Some(super::Other {
                body: OtherBody::Body(BlockBody::AuthorIds(rows)),
                ..
            }) = self.other_mut(index)
            else {
                return Err(AuthorError::Damaged { author: slot });
            };
            if rows.iter().any(|found| found.uuid == row.uuid) {
                return Ok(());
            }
            if rows.iter().any(|found| found.author == slot) {
                return Err(AuthorError::Damaged { author: slot });
            }
            let at = rows
                .iter()
                .position(|existing| existing.author > row.author)
                .unwrap_or(rows.len());
            rows.insert(at, row);
        } else {
            let index = self.add_other(
                Form::new(AUTHOR_VERSIONS),
                OtherBody::Body(BlockBody::AuthorIds(vec![row])),
            );
            self.author_table = Some(index);
        }
        self.used_slots.insert(slot);
        Ok(())
    }

    /// whether `count` strokes, each one block with a new id, fit on the page
    pub(crate) fn room_for_strokes(&self, count: usize) -> Result<(), OpError> {
        let after_the_rest = self.blocks.len().saturating_add(count.saturating_sub(1));
        let counters = u64::try_from(count).unwrap_or(u64::MAX);
        if after_the_rest.saturating_add(MOST_BLOCKS_AN_OP_ADDS) > MAX_BLOCKS {
            Err(OpError::TooLarge)
        } else if self
            .highest_counter()
            .checked_add(counters)
            .is_none_or(|last| last == u64::MAX)
        {
            Err(OpError::CountersUsedUp)
        } else {
            Ok(())
        }
    }

    /// add a stroke with a new id between two elements of a node, as its op would
    pub(crate) fn draw(
        &mut self,
        node: CrdtId,
        (id, left, right): (CrdtId, CrdtId, CrdtId),
        stroke: StrokeView<'_>,
    ) -> Result<Vec<PageChange>, OpError> {
        if self.blocks.len().saturating_add(MOST_BLOCKS_AN_OP_ADDS) > MAX_BLOCKS {
            Err(OpError::TooLarge)
        } else {
            self.add_stroke(node, id, left, right, stroke)
        }
    }

    fn add_stroke(
        &mut self,
        node: CrdtId,
        id: CrdtId,
        left: CrdtId,
        right: CrdtId,
        stroke: StrokeView<'_>,
    ) -> Result<Vec<PageChange>, OpError> {
        let point_size = stroke.encoding.point_size();
        if stroke.points.len().checked_rem(point_size) != Some(0) {
            return Err(OpError::BadPoints {
                length: stroke.points.len(),
                point_size,
            });
        }
        let points_at = self.points.len();
        self.points.extend_from_slice(stroke.points);
        let stored = self.points.get_mut(points_at..).unwrap_or_default();
        stroke.shift.encoded(stored, point_size);
        let bounds = Bounds::of(stored, stroke.encoding);
        let value = ItemValue::Stroke(StoredStroke {
            pen: stroke.pen,
            color: stroke.color,
            thickness_scale: stroke.thickness_scale,
            starting_length: stroke.starting_length,
            points_at,
            points_len: stroke.points.len(),
            timestamp_id: stroke.timestamp_id,
            move_id: stroke.move_id,
            color_rgba: stroke.color_rgba,
            bounds,
        });
        let placed = self.insert_item(
            node,
            ItemKind::Stroke,
            Form::new(stroke.encoding.versions()),
            (id, left, right),
            value,
        );
        if placed.is_err() {
            self.points.truncate(points_at);
        }
        placed.map(|(_, changes)| changes)
    }

    /// put a new item in a node's sequence
    fn insert_item(
        &mut self,
        node: CrdtId,
        kind: ItemKind,
        form: Form,
        (id, left, right): (CrdtId, CrdtId, CrdtId),
        value: ItemValue,
    ) -> Result<(Slot, Vec<PageChange>), OpError> {
        if !self.has_node(node) {
            return Err(OpError::NodeNotFound(node));
        }
        if id == CrdtId::END || self.slot_of(id).is_some() || self.by_id.contains_key(&id.key()) {
            return Err(OpError::Taken(id));
        }
        self.ensure_element(node, left)?;
        self.ensure_element(node, right)?;
        let saved = (self.file_order.take(), self.max_counter);
        let new_slots = [node, id, left, right]
            .map(|named| u16::from(named.author))
            .map(|slot| (!self.used_slots.contains(&slot)).then_some(slot));
        let slot = self.add_item(Item {
            form,
            seq: 0,
            kind,
            parent: node,
            id,
            left,
            right,
            deleted_length: 0,
            value: Some(value),
        });
        let records = ItemRecords(&self.items);
        let order = self
            .sequences
            .entry(node.key())
            .or_insert_with(|| Order::empty(Sequence::Node(node)));
        order.link(slot.index, left, right);
        if let Err(error) = order.insert(&records, slot.index, 0, 1, id, left, right) {
            order.unlink(slot.index, left, right);
            order.remove(id, 1);
            self.remove_last_item(slot);
            (self.file_order, self.max_counter) = saved;
            for slot in new_slots.into_iter().flatten() {
                self.used_slots.remove(&slot);
            }
            return Err(OpError::Damaged(error));
        }
        if order.take_moved() {
            let items = self.item_refs(node);
            let node = self.layer_id(node);
            return Ok((slot, vec![PageChange::NodeReset { node, items }]));
        }
        let index = self.shown_index(node, id);
        let node = self.layer_id(node);
        let shown = match self.item(slot).and_then(|item| item.value.as_ref()) {
            Some(ItemValue::Stroke(_)) => PageChange::StrokeAdd { node, index, slot },
            Some(ItemValue::Highlight(_)) => PageChange::HighlightAdd { node, index, slot },
            Some(ItemValue::Group(child)) => PageChange::NodeAdd {
                parent: node,
                index,
                node: self.layer_id(*child),
            },
            _ => PageChange::TextItemAdd { node, index, slot },
        };
        Ok((slot, vec![shown]))
    }

    /// the number of items a node shows before the element `id`
    fn shown_index(&self, node: CrdtId, id: CrdtId) -> usize {
        let records = ItemRecords(&self.items);
        self.sequences
            .get(&node.key())
            .and_then(|order| order.before(&records, id))
            .map_or(0, |counts| {
                usize::try_from(counts.visible).unwrap_or(usize::MAX)
            })
    }

    /// remove the item `add_item` just added
    fn remove_last_item(&mut self, slot: Slot) {
        if let Some(Some(item)) = self.items.get(slot.index as usize) {
            self.values.remove(super::item_value_ids(item));
            let (id, seq) = (item.id, item.seq);
            let (class, first, second) = crate::files::page::ids::item_rank(item.parent, id);
            self.by_id.remove(&id.key());
            self.blocks.remove(&(class, first, second, seq));
        }
        if slot.index as usize == self.items.len().saturating_sub(1) {
            self.items.pop();
        } else if let Some(entry) = self.items.get_mut(slot.index as usize) {
            *entry = None;
        }
    }

    fn erase(&mut self, ids: &[CrdtId]) -> Result<Vec<PageChange>, OpError> {
        let mut slots = Vec::with_capacity(ids.len());
        for id in ids {
            slots.push(self.slot_of(*id).ok_or(OpError::ItemNotFound(*id))?);
        }
        let mut changes = Vec::new();
        let regroup = slots.iter().any(|slot| self.places_node(*slot));
        for slot in slots {
            let Some(item) = self.item(slot) else {
                continue;
            };
            if !item.live() {
                continue;
            }
            let (node, id) = (item.parent, item.id);
            let index = self.shown_index(node, id);
            self.rewrite_item(slot, |item| {
                item.value = None;
                item.deleted_length = 1;
            });
            let records = ItemRecords(&self.items);
            if let Some(order) = self.sequences.get_mut(&node.key()) {
                order.recount(&records, slot.index);
            }
            changes.push(PageChange::ItemRemove {
                node: self.layer_id(node),
                index,
            });
        }
        if regroup {
            self.find_groups();
        }
        Ok(changes)
    }

    fn add_layer(
        &mut self,
        node: CrdtId,
        label: &str,
        label_timestamp: CrdtId,
        item: (CrdtId, CrdtId, CrdtId),
    ) -> Result<Vec<PageChange>, OpError> {
        let placed = self
            .items
            .iter()
            .flatten()
            .any(|held| matches!(held.value, Some(ItemValue::Group(found)) if found == node));
        if node == CrdtId::END
            || self.has_node(node)
            || self.tree_nodes.contains_key(&node.key())
            || placed
        {
            return Err(OpError::Taken(node));
        }
        // the one step that can fail goes first
        let (_, placed) = self.insert_item(
            CrdtId::ROOT,
            ItemKind::Group,
            Form::new(ITEM_VERSIONS),
            item,
            ItemValue::Group(node),
        )?;
        let tree = self.add_other(
            Form::new(TREE_VERSIONS),
            OtherBody::Body(BlockBody::SceneTree(SceneTree {
                tree_id: node,
                node_id: CrdtId::END,
                is_update: true,
                parent_id: CrdtId::ROOT,
            })),
        );
        self.trees.entry(node.key()).or_default().push(tree);
        let tree_node = self.add_other(
            Form::new(NODE_VERSIONS),
            OtherBody::Body(BlockBody::TreeNode(TreeNode {
                node_id: node,
                label: LwwValue {
                    timestamp: label_timestamp,
                    value: WireString::new(label),
                },
                visible: LwwValue {
                    timestamp: CrdtId::END,
                    value: true,
                },
                anchor: None,
            })),
        );
        self.tree_nodes
            .entry(node.key())
            .or_default()
            .push(tree_node);
        let mut changes = vec![self.node_set(node)];
        changes.extend(placed);
        Ok(changes)
    }

    fn node_set(&self, node: CrdtId) -> PageChange {
        let (label, visible) = self.node_registers(node);
        PageChange::NodeSet {
            node: self.layer_id(node),
            label: label.map(str::to_owned),
            visible,
        }
    }

    fn write_node(
        &mut self,
        node: CrdtId,
        write: impl Fn(&mut TreeNode),
    ) -> Result<Vec<PageChange>, OpError> {
        let indices = self
            .tree_nodes
            .get(&node.key())
            .cloned()
            .ok_or(OpError::NodeNotFound(node))?;
        for index in indices {
            self.rewrite_other(index, |other| {
                if let OtherBody::Body(BlockBody::TreeNode(found)) = &mut other.body {
                    write(found);
                }
            });
        }
        Ok(vec![self.node_set(node)])
    }

    /// write the width setting and the width, each as its stamp and value
    fn write_text_width(
        &mut self,
        (timestamp, value): (CrdtId, u8),
        (width_timestamp, width): (CrdtId, f32),
    ) -> Result<Vec<PageChange>, OpError> {
        let setting = LwwValue { timestamp, value };
        let width = LwwValue {
            timestamp: width_timestamp,
            value: width,
        };
        let text = self.text.as_ref().ok_or(OpError::NoText)?.block;
        if let Some(index) = self.scene_info.first().copied() {
            self.rewrite_other(index, |other| {
                if let OtherBody::Body(BlockBody::SceneInfo(info)) = &mut other.body {
                    let newer = info.text_width_setting.is_none_or(|held| {
                        second_is_newer(&held, &setting, |one, other| one > other)
                    });
                    if newer {
                        info.text_width_setting = Some(setting);
                        info.fill_as_tablet();
                    }
                }
            });
        } else {
            let mut info = SceneInfo::new(LwwValue {
                timestamp: CrdtId::END,
                value: CrdtId::END,
            });
            info.text_width_setting = Some(setting);
            info.fill_as_tablet();
            let index = self.add_other(
                Form::new(SCENE_INFO_VERSIONS),
                OtherBody::Body(BlockBody::SceneInfo(info)),
            );
            self.scene_info.push(index);
        }
        self.rewrite_other(text, |other| {
            if let OtherBody::Text(meta) = &mut other.body
                && second_is_newer(&meta.width_write(), &width, |one, other| {
                    one.to_bits() > other.to_bits()
                })
            {
                meta.stamped_width = Some(width);
                meta.width = width.value;
                meta.pos_x = centered_x(width.value);
            }
        });
        Ok(vec![PageChange::TextReset {
            text: self.text_snapshot(),
        }])
    }

    fn write_current_layer(&mut self, timestamp: CrdtId, layer: CrdtId) -> Vec<PageChange> {
        let write = LwwValue {
            timestamp,
            value: layer,
        };
        if let Some(index) = self.scene_info.first().copied() {
            self.rewrite_other(index, |other| {
                if let OtherBody::Body(BlockBody::SceneInfo(info)) = &mut other.body
                    && second_is_newer(&info.current_layer, &write, |one, other| {
                        one.key() > other.key()
                    })
                {
                    info.current_layer = write;
                }
            });
        } else {
            let index = self.add_other(
                Form::new(SCENE_INFO_VERSIONS),
                OtherBody::Body(BlockBody::SceneInfo(SceneInfo::new(write))),
            );
            self.scene_info.push(index);
        }
        vec![self.scene_change()]
    }

    /// the ids of `items`, each a stroke or highlight that `node` or a node nested in it holds
    pub(crate) fn ids_in(
        &self,
        node: CrdtId,
        items: impl IntoIterator<Item = Slot>,
    ) -> Result<Vec<CrdtId>, OpError> {
        items
            .into_iter()
            .map(|slot| {
                self.item(slot)
                    .filter(|item| {
                        item.is_drawn() && (item.parent == node || self.is_in(item.parent, node))
                    })
                    .map(|item| item.id)
                    .ok_or(OpError::SlotNotFound(slot))
            })
            .collect()
    }

    /// the items a node shows, in order
    pub(crate) fn item_refs(&self, node: CrdtId) -> Vec<Shown> {
        self.shown(node)
            .into_iter()
            .filter_map(|slot| {
                Some(match self.item(slot)?.value.as_ref()? {
                    ItemValue::Stroke(_) => Shown::Stroke(slot),
                    ItemValue::Highlight(_) => Shown::Highlight(slot),
                    ItemValue::Group(child) => Shown::Node(self.layer_id(*child)),
                    ItemValue::Raw(_) => Shown::Text(slot),
                })
            })
            .collect()
    }
}
