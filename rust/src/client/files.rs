//! the templates, page metadata, highlights and page bytes of an item

use super::Client;
use super::HeldFile;
use super::held::tracked::{Sidecar, Staging};
use crate::entities::{DocumentRef, FileHash, ItemFile, ItemRef, PageId, TemplateRef};
use crate::error::ValidationErrorKind;
use crate::error::{Error, ItemError, PageError, PutPageError, Result};
use crate::files::PageIdSeed;
use crate::files::Template;
use crate::files::page::Page;
use crate::files::{FileName, FileRole, MetadataFields};
use crate::files::{PageData, PageHighlights, PageMetadata};
use crate::kind::{Document, Kind};
use crate::platform::Platform;
use crate::raw::{ItemIndex, RootIndex, StagedBlob};
use bytes::Bytes;
use futures_util::future::try_join_all;
use std::borrow::Borrow;
use std::collections::HashSet;
use std::sync::Arc;

/// the result of a read of one page's files through the platform `P`
type PageResult<T, P> = std::result::Result<T, PageError<<P as Platform>::Error>>;

/// the result of a write of pages' files through the platform `P`
type PutResult<T, P> = std::result::Result<T, PutPageError<<P as Platform>::Error>>;

/// the result of an edit of one item through the platform `P`, of a reference of kind `K`
type ItemResult<T, P, K> = std::result::Result<T, ItemError<<P as Platform>::Error, K>>;

impl<P: Platform> Client<P> {
    /// a template's definition, its `.template`, read as of the date of its `.metadata`
    pub(crate) async fn template_of(&self, item: TemplateRef) -> Result<Template, P> {
        let files = self.raw.item_index(item).await?;
        let file = super::listed_file(item.id(), &files, FileRole::Template)?;
        let (bytes, metadata) = futures_util::future::try_join(
            self.json_bytes(file),
            self.metadata_in(item.id(), &files),
        )
        .await?;
        let mut template = Template::parse(&bytes, metadata.last_modified())?;
        template.named_as_read(metadata.name());
        Ok(template)
    }

    /// write a template's `.template` with its edits made, in one root write, and return the
    /// item's new reference
    ///
    /// It writes as [`put_content`](Client::put_content) does.
    ///
    /// # Errors
    /// As for [`put_content`](Client::put_content), with the `.template` in place of the
    /// `.content`.
    pub async fn put_template(
        &self,
        item: TemplateRef,
        template: &mut Template,
    ) -> ItemResult<TemplateRef, P, crate::kind::Template> {
        let staged = template.has_edits().then(|| {
            self.raw
                .stage_text(item.id(), FileRole::Template.into(), template.put_bytes())
        });
        let read = template.read_hash();
        let renames = template.renames();
        let (written_ref, written) = self
            .put_file(item, (FileRole::Template, read), staged.as_ref(), renames)
            .await?;
        if let Some((written, hash)) = written {
            // the item's name, which a rename elsewhere since the read may have changed
            template.named_as_read(&written.name);
            template.put_done(written.last_modified, hash);
        }
        Ok(written_ref)
    }

    /// write a document's `.pagedata` with its edits made, in one root write, and return the
    /// item's new reference
    ///
    /// It writes as [`put_metadata`](Client::put_metadata) does: the `.pagedata` must still
    /// be the one the account lists, and once written, `data` holds what was written as read,
    /// with no edits. It dates the item's `.metadata` now and counts its version up.
    ///
    /// # Errors
    /// As for [`put_metadata`](Client::put_metadata): after [`ItemError::HashChanged`], read
    /// the newer `.pagedata` through the error's `current`,
    /// [`merge`](PageData::merge) the edits onto it, and put that.
    pub async fn put_page_data(
        &self,
        item: DocumentRef,
        data: &mut PageData,
    ) -> ItemResult<DocumentRef, P, Document> {
        let staged = data.has_edits().then(|| {
            self.raw
                .stage_text(item.id(), FileRole::PageData.into(), data.to_bytes())
        });
        let read = data.read_hash();
        let (written_ref, put) = self
            .put_file(item, (FileRole::PageData, read), staged.as_ref(), false)
            .await?;
        if let Some((written, hash)) = put {
            data.written_as(written.last_modified, hash);
        }
        Ok(written_ref)
    }

    /// write one page's layer names with their edits made
    ///
    /// # Errors
    /// As for [`put_many_page_metadata`](Client::put_many_page_metadata).
    pub async fn put_page_metadata(
        &self,
        item: DocumentRef,
        page: PageId,
        metadata: &mut PageMetadata,
    ) -> PutResult<DocumentRef, P> {
        self.put_many_page_metadata(item, [(page, metadata)]).await
    }

    /// write the layer names of several pages with their edits made, in one root write, and
    /// return the item's new reference
    ///
    /// Each file must still be the one the account lists for its page, whatever else of the
    /// document changed. It dates the item's `.metadata` now and counts its version up. Once
    /// written, each file holds what was written as read, with no edits. Files with no edits
    /// make no write.
    ///
    /// # Errors
    /// [`PutPageError::PageTwice`] if a page is given twice, before anything is read,
    /// [`PutPageError::PagesNotFound`] if the document does not list a page,
    /// [`PutPageError::NotFound`] if the account no longer lists the document,
    /// [`PutPageError::HashChanged`] if a file changed since it was read (read the newer one,
    /// [`merge`](PageMetadata::merge) the edits onto it, and put that), and
    /// [`Error::GenerationConflict`] if the retries ran out.
    pub async fn put_many_page_metadata<'files>(
        &self,
        item: DocumentRef,
        pages: impl IntoIterator<Item = (PageId, &'files mut PageMetadata)>,
    ) -> PutResult<DocumentRef, P> {
        self.put_page_sidecars(item, pages.into_iter().collect())
            .await
    }

    /// write one page's highlights with their edits made
    ///
    /// # Errors
    /// As for [`put_many_page_metadata`](Client::put_many_page_metadata).
    pub async fn put_highlights(
        &self,
        item: DocumentRef,
        page: PageId,
        highlights: &mut PageHighlights,
    ) -> PutResult<DocumentRef, P> {
        self.put_many_highlights(item, [(page, highlights)]).await
    }

    /// write the highlights of several pages with their edits made, in one root write, and
    /// return the item's new reference
    ///
    /// It writes as [`put_many_page_metadata`](Client::put_many_page_metadata) does.
    ///
    /// # Errors
    /// As for [`put_many_page_metadata`](Client::put_many_page_metadata).
    pub async fn put_many_highlights<'files>(
        &self,
        item: DocumentRef,
        pages: impl IntoIterator<Item = (PageId, &'files mut PageHighlights)>,
    ) -> PutResult<DocumentRef, P> {
        self.put_page_sidecars(item, pages.into_iter().collect())
            .await
    }

    /// write the page files `files`, each if it is still the one read, and move each on
    async fn put_page_sidecars<F: HeldFile<Read = PageId> + Sidecar>(
        &self,
        item: DocumentRef,
        mut files: Vec<(PageId, &mut F)>,
    ) -> PutResult<DocumentRef, P> {
        refuse_page_twice(item, files.iter().map(|(page, _)| *page))?;
        let checked: Vec<(FileName, Option<FileHash>, Option<StagedBlob>)> = files
            .iter()
            .map(|(page, file)| {
                let staged = match file.stage(page, item.id(), "") {
                    Staging::File(blob, _) => Some(blob),
                    Staging::Unchanged | Staging::Metadata(_) => None,
                };
                (F::file_name(page), file.held_hash(page), staged)
            })
            .collect();
        let pages: Vec<PageId> = files.iter().map(|(page, _)| *page).collect();
        let (written_ref, put) = self.put_checked_files(item, &checked, &pages).await?;
        if let Some(written_at) = put {
            for ((_, file), (_, _, staged)) in files.iter_mut().zip(&checked) {
                if let Some(staged) = staged {
                    file.mark_written(written_at, staged.hash());
                }
            }
        }
        Ok(written_ref)
    }

    /// write each staged file of `files` in place of the file of its name, if every file of
    /// `files` is still the one read from bytes of the hash beside it, after checking that
    /// the document lists each page of `pages`, and return the item's new reference and
    /// when the write was dated, or the item's reference and `None` when there is nothing to
    /// write
    async fn put_checked_files(
        &self,
        item: DocumentRef,
        files: &[(FileName, Option<FileHash>, Option<StagedBlob>)],
        pages: &[PageId],
    ) -> PutResult<(DocumentRef, Option<u64>), P> {
        self.with_generation_retry(|start| async move {
            let Some(current) = start.index.get(item.id()).copied() else {
                return Err(PutPageError::NotFound(item.id()));
            };
            let current_ref = ItemRef::assume_of(current.item());
            let held = self.raw.item_index(current.item()).await?;
            if !pages.is_empty() {
                let order: HashSet<PageId> = self
                    .page_order(current_ref, &held)
                    .await?
                    .iter()
                    .copied()
                    .collect();
                let unknown: Vec<PageId> = pages
                    .iter()
                    .copied()
                    .filter(|page| !order.contains(page))
                    .collect();
                if !unknown.is_empty() {
                    return Err(PutPageError::PagesNotFound {
                        id: item.id(),
                        pages: unknown,
                    });
                }
            }
            let by_name = held.by_name();
            let changed = files
                .iter()
                .any(|(name, read, _)| by_name.get(name).map(|listed| listed.hash) != *read);
            if changed {
                return Err(PutPageError::HashChanged {
                    current: current_ref,
                });
            }
            let replaced: Vec<StagedBlob> = files
                .iter()
                .filter_map(|(_, _, staged)| staged.clone())
                .collect();
            if replaced.is_empty() {
                // an identical file would burn a generation and tell every device
                return start.unwritten((current_ref, None));
            }
            let now = crate::now_millis();
            let dated = |metadata: &mut MetadataFields| super::edit::date(metadata, now);
            let ((new_entry, _, uploads), (written, _)) = self
                .stage_written_edit(current, start.root.schema_version, dated, (replaced, false))
                .await?;
            let new_ref = self
                .commit_one(&start.root, &start.index, (new_entry, uploads))
                .await?;
            Ok((ItemRef::assume_of(new_ref), Some(written.last_modified)))
        })
        .await
    }

    /// the account's copy of one page, or `None` if it was never drawn on
    ///
    /// # Errors
    /// [`PageError::PageNotFound`] if the document does not list `page`, and
    /// [`Error::Validation`] if the page's file is not a `.rm` page.
    pub async fn account_page(
        &self,
        item: DocumentRef,
        page: PageId,
    ) -> PageResult<Option<Page>, P> {
        Ok(self
            .account_page_read(item, page)
            .await?
            .map(|(value, _)| value))
    }

    /// the account's copy of one page and the hash of its bytes, or `None` if it was never
    /// drawn on
    pub(super) async fn account_page_read(
        &self,
        item: DocumentRef,
        page: PageId,
    ) -> PageResult<Option<(Page, FileHash)>, P> {
        match self.page_file(item, page).await? {
            Some(file) => {
                let bytes = self.raw.blob(&file).await?;
                Ok(Some((read_page(item, page, &bytes)?, file.hash)))
            }
            None => Ok(None),
        }
    }

    /// the `.rm` file of every drawn page of a document, in page order
    pub(super) async fn drawn_files(
        &self,
        item: DocumentRef,
    ) -> Result<Vec<(PageId, ItemFile)>, P> {
        self.page_files(item).await
    }

    /// a document's file `name`, read as of its `.metadata`'s date, or the file a document
    /// without one reads as
    pub(super) async fn sidecar<F: Sidecar>(
        &self,
        item: DocumentRef,
        name: &FileName,
    ) -> Result<F, P> {
        let index = self.raw.item_index(item).await?;
        let read_at = self.metadata_in(item.id(), &index).await?.last_modified();
        self.sidecar_of(index.get(name), read_at).await
    }

    /// one page's file `name`, read as of the document's `.metadata`'s date, or the file a
    /// page without one reads as
    pub(super) async fn page_sidecar<F: Sidecar>(
        &self,
        item: DocumentRef,
        page: PageId,
        name: &FileName,
    ) -> PageResult<F, P> {
        let index = self.raw.item_index(item).await?;
        let order = self.page_order(item, &index).await?;
        if order.contains(&page) {
            let read_at = self.metadata_in(item.id(), &index).await?.last_modified();
            Ok(self.sidecar_of(index.get(name), read_at).await?)
        } else {
            Err(PageError::PageNotFound {
                id: item.id(),
                page,
            })
        }
    }

    /// the file named by `name` of every page that has one, read as of the document's
    /// `.metadata`'s date, in page order
    pub(super) async fn page_sidecars<F: Sidecar>(
        &self,
        item: DocumentRef,
        name: fn(PageId) -> FileName,
    ) -> Result<Vec<(PageId, F)>, P> {
        let index = self.raw.item_index(item).await?;
        let order = self.page_order(item, &index).await?;
        let read_at = self.metadata_in(item.id(), &index).await?.last_modified();
        let by_name = index.by_name();
        let listed: Vec<(PageId, &ItemFile)> = order
            .iter()
            .filter_map(|page| Some((*page, *by_name.get(&name(*page))?)))
            .collect();
        let files = try_join_all(
            listed
                .iter()
                .map(|(_, file)| self.sidecar_of(Some(*file), read_at)),
        )
        .await?;
        Ok(listed
            .into_iter()
            .map(|(page, _)| page)
            .zip(files)
            .collect())
    }

    /// the file `file`, read as of `read_at`, or the file an item without one reads as
    async fn sidecar_of<F: Sidecar>(&self, file: Option<&ItemFile>, read_at: u64) -> Result<F, P> {
        match file {
            Some(file) => {
                let bytes = self.raw.blob(file).await?;
                Ok(F::read_file(file, &bytes, read_at)?)
            }
            None => Ok(F::missing(read_at)),
        }
    }

    /// write one page of a document, refused if the document changed since `item` was read
    ///
    /// A [`Page`] keeps no record of the bytes it was read from, so the check is of the whole
    /// document: any write to it since, even of another page, refuses the put. A page held
    /// with the client, a [`ClientPage`](crate::ClientPage), checks only its own file when
    /// [pushed](crate::ClientFile::push). It dates the item's `.metadata` now and counts its
    /// version up, in the same root write.
    ///
    /// # Errors
    /// As for [`put_many_pages`](Client::put_many_pages).
    pub async fn put_page(
        &self,
        item: DocumentRef,
        page: PageId,
        value: &Page,
    ) -> PutResult<DocumentRef, P> {
        self.put_many_page_bytes(item, &[(page, value.to_bytes().into())])
            .await
    }

    /// write several pages of a document in one root write, refused if the document changed
    /// since `item` was read
    ///
    /// It checks the whole document, as [`put_page`](Client::put_page) does, and dates the
    /// item's `.metadata` now and counts its version up, in the same root write.
    ///
    /// # Errors
    /// [`PutPageError::PageTwice`] if a page is given twice, before anything is read,
    /// [`PutPageError::PagesNotFound`] if the document does not list a page,
    /// [`PutPageError::NotFound`] if the account no longer lists the document,
    /// [`PutPageError::HashChanged`] if the document changed since `item` was read, and
    /// [`Error::GenerationConflict`] if the retries ran out.
    pub async fn put_many_pages<V: Borrow<Page>>(
        &self,
        item: DocumentRef,
        pages: impl IntoIterator<Item = impl Borrow<(PageId, V)>>,
    ) -> PutResult<DocumentRef, P> {
        let pages: Vec<(PageId, Bytes)> = pages
            .into_iter()
            .map(|held| {
                let (page, value) = held.borrow();
                (*page, value.borrow().to_bytes().into())
            })
            .collect();
        self.put_many_page_bytes(item, &pages).await
    }

    /// the `.rm` bytes of each page of `drawn`, stored under its hash
    pub(super) async fn drawn_bytes(
        &self,
        drawn: Vec<(PageId, ItemFile)>,
    ) -> Result<Vec<(PageId, Bytes)>, P> {
        let bytes = try_join_all(drawn.iter().map(|(_, file)| self.raw.blob(file))).await?;
        Ok(drawn
            .into_iter()
            .zip(bytes)
            .map(|((page, _), bytes)| (page, bytes))
            .collect())
    }

    /// the `.rm` bytes of one page, or `None` if it was never drawn on
    #[cfg(all(test, feature = "archive"))]
    pub(super) async fn page_bytes(
        &self,
        item: DocumentRef,
        page: PageId,
    ) -> PageResult<Option<Bytes>, P> {
        match self.page_file(item, page).await? {
            Some(file) => Ok(Some(self.raw.blob(&file).await?)),
            None => Ok(None),
        }
    }

    /// write the `.rm` bytes of several pages in one root write, as given
    pub(crate) async fn put_many_page_bytes(
        &self,
        item: DocumentRef,
        pages: &[(PageId, Bytes)],
    ) -> PutResult<DocumentRef, P> {
        refuse_page_twice(item, pages.iter().map(|(page, _)| *page))?;
        let staged = pages
            .iter()
            .map(|(page, bytes)| {
                self.raw
                    .stage_file(item.id(), FileName::Page(*page), bytes.clone())
            })
            .collect();
        self.put_page_files(item, pages.iter().map(|(page, _)| *page), staged)
            .await
    }

    /// the pages a document lists, in order, without deleted ones
    pub(super) async fn page_order(
        &self,
        item: DocumentRef,
        index: &ItemIndex,
    ) -> Result<Arc<[PageId]>, P> {
        let file = super::listed_file(item.id(), index, FileRole::Content)?;
        if let Some(order) = self.page_order_of(file.hash) {
            Ok(order)
        } else {
            let bytes = self.json_bytes(file).await?;
            let document = crate::files::DocumentContent::parse(&bytes, 0, PageIdSeed::random())?;
            // a damaged `.content` can list a page twice
            let mut seen = HashSet::new();
            let order: Arc<[PageId]> = document
                .page_order()
                .filter(|page| seen.insert(*page))
                .collect();
            self.hold_page_order(file.hash, Arc::clone(&order));
            Ok(order)
        }
    }

    /// one page's `.rm` file, or `None` for a listed page that has none
    async fn page_file(&self, item: DocumentRef, page: PageId) -> PageResult<Option<ItemFile>, P> {
        let index = self.raw.item_index(item).await?;
        let order = self.page_order(item, &index).await?;
        if order.contains(&page) {
            Ok(index.get(&FileName::Page(page)).cloned())
        } else {
            Err(PageError::PageNotFound {
                id: item.id(),
                page,
            })
        }
    }

    /// the `.rm` file of every drawn page, in page order
    async fn page_files(&self, item: DocumentRef) -> Result<Vec<(PageId, ItemFile)>, P> {
        let index = self.raw.item_index(item).await?;
        let order = self.page_order(item, &index).await?;
        let by_name = index.by_name();
        Ok(order
            .iter()
            .filter_map(|page| Some((*page, (*by_name.get(&FileName::Page(*page))?).clone())))
            .collect())
    }

    /// write page files, after checking that each page is listed
    async fn put_page_files(
        &self,
        item: DocumentRef,
        pages: impl IntoIterator<Item = PageId>,
        files: Vec<StagedBlob>,
    ) -> PutResult<DocumentRef, P> {
        if files.is_empty() {
            Ok(item)
        } else {
            let index = self.raw.item_index(item).await?;
            let order = self.page_order(item, &index).await?;
            let unknown: Vec<PageId> = pages
                .into_iter()
                .filter(|page| !order.contains(page))
                .collect();
            if unknown.is_empty() {
                Ok(self.replace_files(item, files).await?)
            } else {
                Err(PutPageError::PagesNotFound {
                    id: item.id(),
                    pages: unknown,
                })
            }
        }
    }

    /// commit an item with `files` replacing those of the same names, dated now
    async fn replace_files<K: Kind>(
        &self,
        item: ItemRef<K>,
        files: Vec<StagedBlob>,
    ) -> ItemResult<ItemRef<K>, P, K> {
        let files = &files;
        self.with_generation_retry(|start| async move {
            let current = super::edit::listed(&start.index, item)?;
            let held = self.raw.item_index(item).await?;
            // identical files make an identical item, not worth a generation
            let unchanged = files.iter().filter_map(StagedBlob::item_file).all(|file| {
                held.get(&file.name)
                    .is_some_and(|listed| listed.hash == file.hash)
            });
            if unchanged {
                return start.unwritten(item);
            }
            let now = crate::now_millis();
            let dated = |metadata: &mut MetadataFields| super::edit::date(metadata, now);
            let (entry, _, uploads) = self
                .stage_item_edit(current, start.root.schema_version, dated, files.clone())
                .await?;
            let mut index = RootIndex::clone(&start.index);
            index.insert(entry);
            self.raw.upload_many(uploads).await?;
            self.write_root(&start.root, index).await?;
            Ok(ItemRef::assume(entry.id, entry.hash))
        })
        .await
    }
}

/// read a page's file
pub(super) fn read_page<T>(
    item: DocumentRef,
    page: PageId,
    bytes: &[u8],
) -> std::result::Result<Page, Error<T>> {
    Page::read(bytes).map_err(|error| {
        ValidationErrorKind::Page {
            id: item.id(),
            page,
            error,
        }
        .into()
    })
}

/// refuse a write of `item` that gives one of `pages` twice
fn refuse_page_twice<T>(
    item: DocumentRef,
    pages: impl IntoIterator<Item = PageId>,
) -> std::result::Result<(), PutPageError<T>> {
    let mut seen = HashSet::new();
    match pages.into_iter().find(|page| !seen.insert(*page)) {
        Some(page) => Err(PutPageError::PageTwice {
            id: item.id(),
            page,
        }),
        None => Ok(()),
    }
}
