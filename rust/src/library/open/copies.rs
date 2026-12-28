//! opening a writer's copy of a page, closing it and keeping one that does not merge

use super::{FileKey, OpenCopy, Opened};
use crate::entities::{FileHash, ItemId, PageId};
use crate::files::Content;
use crate::files::page::{DeviceModel, Page};
use crate::library::document::{ConflictReason, EditableFile, FileEdits, Ops, Pending};
use crate::library::files::{CopyFailure, Found, Kind as _, PageFile, merge_page_bytes};
use crate::library::report::FileConflict;
use crate::library::tree::Item;
use crate::library::{FetchFailure, FetchResult, Library, OpenPageError, OpenResult, State};
use crate::platform::Platform;
use crate::poison::lock;
use bytes::Bytes;

/// open a page to draw on it
impl<P: Platform> Library<P> {
    /// whether the document lists the page, counting unsent edits
    async fn lists(&self, id: &ItemId, page: PageId) -> OpenResult<bool, P> {
        Ok(self.page_order(*id).await?.contains(&page))
    }

    /// why a copy of the page is kept, if `item`, the document held as `id`, does not list
    /// the page or cannot say
    async fn unlisted(
        &self,
        id: &ItemId,
        item: &Item,
        page: PageId,
    ) -> FetchResult<Option<ConflictReason>, P> {
        match self.content_of(id, item).await {
            Ok(content) => {
                // a `.content` that is no longer a document's lists no page
                let listed = content
                    .as_deref()
                    .and_then(Content::as_document)
                    .is_some_and(|document| document.page_order().any(|listed| listed == page));
                Ok((!listed).then_some(ConflictReason::PageDeleted))
            }
            Err(CopyFailure::Copy(error)) => Ok(Some(ConflictReason::Unreadable(error))),
            Err(CopyFailure::Store(error)) => Err(FetchFailure::Store(error)),
        }
    }

    pub(super) async fn open_copy(
        &self,
        id: &ItemId,
        page: PageId,
        model: DeviceModel,
    ) -> OpenResult<Opened, P> {
        let claim = self
            .client
            .claim_one(*id, page)
            .map_err(OpenPageError::AlreadyOpen)?;
        self.fetch_page(id, page).await?;
        let _edits = self.edit_gate.lock().await;
        self.close_dropped().await?;
        if !self.lists(id, page).await? {
            return Err(OpenPageError::PageNotFound { id: *id, page });
        }
        let file = EditableFile::Page(page);
        loop {
            let item = self.document_item(id)?;
            let found = self.found(id, file, &item);
            let theirs = self
                .account_copy_unmerged(id, file, &item, found.edits.as_ref())
                .await?;
            let (anchored, value) = self.shown_file::<PageFile>(&found, theirs).await?;
            // a page replayed from an anchor with no ops is the anchor's bytes
            let unedited = found
                .edits
                .as_ref()
                .filter(|edits| edits.ops.is_empty() && value.is_some());
            let ground = anchored.as_ref().or(unedited).map(|edits| edits.anchor);
            let mut copy = value.unwrap_or_else(|| Page::blank(model));
            let ground = if let Some(ground) = ground {
                ground
            } else {
                let bytes = copy.to_bytes();
                let hash = FileHash::of(&bytes);
                self.keep_new(hash, Bytes::from(bytes)).await?;
                hash
            };
            copy.show_afresh();
            copy.keep_ops();

            let mut state = lock(&self.state);
            let State { ledger, open, .. } = &mut *state;
            if !found.still(ledger, id, file) {
                continue;
            }
            copy.mint_past(ledger.page_counter(*id, page));
            open.tokens = open.tokens.saturating_add(1);
            let token = open.tokens;

            open.writers.insert(
                (*id, page),
                OpenCopy {
                    token,
                    ground,
                    _claim: claim,
                },
            );
            return Ok(Opened {
                document: *id,
                page,
                token,
                copy,
                ground,
            });
        }
    }

    /// whether the log holds a writer's copy that no handle holds
    fn has_dropped(&self) -> bool {
        let state = lock(&self.state);
        state
            .ledger
            .copies
            .keys()
            .any(|key| !state.open.holds_copy(key))
    }

    /// the writer's copies the log holds that no handle holds
    fn dropped(&self) -> Vec<FileKey> {
        let state = lock(&self.state);
        state
            .ledger
            .copies
            .keys()
            .filter(|key| !state.open.holds_copy(key))
            .copied()
            .collect()
    }

    /// close every writer's copy that no handle holds, for a caller holding the edit gate,
    /// keeping one the library's own copy fails to take
    pub(crate) async fn close_dropped(&self) -> FetchResult<(), P> {
        for key in self.dropped() {
            self.close_copy(&key, None).await?;
        }
        Ok(())
    }

    /// [`close_dropped`](Library::close_dropped), taking the edit gate if there is a copy
    pub(crate) async fn close_any_dropped(&self) -> FetchResult<(), P> {
        if self.has_dropped() {
            for (id, file) in self.dropped() {
                if let EditableFile::Page(page) = file {
                    self.fetch_page(&id, page).await?;
                }
            }
            let _edits = self.edit_gate.lock().await;
            self.close_dropped().await?;
        }
        Ok(())
    }

    /// merge a writer's copy into the library's page, or keep it if it cannot be merged
    pub(super) async fn close_copy(
        &self,
        key: &FileKey,
        held: Option<&Page>,
    ) -> FetchResult<(), P> {
        let (id, file) = key;
        let EditableFile::Page(page) = file else {
            return Ok(());
        };
        loop {
            let copy = lock(&self.state).ledger.copies.get(key).cloned();
            let uuid = self.stamps.uuid();
            let Some(copy) = copy else {
                return Ok(());
            };
            let replayed;
            let writer = match held {
                Some(held) => held,
                None => match self.ours::<PageFile>(&copy, uuid).await {
                    Ok(page) => {
                        replayed = page;
                        &replayed
                    }
                    Err(CopyFailure::Copy(error)) => {
                        self.keep_copy(key, &copy, ConflictReason::Unreadable(error));
                        return Ok(());
                    }
                    Err(CopyFailure::Store(error)) => return Err(FetchFailure::Store(error)),
                },
            };
            self.restore_held(id);
            // the library no longer holds the document, or holds it as no document
            let Ok(item) = self.document_item(id) else {
                self.keep_copy(key, &copy, ConflictReason::Purged);
                return Ok(());
            };
            if let Some(reason) = self.unlisted(id, &item, *page).await? {
                self.keep_copy(key, &copy, reason);
                return Ok(());
            }
            let found = self.found(id, *file, &item);
            // the library's page is still the one the copy was opened from
            let unchanged = match &found.edits {
                Some(edits) => {
                    edits.anchor == copy.anchor
                        && edits.ops.is_empty()
                        && found
                            .theirs
                            .is_none_or(|hash| Some(hash) == edits.merged_with)
                }
                None => found.theirs == Some(copy.anchor),
            };
            let (anchored, bytes) = if unchanged {
                (None, writer.to_bytes())
            } else {
                match self.merged_copy(key, &item, &found, writer).await? {
                    Ok(merged) => merged,
                    Err(reason) => {
                        self.keep_copy(key, &copy, reason);
                        return Ok(());
                    }
                }
            };
            let anchor = FileHash::of(&bytes);
            self.keep_new(anchor, Bytes::from(bytes)).await?;
            let merged_with = match (&anchored, &found.edits) {
                (Some(anchored), _) => anchored.merged_with,
                (None, Some(edits)) => edits.merged_with,
                (None, None) => found.theirs,
            };
            let before = found.edits.as_ref().map_or(0, |edits| edits.changed_at);
            {
                let mut state = lock(&self.state);
                let ledger = &mut state.ledger;
                if !found.still(ledger, id, *file) || ledger.copies.get(key) != Some(&copy) {
                    continue;
                }
                ledger.anchor(Pending {
                    id: *id,
                    file: *file,
                    edits: FileEdits {
                        anchor,
                        merged_with,
                        changed_at: before.max(copy.changed_at),
                        ops: Ops::new(),
                        sent: Vec::new(),
                        list: 0,
                    },
                });
                ledger.close_copy(*id, *file, Some(writer.highest_counter()));
            }
            self.announce();
            return Ok(());
        }
    }

    /// a writer's page merged into the library's, and a new anchor if the account's changed
    async fn merged_copy(
        &self,
        key: &FileKey,
        item: &Item,
        found: &Found,
        writer: &Page,
    ) -> FetchResult<Result<(Option<FileEdits>, Vec<u8>), ConflictReason>, P> {
        let (id, file) = key;
        let theirs = self
            .account_copy_unmerged(id, *file, item, found.edits.as_ref())
            .await?;
        let (anchored, value) = match self.shown_file::<PageFile>(found, theirs.clone()).await {
            Ok(shown) => shown,
            Err(CopyFailure::Copy(error)) => {
                // either copy may be the one that failed
                let unreadable =
                    theirs.is_some_and(|(hash, bytes)| PageFile::read(&bytes, hash).is_err());
                return Ok(Err(if unreadable {
                    ConflictReason::AccountUnreadable
                } else {
                    ConflictReason::Unreadable(error)
                }));
            }
            Err(CopyFailure::Store(error)) => return Err(FetchFailure::Store(error)),
        };
        // the writer's side follows wherever the library's side has our author
        let ours = writer.to_bytes();
        let merged = match &value {
            Some(value) => {
                let (ours, theirs) = (Bytes::from(ours), Bytes::from(value.to_bytes()));
                if ours == theirs {
                    Ok(ours.into())
                } else {
                    merge_page_bytes(&ours, &theirs).map(|merged| merged.to_bytes())
                }
            }
            None => Ok(ours),
        };
        Ok(merged.map(|bytes| (anchored, bytes)))
    }

    /// put back a document another device deleted while a writer held it
    fn restore_held(&self, id: &ItemId) {
        if lock(&self.state).ledger.restore_held(id) {
            self.announce();
        }
    }

    /// keep a writer's copy that could not be merged, for the next sync to report
    fn keep_copy(&self, key: &FileKey, copy: &FileEdits, reason: ConflictReason) {
        let (id, file) = key;
        {
            let mut state = lock(&self.state);
            if state.ledger.copies.get(key) == Some(copy) {
                state.ledger.keep_copy(*id, *file, &reason);
                state.unreported.conflicts.push(FileConflict {
                    id: *id,
                    file: *file,
                    reason,
                    hash: copy.anchor,
                });
            }
        }
        self.announce();
    }
}
