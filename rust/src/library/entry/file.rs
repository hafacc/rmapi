//! the [`EntryFile`] a document or a folder hands out

use super::Held;
use crate::DownloadProgress;
use crate::entities::{BodyKind, FileHash, ItemFile};
use crate::files::{FileName, FileRole};
use crate::library::{FileError, LibraryRef};
use crate::platform::Platform;
use bytes::Bytes;
use std::fmt::{self, Debug, Formatter};

/// a file the account lists for a document or a folder
pub struct EntryFile<'item, R> {
    held: &'item Held<R>,
    file: &'item ItemFile,
}

impl<R> Clone for EntryFile<'_, R> {
    fn clone(&self) -> Self {
        *self
    }
}

impl<R> Copy for EntryFile<'_, R> {}

impl<R> Debug for EntryFile<'_, R> {
    fn fmt(&self, formatter: &mut Formatter<'_>) -> fmt::Result {
        formatter
            .debug_struct("EntryFile")
            .field("item", &self.held.id)
            .field("name", &self.file.name)
            .field("hash", &self.file.hash)
            .field("size", &self.file.size)
            .finish()
    }
}

impl<'item, R> EntryFile<'item, R> {
    /// the file `file` of the item `held` holds
    pub(super) const fn of(held: &'item Held<R>, file: &'item ItemFile) -> Self {
        Self { held, file }
    }

    /// which of the item's files it is
    #[must_use]
    pub const fn name(&self) -> &'item FileName {
        &self.file.name
    }

    /// its size in bytes
    #[must_use]
    pub const fn size(&self) -> u64 {
        self.file.size
    }

    /// its hash
    #[must_use]
    pub const fn hash(&self) -> FileHash {
        self.file.hash
    }

    /// the kind of body it is, or `None` for a file that is not a document's body
    #[must_use]
    pub const fn body_kind(&self) -> Option<BodyKind> {
        match self.file.name {
            FileName::Role(FileRole::Body(kind)) => Some(kind),
            _ => None,
        }
    }
}

impl<R: LibraryRef> EntryFile<'_, R> {
    /// the file as the account has it, without this device's unsent edits
    ///
    /// # Errors
    /// [`FileError::NotHeld`] if the item was purged, [`FileError::Account`] if the file could
    /// not be fetched, and [`FileError::Store`] if the store fails.
    pub async fn bytes(&self) -> Result<Bytes, FileError<<R::Platform as Platform>::Error>> {
        self.held
            .library
            .library()
            .file(self.held.id, self.file)
            .await
    }

    /// whether the platform's store holds the file
    ///
    /// # Errors
    /// [`FileError::NotHeld`] if the item was purged, and [`FileError::Store`] if the store
    /// fails.
    pub async fn is_stored(&self) -> Result<bool, FileError<<R::Platform as Platform>::Error>> {
        self.held
            .library
            .library()
            .is_stored(self.held.id, self.file)
            .await
    }

    /// fetch the file into the platform's store, unless it holds it, so it reads offline; a
    /// document's body is streamed into the store, as
    /// [`Document::store_body`](crate::library::Document::store_body) fetches it
    ///
    /// # Errors
    /// As for [`bytes`](Self::bytes).
    pub async fn store(&self) -> Result<(), FileError<<R::Platform as Platform>::Error>> {
        self.store_with_progress(|_| {}).await
    }

    /// [`store`](Self::store), giving `on_progress` each [`DownloadProgress`]: as a body
    /// arrives, and once at its whole size for any other file or one the store holds
    ///
    /// Dropping the future stops the download where it is, and stores nothing.
    ///
    /// # Errors
    /// As for [`bytes`](Self::bytes).
    pub async fn store_with_progress(
        &self,
        on_progress: impl FnMut(DownloadProgress),
    ) -> Result<(), FileError<<R::Platform as Platform>::Error>> {
        self.held
            .library
            .library()
            .store_file(self.held.id, self.file, on_progress)
            .await
    }
}
