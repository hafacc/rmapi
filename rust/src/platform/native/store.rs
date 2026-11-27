//! blobs kept one file each, and atomic file writes

use super::{BodyHasher, CHUNK, NativeError};
use crate::entities::FileHash;
use crate::platform::{BodyHashes, MemoryStore, Store};
use bytes::Bytes;
use std::collections::HashSet;
use std::io::{Error, ErrorKind, Read as _, Result, Write as _};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};
use std::time::{Duration, SystemTime};
use tokio::io::AsyncWriteExt as _;

/// the number of temporary files this process has named
static TEMPORARIES: AtomicU64 = AtomicU64::new(0);

/// the suffix of a temporary file's name
const TEMPORARY_SUFFIX: &str = ".tmp";

/// how long a temporary file may go unwritten before a sweep removes it
const STALE_AFTER: Duration = Duration::from_hours(1);

/// a file being written beside its destination, removed if the write does not finish
#[derive(Debug)]
pub(super) struct Temporary {
    path: PathBuf,
    moved: bool,
}

impl Temporary {
    /// a temporary beside `path`, on the same filesystem so the rename is atomic
    fn beside(path: &Path) -> Self {
        let mut temporary = path.as_os_str().to_owned();
        temporary.push(format!(
            ".{}-{}{TEMPORARY_SUFFIX}",
            std::process::id(),
            TEMPORARIES.fetch_add(1, Ordering::Relaxed)
        ));
        Self {
            path: PathBuf::from(temporary),
            moved: false,
        }
    }

    pub(super) fn path(&self) -> &Path {
        &self.path
    }
}

impl Drop for Temporary {
    fn drop(&mut self) {
        if !self.moved {
            let _ = std::fs::remove_file(&self.path);
        }
    }
}

/// run file work for many files as one task on the blocking pool
async fn blocking<T, E>(
    work: impl FnOnce() -> std::result::Result<T, E> + Send + 'static,
) -> std::result::Result<T, E>
where
    T: Send + 'static,
    E: From<Error> + Send + 'static,
{
    tokio::task::spawn_blocking(work)
        .await
        .map_err(|error| E::from(Error::other(error)))?
}

/// where a [`NativePlatform`](super::NativePlatform) keeps blobs
#[derive(Debug)]
#[non_exhaustive]
pub enum NativeStore {
    /// in memory
    Memory(MemoryStore<NativeError>),
    /// on disk, one file per blob
    Files(FileStore),
}

impl Default for NativeStore {
    fn default() -> Self {
        Self::Memory(MemoryStore::new())
    }
}

forward_by_variant!(Store for NativeStore {
    async fn has(&self, hashes: &[FileHash]) -> std::result::Result<Vec<bool>, NativeError>;
    async fn get(&self, hash: FileHash) -> std::result::Result<Option<Bytes>, NativeError>;
    async fn put(&self, blobs: &[crate::platform::Blob]) -> std::result::Result<(), NativeError>;
    async fn retain(&self, keep: &HashSet<FileHash>) -> std::result::Result<(), NativeError>;
});

/// blobs kept one file each, at `<root>/<first two hex characters>/<hash>`
///
/// A [`retain`](Store::retain) that keeps nothing also removes the directories it empties.
#[derive(Debug, Clone)]
pub struct FileStore {
    root: PathBuf,
    /// whether the root's parent is the account's own directory, removed once empty too
    in_account: bool,
}

impl FileStore {
    /// create a store under `root`
    #[must_use]
    pub fn new(root: impl Into<PathBuf>) -> Self {
        Self {
            root: root.into(),
            in_account: false,
        }
    }

    /// a store under `root`, inside a directory of one account's alone
    pub(super) const fn in_account(root: PathBuf) -> Self {
        Self {
            root,
            in_account: true,
        }
    }

    /// the path of a blob
    #[must_use]
    pub fn path_for(&self, hash: FileHash) -> PathBuf {
        let hex = hash.to_string();
        self.root.join(hex.get(..2).unwrap_or_default()).join(&hex)
    }

    /// a temporary file for a write in progress
    pub(super) fn temporary(&self) -> Temporary {
        Temporary::beside(&self.root.join("download"))
    }

    /// move a finished write to the path of `hash`
    pub(super) async fn commit(
        &self,
        mut temporary: Temporary,
        hash: FileHash,
    ) -> std::result::Result<(), NativeError> {
        let path = self.path_for(hash);
        let parent = parent_of(&path)?;
        tokio::fs::create_dir_all(parent).await?;
        tokio::fs::rename(temporary.path(), &path).await?;
        temporary.moved = true;
        Ok(sync_directory(parent).await?)
    }

    /// copy the file at `path` into the store under its SHA-256, hashing it as it is read
    pub(super) async fn keep_file(
        &self,
        path: &Path,
    ) -> std::result::Result<BodyHashes, NativeError> {
        let source = path.to_owned();
        let temporary = self.temporary();
        let (temporary, hashes) = blocking(move || {
            let mut from = std::fs::File::open(&source)?;
            std::fs::create_dir_all(parent_of(temporary.path())?)?;
            let mut into = std::fs::File::create(temporary.path())?;
            let mut hasher = BodyHasher::default();
            let mut buffer = vec![0; CHUNK];
            loop {
                let read = from.read(&mut buffer)?;
                let Some(chunk) = buffer.get(..read).filter(|chunk| !chunk.is_empty()) else {
                    break;
                };
                hasher.update(chunk);
                into.write_all(chunk)?;
            }
            into.sync_all()?;
            Ok::<_, NativeError>((temporary, hasher.finish()))
        })
        .await?;
        self.commit(temporary, hashes.sha256).await?;
        Ok(hashes)
    }

    async fn sweep(&self, keep: &HashSet<FileHash>) -> Result<()> {
        let mut shards = match tokio::fs::read_dir(&self.root).await {
            Ok(shards) => shards,
            Err(error) if error.kind() == ErrorKind::NotFound => return Ok(()),
            Err(error) => return Err(error),
        };
        while let Some(shard) = shards.next_entry().await? {
            if !shard.file_type().await?.is_dir() {
                // a download a crash cut off sits beside the shards
                sweep_stale(&shard).await?;
                continue;
            }
            let mut blobs = tokio::fs::read_dir(shard.path()).await?;
            while let Some(blob) = blobs.next_entry().await? {
                let name = blob.file_name();
                // the file is the record; a name that is not a hash, like a write in flight, stays
                let swept = name
                    .to_str()
                    .and_then(FileHash::from_hex)
                    .is_some_and(|hash| !keep.contains(&hash));
                if swept {
                    tokio::fs::remove_file(blob.path()).await?;
                } else {
                    sweep_stale(&blob).await?;
                }
            }
            if keep.is_empty() {
                remove_if_empty(&shard.path()).await?;
            }
        }
        if keep.is_empty() {
            remove_if_empty(&self.root).await?;
            if self.in_account
                && let Some(account) = self.root.parent()
            {
                remove_if_empty(account).await?;
            }
        }
        Ok(())
    }
}

/// remove `directory` if it is there and empty
pub(super) async fn remove_if_empty(directory: &Path) -> Result<()> {
    match tokio::fs::remove_dir(directory).await {
        Err(error)
            if !matches!(
                error.kind(),
                ErrorKind::NotFound | ErrorKind::DirectoryNotEmpty
            ) =>
        {
            Err(error)
        }
        Ok(()) | Err(_) => Ok(()),
    }
}

/// remove `entry` if it is a temporary file left by a crash
async fn sweep_stale(entry: &tokio::fs::DirEntry) -> Result<()> {
    let temporary = entry
        .file_name()
        .to_str()
        .is_some_and(|name| name.ends_with(TEMPORARY_SUFFIX));
    if !temporary {
        return Ok(());
    }
    let stale = entry
        .metadata()
        .await?
        .modified()
        .ok()
        .and_then(|modified| SystemTime::now().duration_since(modified).ok())
        .is_some_and(|age| age > STALE_AFTER);
    if stale
        && let Err(error) = tokio::fs::remove_file(entry.path()).await
        && error.kind() != ErrorKind::NotFound
    {
        return Err(error);
    }
    Ok(())
}

impl Store for FileStore {
    type Error = NativeError;

    async fn has(&self, hashes: &[FileHash]) -> std::result::Result<Vec<bool>, NativeError> {
        let paths: Vec<PathBuf> = hashes.iter().map(|hash| self.path_for(*hash)).collect();
        let held = blocking(move || {
            paths
                .iter()
                .map(|path| match std::fs::metadata(path) {
                    Ok(metadata) => Ok(metadata.is_file()),
                    Err(error) if error.kind() == ErrorKind::NotFound => Ok(false),
                    Err(error) => Err(error),
                })
                .collect()
        })
        .await?;
        Ok(held)
    }

    async fn get(&self, hash: FileHash) -> std::result::Result<Option<Bytes>, NativeError> {
        read_if_present(&self.path_for(hash)).await
    }

    async fn put(&self, blobs: &[crate::platform::Blob]) -> std::result::Result<(), NativeError> {
        let writes: Vec<(PathBuf, Bytes)> = blobs
            .iter()
            .map(|blob| (self.path_for(blob.hash()), blob.bytes().clone()))
            .collect();
        blocking(move || write_all_atomically(&writes)).await
    }

    async fn retain(&self, keep: &HashSet<FileHash>) -> std::result::Result<(), NativeError> {
        Ok(self.sweep(keep).await?)
    }
}

/// the bytes of the file at `path`, or `None` if there is none
pub(super) async fn read_if_present(
    path: &Path,
) -> std::result::Result<Option<Bytes>, NativeError> {
    match tokio::fs::read(path).await {
        Ok(bytes) => Ok(Some(Bytes::from(bytes))),
        Err(error) if error.kind() == ErrorKind::NotFound => Ok(None),
        Err(error) => Err(error.into()),
    }
}

fn parent_of(path: &Path) -> std::result::Result<&Path, NativeError> {
    path.parent().ok_or_else(|| NativeError::NoParentDirectory {
        path: path.to_owned(),
    })
}

/// write `bytes` to `path` atomically
pub(super) async fn write_atomically(
    path: &Path,
    bytes: &[u8],
) -> std::result::Result<(), NativeError> {
    let parent = parent_of(path)?;
    tokio::fs::create_dir_all(parent).await?;
    let mut temporary = Temporary::beside(path);
    let mut file = tokio::fs::File::create(temporary.path()).await?;
    file.write_all(bytes).await?;
    // before the rename, or a crash can leave a name without its contents
    file.sync_all().await?;
    tokio::fs::rename(temporary.path(), path).await?;
    temporary.moved = true;
    Ok(sync_directory(parent).await?)
}

/// [`write_atomically`] for many files, on the calling thread, each directory synced once
fn write_all_atomically(writes: &[(PathBuf, Bytes)]) -> std::result::Result<(), NativeError> {
    let mut parents: HashSet<&Path> = HashSet::new();
    for (path, bytes) in writes {
        let parent = parent_of(path)?;
        if parents.insert(parent) {
            std::fs::create_dir_all(parent)?;
        }
        let mut temporary = Temporary::beside(path);
        let mut file = std::fs::File::create(temporary.path())?;
        file.write_all(bytes)?;
        file.sync_all()?;
        std::fs::rename(temporary.path(), path)?;
        temporary.moved = true;
    }
    Ok(parents.into_iter().try_for_each(sync_directory_blocking)?)
}

/// sync `directory`, so a rename or a new file in it survives a crash
#[cfg(unix)]
pub(super) async fn sync_directory(directory: &Path) -> Result<()> {
    tokio::fs::File::open(directory).await?.sync_all().await
}

/// do nothing, since only unix can sync a directory
#[cfg(not(unix))]
pub(super) async fn sync_directory(_directory: &Path) -> Result<()> {
    Ok(())
}

/// [`sync_directory`], on the calling thread
#[cfg(unix)]
fn sync_directory_blocking(directory: &Path) -> Result<()> {
    std::fs::File::open(directory)?.sync_all()
}

/// do nothing, since only unix can sync a directory
#[cfg(not(unix))]
fn sync_directory_blocking(_directory: &Path) -> Result<()> {
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::{FileStore, NativeError, NativeStore, write_atomically};
    use crate::entities::FileHash;
    use crate::platform::{Blob, Store as _};
    use crate::test_support::scratch;
    use bytes::Bytes;
    use std::assert_matches;
    use std::collections::HashSet;

    #[tokio::test]
    async fn blobs_are_stored_by_address_and_swept_by_reachability() {
        let directory = scratch("blobs");
        let store = FileStore::new(&directory);
        let kept = FileHash::of(b"kept");
        let dropped = FileHash::of(b"dropped");

        store
            .put(&[
                Blob::new(kept, Bytes::from_static(b"kept")),
                Blob::new(dropped, Bytes::from_static(b"dropped")),
            ])
            .await
            .unwrap();
        assert_eq!(store.has(&[kept, dropped]).await.unwrap(), [true, true]);
        assert_eq!(store.get(dropped).await.unwrap().unwrap(), "dropped");

        store.retain(&HashSet::from([kept])).await.unwrap();
        assert_eq!(store.has(&[kept, dropped]).await.unwrap(), [true, false]);
        assert!(store.get(dropped).await.unwrap().is_none());
        // sharded, so one directory never holds the whole account
        assert_ne!(store.path_for(kept).parent().unwrap(), directory);
        let _ = std::fs::remove_dir_all(&directory);
    }

    #[tokio::test]
    async fn one_blob_put_twice_at_once_is_stored_both_times() {
        let directory = scratch("twice");
        let store = FileStore::new(&directory);
        for round in 0..50u32 {
            let bytes = Bytes::copy_from_slice(&round.to_be_bytes());
            let hash = FileHash::of(&bytes);
            let blobs = [Blob::new(hash, bytes.clone())];
            let (first, second) = tokio::join!(store.put(&blobs), store.put(&blobs));
            first.unwrap();
            second.unwrap();
            assert_eq!(store.get(hash).await.unwrap().unwrap(), bytes);
        }
        let _ = std::fs::remove_dir_all(&directory);
    }

    #[tokio::test]
    async fn a_sweep_leaves_a_name_that_is_not_a_hash_alone() {
        let directory = scratch("strangers");
        let store = FileStore::new(&directory);
        let kept = FileHash::of(b"kept");
        store
            .put(&[Blob::new(kept, Bytes::from_static(b"kept"))])
            .await
            .unwrap();
        let stranger = store.path_for(kept).with_file_name("in-flight.tmp");
        std::fs::write(&stranger, b"half").unwrap();

        store.retain(&HashSet::new()).await.unwrap();
        assert_eq!(store.has(&[kept]).await.unwrap(), [false]);
        assert!(stranger.exists());
        let _ = std::fs::remove_dir_all(&directory);
    }

    #[tokio::test]
    async fn a_sweep_takes_the_temporary_files_a_crash_left() {
        let directory = scratch("stale");
        let store = FileStore::new(&directory);
        let kept = FileHash::of(b"kept");
        store
            .put(&[Blob::new(kept, Bytes::from_static(b"kept"))])
            .await
            .unwrap();
        let long_ago = std::time::SystemTime::now() - 2 * super::STALE_AFTER;
        let left = [
            directory.join("download.1-2.tmp"),
            store.path_for(kept).with_extension("1-3.tmp"),
        ];
        for path in &left {
            let file = std::fs::File::create(path).unwrap();
            file.set_modified(long_ago).unwrap();
        }
        let in_flight = directory.join("download.1-4.tmp");
        std::fs::write(&in_flight, b"half").unwrap();

        store.retain(&HashSet::from([kept])).await.unwrap();
        assert!(left.iter().all(|path| !path.exists()));
        assert!(in_flight.exists(), "one being written is left alone");
        assert_eq!(store.has(&[kept]).await.unwrap(), [true]);
        let _ = std::fs::remove_dir_all(&directory);
    }

    #[test]
    fn a_write_that_is_dropped_takes_its_temporary_file_with_it() {
        let directory = scratch("dropped");
        let temporary = super::Temporary::beside(&directory.join("file"));
        std::fs::write(temporary.path(), b"half").unwrap();
        let path = temporary.path().to_owned();
        drop(temporary);
        assert!(!path.exists());
        let _ = std::fs::remove_dir_all(&directory);
    }

    #[tokio::test]
    async fn sweeping_an_empty_store_is_not_an_error() {
        let store = FileStore::new(std::env::temp_dir().join("rmapi-rs-never-written"));
        store.retain(&HashSet::new()).await.unwrap();
    }

    #[tokio::test]
    async fn either_store_answers_for_itself() {
        let directory = scratch("either");
        let hash = FileHash::of(b"one");
        for store in [
            NativeStore::default(),
            NativeStore::Files(FileStore::new(&directory)),
        ] {
            store
                .put(&[Blob::new(hash, Bytes::from_static(b"one"))])
                .await
                .unwrap();
            assert_eq!(store.has(&[hash]).await.unwrap(), [true]);
            assert_eq!(store.get(hash).await.unwrap().unwrap(), "one");
            store.retain(&HashSet::new()).await.unwrap();
            assert_eq!(store.has(&[hash]).await.unwrap(), [false]);
        }
        let _ = std::fs::remove_dir_all(&directory);
    }

    #[tokio::test]
    async fn a_file_with_no_directory_is_refused_by_reason() {
        let error = write_atomically(std::path::Path::new("/"), b"")
            .await
            .unwrap_err();
        assert_matches!(
            error,
            NativeError::NoParentDirectory { path } if path == std::path::Path::new("/")
        );
    }

    #[test]
    fn every_error_renders_its_message() {
        assert_eq!(
            NativeError::NoParentDirectory { path: "/".into() }.to_string(),
            "'/' has no parent directory"
        );
    }
}
