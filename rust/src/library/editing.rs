//! the edits to items, which are queued for the next sync

use super::error::Misplaced;
use super::ledger::Ledger;
use super::tree::Tree;
use super::{ItemEdit, Library, MoveError, NotHeld, PurgeError, RestoreError, Stamp, State};
use crate::entities::{ItemId, Parent};
use crate::platform::Platform;
use crate::poison::lock;
use std::sync::{Arc, MutexGuard};

/// edit items, where an edit of one item returns the tree that first shows it
impl<P: Platform> Library<P> {
    /// rename an item
    pub(crate) fn rename(&self, id: ItemId, name: &str) -> Result<Arc<Tree>, NotHeld> {
        let name = name.to_owned();
        self.edit_held(lock(&self.state), id, |stamp| ItemEdit::SetName {
            id,
            name,
            stamp,
        })
    }

    /// move an item, including into and out of the trash, after checking it and its new
    /// parent under one lock
    pub(crate) fn move_to(&self, id: ItemId, parent: Parent) -> Result<Arc<Tree>, MoveError> {
        let state = lock(&self.state);
        let tree = &state.ledger.derived;
        if tree.get(id).is_none() {
            return Err(NotHeld(id).into());
        }
        check_parent(tree, id, parent)?;
        Ok(self.edit_held(state, id, |stamp| ItemEdit::SetParent { id, parent, stamp })?)
    }

    /// move an item to the trash
    pub(crate) fn trash_item(&self, id: ItemId) -> Result<Arc<Tree>, NotHeld> {
        self.edit_held(lock(&self.state), id, |stamp| ItemEdit::SetParent {
            id,
            parent: Parent::Trash,
            stamp,
        })
    }

    /// move an item out of the trash to the root or a folder, after checking it and its new
    /// parent under one lock
    pub(crate) fn restore_to(&self, id: ItemId, parent: Parent) -> Result<Arc<Tree>, RestoreError> {
        let state = lock(&self.state);
        let ledger = &state.ledger;
        let tree = &ledger.derived;
        if tree.get(id).is_none() {
            return Err(NotHeld(id).into());
        }
        if !tree.in_trash(id) {
            return Err(RestoreError::NotInTrash(id));
        }
        check_parent(tree, id, parent)?;
        check_restore_parent(ledger, id, parent)?;
        Ok(self.edit_held(state, id, |stamp| ItemEdit::SetParent { id, parent, stamp })?)
    }

    /// remove an item from the account for good
    pub(crate) fn purge(&self, id: ItemId) -> Result<(), NotHeld> {
        self.edit_held(lock(&self.state), id, |stamp| ItemEdit::Purge {
            id,
            stamp,
            within: None,
        })
        .map(drop)
    }

    /// remove an item and everything below it from the account for good, and return the ids
    /// that were queued
    pub(crate) fn purge_all(&self, id: ItemId) -> Result<Vec<ItemId>, NotHeld> {
        let state = lock(&self.state);
        if state.ledger.derived.get(id).is_none() {
            return Err(NotHeld(id));
        }
        let doomed = state.ledger.derived.subtree(id);
        Ok(self.purge_each(state, doomed, |item| {
            (item != id).then_some(Parent::Folder(id))
        }))
    }

    /// purge everything in the trash and return the ids that were queued
    pub(crate) fn purge_trash(&self) -> Vec<ItemId> {
        let state = lock(&self.state);
        let doomed = state.ledger.derived.trash_ids().collect();
        self.purge_each(state, doomed, |_| Some(Parent::Trash))
    }

    /// purge each of `ids`, each in the trash, and none if one is not
    pub(crate) fn purge_trashed(&self, ids: &[ItemId]) -> Result<(), PurgeError> {
        let state = lock(&self.state);
        let tree = &state.ledger.derived;
        let mut doomed: Vec<ItemId> = Vec::with_capacity(ids.len());
        for id in ids {
            if tree.get(*id).is_none() {
                return Err(PurgeError::NotHeld(*id));
            }
            if !tree.in_trash(*id) {
                return Err(PurgeError::NotInTrash(*id));
            }
            if !doomed.contains(id) {
                doomed.push(*id);
            }
        }
        self.purge_each(state, doomed, |_| Some(Parent::Trash));
        Ok(())
    }

    /// queue a purge of each of `ids`, under the parent `within` gives it, and return them
    fn purge_each(
        &self,
        mut state: MutexGuard<'_, State>,
        ids: Vec<ItemId>,
        within: impl Fn(ItemId) -> Option<Parent>,
    ) -> Vec<ItemId> {
        for id in &ids {
            let stamp = self.stamp();
            state.ledger.edit(ItemEdit::Purge {
                id: *id,
                stamp,
                within: within(*id),
            });
        }
        drop(state);
        self.announce();
        ids
    }

    /// star or unstar an item
    pub(crate) fn star(&self, id: ItemId, starred: bool) -> Result<Arc<Tree>, NotHeld> {
        self.edit_held(lock(&self.state), id, |stamp| ItemEdit::SetStarred {
            id,
            starred,
            stamp,
        })
    }

    /// set the page the reader was last on, counting from zero
    pub(crate) fn set_last_opened_page(&self, id: ItemId, page: u32) -> Result<Arc<Tree>, NotHeld> {
        self.edit_held(lock(&self.state), id, |stamp| ItemEdit::SetLastOpenedPage {
            id,
            page,
            stamp,
        })
    }

    /// queue an edit to an item the library holds, under the lock of `state`
    fn edit_held(
        &self,
        mut state: MutexGuard<'_, State>,
        id: ItemId,
        make: impl FnOnce(Stamp) -> ItemEdit,
    ) -> Result<Arc<Tree>, NotHeld> {
        if state.ledger.derived.get(id).is_none() {
            return Err(NotHeld(id));
        }
        let change = make(self.stamp());
        state.ledger.edit(change);
        let tree = Arc::clone(&state.ledger.shown);
        drop(state);
        self.announce();
        Ok(tree)
    }

    /// create a folder in `parent`, which takes any new folder, and return its id with the
    /// tree that first shows it
    pub(crate) fn create_folder_in(&self, name: &str, parent: Parent) -> (ItemId, Arc<Tree>) {
        let id = ItemId::mint();
        let tree = {
            let mut state = lock(&self.state);
            let stamp = self.stamp();
            state.ledger.edit(ItemEdit::Create {
                id,
                name: name.to_owned(),
                parent,
                document_kind: None,
                template: false,
                starred: false,
                size_bytes: 0,
                stamp,
                last_opened_page: None,
                opened_stamp: stamp,
            });
            Arc::clone(&state.ledger.shown)
        };
        self.announce();
        (id, tree)
    }
}

/// check that a restore's `parent` is a folder the library has and does not show in the trash
fn check_restore_parent(ledger: &Ledger, id: ItemId, parent: Parent) -> Result<(), RestoreError> {
    match parent {
        // a folder of a parent cycle is shown at the root, so only the trash is refused
        Parent::Folder(folder) if ledger.shown.in_trash(folder) => {
            Err(RestoreError::ParentInTrash { id, parent: folder })
        }
        Parent::Folder(_) | Parent::Root | Parent::Trash => Ok(()),
    }
}

/// check that `parent` is not `id` or inside `id`
fn check_parent(tree: &Tree, id: ItemId, parent: Parent) -> Result<(), Misplaced> {
    match parent {
        Parent::Folder(folder) if tree.contains(id, folder) => {
            Err(Misplaced { id, parent: folder })
        }
        Parent::Folder(_) | Parent::Root | Parent::Trash => Ok(()),
    }
}
