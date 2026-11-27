//! the [`Item`] of a library and the files the account lists for it

use crate::entities::{
    BodyKind, DocumentKind, FileHash, ItemFile, ItemId, ItemKind, PageId, Parent,
};

use crate::files::{Content, DocumentContent, FolderContent};
use crate::files::{FileName, FileRole};
use crate::library::stamp::Stamped;
use crate::raw::index::role_of;
use serde::{Deserialize, Serialize};
use std::fmt::{self, Debug, Formatter};
use std::marker::PhantomData;
use std::ops::Deref;
use std::sync::{Arc, OnceLock};

/// a `.content`, shared, with the hash the library stores it under once it is first asked for
#[derive(Debug, Clone)]
pub(crate) struct HashedContent(Arc<(Content, OnceLock<FileHash>)>);

impl HashedContent {
    /// `content`, whose hash is worked out when first asked for
    pub(crate) fn new(content: Content) -> Self {
        Self(Arc::new((content, OnceLock::new())))
    }

    /// `content`, whose hash is `hash`, as its bytes in the store hash to
    pub(crate) fn with_hash(content: Content, hash: FileHash) -> Self {
        Self(Arc::new((content, OnceLock::from(hash))))
    }

    /// the hash the library stores the `.content` under
    pub(crate) fn hash(&self) -> FileHash {
        let (content, hash) = &*self.0;
        *hash.get_or_init(|| crate::library::document::content_hash(content))
    }

    /// whether both are the one shared value
    pub(crate) fn same(&self, other: &Self) -> bool {
        Arc::ptr_eq(&self.0, &other.0)
    }

    /// the content to change, copied first if another value shares it
    pub(crate) fn make_mut(&mut self) -> &mut Content {
        let (content, hash) = Arc::make_mut(&mut self.0);
        *hash = OnceLock::new();
        content
    }

    /// the content, copied only if another value shares it
    pub(crate) fn into_owned(self) -> Content {
        Arc::unwrap_or_clone(self.0).0
    }
}

/// a document's or folder's `.content` as the library holds it, shared rather than copied,
/// which reads as the [`DocumentContent`] or [`FolderContent`] it is
#[derive(Clone)]
pub struct SharedContent<T> {
    content: HashedContent,
    kind: PhantomData<fn() -> T>,
}

impl<T: ContentKind> SharedContent<T> {
    /// `content` as a `T`, or `None` if it is of another kind
    pub(crate) fn of(content: HashedContent) -> Option<Self> {
        T::of(&content).is_some().then_some(Self {
            content,
            kind: PhantomData,
        })
    }

    /// the content, copied only if another value shares it
    #[must_use]
    #[expect(
        clippy::expect_used,
        clippy::missing_panics_doc,
        reason = "`SharedContent::of` takes only a `.content` of the kind `T`"
    )]
    pub fn into_owned(self) -> T {
        T::take(self.content.into_owned()).expect("a shared content is of its kind")
    }
}

impl<T: ContentKind> Deref for SharedContent<T> {
    type Target = T;

    #[expect(
        clippy::expect_used,
        reason = "`SharedContent::of` takes only a `.content` of the kind `T`"
    )]
    fn deref(&self) -> &T {
        T::of(&self.content).expect("a shared content is of its kind")
    }
}

impl<T: ContentKind + Debug> Debug for SharedContent<T> {
    fn fmt(&self, formatter: &mut Formatter<'_>) -> fmt::Result {
        Debug::fmt(&**self, formatter)
    }
}

impl<T: ContentKind> PartialEq for SharedContent<T> {
    fn eq(&self, other: &Self) -> bool {
        self.content == other.content
    }
}

/// a kind of `.content` a [`SharedContent`] holds, which only this crate implements
pub trait ContentKind: crate::kind::sealed::ContentOf {}

impl ContentKind for DocumentContent {}
impl ContentKind for FolderContent {}

impl Deref for HashedContent {
    type Target = Content;

    fn deref(&self) -> &Content {
        &self.0.0
    }
}

impl PartialEq for HashedContent {
    fn eq(&self, other: &Self) -> bool {
        self.same(other) || self.0.0 == other.0.0
    }
}

impl Serialize for HashedContent {
    fn serialize<S: serde::Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        crate::files::serialize_content_file(&self.0.0, serializer)
    }
}

impl<'de> Deserialize<'de> for HashedContent {
    fn deserialize<D: serde::Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
        crate::files::deserialize_content_file(deserializer).map(Self::new)
    }
}

/// one item of the library
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[non_exhaustive]
pub(crate) struct Item {
    /// the kind of document, where an unknown format is a notebook, or `None` for a folder or
    /// a template
    pub(crate) document_kind: Option<DocumentKind>,
    /// whether it is a template, whose definition its `.template` holds
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub(crate) template: bool,

    /// the size in bytes of all its files, as the account reports it
    pub(crate) account_size_bytes: u64,
    /// the hash the account lists this item at, or `None` if no fetch has seen it
    pub(crate) hash: Option<FileHash>,
    /// the files the account lists for the item
    #[serde(with = "crate::library::saved")]
    pub(crate) files: Arc<[ItemFile]>,
    /// the item's `.content` as the account last listed it, if it has one
    pub(crate) content: Option<HashedContent>,
    /// the name shown on the device, with its stamp
    pub(crate) name: Stamped<String>,
    /// the parent, which may be the trash, with its stamp
    pub(crate) parent: Stamped<Parent>,
    /// whether it is starred, with its stamp
    pub(crate) starred: Stamped<bool>,
    /// the page the reader was last on, counting from zero, if any, with its stamp
    pub(crate) last_opened_page: Stamped<Option<u32>>,
    /// whether the last sync could not read the item as the account holds it, which then shows
    /// as it was last read, or as its `.metadata` says if it was never read
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub(crate) unreadable: bool,
    /// whether it shows only what its `.metadata` says, since no sync could read it whole
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub(crate) never_read: bool,
}

impl Item {
    /// the same item, its files named as the files of `id`, as a saved item is read back
    pub(crate) fn listed_under(mut self, id: ItemId) -> Self {
        self.files = self
            .files
            .iter()
            .map(|file| ItemFile { id, ..file.clone() })
            .collect();
        self
    }

    /// [`listed_under`](Self::listed_under), of a shared item
    pub(crate) fn shared_under(item: Arc<Self>, id: ItemId) -> Arc<Self> {
        Arc::new(Arc::unwrap_or_clone(item).listed_under(id))
    }

    /// the name shown on the device
    #[must_use]
    pub(crate) fn name(&self) -> &str {
        &self.name.value
    }

    /// the parent, which may be the trash
    #[must_use]
    pub(crate) const fn parent(&self) -> Parent {
        self.parent.value
    }

    /// whether it is starred
    #[must_use]
    pub(crate) const fn starred(&self) -> bool {
        self.starred.value
    }

    /// the page the reader was last on, counting from zero, if any
    #[must_use]
    pub(crate) const fn last_opened_page(&self) -> Option<u32> {
        self.last_opened_page.value
    }

    /// the tags the item's `.content` holds
    pub(crate) fn tags(&self) -> impl Iterator<Item = &str> {
        self.content
            .as_deref()
            .and_then(Content::tags)
            .into_iter()
            .flat_map(crate::files::Tags::names)
    }

    /// the size in bytes of all its files, as the account reports it
    #[must_use]
    pub(crate) const fn account_size_bytes(&self) -> u64 {
        self.account_size_bytes
    }

    /// the hash the account lists this item at, or `None` if no fetch has seen it
    #[must_use]
    pub(crate) const fn hash(&self) -> Option<FileHash> {
        self.hash
    }

    /// the files the account lists for the item
    #[must_use]
    pub(crate) fn files(&self) -> &[ItemFile] {
        &self.files
    }

    /// each drawn page with the hash of its `.rm` file, in the order the account lists them
    pub(crate) fn pages(&self) -> impl Iterator<Item = (PageId, FileHash)> + '_ {
        self.files.iter().filter_map(|file| match file.name {
            FileName::Page(page) => Some((page, file.hash)),
            _ => None,
        })
    }

    /// the hash of a page's `.rm` file, or `None` if nothing is drawn on it
    #[must_use]
    pub(crate) fn page(&self, page: PageId) -> Option<FileHash> {
        self.pages()
            .find_map(|(listed, hash)| (listed == page).then_some(hash))
    }

    /// list a page's `.rm` file at `hash`
    pub(crate) fn set_page(&mut self, id: ItemId, page: PageId, hash: FileHash, size: u64) {
        self.set_file(&ItemFile::new(id, FileName::Page(page), hash, size));
    }

    /// list `file`, in place of any file of its name
    pub(crate) fn set_file(&mut self, file: &ItemFile) {
        let listed = self.files.iter().find(|listed| listed.name == file.name);
        if listed.is_none_or(|listed| listed.hash != file.hash) {
            self.files = self
                .files
                .iter()
                .filter(|listed| listed.name != file.name)
                .cloned()
                .chain([file.clone()])
                .collect();
        }
    }

    /// the file of a template's definition, its `.template`, if the account lists one
    #[must_use]
    pub(crate) fn template_file(&self) -> Option<&ItemFile> {
        role_of(&self.files, FileRole::Template)
    }

    /// the item's `.content` as the account last listed it, if it has one
    #[must_use]
    pub(crate) fn content(&self) -> Option<&Content> {
        self.content.as_deref()
    }

    /// the kind of document, or `None` for a folder or a template
    #[must_use]
    pub(crate) const fn document_kind(&self) -> Option<DocumentKind> {
        self.document_kind
    }

    pub(crate) const fn is_folder(&self) -> bool {
        self.document_kind.is_none() && !self.template
    }

    pub(crate) const fn kind(&self) -> ItemKind {
        if self.template {
            ItemKind::Template
        } else if self.is_folder() {
            ItemKind::Folder
        } else {
            ItemKind::Document
        }
    }

    /// the time this item was last changed or read, in epoch milliseconds
    #[must_use]
    pub(crate) fn modified_at(&self) -> u64 {
        self.name
            .stamp
            .millis
            .max(self.last_opened_page.stamp.millis)
    }

    /// the newest stamp on any of this item's registers, in epoch milliseconds
    pub(crate) fn newest_stamp(&self) -> u64 {
        self.name
            .stamp
            .millis
            .max(self.parent.stamp.millis)
            .max(self.starred.stamp.millis)
            .max(self.last_opened_page.stamp.millis)
    }

    /// the file of the document's pdf or epub, if it has that body
    #[must_use]
    pub(crate) fn body(&self, kind: BodyKind) -> Option<&ItemFile> {
        role_of(&self.files, FileRole::Body(kind))
    }

    /// the file of the body of the document's own type, or of the other when it has none
    #[must_use]
    pub(crate) fn default_body(&self) -> Option<&ItemFile> {
        let (own, other) = if self.document_kind == Some(DocumentKind::Epub) {
            (BodyKind::Epub, BodyKind::Pdf)
        } else {
            (BodyKind::Pdf, BodyKind::Epub)
        };
        self.body(own).or_else(|| self.body(other))
    }
}

/// whether two items are equal, comparing a shared `.content` or file list by pointer
pub(crate) fn same(left: &Item, right: &Item) -> bool {
    let shared = |left: &Option<HashedContent>, right: &Option<HashedContent>| match (left, right) {
        (Some(left), Some(right)) => left == right,
        (None, None) => true,
        _ => false,
    };
    left.document_kind == right.document_kind
        && left.template == right.template
        && left.account_size_bytes == right.account_size_bytes
        && left.hash == right.hash
        && (Arc::ptr_eq(&left.files, &right.files) || left.files == right.files)
        && shared(&left.content, &right.content)
        && left.name == right.name
        && left.parent == right.parent
        && left.starred == right.starred
        && left.last_opened_page == right.last_opened_page
        && left.unreadable == right.unreadable
        && left.never_read == right.never_read
}

pub(crate) fn no_files() -> Arc<[ItemFile]> {
    Arc::from([])
}
