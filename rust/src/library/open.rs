//! the [`OpenPage`] a writer edits a page through

mod copies;
#[cfg(test)]
mod single_edits;

use super::document::{EditableFile, FileEdits, FileOp, Logged, Ops, PageOp, Pending};
use super::{Document, DocumentPage, FetchError, LibraryRef, OpenResult};
use crate::client::PageClaim;
use crate::entities::{FileHash, ItemId, PageId};
use crate::files::page::{DeviceModel, EditError, Page, PageMut};
use crate::platform::Platform;
use crate::poison::lock;
use std::collections::{HashMap, HashSet};
use std::fmt::{self, Debug, Formatter};
use std::ops::{Deref, DerefMut};

/// the key the library holds a document file's edits under
type FileKey = (ItemId, EditableFile);

/// the writer holding a page
#[derive(Debug)]
struct OpenCopy {
    /// a number that tells this writer from an earlier one of the same page
    token: u64,
    /// the hash of the copy the writer opened
    ground: FileHash,
    /// the client's hold on the page, let go with the writer
    _claim: PageClaim,
}

/// the writers, by the document and page each holds
#[derive(Debug, Default)]
pub(crate) struct OpenPages {
    writers: HashMap<(ItemId, PageId), OpenCopy>,
    tokens: u64,
}

impl OpenPages {
    /// the hashes of the copies writers opened
    pub(crate) fn copies(&self) -> impl Iterator<Item = FileHash> + '_ {
        self.writers.values().map(|writer| writer.ground)
    }

    /// the documents writers hold
    pub(crate) fn documents(&self) -> HashSet<ItemId> {
        self.writers.keys().map(|(id, _)| *id).collect()
    }

    /// whether a writer holds the copy the library logs under `key`
    fn holds_copy(&self, (id, file): &FileKey) -> bool {
        matches!(file, EditableFile::Page(page) if self.writers.contains_key(&(*id, *page)))
    }

    fn release(&mut self, key: &(ItemId, PageId), token: u64) {
        if self
            .writers
            .get(key)
            .is_some_and(|writer| writer.token == token)
        {
            self.writers.remove(key);
        }
    }
}

/// a page of a document opened for writing
///
/// Create one with [`DocumentPage::open`](super::DocumentPage::open). It holds a copy of
/// the page as the library had it when opened, which a sync does not change. A page is
/// open at most once at a time, here or as a [`ClientPage`](crate::ClientPage) of the
/// library's client.
/// - [`edit`](OpenPage::edit) gives the [`PageEdit`] that draws and types on the copy.
/// - it reads as the [`Page`] of the copy.
/// - [`close`](OpenPage::close) merges the copy into the library's page, and the next
///   sync sends it.
///
/// A handle dropped without closing is closed before the page is next read or opened and
/// before the next sync.
///
/// # Examples
///
/// ```
/// # #[cfg(feature = "native")]
/// # async fn example(
/// #     library: rmapi::library::Library<rmapi::platform::native::NativePlatform>,
/// #     document: rmapi::library::Document<&rmapi::library::Library<rmapi::platform::native::NativePlatform>>,
/// # ) -> Result<(), Box<dyn std::error::Error>> {
/// use rmapi::files::PagePosition;
/// use rmapi::library::SyncOptions;
/// use rmapi::files::page::{At, Color, DeviceModel, EncodedStroke, Pen, PointBytes, TextOffset};
///
/// let tablet = DeviceModel::Rm110;
/// let page = document.add_page(PagePosition::End).await?;
/// let mut open = page.open(tablet).await?;
/// let points = [[0_u8; 14]];
/// let line = EncodedStroke::new(Pen::Fineliner2, Color::Black, PointBytes::Packed(&points));
/// open.edit()?.drawing_layer()?.add_stroke(At::End, &line)?;
/// open.edit()?.text().or_create(tablet)?.insert(TextOffset::START, "typed here")?;
/// open.close().await?;
/// library.sync(&SyncOptions::default()).await?;
/// # Ok(())
/// # }
/// ```
pub struct OpenPage<R: LibraryRef> {
    copy: Page,
    held: CopyLog<R>,
}

/// the document an open page holds, and where its edits are logged
struct CopyLog<R: LibraryRef> {
    library: R,
    document: ItemId,
    page: PageId,
    token: u64,
    /// the hash of the copy the writer opened
    ground: FileHash,
    /// whether the first edit has started the copy's log
    logged: bool,
}

impl<R: LibraryRef> CopyLog<R> {
    /// write the ops `copy` kept to the log, under one lock and one clock reading
    fn log(&mut self, copy: &mut Page) {
        if !copy.has_ops() {
            return;
        }
        let library = self.library.library();
        let mut state = lock(&library.state);
        let ledger = &mut state.ledger;
        let file = EditableFile::Page(self.page);
        if !self.logged {
            ledger.open_copy(Pending {
                id: self.document,
                file,
                edits: FileEdits {
                    anchor: self.ground,
                    merged_with: None,
                    changed_at: 0,
                    ops: Ops::new(),
                },
            });
            self.logged = true;
        }
        let now = crate::now_millis();
        for op in copy.take_ops() {
            let stamp = library.stamps.next(now);
            let op = FileOp::Page(PageOp(op.to_bytes().into()));
            ledger.copy_edit(self.document, file, Logged { op, stamp });
        }
    }
}

impl<R: LibraryRef> Debug for OpenPage<R> {
    fn fmt(&self, formatter: &mut Formatter<'_>) -> fmt::Result {
        formatter
            .debug_struct("OpenPage")
            .field("document", &self.held.document)
            .field("page", &self.held.page)
            .finish_non_exhaustive()
    }
}

impl<R: LibraryRef> Drop for OpenPage<R> {
    fn drop(&mut self) {
        self.held.log(&mut self.copy);
        lock(&self.held.library.library().state)
            .open
            .release(&(self.held.document, self.held.page), self.held.token);
    }
}

/// an open page being edited, which logs its edits on `flush` and when dropped
pub struct PageEdit<'open, R: LibraryRef> {
    edit: PageMut<'open>,
    held: &'open mut CopyLog<R>,
}

impl<R: LibraryRef> Debug for PageEdit<'_, R> {
    fn fmt(&self, formatter: &mut Formatter<'_>) -> fmt::Result {
        formatter
            .debug_struct("PageEdit")
            .field("document", &self.held.document)
            .field("page", &self.held.page)
            .finish_non_exhaustive()
    }
}

impl<R: LibraryRef> PageEdit<'_, R> {
    /// log the edits made so far to the library's queue, and keep editing
    pub fn flush(&mut self) {
        self.held.log(self.edit.page_mut());
    }
}

impl<'open, R: LibraryRef> Deref for PageEdit<'open, R> {
    type Target = PageMut<'open>;

    fn deref(&self) -> &PageMut<'open> {
        &self.edit
    }
}

impl<R: LibraryRef> DerefMut for PageEdit<'_, R> {
    fn deref_mut(&mut self) -> &mut Self::Target {
        &mut self.edit
    }
}

impl<R: LibraryRef> Drop for PageEdit<'_, R> {
    fn drop(&mut self) {
        self.held.log(self.edit.page_mut());
    }
}

impl<R: LibraryRef> OpenPage<R> {
    /// open a page of a document for writing, keeping `library`
    pub(crate) async fn open(
        library: R,
        id: ItemId,
        page: PageId,
        model: DeviceModel,
    ) -> OpenResult<Self, R::Platform> {
        let opened = library.library().open_copy(&id, page, model).await?;
        Ok(opened.handle(library))
    }

    /// merge the copy into the library's page, or keep it as a [conflict](super::Handles::conflicts)
    ///
    /// # Errors
    /// [`FetchError::Account`] if the account's page could not be fetched, and
    /// [`FetchError::Store`] if the store fails.
    pub async fn close(mut self) -> Result<(), FetchError<<R::Platform as Platform>::Error>> {
        self.held.log(&mut self.copy);
        let library = self.held.library.library();
        if self.held.logged {
            library
                .fetch_page(&self.held.document, self.held.page)
                .await?;
        }
        let _edits = library.edit_gate.lock().await;
        if self.held.logged {
            let key = (self.held.document, EditableFile::Page(self.held.page));
            library.close_copy(&key, Some(&self.copy)).await?;
            self.held.logged = false;
        }
        Ok(())
    }

    /// the copy to edit, as the library
    ///
    /// # Errors
    /// As for [`Page::edit_as`].
    pub fn edit(&mut self) -> Result<PageEdit<'_, R>, EditError> {
        self.held.log(&mut self.copy);
        let install = self.held.library.library().stamps.install();
        let edit = self.copy.edit_as(install)?;
        Ok(PageEdit {
            edit,
            held: &mut self.held,
        })
    }
}

impl<R: LibraryRef> Deref for OpenPage<R> {
    type Target = Page;

    fn deref(&self) -> &Page {
        &self.copy
    }
}

impl<R: LibraryRef + Clone> OpenPage<R> {
    /// the page's document as the library has it now, or `None` if it was purged
    #[must_use]
    pub fn document(&self) -> Option<Document<R>> {
        Document::get(self.held.library.clone(), self.held.document)
    }

    /// the page in its document as the library has it now, which the document may no longer
    /// list, or `None` if the document was purged
    #[must_use]
    pub fn document_page(&self) -> Option<DocumentPage<R>> {
        self.document()
            .map(|document| document.page_of(self.held.page))
    }
}

/// an opened page whose writer is registered
struct Opened {
    document: ItemId,
    page: PageId,
    token: u64,
    copy: Page,
    ground: FileHash,
}

impl Opened {
    fn handle<R: LibraryRef>(self, library: R) -> OpenPage<R> {
        let Self {
            document,
            page,
            token,
            copy,
            ground,
        } = self;
        OpenPage {
            copy,
            held: CopyLog {
                library,
                document,
                page,
                token,
                ground,
                logged: false,
            },
        }
    }
}
