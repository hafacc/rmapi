//! the [`DocumentPage`] a document hands out, and where a page goes

use super::{Document, EntryFile};
use crate::entities::{BodyKind, DocumentKind, ItemId, ItemKind, PageId};
#[cfg(feature = "template")]
use crate::files::FileRole;
use crate::files::edit::PageSlot as Slot;
use crate::files::edit::{CopySource, PageCopy, listed_ids};
use crate::files::page::{DeviceModel, Page};
#[cfg(feature = "template")]
use crate::files::template::PageTemplate;
use crate::files::{
    Content, ContentEditError, CopyRefused, DocumentContent, FileName, PageHighlights, PagePosition,
};
use crate::library::pass::PAGE_CONCURRENCY;
use crate::library::tree::Tree;
use crate::library::{
    ContentError, ContentResult, CopyPagesError, CopyPagesResult, LibraryRef, NotHeld, OpenPage,
    OpenPageError, OpenResult, PageError, PageHighlight, PageResult, SharedContent,
};
use bytes::Bytes;
use futures_util::{StreamExt as _, TryStreamExt as _};
use std::borrow::Borrow;
use std::collections::HashMap;
use std::fmt::{self, Debug, Formatter};
use std::sync::Arc;

/// a page of a document
///
/// Get one from [`Document::pages`], [`Document::page`] or [`Document::add_page`]. A page
/// edit shows in the library at once and is sent by the next sync. It edits the document's
/// `cPages` when it has one, and else its `pages` list, as
/// [`DocumentContent::pages`] says, where a page added maps to no page in
/// `redirectionPageMap` and a page moved or deleted takes its entry with it.
///
/// A PDF or EPUB the tablet never laid out lists no page ids: its pages, as many as its
/// `.content` counts, have no [`id`](Self::id), each shows the page of its file at its
/// [`index`](Self::index), nothing is drawn on them, and an edit of one fails with
/// [`ContentEditError::NoPageList`] until [`Document::set_pages`] or
/// [`Document::set_page_count`] gives the document ids.
///
/// # Errors
/// A call fails with `PageNotFound` if the document does not list the page, which is the
/// case after it was deleted (except [`delete`](Self::delete), which succeeds again), and with
/// `NotHeld` if the document was purged. The calls on its `.content` fail with a
/// [`ContentError`] and work offline; [`read`](Self::read) fails with a [`PageError`] and
/// [`open`](Self::open) with an [`OpenPageError`], also when the page could not be fetched.
///
/// # Examples
///
/// ```
/// # #[cfg(feature = "native")]
/// # async fn example(
/// #     library: rmapi::library::Library<rmapi::platform::native::NativePlatform>,
/// #     id: rmapi::ItemId,
/// # ) -> Result<(), Box<dyn std::error::Error>> {
/// use rmapi::files::PagePosition;
/// use rmapi::files::page::DeviceModel;
/// use rmapi::library::Handles;
///
/// if let Some(document) = library.document(id) {
///     let page = document.add_page(PagePosition::End).await?;
///     let mut open = page.open(DeviceModel::Rm110).await?;
///     open.edit()?.add_layer("notes")?;
///     open.close().await?;
///     if let Some(first) = document.pages().await?.next() {
///         page.move_after(&first).await?;
///         first.add_page_after().await?;
///         page.set_last_opened().await?;
///     }
/// }
/// # Ok(())
/// # }
/// ```
#[derive(Clone)]
pub struct DocumentPage<R> {
    document: Document<R>,
    id: Option<PageId>,
    index: u32,
}

impl<R> Debug for DocumentPage<R> {
    fn fmt(&self, formatter: &mut Formatter<'_>) -> fmt::Result {
        formatter
            .debug_struct("DocumentPage")
            .field("document", &self.document.id())
            .field("id", &self.id)
            .field("index", &self.index)
            .finish()
    }
}

impl<R> DocumentPage<R> {
    /// the page's id, for a test that knows the page lists one
    #[cfg(test)]
    pub(crate) const fn listed_id(&self) -> PageId {
        self.id.expect("the page lists an id")
    }

    /// the id, which finds the page again with [`Document::page`], or `None` for a page of a
    /// document that lists no page ids
    #[must_use]
    pub const fn id(&self) -> Option<PageId> {
        self.id
    }

    /// the place in the document's page order, counting from zero
    #[must_use]
    pub const fn index(&self) -> u32 {
        self.index
    }

    /// the document the page is of
    #[must_use]
    pub const fn document(&self) -> &Document<R> {
        &self.document
    }

    /// the page's tags, with the edits not yet sent
    pub fn tags(&self) -> impl Iterator<Item = &str> {
        self.id
            .into_iter()
            .flat_map(|id| self.document.held().page_tags(id))
    }

    /// the page of the document's PDF or EPUB that the page shows, counting from zero, or
    /// `None` for a page of its own
    #[must_use]
    pub fn source_page(&self) -> Option<u32> {
        self.shown_document()?.source_page(self.id, self.index)
    }

    /// the page's `.rm` file as the account lists it, if it has one
    #[must_use]
    pub fn ink_file(&self) -> Option<EntryFile<'_, R>> {
        self.document.file(&FileName::Page(self.id?))
    }

    /// the document's `.content` with the edits not yet sent, as the page was handed out with
    fn shown_document(&self) -> Option<&DocumentContent> {
        self.document
            .held()
            .shown_content()
            .and_then(Content::as_document)
    }

    /// the id of a page the document lists ids for, as an edit of it needs
    fn listed<T>(&self) -> Result<PageId, ContentError<T>> {
        self.id
            .ok_or(ContentError::Edit(ContentEditError::NoPageList))
    }
}

impl<R: LibraryRef> DocumentPage<R> {
    /// the page with the edits not yet sent and not held open, or `None` if nothing is drawn
    ///
    /// # Errors
    /// [`PageError::NotHeld`] if the document was purged, [`PageError::PageNotFound`] if the
    /// document does not list the page, [`PageError::Copy`] if the page or its edits cannot
    /// be read, and [`PageError::Store`] or [`PageError::Account`] if the page could not be
    /// fetched.
    pub async fn read(&self) -> PageResult<Option<Page>, R::Platform> {
        let library = self.document.held.library.library();
        let id = self.document.id();
        let Some(page) = self.id else {
            return Ok(None);
        };
        if library.page_order(id).await?.contains(&page) {
            library.page(id, page).await
        } else {
            Err(PageError::PageNotFound { id, page })
        }
    }

    /// the page's highlights: those its `.rm` file holds with the edits not yet sent, then
    /// those of the `.highlights` file older firmware wrote for it
    ///
    /// A `.highlights` file that does not read adds none.
    ///
    /// # Errors
    /// As for [`read`](Self::read), also when the `.highlights` file could not be fetched.
    pub async fn highlights(&self) -> PageResult<Vec<PageHighlight>, R::Platform> {
        let mut highlights: Vec<PageHighlight> = Vec::new();
        if let Some(page) = self.read().await? {
            for layer in page.layers() {
                highlights.extend(
                    layer
                        .highlights()
                        .map(|highlight| PageHighlight::drawn(highlight.highlight())),
                );
            }
        }
        let file = self
            .id
            .and_then(|id| self.document.file(&FileName::Highlights(id)));
        if let Some(file) = file {
            let bytes = file.bytes().await.map_err(PageError::of_file)?;
            if let Ok(sidecar) = PageHighlights::parse(&bytes) {
                highlights.extend(
                    sidecar
                        .highlights()
                        .iter()
                        .flatten()
                        .map(PageHighlight::listed),
                );
            }
        }
        Ok(highlights)
    }

    /// the template the page is drawn over: the one `cPages` names, or else the one the
    /// document's `.pagedata` gives the page's place, or `None` if neither names one
    ///
    /// # Errors
    /// As for [`EntryFile::bytes`], when the `.pagedata` could not be fetched.
    #[cfg(feature = "template")]
    pub async fn template(
        &self,
    ) -> Result<
        Option<PageTemplate>,
        crate::library::FileError<<R::Platform as crate::platform::Platform>::Error>,
    > {
        let named = self
            .id
            .zip(self.shown_document())
            .and_then(|(id, document)| document.page_template(id));
        if let Some(named) = named {
            return Ok(PageTemplate::parse(named));
        }
        let Some(file) = self.document.file(&FileName::Role(FileRole::PageData)) else {
            return Ok(None);
        };
        let bytes = file.bytes().await?;
        let index = usize::try_from(self.index).unwrap_or(usize::MAX);
        Ok(crate::files::PageData::read(&bytes)
            .ok()
            .and_then(|data| data.templates().nth(index).and_then(PageTemplate::parse)))
    }

    /// the `.rm` bytes of the page to copy, whose id is `page` and which its document lists,
    /// with its edits not yet sent, or `None` for one never drawn on
    async fn ink(&self, page: PageId) -> CopyPagesResult<Option<Bytes>, R::Platform> {
        let id = self.document.id();
        let library = self.document.held.library.library();
        let read = library.page(id, page).await;
        match read.map_err(|error| CopyPagesError::of_page(id, error))? {
            Some(read) if read.legacy().is_some() => Err(CopyPagesError::NotVersion6 { id, page }),
            Some(page) => Ok(Some(page.to_bytes().into())),
            None => Ok(None),
        }
    }
}

impl<R: LibraryRef + Clone> DocumentPage<R> {
    /// move the page to an end of its document, and return it as it is now
    ///
    /// # Errors
    /// As for [`DocumentPage`], and [`ContentError::Edit`] if the page list cannot be edited.
    pub async fn move_to(&self, position: PagePosition) -> ContentResult<Self, R::Platform> {
        self.move_into(position.into()).await
    }

    /// move the page right after `page`, another page of its document, and return it as it
    /// is now
    ///
    /// A later page with the same `idx` as `page` moves too, so it comes after the new place.
    ///
    /// # Errors
    /// As for [`move_to`](DocumentPage::move_to), also for `page`, and
    /// [`ContentError::OtherDocument`] if `page` is of another document.
    pub async fn move_after(&self, page: &Self) -> ContentResult<Self, R::Platform> {
        let after = page.listed()?;
        if page.document.id() == self.document.id() {
            self.move_into(Slot::After(after)).await
        } else {
            Err(ContentError::OtherDocument(after))
        }
    }

    async fn move_into(&self, slot: Slot) -> ContentResult<Self, R::Platform> {
        let page = self.listed()?;
        let library = self.document.held.library.library();
        let tree = library.move_page(self.document.id(), page, slot).await?;
        Ok(self.refreshed(tree)?)
    }

    /// delete the page from its document, and return the document as it is now
    ///
    /// Deleting a page already deleted succeeds and changes nothing.
    ///
    /// # Errors
    /// As for [`move_to`](DocumentPage::move_to).
    pub async fn delete(&self) -> ContentResult<Document<R>, R::Platform> {
        let page = self.listed()?;
        let library = self.document.held.library.library();
        let tree = library.delete_page(self.document.id(), page).await?;
        Ok(self.document.refreshed(tree)?)
    }

    /// add the tag `name` to the page, unless it has it, and return it as it is now
    ///
    /// # Errors
    /// As for [`DocumentPage`], [`ContentError::Edit`] for a page with no id, and
    /// [`ContentError::Copy`] if the `.content` or its edits cannot be read.
    pub async fn add_tag(&self, name: &str) -> ContentResult<Self, R::Platform> {
        let page = self.listed()?;
        let library = self.document.held.library.library();
        let tree = library.add_page_tag(self.document.id(), page, name).await?;
        Ok(self.refreshed(tree)?)
    }

    /// remove the tag `name` from the page, and return it as it is now
    ///
    /// # Errors
    /// As for [`add_tag`](DocumentPage::add_tag).
    pub async fn remove_tag(&self, name: &str) -> ContentResult<Self, R::Platform> {
        let page = self.listed()?;
        let library = self.document.held.library.library();
        let tree = library
            .remove_page_tag(self.document.id(), page, name)
            .await?;
        Ok(self.refreshed(tree)?)
    }

    /// set the page as the one the reader was last on, and return it as it is now
    ///
    /// # Errors
    /// As for [`DocumentPage`] and for [`content`](Document::content).
    pub async fn set_last_opened(&self) -> ContentResult<Self, R::Platform> {
        let id = self.document.id();
        let library = self.document.held.library.library();
        let index = match self.id {
            Some(page) => {
                let order = library.page_order(id).await?;
                let index = order.iter().position(|listed| *listed == page);
                index
                    .and_then(|index| u32::try_from(index).ok())
                    .ok_or(ContentError::PageNotFound { id, page })?
            }
            None => self.index,
        };
        let tree = library.set_last_opened_page(id, index)?;
        Ok(self.refreshed(tree)?)
    }

    /// the page with its document as `tree` holds it
    fn refreshed(&self, tree: Arc<Tree>) -> Result<Self, NotHeld> {
        let document = self.document.refreshed(tree)?;
        let index = self
            .id
            .and_then(|id| document.shown_index(id))
            .unwrap_or(self.index);
        Ok(Self {
            document,
            id: self.id,
            index,
        })
    }

    /// add a blank page right after this one, and return it
    ///
    /// A later page with the same `idx` as this one moves too, so it comes after the new place.
    ///
    /// # Errors
    /// As for [`move_to`](DocumentPage::move_to).
    pub async fn add_page_after(&self) -> ContentResult<Self, R::Platform> {
        let page = self.listed()?;
        self.document.add_page_at(Slot::After(page)).await
    }

    /// copy `pages`, pages of this document or of others, right after this page, in that
    /// order, and return the copies
    ///
    /// A later page with the same `idx` as this one moves too, so it comes after the copies.
    ///
    /// # Errors
    /// As for [`Document::copy_pages`], and
    /// [`CopyRefused::Target`](crate::files::CopyRefused::Target) with
    /// [`ContentEditError::NoPageList`] if this page has no id.
    pub async fn copy_pages_after<S: LibraryRef<Platform = R::Platform>>(
        &self,
        pages: impl IntoIterator<Item = impl Borrow<DocumentPage<S>>>,
    ) -> CopyPagesResult<std::vec::IntoIter<Self>, R::Platform> {
        let after = self
            .listed()
            .map_err(|error| CopyPagesError::of_content(self.document.id(), error))?;
        self.document.copy_pages_at(pages, Slot::After(after)).await
    }

    /// open the page for writing, where an undrawn page starts as a tablet of `model` writes it
    ///
    /// # Errors
    /// As for [`read`](DocumentPage::read), [`OpenPageError::NoPageIds`] for a page with no
    /// id, [`OpenPageError::Copy`] with
    /// [`CopyError::NotEditable`](crate::library::CopyError::NotEditable) if the page is not
    /// a version 6 page, and [`OpenPageError::AlreadyOpen`] if the page is already open here
    /// or through the library's client.
    pub async fn open(&self, model: DeviceModel) -> OpenResult<OpenPage<R>, R::Platform> {
        let id = self.document.id();
        let page = self.id.ok_or(OpenPageError::NoPageIds(id))?;
        let library = self.document.held.library.clone();
        OpenPage::open(library, id, page, model).await
    }
}

impl<R> Document<R> {
    /// the number of pages [`pages`](Document::pages) hands out, with the edits not yet sent,
    /// as the document was handed out, read without a call
    #[must_use]
    pub fn page_count(&self) -> u32 {
        self.held
            .shown_content()
            .and_then(Content::as_document)
            .map_or(0, |document| {
                let listed = document.page_order().count();
                let count = if listed > 0 {
                    listed
                } else {
                    unlisted_pages(document)
                };
                u32::try_from(count).unwrap_or(u32::MAX)
            })
    }

    /// the place of the page `id` in the page order the document was handed out with
    fn shown_index(&self, id: PageId) -> Option<u32> {
        let content = self.held.shown_content()?.as_document()?;
        let index = content.page_order().position(|listed| listed == id)?;
        u32::try_from(index).ok()
    }
}

/// the number of pages the `.content` of a PDF or EPUB that lists no page ids counts, or none
/// for a notebook or a document that lists ids
fn unlisted_pages(document: &DocumentContent) -> usize {
    if document.file_type() == DocumentKind::Notebook || !document.lists_no_page_ids() {
        0
    } else {
        let count = document
            .original_page_count()
            .unwrap_or_else(|| document.page_count());
        usize::try_from(count).unwrap_or(0)
    }
}

impl<R: LibraryRef> Document<R> {
    /// whether the document is an EPUB the tablet never laid out, which lists no page ids
    /// until [`set_page_count`](Self::set_page_count) gives it some, as
    /// [`DocumentContent::needs_page_ids`] says of its `.content` and bodies
    #[must_use]
    pub fn needs_page_ids(&self) -> bool {
        let bodies: &[BodyKind] = if self.body_file(Some(BodyKind::Pdf)).is_some() {
            &[BodyKind::Pdf]
        } else {
            &[]
        };
        self.held
            .shown_content()
            .and_then(Content::as_document)
            .is_some_and(|document| document.needs_page_ids(bodies))
    }

    /// the document's `.content` with the edits not yet sent, shared with the library
    ///
    /// It reads only what the library holds, so it works offline.
    ///
    /// # Errors
    /// [`ContentError::NotHeld`] if the document was purged, [`ContentError::WrongContent`]
    /// if the account's `.content` for it is not a document's, [`ContentError::Copy`] if its
    /// edits cannot be read, and [`ContentError::Store`] if the store fails.
    pub async fn content(&self) -> ContentResult<SharedContent<DocumentContent>, R::Platform> {
        let library = self.held.library.library();
        let content = library.content(self.held.id).await?;
        content
            .and_then(SharedContent::of)
            .ok_or(ContentError::WrongContent {
                id: self.held.id,
                kind: ItemKind::Document,
            })
    }
}

impl<R: LibraryRef + Clone> Document<R> {
    /// the page `id`, which the document may not list
    pub(in crate::library) fn page_of(&self, id: PageId) -> DocumentPage<R> {
        DocumentPage {
            document: self.clone(),
            id: Some(id),
            index: self.shown_index(id).unwrap_or(0),
        }
    }

    /// the page with this id, or `None` if the document with its unsent edits does not list it
    ///
    /// # Errors
    /// As for [`content`](Document::content).
    pub async fn page(&self, id: PageId) -> ContentResult<Option<DocumentPage<R>>, R::Platform> {
        let library = self.held.library.library();
        let order = library.page_order(self.held.id).await?;
        let index = order.iter().position(|listed| *listed == id);
        Ok(index
            .and_then(|index| u32::try_from(index).ok())
            .map(|index| DocumentPage {
                document: self.clone(),
                id: Some(id),
                index,
            }))
    }

    /// the document's pages in order, with the edits not yet sent
    ///
    /// A PDF or EPUB that lists no page ids has pages with no id, as many as its `.content`
    /// counts: its `originalPageCount`, or its `pageCount` if it has none. That count is 0
    /// for a file nothing has counted the pages of yet, such as a PDF the tablet never opened,
    /// which then has no pages here.
    ///
    /// # Errors
    /// As for [`content`](Document::content).
    pub async fn pages(
        &self,
    ) -> ContentResult<impl ExactSizeIterator<Item = DocumentPage<R>> + use<R>, R::Platform> {
        let library = self.held.library.library();
        let order = library.page_order(self.held.id).await?;
        let unlisted = if order.is_empty() {
            let content = library.content(self.held.id).await?;
            content
                .as_deref()
                .and_then(Content::as_document)
                .map_or(0, unlisted_pages)
        } else {
            0
        };
        let document = self.clone();
        let mut ids: Vec<Option<PageId>> = Vec::with_capacity(order.len().saturating_add(unlisted));
        ids.extend(order.into_iter().map(Some));
        ids.extend(std::iter::repeat_n(None, unlisted));
        Ok(ids
            .into_iter()
            .enumerate()
            .map(move |(index, id)| DocumentPage {
                document: document.clone(),
                id,
                index: u32::try_from(index).unwrap_or(u32::MAX),
            }))
    }

    /// add a blank page at an end of the document, and return it
    ///
    /// It edits the lists a [`DocumentPage`] edit does.
    ///
    /// # Errors
    /// As for [`content`](Document::content), and [`ContentError::Edit`] if the page list
    /// cannot be edited, such as with
    /// [`ContentEditError::NoPageList`](crate::files::ContentEditError::NoPageList) for a
    /// document that lists no page ids until [`set_pages`](Self::set_pages) or
    /// [`set_page_count`](Self::set_page_count) gives it some.
    pub async fn add_page(
        &self,
        position: PagePosition,
    ) -> ContentResult<DocumentPage<R>, R::Platform> {
        self.add_page_at(position.into()).await
    }

    /// copy `pages`, pages of this document or of others, to an end of this document, in
    /// that order, and return the copies
    ///
    /// Each copy gets a new id, its source's `.rm` file with the edits not yet sent, its tags,
    /// and, where both documents have `cPages`, its settings there, among them its template.
    /// The copies show in the library at once, and the next sync sends their `.rm` files with
    /// the `.content` that lists them, in one root write; they are saved together too. The
    /// sources are left as they are; a cut is the copy followed by [`DocumentPage::delete`] on
    /// each source. A page of this document copies as one of another, though within one document
    /// [`DocumentPage::move_to`] moves a page as it is. The pages may be handed out by another
    /// handle of the library, or by another library.
    ///
    /// Edits made in an [`OpenPage`] of a source are left out, flushed or not, until it is
    /// [closed](OpenPage::close) or dropped, so close it first.
    ///
    /// # Errors
    /// [`CopyPagesError::Refused`] with
    /// [`CopyRefused::PageNotFound`](crate::files::CopyRefused::PageNotFound) if its
    /// document no longer lists a page,
    /// [`CopyRefused::FileBacked`](crate::files::CopyRefused::FileBacked) for a page that
    /// shows a page of its document's PDF or EPUB, which the tablet does not copy either, and
    /// [`CopyRefused::Target`](crate::files::CopyRefused::Target) if this document's page
    /// list cannot be edited, [`CopyPagesError::NotVersion6`] for a page of an older version,
    /// [`CopyPagesError::LocalCopy`] if a page, a `.content` or the edits to them cannot be
    /// read, and [`CopyPagesError::Store`] or
    /// [`CopyPagesError::Account`] if a page could not be fetched or stored. Nothing is
    /// copied then, nor when the call is dropped.
    pub async fn copy_pages<S: LibraryRef<Platform = R::Platform>>(
        &self,
        pages: impl IntoIterator<Item = impl Borrow<DocumentPage<S>>>,
        position: PagePosition,
    ) -> CopyPagesResult<std::vec::IntoIter<DocumentPage<R>>, R::Platform> {
        self.copy_pages_at(pages, position.into()).await
    }

    async fn copy_pages_at<S: LibraryRef<Platform = R::Platform>>(
        &self,
        pages: impl IntoIterator<Item = impl Borrow<DocumentPage<S>>>,
        slot: Slot,
    ) -> CopyPagesResult<std::vec::IntoIter<DocumentPage<R>>, R::Platform> {
        let pages: Vec<_> = pages.into_iter().collect();
        let id = self.id();
        let target = self
            .content()
            .await
            .map_err(|error| CopyPagesError::of_content(id, error))?;
        // each document's `.content` is read once, by the library's address, as two libraries
        // may hold one document
        let mut contents = Vec::new();
        let mut places: HashMap<(usize, ItemId), usize> = HashMap::new();
        let mut resolved = Vec::with_capacity(pages.len());
        for page in &pages {
            let page: &DocumentPage<S> = page.borrow();
            let from = page.document.id();
            let library = std::ptr::from_ref(page.document.held.library.library()).addr();
            let place = if let Some(place) = places.get(&(library, from)) {
                *place
            } else {
                let content = page.document.content().await;
                contents.push((
                    from,
                    content.map_err(|error| CopyPagesError::of_content(from, error))?,
                ));
                let place = contents.len().saturating_sub(1);
                places.insert((library, from), place);
                place
            };
            resolved.push((page, place));
        }
        let sources: Vec<CopySource<'_>> = contents
            .iter()
            .map(|(from, content)| CopySource::new(*from, content.fields()))
            .collect();
        let mut taken = listed_ids(target.fields());
        let mut ids: Vec<PageId> = Vec::with_capacity(pages.len());
        let mut copies: Vec<PageCopy> = Vec::with_capacity(pages.len());
        let mut reads = Vec::with_capacity(pages.len());
        for (page, place) in resolved {
            let Some(source) = sources.get(place) else {
                continue;
            };
            // only a PDF or EPUB hands out pages with no id
            let original = page.id.ok_or_else(|| CopyRefused::FileBacked {
                id: page.document.id(),
                page: None,
                index: page.index,
            })?;
            let new = loop {
                let minted = PageId::mint();
                if taken.insert(minted) {
                    break minted;
                }
            };
            copies.push(source.copy(original, new)?);
            ids.push(new);
            reads.push(page.ink(original));
        }
        let library = self.held.library.library();
        // refused before a page is fetched
        library
            .check_copies(target.fields(), &copies, slot)
            .map_err(|error| CopyRefused::Target { id, error })?;
        let inks: Vec<Option<Bytes>> = futures_util::stream::iter(reads)
            .buffered(PAGE_CONCURRENCY)
            .try_collect()
            .await?;
        let copies = copies.into_iter().zip(inks).collect();
        let tree = library.copy_pages(id, copies, slot).await?;
        let document = self
            .refreshed(tree)
            .map_err(|NotHeld(id)| CopyPagesError::NotHeld(id))?;
        let content = document.held.shown_content().and_then(Content::as_document);
        let shown: HashMap<PageId, u32> = content
            .into_iter()
            .flat_map(DocumentContent::page_order)
            .zip(0..)
            .collect();
        let copies: Vec<_> = ids
            .into_iter()
            .map(|id| DocumentPage {
                document: document.clone(),
                id: Some(id),
                index: shown.get(&id).copied().unwrap_or(0),
            })
            .collect();
        Ok(copies.into_iter())
    }

    async fn add_page_at(&self, slot: Slot) -> ContentResult<DocumentPage<R>, R::Platform> {
        let library = self.held.library.library();
        let (id, tree) = library.add_page_shown(self.held.id, slot).await?;
        Ok(self.refreshed(tree)?.page_of(id))
    }

    /// set the page ids of a document without `cPages`, as the reMarkable Mac app does on
    /// opening a document the tablet never laid out, and return the document as it is now
    ///
    /// As [`DocumentContent::set_pages`] does: `pages` becomes the `pages` list,
    /// `redirectionPageMap` becomes `0..n`, and `pageCount` and `originalPageCount` become `n`.
    /// The page edits, such as [`add_page`](Self::add_page), can then be made.
    ///
    /// # Errors
    /// As for [`content`](Document::content), and [`ContentError::Edit`] with
    /// [`ContentEditError::HasPageList`](crate::files::ContentEditError::HasPageList) if the
    /// document has `cPages`, or
    /// [`ContentEditError::DuplicatePage`](crate::files::ContentEditError::DuplicatePage) if
    /// `pages` lists an id twice.
    pub async fn set_pages(&self, pages: &[PageId]) -> ContentResult<Self, R::Platform> {
        let library = self.held.library.library();
        let tree = library.set_pages(self.held.id, pages).await?;
        Ok(self.refreshed(tree)?)
    }

    /// set an EPUB's page ids to `count`, keeping the ids it lists in order, dropping those
    /// past `count`, and adding new ones after, as [`set_pages`](Self::set_pages) sets them,
    /// and return the document as it is now; a sync keeps ids another device gave, adding
    /// to or dropping from them
    ///
    /// # Errors
    /// As for [`content`](Document::content), and [`ContentError::Edit`] with
    /// [`ContentEditError::HasPdf`](crate::files::ContentEditError::HasPdf) if the document
    /// has a PDF,
    /// [`ContentEditError::NotEpub`](crate::files::ContentEditError::NotEpub) if it is not an
    /// EPUB, or
    /// [`ContentEditError::HasPageList`](crate::files::ContentEditError::HasPageList) if it
    /// has `cPages`.
    pub async fn set_page_count(&self, count: u32) -> ContentResult<Self, R::Platform> {
        let library = self.held.library.library();
        let tree = library.set_page_count(self.held.id, count).await?;
        Ok(self.refreshed(tree)?)
    }

    /// give an EPUB that lists no page ids `count` of them, as
    /// [`set_page_count`](Self::set_page_count) does, unless it
    /// [needs none](Self::needs_page_ids), and return the document as it is now
    ///
    /// # Errors
    /// As for [`set_page_count`](Self::set_page_count).
    pub async fn give_page_ids(&self, count: u32) -> ContentResult<Self, R::Platform> {
        if self.needs_page_ids() {
            self.set_page_count(count).await
        } else {
            Ok(self.clone())
        }
    }

    /// set the page the reader was last on by its index, and return the document as it is now
    ///
    /// An EPUB with no PDF and no `cPages` that lists `index` page ids or fewer first gets
    /// ids up to that page, as [`set_page_count`](Self::set_page_count) gives them, keeping
    /// those it lists, as the reMarkable Mac app does, since the tablet ignores a page past
    /// the ids listed.
    ///
    /// # Errors
    /// As for [`set_page_count`](Self::set_page_count).
    pub async fn set_last_opened_index(&self, index: u32) -> ContentResult<Self, R::Platform> {
        let document = if self.lists_too_few_page_ids(index) {
            self.set_page_count(index.saturating_add(1)).await?
        } else {
            self.clone()
        };
        let tree = document
            .held
            .library
            .library()
            .set_last_opened_page(document.held.id, index)?;
        Ok(document.refreshed(tree)?)
    }

    /// whether the document is an EPUB with no PDF and no `cPages` that lists `index` page
    /// ids or fewer
    fn lists_too_few_page_ids(&self, index: u32) -> bool {
        let index = usize::try_from(index).unwrap_or(usize::MAX);
        self.body_file(Some(BodyKind::Pdf)).is_none()
            && self
                .held
                .shown_content()
                .and_then(Content::as_document)
                .is_some_and(|document| {
                    document.file_type() == DocumentKind::Epub
                        && document.page_list().is_none()
                        && document.page_order().nth(index).is_none()
                })
    }

    /// the page the reader was last on, if the document still lists it
    ///
    /// # Errors
    /// As for [`content`](Document::content).
    pub async fn last_opened_page(&self) -> ContentResult<Option<DocumentPage<R>>, R::Platform> {
        if let Some(index) = self.last_opened_index() {
            let index = usize::try_from(index).unwrap_or(usize::MAX);
            Ok(self.pages().await?.nth(index))
        } else {
            Ok(None)
        }
    }
}
