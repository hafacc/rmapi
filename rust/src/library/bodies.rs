//! creating documents from a pdf or epub, and fetching and sending their bodies

use super::ledger::NewDocument;
use super::tree::Tree;
use super::{BodyError, CreateError, FileError, ItemEdit, Library};
use super::{StoreBodyError, SyncError, SyncResult};
use crate::DownloadProgress;
use crate::client::DocumentOptions;
use crate::client::create::document_content;
use crate::entities::{BodyKind, DocumentKind, FileHash, ItemFile, ItemId, PageId, Parent};
use crate::entities::{DocumentBody, StoredBody};
use crate::files::Content;
use crate::files::{FileName, FileRole};
use crate::platform::{Body, BodyFailure};
use crate::platform::{Platform, Store as _};
use crate::poison::lock;
use crate::raw::SendBodyError;
use bytes::Bytes;
use std::sync::Arc;

/// create documents and read their bodies
impl<P: Platform> Library<P> {
    /// create a pdf or epub document in `parent` and return its id with the tree that first
    /// shows it
    pub(crate) async fn create_document_shown(
        &self,
        name: &str,
        body: DocumentBody<'_, P::Body>,
        parent: Parent,
        options: &DocumentOptions<'_>,
    ) -> Result<(ItemId, Arc<Tree>), CreateError<P::Error>> {
        let (kind, body) = (body.kind(), body.to_body());
        let (hash, size) = self.store_new_body(body).await?;
        let _edits = self.edit_gate.lock().await;
        // a `prune_store` between the store and the lock deletes the body, as nothing queued
        // named it yet
        if !self.store_has(hash).await? {
            match body {
                Body::Given(given) => {
                    self.client
                        .platform()
                        .keep(given)
                        .await
                        .map_err(CreateError::Store)?;
                }
                Body::Stored(_) => return Err(CreateError::Unavailable(hash)),
            }
        }
        let id = ItemId::mint();
        let body = ItemFile::new(id, FileRole::Body(kind).into(), hash, size);
        Ok(self.create_held(id, name.to_owned(), kind, body, parent, options))
    }

    /// put a new document's body in the store, or check the store holds it, and return its
    /// hash and size
    async fn store_new_body(
        &self,
        body: Body<'_, P::Body>,
    ) -> Result<(FileHash, u64), CreateError<P::Error>> {
        match body {
            Body::Given(given) => {
                let platform = self.client.platform();
                match platform.keep(given).await {
                    Ok(kept) => Ok((kept.sha256, kept.size)),
                    // `keep` fails with one error for the body and the store, so only then is
                    // the body read alone to tell them apart
                    Err(store) => match platform.hash(body).await {
                        Ok(_) => Err(CreateError::Store(store)),
                        Err(BodyFailure::Platform(error)) => Err(CreateError::Body(error)),
                        Err(BodyFailure::Unavailable(hash)) => Err(CreateError::Unavailable(hash)),
                    },
                }
            }
            Body::Stored(hash) => {
                if !self.store_has(hash).await? {
                    return Err(CreateError::Unavailable(hash));
                }
                let raw = self.client.raw();
                match raw.hash_body(Body::Stored(hash)).await {
                    Ok(hashes) if hashes.sha256 == hash => Ok((hash, hashes.size)),
                    Ok(_) | Err(BodyFailure::Unavailable(_)) => Err(CreateError::Unavailable(hash)),
                    Err(BodyFailure::Platform(error)) => Err(CreateError::Store(error)),
                }
            }
        }
    }

    /// whether the store holds `hash`
    async fn store_has(&self, hash: FileHash) -> Result<bool, CreateError<P::Error>> {
        let held = self
            .store()
            .has(&[hash])
            .await
            .map_err(CreateError::Store)?;
        Ok(held.first() == Some(&true))
    }

    fn create_held(
        &self,
        id: ItemId,
        name: String,
        kind: BodyKind,
        body: ItemFile,
        parent: Parent,
        options: &DocumentOptions<'_>,
    ) -> (ItemId, Arc<Tree>) {
        let document_kind = DocumentKind::from(kind);
        let now = crate::now_millis();
        let size = body.size;
        let size_hint = usize::try_from(size).unwrap_or(usize::MAX);
        let content = document_content(document_kind, size_hint, now, options, PageId::mint());
        let document = NewDocument::new(body, Content::Document(content));
        let tree = {
            let mut state = lock(&self.state);
            let stamp = self.stamp();
            state.ledger.create_document(
                ItemEdit::Create {
                    id,
                    name,
                    parent,
                    document_kind: Some(document_kind),
                    template: false,
                    starred: options.starred,

                    size_bytes: size,
                    stamp,
                    last_opened_page: None,
                    opened_stamp: stamp,
                },
                document,
            );
            Arc::clone(&state.ledger.shown)
        };
        self.announce();
        (id, tree)
    }

    /// send a body from the store to the account, unless the account is known to have it
    pub(crate) async fn send_body(&self, id: ItemId, body: &ItemFile) -> SyncResult<bool, P> {
        let raw = self.client.raw();
        if raw.is_known(body.hash) {
            return Ok(true);
        }
        if self.surely_holds(body.hash).await? {
            self.send_stored(id, &body.name, body.hash).await
        } else {
            Ok(false)
        }
    }

    /// send the stored file `hash` as the file `name` of `id`, and return whether the store
    /// holds what `hash` names
    pub(crate) async fn send_stored(
        &self,
        id: ItemId,
        name: &FileName,
        hash: FileHash,
    ) -> SyncResult<bool, P> {
        let raw = self.client.raw();
        let body = Body::Stored(hash);
        match raw.hash_body(body).await {
            Ok(hashes) if hashes.sha256 == hash => {
                match raw.send_body(id, name, body, &hashes).await {
                    Ok(()) => Ok(true),
                    Err(SendBodyError::Unavailable(_)) => Ok(false),
                    Err(SendBodyError::Account(error)) => Err(SyncError::Account(error)),
                }
            }
            Ok(_) | Err(BodyFailure::Unavailable(_)) => Ok(false),
            Err(BodyFailure::Platform(error)) => Err(SyncError::Store(error)),
        }
    }

    /// a document's body with its kind, fetched from the account if the store does not hold it
    pub(crate) async fn body(
        &self,
        id: ItemId,
        kind: Option<BodyKind>,
    ) -> Result<(BodyKind, Bytes), BodyError<P::Error>> {
        let body = self
            .store_body(id, kind)
            .await
            .map_err(BodyError::of_stored)?;
        let bytes = self
            .stored(body.sha256())
            .await?
            .ok_or(BodyError::Unavailable(body.sha256()))?;
        Ok((body.kind(), bytes))
    }

    /// fetch a document's body into the store, if it is not there, and return its file
    pub(crate) async fn store_body(
        &self,
        id: ItemId,
        kind: Option<BodyKind>,
    ) -> Result<StoredBody, StoreBodyError<P::Error>> {
        self.store_body_with_progress(id, kind, |_| {}).await
    }

    /// [`store_body`](Self::store_body), giving `on_progress` each [`DownloadProgress`], once
    /// at its whole size for a body the store holds
    pub(crate) async fn store_body_with_progress(
        &self,
        id: ItemId,
        kind: Option<BodyKind>,
        mut on_progress: impl FnMut(DownloadProgress),
    ) -> Result<StoredBody, StoreBodyError<P::Error>> {
        let body = self.body_of(&id, kind)?;
        if self.holds(body.hash).await? {
            on_progress(DownloadProgress {
                received: body.size,
                size: body.size,
            });
        } else {
            self.client
                .raw()
                .download_with_progress(&body, on_progress)
                .await?;
        }
        Ok(stored(&body))
    }

    /// the size in bytes of those of `files`, which the account lists for the item `id`, that
    /// the store holds
    pub(crate) async fn local_size_bytes(
        &self,
        id: ItemId,
        files: &[ItemFile],
    ) -> Result<u64, FileError<P::Error>> {
        if lock(&self.state).ledger.derived.get(id).is_none() {
            return Err(FileError::NotHeld(id));
        }
        let held = self.store_holds(files.iter().map(|file| file.hash)).await?;
        let sizes = files.iter().zip(held);
        Ok(sizes
            .filter(|(_, held)| *held)
            .fold(0, |sum, (file, _)| sum.saturating_add(file.size)))
    }
}

/// the body `file` as the store holds it
pub(crate) const fn stored(file: &ItemFile) -> StoredBody {
    let kind = match file.name {
        FileName::Role(FileRole::Body(kind)) => kind,
        _ => BodyKind::Pdf,
    };
    StoredBody::new(kind, file.hash, file.size)
}
