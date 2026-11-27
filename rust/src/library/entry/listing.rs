//! every item of a library at one version, and the items a version changed

use super::Entry;
use crate::entities::ItemId;
use crate::library::ledger::Delta;
use crate::library::tree::{Item, OwnedItems, SharedItems, Tree};
use crate::library::{LibraryRef, LibraryVersion};
use crate::poison::lock;
use std::fmt::{self, Debug, Formatter};
use std::sync::Arc;

/// every item of a library at one version, whether under the root, the trash or neither
#[derive(Clone)]
pub struct Entries<R> {
    library: R,
    tree: Arc<Tree>,
    version: LibraryVersion,
}

impl<R> Debug for Entries<R> {
    fn fmt(&self, formatter: &mut Formatter<'_>) -> fmt::Result {
        formatter
            .debug_struct("Entries")
            .field("version", &self.version)
            .field("len", &self.tree.len())
            .finish_non_exhaustive()
    }
}

impl<R: LibraryRef> Entries<R> {
    /// every item of `library` as it is now, including edits not yet sent
    pub(crate) fn of(library: R) -> Self {
        let (tree, version) = {
            let state = lock(&library.library().state);
            (
                Arc::clone(&state.ledger.shown),
                LibraryVersion::new(library.library().stamp, state.ledger.changes_log.version),
            )
        };
        Self {
            library,
            tree,
            version,
        }
    }
}

impl<R> Entries<R> {
    /// the library's version these items are from
    #[must_use]
    pub const fn version(&self) -> LibraryVersion {
        self.version
    }

    /// the number of items
    #[must_use]
    pub fn len(&self) -> usize {
        self.tree.len()
    }

    /// whether there are no items
    #[must_use]
    pub fn is_empty(&self) -> bool {
        self.tree.is_empty()
    }
}

impl<R: Clone> Entries<R> {
    /// the items, in id order
    #[must_use]
    pub fn iter(&self) -> EntriesIter<'_, R> {
        EntriesIter {
            entries: self,
            items: self.tree.shared(),
        }
    }
}

impl<'entries, R: Clone> IntoIterator for &'entries Entries<R> {
    type Item = Entry<R>;
    type IntoIter = EntriesIter<'entries, R>;

    fn into_iter(self) -> EntriesIter<'entries, R> {
        self.iter()
    }
}

/// the items of [`Entries`], in id order
#[derive(Clone)]
pub struct EntriesIter<'entries, R> {
    entries: &'entries Entries<R>,
    items: SharedItems<'entries>,
}

impl<R> Debug for EntriesIter<'_, R> {
    fn fmt(&self, formatter: &mut Formatter<'_>) -> fmt::Result {
        formatter
            .debug_struct("EntriesIter")
            .field("left", &self.items.len())
            .finish_non_exhaustive()
    }
}

impl<R: Clone> EntriesIter<'_, R> {
    fn entry(&self, (id, item): (ItemId, &Arc<Item>)) -> Entry<R> {
        Entry::of(
            self.entries.library.clone(),
            Arc::clone(&self.entries.tree),
            id,
            Arc::clone(item),
        )
    }
}

impl<R: Clone> Iterator for EntriesIter<'_, R> {
    type Item = Entry<R>;

    fn next(&mut self) -> Option<Entry<R>> {
        let next = self.items.next()?;
        Some(self.entry(next))
    }

    fn size_hint(&self) -> (usize, Option<usize>) {
        self.items.size_hint()
    }
}

impl<R: Clone> DoubleEndedIterator for EntriesIter<'_, R> {
    fn next_back(&mut self) -> Option<Entry<R>> {
        let next = self.items.next_back()?;
        Some(self.entry(next))
    }
}

impl<R: Clone> ExactSizeIterator for EntriesIter<'_, R> {}

impl<R: Clone> std::iter::FusedIterator for EntriesIter<'_, R> {}

impl<R: Clone> IntoIterator for Entries<R> {
    type Item = Entry<R>;
    type IntoIter = EntriesIntoIter<R>;

    fn into_iter(self) -> EntriesIntoIter<R> {
        EntriesIntoIter {
            items: self.tree.owned(),
            library: self.library,
            tree: self.tree,
        }
    }
}

/// the items of [`Entries`], in id order, owning them
#[derive(Clone)]
pub struct EntriesIntoIter<R> {
    library: R,
    tree: Arc<Tree>,
    items: OwnedItems,
}

impl<R> Debug for EntriesIntoIter<R> {
    fn fmt(&self, formatter: &mut Formatter<'_>) -> fmt::Result {
        formatter
            .debug_struct("EntriesIntoIter")
            .field("left", &self.items.len())
            .finish_non_exhaustive()
    }
}

impl<R: Clone> EntriesIntoIter<R> {
    fn entry(&self, (id, item): (ItemId, Arc<Item>)) -> Entry<R> {
        Entry::of(self.library.clone(), Arc::clone(&self.tree), id, item)
    }
}

impl<R: Clone> Iterator for EntriesIntoIter<R> {
    type Item = Entry<R>;

    fn next(&mut self) -> Option<Entry<R>> {
        let next = self.items.next()?;
        Some(self.entry(next))
    }

    fn size_hint(&self) -> (usize, Option<usize>) {
        self.items.size_hint()
    }
}

impl<R: Clone> DoubleEndedIterator for EntriesIntoIter<R> {
    fn next_back(&mut self) -> Option<Entry<R>> {
        let next = self.items.next_back()?;
        Some(self.entry(next))
    }
}

impl<R: Clone> ExactSizeIterator for EntriesIntoIter<R> {}

impl<R: Clone> std::iter::FusedIterator for EntriesIntoIter<R> {}

/// the changes to a library after a version
#[derive(Clone)]
pub struct Changes<R> {
    library: R,
    stamp: u32,
    delta: Delta,
}

impl<R> Debug for Changes<R> {
    fn fmt(&self, formatter: &mut Formatter<'_>) -> fmt::Result {
        formatter
            .debug_struct("Changes")
            .field("to", &self.delta.to)
            .finish_non_exhaustive()
    }
}

impl<R: LibraryRef> Changes<R> {
    /// the changes to `library` after `version`, if the library still remembers that version
    pub(crate) fn since(library: R, version: LibraryVersion) -> Option<Self> {
        let stamp = library.library().stamp;
        let version = version.within(stamp)?;
        let delta = {
            let state = lock(&library.library().state);
            state
                .ledger
                .changes_log
                .delta(version, &state.ledger.shown)?
        };
        Some(Self {
            library,
            stamp,
            delta,
        })
    }
}

impl<R> Changes<R> {
    /// the library's version these changes bring a reader to
    #[must_use]
    pub const fn version(&self) -> LibraryVersion {
        LibraryVersion::new(self.stamp, self.delta.to)
    }

    /// the ids of the items removed, in id order
    pub fn removed(&self) -> impl Iterator<Item = ItemId> + '_ {
        self.delta.removed()
    }
}

impl<R: Clone> Changes<R> {
    /// the items made or changed, as they are now, in id order
    pub fn changed(&self) -> impl Iterator<Item = Entry<R>> + '_ {
        self.delta.changed().map(|(id, item)| {
            Entry::of(
                self.library.clone(),
                Arc::clone(&self.delta.tree),
                id,
                Arc::clone(item),
            )
        })
    }
}
