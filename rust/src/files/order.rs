//! the order a document's pages are shown in

use super::{PageEntry, PageList};
use std::cmp::Ordering;
use std::collections::BTreeMap;

impl PageList {
    /// the pages that are not deleted, in the order the tablet shows them
    pub fn ordered(&self) -> impl DoubleEndedIterator<Item = &PageEntry> + ExactSizeIterator {
        let table = author_table(self);
        let mut pages: Vec<&PageEntry> = self
            .pages
            .iter()
            .filter(|page| page.deleted.is_none())
            .collect();
        pages.sort_by(|left, right| entry_order(left, right, &table));
        pages.into_iter()
    }
}

/// the order of two pages of a page list, by [`page_rank`] and then page id
pub(crate) fn entry_order(
    left: &PageEntry,
    right: &PageEntry,
    table: &BTreeMap<u16, String>,
) -> Ordering {
    // the rank starts with the `idx`, so the author table is only read for a tie
    left.idx
        .value
        .cmp(&right.idx.value)
        .then_with(|| {
            let left_rank = page_rank(&left.idx.value, Some(left.idx.timestamp.author), table);
            let right_rank = page_rank(&right.idx.value, Some(right.idx.timestamp.author), table);
            left_rank.cmp(&right_rank)
        })
        .then_with(|| left.id.text().as_str().cmp(right.id.text().as_str()))
}

/// the order of two pages as a page list keeps them, with deleted pages last
#[cfg(feature = "client")]
pub(crate) fn list_order(
    left: &PageEntry,
    right: &PageEntry,
    table: &BTreeMap<u16, String>,
) -> Ordering {
    left.deleted
        .is_some()
        .cmp(&right.deleted.is_some())
        .then_with(|| entry_order(left, right, table))
}

/// a stamp as `(author, counter)`, or `None` if it is not `author:counter`
#[cfg(feature = "page")]
pub(crate) fn parse_stamp(stamp: &str) -> Option<(u64, u64)> {
    let (author, counter) = stamp.split_once(':')?;
    Some((author.parse().ok()?, counter.parse().ok()?))
}

/// a `cPages` author table as slot to lower-case uuid
pub(crate) fn author_table(page_list: &PageList) -> BTreeMap<u16, String> {
    page_list
        .authors
        .iter()
        .flatten()
        .filter_map(|row| Some((u16::try_from(row.author).ok()?, row.uuid.lowered())))
        .collect()
}

/// the sort key of a page before its page id, by `idx` and then the uuid of that `idx`'s author
// the uuid tie-break matches the tablet in all 103 shared-idx pairs of 355 real documents
pub(crate) fn page_rank<'key>(
    idx: &'key str,
    idx_author: Option<u64>,
    table: &'key BTreeMap<u16, String>,
) -> (&'key str, &'key str) {
    let author = idx_author
        .and_then(|author| u16::try_from(author).ok())
        .and_then(|slot| table.get(&slot))
        .map_or("", String::as_str);
    (idx, author)
}
