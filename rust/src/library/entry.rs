//! the [`Document`], [`Folder`] and [`Template`] a library hands out

mod field;
mod file;
mod highlight;
mod listing;
mod page;
mod place;

pub use file::EntryFile;
pub use highlight::{HighlightSource, PageHighlight};
pub use listing::{Changes, Entries, EntriesIntoIter, EntriesIter};
pub use page::DocumentPage;
pub use place::{Destination, Location, Place, Root, Stray, Top, Trash};

use super::tree::{HashedContent, Item, SharedContent, Tree};
use super::{
    BodyError, ContentError, ContentResult, DefinitionResult, LibraryRef, MoveError, NotHeld,
    RestoreError, StoreBodyError,
};
use crate::DownloadProgress;
use crate::entities::{
    BodyKind, DocumentKind, FileHash, ItemId, ItemKind, PageId, Parent, StoredBody,
};
use crate::files::{Content, DocumentContent, FileName, FolderContent, Template as Definition};
use crate::platform::Platform;
use bytes::Bytes;
use std::fmt::{self, Debug, Formatter};
use std::sync::Arc;

/// an item, the library it is from and the snapshot it was read from
#[derive(Clone)]
struct Held<R> {
    library: R,
    tree: Arc<Tree>,
    id: ItemId,
    item: Arc<Item>,
}

impl<R> Held<R> {
    /// the item's `.content` with the edits not yet sent, as the tree it was taken from shows
    fn shown_content(&self) -> Option<&Content> {
        self.tree.content_of(self.id, &self.item)
    }

    /// the item's tags, with the edits not yet sent
    fn tags(&self) -> impl Iterator<Item = &str> {
        self.shown_content()
            .and_then(Content::tags)
            .into_iter()
            .flat_map(crate::files::Tags::names)
    }

    /// the tags of the document's page `page`, with the edits not yet sent
    fn page_tags(&self, page: PageId) -> impl Iterator<Item = &str> {
        self.shown_content()
            .and_then(Content::as_document)
            .and_then(DocumentContent::page_tags)
            .into_iter()
            .flatten()
            .filter(move |tag| tag.page_id == page)
            .map(|tag| tag.name.as_str())
    }

    /// the item `id` that was just created in `tree`
    #[expect(
        clippy::expect_used,
        reason = "the tree a create returns is the one it recorded the new item in"
    )]
    fn made(library: R, tree: Arc<Tree>, id: ItemId) -> Self {
        let item = Arc::clone(
            tree.get_arc(id)
                .expect("a new item is in the tree that made it"),
        );
        Self {
            library,
            tree,
            id,
            item,
        }
    }

    fn fmt(&self, name: &str, formatter: &mut Formatter<'_>) -> fmt::Result {
        formatter
            .debug_struct(name)
            .field("id", &self.id)
            .field("name", &self.item.name())
            .finish_non_exhaustive()
    }
}

/// a document of a library
///
/// Get one from [`Handles::document`](super::Handles::document), on a `&Library` or an
/// `&Arc<Library>`, or from the [`children`](Folder::children) of a folder. It reads the
/// library as it was when it was handed out, and an edit returns it as the library has it
/// after the edit.
///
/// An edit shows in the library at once and is sent by the next sync.
/// [`pages`](Document::pages) hands out the pages as [`DocumentPage`]. Its `.pagedata` and
/// each page's sidecar files are among its [`files`](Document::files), and
/// [`PageData::read`](crate::files::PageData::read) reads a `.pagedata`'s bytes.
///
/// # Errors
/// An edit fails with [`NotHeld`](super::NotHeld), or an async call with the `NotHeld`
/// of its error, if the document was purged
/// after it was handed out.
///
/// # Examples
///
/// ```
/// # #[cfg(feature = "native")]
/// # async fn example(
/// #     library: rmapi::library::Library<rmapi::platform::native::NativePlatform>,
/// #     id: rmapi::ItemId,
/// # ) -> Result<(), Box<dyn std::error::Error>> {
/// use rmapi::library::Handles;
///
/// if let Some(document) = library.document(id) {
///     println!("{} is a {:?}", document.name(), document.kind());
///     let document = document.rename("read me")?.star(true)?;
///     let (kind, body) = document.body(None).await?;
///     println!("{} bytes of {kind:?}", body.len());
///     for page in document.pages().await? {
///         println!("page {} of {}", page.index() + 1, document.page_count());
///     }
/// }
/// # Ok(())
/// # }
/// ```
#[derive(Clone)]
pub struct Document<R> {
    held: Held<R>,
}

/// a folder of a library
///
/// Get one from [`Handles::folder`](super::Handles::folder), on a `&Library` or an
/// `&Arc<Library>`, or from the [`children`](Folder::children) of a folder. It reads the
/// library as it was when it was handed out, and an edit returns it as the library has it
/// after the edit.
///
/// A folder is what [`restore_into`](Folder::restore_into) takes.
///
/// # Errors
/// An edit fails with [`NotHeld`](super::NotHeld), or an async call with the `NotHeld`
/// of its error, if the folder was purged
/// after it was handed out.
///
/// # Examples
///
/// ```
/// # #[cfg(feature = "native")]
/// # fn example(
/// #     library: rmapi::library::Library<rmapi::platform::native::NativePlatform>,
/// # ) -> Result<(), Box<dyn std::error::Error>> {
/// use rmapi::library::{Entry, Handles, Place};
///
/// let folder = library.root().create_folder("reading");
/// for entry in library.root().children() {
///     match entry {
///         Entry::Document(document) => {
///             document.move_to(&folder)?;
///         }
///         Entry::Folder(other) => println!("{}", other.name()),
///         _ => {}
///     }
/// }
/// # Ok(())
/// # }
/// ```
#[derive(Clone)]
pub struct Folder<R> {
    held: Held<R>,
}

/// a template of a library, whose definition its `.template` holds
///
/// Get one from [`Handles::template`](super::Handles::template), on a `&Library` or an
/// `&Arc<Library>`, or from the `children` of a folder, the root, the trash or the stray,
/// which list templates as they list documents. It reads the library as it was when it was
/// handed out, and an edit returns it as the library has it after the edit.
///
/// [`definition`](Template::definition) reads the definition with the edits not yet sent,
/// fetching it if the store does not hold it, and
/// [`put_definition`](Template::put_definition) queues the edits made to it. The next sync
/// merges them field by field with the account's copy, where of a field both changed the
/// later change wins. A sync stores each template's definition, so it reads offline.
///
/// The template's name is its definition's: the definition reads with the item's name,
/// [`rename`](Template::rename) names the definition too, and a definition put with a new
/// name renames the template, where of two renames the later wins.
///
/// # Errors
/// An edit fails with [`NotHeld`](super::NotHeld), or an async call with the `NotHeld`
/// of its error, if the template was purged after it was handed out.
///
/// # Examples
///
/// ```
/// # #[cfg(feature = "native")]
/// # async fn example(
/// #     library: rmapi::library::Library<rmapi::platform::native::NativePlatform>,
/// #     id: rmapi::ItemId,
/// # ) -> Result<(), Box<dyn std::error::Error>> {
/// use rmapi::library::Handles;
///
/// if let Some(template) = library.template(id) {
///     let mut definition = template.definition().await?;
///     definition.set_author("me");
///     let template = template.put_definition(&mut definition).await?;
///     println!("{} by {}", template.name(), definition.author());
/// }
/// # Ok(())
/// # }
/// ```
#[derive(Clone)]
pub struct Template<R> {
    held: Held<R>,
}

/// a document, a folder or a template of a library
#[derive(Clone)]
#[non_exhaustive]
pub enum Entry<R> {
    /// a document
    Document(Document<R>),
    /// a folder
    Folder(Folder<R>),
    /// a template
    Template(Template<R>),
}

impl<R> Debug for Document<R> {
    fn fmt(&self, formatter: &mut Formatter<'_>) -> fmt::Result {
        self.held.fmt("Document", formatter)
    }
}

impl<R> Debug for Folder<R> {
    fn fmt(&self, formatter: &mut Formatter<'_>) -> fmt::Result {
        self.held.fmt("Folder", formatter)
    }
}

impl<R> Debug for Template<R> {
    fn fmt(&self, formatter: &mut Formatter<'_>) -> fmt::Result {
        self.held.fmt("Template", formatter)
    }
}

impl<R> Debug for Entry<R> {
    fn fmt(&self, formatter: &mut Formatter<'_>) -> fmt::Result {
        match self {
            Self::Document(document) => Debug::fmt(document, formatter),
            Self::Folder(folder) => Debug::fmt(folder, formatter),
            Self::Template(template) => Debug::fmt(template, formatter),
        }
    }
}

impl<R> Document<R> {
    const fn held(&self) -> &Held<R> {
        &self.held
    }

    #[expect(
        clippy::unused_self,
        reason = "the same call as an entry's, which keeps its own kind"
    )]
    const fn with_held(&self, held: Held<R>) -> Self {
        Self { held }
    }

    /// its `.content` as the account last listed it, if it has one
    #[must_use]
    pub fn account_content(&self) -> Option<&DocumentContent> {
        self.held.item.content().and_then(Content::as_document)
    }
}

impl<R> Folder<R> {
    const fn held(&self) -> &Held<R> {
        &self.held
    }

    #[expect(
        clippy::unused_self,
        reason = "the same call as an entry's, which keeps its own kind"
    )]
    const fn with_held(&self, held: Held<R>) -> Self {
        Self { held }
    }

    /// its `.content` as the account last listed it, if it has one
    #[must_use]
    pub fn account_content(&self) -> Option<&FolderContent> {
        self.held.item.content().and_then(Content::as_folder)
    }
}

impl<R> Template<R> {
    const fn held(&self) -> &Held<R> {
        &self.held
    }

    #[expect(
        clippy::unused_self,
        reason = "the same call as an entry's, which keeps its own kind"
    )]
    const fn with_held(&self, held: Held<R>) -> Self {
        Self { held }
    }

    /// the template `id` just created in `tree`
    fn made(library: R, tree: Arc<Tree>, id: ItemId) -> Self {
        Self {
            held: Held::made(library, tree, id),
        }
    }
}

impl<R> Entry<R> {
    const fn held(&self) -> &Held<R> {
        match self {
            Self::Document(document) => &document.held,
            Self::Folder(folder) => &folder.held,
            Self::Template(template) => &template.held,
        }
    }

    /// the entry of the same kind, holding `held`
    const fn with_held(&self, held: Held<R>) -> Self {
        match self {
            Self::Document(_) => Self::Document(Document { held }),
            Self::Folder(_) => Self::Folder(Folder { held }),
            Self::Template(_) => Self::Template(Template { held }),
        }
    }

    /// its `.content` as the account last listed it, if it has one
    #[must_use]
    pub fn account_content(&self) -> Option<&Content> {
        self.held().item.content()
    }

    /// the entry for an item of `tree`
    fn of(library: R, tree: Arc<Tree>, id: ItemId, item: Arc<Item>) -> Self {
        let kind = item.kind();
        let held = Held {
            library,
            tree,
            id,
            item,
        };
        match kind {
            ItemKind::Folder => Self::Folder(Folder { held }),
            ItemKind::Document => Self::Document(Document { held }),
            ItemKind::Template => Self::Template(Template { held }),
        }
    }

    /// the entry for `id` in `tree`, if it holds one
    fn find(library: R, tree: &Arc<Tree>, id: ItemId) -> Option<Self> {
        let item = Arc::clone(tree.get_arc(id)?);
        Some(Self::of(library, Arc::clone(tree), id, item))
    }
}

impl<R: LibraryRef> Entry<R> {
    /// the item `id` of `library`, if it holds one
    pub(crate) fn get(library: R, id: ItemId) -> Option<Self> {
        let tree = library.library().tree();
        Self::find(library, &tree, id)
    }
}

impl<R: LibraryRef> Document<R> {
    /// the document `id` of `library`, or `None` if it holds no document of that id
    pub(crate) fn get(library: R, id: ItemId) -> Option<Self> {
        match Entry::get(library, id)? {
            Entry::Document(document) => Some(document),
            Entry::Folder(_) | Entry::Template(_) => None,
        }
    }

    /// the format of the document
    #[must_use]
    pub fn kind(&self) -> DocumentKind {
        // a document's item always has a kind, and an unknown format reads as a notebook
        self.held
            .item
            .document_kind()
            .unwrap_or(DocumentKind::Notebook)
    }

    /// the place in the page order of the page the reader was last on, counting from zero
    #[must_use]
    pub fn last_opened_index(&self) -> Option<u32> {
        self.held.item.last_opened_page()
    }

    /// the kinds of body the document has, the EPUB first and then the PDF, as the account
    /// lists them, whatever order its files are in
    pub fn bodies(&self) -> impl Iterator<Item = BodyKind> + '_ {
        [BodyKind::Epub, BodyKind::Pdf]
            .into_iter()
            .filter(|kind| self.held.item.body(*kind).is_some())
    }

    /// the file of the document's body of `kind`
    ///
    /// `None` picks the body of the document's own type, and the other if it has none.
    #[must_use]
    pub fn body_file(&self, kind: Option<BodyKind>) -> Option<EntryFile<'_, R>> {
        let file = match kind {
            Some(kind) => self.held.item.body(kind),
            None => self.held.item.default_body(),
        }?;
        Some(EntryFile::of(&self.held, file))
    }

    /// the document's body, picked as [`body_file`](Document::body_file) picks it, with its
    /// kind
    ///
    /// # Errors
    /// [`BodyError::NotHeld`] if the document was purged, [`BodyError::NoBody`] if it has no
    /// such body, [`BodyError::Account`] if it could not be fetched, [`BodyError::Store`] if
    /// the store fails, and [`BodyError::Unavailable`] if the store dropped it before it was
    /// read.
    pub async fn body(
        &self,
        kind: Option<BodyKind>,
    ) -> Result<(BodyKind, Bytes), BodyError<<R::Platform as Platform>::Error>> {
        self.held.library.library().body(self.held.id, kind).await
    }

    /// zip the document's files, as this device shows them with the edits not yet sent, into
    /// `sink`, as [`Client::document_archive`](crate::Client::document_archive) zips the
    /// account's, and return `sink`
    ///
    /// A file it does not edit, such as the body, is fetched if the store does not hold it.
    /// It writes a file at a time, as [`archive_chunks`](Self::archive_chunks) hands them out,
    /// so `sink` need not seek and no more than about one file is held at once.
    ///
    /// # Errors
    /// [`ExportError::NotHeld`](super::ExportError::NotHeld) if the document was purged,
    /// [`ExportError::Copy`](super::ExportError::Copy) if a page or its edits cannot be read,
    /// [`ExportError::Account`](super::ExportError::Account) or
    /// [`ExportError::Store`](super::ExportError::Store) if a file could not be fetched, and
    /// [`ExportError::Unwritable`](super::ExportError::Unwritable) if the zip could not be
    /// written to `sink`.
    #[cfg(feature = "archive")]
    pub async fn archive<W: std::io::Write>(
        &self,
        sink: W,
    ) -> Result<W, super::ExportError<<R::Platform as Platform>::Error>> {
        self.held
            .library
            .library()
            .archive(self.held.id, sink)
            .await
    }

    /// the document's archive as [`archive`](Self::archive) zips it, handed out in pieces,
    /// for a caller that writes it somewhere a [`Write`](std::io::Write) does not reach
    ///
    /// # Errors
    /// As for [`archive`](Self::archive), for what is read before the first piece.
    #[cfg(feature = "archive")]
    pub async fn archive_chunks(
        &self,
    ) -> Result<super::ArchiveChunks<R>, super::ExportError<<R::Platform as Platform>::Error>>
    where
        R: Clone,
    {
        super::ArchiveChunks::new(self.held.library.clone(), self.held.id).await
    }

    /// fetch the document's body into the store, if it is not there, and return its file
    ///
    /// # Errors
    /// [`StoreBodyError::NotHeld`] if the document was purged, [`StoreBodyError::NoBody`] if
    /// it has no such body, [`StoreBodyError::Account`] if it could not be fetched, and
    /// [`StoreBodyError::Store`] if the store fails.
    pub async fn store_body(
        &self,
        kind: Option<BodyKind>,
    ) -> Result<StoredBody, StoreBodyError<<R::Platform as Platform>::Error>> {
        self.store_body_with_progress(kind, |_| {}).await
    }

    /// [`store_body`](Self::store_body), giving `on_progress` each [`DownloadProgress`] as
    /// the body arrives, or once at its whole size if the store holds it
    ///
    /// Dropping the future stops the download where it is, and stores nothing.
    ///
    /// # Errors
    /// As for [`store_body`](Self::store_body).
    pub async fn store_body_with_progress(
        &self,
        kind: Option<BodyKind>,
        on_progress: impl FnMut(DownloadProgress),
    ) -> Result<StoredBody, StoreBodyError<<R::Platform as Platform>::Error>> {
        self.held
            .library
            .library()
            .store_body_with_progress(self.held.id, kind, on_progress)
            .await
    }
}

impl<R> Folder<R> {
    /// the folder `id` just created in `tree`
    fn made(library: R, tree: Arc<Tree>, id: ItemId) -> Self {
        Self {
            held: Held::made(library, tree, id),
        }
    }
}

impl<R> Document<R> {
    /// the document `id` just created in `tree`
    fn made(library: R, tree: Arc<Tree>, id: ItemId) -> Self {
        Self {
            held: Held::made(library, tree, id),
        }
    }
}

impl<R: LibraryRef> Folder<R> {
    /// the folder `id` of `library`, or `None` if it holds no folder of that id
    pub(crate) fn get(library: R, id: ItemId) -> Option<Self> {
        match Entry::get(library, id)? {
            Entry::Folder(folder) => Some(folder),
            Entry::Document(_) | Entry::Template(_) => None,
        }
    }

    /// the folder's `.content` with the edits not yet sent, where a folder without one reads
    /// as one with no tags
    ///
    /// It reads only what the library holds, so it works offline.
    ///
    /// # Errors
    /// [`ContentError::NotHeld`] if the folder was purged, [`ContentError::WrongContent`] if
    /// the account's `.content` for it is not a folder's, [`ContentError::Copy`] if its edits
    /// cannot be read, and [`ContentError::Store`] if the store fails.
    pub async fn content(&self) -> ContentResult<SharedContent<FolderContent>, R::Platform> {
        let library = self.held.library.library();
        let content = library
            .content(self.held.id)
            .await?
            .unwrap_or_else(|| HashedContent::new(Content::Folder(FolderContent::default())));
        SharedContent::of(content).ok_or(ContentError::WrongContent {
            id: self.held.id,
            kind: ItemKind::Folder,
        })
    }
}

impl<R: LibraryRef> Template<R> {
    /// the template `id` of `library`, or `None` if it holds no template of that id
    pub(crate) fn get(library: R, id: ItemId) -> Option<Self> {
        match Entry::get(library, id)? {
            Entry::Template(template) => Some(template),
            Entry::Document(_) | Entry::Folder(_) => None,
        }
    }

    /// its definition, its `.template`, with the edits not yet sent
    ///
    /// It reads the copy in the store, which a sync puts there, and fetches it if the store
    /// does not hold it. Edit it with its setters and queue the edits with
    /// [`put_definition`](Self::put_definition).
    ///
    /// # Errors
    /// [`DefinitionError::NotHeld`](super::DefinitionError::NotHeld) if the template was
    /// purged, [`DefinitionError::NoDefinition`](super::DefinitionError::NoDefinition) if the
    /// account lists no `.template` for it,
    /// [`DefinitionError::Copy`](super::DefinitionError::Copy) if the copy or its edits cannot
    /// be read, [`DefinitionError::Account`](super::DefinitionError::Account) if it could not
    /// be fetched, and [`DefinitionError::Store`](super::DefinitionError::Store) if the store
    /// fails.
    pub async fn definition(&self) -> DefinitionResult<Definition, R::Platform> {
        self.held.library.library().definition(self.held.id).await
    }

    /// queue the edits made to `definition` since it was read or last put, leave it as the
    /// library then has it, and return the template as it is now
    ///
    /// The edits apply to the template's definition as the library has it, whichever
    /// template `definition` was read from, and the next sync sends them. Each is dated when
    /// its setter ran, but no later than the put. Of a field changed since `definition` was
    /// read, here or by a sync, the later change wins, and an edit that loses is not
    /// queued; the next sync's report lists the fields both changed to different values in
    /// [`overwritten`](super::SyncReport::overwritten). A new name renames the template.
    ///
    /// # Errors
    /// As for [`definition`](Self::definition).
    pub async fn put_definition(
        &self,
        definition: &mut Definition,
    ) -> DefinitionResult<Self, R::Platform>
    where
        R: Clone,
    {
        let library = self.held.library.library();
        let tree = library.put_definition(self.held.id, definition).await?;
        Ok(self.refreshed(tree)?)
    }
}

impl<R> Folder<R> {
    /// the library, tree and parent of the items inside the folder
    pub(super) const fn spot(&self) -> place::Spot<'_, R> {
        (
            &self.held.library,
            &self.held.tree,
            Parent::Folder(self.held.id),
        )
    }
}

impl<R: LibraryRef> Folder<R> {
    /// whether the folder is of `library`
    pub(super) fn of_library<P: Platform>(&self, library: &super::Library<P>) -> bool {
        std::ptr::addr_eq(self.held.library.library(), library)
    }
}

/// the getters and edits a document and a folder share
macro_rules! item_methods {
    ($object:ident) => {
        impl<R> $object<R> {
            /// the id, which finds the item again
            #[must_use]
            pub const fn id(&self) -> ItemId {
                self.held().id
            }

            /// the name shown on the device
            #[must_use]
            pub fn name(&self) -> &str {
                self.held().item.name()
            }

            /// whether it is starred
            #[must_use]
            pub fn starred(&self) -> bool {
                self.held().item.starred()
            }

            /// whether the last sync could not read it as the account holds it, so it shows as
            /// it was last read, or, never read, with only the name, folder, star and files
            /// its `.metadata` and index give; an app should show it with a warning
            ///
            /// The sync that could not read it lists it in
            /// [`SyncReport::skipped`](super::SyncReport::skipped), keeps its edits until it
            /// reads, and reads it again each time.
            #[must_use]
            pub fn unreadable(&self) -> bool {
                self.held().item.unreadable
            }

            /// the size in bytes of all its files, as the account reports it
            #[must_use]
            pub fn account_size_bytes(&self) -> u64 {
                self.held().item.account_size_bytes()
            }

            /// the hash the account lists it at, or `None` if no fetch has seen it
            #[must_use]
            pub fn hash(&self) -> Option<FileHash> {
                self.held().item.hash()
            }

            /// the files the account lists for it
            pub fn files(&self) -> impl ExactSizeIterator<Item = EntryFile<'_, R>> + Clone {
                let held = self.held();
                held.item
                    .files()
                    .iter()
                    .map(|file| EntryFile::of(held, file))
            }

            /// the file the account lists for it under `name`, if any
            #[must_use]
            pub fn file(&self, name: &FileName) -> Option<EntryFile<'_, R>> {
                let held = self.held();
                held.item
                    .files()
                    .iter()
                    .find(|file| file.name == *name)
                    .map(|file| EntryFile::of(held, file))
            }

            /// the time it was last renamed or read, from the stamps of its name and its
            /// last-opened page, in epoch milliseconds
            #[must_use]
            pub fn modified_at(&self) -> u64 {
                self.held().item.modified_at()
            }

            /// where following its parents up ends: the root, the trash, or neither, which
            /// makes it stray and an app should show it with a warning
            #[must_use]
            pub fn top(&self) -> Top {
                let held = self.held();
                Top::of(&held.tree, held.id)
            }
        }

        impl<R: Clone> $object<R> {
            /// where it sits
            #[must_use]
            pub fn parent(&self) -> Location<R> {
                let held = self.held();
                Location::of(held.library.clone(), &held.tree, held.item.parent())
            }
        }

        impl<R: LibraryRef + Clone> $object<R> {
            /// rename it, and return it as it is now
            ///
            /// # Errors
            /// [`NotHeld`] if it was purged.
            pub fn rename(&self, name: &str) -> Result<Self, NotHeld> {
                let held = self.held();
                let tree = held.library.library().rename(held.id, name)?;
                self.refreshed(tree)
            }

            /// move it, including into and out of the trash, and return it as it is now
            ///
            /// # Errors
            /// [`MoveError::NotHeld`] if it was purged, and another [`MoveError`] if
            /// the destination folder is it or is inside it, or is of another library.
            pub fn move_to(
                &self,
                destination: impl Into<Destination<R>>,
            ) -> Result<Self, MoveError> {
                let held = self.held();
                let library = held.library.library();
                let parent = destination.into().parent_in(library).map_err(|parent| {
                    MoveError::ParentInOtherLibrary {
                        id: held.id,
                        parent,
                    }
                })?;
                let tree = library.move_to(held.id, parent)?;
                Ok(self.refreshed(tree)?)
            }

            /// move it to the trash, and return it as it is now
            ///
            /// # Errors
            /// As for [`rename`](Self::rename).
            pub fn trash(&self) -> Result<Self, NotHeld> {
                let held = self.held();
                let tree = held.library.library().trash_item(held.id)?;
                self.refreshed(tree)
            }

            /// move it out of the trash to the root, and return it as it is now
            ///
            /// # Errors
            /// [`RestoreError::NotHeld`] if it was purged, and [`RestoreError::NotInTrash`] if
            /// neither it nor a folder it is in is in the trash.
            pub fn restore(&self) -> Result<Self, RestoreError> {
                let held = self.held();
                let tree = held.library.library().restore_to(held.id, Parent::Root)?;
                Ok(self.refreshed(tree)?)
            }

            /// move it out of the trash into `folder`, and return it as it is now
            ///
            /// # Errors
            /// As for [`restore`](Self::restore), and another [`RestoreError`] if `folder`
            /// is in the trash, is inside the item, or is of another library.
            pub fn restore_into(&self, folder: &Folder<R>) -> Result<Self, RestoreError> {
                let held = self.held();
                let library = held.library.library();
                if folder.of_library(library) {
                    let tree = library.restore_to(held.id, Parent::Folder(folder.id()))?;
                    Ok(self.refreshed(tree)?)
                } else {
                    Err(RestoreError::ParentInOtherLibrary {
                        id: held.id,
                        parent: folder.id(),
                    })
                }
            }

            /// star or unstar it, and return it as it is now
            ///
            /// # Errors
            /// As for [`rename`](Self::rename).
            pub fn star(&self, starred: bool) -> Result<Self, NotHeld> {
                let held = self.held();
                let tree = held.library.library().star(held.id, starred)?;
                self.refreshed(tree)
            }

            /// it as `tree` holds it
            fn refreshed(&self, tree: Arc<Tree>) -> Result<Self, NotHeld> {
                let held = self.held();
                let item = Arc::clone(tree.get_arc(held.id).ok_or(NotHeld(held.id))?);
                Ok(self.with_held(Held {
                    library: held.library.clone(),
                    tree,
                    id: held.id,
                    item,
                }))
            }
        }

        impl<R: LibraryRef> $object<R> {
            /// remove it from the account for good; if it is a folder, what is inside stays and
            /// becomes [stray](Top::Stray)
            ///
            /// # Errors
            /// [`NotHeld`] if it was purged.
            pub fn purge(&self) -> Result<(), NotHeld> {
                let held = self.held();
                held.library.library().purge(held.id)
            }

            /// fetch each file the account lists for it into the platform's store, unless it
            /// holds it, so it reads offline, as [`EntryFile::store`] fetches one
            ///
            /// # Errors
            /// As for [`EntryFile::store`], for the first file that failed.
            pub async fn store_files(
                &self,
            ) -> Result<(), super::FileError<<R::Platform as crate::platform::Platform>::Error>>
            {
                self.store_files_with_progress(|_| {}).await
            }

            /// [`store_files`](Self::store_files), giving `on_progress` each
            /// [`DownloadProgress`](crate::DownloadProgress) as they arrive, in bytes over
            /// all the files the store did not hold: at the start, and as a body arrives or
            /// another file is stored
            ///
            /// It fetches several files at once, in no order. Dropping the future stops the
            /// downloads where they are, and leaves stored the files already whole.
            ///
            /// # Errors
            /// As for [`store_files`](Self::store_files).
            pub async fn store_files_with_progress(
                &self,
                on_progress: impl FnMut(crate::DownloadProgress),
            ) -> Result<(), super::FileError<<R::Platform as crate::platform::Platform>::Error>>
            {
                let held = self.held();
                held.library
                    .library()
                    .store_files(held.id, held.item.files(), on_progress)
                    .await
            }

            /// each file the account lists for it that the store does not hold, which
            /// [`store_files`](Self::store_files) would fetch
            ///
            /// A synced library shows its name, place, tags and settings offline without its
            /// `.metadata` and `.content` in the store, so those are listed until they are
            /// stored; [`EntryFile::bytes`] and an archive read their bytes.
            ///
            /// # Errors
            /// As for [`local_size_bytes`](Self::local_size_bytes).
            pub async fn unstored_files(
                &self,
            ) -> Result<
                impl ExactSizeIterator<Item = EntryFile<'_, R>>,
                super::FileError<<R::Platform as crate::platform::Platform>::Error>,
            > {
                let held = self.held();
                let library = held.library.library();
                let unstored = library.unstored(held.id, held.item.files()).await?;
                Ok(unstored.into_iter().map(|file| EntryFile::of(held, file)))
            }

            /// the size in bytes of the files the account listed for it as it was handed out,
            /// its body among them, that the store holds;
            /// [`unstored_files`](Self::unstored_files) lists the rest
            ///
            /// # Errors
            /// [`FileError::NotHeld`](super::FileError::NotHeld) if it was purged, and
            /// [`FileError::Store`](super::FileError::Store) if the store fails; it fetches
            /// nothing, so never fails with [`FileError::Account`](super::FileError::Account).
            pub async fn local_size_bytes(
                &self,
            ) -> Result<u64, super::FileError<<R::Platform as crate::platform::Platform>::Error>>
            {
                let held = self.held();
                held.library
                    .library()
                    .local_size_bytes(held.id, held.item.files())
                    .await
            }
        }
    };
}

item_methods!(Document);
item_methods!(Folder);
item_methods!(Template);
item_methods!(Entry);

/// the tags of a document and a folder, which a template has none of
macro_rules! tag_methods {
    ($object:ident) => {
        impl<R> $object<R> {
            /// the tags, with the edits not yet sent
            pub fn tags(&self) -> impl Iterator<Item = &str> {
                self.held().tags()
            }

            /// the tags its `.content` held as the account last listed it, without the edits
            /// not yet sent
            pub fn account_tags(&self) -> impl Iterator<Item = &str> {
                self.held().item.tags()
            }
        }

        impl<R: LibraryRef + Clone> $object<R> {
            /// add the tag `name`, unless it has it, and return it as it is now
            ///
            /// # Errors
            /// [`ContentError::NotHeld`](super::ContentError::NotHeld) if it was purged,
            /// [`ContentError::WrongContent`](super::ContentError::WrongContent) if its
            /// `.content` is not of its kind, [`ContentError::Copy`](super::ContentError::Copy)
            /// if the edits to it cannot be read, and
            /// [`ContentError::Store`](super::ContentError::Store) if the store fails.
            pub async fn add_tag(&self, name: &str) -> ContentResult<Self, R::Platform> {
                let held = self.held();
                let library = held.library.library();
                let tree = library.add_tag(held.id, name).await?;
                Ok(self.refreshed(tree)?)
            }

            /// remove the tag `name`, and return it as it is now
            ///
            /// # Errors
            /// As for [`add_tag`](Self::add_tag).
            pub async fn remove_tag(&self, name: &str) -> ContentResult<Self, R::Platform> {
                let held = self.held();
                let library = held.library.library();
                let tree = library.remove_tag(held.id, name).await?;
                Ok(self.refreshed(tree)?)
            }
        }
    };
}

tag_methods!(Document);
tag_methods!(Folder);

impl<R> Entry<R> {
    /// the tags, with the edits not yet sent, none for a template
    pub fn tags(&self) -> impl Iterator<Item = &str> {
        self.held().tags()
    }

    /// the tags its `.content` held as the account last listed it, without the edits not yet
    /// sent, none for a template
    pub fn account_tags(&self) -> impl Iterator<Item = &str> {
        self.held().item.tags()
    }
}

/// purging an item with what is inside it
macro_rules! purge_all {
    ($object:ident) => {
        impl<R: LibraryRef> $object<R> {
            /// remove it and everything inside it from the account for good, and return the
            /// ids of the items queued to purge, its own included
            ///
            /// What is inside is noted now, from where the library has each item, so a parent
            /// cycle through it is taken along. The sync purges what of that is still inside
            /// it then: an item another device moves out meanwhile is kept, its purge reported
            /// as a lost edit with [`LostReason::MovedOut`](super::LostReason::MovedOut), and
            /// one it moves in is not purged and becomes [stray](Top::Stray). An item whose
            /// folder in between another device purges meanwhile is no longer inside: it is
            /// kept and becomes [stray](Top::Stray), its purge reported with
            /// [`LostReason::FolderPurged`](super::LostReason::FolderPurged).
            ///
            /// # Errors
            /// [`NotHeld`] if it was purged.
            pub fn purge_all(
                &self,
            ) -> Result<impl ExactSizeIterator<Item = ItemId> + use<R>, NotHeld> {
                let held = self.held();
                Ok(held.library.library().purge_all(held.id)?.into_iter())
            }
        }
    };
}

purge_all!(Folder);
purge_all!(Entry);

/// what a purge of an item with what is inside it would take along
macro_rules! descendants {
    ($object:ident) => {
        impl<R: Clone> $object<R> {
            /// everything inside it, through folders, each once, as
            /// [`purge_all`](Self::purge_all) would purge it with it now
            pub fn descendants(&self) -> impl ExactSizeIterator<Item = Entry<R>> + use<R> {
                let held = self.held();
                let entries: Vec<Entry<R>> = held
                    .tree
                    .subtree(held.id)
                    .into_iter()
                    .filter(|id| *id != held.id)
                    .filter_map(|id| Entry::find(held.library.clone(), &held.tree, id))
                    .collect();
                entries.into_iter()
            }
        }
    };
}

descendants!(Folder);
descendants!(Entry);
