//! the offline library's items, buffer kind 3
//!
//! The buffer holds either every item, as
//! [`Handles::entries`](crate::library::Handles::entries) lists, or the items that changed, as
//! [`Handles::changes_since`](crate::library::Handles::changes_since) says.
//!
//! ```text
//! header   0  preamble, kind 3
//!          8  u64  the number of the library version this brings a reader to
//!         16  u32  that version's stamp
//!         20  u8   1 when the items are every item; 0 when they are the changed ones
//!         21       three zero bytes
//!         24  u32  how many items
//!         28  u32  how many removed ids
//! items   32  112 bytes each, in id order
//! removed     an item id each, in id order, right after the items
//! ```
//!
//! The number and the stamp together are the library version a reader passes back to ask
//! for the changes since it, as [`LibraryVersion::from_raw`] takes them.
//!
//! An item:
//!
//! ```text
//!   0  item id  the item
//!  16  item id  the folder its parent names, when its parent kind is 2 or 3
//!  32  hash     the hash the account lists it at, when flag 4 is set
//!  64  u64      what the account says it weighs, in bytes
//!  72  u64      when it was last renamed or read, in epoch milliseconds
//!  80  text     its name
//!  88  u32      a list of its tags, with the edits not yet sent, each a text
//!  92  u32      a list of the files the account lists for it, 64 bytes each
//!  96  u32      a list of its drawn pages: a page id and the hash of the page's file,
//!               48 bytes each, in page id order
//! 100  u8       flags: 1 a folder; 2 starred; 4 has a hash; 8 has a pdf; 16 has an epub;
//!               32 has a page last opened; 64 a template; 128 the last sync could not
//!               read it
//! 101  u8       what kind of document: 0 pdf, 1 epub, 2 notebook; 0 for a folder or a
//!               template
//! 102  u8       parent kind: 0 the root; 1 the trash; 2 a folder; 3 an id the library
//!               holds no folder of
//! 103  u8       where following its parents up ends: 0 the root; 1 the trash; 2 neither,
//!               for a missing folder or a parent cycle, which makes it stray
//! 104  u32      the place in the page order of the page last opened, counting from zero,
//!               when flag 32 is set
//! 108  u32      how many pages it has, as the library's `page_count` counts them, 0 for a folder
//!               or a template; its top bit is set when it needs page ids, as `needs_page_ids`
//!               says
//! ```
//!
//! A file:
//!
//! ```text
//!   0  u8       which file: 0 one an item has once; 1 a page's strokes, `<id>/<page>.rm`;
//!               2 a page's layer names, `<id>/<page>-metadata.json`; 3 a page's highlights,
//!               `<id>.highlights/<page>.json`; 4 a name of another shape
//!   1  u8       for 0, which: 0 `.content`; 1 `.metadata`; 2 `.pagedata`; 3 `.pdf`;
//!               4 `.epub`; 5 `.template`
//!   2           six zero bytes
//!   8  page id  the page, for 1 to 3; for 4 a text, the whole name, and eight zero bytes
//!  24  hash     its hash
//!  56  u64      its size in bytes
//! ```
//!
//! A page id is a uuid's sixteen bytes, as an item id is.

use crate::files::{FileName, FileRole};
use crate::library::{Changes, Entries, Entry, LibraryRef, LibraryVersion, Location, Top};
use crate::views::Kind;
use crate::views::read::{Malformed, Reader, offset_by};
use crate::views::writer::Writer;
use crate::{BodyKind, DocumentKind, FileHash, ItemId, PageId};
use std::borrow::Cow;

const HEADER: usize = 32;
const ITEM: usize = 112;
const ITEM_ID: usize = 16;
const TEXT: usize = 8;
const FILE: usize = 64;
const PAGE: usize = 48;

const FILE_ROLE: u8 = 0;
const FILE_PAGE: u8 = 1;
const FILE_PAGE_METADATA: u8 = 2;
const FILE_HIGHLIGHTS: u8 = 3;
const FILE_OTHER: u8 = 4;

/// the byte a once-per-item file is written as
const fn role_code(role: FileRole) -> u8 {
    match role {
        FileRole::Content => 0,
        FileRole::Metadata => 1,
        FileRole::PageData => 2,
        FileRole::Body(BodyKind::Pdf) => 3,
        FileRole::Body(BodyKind::Epub) => 4,
        FileRole::Template => 5,
    }
}

/// the file an item has once that a byte names
fn role_of(code: u8) -> Option<FileRole> {
    [
        FileRole::Content,
        FileRole::Metadata,
        FileRole::PageData,
        FileRole::Body(BodyKind::Pdf),
        FileRole::Body(BodyKind::Epub),
        FileRole::Template,
    ]
    .into_iter()
    .find(|role| role_code(*role) == code)
}

/// which file a name is, the byte that says which of its kind, and its page
const fn file_shape(name: &FileName) -> (u8, u8, Option<PageId>) {
    match name {
        FileName::Role(role) => (FILE_ROLE, role_code(*role), None),
        FileName::Page(page) => (FILE_PAGE, 0, Some(*page)),
        FileName::PageMetadata(page) => (FILE_PAGE_METADATA, 0, Some(*page)),
        FileName::Highlights(page) => (FILE_HIGHLIGHTS, 0, Some(*page)),
        // a name of no known shape
        _ => (FILE_OTHER, 0, None),
    }
}

/// the room the text of a file's name takes in the tail
fn name_room(name: &FileName) -> usize {
    match name {
        FileName::Other(other) => other.as_str().len(),
        name if file_shape(name).0 == FILE_OTHER => LONGEST_NAME,
        _ => 0,
    }
}

/// the most bytes a name of a known shape takes as text
const LONGEST_NAME: usize = 96;
/// a list's count, and the most padding before it
const LIST_HEAD: usize = 4 + 7;

const IS_FOLDER: u8 = 1;
const STARRED: u8 = 2;
const HAS_HASH: u8 = 4;
const HAS_PDF: u8 = 8;
const HAS_EPUB: u8 = 16;
const HAS_LAST_OPENED: u8 = 32;
const IS_TEMPLATE: u8 = 64;
const UNREADABLE: u8 = 128;
/// the bit of an item's page count that says it needs page ids
const NEEDS_PAGE_IDS: u32 = 1 << 31;

/// the most bytes a list of `count` records of `record` bytes takes, with its padding
const fn list_room(count: usize, record: usize) -> usize {
    if count == 0 {
        0
    } else {
        count.saturating_mul(record).saturating_add(LIST_HEAD)
    }
}

/// a file of an item, as the encoder reads it
#[derive(Debug, Clone, Copy)]
pub(crate) struct ShownFile<'item> {
    pub(crate) name: &'item FileName,
    pub(crate) hash: FileHash,
    pub(crate) size: u64,
}

/// where an item sits, as the encoder reads it
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum Place {
    Root,
    Trash,
    Folder(ItemId),
    /// under an id the library holds no folder of
    Missing(ItemId),
}

/// an item, as the encoder reads it
pub(crate) trait Shown {
    fn id(&self) -> ItemId;
    fn name(&self) -> &str;
    fn place(&self) -> Place;
    fn top(&self) -> Top;
    fn hash(&self) -> Option<FileHash>;
    fn account_size_bytes(&self) -> u64;
    fn modified_at(&self) -> u64;
    fn starred(&self) -> bool;
    fn unreadable(&self) -> bool;
    /// the kind of document, or `None` for a folder or a template
    fn document_kind(&self) -> Option<DocumentKind>;
    fn is_template(&self) -> bool;
    /// the place in the page order of the page last opened
    fn last_opened_index(&self) -> Option<u32>;
    /// how many pages it has, 0 for a folder or a template
    fn page_count(&self) -> u32;
    fn needs_page_ids(&self) -> bool;
    fn tags(&self) -> impl Iterator<Item = &str>;
    fn files(&self) -> impl Iterator<Item = ShownFile<'_>> + Clone;
}

/// a library entry as the encoder reads it, apart so the trait's methods do not share the
/// entry's own names
struct ShownEntry<R>(Entry<R>);

impl<R: LibraryRef + Clone> Shown for ShownEntry<R> {
    fn id(&self) -> ItemId {
        self.0.id()
    }

    fn name(&self) -> &str {
        self.0.name()
    }

    fn place(&self) -> Place {
        match self.0.parent() {
            Location::Root(_) => Place::Root,
            Location::Trash(_) => Place::Trash,
            Location::Folder(folder) => Place::Folder(folder.id()),
            Location::Missing(folder) => Place::Missing(folder),
        }
    }

    fn top(&self) -> Top {
        self.0.top()
    }

    fn hash(&self) -> Option<FileHash> {
        self.0.hash()
    }

    fn account_size_bytes(&self) -> u64 {
        self.0.account_size_bytes()
    }

    fn modified_at(&self) -> u64 {
        self.0.modified_at()
    }

    fn starred(&self) -> bool {
        self.0.starred()
    }

    fn unreadable(&self) -> bool {
        self.0.unreadable()
    }

    fn document_kind(&self) -> Option<DocumentKind> {
        match &self.0 {
            Entry::Document(document) => Some(document.kind()),
            _ => None,
        }
    }

    fn is_template(&self) -> bool {
        matches!(self.0, Entry::Template(_))
    }

    fn last_opened_index(&self) -> Option<u32> {
        match &self.0 {
            Entry::Document(document) => document.last_opened_index(),
            _ => None,
        }
    }

    fn page_count(&self) -> u32 {
        match &self.0 {
            Entry::Document(document) => document.page_count(),
            _ => 0,
        }
    }

    fn needs_page_ids(&self) -> bool {
        matches!(&self.0, Entry::Document(document) if document.needs_page_ids())
    }

    fn tags(&self) -> impl Iterator<Item = &str> {
        self.0.tags()
    }

    fn files(&self) -> impl Iterator<Item = ShownFile<'_>> + Clone {
        self.0.files().map(|file| ShownFile {
            name: file.name(),
            hash: file.hash(),
            size: file.size(),
        })
    }
}

/// each drawn page of `item` with the hash of its `.rm` file
fn pages(item: &impl Shown) -> impl Iterator<Item = (PageId, FileHash)> {
    item.files().filter_map(|file| match file.name {
        FileName::Page(page) => Some((*page, file.hash)),
        _ => None,
    })
}

fn has_body(item: &impl Shown, kind: BodyKind) -> bool {
    item.files()
        .any(|file| matches!(file.name, FileName::Role(FileRole::Body(held)) if *held == kind))
}

/// the most bytes an item puts in the tail
fn tail_room(item: &impl Shown) -> usize {
    let texts = item
        .tags()
        .map(str::len)
        .chain(item.files().map(|file| name_room(file.name)))
        .fold(item.name().len(), usize::saturating_add);
    texts
        .saturating_add(list_room(item.tags().count(), TEXT))
        .saturating_add(list_room(item.files().count(), FILE))
        .saturating_add(list_room(pages(item).count(), PAGE))
}

fn put_item(writer: &mut Writer, item: &impl Shown) {
    let id = item.id();
    let name = writer.text(Some(item.name()));

    writer.texts(item.tags());
    let tags_at = writer.list(writer.texts.len());
    for index in 0..writer.texts.len() {
        if let Some(tag) = writer.texts.get(index).copied() {
            writer.tail.text(tag);
        }
    }

    writer.names(item.files().map(|file| match file.name {
        FileName::Other(other) => Some(Cow::Borrowed(other.as_str())),
        name if file_shape(name).0 == FILE_OTHER => Some(Cow::Owned(name.display(id).to_string())),
        _ => None,
    }));
    let files_at = writer.list(writer.texts.len());
    for (index, file) in item.files().enumerate() {
        let (shape, which, page) = file_shape(file.name);
        writer.tail.u8(shape);
        writer.tail.u8(which);
        writer.tail.zeros(6);
        match (page, writer.texts.get(index).copied()) {
            (Some(page), _) => writer.tail.raw(page.as_bytes()),
            (None, Some(name)) => {
                writer.tail.text(name);
                writer.tail.zeros(8);
            }
            (None, None) => writer.tail.zeros(16),
        }
        writer.tail.raw(file.hash.as_bytes());
        writer.tail.u64(file.size);
    }

    let mut drawn = std::mem::take(&mut writer.pages);
    drawn.clear();
    drawn.extend(pages(item));
    drawn.sort_unstable();
    let pages_at = writer.list(drawn.len());
    for (page, hash) in &drawn {
        writer.tail.raw(page.as_bytes());
        writer.tail.raw(hash.as_bytes());
    }
    writer.pages = drawn;

    let out = &mut writer.fixed;
    out.raw(id.as_bytes());
    let (parent_kind, folder) = match item.place() {
        Place::Root => (0, None),
        Place::Trash => (1, None),
        Place::Folder(folder) => (2, Some(folder)),
        Place::Missing(folder) => (3, Some(folder)),
    };
    match folder {
        Some(folder) => out.raw(folder.as_bytes()),
        None => out.zeros(ITEM_ID),
    }
    let hash = item.hash();
    match hash {
        Some(hash) => out.raw(hash.as_bytes()),
        None => out.zeros(32),
    }
    out.u64(item.account_size_bytes());
    out.u64(item.modified_at());
    out.text(name);
    out.u32(tags_at);
    out.u32(files_at);
    out.u32(pages_at);
    let document_kind = item.document_kind();
    let last_opened = item.last_opened_index();
    let template = item.is_template();
    let flags = [
        (document_kind.is_none() && !template, IS_FOLDER),
        (template, IS_TEMPLATE),
        (item.starred(), STARRED),
        (hash.is_some(), HAS_HASH),
        (has_body(item, BodyKind::Pdf), HAS_PDF),
        (has_body(item, BodyKind::Epub), HAS_EPUB),
        (last_opened.is_some(), HAS_LAST_OPENED),
        (item.unreadable(), UNREADABLE),
    ]
    .into_iter()
    .filter(|(set, _)| *set)
    .fold(0, |flags, (_, bit)| flags | bit);
    out.u8(flags);
    out.u8(match document_kind {
        Some(DocumentKind::Pdf) | None => 0,
        Some(DocumentKind::Epub) => 1,
        // a notebook, or a kind this version does not know, which reads as one
        Some(_) => 2,
    });
    out.u8(parent_kind);
    out.u8(match item.top() {
        Top::Root => 0,
        Top::Trash => 1,
        Top::Stray => 2,
    });
    out.u32(last_opened.unwrap_or(0));
    let count = item.page_count().min(NEEDS_PAGE_IDS - 1);
    out.u32(if item.needs_page_ids() {
        count | NEEDS_PAGE_IDS
    } else {
        count
    });
}

/// encode `count` items and `gone` removed ids, where `items` lists the items afresh on
/// each call
pub(crate) fn encode<I: Shown, Items: Iterator<Item = I>>(
    to: LibraryVersion,
    whole: bool,
    (count, gone): (usize, usize),
    removed: impl Iterator<Item = ItemId>,
    items: impl Fn() -> Items,
) -> Vec<u8> {
    let fixed = HEADER
        .saturating_add(ITEM.saturating_mul(count))
        .saturating_add(ITEM_ID.saturating_mul(gone));
    let tail = items().fold(0usize, |room, item| room.saturating_add(tail_room(&item)));
    let mut writer = Writer::with_tail_capacity(Kind::Library, fixed, tail);
    let (stamp, version) = to.to_raw();
    writer.fixed.u64(version);
    writer.fixed.u32(stamp);
    writer.fixed.u8(u8::from(whole));
    writer.fixed.zeros(3);
    writer.fixed.index(count);
    writer.fixed.index(gone);
    for item in items() {
        put_item(&mut writer, &item);
    }
    for id in removed {
        writer.fixed.raw(id.as_bytes());
    }
    writer.finish()
}

/// encode every item of a library at the version `entries` is from
#[must_use]
pub fn encode_tree<R: LibraryRef + Clone>(entries: &Entries<R>) -> Vec<u8> {
    encode(
        entries.version(),
        true,
        (entries.len(), 0),
        std::iter::empty(),
        || entries.iter().map(ShownEntry),
    )
}

/// encode what changed in a library
#[must_use]
pub fn encode_delta<R: LibraryRef + Clone>(changes: &Changes<R>) -> Vec<u8> {
    encode(
        changes.version(),
        false,
        (changes.changed().count(), changes.removed().count()),
        changes.removed(),
        || changes.changed().map(ShownEntry),
    )
}

/// encode some items of a library at `version`, such as the children of a place, as a buffer
/// of changed items that removes none
#[must_use]
pub fn encode_items<R: LibraryRef + Clone>(version: LibraryVersion, items: &[Entry<R>]) -> Vec<u8> {
    encode(version, false, (items.len(), 0), std::iter::empty(), || {
        items.iter().cloned().map(ShownEntry)
    })
}

/// a file of an item, as a buffer holds it
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct FileView {
    /// which of the item's files it is
    pub name: FileName,
    /// its hash
    pub hash: [u8; 32],
    /// its size in bytes
    pub size: u64,
}

/// where an item sits, as a buffer holds it
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ParentView {
    /// the root
    Root,
    /// the trash
    Trash,
    /// a folder, by its id's bytes
    Folder([u8; 16]),
    /// an id the library holds no folder of, by its bytes
    Missing([u8; 16]),
}

/// an item, as a buffer holds it
#[derive(Debug, Clone, PartialEq, Eq)]
#[expect(
    clippy::struct_excessive_bools,
    reason = "one field per flag an item carries"
)]
#[non_exhaustive]
pub struct ItemView {
    /// the item's id
    pub id: [u8; 16],
    /// where it sits
    pub parent: ParentView,
    /// where following its parents up ends
    pub top: Top,
    /// the hash the account lists it at
    pub hash: Option<[u8; 32]>,
    /// the size the account lists for it, in bytes
    pub account_size_bytes: u64,
    /// when it was last renamed or read
    pub modified_at: u64,
    /// its name
    pub name: String,
    /// its tags
    pub tags: Vec<String>,
    /// the files the account lists for it
    pub files: Vec<FileView>,
    /// its drawn pages, each with the hash of its file
    pub pages: Vec<(PageId, [u8; 32])>,
    /// whether it is a folder
    pub is_folder: bool,
    /// whether it is a template
    pub is_template: bool,
    /// whether it is starred
    pub starred: bool,
    /// whether the last sync could not read it
    pub unreadable: bool,
    /// whether it has a pdf
    pub has_pdf: bool,
    /// whether it has an epub
    pub has_epub: bool,
    /// what kind of document it is: 0 pdf, 1 epub, 2 notebook
    pub file_type: u8,
    /// the place in the page order of the page last opened
    pub last_opened_index: Option<u32>,
    /// how many pages it has
    pub page_count: u32,
    /// whether it is an EPUB the tablet never laid out, which lists no page ids
    pub needs_page_ids: bool,
}

/// a buffer read back
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct LibraryView {
    /// the library version this brings a reader to
    pub to: LibraryVersion,
    /// whether `items` is every item
    pub whole: bool,
    /// the items
    pub items: Vec<ItemView>,
    /// the ids removed
    pub removed: Vec<[u8; 16]>,
}

fn text(reader: &Reader<'_>, at: usize) -> Result<String, Malformed> {
    reader
        .text(at)?
        .map(str::to_owned)
        .ok_or(Malformed::Value { at })
}

/// the file record at `at` of the item `id`
fn file(reader: &Reader<'_>, id: [u8; 16], at: usize) -> Result<FileView, Malformed> {
    let page = |reader: &Reader<'_>| Ok(PageId::from_bytes(reader.item_id(offset_by(at, 8)?)?));
    let name = match reader.u8(at)? {
        FILE_ROLE => {
            FileName::Role(role_of(reader.u8(offset_by(at, 1)?)?).ok_or(Malformed::Value { at })?)
        }
        FILE_PAGE => FileName::Page(page(reader)?),
        FILE_PAGE_METADATA => FileName::PageMetadata(page(reader)?),
        FILE_HIGHLIGHTS => FileName::Highlights(page(reader)?),
        FILE_OTHER => {
            let text = reader.text(offset_by(at, 8)?)?;
            FileName::parse(ItemId::from_bytes(id), text.ok_or(Malformed::Value { at })?)
        }
        _ => return Err(Malformed::Value { at }),
    };
    Ok(FileView {
        name,
        hash: reader.hash(offset_by(at, 24)?)?,
        size: reader.u64(offset_by(at, 56)?)?,
    })
}

fn item(reader: &Reader<'_>, at: usize) -> Result<ItemView, Malformed> {
    let id = reader.item_id(at)?;
    let flags = reader.u8(offset_by(at, 100)?)?;
    let has = |bit: u8| flags & bit != 0;
    let file_type = reader.u8(offset_by(at, 101)?)?;
    if file_type > 2 {
        return Err(Malformed::Value { at });
    }
    let folder = || reader.item_id(offset_by(at, 16)?);
    let page_count = reader.u32(offset_by(at, 108)?)?;
    Ok(ItemView {
        id,
        parent: match reader.u8(offset_by(at, 102)?)? {
            0 => ParentView::Root,
            1 => ParentView::Trash,
            2 => ParentView::Folder(folder()?),
            3 => ParentView::Missing(folder()?),
            _ => return Err(Malformed::Value { at }),
        },
        top: match reader.u8(offset_by(at, 103)?)? {
            0 => Top::Root,
            1 => Top::Trash,
            2 => Top::Stray,
            _ => return Err(Malformed::Value { at }),
        },
        hash: has(HAS_HASH).then_some(reader.hash(offset_by(at, 32)?)?),
        account_size_bytes: reader.u64(offset_by(at, 64)?)?,
        modified_at: reader.u64(offset_by(at, 72)?)?,
        name: text(reader, offset_by(at, 80)?)?,
        tags: reader
            .list(offset_by(at, 88)?, TEXT)?
            .into_iter()
            .map(|entry| text(reader, entry))
            .collect::<Result<_, _>>()?,
        files: reader
            .list(offset_by(at, 92)?, FILE)?
            .into_iter()
            .map(|entry| file(reader, id, entry))
            .collect::<Result<_, Malformed>>()?,
        pages: reader
            .list(offset_by(at, 96)?, PAGE)?
            .into_iter()
            .map(|entry| {
                Ok((
                    PageId::from_bytes(reader.item_id(entry)?),
                    reader.hash(offset_by(entry, 16)?)?,
                ))
            })
            .collect::<Result<_, Malformed>>()?,
        is_folder: has(IS_FOLDER),
        is_template: has(IS_TEMPLATE),
        starred: has(STARRED),
        unreadable: has(UNREADABLE),
        has_pdf: has(HAS_PDF),
        has_epub: has(HAS_EPUB),
        file_type,
        last_opened_index: has(HAS_LAST_OPENED)
            .then(|| reader.u32(offset_by(at, 104)?))
            .transpose()?,
        page_count: page_count & !NEEDS_PAGE_IDS,
        needs_page_ids: page_count & NEEDS_PAGE_IDS != 0,
    })
}

/// decode a buffer [`encode_tree`] or [`encode_delta`] wrote
///
/// # Errors
/// [`Malformed`] if the bytes are not one.
pub fn decode(bytes: &[u8]) -> Result<LibraryView, Malformed> {
    let reader = Reader::open(bytes, Kind::Library)?;
    let items = reader.table(HEADER, reader.index(24)?, ITEM)?;
    let removed_at = HEADER.saturating_add(items.len().saturating_mul(ITEM));
    Ok(LibraryView {
        to: LibraryVersion::from_raw((reader.u32(16)?, reader.u64(8)?)),
        whole: match reader.u8(20)? {
            0 => false,
            1 => true,
            _ => return Err(Malformed::Value { at: 20 }),
        },
        items: items
            .into_iter()
            .map(|at| item(&reader, at))
            .collect::<Result<_, _>>()?,
        removed: reader
            .table(removed_at, reader.index(28)?, ITEM_ID)?
            .into_iter()
            .map(|at| reader.item_id(at))
            .collect::<Result<_, _>>()?,
    })
}
