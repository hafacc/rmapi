//! a sequence of pieces kept in a treap

use crate::files::page::v6::CrdtId;

const NIL: u32 = u32::MAX;

/// the counts of a run of elements
#[derive(Debug, Clone, Copy, Default)]
pub(crate) struct Counts {
    /// elements, erased ones included
    pub(crate) elements: u64,
    /// shown elements
    pub(crate) visible: u64,
    /// UTF-16 code units of the live characters
    pub(crate) utf16: u64,
    /// live newlines
    pub(crate) newlines: u64,
}

impl Counts {
    pub(crate) const fn plus(self, other: Self) -> Self {
        Self {
            elements: self.elements.saturating_add(other.elements),
            visible: self.visible.saturating_add(other.visible),
            utf16: self.utf16.saturating_add(other.utf16),
            newlines: self.newlines.saturating_add(other.newlines),
        }
    }
}

/// `len` consecutive elements of one record, placed together in the order
// `inner_width` is the ready-set size after each element but the last, `last_width` after the last
#[derive(Debug, Clone, Copy)]
pub(crate) struct Piece {
    pub(crate) id: CrdtId,
    pub(crate) record: u32,
    pub(crate) start: u64,
    pub(crate) len: u64,
    pub(crate) inner_width: u32,
    pub(crate) last_width: u32,
    pub(crate) counts: Counts,
}

/// a piece's place in the tree's arena
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
pub(crate) struct Handle(u32);

#[derive(Debug, Clone)]
struct Node {
    left: u32,
    right: u32,
    parent: u32,
    priority: u64,
    piece: Piece,
    total: Counts,
}

#[derive(Debug, Clone)]
pub(crate) struct Tree {
    nodes: Vec<Node>,
    free: Vec<u32>,
    root: u32,
    minted: u64,
}

impl Default for Tree {
    fn default() -> Self {
        Self {
            nodes: Vec::new(),
            free: Vec::new(),
            root: NIL,
            minted: 0,
        }
    }
}

/// splitmix64, for priorities
const fn mix(seed: u64) -> u64 {
    let mut value = seed.wrapping_add(0x9e37_79b9_7f4a_7c15);
    value = (value ^ (value >> 30)).wrapping_mul(0xbf58_476d_1ce4_e5b9);
    value = (value ^ (value >> 27)).wrapping_mul(0x94d0_49bb_1331_11eb);
    value ^ (value >> 31)
}

impl Tree {
    fn get(&self, index: u32) -> Option<&Node> {
        self.nodes.get(index as usize)
    }

    fn get_mut(&mut self, index: u32) -> Option<&mut Node> {
        self.nodes.get_mut(index as usize)
    }

    fn total_of(&self, index: u32) -> Counts {
        self.get(index).map_or_default(|node| node.total)
    }

    fn left_of(&self, index: u32) -> u32 {
        self.get(index).map_or(NIL, |node| node.left)
    }

    fn right_of(&self, index: u32) -> u32 {
        self.get(index).map_or(NIL, |node| node.right)
    }

    fn parent_of(&self, index: u32) -> u32 {
        self.get(index).map_or(NIL, |node| node.parent)
    }

    fn priority_of(&self, index: u32) -> u64 {
        self.get(index).map_or(0, |node| node.priority)
    }

    fn mint(&mut self, piece: Piece) -> u32 {
        self.minted = self.minted.wrapping_add(1);
        let node = Node {
            left: NIL,
            right: NIL,
            parent: NIL,
            priority: mix(self.minted),
            piece,
            total: piece.counts,
        };
        if let Some(index) = self.free.pop()
            && let Some(slot) = self.get_mut(index)
        {
            *slot = node;
            return index;
        }
        let index = u32::try_from(self.nodes.len()).unwrap_or(NIL);
        self.nodes.push(node);
        index
    }

    /// a tree holding `pieces` in order, and their handles
    pub(crate) fn from_pieces(pieces: &[Piece]) -> (Self, Vec<Handle>) {
        let mut tree = Self {
            nodes: Vec::with_capacity(pieces.len()),
            ..Self::default()
        };
        let mut handles = Vec::with_capacity(pieces.len());
        // the right spine of the tree built so far
        let mut spine: Vec<u32> = Vec::new();
        for piece in pieces {
            let index = tree.mint(*piece);
            handles.push(Handle(index));
            let priority = tree.priority_of(index);
            let mut last_popped = NIL;
            while let Some(&top) = spine.last() {
                if tree.priority_of(top) < priority {
                    last_popped = top;
                    spine.pop();
                } else {
                    break;
                }
            }
            if last_popped != NIL {
                tree.set_left(index, last_popped);
            }
            if let Some(&top) = spine.last() {
                tree.set_right(top, index);
            } else {
                tree.root = index;
                if let Some(node) = tree.get_mut(index) {
                    node.parent = NIL;
                }
            }
            spine.push(index);
        }
        tree.refresh_all();
        (tree, handles)
    }

    fn set_left(&mut self, parent: u32, child: u32) {
        if let Some(node) = self.get_mut(parent) {
            node.left = child;
        }
        if let Some(node) = self.get_mut(child) {
            node.parent = parent;
        }
    }

    fn set_right(&mut self, parent: u32, child: u32) {
        if let Some(node) = self.get_mut(parent) {
            node.right = child;
        }
        if let Some(node) = self.get_mut(child) {
            node.parent = parent;
        }
    }

    /// recompute every total, children before parents
    fn refresh_all(&mut self) {
        let mut stack = vec![(self.root, false)];
        while let Some((index, visited)) = stack.pop() {
            if index == NIL {
                continue;
            }
            if visited {
                self.refresh(index);
            } else {
                stack.push((index, true));
                stack.push((self.left_of(index), false));
                stack.push((self.right_of(index), false));
            }
        }
    }

    fn refresh(&mut self, index: u32) {
        let (left, right) = (self.left_of(index), self.right_of(index));
        let total = self
            .total_of(left)
            .plus(self.get(index).map_or_default(|node| node.piece.counts))
            .plus(self.total_of(right));
        if let Some(node) = self.get_mut(index) {
            node.total = total;
        }
    }

    fn refresh_up(&mut self, mut index: u32) {
        while index != NIL {
            self.refresh(index);
            index = self.parent_of(index);
        }
    }

    /// the counts of every piece together
    pub(crate) fn total(&self) -> Counts {
        self.total_of(self.root)
    }

    pub(crate) fn piece(&self, handle: Handle) -> Option<&Piece> {
        self.get(handle.0).map(|node| &node.piece)
    }

    /// replace a piece, keeping its place
    pub(crate) fn set_piece(&mut self, handle: Handle, piece: Piece) {
        if let Some(node) = self.get_mut(handle.0) {
            node.piece = piece;
            self.refresh_up(handle.0);
        }
    }

    /// give a piece of `record` to `target`, whose ids start `offset` into `record`'s
    pub(crate) fn relabel(&mut self, handle: Handle, record: u32, target: u32, offset: u64) {
        if let Some(node) = self.get_mut(handle.0)
            && node.piece.record == record
        {
            node.piece.record = target;
            node.piece.start = node.piece.start.saturating_sub(offset);
        }
    }

    /// the counts of the pieces before `handle` together
    pub(crate) fn before(&self, handle: Handle) -> Counts {
        let mut index = handle.0;
        let mut sum = self.total_of(self.left_of(index));
        loop {
            let parent = self.parent_of(index);
            if parent == NIL {
                return sum;
            }
            if self.right_of(parent) == index {
                sum = sum
                    .plus(self.total_of(self.left_of(parent)))
                    .plus(self.get(parent).map_or_default(|node| node.piece.counts));
            }
            index = parent;
        }
    }

    fn leftmost(&self, mut index: u32) -> u32 {
        while index != NIL {
            let left = self.left_of(index);
            if left == NIL {
                return index;
            }
            index = left;
        }
        NIL
    }

    fn rightmost(&self, mut index: u32) -> u32 {
        while index != NIL {
            let right = self.right_of(index);
            if right == NIL {
                return index;
            }
            index = right;
        }
        NIL
    }

    fn handle(index: u32) -> Option<Handle> {
        (index != NIL).then_some(Handle(index))
    }

    pub(crate) fn first(&self) -> Option<Handle> {
        Self::handle(self.leftmost(self.root))
    }

    pub(crate) fn last(&self) -> Option<Handle> {
        Self::handle(self.rightmost(self.root))
    }

    pub(crate) fn next(&self, handle: Handle) -> Option<Handle> {
        let right = self.right_of(handle.0);
        if right != NIL {
            return Self::handle(self.leftmost(right));
        }
        let mut index = handle.0;
        loop {
            let parent = self.parent_of(index);
            if parent == NIL || self.left_of(parent) == index {
                return Self::handle(parent);
            }
            index = parent;
        }
    }

    pub(crate) fn prev(&self, handle: Handle) -> Option<Handle> {
        let left = self.left_of(handle.0);
        if left != NIL {
            return Self::handle(self.rightmost(left));
        }
        let mut index = handle.0;
        loop {
            let parent = self.parent_of(index);
            if parent == NIL || self.right_of(parent) == index {
                return Self::handle(parent);
            }
            index = parent;
        }
    }

    /// the piece where the running total of `metric` reaches `target`, and how far into it
    pub(crate) fn find(
        &self,
        metric: impl Fn(&Counts) -> u64,
        target: u64,
    ) -> Option<(Handle, u64)> {
        let mut index = self.root;
        let mut target = target;
        while index != NIL {
            let node = self.get(index)?;
            let left = metric(&self.total_of(node.left));
            if target < left {
                index = node.left;
                continue;
            }
            target = target.saturating_sub(left);
            let own = metric(&node.piece.counts);
            if target < own {
                return Some((Handle(index), target));
            }
            target = target.saturating_sub(own);
            index = node.right;
        }
        None
    }

    /// insert `piece` right after `after`, or first if `after` is `None`
    pub(crate) fn insert_after(&mut self, after: Option<Handle>, piece: Piece) -> Handle {
        let index = self.mint(piece);
        if self.root == NIL {
            self.root = index;
            return Handle(index);
        }
        match after {
            None => {
                let first = self.leftmost(self.root);
                self.set_left(first, index);
            }
            Some(Handle(at)) => {
                let right = self.right_of(at);
                if right == NIL {
                    self.set_right(at, index);
                } else {
                    let leftmost = self.leftmost(right);
                    self.set_left(leftmost, index);
                }
            }
        }
        self.refresh_up(self.parent_of(index));
        while self.parent_of(index) != NIL
            && self.priority_of(self.parent_of(index)) < self.priority_of(index)
        {
            self.rotate_up(index);
        }
        Handle(index)
    }

    /// insert `piece` right before `before`, or last if `before` is `None`
    #[cfg(test)]
    fn insert_before(&mut self, before: Option<Handle>, piece: Piece) -> Handle {
        let after = match before {
            Some(handle) => self.prev(handle),
            None => self.last(),
        };
        self.insert_after(after, piece)
    }

    /// lift `index` above its parent, keeping the order
    fn rotate_up(&mut self, index: u32) {
        let parent = self.parent_of(index);
        if parent == NIL {
            return;
        }
        let grandparent = self.parent_of(parent);
        if self.left_of(parent) == index {
            let moved = self.right_of(index);
            self.set_left(parent, moved);
            self.set_right(index, parent);
        } else {
            let moved = self.left_of(index);
            self.set_right(parent, moved);
            self.set_left(index, parent);
        }
        if grandparent == NIL {
            self.root = index;
            if let Some(node) = self.get_mut(index) {
                node.parent = NIL;
            }
        } else if self.left_of(grandparent) == parent {
            self.set_left(grandparent, index);
        } else {
            self.set_right(grandparent, index);
        }
        self.refresh(parent);
        self.refresh(index);
    }

    /// remove a piece, returning it
    pub(crate) fn remove(&mut self, handle: Handle) -> Option<Piece> {
        let index = handle.0;
        let piece = self.get(index)?.piece;
        loop {
            let (left, right) = (self.left_of(index), self.right_of(index));
            let child = match (left, right) {
                (NIL, NIL) => break,
                (NIL, only) | (only, NIL) => only,
                (left, right) => {
                    if self.priority_of(left) > self.priority_of(right) {
                        left
                    } else {
                        right
                    }
                }
            };
            self.rotate_up(child);
        }
        let parent = self.parent_of(index);
        if parent == NIL {
            self.root = NIL;
        } else {
            if let Some(node) = self.get_mut(parent) {
                if node.left == index {
                    node.left = NIL;
                } else {
                    node.right = NIL;
                }
            }
            self.refresh_up(parent);
        }
        if let Some(node) = self.get_mut(index) {
            node.parent = NIL;
            node.left = NIL;
            node.right = NIL;
        }
        self.free.push(index);
        Some(piece)
    }

    /// every piece's handle, in order
    #[cfg(test)]
    pub(crate) fn handles(&self) -> Vec<Handle> {
        let mut out = Vec::new();
        let mut next = self.first();
        while let Some(handle) = next {
            out.push(handle);
            next = self.next(handle);
        }
        out
    }
}

#[cfg(test)]
mod tests {
    use super::{Counts, CrdtId, Handle, Piece, Tree};
    use proptest::prelude::*;

    fn piece(record: u32, elements: u64) -> Piece {
        Piece {
            id: CrdtId::new(1, u64::from(record)),
            record,
            start: 0,
            len: elements,
            inner_width: 1,
            last_width: 1,
            counts: Counts {
                elements,
                visible: elements % 2,
                utf16: 0,
                newlines: 0,
            },
        }
    }

    fn records(tree: &Tree) -> Vec<u32> {
        tree.handles()
            .into_iter()
            .map(|handle| tree.piece(handle).unwrap().record)
            .collect()
    }

    #[derive(Debug, Clone)]
    enum Step {
        InsertAfter(usize, u64),
        InsertBefore(usize, u64),
        Remove(usize),
        Resize(usize, u64),
    }

    fn step() -> impl Strategy<Value = Step> {
        prop_oneof![
            (any::<usize>(), 1..5u64).prop_map(|(at, size)| Step::InsertAfter(at, size)),
            (any::<usize>(), 1..5u64).prop_map(|(at, size)| Step::InsertBefore(at, size)),
            any::<usize>().prop_map(Step::Remove),
            (any::<usize>(), 1..5u64).prop_map(|(at, size)| Step::Resize(at, size)),
        ]
    }

    proptest! {
        #[test]
        fn keeps_order_and_totals_like_a_vec(
            initial in proptest::collection::vec(1..5u64, 0..20),
            steps in proptest::collection::vec(step(), 0..80),
        ) {
            let mut minted = 0u32;
            let mut expected: Vec<(u32, u64)> = Vec::new();
            let pieces: Vec<Piece> = initial
                .iter()
                .map(|size| {
                    minted += 1;
                    expected.push((minted, *size));
                    piece(minted, *size)
                })
                .collect();
            let (mut tree, mut handles) = Tree::from_pieces(&pieces);
            for step in steps {
                match step {
                    Step::InsertAfter(at, size) => {
                        minted += 1;
                        if expected.is_empty() {
                            handles.push(tree.insert_after(None, piece(minted, size)));
                            expected.push((minted, size));
                        } else {
                            let at = at % expected.len();
                            let handle = tree.insert_after(Some(handles[at]), piece(minted, size));
                            handles.insert(at + 1, handle);
                            expected.insert(at + 1, (minted, size));
                        }
                    }
                    Step::InsertBefore(at, size) => {
                        minted += 1;
                        let at = if expected.is_empty() { 0 } else { at % (expected.len() + 1) };
                        let before = handles.get(at).copied();
                        handles.insert(at, tree.insert_before(before, piece(minted, size)));
                        expected.insert(at, (minted, size));
                    }
                    Step::Remove(at) => {
                        if !expected.is_empty() {
                            let at = at % expected.len();
                            let removed = tree.remove(handles.remove(at)).unwrap();
                            prop_assert_eq!(removed.record, expected.remove(at).0);
                        }
                    }
                    Step::Resize(at, size) => {
                        if !expected.is_empty() {
                            let at = at % expected.len();
                            let record = expected[at].0;
                            tree.set_piece(handles[at], piece(record, size));
                            expected[at].1 = size;
                        }
                    }
                }
                prop_assert_eq!(records(&tree), expected.iter().map(|(record, _)| *record).collect::<Vec<_>>());
                let mut sum = 0;
                for (handle, (_, size)) in handles.iter().zip(&expected) {
                    prop_assert_eq!(tree.before(*handle).elements, sum);
                    let (found, offset) = tree.find(|counts| counts.elements, sum).unwrap();
                    prop_assert_eq!(found, *handle);
                    prop_assert_eq!(offset, 0);
                    sum += size;
                }
                prop_assert_eq!(tree.total().elements, sum);
                prop_assert_eq!(tree.find(|counts| counts.elements, sum), None);
                prop_assert_eq!(tree.first(), handles.first().copied());
                prop_assert_eq!(tree.last(), handles.last().copied());
                for (before, after) in handles.iter().zip(handles.iter().skip(1)) {
                    prop_assert_eq!(tree.next(*before), Some(*after));
                    prop_assert_eq!(tree.prev(*after), Some(*before));
                }
            }
        }
    }

    #[test]
    fn stays_shallow_when_appending() {
        let mut tree = Tree::default();
        let mut last: Option<Handle> = None;
        for record in 0..10_000 {
            last = Some(tree.insert_after(last, piece(record, 1)));
        }
        let mut deepest = 0;
        for handle in tree.handles() {
            let mut depth = 0;
            let mut index = handle.0;
            while tree.parent_of(index) != super::NIL {
                index = tree.parent_of(index);
                depth += 1;
            }
            deepest = deepest.max(depth);
        }
        assert!(deepest < 60, "depth {deepest}");
    }
}
