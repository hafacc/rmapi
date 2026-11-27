//! the [`Tree`] of a library's items

mod item;

pub use item::{ContentKind, SharedContent};
pub(crate) use item::{HashedContent, Item};
pub(crate) use item::{no_files, same};

use super::Top;
use crate::entities::{ItemId, Parent};
use crate::files::Content;
use imbl::ordmap::DiffItem;
use imbl::ordset::DiffItem as SetDiff;
use imbl::{OrdMap, OrdSet};
use serde::ser::SerializeStruct as _;
use serde::{Deserialize, Deserializer, Serialize, Serializer};
use std::collections::{BTreeMap, HashMap, HashSet};
use std::sync::Arc;

/// the items reachable from the root and from the trash
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub(crate) struct Reachability {
    root: OrdSet<ItemId>,
    trash: OrdSet<ItemId>,
}

impl Reachability {
    pub(crate) fn in_root(&self, id: ItemId) -> bool {
        self.root.contains(&id)
    }

    pub(crate) fn in_trash(&self, id: ItemId) -> bool {
        self.trash.contains(&id)
    }

    /// the items reachable from either the root or the trash
    #[cfg(test)]
    pub(crate) fn kept(&self) -> HashSet<ItemId> {
        self.root.iter().chain(&self.trash).copied().collect()
    }

    /// where `id` ends up
    pub(crate) fn place(&self, id: ItemId) -> Top {
        if self.root.contains(&id) {
            Top::Root
        } else if self.trash.contains(&id) {
            Top::Trash
        } else {
            Top::Stray
        }
    }

    fn set(&mut self, id: ItemId, place: Top) {
        match place {
            Top::Root => {
                self.trash.remove(&id);
                self.root.insert(id);
            }
            Top::Trash => {
                self.root.remove(&id);
                self.trash.insert(id);
            }
            Top::Stray => {
                self.root.remove(&id);
                self.trash.remove(&id);
            }
        }
    }
}

/// an item shared between copies of a tree, equal by pointer or else by value
#[derive(Debug, Clone)]
struct Shared(Arc<Item>);

impl PartialEq for Shared {
    fn eq(&self, other: &Self) -> bool {
        Arc::ptr_eq(&self.0, &other.0) || same(&self.0, &other.0)
    }
}

/// the items of a tree as shared pointers with their ids, in id order
#[derive(Clone)]
pub(crate) struct SharedItems<'tree>(
    imbl::ordmap::Iter<'tree, ItemId, Shared, imbl::shared_ptr::DefaultSharedPtr>,
);

impl<'tree> Iterator for SharedItems<'tree> {
    type Item = (ItemId, &'tree Arc<Item>);

    fn next(&mut self) -> Option<Self::Item> {
        self.0.next().map(|(id, item)| (*id, &item.0))
    }

    fn size_hint(&self) -> (usize, Option<usize>) {
        self.0.size_hint()
    }
}

impl DoubleEndedIterator for SharedItems<'_> {
    fn next_back(&mut self) -> Option<Self::Item> {
        self.0.next_back().map(|(id, item)| (*id, &item.0))
    }
}

impl ExactSizeIterator for SharedItems<'_> {}

impl std::iter::FusedIterator for SharedItems<'_> {}

/// the items of a tree as shared pointers with their ids, in id order, owning what it walks
#[derive(Clone)]
pub(crate) struct OwnedItems(
    imbl::ordmap::ConsumingIter<ItemId, Shared, imbl::shared_ptr::DefaultSharedPtr>,
);

impl Iterator for OwnedItems {
    type Item = (ItemId, Arc<Item>);

    fn next(&mut self) -> Option<Self::Item> {
        self.0.next().map(|(id, item)| (id, item.0))
    }

    fn size_hint(&self) -> (usize, Option<usize>) {
        self.0.size_hint()
    }
}

impl DoubleEndedIterator for OwnedItems {
    fn next_back(&mut self) -> Option<Self::Item> {
        self.0.next_back().map(|(id, item)| (id, item.0))
    }
}

impl ExactSizeIterator for OwnedItems {}

impl std::iter::FusedIterator for OwnedItems {}

/// how one item differs between two trees
#[derive(Debug)]
pub(crate) enum ItemChange<'tree> {
    /// only the later tree has it
    Added(&'tree ItemId, &'tree Arc<Item>),
    /// both have it, with different values
    Changed {
        id: &'tree ItemId,
        before: &'tree Arc<Item>,
        after: &'tree Arc<Item>,
    },
    /// only the earlier tree has it
    Removed(&'tree ItemId),
}

/// the items of a library by id
#[derive(Debug, Clone, Default)]
pub(crate) struct Tree {
    items: OrdMap<ItemId, Shared>,
    /// the items naming each parent, whether or not the tree holds that parent
    children: OrdMap<Parent, OrdSet<ItemId>>,
    reachable: Reachability,
    /// the items whose chain of parents leads back to them
    loops: OrdSet<ItemId>,
    /// the items of a parent cycle or directly under a missing folder, in a shown tree
    strays: OrdSet<ItemId>,
    /// the folders some item names as its parent that the tree does not hold as a folder
    missing: OrdSet<ItemId>,
    /// in a shown tree, the `.content` of each item with edits not yet sent, as last worked out
    edited: OrdMap<ItemId, HashedContent>,
}

impl PartialEq for Tree {
    fn eq(&self, other: &Self) -> bool {
        self.items == other.items
    }
}

impl Serialize for Tree {
    /// serialize as a map of items, without the indexes
    fn serialize<S: Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        struct Items<'tree>(&'tree OrdMap<ItemId, Shared>);

        impl Serialize for Items<'_> {
            fn serialize<S: Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
                serializer.collect_map(self.0.iter().map(|(id, item)| (id, &*item.0)))
            }
        }

        let mut saved = serializer.serialize_struct("Tree", 1)?;
        saved.serialize_field("items", &Items(&self.items))?;
        saved.end()
    }
}

impl<'de> Deserialize<'de> for Tree {
    fn deserialize<D: Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
        #[derive(Deserialize)]
        struct Saved {
            items: BTreeMap<ItemId, Item>,
        }

        let Saved { items } = Saved::deserialize(deserializer)?;
        Ok(Self::from_items(
            items
                .into_iter()
                .map(|(id, item)| (id, item.listed_under(id))),
        ))
    }
}

impl Tree {
    /// a tree of these items
    pub(crate) fn from_items(items: impl IntoIterator<Item = (ItemId, Item)>) -> Self {
        Self::from_shared(items.into_iter().map(|(id, item)| (id, Arc::new(item))))
    }

    /// a tree of these shared items
    pub(crate) fn from_shared(items: impl IntoIterator<Item = (ItemId, Arc<Item>)>) -> Self {
        let items: OrdMap<ItemId, Shared> = items
            .into_iter()
            .map(|(id, item)| (id, Shared(item)))
            .collect();
        let mut tree = Self {
            items,
            ..Self::default()
        };
        tree.index();
        tree
    }

    /// this tree showing `edited`, the `.content` with unsent edits of each item that has them
    pub(crate) fn showing_edits(
        tree: Arc<Self>,
        edited: OrdMap<ItemId, HashedContent>,
    ) -> Arc<Self> {
        if tree.edited.ptr_eq(&edited) {
            tree
        } else {
            let mut shown = Arc::unwrap_or_clone(tree);
            shown.edited = edited;
            Arc::new(shown)
        }
    }

    /// the `.content` of `item`, the item `id` holds, with the edits not yet sent, as the tree
    /// shows it
    pub(crate) fn content_of<'tree>(
        &'tree self,
        id: ItemId,
        item: &'tree Item,
    ) -> Option<&'tree Content> {
        self.edited
            .get(&id)
            .map(|edited| &**edited)
            .or(item.content.as_deref())
    }

    /// the items with their ids, in id order
    #[must_use = "an iterator does nothing until read"]
    pub(crate) fn items(&self) -> impl ExactSizeIterator<Item = (ItemId, &Item)> {
        self.items.iter().map(|(id, item)| (*id, &*item.0))
    }

    /// the ids of the items, in order
    #[must_use = "an iterator does nothing until read"]
    pub(crate) fn ids(&self) -> impl ExactSizeIterator<Item = ItemId> {
        self.items.keys().copied()
    }

    /// the item with this id, if any
    #[must_use]
    pub(crate) fn get(&self, id: ItemId) -> Option<&Item> {
        self.items.get(&id).map(|item| &*item.0)
    }

    /// the items as shared pointers with their ids, in id order
    pub(crate) fn shared(&self) -> SharedItems<'_> {
        SharedItems(self.items.iter())
    }

    /// the items as shared pointers with their ids, in id order, from a cheap copy of the map
    pub(crate) fn owned(&self) -> OwnedItems {
        OwnedItems(self.items.clone().into_iter())
    }

    /// whether the tree holds `id` as a folder
    fn is_folder(&self, id: ItemId) -> bool {
        self.get(id).is_some_and(Item::is_folder)
    }

    /// whether the tree holds `id` as something other than a folder, which holds nothing
    fn is_document(&self, id: ItemId) -> bool {
        self.get(id).is_some_and(|item| !item.is_folder())
    }

    /// the item with this id as a shared pointer, if any
    pub(crate) fn get_arc(&self, id: ItemId) -> Option<&Arc<Item>> {
        self.items.get(&id).map(|item| &item.0)
    }

    /// the number of items, reachable or not
    #[must_use]
    pub(crate) fn len(&self) -> usize {
        self.items.len()
    }

    /// whether the tree has no items
    #[must_use]
    pub(crate) fn is_empty(&self) -> bool {
        self.items.is_empty()
    }

    /// the item's id paired with the hash the account lists it at, if a fetch has seen it
    #[cfg(test)]
    pub(crate) fn item_ref(&self, id: ItemId) -> Option<crate::entities::ItemRef> {
        let hash = self.get(id)?.hash?;
        Some(crate::entities::ItemRef::new(id, hash))
    }

    /// whether this item is a topmost stray one: its folder is missing or its parents lead
    /// back to it
    #[cfg(test)]
    #[must_use]
    pub(crate) fn stray(&self, id: ItemId) -> bool {
        self.strays.contains(&id)
    }

    /// the topmost stray items, in id order
    pub(crate) fn strays(&self) -> impl Iterator<Item = ItemId> + '_ {
        self.strays.iter().copied()
    }

    /// a copy of `tree` with every item of a parent cycle and every item whose folder it does
    /// not hold marked as a topmost stray one
    pub(crate) fn shown(tree: &Arc<Self>) -> Arc<Self> {
        if tree.loops.is_empty() && tree.missing.is_empty() {
            Arc::clone(tree)
        } else {
            let mut shown = (**tree).clone();
            let dangling = tree
                .missing
                .iter()
                .flat_map(|folder| tree.children(Parent::Folder(*folder)));
            shown.strays = tree.loops.iter().copied().chain(dangling).collect();
            Arc::new(shown)
        }
    }

    /// `id` and every item below it through folders, each once
    pub(crate) fn subtree(&self, id: ItemId) -> Vec<ItemId> {
        let mut seen: HashSet<ItemId> = HashSet::new();
        let mut found = Vec::new();
        let mut pending = vec![id];
        while let Some(at) = pending.pop() {
            if seen.insert(at) {
                found.push(at);
                if !self.is_document(at) {
                    pending.extend(self.children(Parent::Folder(at)));
                }
            }
        }
        found
    }

    pub(crate) const fn reachable(&self) -> &Reachability {
        &self.reachable
    }

    /// whether an item is under the root, where the device lists items
    #[cfg(test)]
    #[must_use]
    pub(crate) fn in_root(&self, id: ItemId) -> bool {
        self.reachable.in_root(id)
    }

    /// whether an item is under the trash
    #[must_use]
    pub(crate) fn in_trash(&self, id: ItemId) -> bool {
        self.reachable.in_trash(id)
    }

    /// the ids of the items under the trash, in order
    #[must_use = "an iterator does nothing until read"]
    pub(crate) fn trash_ids(&self) -> impl Iterator<Item = ItemId> {
        self.reachable.trash.iter().copied()
    }

    /// the ids of the items directly inside `parent`, in order
    #[must_use = "an iterator does nothing until read"]
    pub(crate) fn children(&self, parent: Parent) -> impl Iterator<Item = ItemId> {
        self.children
            .get(&parent)
            .into_iter()
            .flat_map(|children| children.iter().copied())
    }

    /// whether `id` is `ancestor` or is inside it, through folders only
    #[must_use]
    pub(crate) fn contains(&self, ancestor: ItemId, id: ItemId) -> bool {
        id == ancestor || self.ancestors(id).any(|folder| folder == ancestor)
    }

    /// the folders `id` is inside, nearest first, up to a parent that is not a folder the
    /// tree holds
    pub(crate) fn ancestors(&self, id: ItemId) -> impl Iterator<Item = ItemId> {
        let mut here = id;
        std::iter::from_fn(move || {
            // an item stored under one that is not a folder is stray, not inside it
            match self.get(here).map(|item| item.parent.value) {
                Some(Parent::Folder(parent)) if self.is_folder(parent) => {
                    here = parent;
                    Some(parent)
                }
                _ => None,
            }
        })
        // bounded by the item count, so a cycle ends the walk
        .take(self.items.len())
    }

    /// how each item differs from `before`, in id order
    pub(crate) fn changes_from<'tree>(
        &'tree self,
        before: &'tree Self,
    ) -> impl Iterator<Item = ItemChange<'tree>> {
        before
            .items
            .diff(&self.items)
            .map(|difference| match difference {
                DiffItem::Add(id, item) => ItemChange::Added(id, &item.0),
                DiffItem::Update {
                    old: (id, before),
                    new: (_, after),
                } => ItemChange::Changed {
                    id,
                    before: &before.0,
                    after: &after.0,
                },
                DiffItem::Remove(id, _) => ItemChange::Removed(id),
            })
    }

    /// the ids of the items whose fields, place or stray mark differ from `other`, in order
    pub(crate) fn differing(&self, other: &Self) -> Vec<ItemId> {
        let fields = self.changes_from(other).map(|change| match change {
            ItemChange::Added(id, _) | ItemChange::Changed { id, .. } | ItemChange::Removed(id) => {
                *id
            }
        });
        let sets = [
            (&self.reachable.root, &other.reachable.root),
            (&self.reachable.trash, &other.reachable.trash),
            (&self.strays, &other.strays),
        ];
        let moved = sets.into_iter().flat_map(|(now, before)| {
            before.diff(now).map(|difference| match difference {
                SetDiff::Add(id) | SetDiff::Remove(id) => *id,
            })
        });
        let mut ids: Vec<ItemId> = fields.chain(moved).collect();
        ids.sort_unstable();
        ids.dedup();
        ids
    }

    pub(crate) fn insert(&mut self, id: ItemId, item: Item) {
        self.insert_shared(id, Arc::new(item));
    }

    pub(crate) fn insert_shared(&mut self, id: ItemId, item: Arc<Item>) {
        let after = item.parent.value;
        let folder = item.is_folder();
        let replaced = self.items.insert(id, Shared(item));
        let holds_items = self.children.contains_key(&Parent::Folder(id));
        if holds_items
            && replaced
                .as_ref()
                .is_some_and(|old| old.0.is_folder() != folder)
        {
            // what is inside it is now under a folder or now stray
            self.index();
            return;
        }
        if folder {
            self.missing.remove(&id);
        } else if holds_items {
            self.missing.insert(id);
        }
        self.relink(id, replaced.map(|old| old.0.parent.value), Some(after));
    }

    pub(crate) fn remove(&mut self, id: &ItemId) {
        let before = self.items.remove(id).map(|old| old.0.parent.value);
        if before.is_some() && self.children.contains_key(&Parent::Folder(*id)) {
            self.missing.insert(*id);
        }
        self.relink(*id, before, None);
    }

    /// edit one item in place and return whether the tree holds it
    pub(crate) fn update(&mut self, id: &ItemId, edit: impl FnOnce(&mut Item)) -> bool {
        let Some(item) = self.items.get_mut(id) else {
            return false;
        };
        let before = item.0.parent.value;
        let edited = Arc::make_mut(&mut item.0);
        edit(edited);
        let after = edited.parent.value;
        self.relink(*id, Some(before), Some(after));
        true
    }

    /// update the indexes for `id` moving from `before` to `after`, where `None` is no item
    fn relink(&mut self, id: ItemId, before: Option<Parent>, after: Option<Parent>) {
        if before == after {
            return;
        }
        if let Some(parent) = before {
            let emptied = self.children.get_mut(&parent).is_some_and(|children| {
                children.remove(&id);
                children.is_empty()
            });
            if emptied {
                self.children.remove(&parent);
                if let Parent::Folder(folder) = parent {
                    self.missing.remove(&folder);
                }
            }
        }
        if let Some(parent) = after {
            self.children.entry(parent).or_default().insert(id);
            if let Parent::Folder(folder) = parent
                && !self.is_folder(folder)
            {
                self.missing.insert(folder);
            }
        }
        if self.loops.contains(&id) {
            self.unloop(id, before);
        }
        let was = self.reachable.place(id);
        let (now, closed) = match after {
            None => (Top::Stray, Vec::new()),
            Some(Parent::Root) => (Top::Root, Vec::new()),
            Some(Parent::Trash) => (Top::Trash, Vec::new()),
            Some(Parent::Folder(folder)) => match self.loop_through(id, folder) {
                Some(closed) => (Top::Stray, closed),
                None if self.is_folder(folder) => (self.reachable.place(folder), Vec::new()),
                None => (Top::Stray, Vec::new()),
            },
        };
        if was != now {
            self.place_below(id, now);
        }
        self.loops.extend(closed);
    }

    /// the cycle `id` would close by sitting in `folder`, or `None` if there is none
    fn loop_through(&self, id: ItemId, folder: ItemId) -> Option<Vec<ItemId>> {
        let mut path = vec![id];
        let mut at = folder;
        for _ in 0..=self.items.len() {
            // an item that is not a folder holds nothing, so the walk up ends there
            if !self.is_folder(at) {
                return None;
            }
            if at == id {
                return Some(path);
            }
            // a walk into another cycle would never return here
            if self.loops.contains(&at) {
                return None;
            }
            path.push(at);
            match self.get(at).map(|item| item.parent.value) {
                Some(Parent::Folder(parent)) => at = parent,
                _ => return None,
            }
        }
        None
    }

    /// break the cycle `id` was in, which ran from its old parent `before` back to it
    fn unloop(&mut self, id: ItemId, before: Option<Parent>) {
        self.loops.remove(&id);
        let Some(Parent::Folder(mut at)) = before else {
            return;
        };
        while at != id && self.loops.remove(&at).is_some() {
            match self.get(at).map(|item| item.parent.value) {
                Some(Parent::Folder(parent)) => at = parent,
                _ => return,
            }
        }
    }

    /// put `id` and everything below it at `place`
    fn place_below(&mut self, id: ItemId, place: Top) {
        if self.is_document(id) || !self.children.contains_key(&Parent::Folder(id)) {
            let alone = if self.items.contains_key(&id) {
                place
            } else {
                Top::Stray
            };
            self.reachable.set(id, alone);
            return;
        }
        let mut seen: HashSet<ItemId> = HashSet::new();
        let mut pending = vec![id];
        while let Some(at) = pending.pop() {
            if !seen.insert(at) {
                continue;
            }
            if self.items.contains_key(&at) {
                self.reachable.set(at, place);
            } else {
                self.reachable.set(at, Top::Stray);
            }
            if let Some(children) = self
                .children
                .get(&Parent::Folder(at))
                .filter(|_| !self.is_document(at))
            {
                pending.extend(children.iter().copied());
            }
        }
    }

    /// rebuild every index from the items
    fn index(&mut self) {
        let mut children: OrdMap<Parent, OrdSet<ItemId>> = OrdMap::new();
        for (id, item) in &self.items {
            children.entry(item.0.parent.value).or_default().insert(*id);
        }
        self.missing = children
            .keys()
            .filter_map(|parent| match parent {
                Parent::Folder(folder) if !self.is_folder(*folder) => Some(*folder),
                _ => None,
            })
            .collect();
        self.children = children;
        let walk = |from: Parent| {
            let mut found: OrdSet<ItemId> = OrdSet::new();
            let mut pending: Vec<ItemId> = self
                .children
                .get(&from)
                .map_or_default(|children| children.iter().copied().collect());
            while let Some(id) = pending.pop() {
                if found.insert(id).is_some() || !self.is_folder(id) {
                    continue;
                }
                if let Some(nested) = self.children.get(&Parent::Folder(id)) {
                    pending.extend(nested.iter().copied());
                }
            }
            found
        };
        self.reachable = Reachability {
            root: walk(Parent::Root),
            trash: walk(Parent::Trash),
        };
        self.loops = self.cycles();
        self.strays = OrdSet::new();
    }

    /// the items whose chain of parents leads back to them
    fn cycles(&self) -> OrdSet<ItemId> {
        let mut finished: HashSet<ItemId> = HashSet::new();
        let mut cycled: OrdSet<ItemId> = OrdSet::new();
        for start in self.items.keys() {
            let mut path: Vec<ItemId> = Vec::new();
            let mut on_path: HashMap<ItemId, usize> = HashMap::new();
            let mut at = *start;
            while !finished.contains(&at) {
                if let Some(&index) = on_path.get(&at) {
                    cycled.extend(path.iter().skip(index).copied());
                    break;
                }
                on_path.insert(at, path.len());
                path.push(at);
                match self.get(at).map(|item| item.parent.value) {
                    Some(Parent::Folder(parent)) if self.is_folder(parent) => {
                        at = parent;
                    }
                    _ => break,
                }
            }
            finished.extend(path);
        }
        cycled
    }
}

#[cfg(test)]
mod tests {
    use super::{Item, Top, Tree};
    use crate::entities::InstallId;
    use crate::entities::{ItemId, Parent};
    use crate::fake::id;
    use crate::library::stamp::{Stamp, Stamped, Writer};
    use proptest::prelude::*;
    use std::sync::Arc;

    fn stamp(millis: u64) -> Stamp {
        Stamp {
            millis,
            writer: Writer::Install(InstallId::named("a")),
        }
    }

    fn item(name: &str, parent: Parent, millis: u64) -> Item {
        Item {
            document_kind: None,
            template: false,
            account_size_bytes: 0,
            hash: None,
            files: super::no_files(),
            content: None,
            name: Stamped::new(name.to_owned(), stamp(millis)),
            parent: Stamped::new(parent, stamp(millis)),
            starred: Stamped::new(false, stamp(millis)),
            last_opened_page: Stamped::new(None, Stamp::never()),
            unreadable: false,
            never_read: false,
        }
    }

    fn tree(items: &[(ItemId, Item)]) -> Tree {
        Tree::from_items(items.iter().cloned())
    }

    /// `tree` with every index rebuilt from its items
    fn rebuilt(tree: &Tree) -> Tree {
        Tree::from_shared(
            tree.items
                .iter()
                .map(|(id, item)| (*id, Arc::clone(&item.0))),
        )
    }

    fn document(name: &str, parent: Parent, millis: u64) -> Item {
        Item {
            document_kind: Some(crate::entities::DocumentKind::Notebook),
            ..item(name, parent, millis)
        }
    }

    /// whether `item` names a folder `derived` does not hold
    fn dangles(derived: &Tree, item: &Item) -> bool {
        matches!(
            item.parent.value,
            Parent::Folder(folder) if !derived.is_folder(folder)
        )
    }

    /// the tree to show for `derived`, built from its items
    fn shown_from_scratch(derived: &Tree) -> Tree {
        let looped = derived.cycles();
        let mut shown = Tree::from_items(derived.items().map(|(id, item)| (id, item.clone())));
        shown.strays = derived
            .items()
            .filter(|(_, item)| dangles(derived, item))
            .map(|(id, _)| id)
            .chain(looped)
            .collect();
        shown
    }

    fn assert_same_indexes(kept: &Tree, scratch: &Tree) {
        assert!(kept == scratch, "items");
        assert_eq!(kept.children, scratch.children, "children");
        assert_eq!(kept.reachable, scratch.reachable, "reachability");
        assert_eq!(kept.loops, scratch.loops, "loops");
        assert_eq!(kept.strays, scratch.strays, "strays");
        assert_eq!(kept.missing, scratch.missing, "missing");
    }

    #[test]
    fn reachability_walks_down_from_both_roots() {
        let ledger = tree(&[
            (id("folder"), item("folder", Parent::Root, 1)),
            (
                id("inside"),
                item("inside", Parent::Folder(id("folder")), 1),
            ),
            (id("binned"), item("binned", Parent::Trash, 1)),
            (
                id("under binned"),
                item("under binned", Parent::Folder(id("binned")), 1),
            ),
        ]);
        let reachable = ledger.reachable();
        assert_eq!(ledger.reachable.root.len(), 2);
        assert_eq!(ledger.trash_ids().count(), 2);
        assert_eq!(reachable.kept().len(), 4);

        assert!(ledger.in_root(id("inside")));
        assert!(!ledger.in_root(id("under binned")));
        assert_eq!(ledger.reachable.place(id("under binned")), Top::Trash);
        assert_ne!(
            ledger.get(id("under binned")).unwrap().parent.value,
            Parent::Trash
        );
    }

    #[test]
    fn a_shown_tree_marks_a_cycle_stray_and_leaves_what_hangs_below_it() {
        let ledger: Arc<Tree> = Arc::new(tree(&[
            (id("a"), item("a", Parent::Folder(id("c")), 1)),
            (id("b"), item("b", Parent::Folder(id("a")), 1)),
            (id("c"), item("c", Parent::Folder(id("b")), 1)),
            (id("below"), item("below", Parent::Folder(id("a")), 1)),
            (id("fine"), item("fine", Parent::Root, 1)),
        ]));
        let shown = Tree::shown(&ledger);
        for member in ["a", "b", "c"] {
            assert!(shown.stray(id(member)) && !shown.in_root(id(member)));
            assert_eq!(
                shown.get(id(member)).unwrap().parent.value,
                ledger.get(id(member)).unwrap().parent.value
            );
        }
        assert!(!shown.stray(id("below")));
        assert_eq!(
            shown.get(id("below")).unwrap().parent.value,
            Parent::Folder(id("a"))
        );
        assert!(!shown.in_root(id("below")));
        assert!(
            !ledger.stray(id("a")),
            "and the tree it came from is untouched"
        );
        assert_same_indexes(&shown, &shown_from_scratch(&ledger));

        let plain: Arc<Tree> = Arc::new(tree(&[(id("fine"), item("fine", Parent::Root, 1))]));
        assert!(Arc::ptr_eq(&Tree::shown(&plain), &plain));
    }

    #[test]
    fn an_item_whose_folder_is_missing_is_shown_stray() {
        let ledger = tree(&[(
            id("orphan"),
            item("orphan", Parent::Folder(id("elsewhere")), 1),
        )]);
        assert!(!ledger.in_root(id("orphan")));
        assert_eq!(ledger.len(), 1);
        let shown = Tree::shown(&Arc::new(ledger));
        assert!(!shown.in_root(id("orphan")) && shown.stray(id("orphan")));
    }

    #[test]
    fn an_item_whose_parent_is_a_document_is_shown_stray() {
        let mut ledger = tree(&[
            (id("doc"), document("doc", Parent::Root, 1)),
            (id("inside"), item("inside", Parent::Folder(id("doc")), 1)),
            (id("below"), item("below", Parent::Folder(id("inside")), 1)),
        ]);
        assert!(!ledger.in_root(id("inside")) && !ledger.in_root(id("below")));
        let shown = Tree::shown(&Arc::new(ledger.clone()));
        assert!(!shown.in_root(id("inside")) && shown.stray(id("inside")));
        assert!(!shown.in_root(id("below")) && !shown.stray(id("below")));
        assert_eq!(shown.children(Parent::Folder(id("doc"))).count(), 1);

        ledger.insert(id("doc"), item("doc", Parent::Root, 2));
        assert!(ledger.in_root(id("inside")) && ledger.missing.is_empty());
        assert_same_indexes(&ledger, &rebuilt(&ledger));
        ledger.insert(id("doc"), document("doc", Parent::Root, 3));
        assert!(!ledger.in_root(id("below")));
        assert_same_indexes(&ledger, &rebuilt(&ledger));
        ledger.update(&id("below"), |item| {
            item.parent.value = Parent::Folder(id("doc"));
        });
        ledger.update(&id("doc"), |item| {
            item.parent.value = Parent::Folder(id("below"));
        });
        assert!(ledger.loops.is_empty(), "a document closes no cycle");
        assert_same_indexes(&ledger, &rebuilt(&ledger));
    }

    #[test]
    fn an_item_arriving_after_what_it_holds_takes_it_in() {
        let mut ledger = tree(&[(
            id("inside"),
            item("inside", Parent::Folder(id("folder")), 1),
        )]);
        ledger.insert(id("folder"), item("folder", Parent::Trash, 1));
        assert_eq!(ledger.reachable.place(id("inside")), Top::Trash);
        assert_eq!(ledger.children(Parent::Folder(id("folder"))).count(), 1);
        ledger.remove(&id("folder"));
        assert_eq!(ledger.reachable.place(id("inside")), Top::Stray);
        assert_same_indexes(&ledger, &rebuilt(&ledger));
    }

    #[test]
    fn closing_and_breaking_a_cycle_moves_what_hangs_below_it() {
        let mut ledger = tree(&[
            (id("a"), item("a", Parent::Root, 1)),
            (id("b"), item("b", Parent::Folder(id("a")), 1)),
            (id("c"), item("c", Parent::Folder(id("b")), 1)),
        ]);
        ledger.update(&id("a"), |item| {
            item.parent.value = Parent::Folder(id("c"));
        });
        assert_eq!(ledger.loops.len(), 3);
        assert!(ledger.reachable().kept().is_empty());
        assert_same_indexes(&ledger, &rebuilt(&ledger));

        ledger.update(&id("b"), |item| item.parent.value = Parent::Trash);
        assert!(ledger.loops.is_empty());
        assert_eq!(ledger.reachable.place(id("a")), Top::Trash);
        assert_same_indexes(&ledger, &rebuilt(&ledger));
    }

    #[test]
    fn descent_answers_the_move_destination_question() {
        let ledger = tree(&[
            (id("outer"), item("outer", Parent::Root, 1)),
            (id("inner"), item("inner", Parent::Folder(id("outer")), 1)),
            (id("other"), item("other", Parent::Root, 1)),
        ]);
        assert!(ledger.contains(id("outer"), id("inner")));
        assert!(ledger.contains(id("outer"), id("outer")));
        assert!(!ledger.contains(id("outer"), id("other")));
    }

    #[test]
    fn a_subtree_walk_ends_in_a_cycle() {
        let ledger = tree(&[
            (id("a"), item("a", Parent::Folder(id("b")), 1)),
            (id("b"), item("b", Parent::Folder(id("a")), 1)),
            (id("c"), item("c", Parent::Folder(id("b")), 1)),
        ]);
        let mut below = ledger.subtree(id("a"));
        below.sort();
        let mut expected = vec![id("a"), id("b"), id("c")];
        expected.sort();
        assert_eq!(below, expected);
    }

    #[test]
    fn a_subtree_walk_ends_at_a_document() {
        let ledger = tree(&[
            (id("folder"), item("folder", Parent::Root, 1)),
            (id("doc"), document("doc", Parent::Folder(id("folder")), 1)),
            (id("under"), item("under", Parent::Folder(id("doc")), 1)),
        ]);
        let mut below = ledger.subtree(id("folder"));
        below.sort();
        let mut expected = vec![id("folder"), id("doc")];
        expected.sort();
        assert_eq!(below, expected);
    }

    #[test]
    fn descent_stops_inside_a_cycle() {
        let ledger = tree(&[
            (id("a"), item("a", Parent::Folder(id("b")), 1)),
            (id("b"), item("b", Parent::Folder(id("a")), 1)),
        ]);
        assert!(!ledger.contains(id("elsewhere"), id("a")));
    }

    #[test]
    fn reachability_follows_a_change() {
        let mut ledger = tree(&[(id("a"), item("a", Parent::Root, 1))]);
        assert!(ledger.in_root(id("a")));
        ledger.update(&id("a"), |item| {
            item.parent = Stamped::new(Parent::Trash, stamp(9));
        });
        assert!(!ledger.in_root(id("a")));
        assert!(ledger.in_trash(id("a")));
    }

    #[test]
    fn a_clone_keeps_what_it_had_when_the_original_changes() {
        let ledger = tree(&[(id("a"), item("a", Parent::Root, 1))]);
        let mut copy = ledger.clone();
        copy.update(&id("a"), |item| {
            item.parent = Stamped::new(Parent::Trash, stamp(9));
        });
        assert!(!copy.in_root(id("a")));
        assert!(ledger.in_root(id("a")));
        assert_eq!(ledger.get(id("a")).unwrap().parent.value, Parent::Root);
    }

    #[test]
    fn a_tree_saved_as_a_map_of_items_reads_back() {
        let ledger = tree(&[
            (id("folder"), item("folder", Parent::Root, 1)),
            (
                id("inside"),
                item("inside", Parent::Folder(id("folder")), 2),
            ),
        ]);
        let saved = serde_json::to_value(&ledger).unwrap();
        let items = saved["items"].as_object().unwrap();
        assert_eq!(items.len(), 2);
        assert!(items.contains_key(&id("inside").to_string()));
        let read: Tree = serde_json::from_value(saved).unwrap();
        assert_same_indexes(&read, &ledger);
    }

    #[test]
    fn what_differs_counts_items_whose_place_moved_with_a_folder() {
        let before = tree(&[
            (id("folder"), item("folder", Parent::Root, 1)),
            (
                id("inside"),
                item("inside", Parent::Folder(id("folder")), 1),
            ),
            (id("aside"), item("aside", Parent::Root, 1)),
        ]);
        let mut after = before.clone();
        after.update(&id("folder"), |item| item.parent.value = Parent::Trash);
        assert_eq!(after.differing(&before), {
            let mut ids = vec![id("folder"), id("inside")];
            ids.sort();
            ids
        });
    }

    /// one edit of a random history over a few ids
    #[derive(Debug, Clone)]
    enum Op {
        /// insert a folder, or a document if the flag is set
        Insert(usize, Option<usize>, bool),
        Remove(usize),
        Move(usize, Option<usize>),
        Trash(usize),
        Rename(usize),
        /// hold a copy of the tree as it is
        Hold,
    }

    const IDS: usize = 7;

    fn op() -> impl Strategy<Value = Op> {
        let slot = 0..IDS;
        let parent = proptest::option::of(0..IDS);
        prop_oneof![
            3 => (slot.clone(), parent.clone(), proptest::bool::weighted(0.25))
                .prop_map(|(at, parent, document)| Op::Insert(at, parent, document)),
            1 => slot.clone().prop_map(Op::Remove),
            4 => (slot.clone(), parent).prop_map(|(at, parent)| Op::Move(at, parent)),
            1 => slot.clone().prop_map(Op::Trash),
            1 => slot.prop_map(Op::Rename),
            1 => Just(Op::Hold),
        ]
    }

    fn slot(at: usize) -> ItemId {
        id(&format!("slot {at}"))
    }

    fn under(parent: Option<usize>) -> Parent {
        parent.map_or(Parent::Root, |at| Parent::Folder(slot(at)))
    }

    proptest! {
        #![proptest_config(crate::proptest_config(512))]

        #[test]
        fn kept_indexes_match_a_rebuild_after_any_history(
            history in proptest::collection::vec(op(), 0..60)
        ) {
            let mut ledger = Tree::default();
            let mut held: Vec<(Tree, Tree)> = Vec::new();
            for (step, op) in history.into_iter().enumerate() {
                let millis = u64::try_from(step).unwrap();
                match op {
                    Op::Insert(at, parent, false) => {
                        ledger.insert(slot(at), item("made", under(parent), millis));
                    }
                    Op::Insert(at, parent, true) => {
                        ledger.insert(slot(at), document("made", under(parent), millis));
                    }
                    Op::Remove(at) => ledger.remove(&slot(at)),
                    Op::Move(at, parent) => {
                        ledger.update(&slot(at), |item| item.parent = Stamped::new(under(parent), stamp(millis)));
                    }
                    Op::Trash(at) => {
                        ledger.update(&slot(at), |item| item.parent = Stamped::new(Parent::Trash, stamp(millis)));
                    }
                    Op::Rename(at) => {
                        ledger.update(&slot(at), |item| {
                            item.name = Stamped::new(format!("name {millis}"), stamp(millis));
                        });
                    }
                    Op::Hold => held.push((ledger.clone(), rebuilt(&ledger))),
                }
                assert_same_indexes(&ledger, &rebuilt(&ledger));
                let derived = Arc::new(ledger.clone());
                assert_same_indexes(&Tree::shown(&derived), &shown_from_scratch(&ledger));
            }
            for (copy, then) in &held {
                assert_same_indexes(copy, then);
            }
        }
    }
}
