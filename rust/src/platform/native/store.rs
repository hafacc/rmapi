//! blobs kept one file each, and atomic file writes

use super::{BodyHasher, CHUNK, NativeError};
use crate::entities::FileHash;
use crate::platform::{BodyHashes, MemoryStore, Store};
use bytes::Bytes;
use std::collections::HashSet;
use std::io::{Error, ErrorKind, Read as _, Result, Write as _};
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::sync::atomic::{AtomicU64, Ordering};
use std::time::{Duration, SystemTime};
use tokio::io::AsyncWriteExt as _;
use tokio::sync::{OwnedRwLockReadGuard, RwLock};

/// the number of temporary files this process has named
static TEMPORARIES: AtomicU64 = AtomicU64::new(0);

/// the suffix of a temporary file's name
const TEMPORARY_SUFFIX: &str = ".tmp";

/// how long a temporary file may go unwritten before `retain` removes it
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

    fn path(&self) -> &Path {
        &self.path
    }

    /// create the file, and the directory it is in
    fn create(&self) -> std::result::Result<std::fs::File, NativeError> {
        std::fs::create_dir_all(parent_of(&self.path)?)?;
        Ok(std::fs::File::create(&self.path)?)
    }

    /// move the finished file to `path`, so that a crash does not undo it
    fn move_to(mut self, path: &Path) -> std::result::Result<(), NativeError> {
        let parent = parent_of(path)?;
        std::fs::create_dir_all(parent)?;
        std::fs::rename(&self.path, path)?;
        self.moved = true;
        Ok(sync_directory_blocking(parent)?)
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
    async fn clear(&self) -> std::result::Result<(), NativeError>;
});

/// blobs kept one file each, at `<root>/<first two hex characters>/<hash>`
///
/// [`clear`](Store::clear) also removes the directories it empties.
#[derive(Debug, Clone)]
pub struct FileStore {
    root: PathBuf,
    /// whether the root's parent is the account's own directory, removed once empty too
    in_account: bool,
    /// the turn each write takes a share of and [`clear`](Store::clear) takes alone
    // held by the work on the blocking pool, which goes on when its caller is dropped
    writes: Arc<RwLock<()>>,
}

impl FileStore {
    /// create a store under `root`
    #[must_use]
    pub fn new(root: impl Into<PathBuf>) -> Self {
        Self {
            root: root.into(),
            in_account: false,
            writes: Arc::default(),
        }
    }

    /// a store under `root`, inside a directory of one account's alone
    pub(super) fn in_account(root: PathBuf) -> Self {
        Self {
            root,
            in_account: true,
            writes: Arc::default(),
        }
    }

    /// the path of a blob
    #[must_use]
    pub fn path_for(&self, hash: FileHash) -> PathBuf {
        let hex = hash.to_string();
        self.root.join(hex.get(..2).unwrap_or_default()).join(&hex)
    }

    /// a share of the writes' turn, taken before the work is handed to the blocking pool and
    /// held until it ends
    async fn writing(&self) -> OwnedRwLockReadGuard<()> {
        Arc::clone(&self.writes).read_owned().await
    }

    /// a new file for a write in progress
    pub(super) async fn temporary(
        &self,
    ) -> std::result::Result<(Temporary, tokio::fs::File), NativeError> {
        let temporary = Temporary::beside(&self.root.join("download"));
        let turn = self.writing().await;
        let (temporary, file) = blocking(move || {
            let _turn = turn;
            let file = temporary.create()?;
            Ok::<_, NativeError>((temporary, file))
        })
        .await?;
        Ok((temporary, tokio::fs::File::from_std(file)))
    }

    /// move a finished write to the path of `hash`
    pub(super) async fn commit(
        &self,
        temporary: Temporary,
        hash: FileHash,
    ) -> std::result::Result<(), NativeError> {
        let path = self.path_for(hash);
        let turn = self.writing().await;
        blocking(move || {
            let _turn = turn;
            temporary.move_to(&path)
        })
        .await
    }

    /// copy the file at `path` into the store under its SHA-256, hashing it as it is read
    pub(super) async fn keep_file(
        &self,
        path: &Path,
    ) -> std::result::Result<BodyHashes, NativeError> {
        let source = path.to_owned();
        let temporary = Temporary::beside(&self.root.join("download"));
        let store = self.clone();
        let turn = self.writing().await;
        blocking(move || {
            let _turn = turn;
            let mut from = std::fs::File::open(&source)?;
            let mut into = temporary.create()?;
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
            let body = hasher.finish();
            temporary.move_to(&store.path_for(body.sha256))?;
            Ok(body)
        })
        .await
    }

    /// remove each blob `keep` does not name, and each temporary file unwritten for `unwritten_for`
    async fn sweep(&self, keep: &HashSet<FileHash>, unwritten_for: Duration) -> Result<()> {
        let mut shards = match tokio::fs::read_dir(&self.root).await {
            Ok(shards) => shards,
            Err(error) if error.kind() == ErrorKind::NotFound => return Ok(()),
            Err(error) => return Err(error),
        };
        while let Some(shard) = shards.next_entry().await? {
            if !shard.file_type().await?.is_dir() {
                // a download a crash cut off sits beside the shards
                sweep_temporary(&shard, unwritten_for).await?;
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
                    sweep_temporary(&blob, unwritten_for).await?;
                }
            }
        }
        Ok(())
    }

    /// remove the directories that hold no file
    async fn remove_directories(&self) -> Result<()> {
        let mut shards = match tokio::fs::read_dir(&self.root).await {
            Ok(shards) => shards,
            Err(error) if error.kind() == ErrorKind::NotFound => return Ok(()),
            Err(error) => return Err(error),
        };
        while let Some(shard) = shards.next_entry().await? {
            if shard.file_type().await?.is_dir() {
                remove_if_empty(&shard.path()).await?;
            }
        }
        remove_if_empty(&self.root).await?;
        match self.root.parent() {
            Some(account) if self.in_account => remove_if_empty(account).await,
            _ => Ok(()),
        }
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

/// remove `entry` if it is a temporary file not written to for `unwritten_for`
async fn sweep_temporary(entry: &tokio::fs::DirEntry, unwritten_for: Duration) -> Result<()> {
    let temporary = entry
        .file_name()
        .to_str()
        .is_some_and(|name| name.ends_with(TEMPORARY_SUFFIX));
    if !temporary {
        return Ok(());
    }
    // a write that moved the file into place since it was listed leaves it with no age
    let stale = unwritten_for.is_zero()
        || entry
            .metadata()
            .await
            .and_then(|metadata| metadata.modified())
            .ok()
            .and_then(|modified| SystemTime::now().duration_since(modified).ok())
            .is_some_and(|age| age > unwritten_for);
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
        let turn = self.writing().await;
        blocking(move || {
            let _turn = turn;
            write_all_atomically(&writes)
        })
        .await
    }

    async fn retain(&self, keep: &HashSet<FileHash>) -> std::result::Result<(), NativeError> {
        // an emptied directory stays, since a write may be about to move its file into it
        Ok(self.sweep(keep, STALE_AFTER).await?)
    }

    async fn clear(&self) -> std::result::Result<(), NativeError> {
        // a write whose caller is gone ends first, and any after this starts on an empty store
        let _turn = self.writes.write().await;
        // nothing is being written, so a temporary file is one a crash or a canceled write left
        self.sweep(&HashSet::new(), Duration::ZERO).await?;
        Ok(self.remove_directories().await?)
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
    use proptest::prelude::*;
    use std::assert_matches;
    use std::collections::HashSet;
    use std::path::Path;
    #[cfg(unix)]
    use std::time::Duration;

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

    #[tokio::test]
    async fn only_a_clear_removes_the_directories() {
        let directory = scratch("directories");
        let store = FileStore::new(&directory);
        let hash = FileHash::of(b"one");
        store
            .put(&[Blob::new(hash, Bytes::from_static(b"one"))])
            .await
            .unwrap();
        let shard = store.path_for(hash).parent().unwrap().to_owned();

        store.retain(&HashSet::new()).await.unwrap();
        assert_eq!(store.has(&[hash]).await.unwrap(), [false]);
        assert!(shard.exists(), "a write may be about to put a file in it");
        store.clear().await.unwrap();
        assert!(!directory.exists());
    }

    #[tokio::test]
    async fn only_a_clear_takes_a_temporary_file_written_just_now() {
        let account = scratch("cleared");
        let store = FileStore::in_account(account.join("blobs"));
        let hash = FileHash::of(b"one");
        store
            .put(&[Blob::new(hash, Bytes::from_static(b"one"))])
            .await
            .unwrap();
        let written = [
            store.root.join("download.1-2.tmp"),
            store.path_for(hash).with_extension("1-3.tmp"),
        ];
        for path in &written {
            std::fs::write(path, b"half").unwrap();
        }

        store.retain(&HashSet::new()).await.unwrap();
        assert!(written.iter().all(|path| path.exists()));
        store.clear().await.unwrap();
        assert!(!account.exists());
    }

    #[cfg(unix)]
    #[tokio::test]
    async fn a_clear_waits_for_a_write_whose_caller_is_gone() {
        let directory = scratch("dropped-write");
        std::fs::create_dir_all(&directory).unwrap();
        // the write opens it on the blocking pool, and waits there until something writes to it
        let source = directory.join("source");
        let made = std::process::Command::new("mkfifo").arg(&source).status();
        assert!(made.unwrap().success());
        let store = FileStore::new(directory.join("blobs"));
        let writer = store.clone();
        let from = source.clone();
        let write = tokio::spawn(async move { writer.keep_file(&from).await });
        tokio::time::sleep(Duration::from_millis(50)).await;
        write.abort();
        assert!(write.await.unwrap_err().is_cancelled());

        let cleared = store.clone();
        let clearing = tokio::spawn(async move { cleared.clear().await });
        tokio::time::sleep(Duration::from_millis(50)).await;
        std::fs::write(&source, b"late").unwrap();
        clearing.await.unwrap().unwrap();
        tokio::time::sleep(Duration::from_millis(50)).await;
        assert!(!store.root.exists(), "nothing is written after a clear");
        let _ = std::fs::remove_dir_all(&directory);
    }

    #[tokio::test]
    async fn a_sweep_goes_on_past_a_temporary_file_that_a_write_moves_into_place() {
        let directory = scratch("swept-beside");
        for ended in 1..12 {
            let store = FileStore::new(&directory);
            let blob = store.path_for(FileHash::of(b"written"));
            std::fs::create_dir_all(blob.parent().unwrap()).unwrap();
            let temporary = blob.with_extension("1-3.tmp");
            std::fs::write(&temporary, b"written").unwrap();

            let keep = HashSet::from([FileHash::of(b"written")]);
            let mut sweep = std::pin::pin!(store.retain(&keep));
            let mut polls = 0;
            let swept = std::future::poll_fn(|context| {
                polls += 1;
                if polls == ended {
                    std::fs::rename(&temporary, &blob).unwrap();
                }
                sweep.as_mut().poll(context)
            })
            .await;
            let _ = std::fs::remove_dir_all(&directory);
            swept.unwrap_or_else(|error| panic!("a write ended before poll {ended}: {error}"));
        }
    }

    /// something a history does to a store
    #[derive(Debug, Clone, Copy)]
    enum Step {
        /// write a blob
        Put {
            blob: u8,
            caller: Caller,
        },
        /// copy a file in, as [`Put`](Self::Put) does
        Keep {
            blob: u8,
            caller: Caller,
        },
        /// remove every blob but those of `kept`'s set bits
        Retain {
            kept: u8,
        },
        Clear,
        Yield(u8),
    }

    /// what the caller of a write does while it runs
    #[derive(Debug, Clone, Copy)]
    enum Caller {
        Waits,
        /// drop the call, whose work may go on
        Drops,
        /// do the steps after it, and expect it to succeed in the end
        GoesOn,
    }

    fn step() -> impl Strategy<Value = Step> {
        let caller = || {
            prop_oneof![
                Just(Caller::Waits),
                Just(Caller::Drops),
                Just(Caller::GoesOn)
            ]
        };
        let write = || (0..4u8, caller());
        prop_oneof![
            3 => write().prop_map(|(blob, caller)| Step::Put { blob, caller }),
            2 => write().prop_map(|(blob, caller)| Step::Keep { blob, caller }),
            2 => (0..16u8).prop_map(|kept| Step::Retain { kept }),
            1 => Just(Step::Clear),
            1 => (1..4u8).prop_map(Step::Yield),
        ]
    }

    /// run `steps`, each alongside the writes before it that no caller waited for
    async fn runs(store: &FileStore, source: &Path, steps: &[Step]) {
        let hash = |blob: u8| FileHash::of(&[blob]);
        // the blobs that must be there, where one no caller waited for may be
        let mut held = HashSet::new();
        let mut running: Vec<tokio::task::JoinHandle<_>> = Vec::new();
        for step in steps {
            match *step {
                Step::Put { blob, caller } | Step::Keep { blob, caller } => {
                    let writer = store.clone();
                    let path = source.join(blob.to_string());
                    let keep = matches!(step, Step::Keep { .. });
                    let write = tokio::spawn(async move {
                        if keep {
                            writer.keep_file(&path).await.map(drop)
                        } else {
                            let bytes = Bytes::copy_from_slice(&[blob]);
                            writer.put(&[Blob::new(hash(blob), bytes)]).await
                        }
                    });
                    match caller {
                        Caller::Waits => {
                            write.await.unwrap().unwrap();
                            held.insert(blob);
                        }
                        Caller::Drops => {
                            tokio::task::yield_now().await;
                            write.abort();
                        }
                        Caller::GoesOn => {
                            tokio::task::yield_now().await;
                            running.push(write);
                        }
                    }
                }
                Step::Retain { kept } => {
                    let kept = |blob: &u8| (kept >> *blob) & 1 == 1;
                    let keep = (0..4).filter(kept).map(hash).collect();
                    store.retain(&keep).await.unwrap();
                    held.retain(kept);
                }
                Step::Clear => {
                    store.clear().await.unwrap();
                    let writing = running.iter().any(|write| !write.is_finished());
                    assert!(writing || !store.root.exists(), "a clear left something");
                    held.clear();
                }
                Step::Yield(times) => {
                    for _ in 0..times {
                        tokio::task::yield_now().await;
                    }
                }
            }
            for blob in 0..4 {
                let found = store.get(hash(blob)).await.unwrap();
                assert!(found.is_some() || !held.contains(&blob), "a blob is gone");
                assert!(
                    found.is_none_or(|bytes| *bytes == [blob]),
                    "a blob is not whole"
                );
            }
        }
        for write in running {
            write.await.unwrap().expect("a write beside other calls");
        }
        store.clear().await.unwrap();
    }

    proptest! {
        #![proptest_config(crate::proptest_config(8))]

        #[test]
        fn writes_sweeps_and_clears_in_any_order_keep_the_store_whole(
            steps in proptest::collection::vec(step(), 0..20)
        ) {
            let directory = scratch("any-order");
            std::fs::create_dir_all(&directory).unwrap();
            for blob in 0..4u8 {
                std::fs::write(directory.join(blob.to_string()), [blob]).unwrap();
            }
            let store = FileStore::new(directory.join("blobs"));
            let runtime = tokio::runtime::Builder::new_current_thread().build().unwrap();
            runtime.block_on(runs(&store, &directory, &steps));
            // waits for the work still on the blocking pool
            drop(runtime);
            let left = store.root.exists();
            let _ = std::fs::remove_dir_all(&directory);
            prop_assert!(!left, "a write came after the last clear");
        }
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
        let error = write_atomically(Path::new("/"), b"").await.unwrap_err();
        assert_matches!(
            error,
            NativeError::NoParentDirectory { path } if path == Path::new("/")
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
