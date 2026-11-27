//! entry indexes and the root pointer, as values and as the text the cloud stores

#[cfg(any(feature = "client", feature = "library"))]
use crate::entities::{BodyKind, DocumentKind};
use crate::entities::{FileHash, ItemFile, ItemId, ItemRef};
use crate::error::{ValidationError, ValidationErrorKind};
use crate::files::{FileName, FileRole};
use crate::hash::HASH_LEN;
use std::cmp::Ordering;
#[cfg(feature = "client")]
use std::collections::HashMap;
use std::fmt::{self, Display, Formatter};
use std::sync::Arc;

/// the name the root entry index is read and written under
const ROOT_SCHEMA: &str = "root.docSchema";

/// what follows an item's id in the name its entry index is read and written under
const ITEM_SCHEMA_SUFFIX: &str = ".docSchema";

/// the id a schema 4 root index gives for itself
const ROOT_SELF: &str = ".";

/// the fewest bytes a line of an index takes, which is a hash, four colons and four more fields
const MIN_LINE_LEN: usize = HASH_LEN + 8;

/// the entry-index format an account uses
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
#[non_exhaustive]
pub enum SchemaVersion {
    /// addresses an index by the digest of its entries' concatenated hashes
    V3,
    /// addresses an index by the digest of the index file, like any other blob
    V4,
}

/// the number written as an index's first line
impl From<SchemaVersion> for u32 {
    fn from(version: SchemaVersion) -> Self {
        match version {
            SchemaVersion::V3 => 3,
            SchemaVersion::V4 => 4,
        }
    }
}

/// the version an account reports, refused if this crate does not implement it
impl TryFrom<u32> for SchemaVersion {
    type Error = ValidationError;

    fn try_from(number: u32) -> Result<Self, ValidationError> {
        match number {
            3 => Ok(Self::V3),
            4 => Ok(Self::V4),
            other => Err(ValidationError::new(
                ValidationErrorKind::UnsupportedSchema { version: other },
            )),
        }
    }
}

/// whether an entry points at a nested index or at a plain file
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
#[non_exhaustive]
pub enum IndexEntryKind {
    /// a schema 3 index of files
    Index,
    /// a plain file, and every entry of a schema 4 index
    File,
}

/// the type written in an entry line
impl From<IndexEntryKind> for u32 {
    fn from(kind: IndexEntryKind) -> Self {
        match kind {
            IndexEntryKind::Index => 80_000_000,
            IndexEntryKind::File => 0,
        }
    }
}

/// the type of an entry line, refused if it is neither of the two
impl TryFrom<u32> for IndexEntryKind {
    type Error = ValidationError;

    fn try_from(number: u32) -> Result<Self, ValidationError> {
        match number {
            80_000_000 => Ok(Self::Index),
            0 => Ok(Self::File),
            other => Err(ValidationError::new(
                ValidationErrorKind::UnsupportedEntryType { kind: other },
            )),
        }
    }
}

/// the name a blob is read and written under
#[derive(Debug, Clone, PartialEq, Eq, Hash)]
#[non_exhaustive]
pub enum BlobName {
    /// the root index
    RootIndex,
    /// the index of an item
    ItemIndex(ItemId),
    /// one of an item's files
    File(ItemId, FileName),
}

impl BlobName {
    pub(crate) const fn borrowed(&self) -> Named<'_> {
        match self {
            Self::RootIndex => Named::RootIndex,
            Self::ItemIndex(item) => Named::ItemIndex(*item),
            Self::File(item, name) => Named::File(*item, name),
        }
    }
}

impl Display for BlobName {
    fn fmt(&self, formatter: &mut Formatter<'_>) -> fmt::Result {
        Display::fmt(&self.borrowed(), formatter)
    }
}

/// a [`BlobName`] that borrows its file name
#[derive(Debug, Clone, Copy)]
pub(crate) enum Named<'name> {
    RootIndex,
    ItemIndex(ItemId),
    File(ItemId, &'name FileName),
}

impl Named<'_> {
    /// whether the blob is text, which the cache keeps to read again
    pub(crate) const fn is_text(self) -> bool {
        match self {
            Named::RootIndex | Named::ItemIndex(_) => true,
            Named::File(_, name) => matches!(
                name,
                FileName::Role(
                    FileRole::Content
                        | FileRole::Metadata
                        | FileRole::PageData
                        | FileRole::Template
                ) | FileName::PageMetadata(_)
                    | FileName::Highlights(_)
            ),
        }
    }

    pub(crate) fn owned(self) -> BlobName {
        match self {
            Named::RootIndex => BlobName::RootIndex,
            Named::ItemIndex(item) => BlobName::ItemIndex(item),
            Named::File(item, name) => BlobName::File(item, name.clone()),
        }
    }

    /// the name as the value of a header
    pub(crate) fn header(self) -> Arc<str> {
        let mut inline = Inline {
            bytes: [0; INLINE_NAME],
            len: 0,
        };
        if fmt::Write::write_fmt(&mut inline, format_args!("{self}")).is_ok() {
            Arc::from(inline.as_str())
        } else {
            // a name of no known shape can be any length
            Arc::from(self.to_string())
        }
    }
}

/// the most bytes of a name written without a buffer of its own
const INLINE_NAME: usize = 128;

/// text written in place
struct Inline {
    bytes: [u8; INLINE_NAME],
    len: usize,
}

impl Inline {
    fn as_str(&self) -> &str {
        // only whole strings are written, so the fallback is never taken
        let written = self.bytes.get(..self.len).unwrap_or_default();
        std::str::from_utf8(written).unwrap_or_default()
    }
}

impl fmt::Write for Inline {
    fn write_str(&mut self, text: &str) -> fmt::Result {
        let end = self.len.checked_add(text.len()).ok_or(fmt::Error)?;
        self.bytes
            .get_mut(self.len..end)
            .ok_or(fmt::Error)?
            .copy_from_slice(text.as_bytes());
        self.len = end;
        Ok(())
    }
}

impl Display for Named<'_> {
    fn fmt(&self, formatter: &mut Formatter<'_>) -> fmt::Result {
        match self {
            Named::RootIndex => formatter.write_str(ROOT_SCHEMA),
            Named::ItemIndex(item) => {
                formatter.write_str(&item.text())?;
                formatter.write_str(ITEM_SCHEMA_SUFFIX)
            }
            Named::File(item, name) => Display::fmt(&name.display(*item), formatter),
        }
    }
}

/// a line of an index that names no item and no plain file
#[derive(Debug, Clone, PartialEq, Eq)]
#[non_exhaustive]
pub struct IndexEntry {
    /// whether this points at a nested index or at a file
    pub kind: IndexEntryKind,
    /// the hash of what this points at
    pub hash: FileHash,
    /// the name the line gives what it points at
    pub name: String,
    /// the number of entries beneath this one, or 0 for a file
    pub subfiles: u32,
    /// the recursive size in bytes
    pub size: u64,
}

impl IndexEntry {
    /// a line pointing at `hash` under `name`
    #[must_use]
    pub fn new(
        kind: IndexEntryKind,
        hash: FileHash,
        name: impl Into<String>,
        subfiles: u32,
        size: u64,
    ) -> Self {
        Self {
            kind,
            hash,
            name: name.into(),
            subfiles,
            size,
        }
    }
}

/// one item of the root index
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
#[non_exhaustive]
pub struct RootEntry {
    /// the item
    pub id: ItemId,
    /// the hash of the item's index
    pub hash: FileHash,
    /// the number of files the item lists
    pub subfiles: u32,
    /// the size in bytes of all its files
    pub size: u64,
}

impl RootEntry {
    /// item `id` with its index at `hash`, listing `subfiles` files of `size` bytes
    #[must_use]
    pub const fn new(id: ItemId, hash: FileHash, subfiles: u32, size: u64) -> Self {
        Self {
            id,
            hash,
            subfiles,
            size,
        }
    }

    /// the item at this state
    #[must_use]
    pub const fn item(&self) -> ItemRef {
        ItemRef::new(self.id, self.hash)
    }
}

/// the root index, which lists every item of the account in the order of their ids
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct RootIndex {
    items: Vec<RootEntry>,
    other: Vec<IndexEntry>,
}

impl RootIndex {
    /// an index of `items`
    #[must_use]
    pub fn new(items: impl IntoIterator<Item = RootEntry>) -> Self {
        let mut items: Vec<RootEntry> = items.into_iter().collect();
        items.sort_by_key(|entry| entry.id);
        Self {
            items,
            other: Vec::new(),
        }
    }

    /// the items, in the order of their ids
    #[must_use]
    pub fn items(&self) -> &[RootEntry] {
        &self.items
    }

    /// the lines whose name is not an item id, written back as they were read
    #[must_use]
    pub fn other(&self) -> &[IndexEntry] {
        &self.other
    }

    /// every item at the state the index lists it
    pub fn refs(&self) -> impl ExactSizeIterator<Item = ItemRef> + '_ {
        self.items.iter().map(RootEntry::item)
    }

    /// the entry of an item, if the index lists it
    #[must_use]
    pub fn get(&self, id: ItemId) -> Option<&RootEntry> {
        let at = self.position(id).ok()?;
        self.items.get(at)
    }

    /// whether the index lists `item` at that state
    #[must_use]
    pub fn lists(&self, item: ItemRef) -> bool {
        self.get(item.id())
            .is_some_and(|entry| entry.hash == item.hash())
    }

    /// where the item is among the items, or where it would go
    fn position(&self, id: ItemId) -> Result<usize, usize> {
        self.items.binary_search_by_key(&id, |entry| entry.id)
    }

    /// list an item, and return the entry it replaces
    pub fn insert(&mut self, entry: RootEntry) -> Option<RootEntry> {
        match self.position(entry.id) {
            Ok(at) => self
                .items
                .get_mut(at)
                .map(|slot| std::mem::replace(slot, entry)),
            Err(at) => {
                self.items.insert(at, entry);
                None
            }
        }
    }

    /// list every item of `entries`, each in place of the entry of the same id
    #[cfg(any(feature = "client", test))]
    pub(crate) fn insert_all(&mut self, entries: impl IntoIterator<Item = RootEntry>) {
        let listed = self.items.len();
        for entry in entries {
            let held = self
                .items
                .get(..listed)
                .and_then(|sorted| sorted.binary_search_by_key(&entry.id, |held| held.id).ok())
                .and_then(|at| self.items.get_mut(at));
            match held {
                Some(held) => *held = entry,
                None => self.items.push(entry),
            }
        }
        if self.items.len() > listed {
            self.items.sort_by_key(|entry| entry.id);
            // of two new entries of one id, the later one stays
            self.items.dedup_by(|later, earlier| {
                let same = later.id == earlier.id;
                if same {
                    *earlier = *later;
                }
                same
            });
        }
    }

    /// stop listing an item, and return its entry
    pub fn remove(&mut self, id: ItemId) -> Option<RootEntry> {
        self.position(id).ok().map(|at| self.items.remove(at))
    }

    /// keep the items `keep` returns true for
    pub fn retain(&mut self, keep: impl FnMut(&RootEntry) -> bool) {
        self.items.retain(keep);
    }

    /// read a root index from the bytes [`RawClient::blob`](crate::raw::RawClient::blob)
    /// or another source gives
    ///
    /// # Errors
    /// [`ValidationError`] if the bytes are not a root index this crate reads.
    pub fn parse(bytes: &[u8]) -> Result<Self, ValidationError> {
        let text = std::str::from_utf8(bytes).map_err(|_| ValidationErrorKind::NotUtf8 {
            file: BlobName::RootIndex,
        })?;
        Self::parse_text(text)
    }

    /// read the text of a root index
    pub(crate) fn parse_text(text: &str) -> Result<Self, ValidationError> {
        let (header, lines) = Header::read(text)?;
        let mut index = Self {
            items: Vec::with_capacity(header.room(text)),
            other: Vec::new(),
        };
        let mut listed: usize = 0;
        for line in lines {
            let line = Line::read(line, text)?;
            listed = listed.saturating_add(1);
            match ItemId::from_text(line.name) {
                Some(id) => index.items.push(RootEntry {
                    id,
                    hash: line.hash,
                    subfiles: line.subfiles,
                    size: line.size,
                }),
                None => index.other.push(line.entry()),
            }
        }
        header.check(listed, text)?;
        if !index.items.is_sorted_by_key(|entry| entry.id) {
            index.items.sort_by_key(|entry| entry.id);
        }
        Ok(index)
    }

    /// the text of the index in schema 4, and the hash it is stored under
    pub(crate) fn write(&self) -> (FileHash, Vec<u8>) {
        let item = |entry: &RootEntry| Written {
            name: WrittenName::Item(entry.id),
            // schema 4 writes every line as a file
            kind: IndexEntryKind::File,
            hash: entry.hash,
            subfiles: entry.subfiles,
            size: entry.size,
        };
        let written = if self.other.is_empty() {
            write_index(
                SchemaVersion::V4,
                WrittenName::Text(ROOT_SELF),
                self.items.iter().map(item),
            )
        } else {
            let mut lines: Vec<Written<'_>> = self
                .items
                .iter()
                .map(item)
                .chain(self.other.iter().map(Written::of))
                .collect();
            lines.sort_by(|left, right| left.name.order(&right.name));
            write_index(
                SchemaVersion::V4,
                WrittenName::Text(ROOT_SELF),
                lines.iter().copied(),
            )
        };
        (written.hash, written.bytes)
    }
}

/// the index of one item, which lists its files
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct ItemIndex {
    pub(crate) files: Vec<ItemFile>,
    other: Vec<IndexEntry>,
}

impl ItemIndex {
    /// the files, in the order the index lists them
    #[must_use]
    pub fn files(&self) -> &[ItemFile] {
        &self.files
    }

    /// an index of `files`
    #[must_use]
    pub fn new(files: impl IntoIterator<Item = ItemFile>) -> Self {
        Self {
            files: files.into_iter().collect(),
            other: Vec::new(),
        }
    }

    /// the lines that are not plain files, written back as they were read
    #[must_use]
    pub fn other(&self) -> &[IndexEntry] {
        &self.other
    }

    /// the file of this name, if the index lists one
    #[must_use]
    pub fn get(&self, name: &FileName) -> Option<&ItemFile> {
        self.files.iter().find(|file| file.name == *name)
    }

    /// the file with this role, if the index lists one
    #[must_use]
    pub fn role(&self, role: FileRole) -> Option<&ItemFile> {
        role_of(&self.files, role)
    }

    /// the kind of document the body it lists says: a pdf, else an epub, else a notebook
    #[cfg(any(feature = "client", feature = "library"))]
    pub(crate) fn body_kind(&self) -> DocumentKind {
        if self.role(FileRole::Body(BodyKind::Pdf)).is_some() {
            DocumentKind::Pdf
        } else if self.role(FileRole::Body(BodyKind::Epub)).is_some() {
            DocumentKind::Epub
        } else {
            DocumentKind::Notebook
        }
    }

    /// every file, by its name, for lookups of many names
    #[cfg(feature = "client")]
    pub(crate) fn by_name(&self) -> HashMap<&FileName, &ItemFile> {
        self.files.iter().map(|file| (&file.name, file)).collect()
    }

    /// list each file of `files`, in place of the file of the same name
    #[cfg(feature = "client")]
    pub(crate) fn insert_all(&mut self, files: impl IntoIterator<Item = ItemFile>) {
        let mut places: HashMap<FileName, usize> = self
            .files
            .iter()
            .enumerate()
            .map(|(place, file)| (file.name.clone(), place))
            .collect();
        for file in files {
            if let Some(existing) = places
                .get(&file.name)
                .and_then(|place| self.files.get_mut(*place))
            {
                *existing = file;
            } else {
                places.insert(file.name.clone(), self.files.len());
                self.files.push(file);
            }
        }
    }

    /// list a file, and return the file of the same name it replaces
    pub fn insert(&mut self, file: ItemFile) -> Option<ItemFile> {
        if let Some(existing) = self
            .files
            .iter_mut()
            .find(|existing| existing.name == file.name)
        {
            Some(std::mem::replace(existing, file))
        } else {
            self.files.push(file);
            None
        }
    }

    /// read the index of `item` from the bytes
    /// [`RawClient::blob`](crate::raw::RawClient::blob) or another source gives
    ///
    /// # Errors
    /// [`ValidationError`] if the bytes are not an item index this crate reads.
    pub fn parse(item: ItemId, bytes: &[u8]) -> Result<Self, ValidationError> {
        let text = std::str::from_utf8(bytes).map_err(|_| ValidationErrorKind::NotUtf8 {
            file: BlobName::ItemIndex(item),
        })?;
        Self::parse_text(item, text)
    }

    /// read the text of the index of `item`
    pub(crate) fn parse_text(item: ItemId, text: &str) -> Result<Self, ValidationError> {
        let (header, lines) = Header::read(text)?;
        let mut index = Self {
            files: Vec::with_capacity(header.room(text)),
            other: Vec::new(),
        };
        let mut listed: usize = 0;
        for line in lines {
            let line = Line::read(line, text)?;
            listed = listed.saturating_add(1);
            if line.kind == IndexEntryKind::File && line.subfiles == 0 {
                let name = match FileName::parse(item, line.name) {
                    // stored by its files' hashes, so items with the same files share one text
                    FileName::Other(other) if header.schema == SchemaVersion::V3 => {
                        FileName::parse_of_any_item(line.name).unwrap_or(FileName::Other(other))
                    }
                    name => name,
                };
                index
                    .files
                    .push(ItemFile::new(item, name, line.hash, line.size));
            } else {
                index.other.push(line.entry());
            }
        }
        header.check(listed, text)?;
        Ok(index)
    }

    /// the text of the index of `item`, and the entry the root index lists it under
    pub(crate) fn write(&self, item: ItemId, schema: SchemaVersion) -> (RootEntry, Vec<u8>) {
        write_item_index(item, &self.files, &self.other, schema)
    }
}

/// the file with this role among `files`
pub(crate) fn role_of(files: &[ItemFile], role: FileRole) -> Option<&ItemFile> {
    files
        .iter()
        .find(|file| matches!(&file.name, FileName::Role(held) if *held == role))
}

/// the text of the index of `item`, and the entry the root index lists it under
pub(crate) fn write_item_index(
    item: ItemId,
    files: &[ItemFile],
    other: &[IndexEntry],
    schema: SchemaVersion,
) -> (RootEntry, Vec<u8>) {
    let mut lines: Vec<Written<'_>> = files
        .iter()
        .map(|file| Written {
            name: WrittenName::File(item, &file.name),
            kind: IndexEntryKind::File,
            hash: file.hash,
            subfiles: 0,
            size: file.size,
        })
        .chain(other.iter().map(Written::of))
        .collect();
    lines.sort_by(|left, right| left.name.order(&right.name));
    let written = write_index(schema, WrittenName::Item(item), lines.iter().copied());
    let entry = RootEntry {
        id: item,
        hash: written.hash,
        subfiles: u32::try_from(lines.len()).unwrap_or(u32::MAX),
        size: written.size,
    };
    (entry, written.bytes)
}

crate::counter::counter! {
    /// the root's generation, which a root write hands back to say which root it read
    Generation
}

/// the root hash with its generation and schema
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[non_exhaustive]
pub struct RootInfo {
    /// the hash of the root entry index
    pub hash: FileHash,
    /// the generation, which increments on every root write
    pub generation: Generation,
    /// the index format this account uses
    pub schema_version: SchemaVersion,
}

/// the result of moving the root
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[non_exhaustive]
pub struct RootUpdate {
    /// the new root hash
    pub hash: FileHash,
    /// the new generation
    pub generation: Generation,
}

/// the first lines of an index
struct Header {
    schema: SchemaVersion,
    /// the number of lines a schema 4 index says it has
    declared: Option<usize>,
}

impl Header {
    /// read the lines before the entries, and return the entry lines
    fn read(text: &str) -> Result<(Self, std::str::Lines<'_>), ValidationError> {
        let malformed = |kind: ValidationErrorKind| ValidationError::new(kind).with_text(text);
        let mut lines = text.lines();
        let version = lines
            .next()
            .ok_or_else(|| malformed(ValidationErrorKind::EmptyIndex))?;
        match version {
            "3" => Ok((
                Self {
                    schema: SchemaVersion::V3,
                    declared: None,
                },
                lines,
            )),
            "4" => {
                let info = lines
                    .next()
                    .ok_or_else(|| malformed(ValidationErrorKind::NoInfoLine))?;
                let mut fields = info.split(':');
                let (Some("0"), Some(_), Some(count), Some(size), None) = (
                    fields.next(),
                    fields.next(),
                    fields.next(),
                    fields.next(),
                    fields.next(),
                ) else {
                    return Err(malformed(ValidationErrorKind::MalformedInfoLine {
                        line: info.to_owned(),
                    }));
                };
                let count: usize = count.parse().map_err(|_| {
                    malformed(ValidationErrorKind::NotACount {
                        text: count.to_owned(),
                    })
                })?;
                let _: u64 = size.parse().map_err(|_| {
                    malformed(ValidationErrorKind::NotASize {
                        text: size.to_owned(),
                    })
                })?;
                Ok((
                    Self {
                        schema: SchemaVersion::V4,
                        declared: Some(count),
                    },
                    lines,
                ))
            }
            other => Err(malformed(ValidationErrorKind::UnsupportedIndexSchema {
                version: other.to_owned(),
            })),
        }
    }

    /// the number of entries to make room for, which the text is long enough to hold
    fn room(&self, text: &str) -> usize {
        let fits = text.len() / MIN_LINE_LEN;
        self.declared.map_or(fits, |count| count.min(fits))
    }

    /// check that the index lists as many entries as it says
    fn check(&self, listed: usize, text: &str) -> Result<(), ValidationError> {
        match self.declared {
            Some(declared) if declared != listed => Err(ValidationError::new(
                ValidationErrorKind::EntryCount { declared, listed },
            )
            .with_text(text)),
            _ => Ok(()),
        }
    }
}

/// one entry line as read, borrowing its name
struct Line<'text> {
    kind: IndexEntryKind,
    hash: FileHash,
    name: &'text str,
    subfiles: u32,
    size: u64,
}

impl<'text> Line<'text> {
    fn read(line: &'text str, text: &str) -> Result<Self, ValidationError> {
        let malformed = || {
            ValidationError::new(ValidationErrorKind::MalformedEntryLine {
                line: line.to_owned(),
            })
            .with_text(text)
        };
        let mut fields = line.split(':');
        let (Some(hash), Some(kind), Some(name), Some(subfiles), Some(size), None) = (
            fields.next(),
            fields.next(),
            fields.next(),
            fields.next(),
            fields.next(),
            fields.next(),
        ) else {
            return Err(malformed());
        };
        Ok(Line {
            kind: IndexEntryKind::try_from(kind.parse::<u32>().map_err(|_| malformed())?)?,
            hash: FileHash::sent(hash)?,
            name,
            subfiles: subfiles.parse().map_err(|_| malformed())?,
            size: size.parse().map_err(|_| malformed())?,
        })
    }

    fn entry(&self) -> IndexEntry {
        IndexEntry {
            kind: self.kind,
            hash: self.hash,
            name: self.name.to_owned(),
            subfiles: self.subfiles,
            size: self.size,
        }
    }
}

/// the hash a schema 3 index of this text is stored under, if the text is one
pub(crate) fn schema3_address(text: &str) -> Option<FileHash> {
    let (header, lines) = Header::read(text).ok()?;
    if header.schema != SchemaVersion::V3 {
        return None;
    }
    let mut named: Vec<(&str, FileHash)> = lines
        .map(|line| Line::read(line, text).map(|line| (line.name, line.hash)))
        .collect::<Result<_, _>>()
        .ok()?;
    named.sort_by(|left, right| left.0.cmp(right.0));
    Some(FileHash::of_child_hashes(
        named.iter().map(|(_, hash)| hash),
    ))
}

/// the name on a line to write
#[derive(Clone, Copy)]
enum WrittenName<'index> {
    Item(ItemId),
    File(ItemId, &'index FileName),
    Text(&'index str),
}

impl WrittenName<'_> {
    fn push(&self, out: &mut Vec<u8>) {
        match self {
            WrittenName::Item(id) => out.extend_from_slice(id.text().as_bytes()),
            WrittenName::File(item, name) => name.push(*item, out),
            WrittenName::Text(text) => out.extend_from_slice(text.as_bytes()),
        }
    }

    /// the order of two names as text, bytewise
    fn order(&self, other: &Self) -> Ordering {
        match (self, other) {
            // a lower-case uuid orders as its bytes do
            (WrittenName::Item(left), WrittenName::Item(right)) => left.cmp(right),
            (WrittenName::File(item, left), WrittenName::File(_, right)) => {
                left.wire_order(right, *item)
            }
            (WrittenName::Text(left), WrittenName::Text(right)) => left.cmp(right),
            _ => {
                let (mut left, mut right) = (Vec::new(), Vec::new());
                self.push(&mut left);
                other.push(&mut right);
                left.cmp(&right)
            }
        }
    }
}

/// one line to write
#[derive(Clone, Copy)]
struct Written<'index> {
    name: WrittenName<'index>,
    kind: IndexEntryKind,
    hash: FileHash,
    subfiles: u32,
    size: u64,
}

impl<'index> Written<'index> {
    fn of(entry: &'index IndexEntry) -> Self {
        Written {
            name: WrittenName::Text(&entry.name),
            kind: entry.kind,
            hash: entry.hash,
            subfiles: entry.subfiles,
            size: entry.size,
        }
    }
}

/// an index as written
struct WrittenIndex {
    /// the hash it is stored under
    hash: FileHash,
    /// the size of everything it lists
    size: u64,
    bytes: Vec<u8>,
}

/// write an index of `lines`, which are in the order of their names
fn write_index<'index>(
    schema: SchemaVersion,
    own_name: WrittenName<'_>,
    lines: impl ExactSizeIterator<Item = Written<'index>> + Clone,
) -> WrittenIndex {
    let size = lines
        .clone()
        .fold(0u64, |sum, line| sum.saturating_add(line.size));

    // a line is a hash, an id of a uuid and a suffix, and three numbers
    let mut bytes = Vec::with_capacity(lines.len().saturating_add(1).saturating_mul(HASH_LEN + 80));
    push_decimal(&mut bytes, u64::from(u32::from(schema)));
    bytes.push(b'\n');
    if schema == SchemaVersion::V4 {
        bytes.extend_from_slice(b"0:");
        own_name.push(&mut bytes);
        bytes.push(b':');
        push_decimal(&mut bytes, lines.len() as u64);
        bytes.push(b':');
        push_decimal(&mut bytes, size);
        bytes.push(b'\n');
    }
    for line in lines.clone() {
        let kind = if schema == SchemaVersion::V4 {
            IndexEntryKind::File
        } else {
            line.kind
        };
        line.hash.push_hex(&mut bytes);
        bytes.push(b':');
        push_decimal(&mut bytes, u64::from(u32::from(kind)));
        bytes.push(b':');
        line.name.push(&mut bytes);
        bytes.push(b':');
        push_decimal(&mut bytes, u64::from(line.subfiles));
        bytes.push(b':');
        push_decimal(&mut bytes, line.size);
        bytes.push(b'\n');
    }

    let hash = match schema {
        SchemaVersion::V3 => {
            let hashes: Vec<FileHash> = lines.map(|line| line.hash).collect();
            FileHash::of_child_hashes(&hashes)
        }
        SchemaVersion::V4 => FileHash::of(&bytes),
    };
    WrittenIndex { hash, size, bytes }
}

/// append `value` in decimal
fn push_decimal(out: &mut Vec<u8>, value: u64) {
    out.extend_from_slice(itoa::Buffer::new().format(value).as_bytes());
}

/// an index as the lines of its text, for a test's account
#[cfg(any(test, fuzzing))]
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct EntryIndex {
    pub(crate) entries: Vec<IndexEntry>,
    /// the index's own id, in schema 4 only
    pub(crate) id: Option<String>,
}

#[cfg(any(test, fuzzing))]
impl EntryIndex {
    /// the entry whose name ends in `suffix`, e.g. `".metadata"`
    #[cfg(test)]
    pub(crate) fn find_suffix(&self, suffix: &str) -> Option<&IndexEntry> {
        self.entries
            .iter()
            .find(|entry| entry.name.ends_with(suffix))
    }
}

/// read an index as the lines of its text
#[cfg(any(test, fuzzing))]
pub(crate) fn parse_index(text: &str) -> Result<EntryIndex, ValidationError> {
    let (header, lines) = Header::read(text)?;
    let id = (header.schema == SchemaVersion::V4)
        .then(|| text.lines().nth(1).and_then(|info| info.split(':').nth(1)))
        .flatten()
        .map(str::to_owned);
    let entries = lines
        .map(|line| Line::read(line, text).map(|line| line.entry()))
        .collect::<Result<Vec<IndexEntry>, _>>()?;
    header.check(entries.len(), text)?;
    Ok(EntryIndex { entries, id })
}

/// the id a test's account gives the root index
#[cfg(any(test, fuzzing))]
pub(crate) const ROOT_LIST: &str = "root";

/// write an index from lines, and the line that points at it
#[cfg(any(test, fuzzing))]
pub(crate) fn serialize_index(
    id: &str,
    entries: &[IndexEntry],
    schema_version: SchemaVersion,
) -> (IndexEntry, Vec<u8>) {
    let mut lines: Vec<Written<'_>> = entries.iter().map(Written::of).collect();
    lines.sort_by(|left, right| left.name.order(&right.name));
    let own_name = if id == ROOT_LIST { ROOT_SELF } else { id };
    let written = write_index(
        schema_version,
        WrittenName::Text(own_name),
        lines.iter().copied(),
    );
    let entry = IndexEntry {
        kind: match schema_version {
            SchemaVersion::V3 => IndexEntryKind::Index,
            SchemaVersion::V4 => IndexEntryKind::File,
        },
        hash: written.hash,
        name: id.to_owned(),
        subfiles: u32::try_from(lines.len()).unwrap_or(u32::MAX),
        size: written.size,
    };
    (entry, written.bytes)
}

#[cfg(test)]
mod tests {
    use super::{
        EntryIndex, IndexEntry, IndexEntryKind, ItemIndex, RootEntry, RootIndex, SchemaVersion,
        parse_index, schema3_address, serialize_index,
    };
    use crate::entities::{FileHash, ItemFile, ItemId, PageId};
    use crate::error::ValidationErrorKind;
    use crate::files::{FileName, FileRole};
    use proptest::prelude::*;

    const ITEM: &str = "3f2504e0-4f89-41d3-9a0c-0305e82c3301";

    fn item() -> ItemId {
        ITEM.parse().unwrap()
    }

    fn hash(seed: u8) -> FileHash {
        FileHash::parse(&format!("{seed:02x}").repeat(32)).unwrap()
    }

    fn entry(id: &str, seed: u8) -> IndexEntry {
        IndexEntry {
            kind: IndexEntryKind::File,
            hash: hash(seed),
            name: id.to_owned(),
            subfiles: 0,
            size: u64::from(seed),
        }
    }

    #[test]
    fn parses_a_schema_three_index() {
        let text = format!("3\n{}:80000000:an-item:2:99\n", hash(1));
        let index = parse_index(&text).unwrap();
        assert_eq!(index.id, None);
        assert_eq!(index.entries.len(), 1);
        assert_eq!(index.entries[0].kind, IndexEntryKind::Index);
        assert_eq!(index.entries[0].subfiles, 2);
    }

    #[test]
    fn parses_a_schema_four_index() {
        let text = format!("4\n0:.:1:99\n{}:0:an-item:2:99\n", hash(1));
        let index = parse_index(&text).unwrap();
        assert_eq!(index.id.as_deref(), Some("."));
        assert_eq!(index.entries[0].name, "an-item");
    }

    #[test]
    fn rejects_a_miscounted_index() {
        let text = format!("4\n0:.:2:99\n{}:0:an-item:2:99\n", hash(1));
        for error in [
            parse_index(&text).unwrap_err(),
            RootIndex::parse_text(&text).unwrap_err(),
            ItemIndex::parse_text(item(), &text).unwrap_err(),
        ] {
            assert!(matches!(
                error.kind(),
                ValidationErrorKind::EntryCount {
                    declared: 2,
                    listed: 1
                }
            ));
            assert_eq!(error.text(), Some(text.as_str()));
        }
    }

    #[test]
    fn a_count_far_past_the_text_is_refused_without_room_made_for_it() {
        let text = format!("4\n0:.:{}:99\n{}:0:{ITEM}:2:99\n", usize::MAX, hash(1));
        assert!(matches!(
            RootIndex::parse_text(&text).unwrap_err().kind(),
            ValidationErrorKind::EntryCount { listed: 1, .. }
        ));
    }

    #[test]
    fn rejects_an_unknown_schema() {
        assert!(matches!(
            parse_index("5\n").unwrap_err().kind(),
            ValidationErrorKind::UnsupportedIndexSchema { version } if version == "5"
        ));
        assert!(matches!(
            RootIndex::parse_text("").unwrap_err().kind(),
            ValidationErrorKind::EmptyIndex
        ));
        assert!(matches!(
            SchemaVersion::try_from(9).unwrap_err().kind(),
            ValidationErrorKind::UnsupportedSchema { version: 9 }
        ));
    }

    #[test]
    fn serializing_sorts_by_name_and_sums_sizes() {
        let entries = vec![entry("b.content", 2), entry("a.metadata", 1)];
        let (root, bytes) = serialize_index("doc", &entries, SchemaVersion::V4);
        let text = String::from_utf8(bytes).unwrap();
        let names: Vec<&str> = text
            .lines()
            .skip(2)
            .map(|line| line.split(':').nth(2).unwrap())
            .collect();
        assert_eq!(names, ["a.metadata", "b.content"]);
        assert_eq!(root.size, 3);
        assert_eq!(root.subfiles, 2);
        assert_eq!(root.kind, IndexEntryKind::File);
    }

    #[test]
    fn serializing_writes_each_line_as_the_cloud_does() {
        let mut big = entry("a.pdf", 1);
        big.size = u64::MAX;
        big.subfiles = u32::MAX;
        let (_, bytes) = serialize_index("doc", &[big, entry("b", 0)], SchemaVersion::V3);
        let ones = "01".repeat(32);
        let zeros = "00".repeat(32);
        assert_eq!(
            String::from_utf8(bytes).unwrap(),
            format!("3\n{ones}:0:a.pdf:4294967295:18446744073709551615\n{zeros}:0:b:0:0\n"),
        );
    }

    #[test]
    fn schema_four_round_trips_through_the_parser() {
        let entries = vec![entry("a.metadata", 1), entry("b.content", 2)];
        let (_, bytes) = serialize_index("doc", &entries, SchemaVersion::V4);
        let parsed = parse_index(&String::from_utf8(bytes).unwrap()).unwrap();
        assert_eq!(
            parsed,
            EntryIndex {
                entries,
                id: Some("doc".to_owned()),
            }
        );
    }

    #[test]
    fn the_root_index_names_itself_with_a_dot() {
        let (_, bytes) = serialize_index("root", &[entry("a", 1)], SchemaVersion::V4);
        assert!(String::from_utf8(bytes).unwrap().contains("\n0:.:1:1\n"));
        let (_, bytes) = RootIndex::default().write();
        assert_eq!(String::from_utf8(bytes).unwrap(), "4\n0:.:0:0\n");
    }

    #[test]
    fn schema_three_hashes_its_children_rather_than_its_file() {
        let entries = vec![entry("b", 2), entry("a", 1)];
        let (index, bytes) = serialize_index("doc", &entries, SchemaVersion::V3);
        assert_ne!(index.hash, FileHash::of(&bytes));
        assert_eq!(index.hash, FileHash::of_child_hashes(&[hash(1), hash(2)]));
        assert_eq!(index.kind, IndexEntryKind::Index);
        let text = String::from_utf8(bytes).unwrap();
        assert_eq!(schema3_address(&text), Some(index.hash));
        assert_eq!(schema3_address("4\n0:.:0:0\n"), None);
    }

    #[test]
    fn a_root_index_keeps_its_items_in_order_and_the_other_lines_as_they_were() {
        let ids = [
            "ffffffff-ffff-4fff-bfff-ffffffffffff",
            "00000000-0000-4000-8000-000000000000",
            ITEM,
        ];
        let text = format!(
            "4\n0:.:5:60\n{}:0:{}:3:10\n{}:0:{}:2:20\n{}:0:zz not an id:0:5\n{}:0:{}:1:20\n{}:80000000:3F:7:5\n",
            hash(1),
            ids[0],
            hash(2),
            ids[1],
            hash(9),
            hash(3),
            ids[2],
            hash(8),
        );
        let index = RootIndex::parse_text(&text).unwrap();
        let listed: Vec<String> = index.refs().map(|item| item.id().to_string()).collect();
        assert_eq!(listed, [ids[1], ids[2], ids[0]]);
        assert_eq!(index.other().len(), 2);
        assert_eq!(index.get(item()).unwrap().subfiles, 1);
        assert!(index.lists(index.get(item()).unwrap().item()));

        let (written_hash, bytes) = index.write();
        let entries = parse_index(&text).unwrap().entries;
        let (untyped, expected) = serialize_index("root", &entries, SchemaVersion::V4);
        assert_eq!(
            String::from_utf8(bytes.clone()).unwrap(),
            String::from_utf8(expected).unwrap()
        );
        assert_eq!(written_hash, untyped.hash);
        let again = RootIndex::parse_text(&String::from_utf8(bytes).unwrap()).unwrap();
        assert_eq!(again.items(), index.items());
        let names: Vec<&str> = again
            .other()
            .iter()
            .map(|line| line.name.as_str())
            .collect();
        assert_eq!(names, ["3F", "zz not an id"]);
    }

    #[test]
    fn a_schema_three_index_two_items_share_reads_as_the_files_of_the_one_asked_for() {
        let twin = "00000000-0000-4000-8000-000000000000";
        let three = format!("3\n{}:0:{twin}.metadata:0:10\n", hash(1));
        let index = ItemIndex::parse_text(item(), &three).unwrap();
        assert_eq!(index.role(FileRole::Metadata).unwrap().hash, hash(1));
        let (listed, bytes) = index.write(item(), SchemaVersion::V3);
        assert_eq!(listed.hash, schema3_address(&three).unwrap());
        assert!(
            String::from_utf8(bytes)
                .unwrap()
                .contains(&format!("{ITEM}.metadata"))
        );

        let four = format!("4\n0:{ITEM}:1:10\n{}:0:{twin}.metadata:0:10\n", hash(1));
        let index = ItemIndex::parse_text(item(), &four).unwrap();
        assert!(matches!(&index.files[0].name, FileName::Other(_)));
        let (_, bytes) = index.write(item(), SchemaVersion::V4);
        assert_eq!(String::from_utf8(bytes).unwrap(), four);
    }

    #[test]
    fn a_root_index_edits_by_id() {
        let entry = |text: &str, seed: u8| RootEntry {
            id: text.parse().unwrap(),
            hash: hash(seed),
            subfiles: 2,
            size: 7,
        };
        let low = entry("00000000-0000-4000-8000-000000000000", 1);
        let high = entry("ffffffff-ffff-4fff-bfff-ffffffffffff", 2);
        let mut index = RootIndex::new([high, low]);
        assert_eq!(index.items(), [low, high]);
        assert_eq!(index.insert(entry(ITEM, 3)), None);
        assert_eq!(index.items()[1].id, item());
        assert_eq!(index.insert(entry(ITEM, 4)).unwrap().hash, hash(3));
        assert_eq!(index.get(item()).unwrap().hash, hash(4));
        index.retain(|entry| entry.id != low.id);
        assert_eq!(index.remove(low.id), None);
        assert_eq!(index.remove(item()).unwrap().hash, hash(4));
        assert_eq!(index.items(), [high]);
    }

    #[test]
    fn a_root_index_takes_many_entries_at_once() {
        let entry = |text: &str, seed: u8| RootEntry {
            id: text.parse().unwrap(),
            hash: hash(seed),
            subfiles: 2,
            size: 7,
        };
        let low = "00000000-0000-4000-8000-000000000000";
        let high = "ffffffff-ffff-4fff-bfff-ffffffffffff";
        let mut index = RootIndex::new([entry(high, 1), entry(ITEM, 2)]);
        index.insert_all([entry(low, 3), entry(ITEM, 4), entry(low, 5), entry(high, 6)]);
        assert_eq!(
            index.items(),
            [entry(low, 5), entry(ITEM, 4), entry(high, 6)]
        );
        index.insert_all([]);
        assert_eq!(index.items().len(), 3);
    }

    #[test]
    fn an_item_index_types_its_files_and_keeps_the_other_lines() {
        let page = PageId::named("p0");
        let text = format!(
            "3\n{}:0:{ITEM}.metadata:0:10\n{}:0:{ITEM}/{page}.rm:0:20\n{}:0:{ITEM}.epubindex:0:5\n{}:80000000:nested:4:9\n",
            hash(1),
            hash(2),
            hash(3),
            hash(4),
        );
        let mut index = ItemIndex::parse_text(item(), &text).unwrap();
        assert_eq!(index.files.len(), 3);
        assert_eq!(index.role(FileRole::Metadata).unwrap().hash, hash(1));
        assert_eq!(index.get(&FileName::Page(page)).unwrap().size, 20);
        assert!(matches!(&index.files[2].name, FileName::Other(_)));
        assert_eq!(index.other().len(), 1);

        let entries = parse_index(&text).unwrap().entries;
        for schema in [SchemaVersion::V3, SchemaVersion::V4] {
            let (listed, bytes) = index.write(item(), schema);
            let (untyped, expected) = serialize_index(ITEM, &entries, schema);
            assert_eq!(
                String::from_utf8(bytes).unwrap(),
                String::from_utf8(expected).unwrap()
            );
            assert_eq!(
                (listed.hash, listed.subfiles, listed.size),
                (untyped.hash, untyped.subfiles, untyped.size)
            );
            assert_eq!(listed.id, item());
        }

        let replaced = index.insert(ItemFile {
            id: item(),
            name: FileRole::Metadata.into(),
            hash: hash(7),
            size: 1,
        });
        assert_eq!(
            replaced.map(|file| file.name),
            Some(FileRole::Metadata.into())
        );
        index.insert(ItemFile {
            id: item(),
            name: FileRole::Content.into(),
            hash: hash(8),
            size: 2,
        });
        assert_eq!(index.files.len(), 4);
        assert_eq!(index.role(FileRole::Metadata).unwrap().hash, hash(7));
    }

    fn any_name() -> impl Strategy<Value = String> {
        let page = "[0-9a-f]{8}-[0-9a-f]{4}-[0-9a-f]{4}-[0-9a-f]{4}-[0-9a-f]{12}";
        prop_oneof![
            "[^:\n\r]{0,60}",
            page,
            "\\.[a-z]{1,10}".prop_map(|suffix| format!("{ITEM}{suffix}")),
            (
                prop_oneof![Just("/"), Just(".highlights/"), Just(".thumbnails/")],
                page,
                prop_oneof![Just(".rm"), Just("-metadata.json"), Just(".json")],
            )
                .prop_map(|(folder, page, suffix)| format!("{ITEM}{folder}{page}{suffix}")),
        ]
    }

    fn any_lines() -> impl Strategy<Value = Vec<IndexEntry>> {
        let line = (
            any_name(),
            any::<u8>(),
            any::<u64>(),
            0u32..3,
            any::<bool>(),
        )
            .prop_map(|(id, seed, size, subfiles, nested)| IndexEntry {
                kind: if nested {
                    IndexEntryKind::Index
                } else {
                    IndexEntryKind::File
                },
                hash: hash(seed),
                name: id,
                subfiles,
                size: size >> 8,
            });
        // one line a name, since lines of one name keep no order between the two lists
        proptest::collection::vec(line, 0..12).prop_map(|mut lines| {
            lines.sort_by(|left, right| left.name.cmp(&right.name));
            lines.dedup_by(|left, right| left.name == right.name);
            lines
        })
    }

    proptest! {
        #[test]
        fn a_typed_index_writes_what_its_lines_write(
            lines in any_lines(),
            four in any::<bool>(),
        ) {
            let schema = if four { SchemaVersion::V4 } else { SchemaVersion::V3 };
            let (untyped, text) = serialize_index(ITEM, &lines, schema);
            let text = String::from_utf8(text).unwrap();

            let index = ItemIndex::parse_text(item(), &text).unwrap();
            let (listed, bytes) = index.write(item(), schema);
            prop_assert_eq!(&String::from_utf8(bytes).unwrap(), &text);
            prop_assert_eq!(listed.hash, untyped.hash);
            prop_assert_eq!(listed.size, untyped.size);

            let (root_entry, root_text) = serialize_index("root", &lines, SchemaVersion::V4);
            let root_text = String::from_utf8(root_text).unwrap();
            let root = RootIndex::parse_text(&root_text).unwrap();
            let (root_hash, bytes) = root.write();
            prop_assert_eq!(String::from_utf8(bytes).unwrap(), root_text);
            prop_assert_eq!(root_hash, root_entry.hash);
        }
    }
}
