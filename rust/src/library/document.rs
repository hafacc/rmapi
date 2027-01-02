//! local edits to a document's `.content` and pages, and to a template's `.template`

use super::ContentError;
use super::saved;
use super::stamp::Stamp;
use crate::crdt::AuthorError;
use crate::entities::{FileHash, ItemId, PageId};
use crate::files::edit::{
    DocumentEditError, LegacyOp, PageCopy, PageSlot, PagesEdit, Refused, copy_document_pages,
    copy_page_tags, edit_pages, listed_ids,
};
use crate::files::merge::{AnyContentMergeError, ContentMergeError};
use crate::files::page::blocks::BlocksPage;
use crate::files::page::{EditOp, MergeError, Page, ReadError, ResolveError};
use crate::files::{
    BackgroundFilter, Content, ContentField, CoverPage, CustomZoom, DocumentContent, FileName,
    FileRole, Nullable, Orientation, PageTag, Tags, Template, TemplateChange, TextAlignment, Zoom,
    add_page_tag, add_tag, remove_page_tag, remove_tag,
};
use base64::Engine as _;
use base64::engine::general_purpose::STANDARD_NO_PAD;
use bytes::Bytes;
use serde::{Deserialize, Serialize};
use std::error::Error as StdError;
use std::fmt::{self, Display, Formatter};

/// a file of an item that can be edited
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, PartialOrd, Ord)]
#[non_exhaustive]
pub enum EditableFile {
    /// the `.content` file, which lists the pages
    Content,
    /// the `.rm` file of a page, by page id
    Page(PageId),
    /// a template's definition, its `.template`
    Template,
}

impl EditableFile {
    /// the file's name within its document
    #[must_use]
    pub const fn file_name(self) -> FileName {
        match self {
            Self::Content => FileName::Role(FileRole::Content),
            Self::Page(page) => FileName::Page(page),
            Self::Template => FileName::Role(FileRole::Template),
        }
    }

    /// the page whose ink the file is, if it is one
    pub(crate) const fn page(self) -> Option<PageId> {
        match self {
            Self::Page(page) => Some(page),
            Self::Content | Self::Template => None,
        }
    }
}

/// the error of an edit of document `id` that did not apply to the `.content` stored under
/// `hash`
pub(crate) fn refusal<T>(
    refused: Refused,
    id: ItemId,
    hash: impl FnOnce() -> FileHash,
) -> ContentError<T> {
    match refused {
        Refused::Document(DocumentEditError::PageNotFound(page)) => {
            ContentError::PageNotFound { id, page }
        }
        Refused::Malformed => ContentError::Copy(CopyError::Damaged(hash())),
        Refused::Document(DocumentEditError::PageList(error)) => ContentError::Edit(error),
    }
}

/// why a `.content` did not merge with the account's copy
#[derive(Debug, Clone, PartialEq, Eq)]
#[non_exhaustive]
pub enum ContentConflict {
    /// the `cPages` author tables cannot be combined
    Authors(AuthorError),
    /// the sides are different kinds of item
    Kinds,
    /// the merge is not a `.content` this crate reads
    Unreadable,
}

impl From<AnyContentMergeError> for ContentConflict {
    fn from(error: AnyContentMergeError) -> Self {
        match error {
            AnyContentMergeError::Kinds => Self::Kinds,
            AnyContentMergeError::Merge(ContentMergeError::Authors(error)) => Self::Authors(error),
            AnyContentMergeError::Merge(ContentMergeError::Unreadable(_)) => Self::Unreadable,
        }
    }
}

impl Display for ContentConflict {
    fn fmt(&self, formatter: &mut Formatter<'_>) -> fmt::Result {
        match self {
            Self::Authors(_) => formatter.write_str("the cPages author tables cannot be combined"),
            Self::Kinds => formatter.write_str("the two sides are different kinds of item"),
            Self::Unreadable => formatter.write_str("the merge is not a .content this crate reads"),
        }
    }
}

impl StdError for ContentConflict {
    fn source(&self) -> Option<&(dyn StdError + 'static)> {
        match self {
            Self::Authors(error) => Some(error),
            Self::Kinds | Self::Unreadable => None,
        }
    }
}

/// why a document file's local edits were not sent
#[derive(Debug, Clone, PartialEq, Eq)]
#[non_exhaustive]
pub enum ConflictReason {
    /// the page could not be merged with the account's copy
    Page(MergeError),
    /// the merged page does not resolve
    Unresolved(ResolveError),
    /// the `.content` could not be merged with the account's copy
    Content(ContentConflict),
    /// the account no longer has the document
    Purged,
    /// the document no longer lists the page
    PageDeleted,
    /// the local copy the edits build on could not be read
    Unreadable(CopyError),
    /// another device purged the document, and a file needed to put it back was not found
    Unrecoverable,
    /// the account's copy the edits merge with is not a page or `.content` this crate edits
    AccountUnreadable,
}

/// why the local copy a file's edits build on could not be read
#[derive(Debug, Clone, PartialEq, Eq)]
#[non_exhaustive]
pub enum CopyError {
    /// the page's file is not a version 6 page, the one kind that is edited
    NotEditable(ReadError),
    /// the store no longer holds the copy
    Unavailable(FileHash),
    /// the copy, or an edit saved against it, could not be read
    Damaged(FileHash),
}

impl Display for CopyError {
    fn fmt(&self, formatter: &mut Formatter<'_>) -> fmt::Result {
        match self {
            Self::NotEditable(_) => {
                formatter.write_str("the page is not a version 6 page, which is the kind edited")
            }
            Self::Unavailable(hash) => {
                write!(formatter, "the local copy {hash} is no longer in the store")
            }
            Self::Damaged(hash) => {
                write!(formatter, "the local copy {hash} could not be read back")
            }
        }
    }
}

impl StdError for CopyError {
    fn source(&self) -> Option<&(dyn StdError + 'static)> {
        match self {
            Self::NotEditable(error) => Some(error),
            Self::Unavailable(_) | Self::Damaged(_) => None,
        }
    }
}

/// the kind of a [`ConflictReason`]
#[cfg(feature = "bindings")]
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
#[non_exhaustive]
pub enum ConflictKind {
    /// as [`ConflictReason::Page`]
    Page,
    /// as [`ConflictReason::Unresolved`]
    Unresolved,
    /// as [`ConflictReason::Content`]
    Content,
    /// as [`ConflictReason::Purged`]
    Purged,
    /// as [`ConflictReason::PageDeleted`]
    PageDeleted,
    /// as [`ConflictReason::Unreadable`]
    Unreadable,
    /// as [`ConflictReason::Unrecoverable`]
    Unrecoverable,
    /// as [`ConflictReason::AccountUnreadable`]
    AccountUnreadable,
}

#[cfg(feature = "bindings")]
impl ConflictReason {
    /// the kind of reason
    #[must_use]
    pub const fn kind(&self) -> ConflictKind {
        match self {
            Self::Page(_) => ConflictKind::Page,
            Self::Unresolved(_) => ConflictKind::Unresolved,
            Self::Content(_) => ConflictKind::Content,
            Self::Purged => ConflictKind::Purged,
            Self::PageDeleted => ConflictKind::PageDeleted,
            Self::Unreadable(_) => ConflictKind::Unreadable,
            Self::Unrecoverable => ConflictKind::Unrecoverable,
            Self::AccountUnreadable => ConflictKind::AccountUnreadable,
        }
    }
}

impl Display for ConflictReason {
    fn fmt(&self, formatter: &mut Formatter<'_>) -> fmt::Result {
        match self {
            Self::Page(_) => formatter.write_str("the page does not merge"),
            Self::Unresolved(_) => formatter.write_str("the merged page does not resolve"),
            Self::Content(_) => formatter.write_str("the .content does not merge"),
            Self::Purged => formatter.write_str("the account no longer has the document"),
            Self::PageDeleted => formatter.write_str("the document no longer lists the page"),
            Self::Unreadable(_) => {
                formatter.write_str("the local copy the edits build on could not be read")
            }
            Self::Unrecoverable => {
                formatter.write_str("the document was deleted and could not be recovered")
            }
            Self::AccountUnreadable => {
                formatter.write_str("the account's copy is not a file this crate edits")
            }
        }
    }
}

impl StdError for ConflictReason {
    fn source(&self) -> Option<&(dyn StdError + 'static)> {
        match self {
            Self::Page(error) => Some(error),
            Self::Unresolved(error) => Some(error),
            Self::Content(error) => Some(error),
            Self::Unreadable(error) => Some(error),
            Self::Purged | Self::PageDeleted | Self::Unrecoverable | Self::AccountUnreadable => {
                None
            }
        }
    }
}

/// one page edit as the log holds it, the bytes of an [`EditOp`]
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct PageOp(pub(crate) Bytes);

impl Serialize for PageOp {
    fn serialize<S: serde::Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        serializer.serialize_str(&STANDARD_NO_PAD.encode(&self.0))
    }
}

impl<'de> Deserialize<'de> for PageOp {
    fn deserialize<D: serde::Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
        let text = String::deserialize(deserializer)?;
        STANDARD_NO_PAD
            .decode(text)
            .map(|bytes| Self(bytes.into()))
            .map_err(serde::de::Error::custom)
    }
}

/// one `.content` edit, where a tag added is stamped with the time of the edit
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub(crate) enum ContentOp {
    AddPage { page: PageId, at: PageSlot },
    DeletePage { page: PageId },
    MovePage { page: PageId, at: PageSlot },
    SetField(FieldValue),
    AddTag { name: String },
    RemoveTag { name: String },
    AddPageTag { page: PageId, name: String },
    RemovePageTag { page: PageId, name: String },
    SetPages { pages: Vec<PageId> },
    SetPageCount { count: u32, minted: Vec<PageId> },
    CopyPages { pages: Vec<PageCopy>, at: PageSlot },
}

/// a [`ContentField`] as an edit log holds it
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub(crate) enum FieldValue {
    // `None` is the page last visited
    Cover(Option<u32>),
    FontName(String),
    LineHeight(Option<u32>),
    Margins(u32),
    Orientation(Orientation),
    TextAlignment(TextAlignment),
    TextScale(Fraction),
    Zoom(ZoomValue),
    BackgroundFilter(BackgroundFilter),
}

/// a [`Zoom`] as an edit log holds it
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub(crate) enum ZoomValue {
    BestFit,
    FitToHeight,
    FitToWidth,
    Custom {
        scale: Fraction,
        center_x: Fraction,
        center_y: Fraction,
        page_width: Fraction,
        page_height: Fraction,
        orientation: Orientation,
    },
}

/// a fraction that json, which has no number that is not finite, holds as null when it is not
#[derive(Debug, Clone, Copy, PartialEq)]
pub(crate) struct Fraction(f64);

impl Serialize for Fraction {
    fn serialize<S: serde::Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        self.0.is_finite().then_some(self.0).serialize(serializer)
    }
}

impl<'de> Deserialize<'de> for Fraction {
    fn deserialize<D: serde::Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
        Ok(Self(
            Option::<f64>::deserialize(deserializer)?.unwrap_or(f64::NAN),
        ))
    }
}

impl From<&ContentField<'_>> for FieldValue {
    fn from(field: &ContentField<'_>) -> Self {
        match field {
            ContentField::Cover(CoverPage::Page(page)) => Self::Cover(Some(*page)),
            ContentField::Cover(CoverPage::LastVisited) => Self::Cover(None),
            ContentField::FontName(name) => Self::FontName((*name).to_owned()),
            ContentField::LineHeight(height) => Self::LineHeight(*height),
            ContentField::Margins(margins) => Self::Margins(*margins),
            ContentField::Orientation(orientation) => Self::Orientation(orientation.clone()),
            ContentField::TextAlignment(alignment) => Self::TextAlignment(alignment.clone()),
            ContentField::TextScale(scale) => Self::TextScale(Fraction(*scale)),
            ContentField::Zoom(zoom) => Self::Zoom(match zoom {
                Zoom::BestFit => ZoomValue::BestFit,
                Zoom::FitToHeight => ZoomValue::FitToHeight,
                Zoom::FitToWidth => ZoomValue::FitToWidth,
                Zoom::Custom(custom) => ZoomValue::Custom {
                    scale: Fraction(custom.scale),
                    center_x: Fraction(custom.center_x),
                    center_y: Fraction(custom.center_y),
                    page_width: Fraction(custom.page_width),
                    page_height: Fraction(custom.page_height),
                    orientation: custom.orientation.clone(),
                },
            }),
            ContentField::BackgroundFilter(filter) => Self::BackgroundFilter(filter.clone()),
        }
    }
}

impl FieldValue {
    /// the field this value sets
    fn field(&self) -> ContentField<'_> {
        match self {
            Self::Cover(page) => {
                ContentField::Cover(page.map_or(CoverPage::LastVisited, CoverPage::Page))
            }
            Self::FontName(name) => ContentField::FontName(name),
            Self::LineHeight(height) => ContentField::LineHeight(*height),
            Self::Margins(margins) => ContentField::Margins(*margins),
            Self::Orientation(orientation) => ContentField::Orientation(orientation.clone()),
            Self::TextAlignment(alignment) => ContentField::TextAlignment(alignment.clone()),
            Self::TextScale(scale) => ContentField::TextScale(scale.0),
            Self::Zoom(zoom) => ContentField::Zoom(match zoom {
                ZoomValue::BestFit => Zoom::BestFit,
                ZoomValue::FitToHeight => Zoom::FitToHeight,
                ZoomValue::FitToWidth => Zoom::FitToWidth,
                ZoomValue::Custom {
                    scale,
                    center_x,
                    center_y,
                    page_width,
                    page_height,
                    orientation,
                } => Zoom::Custom(CustomZoom {
                    scale: scale.0,
                    center_x: center_x.0,
                    center_y: center_y.0,
                    page_width: page_width.0,
                    page_height: page_height.0,
                    orientation: orientation.clone(),
                }),
            }),
            Self::BackgroundFilter(filter) => ContentField::BackgroundFilter(filter.clone()),
        }
    }
}

impl ContentOp {
    /// whether the edit is made only to a document, not to a folder
    pub(crate) const fn of_document(&self) -> bool {
        !matches!(self, Self::AddTag { .. } | Self::RemoveTag { .. })
    }

    /// the edit as made on a document's `pages` list, if it is a page edit
    pub(crate) fn legacy(&self) -> Option<LegacyOp> {
        match self {
            Self::AddPage { page, at } => Some(LegacyOp::Edit(PagesEdit::Add(*page, *at))),
            Self::DeletePage { page } => Some(LegacyOp::Edit(PagesEdit::Delete(*page))),
            Self::MovePage { page, at } => Some(LegacyOp::Edit(PagesEdit::Reorder(*page, *at))),
            Self::SetPages { pages } => Some(LegacyOp::Set(pages.clone())),
            Self::SetPageCount { count, minted } => Some(LegacyOp::Count {
                count: *count,
                minted: minted.clone(),
            }),
            Self::CopyPages { pages, at } => Some(LegacyOp::Copy {
                copies: pages.clone(),
                at: *at,
            }),
            Self::SetField(_)
            | Self::AddTag { .. }
            | Self::RemoveTag { .. }
            | Self::AddPageTag { .. }
            | Self::RemovePageTag { .. } => None,
        }
    }

    /// whether the edit would leave `content` as it is, which a tag edit, a move of a page after
    /// itself or a delete of a deleted page can
    pub(crate) fn changes_nothing(&self, content: &Content) -> bool {
        match self {
            Self::AddTag { name } => content
                .tags()
                .is_some_and(|tags| tags.names().any(|listed| listed == name)),
            Self::RemoveTag { name } => !content
                .tags()
                .is_some_and(|tags| tags.names().any(|listed| listed == name)),
            Self::AddPageTag { page, name } => page_tagged(content, *page, name),
            Self::RemovePageTag { page, name } => {
                live_page(content, *page) && !page_tagged(content, *page, name)
            }
            Self::MovePage { page, at } => {
                *at == PageSlot::After(*page) && live_page(content, *page)
            }
            Self::DeletePage { page } => content.as_document().is_some_and(|document| {
                match document.page_list() {
                    Some(page_list) => page_list
                        .pages
                        .iter()
                        .any(|listed| listed.id == *page && listed.deleted.is_some()),
                    // a page the `pages` list dropped is deleted already
                    None => document
                        .pages()
                        .and_then(Nullable::value)
                        .is_some_and(|pages| !pages.is_empty() && !pages.contains(page)),
                }
            }),
            Self::SetPages { .. } | Self::SetPageCount { .. } => {
                content.as_document().is_some_and(|document| {
                    let mut fields = document.fields().clone();
                    self.legacy()
                        .is_some_and(|op| op.apply(&mut fields).is_ok())
                        && fields == *document.fields()
                })
            }
            Self::CopyPages { pages, .. } => pages.is_empty(),
            Self::AddPage { .. } | Self::SetField(_) => false,
        }
    }
}

/// whether `content` is a document that lists `page` as not deleted
fn live_page(content: &Content, page: PageId) -> bool {
    content
        .as_document()
        .is_some_and(|document| document.page_order().any(|listed| listed == page))
}

/// whether `content` is a document whose page `page`, not deleted, has the tag `name`
fn page_tagged(content: &Content, page: PageId, name: &str) -> bool {
    live_page(content, page)
        && content
            .as_document()
            .and_then(DocumentContent::page_tags)
            .is_some_and(|tags| {
                tags.iter()
                    .any(|tag| tag.page_id == page && tag.name == name)
            })
}

/// one edit to an item's file
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub(crate) enum FileOp {
    Page(PageOp),
    Content(ContentOp),
    /// one field of a template's definition set
    Template(TemplateChange),
}

/// an edit and the time it was made
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub(crate) struct Logged {
    pub(crate) op: FileOp,
    pub(crate) stamp: Stamp,
}

/// a file's edits since its anchor, oldest first, shared so a copy of them is free
pub(crate) type Ops = imbl::Vector<Logged>;

/// a file, by its item
pub(crate) type FileKey = (ItemId, EditableFile);

/// one document file's local edits
#[derive(Debug, Clone, Serialize, Deserialize)]
pub(crate) struct FileEdits {
    /// the hash of the local copy the edits apply to
    pub(crate) anchor: FileHash,
    /// the hash of the account's copy the anchor has merged in, if any
    pub(crate) merged_with: Option<FileHash>,
    /// the time of the latest edit, in epoch milliseconds
    pub(crate) changed_at: u64,
    /// the edits since the anchor, oldest first
    #[serde(serialize_with = "save_ops", deserialize_with = "load_ops")]
    pub(crate) ops: Ops,
    /// the points at which the account may have been sent the edits, oldest first
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub(crate) sent: Vec<SentAt>,
    /// which list of the file's edits this is, a new number each time the edits start again
    /// from another anchor; not saved
    #[serde(skip)]
    pub(crate) list: u64,
}

/// a point in a file's edits that a sync may have sent the account
///
/// Whether a write landed is not always known, as when its answer is lost. A merge makes the
/// edits up to each point against the account's copy, which changes nothing if they landed,
/// and those after it against the local copy at the point, so one that undoes a sent edit
/// holds either way.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub(crate) struct SentAt {
    /// the hash of the local copy the point is counted from
    pub(crate) anchor: FileHash,
    /// the number of edits made to that copy by then
    pub(crate) ops: usize,
    /// the time of the latest edit by then, in epoch milliseconds
    pub(crate) changed_at: u64,
}

/// the points a file's edits keep; past it the oldest goes, and only an edit that undoes one
/// sent before it could then be taken for an old one
const SENT_KEPT: usize = 8;

impl FileEdits {
    /// these edits made into the anchor `anchor`, which has merged in the account's copy
    /// `with`, and none since
    pub(crate) fn merged(&self, anchor: FileHash, with: FileHash) -> Self {
        Self {
            anchor,
            merged_with: Some(with),
            changed_at: self.changed_at,
            ops: Ops::new(),
            sent: Vec::new(),
            list: 0,
        }
    }

    /// the edits up to `through` that follow the first `from`
    pub(crate) fn between(&self, from: usize, through: usize) -> Ops {
        self.ops.iter().take(through).skip(from).cloned().collect()
    }

    /// add a point the account may have been sent the edits at, if the last is another, and
    /// return whether it is
    pub(crate) fn sent_at(&mut self, point: SentAt) -> bool {
        let same = |last: &SentAt| (last.anchor, last.ops) == (point.anchor, point.ops);
        let new = !self.sent.last().is_some_and(same);
        if new {
            self.sent.push(point);
            let surplus = self.sent.len().saturating_sub(SENT_KEPT);
            self.sent.drain(..surplus);
        }
        new
    }

    /// the point after the first `ops` edits
    pub(crate) const fn point(&self, ops: usize) -> SentAt {
        SentAt {
            anchor: self.anchor,
            ops,
            changed_at: self.changed_at,
        }
    }

    /// a hash of the copy these edits make, by its anchor and the edits, which names them where
    /// others start from the same anchor, as a page's and those of a writer's copy of it can
    #[expect(clippy::expect_used, reason = "serializing plain data cannot fail")]
    pub(crate) fn name(&self) -> FileHash {
        let ops: Vec<&Logged> = self.ops.iter().collect();
        let bytes =
            serde_json::to_vec(&(&self.anchor, ops)).expect("edits are plain data and serialize");
        FileHash::of(&bytes)
    }

    /// the hash of each blob the edits need
    pub(crate) fn blobs(&self) -> impl Iterator<Item = FileHash> {
        std::iter::once(self.anchor)
            .chain(self.merged_with)
            .chain(self.sent.iter().map(|point| point.anchor))
    }
}

// `list` is left out, as it says which list this is and not what it holds
impl PartialEq for FileEdits {
    fn eq(&self, other: &Self) -> bool {
        self.anchor == other.anchor
            && self.merged_with == other.merged_with
            && self.changed_at == other.changed_at
            && self.sent == other.sent
            && (self.ops.ptr_eq(&other.ops) || self.ops == other.ops)
    }
}

/// save [`Ops`] as a sequence
fn save_ops<S: serde::Serializer>(ops: &Ops, serializer: S) -> Result<S::Ok, S::Error> {
    serializer.collect_seq(ops)
}

/// load [`Ops`] saved as a sequence
fn load_ops<'de, D: serde::Deserializer<'de>>(deserializer: D) -> Result<Ops, D::Error> {
    Vec::<Logged>::deserialize(deserializer).map(Ops::from)
}

/// a document file's edits that were not sent and are kept
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub(crate) struct Kept {
    pub(crate) id: ItemId,
    #[serde(with = "saved")]
    pub(crate) file: EditableFile,
    #[serde(with = "saved")]
    pub(crate) reason: ConflictReason,
    pub(crate) edits: FileEdits,
}

impl Kept {
    /// the conflict that stands for these edits and no others
    pub(crate) fn conflict(&self) -> super::FileConflict {
        super::FileConflict {
            id: self.id,
            file: self.file,
            reason: self.reason.clone(),
            hash: self.edits.name(),
        }
    }
}

/// one document file's local edits, as a snapshot or log entry lists them
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub(crate) struct Pending {
    pub(crate) id: ItemId,
    #[serde(with = "saved")]
    pub(crate) file: EditableFile,
    pub(crate) edits: FileEdits,
}

/// the bytes of a `.content` as the store holds it
pub(crate) fn content_bytes(content: &Content) -> Vec<u8> {
    content.to_bytes()
}

/// the hash a `.content` is stored under
pub(crate) fn content_hash(content: &Content) -> FileHash {
    FileHash::of(&content_bytes(content))
}

pub(crate) fn read_content(bytes: &[u8], hash: FileHash) -> Result<Content, CopyError> {
    Content::from_file(bytes).map_err(|_| CopyError::Damaged(hash))
}

/// apply one `.content` edit as the install `uuid`, made at `millis`
pub(crate) fn apply_content(
    content: &mut Content,
    uuid: &str,
    op: &ContentOp,
    millis: u64,
) -> Result<(), Refused> {
    match op {
        ContentOp::AddPage { page, at } => edit_pages(content, uuid, PagesEdit::Add(*page, *at)),
        ContentOp::DeletePage { page } => edit_pages(content, uuid, PagesEdit::Delete(*page)),
        ContentOp::MovePage { page, at } => {
            edit_pages(content, uuid, PagesEdit::Reorder(*page, *at))
        }
        ContentOp::SetField(value) => match content {
            Content::Document(document) => {
                value.field().apply(document.fields_mut());
                Ok(())
            }
            _ => Err(Refused::Malformed),
        },
        ContentOp::AddTag { name } => {
            add_tag(item_tags(content)?, name, millis);
            Ok(())
        }
        ContentOp::RemoveTag { name } => {
            remove_tag(item_tags(content)?, name);
            Ok(())
        }
        ContentOp::AddPageTag { page, name } => {
            add_page_tag(page_tags(content, *page)?, *page, name, millis);
            Ok(())
        }
        ContentOp::SetPages { .. } | ContentOp::SetPageCount { .. } => {
            match (content, op.legacy()) {
                (Content::Document(document), Some(op)) => {
                    op.apply(document.fields_mut()).map_err(Refused::Document)
                }
                _ => Err(Refused::Malformed),
            }
        }
        ContentOp::RemovePageTag { page, name } => {
            remove_page_tag(page_tags(content, *page)?, *page, name);
            Ok(())
        }
        ContentOp::CopyPages { pages, at } => match content {
            Content::Document(document) => {
                let fields = document.fields_mut();
                // an id the library minted already listed is a damaged copy
                let listed = listed_ids(fields);
                if pages.iter().any(|copy| listed.contains(&copy.page)) {
                    return Err(Refused::Malformed);
                }
                copy_document_pages(fields, uuid, pages, *at).map_err(Refused::Document)?;
                copy_page_tags(&mut fields.page_tags, pages, millis);
                Ok(())
            }
            _ => Err(Refused::Malformed),
        },
    }
}

/// the tags of a document or folder
fn item_tags(content: &mut Content) -> Result<&mut Option<Tags>, Refused> {
    match content {
        Content::Document(document) => Ok(&mut document.fields_mut().tags),
        Content::Folder(folder) => Ok(&mut folder.fields_mut().tags),
        _ => Err(Refused::Malformed),
    }
}

/// the page tags of a document that lists `page` as not deleted
fn page_tags(content: &mut Content, page: PageId) -> Result<&mut Option<Vec<PageTag>>, Refused> {
    if !live_page(content, page) {
        return Err(Refused::Document(DocumentEditError::PageNotFound(page)));
    }
    match content {
        Content::Document(document) => Ok(&mut document.fields_mut().page_tags),
        _ => Err(Refused::Malformed),
    }
}

/// read a page an edit can build on
pub(crate) fn read_page(bytes: &[u8], hash: FileHash) -> Result<Page, CopyError> {
    let unreadable = |_| match BlocksPage::read(bytes) {
        Err(error) => CopyError::NotEditable(error),
        Ok(_) => CopyError::Damaged(hash),
    };
    let page = Page::read(bytes).map_err(unreadable)?;
    if page.legacy().is_some() {
        Err(CopyError::NotEditable(ReadError::NotVersion6))
    } else {
        Ok(page)
    }
}

/// the page made by replaying edits on an anchor, whose ops add each install that made them
pub(crate) fn replay_page(anchor: &[u8], hash: FileHash, ops: &Ops) -> Result<Page, CopyError> {
    let mut page = read_page(anchor, hash)?;
    page.replay(
        ops.iter().map(|logged| match &logged.op {
            FileOp::Page(PageOp(bytes)) => {
                EditOp::from_bytes(bytes).ok_or(CopyError::Damaged(hash))
            }
            FileOp::Content(_) | FileOp::Template(_) => Err(CopyError::Damaged(hash)),
        }),
        |_| CopyError::Damaged(hash),
    )?;
    Ok(page)
}

/// the `.content` made by replaying edits on an anchor
pub(crate) fn replay_content(
    anchor: &[u8],
    hash: FileHash,
    uuid: &str,
    ops: &Ops,
) -> Result<Content, CopyError> {
    let mut content = read_content(anchor, hash)?;
    for logged in ops {
        match &logged.op {
            FileOp::Content(op) => {
                apply_content(&mut content, uuid, op, logged.stamp.millis)
                    .map_err(|_| CopyError::Damaged(hash))?;
            }
            FileOp::Page(_) | FileOp::Template(_) => return Err(CopyError::Damaged(hash)),
        }
    }
    Ok(content)
}

/// read a template's definition an edit can build on
pub(crate) fn read_template(bytes: &[u8], hash: FileHash) -> Result<Template, CopyError> {
    Template::parse(bytes, 0).map_err(|_| CopyError::Damaged(hash))
}

/// the template definition made by replaying edits on an anchor
pub(crate) fn replay_template(
    anchor: &[u8],
    hash: FileHash,
    ops: &Ops,
) -> Result<Template, CopyError> {
    let mut template = read_template(anchor, hash)?;
    for logged in ops {
        match &logged.op {
            FileOp::Template(change) => template.apply_change(change),
            FileOp::Page(_) | FileOp::Content(_) => return Err(CopyError::Damaged(hash)),
        }
    }
    Ok(template)
}
