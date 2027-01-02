//! where the groups anchored to the typed text are placed
//!
//! A tablet that moves or pastes ink on a page with typed text puts it in a group with an
//! [`Anchor`](crate::files::page::v6::Anchor), and stores its points from there: x from the
//! anchor's `origin_x`, or from the left edge of its character for a kind 1 anchor, and y from
//! the baseline of the line holding the character. On a page with no typed text they are stored
//! where they are.
//!
//! The model holds every coordinate as stored; a page's readers add its node's [`Shift`] and
//! its writers take it off, so an [`EditOp`](crate::files::page::op::EditOp) holds what is
//! stored.

use super::{Bounds, ItemValue, Other, OtherBody, PageModel, RunRecords, newest};
use crate::files::page::editable::PageChange;
use crate::files::page::layout::{Line, finite};
use crate::files::page::v6::{BlockBody, CrdtId, IdKey, LwwValue, Rectangle};
use std::collections::BTreeMap;

/// how far from its stored coordinates something is placed
#[derive(Debug, Clone, Copy, PartialEq)]
pub(crate) struct Shift {
    x: f64,
    y: f64,
}

#[expect(
    clippy::cast_possible_truncation,
    reason = "a coordinate is stored as an f32, so it is off by half its last place at most"
)]
fn moved(coordinate: f32, by: f64) -> f32 {
    (f64::from(coordinate) + by) as f32
}

impl Shift {
    /// the shift of what is placed where it is stored
    pub(crate) const NONE: Self = Self { x: 0.0, y: 0.0 };

    pub(crate) fn is_none(self) -> bool {
        self == Self::NONE
    }

    /// both shifts, or 0 where together they go past any coordinate
    fn plus(self, other: Self) -> Self {
        Self {
            x: finite(self.x + other.x),
            y: finite(self.y + other.y),
        }
    }

    /// this shift from where `other` places things
    pub(crate) fn less(self, other: Self) -> Self {
        Self {
            x: self.x - other.x,
            y: self.y - other.y,
        }
    }

    /// `x` and `y` moved, their bits kept by no shift
    pub(crate) fn point(self, x: f32, y: f32) -> (f32, f32) {
        if self.is_none() {
            (x, y)
        } else {
            (moved(x, self.x), moved(y, self.y))
        }
    }

    /// move encoded points of `size` bytes each, whose x and y come first in either encoding
    pub(crate) fn encoded(self, points: &mut [u8], size: usize) {
        if self.is_none() {
            return;
        }
        for point in points.chunks_exact_mut(size) {
            if let Some((place, _)) = point.split_first_chunk_mut::<8>() {
                let [x_0, x_1, x_2, x_3, y_0, y_1, y_2, y_3] = *place;
                let (x, y) = self.point(
                    f32::from_le_bytes([x_0, x_1, x_2, x_3]),
                    f32::from_le_bytes([y_0, y_1, y_2, y_3]),
                );
                let ([x_0, x_1, x_2, x_3], [y_0, y_1, y_2, y_3]) =
                    (x.to_le_bytes(), y.to_le_bytes());
                *place = [x_0, x_1, x_2, x_3, y_0, y_1, y_2, y_3];
            }
        }
    }

    /// `bounds` moved, which are the bounds of the points moved, as rounding keeps their order
    pub(crate) fn bounds(self, bounds: Bounds) -> Bounds {
        let (min_x, min_y) = self.point(bounds.min_x, bounds.min_y);
        let (max_x, max_y) = self.point(bounds.max_x, bounds.max_y);
        Bounds {
            min_x,
            min_y,
            max_x,
            max_y,
        }
    }

    pub(crate) fn rectangle(self, rectangle: Rectangle) -> Rectangle {
        if self.is_none() {
            rectangle
        } else {
            Rectangle {
                x: rectangle.x + self.x,
                y: rectangle.y + self.y,
                ..rectangle
            }
        }
    }
}

/// what an anchored node's registers say of its place
#[derive(Debug, Clone, Copy)]
struct Anchored {
    id: CrdtId,
    origin_x: f64,
    /// whether its x is from its character, as a kind 1 anchor's is
    from_character: bool,
}

/// a shown node that is anchored or nested in one that is
#[derive(Debug, Clone, Copy)]
struct Group {
    node: CrdtId,
    parent: CrdtId,
    anchor: Option<Anchored>,
}

/// the places of a page's anchored groups, empty on a page without any
#[derive(Debug, Clone, Default)]
pub(crate) struct Placement {
    /// each after the one it is nested in
    groups: Vec<Group>,
    /// the nodes placed elsewhere than stored
    shifts: BTreeMap<IdKey, Shift>,
    /// whether an edit since may have moved a group
    stale: bool,
}

impl PageModel {
    /// how far from their stored coordinates the items of `node` are placed
    pub(crate) fn shift_of(&self, node: CrdtId) -> Shift {
        if self.placement.shifts.is_empty() {
            return Shift::NONE;
        }
        self.placement
            .shifts
            .get(&node.key())
            .copied()
            .unwrap_or(Shift::NONE)
    }

    /// the newest anchor of a node
    // its threshold is left out, as it changes nothing
    fn anchor_of(&self, node: CrdtId) -> Option<Anchored> {
        let mut id: Option<LwwValue<IdKey>> = None;
        let mut kind: Option<LwwValue<u8>> = None;
        let mut origin_x: Option<LwwValue<f32>> = None;
        for index in self.tree_nodes.get(&node.key()).into_iter().flatten() {
            if let Some(Other {
                body: OtherBody::Body(BlockBody::TreeNode(found)),
                ..
            }) = self.other(*index)
                && let Some(anchor) = &found.anchor
            {
                id = newest(id, Some(anchor.id.keyed()));
                kind = newest(kind, Some(anchor.kind));
                origin_x = newest(origin_x, Some(anchor.origin_x));
            }
        }
        Some(Anchored {
            id: id?.value.id(),
            origin_x: finite(f64::from(origin_x?.value)),
            from_character: kind?.value == 1,
        })
    }

    /// find the anchored groups, to [place](Self::place_groups) after
    pub(crate) fn find_groups(&mut self) {
        let mut groups: Vec<Group> = Vec::new();
        // each node to walk, with its parent and whether that one is in `groups`
        let mut unwalked = vec![(CrdtId::ROOT, CrdtId::END, false)];
        while let Some((node, parent, nested)) = unwalked.pop() {
            let anchor = self.anchor_of(node);
            let held = nested || anchor.is_some();
            if held {
                groups.push(Group {
                    node,
                    parent,
                    anchor,
                });
            }
            unwalked.extend(
                self.child_nodes(node)
                    .into_iter()
                    .map(|child| (child, node, held)),
            );
        }
        self.placement.groups = groups;
        self.placement.stale = true;
    }

    /// have the next [`place_groups`](Self::place_groups) look again at where the lines are
    pub(crate) const fn unplace_groups(&mut self) {
        self.placement.stale = true;
    }

    /// whether a group is anchored to `character`
    pub(crate) fn anchors_to(&self, character: CrdtId) -> bool {
        self.placement
            .groups
            .iter()
            .any(|group| group.anchor.is_some_and(|anchor| anchor.id == character))
    }

    /// place the anchored groups by the typed text as it is, and return those that moved
    // apart from the edits, so that a replay of many lays the text out once
    pub(crate) fn place_groups(&mut self) -> Vec<CrdtId> {
        if !std::mem::take(&mut self.placement.stale) {
            return Vec::new();
        }
        if self.placement.groups.is_empty() || self.text.is_none() {
            self.placement.shifts.clear();
            return Vec::new();
        }
        let mut lines: Vec<Line> = Vec::new();
        self.each_line(|line| lines.push(line));
        let from_characters =
            |group: &Group| group.anchor.is_some_and(|anchor| anchor.from_character);
        let edges = if self.placement.groups.iter().any(from_characters) {
            self.left_edges(&lines)
        } else {
            Vec::new()
        };
        let mut shifts: BTreeMap<IdKey, Shift> = BTreeMap::new();
        let mut moved = Vec::new();
        for group in &self.placement.groups {
            let own = group.anchor.map_or(Shift::NONE, |anchor| {
                self.anchor_shift(anchor, &lines, &edges)
            });
            // not measured: a group nested in another is placed from there
            let around = shifts.get(&group.parent.key()).copied();
            let shift = own.plus(around.unwrap_or(Shift::NONE));
            if shift != self.shift_of(group.node) {
                moved.push(group.node);
            }
            if !shift.is_none() {
                shifts.insert(group.node.key(), shift);
            }
        }
        self.placement.shifts = shifts;
        moved
    }

    /// how far `anchor` moves its group, on a page whose text has `lines` and `edges`, the left
    /// edge before each character if any anchor is from its character
    fn anchor_shift(&self, anchor: Anchored, lines: &[Line], edges: &[f64]) -> Shift {
        let before = match anchor.id {
            CrdtId::FIRST_LINE => lines.first().map(|line| line.start),
            CrdtId::LAST_LINE => lines.last().map(|line| line.start),
            id => self.text_before(id),
        };
        let line = before.and_then(|before| {
            let after = lines.partition_point(|line| line.start <= before);
            lines.get(after.checked_sub(1)?)
        });
        // the one kind 1 anchor measured had its text's left edge as `origin_x`, so it does not
        // say whether that is added
        let left = before
            .filter(|_| anchor.from_character)
            .and_then(|before| edges.get(usize::try_from(before).ok()?));
        Shift {
            x: left.copied().unwrap_or(anchor.origin_x),
            // not measured: an anchor to an id the text lacks moves its group across alone
            y: line.map_or(0.0, Line::baseline),
        }
    }

    /// the characters shown before `id`, a character of the typed text, shown or erased
    // so an erased character is on its line, or on the next one if its line was erased whole
    fn text_before(&self, id: CrdtId) -> Option<u64> {
        let first = self.run(self.run_holding(id)?)?.id;
        let order = &self.text.as_ref()?.order;
        let held = order.at_or_before(first, id)?;
        Some(order.before(&RunRecords(&self.runs), held)?.visible)
    }

    /// the changes that show `nodes` where they are now
    pub(crate) fn moved_changes(&self, nodes: Vec<CrdtId>) -> Vec<PageChange> {
        nodes
            .into_iter()
            .map(|node| PageChange::NodeReset {
                node: self.layer_id(node),
                items: self.item_refs(node),
            })
            .collect()
    }

    /// whether an item places a node
    pub(crate) fn places_node(&self, slot: super::Slot) -> bool {
        matches!(
            self.item(slot).and_then(|item| item.value.as_ref()),
            Some(ItemValue::Group(_))
        )
    }
}
