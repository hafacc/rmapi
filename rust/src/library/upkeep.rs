//! store upkeep and signing out

use super::{FetchError, Library};
use crate::entities::FileHash;
use crate::platform::{Platform, StateStore as _, Store as _};
use crate::poison::lock;
use std::collections::HashSet;

/// tidy the store and sign out
impl<P: Platform> Library<P> {
    /// delete blobs in the store that no listed item, queued edit or open page refers to, once
    /// the library has synced
    ///
    /// # Errors
    /// [`FetchError::Store`] if the store fails, and [`FetchError::Account`] if a page handle
    /// dropped unclosed could not be merged for want of the account's copy.
    pub async fn prune_store(&self) -> Result<(), FetchError<P::Error>> {
        let _sync = self.sync_gate.lock().await;
        let _edits = self.edit_gate.lock().await;
        if lock(&self.state).ledger.root_hash.is_none() {
            return Ok(());
        }
        self.close_dropped().await?;
        let keep = {
            let state = lock(&self.state);
            let base = &state.ledger.base;
            // a stray item is shown and read like any other
            let mut keep: HashSet<FileHash> = base
                .items()
                .map(|(_, item)| item)
                .chain(state.ledger.deleted_elsewhere())
                .flat_map(|item| item.files().iter().map(|file| file.hash))
                .collect();
            keep.extend(state.ledger.created.values().map(|made| made.body.hash));
            let edits = state.ledger.documents.values();
            let kept = state.ledger.kept.iter().map(|kept| &kept.edits);
            let copies = state.ledger.copies.values();
            for edits in edits.chain(kept).chain(copies) {
                keep.insert(edits.anchor);
                keep.extend(edits.merged_with);
            }
            keep.extend(state.open.copies());
            keep.extend(state.ledger.let_go.iter().map(|(_, hash)| *hash));
            keep
        };
        self.store().retain(&keep).await.map_err(FetchError::Store)
    }

    /// empty the store, the blob cache and the saved state, and drop the library with its
    /// queued edits
    ///
    /// Stores kept in a directory of the account's own, as `NativePlatform::in_directory` keeps
    /// them, take that directory with them, so nothing of the account is left. The client
    /// forgets its session and device token, so every later request through it, and through
    /// a file read through it, fails unsent as unauthorized
    /// ([`is_unauthorized`](crate::Error::is_unauthorized)), and an open notification stream
    /// ends with that error.
    ///
    /// # Errors
    /// The platform's error if the store or the state store could not be emptied.
    pub async fn sign_out(self) -> Result<(), P::Error> {
        self.client.sign_out();
        Self::erase(self.client.platform()).await
    }

    /// empty the platform's store and saved state, as [`sign_out`](Library::sign_out) does,
    /// with no library loaded, as for one that would not load
    ///
    /// It leaves any client of the platform signed in.
    ///
    /// # Errors
    /// The platform's error if the store or the state store could not be emptied.
    pub async fn erase(platform: &P) -> Result<(), P::Error> {
        platform.state().clear().await?;
        platform.store().retain(&HashSet::new()).await
    }
}
