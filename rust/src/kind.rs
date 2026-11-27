//! the kinds of item an [`ItemRef`](crate::ItemRef) is known to be
//!
//! An `ItemRef<kind::Document>`, or [`DocumentRef`](crate::DocumentRef) for short, is a
//! reference to a document, which the calls that only work on documents take; [`Folder`] and
//! [`Template`] are the same for folders and templates, with
//! [`FolderRef`](crate::FolderRef) and [`TemplateRef`](crate::TemplateRef).
//! [`Any`], the default, is a reference whose kind is not known. A known kind turns into
//! [`Any`] with [`ItemRef::untyped`](crate::ItemRef::untyped) or `into`, and
//! `Client::check_kind` turns [`Any`] into a known kind.

#![expect(clippy::empty_enums, reason = "a kind is a marker no value is made of")]

#[cfg(feature = "client")]
use crate::entities::FileHash;
use crate::entities::{DocumentKind, ItemKind};
use crate::error::ValidationError;
use crate::files::PageIdSeed;
use crate::files::{Content, DocumentContent, FolderContent, TemplateContent};
use std::fmt::Debug;
use std::hash::Hash;

/// a kind of item a reference is known to be
pub trait Kind: sealed::Sealed + Copy + Eq + Hash + Debug + Send + Sync + 'static {
    /// the `.content` an item of this kind has
    type Content: sealed::ContentOf;
}

/// a kind of item that is one [`ItemKind`]
pub trait OneKind: Kind {
    /// the item kind
    const KIND: ItemKind;
}

/// a document
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum Document {}

/// a folder
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum Folder {}

/// a template
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum Template {}

/// an item of a kind not known
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum Any {}

impl Kind for Document {
    type Content = DocumentContent;
}

impl Kind for Folder {
    type Content = FolderContent;
}

impl Kind for Template {
    type Content = TemplateContent;
}

impl Kind for Any {
    type Content = Content;
}

impl OneKind for Document {
    const KIND: ItemKind = ItemKind::Document;
}

impl OneKind for Folder {
    const KIND: ItemKind = ItemKind::Folder;
}

impl OneKind for Template {
    const KIND: ItemKind = ItemKind::Template;
}

impl sealed::Sealed for Document {
    const ITEM_KIND: Option<ItemKind> = Some(ItemKind::Document);
}

impl sealed::Sealed for Folder {
    const ITEM_KIND: Option<ItemKind> = Some(ItemKind::Folder);
}

impl sealed::Sealed for Template {
    const ITEM_KIND: Option<ItemKind> = Some(ItemKind::Template);
}

impl sealed::Sealed for Any {
    const ITEM_KIND: Option<ItemKind> = None;
}

impl sealed::ContentOf for DocumentContent {
    fn of(content: &Content) -> Option<&Self> {
        content.as_document()
    }

    fn take(content: Content) -> Option<Self> {
        match content {
            Content::Document(document) => Some(document),
            Content::Folder(_) | Content::Template(_) => None,
        }
    }

    fn parse_for(
        bytes: &[u8],
        _kind: ItemKind,
        listed: DocumentKind,
        read_at: u64,
        seed: PageIdSeed,
    ) -> Result<Self, ValidationError> {
        Self::parse_listed(bytes, read_at, seed, listed)
    }

    fn edited(&self) -> bool {
        Self::has_edits(self)
    }

    #[cfg(feature = "client")]
    fn hash_as_read(&self) -> Option<FileHash> {
        Self::read_hash(self)
    }

    #[cfg(feature = "client")]
    fn bytes_to_put(&self, install: &str) -> Vec<u8> {
        Self::put_bytes(self, install)
    }

    #[cfg(feature = "client")]
    fn written_as_put(&mut self, install: &str, written_at: u64, hash: FileHash) {
        Self::put_done(self, install, written_at, hash);
    }
}

impl sealed::ContentOf for FolderContent {
    fn of(content: &Content) -> Option<&Self> {
        content.as_folder()
    }

    fn take(content: Content) -> Option<Self> {
        match content {
            Content::Folder(folder) => Some(folder),
            Content::Document(_) | Content::Template(_) => None,
        }
    }

    fn parse_for(
        bytes: &[u8],
        _kind: ItemKind,
        _listed: DocumentKind,
        read_at: u64,
        _seed: PageIdSeed,
    ) -> Result<Self, ValidationError> {
        Self::parse(bytes, read_at)
    }

    #[cfg(feature = "client")]
    fn absent(kind: ItemKind, read_at: u64) -> Option<Self> {
        (kind == ItemKind::Folder).then(|| Self::missing(read_at))
    }

    fn edited(&self) -> bool {
        Self::has_edits(self)
    }

    #[cfg(feature = "client")]
    fn hash_as_read(&self) -> Option<FileHash> {
        Self::read_hash(self)
    }

    #[cfg(feature = "client")]
    fn bytes_to_put(&self, _install: &str) -> Vec<u8> {
        Self::put_bytes(self)
    }

    #[cfg(feature = "client")]
    fn written_as_put(&mut self, _install: &str, written_at: u64, hash: FileHash) {
        Self::put_done(self, written_at, hash);
    }
}

impl sealed::ContentOf for TemplateContent {
    fn of(content: &Content) -> Option<&Self> {
        content.as_template()
    }

    fn take(content: Content) -> Option<Self> {
        match content {
            Content::Template(template) => Some(template),
            Content::Document(_) | Content::Folder(_) => None,
        }
    }

    fn parse_for(
        bytes: &[u8],
        _kind: ItemKind,
        _listed: DocumentKind,
        read_at: u64,
        _seed: PageIdSeed,
    ) -> Result<Self, ValidationError> {
        Self::parse(bytes, read_at)
    }

    fn edited(&self) -> bool {
        Self::has_edits(self)
    }

    #[cfg(feature = "client")]
    fn hash_as_read(&self) -> Option<FileHash> {
        Self::read_hash(self)
    }

    #[cfg(feature = "client")]
    fn bytes_to_put(&self, _install: &str) -> Vec<u8> {
        Self::put_bytes(self)
    }

    #[cfg(feature = "client")]
    fn written_as_put(&mut self, _install: &str, written_at: u64, hash: FileHash) {
        Self::put_done(self, written_at, hash);
    }
}

impl sealed::ContentOf for Content {
    fn of(content: &Content) -> Option<&Self> {
        Some(content)
    }

    fn take(content: Content) -> Option<Self> {
        Some(content)
    }

    fn parse_for(
        bytes: &[u8],
        kind: ItemKind,
        listed: DocumentKind,
        read_at: u64,
        seed: PageIdSeed,
    ) -> Result<Self, ValidationError> {
        Self::parse_listed(bytes, kind, listed, read_at, seed)
    }

    #[cfg(feature = "client")]
    fn absent(kind: ItemKind, read_at: u64) -> Option<Self> {
        <FolderContent as sealed::ContentOf>::absent(kind, read_at).map(Content::Folder)
    }

    fn edited(&self) -> bool {
        Self::has_edits(self)
    }

    #[cfg(feature = "client")]
    fn hash_as_read(&self) -> Option<FileHash> {
        match self {
            Self::Folder(content) => content.read_hash(),
            Self::Document(content) => content.read_hash(),
            Self::Template(content) => content.read_hash(),
        }
    }

    #[cfg(feature = "client")]
    fn bytes_to_put(&self, install: &str) -> Vec<u8> {
        match self {
            Self::Folder(content) => content.put_bytes(),
            Self::Document(content) => content.put_bytes(install),
            Self::Template(content) => content.put_bytes(),
        }
    }

    #[cfg(feature = "client")]
    fn written_as_put(&mut self, install: &str, written_at: u64, hash: FileHash) {
        match self {
            Self::Folder(content) => content.put_done(written_at, hash),
            Self::Document(content) => content.put_done(install, written_at, hash),
            Self::Template(content) => content.put_done(written_at, hash),
        }
    }
}

#[expect(
    clippy::inline_modules,
    reason = "the sealed-trait idiom: a private module in the file of the traits it seals"
)]
pub(crate) mod sealed {
    use crate::entities::ItemKind;

    /// what seals [`Kind`](super::Kind)
    #[expect(
        unnameable_types,
        reason = "sealed: only this crate implements the trait"
    )]
    pub trait Sealed {
        /// the one item kind, or `None` for any
        const ITEM_KIND: Option<ItemKind>;
    }

    /// a `.content` a client holds to push back, as each `.content` is
    #[cfg(feature = "client")]
    #[expect(
        unnameable_types,
        reason = "sealed: only this crate implements the trait"
    )]
    pub trait HeldContent: crate::HeldFile<Read = (), Hold = ()> {}

    #[cfg(feature = "client")]
    impl<T: crate::HeldFile<Read = (), Hold = ()>> HeldContent for T {}

    /// nothing, without a client to hold a `.content`
    #[cfg(not(feature = "client"))]
    #[expect(
        unnameable_types,
        reason = "sealed: only this crate implements the trait"
    )]
    pub trait HeldContent {}

    #[cfg(not(feature = "client"))]
    impl<T> HeldContent for T {}

    /// what seals [`Kind::Content`](super::Kind::Content): a `.content` of one kind, or of any
    #[expect(
        unnameable_types,
        reason = "sealed: only this crate implements the trait"
    )]
    pub trait ContentOf: Sized + HeldContent {
        /// the `.content` of an item of `kind` read from `bytes`, as of `read_at`, its new
        /// page ids drawn from `seed`, where a document's without `fileType` is of kind
        /// `listed`
        fn parse_for(
            bytes: &[u8],
            kind: ItemKind,
            listed: crate::entities::DocumentKind,
            read_at: u64,
            seed: crate::files::PageIdSeed,
        ) -> Result<Self, crate::error::ValidationError>;

        /// the `.content` an item of `kind` that has none reads as, as of `read_at`, if it
        /// may have none
        #[cfg(feature = "client")]
        fn absent(_kind: ItemKind, _read_at: u64) -> Option<Self> {
            None
        }

        /// `content` as this kind, if it is of it
        fn of(content: &crate::files::Content) -> Option<&Self>;

        /// `content` as this kind, if it is of it, given up
        fn take(content: crate::files::Content) -> Option<Self>;

        /// whether an edit changes it from the version as read
        fn edited(&self) -> bool;

        /// the hash of the bytes the version as read was read from, or `None` for a file the
        /// item did not have
        #[cfg(feature = "client")]
        fn hash_as_read(&self) -> Option<crate::entities::FileHash>;

        /// the bytes a put writes, its page edits signed as the install `install`
        #[cfg(feature = "client")]
        fn bytes_to_put(&self, install: &str) -> Vec<u8>;

        /// take what a put as the install `install` wrote, as of `written_at` as bytes with
        /// the hash `hash`, as the version as read, with no edits
        #[cfg(feature = "client")]
        fn written_as_put(
            &mut self,
            install: &str,
            written_at: u64,
            hash: crate::entities::FileHash,
        );
    }
}
