//! the library's version and the items each recent version changed

use crate::entities::ItemId;
use crate::library::tree::{Item, Tree};
use std::collections::VecDeque;
use std::sync::Arc;

/// the items of `tree` that changed after a version
#[derive(Debug, Clone)]
pub(crate) struct Delta {
    /// the version this brings a reader to
    pub(crate) to: u64,
    /// the library at that version
    pub(crate) tree: Arc<Tree>,
    /// the ids of the items made, changed or removed, in id order
    ids: Vec<ItemId>,
}

impl Delta {
    /// the items made or changed, as they are now, in id order
    pub(crate) fn changed(&self) -> impl Iterator<Item = (ItemId, &Arc<Item>)> {
        self.ids
            .iter()
            .filter_map(|id| Some((*id, self.tree.get_arc(*id)?)))
    }

    /// the ids of the items removed, in id order
    pub(crate) fn removed(&self) -> impl Iterator<Item = ItemId> + '_ {
        self.ids
            .iter()
            .copied()
            .filter(|id| self.tree.get_arc(*id).is_none())
    }
}

/// the number of versions whose changes a library remembers
const REMEMBERED_VERSIONS: usize = 256;

/// the library's version and the items each recent version changed
#[derive(Debug, Default)]
pub(crate) struct ChangeLog {
    pub(crate) version: u64,
    recent: VecDeque<(u64, Vec<ItemId>)>,
    /// whether a version has come since listeners were last notified
    pub(crate) unannounced: bool,
}

impl ChangeLog {
    pub(super) fn touched(&mut self, ids: impl IntoIterator<Item = ItemId>) {
        let ids: Vec<ItemId> = ids.into_iter().collect();
        if ids.is_empty() {
            return;
        }
        self.version = self.version.saturating_add(1);
        self.recent.push_back((self.version, ids));
        while self.recent.len() > REMEMBERED_VERSIONS {
            self.recent.pop_front();
        }
        self.unannounced = true;
    }

    /// the ids of the items changed after `version`, or `None` if it is too old or unknown
    pub(crate) fn since(&self, version: u64) -> Option<Vec<ItemId>> {
        let oldest = self
            .recent
            .front()
            .map_or(self.version, |(first, _)| first.saturating_sub(1));
        if version < oldest || version > self.version {
            return None;
        }
        let mut ids: Vec<ItemId> = self
            .recent
            .iter()
            .filter(|(at, _)| *at > version)
            .flat_map(|(_, ids)| ids.iter().copied())
            .collect();
        ids.sort();
        ids.dedup();
        Some(ids)
    }

    /// the changes after `version` as `shown` holds them, or `None` if it is too old or unknown
    pub(crate) fn delta(&self, version: u64, shown: &Arc<Tree>) -> Option<Delta> {
        Some(Delta {
            to: self.version,
            tree: Arc::clone(shown),
            ids: self.since(version)?,
        })
    }

    /// forget the history
    pub(crate) fn reset(&mut self) {
        *self = Self::default();
    }
}
