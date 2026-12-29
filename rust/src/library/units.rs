//! the files of an item that cannot stand without each other, which a sync sends together or
//! not at all

use super::document::EditableFile;
use super::tree::Item;
use crate::entities::{ItemId, PageId};
use crate::files::{Content, DocumentContent};
use std::collections::HashSet;

/// edited files of one item that cannot stand without each other
///
/// If one of them is not sent, for being unsaved or kept as a conflict, none is.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) enum Unit {
    /// a template made here and its `.template`, which no device reads the item without
    Template(ItemId),
    /// a document's `.content` and the pages with ink that the account's does not list, which
    /// only this one can
    Pages { id: ItemId, pages: Vec<PageId> },
}

impl Unit {
    /// the unit of item `id`, whose edited files are `files` and which the account holds as
    /// `held`, or the library if the account does not
    pub(crate) fn of(id: ItemId, files: &[EditableFile], held: &Item) -> Option<Self> {
        if held.hash.is_none() && files.contains(&EditableFile::Template) {
            return Some(Self::Template(id));
        }
        if !files.contains(&EditableFile::Content) {
            return None;
        }
        // by the list alone, since the account can hold ink of a page it lists nowhere
        let known = listed(held.content.as_deref());
        let pages: Vec<PageId> = files
            .iter()
            .filter_map(|file| file.page())
            .filter(|page| !known.contains(page))
            .collect();
        (!pages.is_empty()).then_some(Self::Pages { id, pages })
    }

    /// the item
    pub(crate) const fn id(&self) -> ItemId {
        match self {
            Self::Template(id) | Self::Pages { id, .. } => *id,
        }
    }

    /// the files that go together
    pub(crate) fn files(&self) -> Vec<EditableFile> {
        match self {
            Self::Template(_) => vec![EditableFile::Template],
            Self::Pages { pages, .. } => std::iter::once(EditableFile::Content)
                .chain(pages.iter().copied().map(EditableFile::Page))
                .collect(),
        }
    }
}

/// the pages `content` lists
pub(crate) fn listed(content: Option<&Content>) -> HashSet<PageId> {
    content
        .and_then(Content::as_document)
        .into_iter()
        .flat_map(DocumentContent::page_order)
        .collect()
}
