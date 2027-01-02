//! what each kind of file a [`ClientFile`](super::ClientFile) holds does to be pushed, pulled
//! and merged

use crate::entities::{DocumentKind, FileHash, ItemFile, ItemId, ItemRef, PageId};
use crate::error::{FileMergeError, ValidationError, ValidationErrorKind};
use crate::files::PageIdSeed;
use crate::files::page::{MergeError, MergeSide, Page, PageVersion};
use crate::files::{
    AnyContentMergeError, Content, ContentMergeError, DocumentContent, FileName, FileRole,
    FolderContent, Metadata, MetadataFields, Overwritten, PageData, PageHighlights, PageMetadata,
    Template, TemplateContent,
};
use crate::kind::Kind;
use crate::kind::sealed::ContentOf as _;
use crate::raw::{StagedBlob, staged_file, staged_text};
use bytes::Bytes;
use std::collections::HashSet;

/// what seals [`HeldFile`](super::HeldFile): what each kind of file a client reads to push
/// back does
#[expect(
    unnameable_types,
    reason = "sealed: only this crate implements the trait"
)]
pub trait Held: Sized + Clone + Send + Sync + 'static {
    /// what is kept beside the file of where it was read from
    type Read: Clone + Send + Sync + 'static;
    /// what a held file keeps that a copy of it to merge onto does not
    type Hold: Send + Sync;

    /// the name of the file in its item
    fn file_name(read: &Self::Read) -> FileName;

    /// the page the file is of, for a file a document keeps per page
    fn page(_read: &Self::Read) -> Option<PageId> {
        None
    }

    /// the hash of the bytes it was read from, or `None` for a file the item did not have
    fn held_hash(&self, read: &Self::Read) -> Option<FileHash>;

    /// what a write of the item `id` takes from it
    fn stage(&self, read: &Self::Read, id: ItemId, install: &str) -> Staging;

    /// whether it may have edits to write, which [`stage`](Self::stage) settles
    fn edited(&self, read: &Self::Read) -> bool;

    /// the pages a document's `.content` lists, with its edits made
    fn listed_pages(&self) -> Option<HashSet<PageId>> {
        None
    }

    /// this file's edits put on `newer`, as the file's own `merge` does, taking `newer` as
    /// the copy read
    fn merge_held(
        &mut self,
        read: &mut Self::Read,
        newer: &Self,
    ) -> <Self as super::HeldFile>::Merged
    where
        Self: super::HeldFile;

    /// the file of `item`, read as `read`, as [`into_inner`](super::ClientFile::into_inner)
    /// gives it back
    fn into_inner<K: Kind>(
        item: ItemRef<K>,
        read: Self::Read,
        file: Self,
    ) -> <Self as super::HeldFile>::Inner<K>
    where
        Self: super::HeldFile;

    /// this file's edits put on the account's copy `newer` of the item `id`, taken as read
    ///
    /// # Errors
    /// [`Failure`] if `newer` cannot be read or merged onto.
    fn merge_newer(
        &mut self,
        read: &mut Self::Read,
        id: ItemId,
        newer: Newer<'_>,
    ) -> Result<(), Failure>;

    /// take what a write of the file's item wrote as read
    fn written(&mut self, read: &mut Self::Read, written: &Written<'_>);

    /// take the file as read if its bytes are those read, after a push that succeeded
    fn settled(&mut self, _read: &mut Self::Read) {}

    /// the file and where it was read from, as a push of many files takes it
    fn tracked_mut(tracked: &mut Tracked<Self>) -> TrackedMut<'_>;
}

/// a file that reads and edits through its setters, which a held file hands out as `&mut`
#[expect(
    unnameable_types,
    reason = "sealed: only this crate implements the trait"
)]
pub trait Editable {}

/// what a write takes from a file
#[expect(unnameable_types, reason = "part of a sealed trait")]
#[derive(Debug)]
pub enum Staging {
    /// nothing: the file has no edits
    Unchanged,
    /// the `.metadata`'s edit
    Metadata(MetadataEdit),
    /// the file's bytes, and whether they name the item, as a template's definition does
    File(StagedBlob, bool),
}

/// a `.metadata`'s fields with its edits, and whether an edit set its date
#[expect(unnameable_types, reason = "part of a sealed trait")]
#[derive(Debug)]
pub struct MetadataEdit {
    pub(crate) fields: MetadataFields,
    pub(crate) dated: bool,
}

/// the account's copy of a file, and what reading it takes
#[expect(unnameable_types, reason = "part of a sealed trait")]
#[derive(Debug)]
pub struct Newer<'newer> {
    /// the file as the item lists it and its bytes, or `None` if it has none
    pub(crate) file: Option<(&'newer ItemFile, &'newer Bytes)>,
    /// the item's `.metadata`
    pub(crate) metadata: &'newer Metadata,
    /// random bytes for a `.content`'s new page ids
    pub(crate) seed: PageIdSeed,
    /// the kind of document the item's body says it is
    pub(crate) body_kind: DocumentKind,
}

/// what a write of a file's item wrote
#[expect(unnameable_types, reason = "part of a sealed trait")]
#[derive(Debug, Clone, Copy)]
pub struct Written<'written> {
    /// the item's new reference
    pub(crate) item: ItemRef,
    /// its `.metadata` as written, and the hash of its bytes
    pub(crate) metadata: (&'written MetadataFields, FileHash),
    /// the install a `.content`'s page edits were signed as
    pub(crate) install: &'written str,
    /// the hash of the file's own bytes, if it was written
    pub(crate) file: Option<FileHash>,
}

/// why a file could not be merged onto the account's copy
#[expect(unnameable_types, reason = "part of a sealed trait")]
#[derive(Debug)]
pub enum Failure {
    /// the account's copy is not a file of its kind
    Validation(ValidationError),
    /// the merge failed
    Merge(FileMergeError),
}

impl From<ValidationError> for Failure {
    fn from(error: ValidationError) -> Self {
        Self::Validation(error)
    }
}

impl From<ValidationErrorKind> for Failure {
    fn from(kind: ValidationErrorKind) -> Self {
        Self::Validation(kind.into())
    }
}

/// a held file, the item's reference, and where the file was read from
#[expect(unnameable_types, reason = "part of a sealed trait")]
#[derive(Debug, Clone)]
pub struct Tracked<F: Held> {
    pub(crate) item: ItemRef,
    pub(crate) file: F,
    pub(crate) read: F::Read,
    /// the pages copied into a document's `.content` since its last push that have a `.rm`
    /// file, which a push of it writes too
    pub(crate) copied: Vec<PageId>,
}

impl<F: Held> Tracked<F> {
    /// the name of the file in its item
    fn name(&self) -> FileName {
        F::file_name(&self.read)
    }

    /// the page the file is of, for a file a document keeps per page
    fn page(&self) -> Option<PageId> {
        F::page(&self.read)
    }

    /// the hash of the bytes it was read from
    fn read_hash(&self) -> Option<FileHash> {
        self.file.held_hash(&self.read)
    }

    /// what a write takes from it
    fn stage(&self, install: &str) -> Staging {
        self.file.stage(&self.read, self.item.id(), install)
    }

    /// whether it may have edits to write
    fn edited(&self) -> bool {
        self.file.edited(&self.read)
    }

    /// the pages a document's `.content` lists, with its edits made
    fn listed_pages(&self) -> Option<HashSet<PageId>> {
        self.file.listed_pages()
    }

    /// its edits put on `newer`, the account's copy at `current`, taken as read
    fn merge_newer(&mut self, current: ItemRef, newer: Newer<'_>) -> Result<(), Failure> {
        self.file.merge_newer(&mut self.read, current.id(), newer)?;
        self.item = current;
        Ok(())
    }

    /// take what a write of its item wrote as read
    fn written(&mut self, written: &Written<'_>) {
        self.file.written(&mut self.read, written);
        self.item = written.item;
        if written.file.is_some() {
            self.copied.clear();
        }
    }
}

/// the [`Tracked`] file of each kind, borrowed, borrowed to change, and owned as a copy to
/// merge onto, each a variant `$variant` holding a file of type `$file`
macro_rules! tracked_kinds {
    ($($variant:ident($file:ty),)*) => {
        /// a [`Tracked`] file of any kind
        #[derive(Debug, Clone, Copy)]
        pub(crate) enum TrackedRef<'tracked> {
            $(
                /// a file of this type
                $variant(&'tracked Tracked<$file>),
            )*
        }

        /// a [`Tracked`] file of any kind, to change
        #[expect(unnameable_types, reason = "part of a sealed trait")]
        #[derive(Debug)]
        pub enum TrackedMut<'tracked> {
            $(
                /// a file of this type
                $variant(&'tracked mut Tracked<$file>),
            )*
        }

        /// a copy of a [`Tracked`] file of any kind, to merge onto
        #[derive(Debug)]
        pub(crate) enum Draft {
            $(
                /// a file of this type
                $variant(Tracked<$file>),
            )*
        }

        impl<'tracked> TrackedRef<'tracked> {
            /// the pages copied into a document's `.content` since its last push that have a
            /// `.rm` file
            pub(crate) fn copied(self) -> &'tracked [PageId] {
                match self {
                    $(Self::$variant(tracked) => &tracked.copied,)*
                }
            }

            /// the item's reference, as of the read or the last push
            pub(crate) const fn item(self) -> ItemRef {
                match self {
                    $(Self::$variant(tracked) => tracked.item,)*
                }
            }

            /// the name of the file in its item
            pub(crate) fn name(self) -> FileName {
                match self {
                    $(Self::$variant(tracked) => tracked.name(),)*
                }
            }

            /// the page the file is of, for a file a document keeps per page
            pub(crate) fn page(self) -> Option<PageId> {
                match self {
                    $(Self::$variant(tracked) => tracked.page(),)*
                }
            }

            /// the hash of the bytes it was read from
            pub(crate) fn read_hash(self) -> Option<FileHash> {
                match self {
                    $(Self::$variant(tracked) => tracked.read_hash(),)*
                }
            }

            /// what a write takes from it
            pub(crate) fn stage(self, install: &str) -> Staging {
                match self {
                    $(Self::$variant(tracked) => tracked.stage(install),)*
                }
            }

            /// whether it may have edits to write
            pub(crate) fn edited(self) -> bool {
                match self {
                    $(Self::$variant(tracked) => tracked.edited(),)*
                }
            }

            /// the pages a document's `.content` lists, with its edits made
            pub(crate) fn listed_pages(self) -> Option<HashSet<PageId>> {
                match self {
                    $(Self::$variant(tracked) => tracked.listed_pages(),)*
                }
            }

            /// a copy to merge onto
            pub(crate) fn draft(self) -> Draft {
                match self {
                    $(Self::$variant(tracked) => Draft::$variant(tracked.clone()),)*
                }
            }
        }

        impl TrackedMut<'_> {
            /// the file, to read
            pub(crate) const fn shown(&self) -> TrackedRef<'_> {
                match self {
                    $(Self::$variant(tracked) => TrackedRef::$variant(tracked),)*
                }
            }

            /// hold `current` as the item's reference, the file unchanged at it
            pub(crate) const fn moved_to(&mut self, current: ItemRef) {
                match self {
                    $(Self::$variant(tracked) => tracked.item = current,)*
                }
            }

            /// take what a write of its item wrote as read
            pub(crate) fn written(&mut self, written: &Written<'_>) {
                match self {
                    $(Self::$variant(tracked) => tracked.written(written),)*
                }
            }

            /// take the file as read after a push that succeeded, if its bytes are those read
            pub(crate) fn settled(&mut self) {
                match self {
                    $(Self::$variant(tracked) => tracked.file.settled(&mut tracked.read),)*
                }
            }

            /// take `draft`, a copy of this file, in its place
            pub(crate) fn take(&mut self, draft: Draft) {
                match (self, draft) {
                    $((Self::$variant(tracked), Draft::$variant(draft)) => **tracked = draft,)*
                    _ => {}
                }
            }
        }

        impl Draft {
            /// the copy, to read
            pub(crate) const fn shown(&self) -> TrackedRef<'_> {
                match self {
                    $(Self::$variant(tracked) => TrackedRef::$variant(tracked),)*
                }
            }

            /// its edits put on `newer`, the account's copy at `current`, taken as read
            pub(crate) fn merge_newer(
                &mut self,
                current: ItemRef,
                newer: Newer<'_>,
            ) -> Result<(), Failure> {
                match self {
                    $(Self::$variant(tracked) => tracked.merge_newer(current, newer),)*
                }
            }
        }
    };
}

tracked_kinds! {
    Metadata(Metadata),
    Content(Content),
    DocumentContent(DocumentContent),
    FolderContent(FolderContent),
    TemplateContent(TemplateContent),
    Template(Template),
    Page(Page),
    PageData(PageData),
    PageMetadata(PageMetadata),
    Highlights(PageHighlights),
}

/// the bytes of `newer`'s file as text, or `None` if the item has none
fn newer_text<'newer>(newer: &Newer<'newer>) -> Result<Option<&'newer [u8]>, Failure> {
    match newer.file {
        Some((file, bytes)) => {
            crate::client::text_of(file, bytes)?;
            Ok(Some(&bytes[..]))
        }
        None => Ok(None),
    }
}

impl Held for Metadata {
    type Read = ();
    type Hold = ();

    fn file_name((): &()) -> FileName {
        FileRole::Metadata.into()
    }

    fn held_hash(&self, (): &()) -> Option<FileHash> {
        Self::read_hash(self)
    }

    fn edited(&self, (): &()) -> bool {
        self.has_edits()
    }

    fn stage(&self, (): &(), _id: ItemId, _install: &str) -> Staging {
        if self.has_edits() {
            Staging::Metadata(MetadataEdit {
                fields: self.fields().clone(),
                dated: self.dated_by_edit(),
            })
        } else {
            Staging::Unchanged
        }
    }

    fn merge_held(&mut self, _read: &mut Self::Read, newer: &Self) -> Overwritten {
        self.merge(newer)
    }

    fn into_inner<K: Kind>(item: ItemRef<K>, (): (), file: Self) -> (ItemRef<K>, Self) {
        (item, file)
    }

    fn merge_newer(&mut self, (): &mut (), _id: ItemId, newer: Newer<'_>) -> Result<(), Failure> {
        self.merge(newer.metadata);
        Ok(())
    }

    fn written(&mut self, (): &mut (), written: &Written<'_>) {
        let (fields, hash) = written.metadata;
        self.moved_on(fields.clone(), hash);
    }

    fn tracked_mut(tracked: &mut Tracked<Self>) -> TrackedMut<'_> {
        TrackedMut::Metadata(tracked)
    }
}

impl super::HeldFile for Metadata {
    type Merged = Overwritten;
    type Inner<K: Kind> = (ItemRef<K>, Self);
}

impl Editable for Metadata {}

impl Held for Template {
    type Read = ();
    type Hold = ();

    fn file_name((): &()) -> FileName {
        FileRole::Template.into()
    }

    fn held_hash(&self, (): &()) -> Option<FileHash> {
        Self::read_hash(self)
    }

    fn edited(&self, (): &()) -> bool {
        self.has_edits()
    }

    fn stage(&self, (): &(), id: ItemId, _install: &str) -> Staging {
        if self.has_edits() {
            let blob = staged_text(id, FileRole::Template.into(), self.put_bytes());
            Staging::File(blob, self.renames())
        } else {
            Staging::Unchanged
        }
    }

    fn merge_held(&mut self, _read: &mut Self::Read, newer: &Self) -> Overwritten {
        self.merge(newer)
    }

    fn into_inner<K: Kind>(item: ItemRef<K>, (): (), file: Self) -> (ItemRef<K>, Self) {
        (item, file)
    }

    fn merge_newer(&mut self, (): &mut (), id: ItemId, newer: Newer<'_>) -> Result<(), Failure> {
        let bytes = newer_text(&newer)?.ok_or(ValidationErrorKind::MissingFile {
            id,
            file: FileRole::Template,
        })?;
        let mut template = Self::parse(bytes, newer.metadata.last_modified())?;
        template.named_as_read(newer.metadata.name());
        let template = template;
        self.merge(&template);
        Ok(())
    }

    fn written(&mut self, (): &mut (), written: &Written<'_>) {
        let (fields, _) = written.metadata;
        // the item's name, which a rename elsewhere since the read may have changed
        self.named_as_read(&fields.name);
        if let Some(hash) = written.file {
            self.put_done(fields.last_modified, hash);
        }
    }

    fn tracked_mut(tracked: &mut Tracked<Self>) -> TrackedMut<'_> {
        TrackedMut::Template(tracked)
    }
}

impl super::HeldFile for Template {
    type Merged = Overwritten;
    type Inner<K: Kind> = (ItemRef<K>, Self);
}

impl Editable for Template {}

/// the [`Held`] file of the `.content` type `$content`, a variant `$variant` of
/// [`TrackedMut`], whose merge fails with `$error`, listing its pages with `$pages`
macro_rules! held_content {
    ($content:ident, $error:ty, $pages:expr) => {
        impl Held for $content {
            type Read = ();
            type Hold = ();

            fn file_name((): &()) -> FileName {
                FileRole::Content.into()
            }

            fn held_hash(&self, (): &()) -> Option<FileHash> {
                self.hash_as_read()
            }

            fn edited(&self, (): &()) -> bool {
                crate::kind::sealed::ContentOf::edited(self)
            }

            fn stage(&self, (): &(), id: ItemId, install: &str) -> Staging {
                if crate::kind::sealed::ContentOf::edited(self) {
                    let bytes = self.bytes_to_put(install);
                    Staging::File(staged_text(id, FileRole::Content.into(), bytes), false)
                } else {
                    Staging::Unchanged
                }
            }

            fn listed_pages(&self) -> Option<HashSet<PageId>> {
                let pages: fn(&Self) -> Option<HashSet<PageId>> = $pages;
                pages(self)
            }

            fn merge_held(&mut self, (): &mut (), newer: &Self) -> Result<Overwritten, $error> {
                self.merge(newer)
            }

            fn into_inner<K: Kind>(item: ItemRef<K>, (): (), file: Self) -> (ItemRef<K>, Self) {
                (item, file)
            }

            fn merge_newer(
                &mut self,
                (): &mut (),
                id: ItemId,
                newer: Newer<'_>,
            ) -> Result<(), Failure> {
                let read_at = newer.metadata.last_modified();
                let kind = newer.metadata.kind();
                let content = match newer_text(&newer)? {
                    Some(bytes) => {
                        Self::parse_for(bytes, kind, newer.body_kind, read_at, newer.seed)?
                    }
                    None => {
                        Self::absent(kind, read_at).ok_or(ValidationErrorKind::MissingFile {
                            id,
                            file: FileRole::Content,
                        })?
                    }
                };
                let content = content;
                self.merge(&content)
                    .map_err(|error| Failure::Merge(FileMergeError::Content(one_kind(error))))?;
                Ok(())
            }

            fn written(&mut self, (): &mut (), written: &Written<'_>) {
                if let Some(hash) = written.file {
                    self.written_as_put(written.install, written.metadata.0.last_modified, hash);
                }
            }

            fn tracked_mut(tracked: &mut Tracked<Self>) -> TrackedMut<'_> {
                TrackedMut::$content(tracked)
            }
        }

        impl super::HeldFile for $content {
            type Merged = Result<Overwritten, $error>;
            type Inner<K: Kind> = (ItemRef<K>, Self);
        }

        impl Editable for $content {}
    };
}

/// a `.content` merge's error as one of a merge of one kind
trait OneKind {
    /// the error as one of a merge of one kind
    fn one_kind(self) -> ContentMergeError;
}

impl OneKind for ContentMergeError {
    fn one_kind(self) -> ContentMergeError {
        self
    }
}

impl OneKind for AnyContentMergeError {
    fn one_kind(self) -> ContentMergeError {
        match self {
            Self::Merge(error) => error,
            _ => ContentMergeError::kind_changed(),
        }
    }
}

/// `error` as one of a merge of one kind
fn one_kind(error: impl OneKind) -> ContentMergeError {
    error.one_kind()
}

held_content!(DocumentContent, ContentMergeError, |content| Some(
    content.page_order().collect()
));
held_content!(FolderContent, ContentMergeError, |_| None);
held_content!(TemplateContent, ContentMergeError, |_| None);
held_content!(Content, AnyContentMergeError, |content| content
    .as_document()
    .map(|document| document.page_order().collect()));

/// where a page's `.rm` was read from
#[expect(unnameable_types, reason = "part of a sealed trait")]
#[derive(Debug, Clone, Copy)]
pub struct PageRead {
    /// the page
    pub(crate) id: PageId,
    /// the hash of the bytes it was read from, or `None` for a page with none
    pub(crate) hash: Option<FileHash>,
    /// the page's version when it was read or last written
    pub(crate) version: PageVersion,
}

impl Held for Page {
    type Read = PageRead;
    type Hold = crate::client::page::PageClaim;

    fn file_name(read: &PageRead) -> FileName {
        FileName::Page(read.id)
    }

    fn page(read: &PageRead) -> Option<PageId> {
        Some(read.id)
    }

    fn held_hash(&self, read: &PageRead) -> Option<FileHash> {
        read.hash
    }

    fn edited(&self, read: &PageRead) -> bool {
        read.hash.is_none() || self.version() != read.version
    }

    fn stage(&self, read: &PageRead, id: ItemId, _install: &str) -> Staging {
        if Held::edited(self, read) {
            let bytes = self.written_bytes();
            let hash = FileHash::of(&bytes);
            if Some(hash) == read.hash {
                Staging::Unchanged
            } else {
                Staging::File(staged_file(id, FileName::Page(read.id), hash, bytes), false)
            }
        } else {
            Staging::Unchanged
        }
    }

    fn merge_held(&mut self, read: &mut PageRead, newer: &Self) -> Result<(), MergeError> {
        let unedited = !Held::edited(self, read);
        self.merge(newer)?;
        // what the account would list for `newer`, which holds no hash of its own
        read.hash = Some(FileHash::of(&newer.written_bytes()));
        if unedited {
            read.version = self.version();
        }
        Ok(())
    }

    fn into_inner<K: Kind>(
        item: ItemRef<K>,
        read: PageRead,
        file: Self,
    ) -> (ItemRef<K>, PageId, Self) {
        (item, read.id, file)
    }

    fn merge_newer(
        &mut self,
        read: &mut PageRead,
        id: ItemId,
        newer: Newer<'_>,
    ) -> Result<(), Failure> {
        if let Some((file, bytes)) = newer.file {
            let unedited = !Held::edited(self, read);
            self.merge_account_bytes(bytes.clone()).map_err(|error| {
                match (&error, Self::read(bytes)) {
                    (MergeError::Unreadable { side, .. }, Err(unread))
                        if *side == MergeSide::Theirs =>
                    {
                        Failure::Validation(
                            ValidationErrorKind::Page {
                                id,
                                page: read.id,
                                error: unread,
                            }
                            .into(),
                        )
                    }
                    _ => Failure::Merge(FileMergeError::Page(error)),
                }
            })?;
            read.hash = Some(file.hash);
            if unedited {
                read.version = self.version();
            }
        } else {
            read.hash = None;
        }
        Ok(())
    }

    fn written(&mut self, read: &mut PageRead, written: &Written<'_>) {
        if let Some(hash) = written.file {
            read.hash = Some(hash);
            read.version = self.version();
        }
    }

    fn settled(&mut self, read: &mut PageRead) {
        if Held::edited(self, read) && read.hash == Some(FileHash::of(&self.written_bytes())) {
            read.version = self.version();
        }
    }

    fn tracked_mut(tracked: &mut Tracked<Self>) -> TrackedMut<'_> {
        TrackedMut::Page(tracked)
    }
}

impl super::HeldFile for Page {
    type Merged = Result<(), MergeError>;
    type Inner<K: Kind> = (ItemRef<K>, PageId, Self);
}

/// a file a document keeps beside its pages, read as of its `.metadata`'s date
pub(crate) trait Sidecar: Sized {
    /// the file read from `bytes`, the bytes of the file `file`, made at `read_at`
    fn read_file(file: &ItemFile, bytes: &[u8], read_at: u64) -> Result<Self, ValidationError>;
    /// the file an item without one reads as, made at `read_at`
    fn missing(read_at: u64) -> Self;
    /// take the file with its edits as written at `written_at`, as bytes with the hash
    /// `hash`, with no edits
    fn mark_written(&mut self, written_at: u64, hash: FileHash);
}

impl Sidecar for PageData {
    fn mark_written(&mut self, written_at: u64, hash: FileHash) {
        Self::written_as(self, written_at, hash);
    }

    fn read_file(file: &ItemFile, bytes: &[u8], read_at: u64) -> Result<Self, ValidationError> {
        let text = crate::client::text_of(file, bytes)?;
        Ok(Self::read_text(text, read_at))
    }

    fn missing(read_at: u64) -> Self {
        Self::absent(read_at)
    }
}

impl Sidecar for PageMetadata {
    fn mark_written(&mut self, written_at: u64, hash: FileHash) {
        Self::written_as(self, written_at, hash);
    }

    fn read_file(file: &ItemFile, bytes: &[u8], read_at: u64) -> Result<Self, ValidationError> {
        crate::client::text_of(file, bytes)?;
        Self::parse_as_of(bytes, read_at)
    }

    fn missing(read_at: u64) -> Self {
        Self::absent(read_at)
    }
}

impl Sidecar for PageHighlights {
    fn mark_written(&mut self, written_at: u64, hash: FileHash) {
        Self::written_as(self, written_at, hash);
    }

    fn read_file(file: &ItemFile, bytes: &[u8], read_at: u64) -> Result<Self, ValidationError> {
        crate::client::text_of(file, bytes)?;
        Self::parse_as_of(bytes, read_at)
    }

    fn missing(read_at: u64) -> Self {
        Self::absent(read_at)
    }
}

/// the [`Held`] file of `$file`, a [`Sidecar`] the variant `$variant` of [`TrackedMut`] holds,
/// read with `$read`, named by `$name`, the page it is of given by `$page`, given back by
/// `into_inner` as `$inner`, made by `$parts`
macro_rules! held_sidecar {
    ($file:ty, $variant:ident, $read:ty, $name:expr, $page:expr, $inner:ty, $parts:expr) => {
        impl Held for $file {
            type Read = $read;
            type Hold = ();

            fn file_name(read: &$read) -> FileName {
                let name: fn(&$read) -> FileName = $name;
                name(read)
            }

            fn page(read: &$read) -> Option<PageId> {
                let page: fn(&$read) -> Option<PageId> = $page;
                page(read)
            }

            fn held_hash(&self, _read: &$read) -> Option<FileHash> {
                self.read_hash()
            }

            fn edited(&self, _read: &$read) -> bool {
                self.has_edits()
            }

            fn stage(&self, read: &$read, id: ItemId, _install: &str) -> Staging {
                if self.has_edits() {
                    Staging::File(
                        staged_text(id, Self::file_name(read), self.to_bytes()),
                        false,
                    )
                } else {
                    Staging::Unchanged
                }
            }

            fn merge_held(&mut self, _read: &mut $read, newer: &Self) -> Overwritten {
                self.merge(newer)
            }

            fn into_inner<K: Kind>(item: ItemRef<K>, read: $read, file: Self) -> $inner {
                let parts: fn(ItemRef<K>, $read, Self) -> $inner = $parts;
                parts(item, read, file)
            }

            fn merge_newer(
                &mut self,
                _read: &mut $read,
                _id: ItemId,
                newer: Newer<'_>,
            ) -> Result<(), Failure> {
                let read_at = newer.metadata.last_modified();
                let account = match newer.file {
                    Some((file, bytes)) => <Self as Sidecar>::read_file(file, bytes, read_at)?,
                    None => <Self as Sidecar>::missing(read_at),
                };
                self.merge(&account);
                Ok(())
            }

            fn written(&mut self, _read: &mut $read, written: &Written<'_>) {
                if let Some(hash) = written.file {
                    self.written_as(written.metadata.0.last_modified, hash);
                }
            }

            fn tracked_mut(tracked: &mut Tracked<Self>) -> TrackedMut<'_> {
                TrackedMut::$variant(tracked)
            }
        }

        impl super::HeldFile for $file {
            type Merged = Overwritten;
            type Inner<K: Kind> = $inner;
        }

        impl Editable for $file {}
    };
}

held_sidecar!(
    PageData,
    PageData,
    (),
    |()| FileRole::PageData.into(),
    |()| None,
    (ItemRef<K>, Self),
    |item, (), file| (item, file)
);
held_sidecar!(
    PageMetadata,
    PageMetadata,
    PageId,
    |page| FileName::PageMetadata(*page),
    |page| Some(*page),
    (ItemRef<K>, PageId, Self),
    |item, page, file| (item, page, file)
);
held_sidecar!(
    PageHighlights,
    Highlights,
    PageId,
    |page| FileName::Highlights(*page),
    |page| Some(*page),
    (ItemRef<K>, PageId, Self),
    |item, page, file| (item, page, file)
);
