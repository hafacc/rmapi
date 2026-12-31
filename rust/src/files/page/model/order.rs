//! the order of one sequence, kept equal to what [`toposort`] gives

use super::tree::{Counts, Handle, Piece, Tree};
pub(crate) use crate::files::page::scene::offset_id;
use crate::files::page::scene::{
    InsertRank, ResolveError, Sequence, check_overlaps, concurrent_insert_rank,
};
use crate::files::page::v6::{CrdtId, IdKey};
use std::cmp::Reverse;
use std::collections::hash_map::Entry;
use std::collections::{BTreeMap, BTreeSet, BinaryHeap, HashMap, HashSet};
use std::ops::Bound;

/// the most elements in a piece
pub(crate) const MAX_PIECE: u64 = 128;
/// the most elements a local re-sort places before the whole sequence is sorted instead
const RESORT_LIMIT: usize = 4096;
/// the most pieces searched back for a point where the ready set is known
const WALK_LIMIT: usize = 64;

/// a record as an order sees it
#[derive(Debug, Clone, Copy)]
pub(crate) struct RecordInfo {
    /// its first id
    pub(crate) id: CrdtId,
    /// the number of ids it takes
    pub(crate) span: u64,
    /// the neighbors it was inserted between
    pub(crate) left: CrdtId,
    pub(crate) right: CrdtId,
}

/// the records an order reads
pub(crate) trait Records {
    fn info(&self, record: u32) -> Option<RecordInfo>;
    /// the counts of the ids `start..start + len` of a record
    fn counts(&self, record: u32, start: u64, len: u64) -> Counts;
}

/// ids of a sequence the sort places in a row, and the record that holds them
// a live record's ids are cut only where another names one, so they sort as one id each would
#[derive(Debug, Clone, Copy)]
struct Element {
    /// the first id
    id: CrdtId,
    record: u32,
    /// the first id's offset in the record
    offset: u64,
    /// the number of ids
    len: u64,
}

impl Element {
    const fn one(id: CrdtId, record: u32, offset: u64) -> Self {
        Self {
            id,
            record,
            offset,
            len: 1,
        }
    }

    const fn last(&self) -> CrdtId {
        offset_id(self.id, self.len.saturating_sub(1))
    }
}

/// how far `id` is past `start`, if they share an author
fn distance(start: CrdtId, id: CrdtId) -> Option<u64> {
    (start.author == id.author)
        .then(|| id.counter.checked_sub(start.counter))
        .flatten()
}

const fn rank(id: CrdtId) -> InsertRank {
    concurrent_insert_rank(id)
}

#[derive(Debug, Clone)]
pub(crate) struct Order {
    sequence: Sequence,
    tree: Tree,
    /// each piece by its first id
    by_id: BTreeMap<IdKey, Handle>,
    /// the ready-set width before anything is placed
    initial_width: u32,
    /// the records with elements whose stated left neighbor is an id
    by_left: BTreeSet<(IdKey, u32)>,
    /// the records with elements whose stated right neighbor is an id
    by_right: BTreeSet<(IdKey, u32)>,
    /// the records with elements inserted at the start
    starts: BTreeSet<u32>,
    /// whether an insert since [`take_moved`](Order::take_moved) may have moved other elements
    moved: bool,
}

/// a record to build a sequence from, and whether every id of it is an element
#[derive(Debug, Clone, Copy)]
pub(crate) struct Member {
    pub(crate) record: u32,
    pub(crate) dense: bool,
}

impl Order {
    pub(crate) fn empty(sequence: Sequence) -> Self {
        Self {
            sequence,
            tree: Tree::default(),
            by_id: BTreeMap::new(),
            initial_width: 0,
            by_left: BTreeSet::new(),
            by_right: BTreeSet::new(),
            starts: BTreeSet::new(),
            moved: false,
        }
    }

    /// whether an insert since the last call may have moved elements other than its own
    pub(crate) fn take_moved(&mut self) -> bool {
        std::mem::take(&mut self.moved)
    }

    /// the order of `members`
    pub(crate) fn build(
        sequence: Sequence,
        records: &impl Records,
        members: &[Member],
    ) -> Result<Self, ResolveError> {
        let mut infos = Vec::with_capacity(members.len());
        for member in members {
            if let Some(info) = records.info(member.record) {
                infos.push((*member, info));
            }
        }
        check_overlaps(sequence, infos.iter().map(|(_, info)| (info.id, info.span)))?;
        // only an erased record of more than one id keeps ids other than its first
        let named: BTreeSet<IdKey> = if infos
            .iter()
            .any(|(member, info)| !member.dense && info.span > 1)
        {
            infos
                .iter()
                .flat_map(|(_, info)| [info.left, info.right])
                .filter(|id| *id != CrdtId::END)
                .map(CrdtId::key)
                .collect()
        } else {
            BTreeSet::new()
        };
        // where a live record is cut: at each id named as a right neighbor, and after each
        // named as a left one
        let cuts: BTreeSet<IdKey> = if infos
            .iter()
            .any(|(member, info)| member.dense && info.span > 1)
        {
            infos
                .iter()
                .flat_map(|(_, info)| {
                    [
                        (info.right != CrdtId::END).then_some(info.right),
                        (info.left != CrdtId::END).then(|| offset_id(info.left, 1)),
                    ]
                })
                .flatten()
                .map(CrdtId::key)
                .collect()
        } else {
            BTreeSet::new()
        };
        let mut elements = Vec::with_capacity(infos.len());
        for (member, info) in &infos {
            if info.span == 0 {
                continue;
            }
            let last = offset_id(info.id, info.span.saturating_sub(1));
            let inner = (Bound::Excluded(info.id.key()), Bound::Included(last.key()));
            if member.dense {
                let mut start = 0;
                for key in cuts.range(inner) {
                    let offset = distance(info.id, key.id()).unwrap_or_default();
                    elements.push(Element {
                        id: offset_id(info.id, start),
                        record: member.record,
                        offset: start,
                        len: offset.saturating_sub(start),
                    });
                    start = offset;
                }
                elements.push(Element {
                    id: offset_id(info.id, start),
                    record: member.record,
                    offset: start,
                    len: info.span.saturating_sub(start),
                });
            } else {
                elements.push(Element::one(info.id, member.record, 0));
                for key in named.range(inner) {
                    elements.push(Element::one(
                        key.id(),
                        member.record,
                        distance(info.id, key.id()).unwrap_or_default(),
                    ));
                }
            }
        }
        elements.sort_unstable_by_key(|element| element.id.key());
        let mut order = Self::empty(sequence);
        let linked = infos.iter().filter(|(_, info)| info.span > 0);
        order.starts = linked
            .clone()
            .filter(|(_, info)| info.left == CrdtId::END)
            .map(|(member, _)| member.record)
            .collect();
        order.by_left = linked
            .clone()
            .filter(|(_, info)| info.left != CrdtId::END)
            .map(|(member, info)| (info.left.key(), member.record))
            .collect();
        order.by_right = linked
            .filter(|(_, info)| info.right != CrdtId::END)
            .map(|(member, info)| (info.right.key(), member.record))
            .collect();
        order.lay_out(records, &elements)?;
        Ok(order)
    }

    /// sort `elements`, given in id order, and make that the order
    fn lay_out(
        &mut self,
        records: &impl Records,
        elements: &[Element],
    ) -> Result<(), ResolveError> {
        let (placed, initial_width) = sort_elements(self.sequence, records, elements)?;
        let mut pieces: Vec<Piece> = Vec::new();
        for (index, rest, width) in placed {
            let Some(element) = elements.get(index) else {
                continue;
            };
            // an element's next id is all the sort readies while it places the element
            let inner = rest.saturating_add(1);
            for offset in 0..element.len {
                let one = Element::one(
                    offset_id(element.id, offset),
                    element.record,
                    element.offset.saturating_add(offset),
                );
                let after = if offset.saturating_add(1) == element.len {
                    width
                } else {
                    inner
                };
                extend_pieces(&mut pieces, &one, after);
            }
        }
        for piece in &mut pieces {
            piece.counts = records.counts(piece.record, piece.start, piece.len);
        }
        let (tree, handles) = Tree::from_pieces(&pieces);
        self.tree = tree;
        self.by_id = pieces
            .iter()
            .zip(handles)
            .map(|(piece, handle)| (piece.id.key(), handle))
            .collect();
        self.initial_width = initial_width;
        Ok(())
    }

    /// sort every element again, leaving the order as it was on failure
    fn resort(&mut self, records: &impl Records) -> Result<(), ResolveError> {
        let mut elements = Vec::with_capacity(usize::try_from(self.len()).unwrap_or(0));
        for (key, handle) in &self.by_id {
            let Some(piece) = self.tree.piece(*handle) else {
                continue;
            };
            for offset in 0..piece.len {
                elements.push(Element::one(
                    offset_id(key.id(), offset),
                    piece.record,
                    piece.start.saturating_add(offset),
                ));
            }
        }
        let saved = (self.tree.clone(), self.by_id.clone(), self.initial_width);
        let laid = self.lay_out(records, &elements);
        if laid.is_err() {
            (self.tree, self.by_id, self.initial_width) = saved;
        }
        laid
    }

    pub(crate) fn link(&mut self, record: u32, left: CrdtId, right: CrdtId) {
        if left == CrdtId::END {
            self.starts.insert(record);
        } else {
            self.by_left.insert((left.key(), record));
        }
        if right != CrdtId::END {
            self.by_right.insert((right.key(), record));
        }
    }

    pub(crate) fn unlink(&mut self, record: u32, left: CrdtId, right: CrdtId) {
        if left == CrdtId::END {
            self.starts.remove(&record);
        }
        self.by_left.remove(&(left.key(), record));
        self.by_right.remove(&(right.key(), record));
    }

    /// the number of elements
    pub(crate) fn len(&self) -> u64 {
        self.tree.total().elements
    }

    pub(crate) fn total(&self) -> Counts {
        self.tree.total()
    }

    /// every piece, in order
    pub(crate) fn pieces(&self) -> impl Iterator<Item = (CrdtId, &Piece)> + Clone + '_ {
        let mut next = self.tree.first();
        std::iter::from_fn(move || {
            let handle = next?;
            next = self.tree.next(handle);
            let piece = self.tree.piece(handle)?;
            Some((piece.id, piece))
        })
    }

    /// every element's id, in order
    pub(crate) fn ids(&self) -> Vec<CrdtId> {
        let mut out = Vec::new();
        for (first, piece) in self.pieces() {
            for offset in 0..piece.len {
                out.push(offset_id(first, offset));
            }
        }
        out
    }

    /// the piece holding the element `id`, and how far into it the element is
    fn lookup(&self, id: CrdtId) -> Option<(Handle, Piece, u64)> {
        let (key, handle) = self.by_id.range(..=id.key()).next_back()?;
        let piece = *self.tree.piece(*handle)?;
        let offset = distance(key.id(), id)?;
        (offset < piece.len).then_some((*handle, piece, offset))
    }

    /// the last element from `first`, the first id of the record that also holds `id`, up to `id`
    pub(crate) fn at_or_before(&self, first: CrdtId, id: CrdtId) -> Option<CrdtId> {
        let (key, handle) = self.by_id.range(first.key()..=id.key()).next_back()?;
        let last = self.tree.piece(*handle)?.len.saturating_sub(1);
        Some(offset_id(key.id(), distance(key.id(), id)?.min(last)))
    }

    /// whether `id` is an element
    pub(crate) fn contains(&self, id: CrdtId) -> bool {
        self.lookup(id).is_some()
    }

    /// the record holding the element `id`, and its offset there
    pub(crate) fn record_of(&self, id: CrdtId) -> Option<(u32, u64)> {
        let (_, piece, offset) = self.lookup(id)?;
        Some((piece.record, piece.start.saturating_add(offset)))
    }

    /// the number of elements before `id`
    pub(crate) fn position(&self, id: CrdtId) -> Option<u64> {
        let (handle, _, offset) = self.lookup(id)?;
        Some(self.tree.before(handle).elements.saturating_add(offset))
    }

    /// the counts of the elements before `id`
    pub(crate) fn before(&self, records: &impl Records, id: CrdtId) -> Option<Counts> {
        let (handle, piece, offset) = self.lookup(id)?;
        Some(
            self.tree
                .before(handle)
                .plus(records.counts(piece.record, piece.start, offset)),
        )
    }

    /// the element where the running total of `metric` reaches `target`, and how far into it
    pub(crate) fn find(
        &self,
        records: &impl Records,
        metric: impl Fn(&Counts) -> u64,
        target: u64,
    ) -> Option<(CrdtId, u64)> {
        let (handle, mut rest) = self.tree.find(&metric, target)?;
        let piece = *self.tree.piece(handle)?;
        let first = piece.id;
        for offset in 0..piece.len {
            let own = metric(&records.counts(piece.record, piece.start.saturating_add(offset), 1));
            if rest < own {
                return Some((offset_id(first, offset), rest));
            }
            rest = rest.saturating_sub(own);
        }
        None
    }

    /// the element at `index`
    pub(crate) fn at(&self, index: u64) -> Option<CrdtId> {
        let (handle, offset) = self.tree.find(|counts| counts.elements, index)?;
        Some(offset_id(self.tree.piece(handle)?.id, offset))
    }

    pub(crate) fn first(&self) -> Option<CrdtId> {
        Some(self.tree.piece(self.tree.first()?)?.id)
    }

    pub(crate) fn last(&self) -> Option<CrdtId> {
        let piece = self.tree.piece(self.tree.last()?)?;
        Some(offset_id(piece.id, piece.len.saturating_sub(1)))
    }

    /// the element just before `id` in the order
    pub(crate) fn element_before(&self, id: CrdtId) -> Option<CrdtId> {
        let (handle, _, offset) = self.lookup(id)?;
        if offset > 0 {
            Some(CrdtId::new(id.author, id.counter.saturating_sub(1)))
        } else {
            let piece = self.tree.piece(self.tree.prev(handle)?)?;
            Some(offset_id(piece.id, piece.len.saturating_sub(1)))
        }
    }

    /// the elements from `first` to `last` inclusive, as runs of a first id, a length and a record
    pub(crate) fn between(&self, first: CrdtId, last: CrdtId) -> Vec<(CrdtId, u64, u32)> {
        let mut out = Vec::new();
        let (Some((mut handle, mut piece, mut from)), Some((last_handle, _, last_offset))) =
            (self.lookup(first), self.lookup(last))
        else {
            return out;
        };
        if self.position(first) > self.position(last) {
            return out;
        }
        loop {
            let to = if handle == last_handle {
                last_offset.saturating_add(1)
            } else {
                piece.len
            };
            if to > from {
                out.push((
                    offset_id(piece.id, from),
                    to.saturating_sub(from),
                    piece.record,
                ));
            }
            if handle == last_handle {
                return out;
            }
            let Some(next) = self.tree.next(handle) else {
                return out;
            };
            let Some(next_piece) = self.tree.piece(next) else {
                return out;
            };
            handle = next;
            piece = *next_piece;
            from = 0;
        }
    }

    /// the record's element just before `id`, by id
    fn chain_prev(&self, id: CrdtId) -> Option<CrdtId> {
        let (_, piece, offset) = self.lookup(id)?;
        if offset > 0 {
            Some(CrdtId::new(id.author, id.counter.saturating_sub(1)))
        } else {
            let (_, handle) = self.by_id.range(..piece.id.key()).next_back()?;
            let before = self.tree.piece(*handle)?;
            (before.record == piece.record)
                .then(|| offset_id(before.id, before.len.saturating_sub(1)))
        }
    }

    fn chain_next(&self, id: CrdtId) -> Option<CrdtId> {
        let (_, piece, offset) = self.lookup(id)?;
        if offset.saturating_add(1) < piece.len {
            return Some(offset_id(id, 1));
        }
        let (_, handle) = self
            .by_id
            .range((Bound::Excluded(piece.id.key()), Bound::Unbounded))
            .next()?;
        let after = self.tree.piece(*handle)?;
        (after.record == piece.record).then_some(after.id)
    }

    fn first_of(&self, records: &impl Records, record: u32) -> Option<CrdtId> {
        let info = records.info(record)?;
        let (_, handle) = self.by_id.range(info.id.key()..).next()?;
        let piece = self.tree.piece(*handle)?;
        (piece.record == record).then_some(piece.id)
    }

    fn last_of(&self, records: &impl Records, record: u32) -> Option<CrdtId> {
        let info = records.info(record)?;
        let end = offset_id(info.id, info.span.saturating_sub(1));
        let (_, handle) = self.by_id.range(info.id.key()..=end.key()).next_back()?;
        let piece = self.tree.piece(*handle)?;
        (piece.record == record).then(|| offset_id(piece.id, piece.len.saturating_sub(1)))
    }

    /// the elements that must be placed before `id`, each once
    fn preds(&self, records: &impl Records, id: CrdtId) -> Vec<CrdtId> {
        let mut out = Vec::new();
        if let Some(previous) = self.chain_prev(id) {
            out.push(previous);
        } else if let Some((record, _)) = self.record_of(id)
            && let Some(info) = records.info(record)
            && info.left != CrdtId::END
        {
            out.push(info.left);
        }
        for (_, record) in self.by_right.range((id.key(), 0)..=(id.key(), u32::MAX)) {
            out.extend(self.last_of(records, *record));
        }
        out.sort_unstable_by_key(|id| id.key());
        out.dedup();
        out
    }

    /// the elements that must be placed after `id`, each once
    fn succs(&self, records: &impl Records, id: CrdtId) -> Vec<CrdtId> {
        let mut out = Vec::new();
        if let Some(next) = self.chain_next(id) {
            out.push(next);
        } else if let Some((record, _)) = self.record_of(id)
            && let Some(info) = records.info(record)
            && info.right != CrdtId::END
        {
            out.push(info.right);
        }
        for (_, record) in self.by_left.range((id.key(), 0)..=(id.key(), u32::MAX)) {
            out.extend(self.first_of(records, *record));
        }
        out.sort_unstable_by_key(|id| id.key());
        out.dedup();
        out
    }

    /// the first element after `id` that must come after it
    // the one right neighbor a new item after `id` can state, see docs/crdt.md §5.1.2
    pub(crate) fn follower(&self, records: &impl Records, id: CrdtId) -> Option<CrdtId> {
        self.succs(records, id)
            .into_iter()
            .filter_map(|next| Some((self.position(next)?, next.key())))
            .min()
            .map(|(_, next)| next.id())
    }

    /// the ready-set width after the first `prefix` elements
    fn width_at(&self, prefix: u64) -> u32 {
        if prefix == 0 {
            return self.initial_width;
        }
        let Some((handle, offset)) = self
            .tree
            .find(|counts| counts.elements, prefix.saturating_sub(1))
        else {
            return 0;
        };
        self.tree.piece(handle).map_or(0, |piece| {
            if offset.saturating_add(1) == piece.len {
                piece.last_width
            } else {
                piece.inner_width
            }
        })
    }

    /// set the width after the first `prefix` elements
    fn set_width_at(&mut self, records: &impl Records, prefix: u64, width: u32) {
        if prefix == 0 {
            self.initial_width = width;
            return;
        }
        self.split_at(records, prefix);
        if let Some((handle, _)) = self
            .tree
            .find(|counts| counts.elements, prefix.saturating_sub(1))
            && let Some(mut piece) = self.tree.piece(handle).copied()
        {
            piece.last_width = width;
            self.tree.set_piece(handle, piece);
        }
    }

    /// make `index` the first element of a piece
    fn split_at(&mut self, records: &impl Records, index: u64) {
        if let Some((handle, offset)) = self.tree.find(|counts| counts.elements, index)
            && offset > 0
        {
            self.split_piece(records, handle, offset);
        }
    }

    /// split a piece before its element `offset`, returning the second part
    fn split_piece(
        &mut self,
        records: &impl Records,
        handle: Handle,
        offset: u64,
    ) -> Option<Handle> {
        let piece = *self.tree.piece(handle)?;
        if offset == 0 || offset >= piece.len {
            return None;
        }
        let left = Piece {
            len: offset,
            last_width: piece.inner_width,
            counts: records.counts(piece.record, piece.start, offset),
            ..piece
        };
        let rest = piece.len.saturating_sub(offset);
        let right = Piece {
            id: offset_id(piece.id, offset),
            start: piece.start.saturating_add(offset),
            len: rest,
            counts: records.counts(piece.record, piece.start.saturating_add(offset), rest),
            ..piece
        };
        self.tree.set_piece(handle, left);
        let second = self.tree.insert_after(Some(handle), right);
        self.by_id.insert(right.id.key(), second);
        Some(second)
    }

    /// recount the pieces of `record`
    pub(crate) fn recount(&mut self, records: &impl Records, record: u32) {
        let Some(info) = records.info(record) else {
            return;
        };
        let end = offset_id(info.id, info.span.saturating_sub(1));
        let handles: Vec<Handle> = self
            .by_id
            .range(info.id.key()..=end.key())
            .map(|(_, handle)| *handle)
            .collect();
        for handle in handles {
            if let Some(mut piece) = self.tree.piece(handle).copied()
                && piece.record == record
            {
                piece.counts = records.counts(record, piece.start, piece.len);
                self.tree.set_piece(handle, piece);
            }
        }
    }

    /// make the element `id` the first of its piece
    pub(crate) fn split_before(&mut self, records: &impl Records, id: CrdtId) {
        if let Some((handle, _, inner)) = self.lookup(id) {
            self.split_piece(records, handle, inner);
        }
    }

    /// move the elements of `record` from `offset` on to `target`
    // the caller splits pieces at the target's ends first, and recounts after if counts change
    pub(crate) fn rehome(&mut self, records: &impl Records, record: u32, offset: u64, target: u32) {
        let Some(info) = records.info(target) else {
            return;
        };
        let end = offset_id(info.id, info.span.saturating_sub(1));
        for (_, handle) in self.by_id.range(info.id.key()..=end.key()) {
            self.tree.relabel(*handle, record, target, offset);
        }
    }

    /// make `id`, an id of `record`, an element
    pub(crate) fn materialize(
        &mut self,
        records: &impl Records,
        record: u32,
        id: CrdtId,
    ) -> Result<(), ResolveError> {
        let info = records.info(record).ok_or(ResolveError::Cycle {
            sequence: self.sequence,
        })?;
        let offset = distance(info.id, id).unwrap_or_default();
        let (_, previous) = self
            .by_id
            .range(info.id.key()..id.key())
            .next_back()
            .map(|(key, handle)| (key.id(), *handle))
            .ok_or(ResolveError::Cycle {
                sequence: self.sequence,
            })?;
        let before = self
            .tree
            .piece(previous)
            .copied()
            .ok_or(ResolveError::Cycle {
                sequence: self.sequence,
            })?;
        let left = offset_id(before.id, before.len.saturating_sub(1));
        let right = self.chain_next(left).unwrap_or(info.right);
        self.insert(records, record, offset, 1, id, left, right)
    }

    /// place `record`'s new elements `start..start + len` between `left` and `right`
    // on failure the caller removes the new elements with `remove`
    #[expect(
        clippy::too_many_arguments,
        reason = "the arguments are the parts of one placement, and are named once"
    )]
    pub(crate) fn insert(
        &mut self,
        records: &impl Records,
        record: u32,
        start: u64,
        len: u64,
        first: CrdtId,
        left: CrdtId,
        right: CrdtId,
    ) -> Result<(), ResolveError> {
        let total = self.len();
        let left_end = if left == CrdtId::END {
            0
        } else {
            self.position(left)
                .ok_or(ResolveError::MissingNeighbor {
                    sequence: self.sequence,
                    item: first,
                    neighbor: left,
                })?
                .saturating_add(1)
        };
        let right_start = if right == CrdtId::END {
            total
        } else {
            self.position(right).ok_or(ResolveError::MissingNeighbor {
                sequence: self.sequence,
                item: first,
                neighbor: right,
            })?
        };
        let disturbed = left_end.min(right_start);
        let width = self.width_at(disturbed);
        let quiet = if left_end == right_start && width <= 1 {
            None
        } else {
            Some(self.quiet_prefix(disturbed))
        };
        let next_old = match quiet {
            Some(Some(prefix)) if prefix < total => self.at(prefix),
            _ => None,
        };
        self.place_after(records, left_end, record, start, len, first, width);
        match quiet {
            None => {
                self.set_width_at(records, left_end, 1);
                self.join_at(left_end);
                Ok(())
            }
            Some(Some(prefix)) => {
                self.moved = true;
                let new = (first, len);
                let mut candidates: Vec<CrdtId> = next_old.into_iter().collect();
                if left_end <= prefix {
                    candidates.push(first);
                }
                if prefix == 0 {
                    candidates.extend(
                        self.starts
                            .iter()
                            .filter_map(|record| self.first_of(records, *record)),
                    );
                    candidates.sort_unstable_by_key(|id| id.key());
                    candidates.dedup();
                }
                if let Some((emitted, initial)) = self.simulate(records, prefix, &candidates, new) {
                    self.replace(records, prefix, &emitted, initial);
                    Ok(())
                } else {
                    self.resort(records)
                }
            }
            Some(None) => {
                self.moved = true;
                self.resort(records)
            }
        }
    }

    /// the last prefix length at or before `prefix` where the ready set is known, if near
    fn quiet_prefix(&self, prefix: u64) -> Option<u64> {
        if prefix == 0 {
            return Some(0);
        }
        let (mut handle, offset) = self
            .tree
            .find(|counts| counts.elements, prefix.saturating_sub(1))?;
        // the prefix that ends just after the element at `offset` of the piece
        let mut end = prefix;
        let mut inner = offset;
        for _ in 0..WALK_LIMIT {
            let piece = *self.tree.piece(handle)?;
            let is_last = inner.saturating_add(1) == piece.len;
            if is_last && piece.last_width <= 1 {
                return Some(end);
            }
            if piece.inner_width <= 1 && piece.len > 1 {
                if !is_last {
                    return Some(end);
                }
                if inner > 0 {
                    return Some(end.saturating_sub(1));
                }
            }
            end = end.saturating_sub(inner.saturating_add(1));
            if end == 0 {
                return Some(0);
            }
            handle = self.tree.prev(handle)?;
            inner = self.tree.piece(handle)?.len.saturating_sub(1);
        }
        None
    }

    /// join the piece that ends the first `prefix` elements with the next, if it continues it
    fn join_at(&mut self, prefix: u64) {
        let Some(found) = prefix
            .checked_sub(1)
            .and_then(|last| self.tree.find(|counts| counts.elements, last))
        else {
            return;
        };
        let (handle, _) = found;
        let Some(next) = self.tree.next(handle) else {
            return;
        };
        let (Some(first), Some(second)) = (
            self.tree.piece(handle).copied(),
            self.tree.piece(next).copied(),
        ) else {
            return;
        };
        let len = first.len.saturating_add(second.len);
        let carries_on = first.record == second.record
            && first.start.checked_add(first.len) == Some(second.start)
            && offset_id(first.id, first.len) == second.id
            && (first.len == 1 || first.inner_width == first.last_width)
            && (second.len == 1 || second.inner_width == first.last_width)
            && len <= MAX_PIECE;
        if carries_on {
            self.tree.remove(next);
            self.by_id.remove(&second.id.key());
            self.tree.set_piece(
                handle,
                Piece {
                    len,
                    inner_width: first.last_width,
                    last_width: second.last_width,
                    counts: first.counts.plus(second.counts),
                    ..first
                },
            );
        }
    }

    /// put new pieces for `record`'s ids `start..start + len` after the first `prefix` elements
    #[expect(
        clippy::too_many_arguments,
        reason = "the arguments are the parts of one placement, and are named once"
    )]
    fn place_after(
        &mut self,
        records: &impl Records,
        prefix: u64,
        record: u32,
        start: u64,
        len: u64,
        first: CrdtId,
        last_width: u32,
    ) {
        let mut after = if prefix == 0 {
            None
        } else {
            self.split_at(records, prefix);
            self.tree
                .find(|counts| counts.elements, prefix.saturating_sub(1))
                .map(|(handle, _)| handle)
        };
        let mut placed = 0;
        while placed < len {
            let size = (len.saturating_sub(placed)).min(MAX_PIECE);
            let end = placed.saturating_add(size);
            let piece = Piece {
                id: offset_id(first, placed),
                record,
                start: start.saturating_add(placed),
                len: size,
                inner_width: 1,
                last_width: if end == len { last_width } else { 1 },
                counts: records.counts(record, start.saturating_add(placed), size),
            };
            let handle = self.tree.insert_after(after, piece);
            self.by_id.insert(piece.id.key(), handle);
            after = Some(handle);
            placed = end;
        }
    }

    /// remove the elements `first..first + len`, which must be whole pieces
    pub(crate) fn remove(&mut self, first: CrdtId, len: u64) {
        let last = offset_id(first, len.saturating_sub(1));
        let keys: Vec<(IdKey, Handle)> = self
            .by_id
            .range(first.key()..=last.key())
            .map(|(key, handle)| (*key, *handle))
            .collect();
        for (key, handle) in keys {
            self.tree.remove(handle);
            self.by_id.remove(&key);
        }
    }

    /// sort again from the first `prefix` elements until the result rejoins the current order
    fn simulate(
        &self,
        records: &impl Records,
        prefix: u64,
        candidates: &[CrdtId],
        new: (CrdtId, u64),
    ) -> Option<(Vec<(CrdtId, u32)>, u32)> {
        let (new_first, new_len) = new;
        let is_new = |id: CrdtId| distance(new_first, id).is_some_and(|offset| offset < new_len);
        let mut positions: HashMap<CrdtId, Option<u64>> = HashMap::new();
        let mut position = |id: CrdtId| *positions.entry(id).or_insert_with(|| self.position(id));
        let mut placed: HashSet<CrdtId> = HashSet::new();
        let mut waiting: HashMap<CrdtId, usize> = HashMap::new();
        let mut ready: BinaryHeap<Reverse<(InsertRank, IdKey)>> = BinaryHeap::new();
        for candidate in candidates {
            let pending = self
                .preds(records, *candidate)
                .into_iter()
                .filter(|pred| position(*pred).is_none_or(|at| at >= prefix))
                .count();
            if pending == 0 {
                ready.push(Reverse((rank(*candidate), candidate.key())));
            }
        }
        let initial = u32::try_from(ready.len()).unwrap_or(u32::MAX);
        let mut emitted = Vec::new();
        let mut new_placed = 0u64;
        let mut furthest = None;
        while let Some(Reverse((_, key))) = ready.pop() {
            let id = key.id();
            placed.insert(id);
            let at = position(id)?;
            furthest = Some(furthest.map_or(at, |far: u64| far.max(at)));
            if is_new(id) {
                new_placed = new_placed.saturating_add(1);
            }
            for next in self.succs(records, id) {
                if placed.contains(&next) || position(next).is_some_and(|at| at < prefix) {
                    // placed before an element it must follow, so the old order cannot stand
                    return None;
                }
                let count = match waiting.entry(next) {
                    Entry::Occupied(mut entry) => {
                        let count = entry.get_mut();
                        *count = count.saturating_sub(1);
                        *count
                    }
                    Entry::Vacant(entry) => {
                        let pending = self
                            .preds(records, next)
                            .into_iter()
                            .filter(|pred| {
                                !placed.contains(pred)
                                    && position(*pred).is_none_or(|at| at >= prefix)
                            })
                            .count();
                        *entry.insert(pending)
                    }
                };
                if count == 0 {
                    ready.push(Reverse((rank(next), next.key())));
                }
            }
            emitted.push((id, u32::try_from(ready.len()).unwrap_or(u32::MAX)));
            if emitted.len() > RESORT_LIMIT {
                return None;
            }
            let count = u64::try_from(emitted.len()).ok()?;
            let rejoined = new_placed == new_len
                && furthest
                    .is_some_and(|far| far.saturating_add(1) == prefix.saturating_add(count));
            if rejoined {
                return Some((emitted, initial));
            }
        }
        None
    }

    /// put `emitted` in place of the elements after the first `prefix`
    fn replace(
        &mut self,
        records: &impl Records,
        prefix: u64,
        emitted: &[(CrdtId, u32)],
        initial: u32,
    ) {
        let count = u64::try_from(emitted.len()).unwrap_or(u64::MAX);
        self.split_at(records, prefix);
        self.split_at(records, prefix.saturating_add(count));
        let mut removed: BTreeMap<IdKey, Piece> = BTreeMap::new();
        let mut next = self
            .tree
            .find(|counts| counts.elements, prefix)
            .map(|(handle, _)| handle);
        let mut taken = 0u64;
        while let Some(handle) = next {
            if taken >= count {
                break;
            }
            next = self.tree.next(handle);
            if let Some(piece) = self.tree.remove(handle) {
                taken = taken.saturating_add(piece.len);
                self.by_id.remove(&piece.id.key());
                removed.insert(piece.id.key(), piece);
            }
        }
        let mut pieces: Vec<Piece> = Vec::new();
        for (id, width) in emitted {
            let Some((_, piece)) = removed.range(..=id.key()).next_back() else {
                continue;
            };
            let Some(offset) = distance(piece.id, *id) else {
                continue;
            };
            let element = Element::one(*id, piece.record, piece.start.saturating_add(offset));
            extend_pieces(&mut pieces, &element, *width);
        }
        let mut after = if prefix == 0 {
            None
        } else {
            self.tree
                .find(|counts| counts.elements, prefix.saturating_sub(1))
                .map(|(handle, _)| handle)
        };
        for mut piece in pieces {
            piece.counts = records.counts(piece.record, piece.start, piece.len);
            let handle = self.tree.insert_after(after, piece);
            self.by_id.insert(piece.id.key(), handle);
            after = Some(handle);
        }
        self.set_width_at(records, prefix, initial);
    }
}

/// add an element to the pieces being laid out
fn extend_pieces(pieces: &mut Vec<Piece>, element: &Element, width: u32) {
    if let Some(last) = pieces.last_mut() {
        let continues = last.record == element.record
            && last.start.checked_add(last.len) == Some(element.offset)
            && (last.len == 1 || last.inner_width == last.last_width)
            && last.len < MAX_PIECE;
        if continues {
            last.inner_width = last.last_width;
            last.last_width = width;
            last.len = last.len.saturating_add(1);
            return;
        }
    }
    pieces.push(Piece {
        id: element.id,
        record: element.record,
        start: element.offset,
        len: 1,
        inner_width: width,
        last_width: width,
        counts: Counts::default(),
    });
}

/// the positions in order, each with the number of others ready once it is taken and the width
/// after it, and the width before the first
type Sorted = (Vec<(usize, u32, u32)>, u32);

/// [`toposort`] over `elements`, given in id order
fn sort_elements(
    sequence: Sequence,
    records: &impl Records,
    elements: &[Element],
) -> Result<Sorted, ResolveError> {
    // an id named as a right neighbor starts an element, and one named as a left ends one
    let find = |item: CrdtId, neighbor: CrdtId| -> Result<Option<usize>, ResolveError> {
        if neighbor == CrdtId::END {
            return Ok(None);
        }
        let after = elements.partition_point(|element| element.id.key() <= neighbor.key());
        after
            .checked_sub(1)
            .filter(|index| {
                elements.get(*index).is_some_and(|element| {
                    distance(element.id, neighbor).is_some_and(|offset| offset < element.len)
                })
            })
            .map(Some)
            .ok_or(ResolveError::MissingNeighbor {
                sequence,
                item,
                neighbor,
            })
    };
    let mut links = Vec::with_capacity(elements.len());
    let mut previous: Option<&Element> = None;
    for (index, element) in elements.iter().enumerate() {
        let next = elements.get(index.saturating_add(1));
        let info = records.info(element.record);
        let left = match previous {
            Some(before) if before.record == element.record => Some(index.saturating_sub(1)),
            _ => find(element.id, info.map_or(CrdtId::END, |info| info.left))?,
        };
        let right = match next {
            Some(after) if after.record == element.record => Some(index.saturating_add(1)),
            _ => find(element.last(), info.map_or(CrdtId::END, |info| info.right))?,
        };
        links.push(SortLink {
            id: element.id,
            left,
            right,
        });
        previous = Some(element);
    }
    toposort(sequence, &links)
}

/// an element to sort, with the positions of the elements it was inserted between
#[derive(Debug, Clone, Copy)]
pub(crate) struct SortLink {
    pub(crate) id: CrdtId,
    pub(crate) left: Option<usize>,
    pub(crate) right: Option<usize>,
}

/// a topological sort of `left → element → right`, ties broken by [`concurrent_insert_rank`]
pub(crate) fn toposort(sequence: Sequence, links: &[SortLink]) -> Result<Sorted, ResolveError> {
    let count = links.len();
    let mut degree = vec![0usize; count.saturating_add(1)];
    let mut waiting = vec![0usize; count];
    let edges = || {
        links.iter().enumerate().flat_map(|(index, link)| {
            [
                link.left.map(|left| (left, index)),
                link.right.map(|right| (index, right)),
            ]
            .into_iter()
            .flatten()
        })
    };
    for (from, to) in edges() {
        if let Some(slot) = degree.get_mut(from) {
            *slot = slot.saturating_add(1);
        }
        if let Some(slot) = waiting.get_mut(to) {
            *slot = slot.saturating_add(1);
        }
    }
    // the successors of element `i` are `successors[starts[i]..starts[i + 1]]`
    let mut starts = Vec::with_capacity(count.saturating_add(1));
    let mut sum = 0usize;
    for value in &degree {
        starts.push(sum);
        sum = sum.saturating_add(*value);
    }
    let mut fill = starts.clone();
    let mut successors = vec![0usize; sum];
    for (from, to) in edges() {
        if let Some(at) = fill.get_mut(from) {
            if let Some(slot) = successors.get_mut(*at) {
                *slot = to;
            }
            *at = at.saturating_add(1);
        }
    }
    let rank_of = |index: usize| links.get(index).map(|link| Reverse((rank(link.id), index)));
    let mut ready: BinaryHeap<Reverse<(InsertRank, usize)>> = waiting
        .iter()
        .enumerate()
        .filter(|(_, pending)| **pending == 0)
        .filter_map(|(index, _)| rank_of(index))
        .collect();
    let initial = u32::try_from(ready.len()).unwrap_or(u32::MAX);
    let mut out = Vec::with_capacity(count);
    while let Some(Reverse((_, index))) = ready.pop() {
        let rest = u32::try_from(ready.len()).unwrap_or(u32::MAX);
        let range = starts.get(index).copied().unwrap_or(0)
            ..starts.get(index.saturating_add(1)).copied().unwrap_or(0);
        for next in successors.get(range).unwrap_or(&[]) {
            if let Some(pending) = waiting.get_mut(*next) {
                *pending = pending.saturating_sub(1);
                if *pending == 0 {
                    ready.extend(rank_of(*next));
                }
            }
        }
        out.push((index, rest, u32::try_from(ready.len()).unwrap_or(u32::MAX)));
    }
    if out.len() == count {
        Ok((out, initial))
    } else {
        Err(ResolveError::Cycle { sequence })
    }
}
