//! editing a document's `.content` as one author

use crate::crdt::joining_slot;
use crate::entities::DocumentKind;
use crate::entities::{ItemId, PageId};
#[cfg(feature = "library")]
use crate::files::Content;
use crate::files::merge::{idx_run, visit_map_stamps};
use crate::files::order::{author_table, list_order};
use crate::files::{
    AuthorEntry, AuthorUuid, CrdtStamp, DocumentFields, LegacyPages, Nullable, Number, PageEntry,
    PageList, Timestamped,
};
#[cfg(feature = "client")]
use crate::files::{PageTag, add_page_tag};
use serde::{Deserialize, Serialize};
use serde_json::{Map, Value};
use std::collections::{BTreeMap, BTreeSet};
#[cfg(feature = "client")]
use std::collections::{HashMap, HashSet};
use std::error::Error as StdError;
use std::fmt::{self, Display, Formatter};

/// the end of its document a page goes at
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum PagePosition {
    /// before every page
    Start,
    /// after every page
    End,
}

/// the place of a page in a document
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub(crate) enum PageSlot {
    /// before every page
    Start,
    /// after every page
    End,
    /// right after this page
    After(PageId),
}

impl From<PagePosition> for PageSlot {
    fn from(position: PagePosition) -> Self {
        match position {
            PagePosition::Start => Self::Start,
            PagePosition::End => Self::End,
        }
    }
}

/// why an edit of a document's `.content` was refused
#[derive(Debug, Clone, PartialEq, Eq)]
#[non_exhaustive]
pub enum DocumentEditError {
    /// the document lists no such page, or lists it as deleted
    PageNotFound(PageId),
    /// the page list cannot be edited
    PageList(ContentEditError),
}

impl Display for DocumentEditError {
    fn fmt(&self, formatter: &mut Formatter<'_>) -> fmt::Result {
        match self {
            Self::PageNotFound(page) => Display::fmt(&PageNotFound(*page), formatter),
            Self::PageList(_) => formatter.write_str("the page list cannot be edited"),
        }
    }
}

impl From<PageNotFound> for DocumentEditError {
    fn from(PageNotFound(page): PageNotFound) -> Self {
        Self::PageNotFound(page)
    }
}

impl From<ContentEditError> for DocumentEditError {
    fn from(error: ContentEditError) -> Self {
        Self::PageList(error)
    }
}

impl StdError for DocumentEditError {
    fn source(&self) -> Option<&(dyn StdError + 'static)> {
        match self {
            Self::PageList(error) => Some(error),
            Self::PageNotFound(_) => None,
        }
    }
}

/// the document lists no such page, or lists it as deleted
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct PageNotFound(pub PageId);

impl Display for PageNotFound {
    fn fmt(&self, formatter: &mut Formatter<'_>) -> fmt::Result {
        write!(formatter, "the document lists no page {}", self.0)
    }
}

impl StdError for PageNotFound {}

/// why pages could not be copied into a document
#[derive(Debug, Clone, PartialEq, Eq)]
#[non_exhaustive]
pub enum CopyRefused {
    /// the source document lists no such page, or lists it as deleted
    PageNotFound {
        /// the source document
        id: ItemId,
        /// the page
        page: PageId,
    },
    /// the page shows a page of the source document's PDF or EPUB, which the tablet does not
    /// copy either
    FileBacked {
        /// the source document
        id: ItemId,
        /// the page, or `None` for one of a document that lists no page ids
        page: Option<PageId>,
        /// the page's index in the source document, from 0
        index: u32,
    },
    /// the target document refused the copies: its page list cannot be edited, or it does not
    /// list the page they go after
    Target {
        /// the target document
        id: ItemId,
        /// why it refused them
        error: DocumentEditError,
    },
}

impl Display for CopyRefused {
    fn fmt(&self, formatter: &mut Formatter<'_>) -> fmt::Result {
        match self {
            Self::PageNotFound { id, page } => {
                write!(formatter, "document {id} lists no page {page} to copy")
            }
            Self::FileBacked {
                id,
                page: Some(page),
                ..
            } => write!(
                formatter,
                "page {page} shows a page of the PDF or EPUB of document {id}, which cannot be copied"
            ),
            Self::FileBacked {
                id,
                page: None,
                index,
            } => write!(
                formatter,
                "the page at index {index} shows a page of the PDF or EPUB of document {id}, which cannot be copied"
            ),
            Self::Target { id, .. } => write!(formatter, "document {id} refused the copies"),
        }
    }
}

impl StdError for CopyRefused {
    fn source(&self) -> Option<&(dyn StdError + 'static)> {
        match self {
            Self::Target { error, .. } => Some(error),
            Self::PageNotFound { .. } | Self::FileBacked { .. } => None,
        }
    }
}

/// a page to copy into a document, with what it takes from its source
#[cfg(feature = "client")]
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub(crate) struct PageCopy {
    /// the new page's id
    pub(crate) page: PageId,
    /// the source page's `cPages` entry, if its document has `cPages`
    pub(crate) entry: Option<PageEntry>,
    /// the names of the source page's tags
    pub(crate) tags: Vec<String>,
}

/// a document to copy pages from, with the place of each page it lists
#[cfg(feature = "client")]
pub(crate) struct CopySource<'source> {
    id: ItemId,
    document: &'source DocumentFields,
    /// the place of each listed page in the page order
    places: HashMap<PageId, usize>,
    /// the `cPages` entry of each page
    entries: HashMap<PageId, &'source PageEntry>,
    /// the names of each page's tags
    tags: HashMap<PageId, Vec<&'source str>>,
    /// the `redirectionPageMap`, if it matches the `pages` list
    redirects: Option<&'source [i64]>,
}

#[cfg(feature = "client")]
impl<'source> CopySource<'source> {
    /// the document `id`, whose `.content` is `document`
    pub(crate) fn new(id: ItemId, document: &'source DocumentFields) -> Self {
        let mut places = HashMap::new();
        for (place, page) in document.page_order().enumerate() {
            places.entry(page).or_insert(place);
        }
        let mut entries = HashMap::new();
        for entry in document.page_list.iter().flat_map(|list| &list.pages) {
            entries.entry(entry.id).or_insert(entry);
        }
        let mut tags: HashMap<PageId, Vec<&str>> = HashMap::new();
        for tag in document.page_tags.iter().flatten() {
            tags.entry(tag.page_id).or_default().push(&tag.name);
        }
        Self {
            id,
            document,
            places,
            entries,
            tags,
            // a map that does not match the list says nothing of its pages, as in
            // edit_legacy_pages
            redirects: document
                .redirection_page_map
                .as_deref()
                .filter(|map| map.len() == legacy_ids(document).len()),
        }
    }

    /// the copy of the page `page` as the new page `new`
    ///
    /// # Errors
    /// [`CopyRefused::PageNotFound`] if the document does not list `page`, and
    /// [`CopyRefused::FileBacked`] if the page shows a page of its PDF or EPUB.
    pub(crate) fn copy(&self, page: PageId, new: PageId) -> Result<PageCopy, CopyRefused> {
        let id = self.id;
        let place = *self
            .places
            .get(&page)
            .ok_or(CopyRefused::PageNotFound { id, page })?;
        let entry = self.entries.get(&page).copied();
        if self.shows_file_page(entry, place) {
            Err(CopyRefused::FileBacked {
                id,
                page: Some(page),
                index: u32::try_from(place).unwrap_or(u32::MAX),
            })
        } else {
            let tags = self.tags.get(&page).into_iter().flatten();
            Ok(PageCopy {
                page: new,
                entry: entry.cloned(),
                tags: tags.map(|name| (*name).to_owned()).collect(),
            })
        }
    }

    /// whether the page at `place`, listed as `entry` in `cPages`, shows a page of the
    /// document's PDF or EPUB
    // a redirect that is not a whole number is taken as one to a page of the file
    fn shows_file_page(&self, entry: Option<&PageEntry>, place: usize) -> bool {
        if self.document.page_list.is_some() {
            entry
                .and_then(|entry| entry.redir.as_ref())
                .is_some_and(|redir| redir.value.as_i64().is_none_or(|shown| shown >= 0))
        } else {
            match self.redirects {
                Some(map) => map.get(place).is_some_and(|shown| *shown >= 0),
                None => self.document.file_type != DocumentKind::Notebook,
            }
        }
    }
}

/// add `copies` to a document's pages as the install `uuid`, the first at `at` and each other
/// right after the one before it, and return whether it stamped a write in `cPages`
///
/// In `cPages` each copy takes its source's template, scroll, last change and the keys this
/// crate does not name, restamped as written now, and a copy of a page with no template is
/// `Blank`, as a new page is. In a `pages` list, which holds none of these, a copy shows no
/// page of the file. A refused copy leaves the document as it was.
#[cfg(feature = "client")]
pub(crate) fn copy_document_pages(
    document: &mut DocumentFields,
    uuid: &str,
    copies: &[PageCopy],
    at: PageSlot,
) -> Result<bool, DocumentEditError> {
    let before = document.clone();
    let added = if edits_legacy(document) {
        copy_edits(copies, at)
            .try_for_each(|edit| edit_legacy_pages(document, edit))
            .map(|()| false)
    } else {
        with_pages_editor(document, uuid, |editor| editor.copy(copies, at))
    };
    if added.is_err() {
        *document = before;
    }
    added
}

/// the page adds that place `copies` as [`copy_document_pages`] does
#[cfg(feature = "client")]
pub(crate) fn copy_edits(copies: &[PageCopy], at: PageSlot) -> impl Iterator<Item = PagesEdit> {
    let after = copies.iter().map(|copy| PageSlot::After(copy.page));
    copies
        .iter()
        .zip(std::iter::once(at).chain(after))
        .map(|(copy, slot)| PagesEdit::Add(copy.page, slot))
}

/// give each copy of `copies` the tags of its source, added at `millis`
#[cfg(feature = "client")]
pub(crate) fn copy_page_tags(tags: &mut Option<Vec<PageTag>>, copies: &[PageCopy], millis: u64) {
    for copy in copies {
        for name in &copy.tags {
            add_page_tag(tags, copy.page, name, millis);
        }
    }
}

/// why a `.content` edit could not be made
#[derive(Debug, Clone, PartialEq, Eq)]
#[non_exhaustive]
pub enum ContentEditError {
    /// the document has no `cPages`
    NoPageList,
    /// no page index fits between the two neighbors
    NoRoom,
    /// the author table has no free author number for the install id
    AuthorsFull,
    /// the author table gives the install id an author number out of range
    DamagedAuthorTable,
    /// the page list already uses the highest counter
    CountersUsedUp,
    /// the document has a `cPages` page list, which its page ids come from
    HasPageList,
    /// the page ids list this page more than once
    DuplicatePage(PageId),
    /// the document is not an EPUB, whose page count is a layout the device works out
    NotEpub,
    /// the document has a PDF, which fixes its page count
    HasPdf,
}

impl Display for ContentEditError {
    fn fmt(&self, formatter: &mut Formatter<'_>) -> fmt::Result {
        match self {
            Self::NoPageList => formatter.write_str("the document has no page list yet"),
            Self::NoRoom => formatter.write_str("no page index fits between the neighboring pages"),
            Self::AuthorsFull => {
                formatter.write_str("the page list's author table cannot take another author")
            }
            Self::DamagedAuthorTable => formatter
                .write_str("the page list's author table numbers this install id out of range"),
            Self::CountersUsedUp => formatter.write_str("the page list's counters are used up"),
            Self::HasPageList => {
                formatter.write_str("the document's page ids come from its cPages page list")
            }
            Self::DuplicatePage(page) => write!(formatter, "the page ids list {page} twice"),
            Self::NotEpub => formatter.write_str("only an EPUB's page count can be set"),
            Self::HasPdf => {
                formatter.write_str("the document has a PDF, which fixes its page count")
            }
        }
    }
}

impl StdError for ContentEditError {}

/// why an edit did not apply to a `.content`
#[cfg(feature = "library")]
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) enum Refused {
    /// the document refused the edit
    Document(DocumentEditError),
    /// the `.content` or the edit is not one this crate writes
    Malformed,
}

/// the template of a new page
const NEW_PAGE_TEMPLATE: &str = "Blank";

/// a document's page list being edited as one install
// the pages are in the order `list_order` gives once `sort` has run
struct PagesEditor<'content, 'uuid> {
    page_list: &'content mut PageList,
    uuid: &'uuid str,
    slot: Slot,
    // `None` once the highest counter is used
    next_counter: Option<u64>,
    minted: bool,
    table: BTreeMap<u16, String>,
}

/// the author slot of the install editing a page list
enum Slot {
    /// the table holds the install at this slot
    Joined(u16),
    /// the table does not hold the install, which joins it, avoiding these slots, on its first
    /// stamp
    Joining(BTreeSet<u16>),
}

/// the stamps of the fields of a page list this crate names
fn named_stamps(page_list: &PageList) -> impl Iterator<Item = CrdtStamp> + '_ {
    let pages = page_list.pages.iter().flat_map(|page| {
        [
            Some(page.idx.timestamp),
            page.redir.as_ref().map(|write| write.timestamp),
            page.template.as_ref().map(|write| write.timestamp),
            page.scroll_time.as_ref().map(|write| write.timestamp),
            page.vertical_scroll.as_ref().map(|write| write.timestamp),
            page.deleted.as_ref().map(|write| write.timestamp),
        ]
        .into_iter()
        .flatten()
    });
    [
        page_list.last_opened.timestamp,
        page_list.original.timestamp,
    ]
    .into_iter()
    .chain(pages)
}

/// the keys of a page list, its author rows, its pages and their writes that this crate does
/// not name
fn other_keys(page_list: &PageList) -> impl Iterator<Item = &Map<String, Value>> {
    let pages = page_list.pages.iter().flat_map(|page| {
        [
            Some(&page.extra),
            page.idx.other_keys(),
            page.redir.as_ref().and_then(|write| write.other_keys()),
            page.template.as_ref().and_then(|write| write.other_keys()),
            page.scroll_time
                .as_ref()
                .and_then(|write| write.other_keys()),
            page.vertical_scroll
                .as_ref()
                .and_then(|write| write.other_keys()),
            page.deleted.as_ref().and_then(|write| write.other_keys()),
        ]
        .into_iter()
        .flatten()
    });
    let rows = page_list.authors.iter().flatten().map(|row| &row.extra);
    [
        Some(&page_list.extra),
        page_list.last_opened.other_keys(),
        page_list.original.other_keys(),
    ]
    .into_iter()
    .flatten()
    .chain(rows)
    .chain(pages)
}

impl<'content, 'uuid> PagesEditor<'content, 'uuid> {
    /// start editing as the install `uuid`, which joins the author table when it first stamps a
    /// write
    fn new(page_list: &'content mut PageList, uuid: &'uuid str) -> Result<Self, ContentEditError> {
        let mut highest = 0;
        let mut used: BTreeSet<u16> = BTreeSet::new();
        let mut seen = |author: u64, counter: u64| {
            highest = highest.max(counter);
            if let Ok(slot) = u16::try_from(author) {
                used.insert(slot);
            }
        };
        for stamp in named_stamps(page_list) {
            seen(stamp.author, stamp.counter);
        }
        for map in other_keys(page_list) {
            visit_map_stamps(map, &mut seen);
        }
        let known = page_list
            .authors
            .iter()
            .flatten()
            .find(|row| row.uuid.names(uuid))
            .map(|row| row.author);
        let slot = if let Some(slot) = known {
            Slot::Joined(u16::try_from(slot).map_err(|_| ContentEditError::DamagedAuthorTable)?)
        } else {
            used.extend(
                page_list
                    .authors
                    .iter()
                    .flatten()
                    .filter_map(|row| u16::try_from(row.author).ok()),
            );
            Slot::Joining(used)
        };
        let table = author_table(page_list);
        Ok(PagesEditor {
            page_list,
            uuid,
            slot,
            next_counter: highest.checked_add(1),
            minted: false,
            table,
        })
    }

    /// whether a write has been stamped, so the page list may have changed
    const fn stamped(&self) -> bool {
        self.minted
    }

    /// a stamp for the next write, joining the author table first if the install is new to it
    fn stamp(&mut self) -> Result<CrdtStamp, ContentEditError> {
        let counter = self.next_counter.ok_or(ContentEditError::CountersUsedUp)?;
        let slot = match &self.slot {
            Slot::Joined(slot) => *slot,
            Slot::Joining(used) => {
                let slot = joining_slot(self.uuid, used, u16::MAX)
                    .map_err(|_| ContentEditError::AuthorsFull)?;
                let row = AuthorEntry::new(AuthorUuid::parse(self.uuid), i64::from(slot));
                self.table.insert(slot, row.uuid.lowered());
                let rows = self.page_list.authors.get_or_insert_with(Vec::new);
                rows.push(row);
                rows.sort_by_key(|row| std::cmp::Reverse(row.author));
                self.slot = Slot::Joined(slot);
                slot
            }
        };
        self.next_counter = counter.checked_add(1);
        self.minted = true;
        Ok(CrdtStamp::new(u64::from(slot), counter))
    }

    /// sort a page list that arrived out of order, returning the order it had
    fn sort(&mut self) -> Option<Vec<PageEntry>> {
        let table = &self.table;
        let order = |left: &PageEntry, right: &PageEntry| list_order(left, right, table);
        let pages = &mut self.page_list.pages;
        if pages.is_sorted_by(|left, right| order(left, right).is_le()) {
            None
        } else {
            let arrived = pages.clone();
            pages.sort_unstable_by(order);
            Some(arrived)
        }
    }

    /// fresh `idx` values for `count` pages in order at `at`, leaving `moving` out of the
    /// neighbors, and more after them for the pages that share the `idx` of the page they go
    /// after and follow it, refused unless the counters cover a stamp for each
    // the tablet orders pages by `idx` first, so the neighbors in the sorted list are the
    // pages with the nearest `idx` values; a page that shares the anchor's `idx` and sorts after
    // it would otherwise stay between the anchor and the new page
    fn idx_at(
        &self,
        at: PageSlot,
        moving: Option<PageId>,
        count: usize,
    ) -> Result<FreshIdx, DocumentEditError> {
        let pages = &self.page_list.pages;
        let (live, _) = pages.split_at(pages.partition_point(|page| page.deleted.is_none()));
        let others = || {
            live.iter()
                .filter(|page| Some(page.id) != moving)
                .map(|page| (page.id, page.idx.value.as_str()))
        };
        let (left, right, tied) = match at {
            PageSlot::Start => (None, others().next().map(|(_, idx)| idx), Vec::new()),
            PageSlot::End => (others().next_back().map(|(_, idx)| idx), None, Vec::new()),
            PageSlot::After(anchor) => {
                let mut after = others().skip_while(|(id, _)| *id != anchor);
                let (_, left) = after
                    .next()
                    .ok_or(DocumentEditError::PageNotFound(anchor))?;
                let mut after = after.peekable();
                let mut tied = Vec::new();
                while let Some((id, _)) = after.next_if(|(_, idx)| *idx == left) {
                    tied.push(id);
                }
                (Some(left), after.next().map(|(_, idx)| idx), tied)
            }
        };
        Ok(fresh_idx(self.next_counter, (left, right), count, tied)?)
    }

    /// give each page its fresh `idx`
    fn shift(
        &mut self,
        shifted: impl IntoIterator<Item = (PageId, String)>,
    ) -> Result<(), DocumentEditError> {
        for (page, value) in shifted {
            let timestamp = self.stamp()?;
            let mut entry = self.take(page)?;
            entry.idx = Timestamped::new(timestamp, value);
            self.place(entry);
        }
        Ok(())
    }

    fn page_mut(&mut self, page: PageId) -> Result<&mut PageEntry, DocumentEditError> {
        self.page_list
            .pages
            .iter_mut()
            .find(|listed| listed.id == page)
            .ok_or(DocumentEditError::PageNotFound(page))
    }

    /// take `page` out of the page list
    fn take(&mut self, page: PageId) -> Result<PageEntry, DocumentEditError> {
        let at = self
            .page_list
            .pages
            .iter()
            .position(|listed| listed.id == page)
            .ok_or(DocumentEditError::PageNotFound(page))?;
        Ok(self.page_list.pages.remove(at))
    }

    /// put `entry` where the tablet's order places it
    fn place(&mut self, entry: PageEntry) {
        let pages = &mut self.page_list.pages;
        let at = pages.partition_point(|listed| list_order(listed, &entry, &self.table).is_lt());
        pages.insert(at, entry);
    }

    /// add `page`, which the list does not hold, at `at`
    fn add(&mut self, page: PageId, at: PageSlot) -> Result<(), DocumentEditError> {
        let FreshIdx { new, shifted } = self.idx_at(at, None, 1)?;
        for value in new {
            self.add_with_idx(page, value)?;
        }
        self.shift(shifted)
    }

    /// add `page`, which the list does not hold, at an end
    #[cfg(feature = "client")]
    fn add_at_end(&mut self, page: PageId, position: PagePosition) -> Result<(), ContentEditError> {
        let pages = &self.page_list.pages;
        let (live, _) = pages.split_at(pages.partition_point(|page| page.deleted.is_none()));
        let neighbor = match position {
            PagePosition::Start => live.first(),
            PagePosition::End => live.last(),
        };
        let neighbor = neighbor.map(|page| page.idx.value.as_str());
        let (left, right) = match position {
            PagePosition::Start => (None, neighbor),
            PagePosition::End => (neighbor, None),
        };
        let FreshIdx { new, .. } = fresh_idx(self.next_counter, (left, right), 1, Vec::new())?;
        new.into_iter()
            .try_for_each(|value| self.add_with_idx(page, value))
    }

    /// add `page` with the `idx` `value`
    fn add_with_idx(&mut self, page: PageId, value: String) -> Result<(), ContentEditError> {
        let timestamp = self.stamp()?;
        let mut entry = PageEntry::new(page, Timestamped::new(timestamp, value));
        entry.template = Some(Timestamped::new(timestamp, NEW_PAGE_TEMPLATE.to_owned()));
        self.place(entry);
        Ok(())
    }

    /// add `copies`, whose pages the list does not hold, in order at `at`
    #[cfg(feature = "client")]
    fn copy(&mut self, copies: &[PageCopy], at: PageSlot) -> Result<(), DocumentEditError> {
        if copies.is_empty() {
            return Ok(());
        }
        let FreshIdx { new, shifted } = self.idx_at(at, None, copies.len())?;
        for (copy, value) in copies.iter().zip(new) {
            self.copy_with_idx(copy, value)?;
        }
        self.shift(shifted)
    }

    /// add `copy` with the `idx` `value` and its source's fields
    #[cfg(feature = "client")]
    fn copy_with_idx(&mut self, copy: &PageCopy, value: String) -> Result<(), ContentEditError> {
        let timestamp = self.stamp()?;
        let mut entry = PageEntry::new(copy.page, Timestamped::new(timestamp, value));
        if let Some(source) = &copy.entry {
            entry.template = restamp(source.template.as_ref(), timestamp);
            entry.scroll_time = restamp(source.scroll_time.as_ref(), timestamp);
            entry.vertical_scroll = restamp(source.vertical_scroll.as_ref(), timestamp);
            entry.modified.clone_from(&source.modified);
            let mut extra = Value::Object(source.extra.clone());
            let written = timestamp.to_string();
            visit_stamps(&mut extra, &mut |_, _| Some(written.clone()));
            if let Value::Object(extra) = extra {
                entry.extra = extra;
            }
        }
        if entry.template.is_none() {
            entry.template = Some(Timestamped::new(timestamp, NEW_PAGE_TEMPLATE.to_owned()));
        }
        self.place(entry);
        Ok(())
    }

    fn delete(&mut self, page: PageId) -> Result<(), DocumentEditError> {
        if self.page_mut(page)?.deleted.is_none() {
            let timestamp = self.stamp()?;
            let mut entry = self.take(page)?;
            entry.deleted = Some(Timestamped::new(timestamp, Number::from(1i64)));
            self.place(entry);
        }
        Ok(())
    }

    fn reorder(&mut self, page: PageId, at: PageSlot) -> Result<(), DocumentEditError> {
        if self.page_mut(page)?.deleted.is_some() {
            return Err(DocumentEditError::PageNotFound(page));
        }
        // a page after itself stays where it is
        if at == PageSlot::After(page) {
            return Ok(());
        }
        let FreshIdx { new, shifted } = self.idx_at(at, Some(page), 1)?;
        let moved = new.into_iter().map(|value| (page, value));
        self.shift(moved.chain(shifted))
    }
}

/// a copy of `register` written at `timestamp`
#[cfg(feature = "client")]
fn restamp<T: Clone>(
    register: Option<&Timestamped<T>>,
    timestamp: CrdtStamp,
) -> Option<Timestamped<T>> {
    register.cloned().map(|mut register| {
        register.timestamp = timestamp;
        register
    })
}

/// new `idx` values for an edit of a page list
struct FreshIdx {
    /// those of the pages the edit places, in order
    new: Vec<String>,
    /// those of the pages that must follow them
    shifted: Vec<(PageId, String)>,
}

/// `count` fresh `idx` values between two neighbors, and more after them for the `tied` pages,
/// refused unless the counters after `next_counter` cover a stamp for each
fn fresh_idx(
    next_counter: Option<u64>,
    (left, right): (Option<&str>, Option<&str>),
    count: usize,
    tied: Vec<PageId>,
) -> Result<FreshIdx, ContentEditError> {
    let total = count.saturating_add(tied.len());
    let mut new = idx_run(left, right, total).ok_or(ContentEditError::NoRoom)?;
    let after = new.split_off(count.min(new.len()));
    // checked before the first write, so a refused call leaves the page list as it was
    let stamps = u64::try_from(total.saturating_sub(1)).unwrap_or(u64::MAX);
    if next_counter
        .and_then(|next| next.checked_add(stamps))
        .is_none()
    {
        Err(ContentEditError::CountersUsedUp)
    } else {
        Ok(FreshIdx {
            new,
            shifted: tied.into_iter().zip(after).collect(),
        })
    }
}

/// an edit of a document's pages, made on `cPages`, or on the `pages` list of a document
/// without one
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub(crate) enum PagesEdit {
    Add(PageId, PageSlot),
    Delete(PageId),
    Reorder(PageId, PageSlot),
}

/// edit a document's page list as the install `uuid`
#[cfg(feature = "library")]
pub(crate) fn edit_pages(
    content: &mut Content,
    uuid: &str,
    edit: PagesEdit,
) -> Result<(), Refused> {
    match (content, edit) {
        // an id the library minted already listed is a damaged copy
        (Content::Document(document), PagesEdit::Add(page, _))
            if lists_page(document.fields(), page) =>
        {
            Err(Refused::Malformed)
        }
        (Content::Document(document), edit) => {
            edit_document_pages(document.fields_mut(), uuid, edit)
                .map(|_stamped| ())
                .map_err(Refused::Document)
        }
        _ => Err(Refused::Malformed),
    }
}

/// whether a document lists `page`, deleted or not
pub(crate) fn lists_page(document: &DocumentFields, page: PageId) -> bool {
    document
        .page_list
        .as_ref()
        .is_some_and(|list| list.pages.iter().any(|listed| listed.id == page))
        || legacy_ids(document).contains(&page)
}

/// every page id a document lists, deleted or not
#[cfg(feature = "client")]
pub(crate) fn listed_ids(document: &DocumentFields) -> HashSet<PageId> {
    let list = document.page_list.iter().flat_map(|list| &list.pages);
    list.map(|listed| listed.id)
        .chain(legacy_ids(document).iter().copied())
        .collect()
}

/// the ids of a document's `pages` list
fn legacy_ids(document: &DocumentFields) -> &[PageId] {
    match &document.pages {
        Some(Nullable::Value(pages)) => pages,
        Some(Nullable::Null) | None => &[],
    }
}

/// whether a document's page edits are made on its `pages` list: it lists ids there and has
/// no `cPages`
fn edits_legacy(document: &DocumentFields) -> bool {
    document.page_list.is_none() && !legacy_ids(document).is_empty()
}

/// edit the pages of a document's `.content` as the install `uuid`: its `cPages`, or else
/// its `pages` list, and return whether it stamped a write in `cPages`
pub(crate) fn edit_document_pages(
    document: &mut DocumentFields,
    uuid: &str,
    edit: PagesEdit,
) -> Result<bool, DocumentEditError> {
    if edits_legacy(document) {
        edit_legacy_pages(document, edit).map(|()| false)
    } else {
        with_pages_editor(document, uuid, |editor| match edit {
            PagesEdit::Add(page, at) => editor.add(page, at),
            PagesEdit::Delete(page) => editor.delete(page),
            PagesEdit::Reorder(page, at) => editor.reorder(page, at),
        })
    }
}

/// add a page with the new id `page` at an end of a document's pages, as the install `uuid`:
/// its `cPages`, or else its `pages` list, and return whether it stamped a write in `cPages`
pub(crate) fn add_document_page(
    document: &mut DocumentFields,
    uuid: &str,
    page: PageId,
    position: PagePosition,
) -> Result<bool, ContentEditError> {
    if edits_legacy(document) {
        // an end of the list names no page that could be missing
        edit_legacy_pages(document, PagesEdit::Add(page, position.into()))
            .map(|()| false)
            .map_err(|error| match error {
                DocumentEditError::PageList(error) => error,
                DocumentEditError::PageNotFound(_) => ContentEditError::NoPageList,
            })
    } else {
        with_pages_editor(document, uuid, |editor| editor.add_at_end(page, position))
    }
}

/// make `edit` on a document's `pages` list and the `redirectionPageMap` entry of each page
/// it moves, where a page added shows no page of the file and maps to -1
// the map and `pageCount` are kept matching the list only if they matched before
fn edit_legacy_pages(
    document: &mut DocumentFields,
    edit: PagesEdit,
) -> Result<(), DocumentEditError> {
    if !edits_legacy(document) {
        return Err(ContentEditError::NoPageList.into());
    }
    let mut pages = legacy_ids(document).to_vec();
    let listed = pages.len();
    let mut map = document
        .redirection_page_map
        .clone()
        .filter(|map| map.len() == listed);
    let find = |pages: &[PageId], page: PageId| {
        pages
            .iter()
            .position(|listed| *listed == page)
            .ok_or(DocumentEditError::PageNotFound(page))
    };
    let place = |pages: &[PageId], slot: PageSlot| match slot {
        PageSlot::Start => Ok(0),
        PageSlot::End => Ok(pages.len()),
        PageSlot::After(after) => find(pages, after).map(|at| at.saturating_add(1)),
    };
    match edit {
        PagesEdit::Add(page, slot) => {
            if pages.contains(&page) {
                return Err(ContentEditError::DuplicatePage(page).into());
            }
            let at = place(&pages, slot)?;
            pages.insert(at, page);
            if let Some(map) = &mut map {
                map.insert(at, -1);
            }
        }
        PagesEdit::Delete(page) => {
            let at = find(&pages, page)?;
            pages.remove(at);
            if let Some(map) = &mut map {
                map.remove(at);
            }
        }
        PagesEdit::Reorder(page, slot) => {
            let from = find(&pages, page)?;
            if slot != PageSlot::After(page) {
                pages.remove(from);
                let entry = map.as_mut().map(|map| map.remove(from));
                let at = place(&pages, slot)?;
                pages.insert(at, page);
                if let (Some(map), Some(entry)) = (&mut map, entry) {
                    map.insert(at, entry);
                }
            }
        }
    }
    if usize::try_from(document.page_count) == Ok(listed) {
        document.page_count = i64::try_from(pages.len()).unwrap_or(i64::MAX);
    }
    if map.is_some() {
        document.redirection_page_map = map;
    }
    document.pages = Some(Nullable::Value(pages));
    Ok(())
}

/// set a document's page ids to `pages`, `redirectionPageMap` to `0..n`, and `pageCount` and
/// `originalPageCount` to `n`, as the reMarkable Mac app does on opening a document the
/// tablet never laid out
pub(crate) fn set_pages(
    document: &mut DocumentFields,
    pages: &[PageId],
) -> Result<(), ContentEditError> {
    let mut seen = BTreeSet::new();
    if document.page_list.is_some() {
        Err(ContentEditError::HasPageList)
    } else if let Some(page) = pages.iter().find(|page| !seen.insert(**page)) {
        Err(ContentEditError::DuplicatePage(*page))
    } else {
        write_page_ids(document, pages.to_vec());
        Ok(())
    }
}

/// set an EPUB's page ids, as [`set_pages`] does, to its `count` first ids, after which come
/// those of `minted` it does not list
pub(crate) fn set_page_count(
    document: &mut DocumentFields,
    count: u32,
    minted: &[PageId],
) -> Result<(), ContentEditError> {
    if document.page_list.is_some() {
        Err(ContentEditError::HasPageList)
    } else if document.file_type != DocumentKind::Epub {
        Err(ContentEditError::NotEpub)
    } else {
        let listed = legacy_ids(document);
        let pages = listed
            .iter()
            .chain(minted.iter().filter(|page| !listed.contains(page)))
            .copied()
            .take(usize::try_from(count).unwrap_or(usize::MAX))
            .collect();
        write_page_ids(document, pages);
        Ok(())
    }
}

/// write `pages` as a document's page ids, each showing the page of the file at its place
fn write_page_ids(document: &mut DocumentFields, pages: Vec<PageId>) {
    let count = i64::try_from(pages.len()).unwrap_or(i64::MAX);
    document.pages = Some(Nullable::Value(pages));
    document.redirection_page_map = Some((0..count).collect());
    document.page_count = count;
    document.original_page_count = Some(count);
}

/// an edit of a document's `pages` list, kept to make again on a newer copy that changed it
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub(crate) enum LegacyOp {
    /// a page added, deleted or moved
    Edit(PagesEdit),
    /// the ids set
    Set(Vec<PageId>),
    /// an EPUB's ids set to a count, with the new ids it may take
    Count { count: u32, minted: Vec<PageId> },
    /// pages copied together, all or none, the first at `at` and each other right after the
    /// one before it
    #[cfg(feature = "client")]
    Copy {
        /// the copies, with what each takes from its source
        copies: Vec<PageCopy>,
        /// where the first goes
        at: PageSlot,
    },
}

impl LegacyOp {
    /// make the edit on `document`
    pub(crate) fn apply(&self, document: &mut DocumentFields) -> Result<(), DocumentEditError> {
        match self {
            Self::Edit(edit) => edit_legacy_pages(document, *edit),
            Self::Set(pages) => Ok(set_pages(document, pages)?),
            Self::Count { count, minted } => Ok(set_page_count(document, *count, minted)?),
            #[cfg(feature = "client")]
            Self::Copy { copies, at } => {
                let mut edited = document.clone();
                for edit in copy_edits(copies, *at) {
                    edit_legacy_pages(&mut edited, edit)?;
                }
                *document = edited;
                Ok(())
            }
        }
    }
}

/// `merged`, which took its `pages` and the keys beside it from `ours`, with them made
/// instead by `ops` on `theirs`'s, when `theirs` changed them from `base` too, so the ids
/// another device wrote stay
///
/// When `theirs` gained `cPages`, which the tablet reads instead, `merged` keeps `theirs`'s
/// keys, and each page added, moved or deleted by `ops` is made again in `cPages` as the
/// install `uuid`; it returns whether it did so.
pub(crate) fn rebase_legacy<'op>(
    base: Option<&DocumentFields>,
    (ours, theirs): (&DocumentFields, &DocumentFields),
    merged: &mut DocumentFields,
    ops: impl IntoIterator<Item = &'op LegacyOp>,
    uuid: &str,
) -> bool {
    let mut ops = ops.into_iter().peekable();
    if ops.peek().is_some()
        && ours.page_list.is_none()
        && theirs.page_list.is_some()
        && merged.page_list.is_some()
    {
        LegacyPages::of(theirs).write_to(merged);
        for op in ops {
            // a set of the ids has no `cPages` form, and an edit the newer copy no longer
            // takes is left out as on `pages`; a page an edit that already landed added is
            // listed there already
            match op {
                LegacyOp::Edit(PagesEdit::Add(page, _)) if lists_page(merged, *page) => {}
                LegacyOp::Edit(edit) => {
                    let _ = edit_document_pages(merged, uuid, *edit);
                }
                #[cfg(feature = "client")]
                LegacyOp::Copy { copies, at } => {
                    let listed = listed_ids(merged);
                    let unlisted: Vec<PageCopy> = copies
                        .iter()
                        .filter(|copy| !listed.contains(&copy.page))
                        .cloned()
                        .collect();
                    // a copy takes its source's template and settings in `cPages` too
                    let _ = copy_document_pages(merged, uuid, &unlisted, *at);
                }
                LegacyOp::Set(_) | LegacyOp::Count { .. } => {}
            }
        }
        true
    } else {
        let ours_kept = LegacyPages::of(ours);
        let theirs_kept = LegacyPages::of(theirs);
        let theirs_changed = base.is_none_or(|base| LegacyPages::of(base) != theirs_kept);
        if theirs_changed
            && ours_kept != theirs_kept
            && LegacyPages::of(merged) == ours_kept
            && merged.page_list.is_none()
            && theirs.page_list.is_none()
        {
            let mut rebased = theirs.clone();
            for op in ops {
                // an edit the newer copy no longer takes, such as a move of a page it dropped,
                // is left out
                let _ = op.apply(&mut rebased);
            }
            LegacyPages::of(&rebased).write_to(merged);
        }
        false
    }
}

/// make `edit` to a document's page list as the install `uuid`, and return whether it
/// stamped a write
// `pageCount` is kept matching the pages only if it matched before
fn with_pages_editor<E: From<ContentEditError>>(
    document: &mut DocumentFields,
    uuid: &str,
    edit: impl FnOnce(&mut PagesEditor<'_, '_>) -> Result<(), E>,
) -> Result<bool, E> {
    let page_list = document
        .page_list
        .as_mut()
        .ok_or(ContentEditError::NoPageList)?;
    let live = |page_list: &PageList| {
        i64::try_from(
            page_list
                .pages
                .iter()
                .filter(|page| page.deleted.is_none())
                .count(),
        )
        .unwrap_or(i64::MAX)
    };
    let counted = document.page_count == live(page_list);
    // an edit that is refused or stamps nothing changes nothing, so the author table and the
    // order pages arrived in go back
    let authors = page_list.authors.clone();
    let mut arrived = None;
    let mut stamped = false;
    let edited = PagesEditor::new(page_list, uuid)
        .map_err(E::from)
        .and_then(|mut editor| {
            arrived = editor.sort();
            let edited = edit(&mut editor);
            stamped = editor.stamped();
            edited
        });
    if edited.is_err() || !stamped {
        page_list.authors = authors;
        if let Some(pages) = arrived {
            page_list.pages = pages;
        }
    } else if counted {
        document.page_count = live(page_list);
    }
    edited.map(|()| stamped)
}

/// the author a [`DocumentContent`](super::DocumentContent) stamps its page edits as until
/// a put signs them as the client's install
pub(crate) const UNSIGNED_AUTHOR: &str = "00000000-0000-0000-0000-000000000000";

/// give the page edits made as [`UNSIGNED_AUTHOR`] to the install `uuid`: its number in the
/// author table if it has one, else the slot it would join at
pub(crate) fn sign_pages(document: &mut DocumentFields, uuid: &str) {
    let Some(page_list) = document.page_list.as_mut() else {
        return;
    };
    let Some(rows) = page_list.authors.as_ref() else {
        return;
    };
    let Some(unsigned) = rows.iter().position(|row| row.uuid.names(UNSIGNED_AUTHOR)) else {
        return;
    };
    let mut rows = page_list.authors.take().unwrap_or_default();
    let from = rows.remove(unsigned).author;
    let mut list = serde_json::to_value(&*page_list).unwrap_or_default();
    let target = if let Some(row) = rows.iter().find(|row| row.uuid.names(uuid)) {
        row.author
    } else {
        let mut taken: BTreeSet<u16> = rows
            .iter()
            .filter_map(|row| u16::try_from(row.author).ok())
            .collect();
        visit_stamps(&mut list, &mut |author, _| {
            if i64::try_from(author) != Ok(from) {
                taken.extend(u16::try_from(author).ok());
            }
            None
        });
        let slot = joining_slot(uuid, &taken, u16::MAX).map_or(from, i64::from);
        rows.push(AuthorEntry::new(AuthorUuid::parse(uuid), slot));
        rows.sort_by_key(|row| std::cmp::Reverse(row.author));
        slot
    };
    if target != from {
        visit_stamps(&mut list, &mut |author, counter| {
            (i64::try_from(author) == Ok(from)).then(|| format!("{target}:{counter}"))
        });
        if let Ok(signed) = serde_json::from_value::<PageList>(list) {
            *page_list = signed;
        }
    }
    page_list.authors = Some(rows);
}

/// call `visit` with the author and counter of each stamp in `value`, putting any text it
/// returns in the stamp's place
fn visit_stamps(value: &mut Value, visit: &mut impl FnMut(u64, u64) -> Option<String>) {
    match value {
        Value::Object(map) => {
            for (key, inner) in map.iter_mut() {
                match inner {
                    Value::String(text) if key == "timestamp" => {
                        if let Some((author, counter)) = super::order::parse_stamp(text)
                            && let Some(replaced) = visit(author, counter)
                        {
                            *text = replaced;
                        }
                    }
                    _ => visit_stamps(inner, visit),
                }
            }
        }
        Value::Array(items) => {
            for item in items {
                visit_stamps(item, visit);
            }
        }
        _ => {}
    }
}

#[cfg(test)]
mod tests;
