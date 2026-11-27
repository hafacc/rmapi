//! the tag names a library uses

use super::document::EditableFile;
use super::{Library, ReadFailure};
use crate::entities::ItemId;
use crate::files::Content;
use crate::platform::Platform;
use crate::poison::lock;
use std::collections::BTreeSet;
use std::fmt::{self, Debug, Formatter};
use std::iter::FusedIterator;
use std::sync::Arc;

/// the tag names a library uses, sorted by bytes, each once
#[derive(Clone, PartialEq, Eq)]
pub struct TagNames(Box<[Box<str>]>);

impl Debug for TagNames {
    fn fmt(&self, formatter: &mut Formatter<'_>) -> fmt::Result {
        formatter.debug_list().entries(self.iter()).finish()
    }
}

impl TagNames {
    /// the names, sorted by bytes
    #[must_use]
    pub fn iter(&self) -> TagNamesIter<'_> {
        TagNamesIter(self.0.iter())
    }

    /// the number of names
    #[must_use]
    pub const fn len(&self) -> usize {
        self.0.len()
    }

    /// whether no tag is in use
    #[must_use]
    pub const fn is_empty(&self) -> bool {
        self.0.is_empty()
    }

    /// whether `name` is in use
    #[must_use]
    pub fn contains(&self, name: &str) -> bool {
        self.0.binary_search_by(|held| (**held).cmp(name)).is_ok()
    }
}

impl IntoIterator for TagNames {
    type Item = Box<str>;
    type IntoIter = TagNamesIntoIter;

    fn into_iter(self) -> TagNamesIntoIter {
        TagNamesIntoIter(self.0.into_iter())
    }
}

/// the names of [`TagNames`], given up, sorted by bytes
#[derive(Debug, Clone)]
pub struct TagNamesIntoIter(std::vec::IntoIter<Box<str>>);

impl Iterator for TagNamesIntoIter {
    type Item = Box<str>;

    fn next(&mut self) -> Option<Box<str>> {
        self.0.next()
    }

    fn size_hint(&self) -> (usize, Option<usize>) {
        self.0.size_hint()
    }
}

impl DoubleEndedIterator for TagNamesIntoIter {
    fn next_back(&mut self) -> Option<Box<str>> {
        self.0.next_back()
    }
}

impl ExactSizeIterator for TagNamesIntoIter {}

impl FusedIterator for TagNamesIntoIter {}

impl<'names> IntoIterator for &'names TagNames {
    type Item = &'names str;
    type IntoIter = TagNamesIter<'names>;

    fn into_iter(self) -> TagNamesIter<'names> {
        self.iter()
    }
}

/// the names of [`TagNames`], sorted by bytes
#[derive(Debug, Clone)]
pub struct TagNamesIter<'names>(std::slice::Iter<'names, Box<str>>);

impl<'names> Iterator for TagNamesIter<'names> {
    type Item = &'names str;

    fn next(&mut self) -> Option<&'names str> {
        self.0.next().map(|name| &**name)
    }

    fn size_hint(&self) -> (usize, Option<usize>) {
        self.0.size_hint()
    }
}

impl DoubleEndedIterator for TagNamesIter<'_> {
    fn next_back(&mut self) -> Option<Self::Item> {
        self.0.next_back().map(|name| &**name)
    }
}

impl ExactSizeIterator for TagNamesIter<'_> {}

impl FusedIterator for TagNamesIter<'_> {}

/// the names of a document's or folder's tags, and those of a document's pages not deleted
fn names_in(content: &Content) -> impl Iterator<Item = &str> {
    let item = content
        .tags()
        .into_iter()
        .flat_map(crate::files::Tags::names);
    let pages = content.as_document().into_iter().flat_map(|document| {
        let live: BTreeSet<_> = document.page_order().collect();
        document
            .page_tags()
            .into_iter()
            .flatten()
            .filter(move |tag| live.contains(&tag.page_id))
            .map(|tag| tag.name.as_str())
    });
    item.chain(pages)
}

/// list the tags in use
impl<P: Platform> Library<P> {
    /// work out again the `.content` with unsent edits of each item with some, which the shown
    /// tree shows, as after a sync brought in the account's copies or a load
    pub(crate) async fn reshow_edited(&self) {
        let _edits = self.edit_gate.lock().await;
        let edited: Vec<ItemId> = lock(&self.state)
            .ledger
            .documents
            .keys()
            .filter(|(_, file)| *file == EditableFile::Content)
            .map(|(id, _)| *id)
            .collect();
        for id in edited {
            // one that cannot be read keeps what was last shown, and a sync reports it
            if let Ok(Some(content)) = self.content(id).await {
                lock(&self.state).ledger.show_edited(id, content);
            }
        }
    }

    /// every tag name on a document, folder or page outside the trash, with the edits not yet
    /// sent
    ///
    /// A page's tags count while the document lists the page, and not once it is deleted.
    ///
    /// It reads only what the library holds, so it fetches nothing and works offline.
    ///
    /// # Errors
    /// The store's error if it fails.
    pub async fn tags(&self) -> Result<TagNames, P::Error> {
        let (tree, edited) = {
            let state = lock(&self.state);
            let ledger = &state.ledger;
            let edited: BTreeSet<ItemId> = ledger
                .documents
                .keys()
                .filter(|(_, file)| *file == EditableFile::Content)
                .map(|(id, _)| *id)
                .collect();
            (Arc::clone(&ledger.shown), edited)
        };
        let mut shown = Vec::new();
        let mut viewed: BTreeSet<ItemId> = BTreeSet::new();
        for id in edited {
            if tree.get(id).is_none() || tree.in_trash(id) {
                continue;
            }
            match self.content(id).await {
                Ok(content) => {
                    viewed.insert(id);
                    shown.extend(content);
                }
                // a sync keeps edits it cannot read out of the account, whose copy then stands,
                // and an item purged since the tree was taken has no tags in use
                Err(
                    ReadFailure::WrongContent { .. }
                    | ReadFailure::Copy(_)
                    | ReadFailure::NotHeld(_),
                ) => {}
                Err(ReadFailure::Store(error)) => return Err(error),
            }
        }
        let mut names: BTreeSet<&str> =
            shown.iter().flat_map(|content| names_in(content)).collect();
        for (id, item) in tree.items() {
            if !viewed.contains(&id) && !tree.in_trash(id) {
                names.extend(item.content().into_iter().flat_map(names_in));
            }
        }
        Ok(TagNames(names.into_iter().map(Box::from).collect()))
    }
}
