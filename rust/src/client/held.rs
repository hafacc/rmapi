//! an item's file read through a client, held with the client and the item's reference to
//! push back

use super::page::PageClaim;
use super::{Client, READ_CONCURRENCY};
use crate::entities::{BodyKind, DocumentRef, ItemRef, PageId, TemplateRef};
use crate::error::{
    AddError, AdoptError, AllPagesError, AlreadyOpen, CopyPagesError, OpenPageError,
    PageCountError, PageError, PullError, PushError,
};
use crate::files::edit::{CopySource, PageSlot, listed_ids};
use crate::files::page::{DeviceModel, EditError, Page, PageMut};
use crate::files::{
    ContentEditError, CopyRefused, FileName, FileRole, Metadata, PageData, PageHighlights,
    PageMetadata, PagePosition, Template,
};
use crate::kind::{self, Kind};
use crate::platform::Platform;
use futures_util::{StreamExt as _, TryStreamExt as _};
use std::borrow::Borrow;
use std::collections::HashSet;
use std::fmt::{self, Debug, Formatter};
use std::marker::PhantomData;
use std::ops::{Deref, DerefMut};
use std::sync::Arc;

mod push;
pub use push::{Batch, BatchFiles};
pub(crate) mod tracked;

use tracked::{Editable, PageRead, Tracked};

/// the result of a read through the platform `P`
type Result<T, P> = crate::error::Result<T, P>;

/// the result of a read of a page to edit through the platform `P`
type OpenResult<T, P> = std::result::Result<T, OpenPageError<<P as Platform>::Error>>;

/// the result of a read of every page to edit through the platform `P`
type AllPagesResult<T, P> = std::result::Result<T, AllPagesError<<P as Platform>::Error>>;

/// what a push does when the account's copy of a file changed since the read
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Hash)]
pub enum OnConflict {
    /// fail with `HashChanged`, leaving every file and reference as it was
    #[default]
    Fail,
    /// read the account's copy, merge the edits onto it as the file's `merge` does, and push
    /// that, up to [`ClientOptions::max_generation_retries`](crate::ClientOptions::max_generation_retries)
    /// times
    Merge,
}

/// a file a [`ClientFile`] holds: an item's [`Metadata`], `.content`, a template's
/// [`Template`], a [`Page`], or a document's [`PageData`], [`PageMetadata`] or
/// [`PageHighlights`]
pub trait HeldFile: tracked::Held {
    /// what the file's `merge` returns
    type Merged;
    /// what [`ClientFile::into_inner`] gives back for a reference of kind `K`: the item's
    /// reference and the file, with the page's id between them for a file of one page
    type Inner<K: Kind>;
}

/// a reference to a client, which is a `&Client` or an `Arc` of one
pub trait ClientRef: sealed::ClientRef {
    /// the client's platform
    type Platform: Platform;

    /// the client
    fn client(&self) -> &Client<Self::Platform>;
}

impl<P: Platform, R: Deref<Target = Client<P>>> sealed::ClientRef for R {}

impl<P: Platform, R: Deref<Target = Client<P>>> ClientRef for R {
    type Platform = P;

    fn client(&self) -> &Client<P> {
        self
    }
}

/// an item's file read through a client, with the client and the item's reference, to edit
/// and [`push`](Self::push) back
///
/// [`ClientFiles`] reads one: a [`ClientMetadata`], [`ClientContent`] or [`ClientTemplate`]
/// holds an item's `.metadata`, `.content` or a template's `.template`, a [`ClientPage`] a
/// page, and a [`ClientPageData`], [`ClientPageMetadata`] or [`ClientHighlights`] a
/// document's `.pagedata`, a page's layer names or its highlights. `R` is the client it
/// holds, a `&Client` or an `Arc<Client>`.
///
/// It reads as the file it holds, which it dereferences to, and edits with the file's
/// setters, but for a page, which [`edit`](ClientPage::edit) edits as the client's install
/// id. [`push`](Self::push) writes the edits and moves the reference and the file as read on
/// to what was written, [`pull`](Self::pull) merges the edits onto the account's newer copy,
/// and a [`Batch`](crate::Batch) does so for many files at once.
/// [`merge`](Self::merge) merges a newer copy in as the file's own merge does, and
/// [`into_inner`](Self::into_inner) gives the reference and the file back, for the client's
/// `put_*` calls.
///
/// # Examples
///
/// ```
/// # #[cfg(feature = "native")]
/// # async fn example(
/// #     api: rmapi::Client<rmapi::platform::native::NativePlatform>,
/// #     item: rmapi::ItemRef,
/// # ) -> Result<(), Box<dyn std::error::Error>> {
/// use rmapi::{ClientFiles, OnConflict};
///
/// let mut metadata = api.metadata(item).await?;
/// metadata.set_starred(true);
/// let item = metadata.push(OnConflict::Merge).await?;
/// # Ok(())
/// # }
/// ```
pub struct ClientFile<R: ClientRef, F: HeldFile, K: Kind = kind::Any> {
    client: R,
    tracked: Tracked<F>,
    kind: PhantomData<fn() -> K>,
    #[expect(
        dead_code,
        reason = "kept for its drop, which lets a page be read again"
    )]
    hold: F::Hold,
}

/// an item's `.content` read through a client, of the type of its kind `K`
pub type ClientContent<R, K = kind::Any> = ClientFile<R, <K as Kind>::Content, K>;

/// an item's `.metadata` read through a client
pub type ClientMetadata<R, K = kind::Any> = ClientFile<R, Metadata, K>;

/// a template's `.template` read through a client
pub type ClientTemplate<R> = ClientFile<R, Template, kind::Template>;

/// a page of a document read through a client, which edits it as the client's install id
///
/// The client holds one copy of a page at a time, and asking for another while this one
/// lives fails with [`AlreadyOpen`]. Once the client has edited a page, the page's
/// [`authors`](Page::authors) list the client's id, so a caller can read it and edit a copy
/// as the client with [`Page::edit_as`]. The hold guards against mistakes, not intent.
///
/// # Examples
///
/// ```
/// # #[cfg(feature = "native")]
/// # async fn example(
/// #     api: rmapi::Client<rmapi::platform::native::NativePlatform>,
/// #     item: rmapi::DocumentRef,
/// #     id: rmapi::PageId,
/// #     line: rmapi::files::page::EncodedStroke<'_>,
/// # ) -> Result<(), Box<dyn std::error::Error>> {
/// use rmapi::files::page::{At, DeviceModel};
/// use rmapi::{ClientFiles, OnConflict};
///
/// let mut page = match api.page(item, id).await? {
///     Some(read) => read,
///     None => api.blank_page(item, id, DeviceModel::Rm110)?,
/// };
/// page.edit()?.drawing_layer()?.add_stroke(At::End, &line)?;
/// page.push(OnConflict::Merge).await?;
/// # Ok(())
/// # }
/// ```
///
/// It cannot be edited as another install id.
///
/// ```compile_fail,E0596
/// # fn example(
/// #     mut page: rmapi::ClientPage<&rmapi::Client<rmapi::platform::native::NativePlatform>>,
/// #     other: rmapi::files::page::InstallId,
/// # ) {
/// let _edit = page.edit_as(other);
/// # }
/// ```
pub type ClientPage<R> = ClientFile<R, Page, kind::Document>;

/// a document's `.pagedata`, the template name of each page, read through a client
///
/// A document without one reads as one that names no template.
pub type ClientPageData<R> = ClientFile<R, PageData, kind::Document>;

/// a page's layer names read through a client
///
/// A page without them reads as one with no layers.
pub type ClientPageMetadata<R> = ClientFile<R, PageMetadata, kind::Document>;

/// a page's highlights read through a client
///
/// A page without them reads as one with none.
pub type ClientHighlights<R> = ClientFile<R, PageHighlights, kind::Document>;

impl<R: ClientRef, F: HeldFile, K: Kind> ClientFile<R, F, K> {
    /// `file`, the file of `item` read as `read`, held with `client`
    pub(crate) const fn new(
        client: R,
        item: ItemRef<K>,
        file: F,
        read: F::Read,
        hold: F::Hold,
    ) -> Self {
        Self {
            client,
            tracked: Tracked {
                item: item.untyped(),
                file,
                read,
                copied: Vec::new(),
            },
            kind: PhantomData,
            hold,
        }
    }

    /// the item's reference, as of the read or the last push or pull
    #[must_use]
    pub const fn item(&self) -> ItemRef<K> {
        ItemRef::assume_of(self.tracked.item)
    }

    /// the item's reference and the file, with the page's id between them for a page, its
    /// layer names or its highlights, no longer held with the client
    #[must_use]
    pub fn into_inner(self) -> F::Inner<K> {
        F::into_inner(
            ItemRef::assume_of(self.tracked.item),
            self.tracked.read,
            self.tracked.file,
        )
    }

    /// merge `newer`, a newer copy of the file, in, as the file's own `merge` does, and
    /// return what that returns
    ///
    /// Once merged, `newer` is the copy read, so a [`push`](Self::push) checks the account's
    /// copy against it, and the item's reference stays as it was.
    pub fn merge(&mut self, newer: &F) -> F::Merged {
        self.tracked.file.merge_held(&mut self.tracked.read, newer)
    }
}

impl<R: ClientRef, F: HeldFile, K: Kind> ClientFile<R, F, K> {
    /// write the file's edits, and return the item's new reference
    ///
    /// It writes as a [`Batch`](crate::Batch) does with this file alone: the file and the item's
    /// `.metadata`, dated now, in one root write, as long as the account's copy of the file
    /// is still the one read. It then holds the new reference, and what was written as read.
    /// A file with no edits writes nothing and succeeds, whatever the account holds, and
    /// stays as it was.
    ///
    /// # Errors
    /// As for [`Batch::push`](crate::Batch::push); a failed push leaves the file and its reference as they
    /// were.
    pub async fn push(
        &mut self,
        on_conflict: OnConflict,
    ) -> std::result::Result<ItemRef<K>, PushError<<R::Platform as Platform>::Error, K>> {
        let file = F::tracked_mut(&mut self.tracked);
        self.client
            .client()
            .push_tracked(vec![file], on_conflict)
            .await
            .map_err(PushError::retyped)?;
        Ok(self.item())
    }

    /// read the account's copy of the file and merge the edits onto it, as the file's
    /// `merge` does, to hold as read with the item's reference as the account lists it now
    ///
    /// # Errors
    /// As for [`Batch::pull`](crate::Batch::pull); a failed pull leaves the file and its reference as they
    /// were.
    pub async fn pull(
        &mut self,
    ) -> std::result::Result<(), PullError<<R::Platform as Platform>::Error>> {
        let file = F::tracked_mut(&mut self.tracked);
        self.client.client().pull_tracked(vec![file]).await
    }
}

impl<R: ClientRef> ClientContent<R, kind::Document> {
    /// set an EPUB's page ids to `count`, keeping the ids it lists in order, as
    /// [`DocumentContent::set_pages`](crate::files::DocumentContent::set_pages) sets them,
    /// after reading the item's file list to check it has no PDF
    ///
    /// # Errors
    /// [`PageCountError::Account`] if the file list could not be read, and
    /// [`PageCountError::Edit`] with [`ContentEditError::HasPdf`] if the document has a PDF,
    /// [`ContentEditError::NotEpub`] if it is not an EPUB, and
    /// [`ContentEditError::HasPageList`] if its `.content` has `cPages`; the `.content` is
    /// then left as it was.
    pub async fn set_page_count(
        &mut self,
        count: u32,
    ) -> std::result::Result<&mut Self, PageCountError<<R::Platform as Platform>::Error>> {
        let files = self
            .client
            .client()
            .raw
            .item_index(self.tracked.item)
            .await?;
        if files.role(FileRole::Body(BodyKind::Pdf)).is_some() {
            Err(ContentEditError::HasPdf.into())
        } else {
            self.tracked.file.set_page_count(count)?;
            Ok(self)
        }
    }
}

impl<R: ClientRef + Clone> ClientContent<R, kind::Document> {
    /// copy the pages `pages` of `source` to the start or end of this document, in that order,
    /// and return the copies
    ///
    /// Each copy gets a new id, its source's `.rm` file, layer names, tags and `cPages`
    /// settings, among them its template; [`PageCopies`] says how they land. A version 3 or 5
    /// page is copied too, which a library refuses. `source` is read as it was read or pulled,
    /// with its unpushed edits for the settings and tags, and through its own client for the
    /// `.rm` files and layer names, and is left as it is. To copy within one document, read its
    /// `.content` twice and copy from one into the other.
    ///
    /// A cut from another document is the copy followed by
    /// [`delete_page`](crate::files::DocumentContent::delete_page) on `source`, pushed in the
    /// same [`Batch`](crate::Batch) as this and the copies. Within one document,
    /// [`move_page`](crate::files::DocumentContent::move_page) keeps the page's id and copies
    /// nothing; to copy and delete there, delete on this `.content`, as a batch refuses two
    /// copies of one file.
    ///
    /// # Errors
    /// [`CopyPagesError::Account`] if the source's file list, a `.rm` file or a page's layer
    /// names could not be read or are not what they should be, and [`CopyPagesError::Refused`]
    /// with
    /// [`CopyRefused::PageNotFound`] if `source` does not list a page,
    /// [`CopyRefused::FileBacked`] for a page that shows a page of the source's PDF or
    /// EPUB, which the tablet does not copy either, and [`CopyRefused::Target`] if this
    /// document's page list cannot be edited. A copy that fails or is dropped leaves the
    /// `.content` as it was.
    pub async fn copy_pages<S: ClientRef<Platform = R::Platform>>(
        &mut self,
        source: &ClientContent<S, kind::Document>,
        pages: impl IntoIterator<Item = impl Borrow<PageId>>,
        position: PagePosition,
    ) -> std::result::Result<PageCopies<R>, CopyPagesError<<R::Platform as Platform>::Error>> {
        self.copy_into(source, pages, position.into()).await
    }

    /// copy the pages `pages` of `source` right after the page `after` of this document, in
    /// that order, and return the copies
    ///
    /// A later page with the same `idx` as `after` moves too, so it comes after the copies.
    ///
    /// # Errors
    /// As for [`copy_pages`](Self::copy_pages), and [`CopyRefused::Target`] with
    /// [`DocumentEditError::PageNotFound`](crate::files::DocumentEditError::PageNotFound) if
    /// this document does not list `after`.
    pub async fn copy_pages_after<S: ClientRef<Platform = R::Platform>>(
        &mut self,
        source: &ClientContent<S, kind::Document>,
        pages: impl IntoIterator<Item = impl Borrow<PageId>>,
        after: PageId,
    ) -> std::result::Result<PageCopies<R>, CopyPagesError<<R::Platform as Platform>::Error>> {
        self.copy_into(source, pages, PageSlot::After(after)).await
    }

    async fn copy_into<S: ClientRef<Platform = R::Platform>>(
        &mut self,
        source: &ClientContent<S, kind::Document>,
        pages: impl IntoIterator<Item = impl Borrow<PageId>>,
        at: PageSlot,
    ) -> std::result::Result<PageCopies<R>, CopyPagesError<<R::Platform as Platform>::Error>> {
        let item = self.item();
        let from = source.item();
        let pages: Vec<PageId> = pages.into_iter().map(|page| *page.borrow()).collect();
        let mut copies = Vec::with_capacity(pages.len());
        let mut claims = Vec::with_capacity(pages.len());
        let origin = CopySource::new(from.id(), source.fields());
        let mut taken = listed_ids(self.fields());
        for page in &pages {
            let (new, claim) = self.fresh_page(&mut taken);
            copies.push(origin.copy(*page, new)?);
            claims.push(claim);
        }
        // refused before anything is read, and kept only once every page is
        let mut edited = self.tracked.file.clone();
        edited
            .copy_pages(&copies, at)
            .map_err(|error| CopyRefused::Target {
                id: item.id(),
                error,
            })?;
        let reader = source.client.client();
        let index = reader.raw.item_index(from.untyped()).await?;
        let read = async |page: PageId| {
            let ink = match index.get(&FileName::Page(page)) {
                Some(file) => {
                    let bytes = reader.raw.blob(file).await?;
                    Some(super::files::read_page(from, page, &bytes)?)
                }
                None => None,
            };
            let layers = match index.get(&FileName::PageMetadata(page)) {
                Some(file) => {
                    let bytes = reader.raw.blob(file).await?;
                    Some(<PageMetadata as tracked::Sidecar>::read_file(
                        file, &bytes, 0,
                    )?)
                }
                None => None,
            };
            Ok::<_, crate::Error<<R::Platform as Platform>::Error>>((ink, layers))
        };
        let reads: Vec<_> = pages.iter().map(|page| read(*page)).collect();
        let sources: Vec<_> = futures_util::stream::iter(reads)
            .buffered(READ_CONCURRENCY)
            .try_collect()
            .await?;
        self.tracked.file = edited;
        let ids = copies.iter().map(|copy| copy.page).collect();
        let mut held = Vec::with_capacity(copies.len());
        let mut page_metadata = Vec::new();
        for ((copy, claim), (ink, layers)) in copies.iter().zip(claims).zip(sources) {
            if let Some(ink) = ink {
                self.tracked.copied.push(copy.page);
                held.push(held_page(
                    self.client.clone(),
                    item,
                    (copy.page, None),
                    ink,
                    claim,
                ));
            }
            if let Some(layers) = layers {
                let file = layers.copied();
                page_metadata.push(ClientFile::new(
                    self.client.clone(),
                    item,
                    file,
                    copy.page,
                    (),
                ));
            }
        }
        Ok(PageCopies {
            ids,
            pages: held,
            page_metadata,
        })
    }

    /// a new page id not in `taken` that the client holds no copy of, held and added to `taken`
    fn fresh_page(&self, taken: &mut HashSet<PageId>) -> (PageId, PageClaim) {
        loop {
            let page = PageId::mint();
            if !taken.insert(page) {
                continue;
            }
            if let Ok(claim) = self.client.client().claim_one(self.item().id(), page) {
                return (page, claim);
            }
        }
    }
}

/// the copies [`ClientContent::copy_pages`](ClientFile::copy_pages) made: their new ids, a
/// [`ClientPage`] of each whose source has a `.rm` file, and a [`ClientPageMetadata`] of each
/// whose source has layer names, as a version 3 or 5 page has
///
/// Push it whole beside the `.content` that lists the copies, through
/// [`Client::push_all`](crate::Client::push_all) or [`Batch::add`](crate::Batch::add), so the
/// list, the ink and the layer names land in one root write. Pushed without the `.content` it
/// is refused, as the account does not list the copies yet, and a `.content` pushed without
/// the `.rm` files of the copies it lists is refused with
/// [`PushError::CopyNotPushed`], as those copies would show blank.
///
/// # Examples
///
/// ```no_run
/// # #[cfg(feature = "native")]
/// # async fn example(
/// #     api: rmapi::Client<rmapi::platform::native::NativePlatform>,
/// #     from: rmapi::DocumentRef,
/// #     to: rmapi::DocumentRef,
/// #     page: rmapi::PageId,
/// # ) -> Result<(), Box<dyn std::error::Error>> {
/// use rmapi::files::PagePosition;
/// use rmapi::{ClientFiles as _, OnConflict};
///
/// let source = api.content(from).await?;
/// let mut target = api.content(to).await?;
/// let mut copies = target.copy_pages(&source, [page], PagePosition::End).await?;
/// api.push_all((&mut target, &mut copies), OnConflict::Merge).await?;
/// # Ok(())
/// # }
/// ```
#[derive(Debug)]
#[non_exhaustive]
#[must_use = "the copies' pages land only when pushed with the `.content`"]
pub struct PageCopies<R: ClientRef> {
    /// the copies' new ids, in the order of the pages copied
    pub ids: Box<[PageId]>,
    /// the page of each copy whose source has a `.rm` file, such as to draw on before the push
    pub pages: Vec<ClientPage<R>>,
    /// the layer names of each copy whose source has them
    pub page_metadata: Vec<ClientPageMetadata<R>>,
}

impl<R: ClientRef> ClientPage<R> {
    /// the page's id
    #[must_use]
    pub const fn id(&self) -> PageId {
        self.tracked.read.id
    }

    /// the page to edit as the client's install id
    ///
    /// # Errors
    /// As for [`Page::edit_as`].
    pub fn edit(&mut self) -> std::result::Result<PageMut<'_>, EditError> {
        let install = self.client.client().raw.install();
        self.tracked.file.edit_as(install)
    }
}

impl<R: ClientRef> ClientPageMetadata<R> {
    /// the page's id
    #[must_use]
    pub const fn id(&self) -> PageId {
        self.tracked.read
    }
}

impl<R: ClientRef> ClientHighlights<R> {
    /// the page's id
    #[must_use]
    pub const fn id(&self) -> PageId {
        self.tracked.read
    }
}

impl<R: ClientRef, F: HeldFile, K: Kind> Deref for ClientFile<R, F, K> {
    type Target = F;

    fn deref(&self) -> &F {
        &self.tracked.file
    }
}

impl<R: ClientRef, F: HeldFile + Editable, K: Kind> DerefMut for ClientFile<R, F, K> {
    fn deref_mut(&mut self) -> &mut F {
        &mut self.tracked.file
    }
}

impl<R: ClientRef> Borrow<Page> for ClientPage<R> {
    fn borrow(&self) -> &Page {
        &self.tracked.file
    }
}

impl<R: ClientRef, F: HeldFile + Debug, K: Kind> Debug for ClientFile<R, F, K> {
    fn fmt(&self, formatter: &mut Formatter<'_>) -> fmt::Result {
        formatter
            .debug_struct("ClientFile")
            .field("item", &self.tracked.item)
            .field("name", &F::file_name(&self.tracked.read))
            .field("file", &self.tracked.file)
            .finish_non_exhaustive()
    }
}

/// what a [`Batch`](crate::Batch) takes: a `&mut` to any [`ClientFile`] of a client of the
/// platform `P`, or to the [`PageCopies`] a copy made
pub trait BatchFile<'files, P: Platform>: sealed::BatchFile<'files, P> {}

impl<'files, R: ClientRef, F: HeldFile, K: Kind> sealed::BatchFile<'files, R::Platform>
    for &'files mut ClientFile<R, F, K>
{
    fn add_to(self, batch: &mut Batch<'files, R::Platform>) -> std::result::Result<(), AddError> {
        let ClientFile {
            client, tracked, ..
        } = self;
        batch.add_file(client.client(), F::tracked_mut(tracked))
    }
}

impl<'files, R: ClientRef, F: HeldFile, K: Kind> BatchFile<'files, R::Platform>
    for &'files mut ClientFile<R, F, K>
{
}

impl<'files, R: ClientRef> sealed::BatchFile<'files, R::Platform> for &'files mut PageCopies<R> {
    fn add_to(self, batch: &mut Batch<'files, R::Platform>) -> std::result::Result<(), AddError> {
        batch
            .extend(self.pages.iter_mut())?
            .extend(self.page_metadata.iter_mut())?;
        Ok(())
    }
}

impl<'files, R: ClientRef> BatchFile<'files, R::Platform> for &'files mut PageCopies<R> {}

/// the methods that read an item's files to edit and push back, and follow the account's
/// syncs
///
/// Called on a `&Client`, a method hands out files that borrow it, such as a
/// `ClientContent<&Client<P>>`. Called on an `&Arc<Client>`, it hands out files that hold a
/// clone of the `Arc`, such as a `ClientContent<Arc<Client<P>>>`, which can outlive the
/// borrow and move to another task.
///
/// # Examples
///
/// ```no_run
/// # #[cfg(feature = "native")]
/// # async fn example(
/// #     api: rmapi::Client<rmapi::platform::native::NativePlatform>,
/// #     item: rmapi::DocumentRef,
/// # ) -> Result<(), Box<dyn std::error::Error>> {
/// use rmapi::files::PagePosition;
/// use rmapi::{ClientFiles, OnConflict};
/// use std::sync::Arc;
///
/// let mut content = api.content(item).await?;
/// content.add_tag("read");
/// content.push(OnConflict::Merge).await?;
///
/// let shared = Arc::new(api);
/// let mut content = (&shared).content(item).await?;
/// let task = tokio::spawn(async move {
///     content.add_page(PagePosition::End)?;
///     content.push(OnConflict::Merge).await?;
///     Ok::<_, Box<dyn std::error::Error + Send + Sync>>(())
/// });
/// # Ok(())
/// # }
/// ```
pub trait ClientFiles: sealed::ClientFiles + Sized {
    /// the client's platform
    type Platform: Platform;
    /// what each file holds: the `&Client` or the `Arc<Client>`
    type Ref: ClientRef<Platform = Self::Platform> + Clone;

    /// an item's `.metadata` as the account holds it
    ///
    /// # Errors
    /// [`Error::Validation`](crate::Error::Validation) if the item has none or it is not a
    /// `.metadata`.
    fn metadata<K: Kind>(
        self,
        item: ItemRef<K>,
    ) -> impl Future<Output = Result<ClientMetadata<Self::Ref, K>, Self::Platform>>;

    /// an item's `.content`, of its kind's type, where a folder with none has no tags
    ///
    /// It also reads the item's `.metadata`, whose date is when the `.content` read was made,
    /// for a merge. Its new page ids are drawn from the platform's random bytes.
    ///
    /// # Errors
    /// [`Error::Validation`](crate::Error::Validation) if a document or template has none,
    /// or it is not a `.content` of the item's kind, or the item has no `.metadata`.
    fn content<K: Kind>(
        self,
        item: ItemRef<K>,
    ) -> impl Future<Output = Result<ClientContent<Self::Ref, K>, Self::Platform>>;

    /// a template's definition, its `.template`, read as of the date of its `.metadata`
    ///
    /// Its name is the item's: a write keeps the two the same, so a
    /// [`rename`](Client::rename) names the definition too, a push of a definition with a
    /// new name renames the item, and a push of one with its name as read takes the item's
    /// name, which a rename since the read may have changed.
    ///
    /// # Errors
    /// [`Error::Validation`](crate::Error::Validation) if it has none or it is not a
    /// template definition.
    fn template(
        self,
        item: TemplateRef,
    ) -> impl Future<Output = Result<ClientTemplate<Self::Ref>, Self::Platform>>;

    /// one page of a document to edit as this client, or `None` if it was never drawn on
    ///
    /// # Errors
    /// [`OpenPageError::AlreadyOpen`] if the client holds a copy of the page,
    /// [`OpenPageError::PageNotFound`] if the document does not list `page`, and
    /// [`Error::Validation`](crate::Error::Validation) if the page's file is not a `.rm`
    /// page.
    fn page(
        self,
        item: DocumentRef,
        page: PageId,
    ) -> impl Future<Output = OpenResult<Option<ClientPage<Self::Ref>>, Self::Platform>>;

    /// every drawn page of a document, in page order
    ///
    /// # Errors
    /// [`AllPagesError::AlreadyOpen`] if the client holds a copy of a page, and
    /// [`Error::Validation`](crate::Error::Validation) if a page's file is not a `.rm` page.
    fn all_pages(
        self,
        item: DocumentRef,
    ) -> impl Future<Output = AllPagesResult<Vec<ClientPage<Self::Ref>>, Self::Platform>>;

    /// `value`, to edit as this client's install id as page `page` of `item`, which a push
    /// writes once the account has no copy of it, or merges onto the account's
    ///
    /// # Errors
    /// [`AdoptError`], which gives `value` back, if the client holds a copy of the page.
    fn adopt(
        self,
        item: DocumentRef,
        page: PageId,
        value: Page,
    ) -> std::result::Result<ClientPage<Self::Ref>, AdoptError>;

    /// a new page as the tablet `model` makes it, to edit as this client's install id
    ///
    /// `page` is a page the document lists, or one a `.content` pushed with it lists, such
    /// as the id [`DocumentContent::add_page`](crate::files::DocumentContent::add_page) returned.
    ///
    /// # Errors
    /// [`AlreadyOpen`] if the client holds a copy of the page.
    fn blank_page(
        self,
        item: DocumentRef,
        page: PageId,
        model: DeviceModel,
    ) -> std::result::Result<ClientPage<Self::Ref>, AlreadyOpen>;

    /// the template name of each page, from `.pagedata`
    ///
    /// # Errors
    /// [`Error::Validation`](crate::Error::Validation) if it is not text.
    fn page_data(
        self,
        item: DocumentRef,
    ) -> impl Future<Output = Result<ClientPageData<Self::Ref>, Self::Platform>>;

    /// one page's layer names
    ///
    /// # Errors
    /// [`PageError::PageNotFound`] if the document does not list `page`.
    fn page_metadata(
        self,
        item: DocumentRef,
        page: PageId,
    ) -> impl Future<
        Output = std::result::Result<
            ClientPageMetadata<Self::Ref>,
            PageError<<Self::Platform as Platform>::Error>,
        >,
    >;

    /// the layer names of every page that has them, in page order
    ///
    /// # Errors
    /// [`Error::Validation`](crate::Error::Validation) if a page's file is not page metadata.
    fn all_page_metadata(
        self,
        item: DocumentRef,
    ) -> impl Future<Output = Result<Vec<ClientPageMetadata<Self::Ref>>, Self::Platform>>;

    /// the highlights of one page
    ///
    /// # Errors
    /// [`PageError::PageNotFound`] if the document does not list `page`.
    fn highlights(
        self,
        item: DocumentRef,
        page: PageId,
    ) -> impl Future<
        Output = std::result::Result<
            ClientHighlights<Self::Ref>,
            PageError<<Self::Platform as Platform>::Error>,
        >,
    >;

    /// the highlights of every page that has them, in page order
    ///
    /// # Errors
    /// [`Error::Validation`](crate::Error::Validation) if a page's file is not highlights.
    fn all_highlights(
        self,
        item: DocumentRef,
    ) -> impl Future<Output = Result<Vec<ClientHighlights<Self::Ref>>, Self::Platform>>;

    /// the account's sync notifications
    fn notifications(self) -> crate::notifications::Notifications<Self::Ref>;
}

/// the methods of [`ClientFiles`], over the files' reference `$reference` to the client
macro_rules! file_methods {
    ($client:ident => $reference:expr) => {
        fn metadata<K: Kind>(
            $client,
            item: ItemRef<K>,
        ) -> impl Future<Output = Result<ClientMetadata<Self::Ref, K>, P>> {
            read_metadata($reference, item)
        }

        fn content<K: Kind>(
            $client,
            item: ItemRef<K>,
        ) -> impl Future<Output = Result<ClientContent<Self::Ref, K>, P>> {
            read_content($reference, item)
        }

        fn template(
            $client,
            item: TemplateRef,
        ) -> impl Future<Output = Result<ClientTemplate<Self::Ref>, P>> {
            read_template($reference, item)
        }

        fn page(
            $client,
            item: DocumentRef,
            page: PageId,
        ) -> impl Future<
            Output = std::result::Result<Option<ClientPage<Self::Ref>>, OpenPageError<P::Error>>,
        > {
            read_page($reference, item, page)
        }

        fn all_pages(
            $client,
            item: DocumentRef,
        ) -> impl Future<
            Output = std::result::Result<Vec<ClientPage<Self::Ref>>, AllPagesError<P::Error>>,
        > {
            read_all_pages($reference, item)
        }

        fn adopt(
            $client,
            item: DocumentRef,
            page: PageId,
            value: Page,
        ) -> std::result::Result<ClientPage<Self::Ref>, AdoptError> {
            match $client.client().claim_one(item.id(), page) {
                Ok(claim) => Ok(held_page($reference, item, (page, None), value, claim)),
                Err(open) => Err(AdoptError {
                    open,
                    value: Box::new(value),
                }),
            }
        }

        fn blank_page(
            $client,
            item: DocumentRef,
            page: PageId,
            model: DeviceModel,
        ) -> std::result::Result<ClientPage<Self::Ref>, AlreadyOpen> {
            let claim = $client.client().claim_one(item.id(), page)?;
            Ok(held_page($reference, item, (page, None), Page::blank(model), claim))
        }

        fn page_data(
            $client,
            item: DocumentRef,
        ) -> impl Future<Output = Result<ClientPageData<Self::Ref>, P>> {
            read_page_data($reference, item)
        }

        fn page_metadata(
            $client,
            item: DocumentRef,
            page: PageId,
        ) -> impl Future<
            Output = std::result::Result<ClientPageMetadata<Self::Ref>, PageError<P::Error>>,
        > {
            read_page_file($reference, item, page, FileName::PageMetadata(page))
        }

        fn all_page_metadata(
            $client,
            item: DocumentRef,
        ) -> impl Future<Output = Result<Vec<ClientPageMetadata<Self::Ref>>, P>> {
            read_all_page_files($reference, item, FileName::PageMetadata)
        }

        fn highlights(
            $client,
            item: DocumentRef,
            page: PageId,
        ) -> impl Future<
            Output = std::result::Result<ClientHighlights<Self::Ref>, PageError<P::Error>>,
        > {
            read_page_file($reference, item, page, FileName::Highlights(page))
        }

        fn all_highlights(
            $client,
            item: DocumentRef,
        ) -> impl Future<Output = Result<Vec<ClientHighlights<Self::Ref>>, P>> {
            read_all_page_files($reference, item, FileName::Highlights)
        }

        fn notifications($client) -> crate::notifications::Notifications<Self::Ref> {
            crate::notifications::Notifications::new($reference)
        }
    };
}

impl<P: Platform> sealed::ClientFiles for &Client<P> {}

impl<'client, P: Platform> ClientFiles for &'client Client<P> {
    type Platform = P;
    type Ref = &'client Client<P>;

    file_methods!(self => self);
}

impl<P: Platform> sealed::ClientFiles for &Arc<Client<P>> {}

impl<P: Platform> ClientFiles for &Arc<Client<P>> {
    type Platform = P;
    type Ref = Arc<Client<P>>;

    file_methods!(self => Arc::clone(self));
}

/// an item's `.metadata`, held with `client`
async fn read_metadata<R: ClientRef, K: Kind>(
    client: R,
    item: ItemRef<K>,
) -> Result<ClientMetadata<R, K>, R::Platform> {
    let file = client.client().metadata_of(item).await?;
    Ok(ClientFile::new(client, item, file, (), ()))
}

/// an item's `.content`, held with `client`
async fn read_content<R: ClientRef, K: Kind>(
    client: R,
    item: ItemRef<K>,
) -> Result<ClientContent<R, K>, R::Platform> {
    let file = client.client().content_of(item).await?;
    Ok(ClientFile::new(client, item, file, (), ()))
}

/// a template's `.template`, held with `client`
async fn read_template<R: ClientRef>(
    client: R,
    item: TemplateRef,
) -> Result<ClientTemplate<R>, R::Platform> {
    let file = client.client().template_of(item).await?;
    Ok(ClientFile::new(client, item, file, (), ()))
}

/// one page, held with `client`
async fn read_page<R: ClientRef>(
    client: R,
    item: DocumentRef,
    page: PageId,
) -> std::result::Result<Option<ClientPage<R>>, OpenPageError<<R::Platform as Platform>::Error>> {
    let claim = client.client().claim_one(item.id(), page)?;
    match client.client().account_page_read(item, page).await? {
        Some((value, hash)) => Ok(Some(held_page(
            client,
            item,
            (page, Some(hash)),
            value,
            claim,
        ))),
        None => Ok(None),
    }
}

/// every drawn page, each held with `client`
async fn read_all_pages<R: ClientRef + Clone>(
    client: R,
    item: DocumentRef,
) -> std::result::Result<Vec<ClientPage<R>>, AllPagesError<<R::Platform as Platform>::Error>> {
    let core = client.client();
    let drawn = core.drawn_files(item).await?;
    let claims = core.claim(item.id(), drawn.iter().map(|(page, _)| *page))?;
    let hashes: Vec<_> = drawn.iter().map(|(_, file)| file.hash).collect();
    let pages = core.drawn_bytes(drawn).await?;
    pages
        .into_iter()
        .zip(hashes)
        .zip(claims)
        .map(|(((page, bytes), hash), claim)| {
            let value = super::files::read_page(item, page, &bytes)?;
            Ok(held_page(
                client.clone(),
                item,
                (page, Some(hash)),
                value,
                claim,
            ))
        })
        .collect()
}

/// `value`, page `id` of `item` read from bytes of the hash `hash`, held with `client` by
/// `claim`
fn held_page<R: ClientRef>(
    client: R,
    item: DocumentRef,
    (id, hash): (PageId, Option<crate::entities::FileHash>),
    value: Page,
    claim: PageClaim,
) -> ClientPage<R> {
    let version = value.version();
    ClientFile::new(client, item, value, PageRead { id, hash, version }, claim)
}

/// a document's `.pagedata`, held with `client`
async fn read_page_data<R: ClientRef>(
    client: R,
    item: DocumentRef,
) -> Result<ClientPageData<R>, R::Platform> {
    let file = client
        .client()
        .sidecar(item, &FileRole::PageData.into())
        .await?;
    Ok(ClientFile::new(client, item, file, (), ()))
}

/// one page's file `name`, held with `client`
async fn read_page_file<R: ClientRef, F>(
    client: R,
    item: DocumentRef,
    page: PageId,
    name: FileName,
) -> std::result::Result<
    ClientFile<R, F, kind::Document>,
    PageError<<R::Platform as Platform>::Error>,
>
where
    F: HeldFile<Read = PageId, Hold = ()> + tracked::Sidecar,
{
    let file = client.client().page_sidecar(item, page, &name).await?;
    Ok(ClientFile::new(client, item, file, page, ()))
}

/// every page's file named by `name`, each held with `client`
async fn read_all_page_files<R: ClientRef + Clone, F>(
    client: R,
    item: DocumentRef,
    name: fn(PageId) -> FileName,
) -> Result<Vec<ClientFile<R, F, kind::Document>>, R::Platform>
where
    F: HeldFile<Read = PageId, Hold = ()> + tracked::Sidecar,
{
    let files = client.client().page_sidecars(item, name).await?;
    Ok(files
        .into_iter()
        .map(|(page, file)| ClientFile::new(client.clone(), item, file, page, ()))
        .collect())
}

#[expect(
    clippy::inline_modules,
    reason = "the sealed-trait idiom: a private module in the file of the traits it seals"
)]
pub(crate) mod sealed {
    use super::Platform;

    /// what seals [`BatchFile`](super::BatchFile), and adds what it is to a batch
    #[expect(
        unnameable_types,
        reason = "sealed: only this crate implements the trait"
    )]
    pub trait BatchFile<'files, P: Platform> {
        /// add every file it holds to `batch`, stopping at the first refused
        fn add_to(self, batch: &mut super::Batch<'files, P>) -> Result<(), crate::AddError>;
    }

    /// what seals [`BatchFiles`](super::BatchFiles), and adds the files to a batch
    #[expect(
        unnameable_types,
        reason = "sealed: only this crate implements the trait"
    )]
    pub trait BatchFiles<'files, P: Platform> {
        /// add every file to `batch`, stopping at the first refused
        fn add_to(self, batch: &mut super::Batch<'files, P>) -> Result<(), crate::AddError>;
    }

    /// what seals [`ClientRef`](super::ClientRef)
    #[expect(
        unnameable_types,
        reason = "sealed: only this crate implements the trait"
    )]
    pub trait ClientRef {}

    /// what seals [`ClientFiles`](super::ClientFiles)
    #[expect(
        unnameable_types,
        reason = "sealed: only this crate implements the trait"
    )]
    pub trait ClientFiles {}
}
