//! a library's saved state, kept in a directory as a snapshot file and a log file

use super::NativeError;
use super::store::{read_if_present, remove_if_empty, sync_directory, write_atomically};
use crate::platform::{MemoryState, SavedState, StateStore};
use bytes::Bytes;
use std::io::ErrorKind;
use std::path::{Path, PathBuf};
use tokio::io::AsyncWriteExt as _;

type Result<T> = std::result::Result<T, NativeError>;

/// where a [`NativePlatform`](super::NativePlatform) keeps a library's saved state
#[derive(Debug)]
#[non_exhaustive]
pub enum NativeState {
    /// in memory, lost when the platform is dropped
    Memory(MemoryState<NativeError>),
    /// on disk, in a [`StateDir`]
    Files(StateDir),
}

impl Default for NativeState {
    fn default() -> Self {
        Self::Memory(MemoryState::new())
    }
}

forward_by_variant!(StateStore for NativeState {
    async fn append(&self, records: &[Bytes]) -> Result<()>;
    async fn replace(&self, snapshot: Bytes) -> Result<()>;
    async fn load(&self) -> Result<SavedState>;
    async fn clear(&self) -> Result<()>;
});

/// a library's saved state in a directory, as a snapshot file and a log file
///
/// Each [`append`](StateStore::append) is one checksummed write to the end of the log, made
/// durable before it returns. A load keeps everything before the first damaged or unfinished
/// write and cuts off the rest, logging a warning through the `log` crate, so a crash loses at
/// most the write it interrupted. An append that finds damage before the end of the log fails
/// with an [`InvalidData`](ErrorKind::InvalidData) error instead, and a
/// [`replace`](StateStore::replace) writes past it.
///
/// The directory is created and locked on first use, and stays locked until this is dropped:
/// a second `StateDir` on it fails with [`NativeError::StateInUse`]. A
/// [`clear`](StateStore::clear) removes the directory, which the next call creates again.
#[derive(Debug)]
pub struct StateDir {
    directory: PathBuf,
    /// whether the directory's parent is the account's own, removed once empty too
    in_account: bool,
    /// held while the files are read or written
    writing: async_lock::Mutex<Writing>,
}

/// what the log's writer knows
#[derive(Debug, Default)]
struct Writing {
    /// the lock file, once the directory is open
    locked: Option<std::fs::File>,
    /// whether the log is known to hold only whole writes, which is false until it is read and
    /// after a write fails partway
    checked: bool,
}

impl StateDir {
    /// a saved state kept in `directory`
    #[must_use]
    pub fn new(directory: impl Into<PathBuf>) -> Self {
        Self {
            directory: directory.into(),
            in_account: false,
            writing: async_lock::Mutex::new(Writing::default()),
        }
    }

    /// a saved state kept in `directory`, inside a directory of one account's alone
    pub(super) fn in_account(directory: PathBuf) -> Self {
        Self {
            in_account: true,
            ..Self::new(directory)
        }
    }

    /// the directory the state is kept in
    #[must_use]
    pub fn directory(&self) -> &Path {
        &self.directory
    }

    fn snapshot_path(&self) -> PathBuf {
        self.directory.join("snapshot.json")
    }

    fn log_path(&self) -> PathBuf {
        self.directory.join("log")
    }

    /// create and lock the directory, unless it is open
    async fn open(&self, writing: &mut Writing) -> Result<()> {
        if writing.locked.is_some() {
            return Ok(());
        }
        let created = create_directories(&self.directory).await?;
        let file = tokio::fs::OpenOptions::new()
            .create(true)
            .truncate(false)
            .write(true)
            .open(self.directory.join("lock"))
            .await?
            .into_std()
            .await;
        match file.try_lock() {
            Ok(()) => {
                self.create_log().await?;
                for made in &created {
                    sync_if_readable(&directory_of(made)).await?;
                }
                writing.locked = Some(file);
                Ok(())
            }
            Err(std::fs::TryLockError::WouldBlock) => Err(NativeError::StateInUse),
            Err(std::fs::TryLockError::Error(error)) => Err(error.into()),
        }
    }

    /// create the log if it is missing, with its name on disk before any append to it
    async fn create_log(&self) -> Result<()> {
        let created = tokio::fs::OpenOptions::new()
            .create_new(true)
            .append(true)
            .open(self.log_path())
            .await;
        match created {
            Ok(_) => sync_if_readable(&self.directory).await,
            Err(error) if error.kind() == ErrorKind::AlreadyExists => Ok(()),
            Err(error) => Err(error.into()),
        }
    }

    async fn append(&self, records: &[Bytes]) -> Result<()> {
        let mut writing = self.writing.lock().await;
        self.open(&mut writing).await?;
        if records.is_empty() {
            Ok(())
        } else {
            let buffer = framed(records)?;
            self.write(&mut writing, &buffer).await
        }
    }

    async fn replace(&self, snapshot: Bytes) -> Result<()> {
        let mut writing = self.writing.lock().await;
        self.open(&mut writing).await?;
        write_atomically(&self.snapshot_path(), &snapshot).await?;
        // a crash before the log is emptied leaves records the snapshot covers, which the
        // library skips on load
        self.empty_log(&mut writing).await
    }

    /// replace the log with an empty one
    async fn empty_log(&self, writing: &mut Writing) -> Result<()> {
        writing.checked = false;
        write_atomically(&self.log_path(), &[]).await?;
        writing.checked = true;
        Ok(())
    }

    async fn load(&self) -> Result<SavedState> {
        let mut writing = self.writing.lock().await;
        self.open(&mut writing).await?;
        let snapshot = read_if_present(&self.snapshot_path()).await?;
        let (records, cut) = self.read_log().await?;
        if let Some(cut) = cut {
            self.cut(cut).await?;
        }
        writing.checked = true;
        Ok(SavedState::new(snapshot, records))
    }

    async fn clear(&self) -> Result<()> {
        let mut writing = self.writing.lock().await;
        self.open(&mut writing).await?;
        writing.checked = false;
        // the log first: a crash between leaves the old snapshot alone, which loads
        remove_if_present(&self.log_path()).await?;
        remove_if_present(&self.snapshot_path()).await?;
        remove_if_present(&self.directory.join("lock")).await?;
        // unlocked only once the lock file is gone, so no other opener finds it in between
        writing.locked = None;
        remove_if_empty(&self.directory).await?;
        if self.in_account
            && let Some(account) = self.directory.parent()
        {
            remove_if_empty(account).await?;
        }
        Ok(())
    }

    /// the log's records, and where the log should be cut if it does not end with a whole
    /// write
    async fn read_log(&self) -> Result<(Vec<Bytes>, Option<Cut>)> {
        let bytes = read_if_present(&self.log_path()).await?.unwrap_or_default();
        let mut records = Vec::new();
        let mut rest = bytes.as_ref();
        while let Some((write, remaining)) = unframed(rest) {
            match split_records(write) {
                Some(split) => {
                    records.extend(split.into_iter().map(|record| bytes.slice_ref(record)));
                }
                None => break,
            }
            rest = remaining;
        }
        let cut = (!rest.is_empty()).then(|| Cut {
            kept: bytes.len().saturating_sub(rest.len()),
            dropped: rest.len(),
            inside: starts_a_later_write(rest),
        });
        Ok((records, cut))
    }

    /// cut the log, keeping its whole writes
    async fn cut(&self, cut: Cut) -> Result<()> {
        if cut.inside {
            log::warn!(
                "cut {} bytes off the saved log at a damaged write before its last",
                cut.dropped
            );
        } else {
            log::warn!(
                "cut {} bytes off the saved log, what a crash left of its last write",
                cut.dropped
            );
        }
        let file = tokio::fs::OpenOptions::new()
            .write(true)
            .open(self.log_path())
            .await?;
        file.set_len(u64::try_from(cut.kept).unwrap_or(u64::MAX))
            .await?;
        file.sync_all().await?;
        Ok(())
    }

    /// append `buffer` to the log, first cutting off what a failed write left, but refusing
    /// to cut damage before that
    async fn write(&self, writing: &mut Writing, buffer: &[u8]) -> Result<()> {
        if !writing.checked {
            match self.read_log().await? {
                (_, Some(cut)) if cut.inside => {
                    return Err(std::io::Error::new(
                        ErrorKind::InvalidData,
                        "the saved log is damaged before its last write",
                    )
                    .into());
                }
                (_, Some(cut)) => self.cut(cut).await?,
                (_, None) => {}
            }
            writing.checked = true;
        }
        tokio::fs::create_dir_all(&self.directory).await?;
        let mut file = tokio::fs::OpenOptions::new()
            .create(true)
            .append(true)
            .open(self.log_path())
            .await?;
        writing.checked = false;
        file.write_all(buffer).await?;
        file.sync_all().await?;
        writing.checked = true;
        Ok(())
    }
}

/// where a log that does not end with a whole write is cut
#[derive(Debug, Clone, Copy)]
struct Cut {
    /// the length of the whole writes before the cut
    kept: usize,
    /// the length of what is cut off
    dropped: usize,
    /// whether what is cut off has a whole write after a damaged one
    inside: bool,
}

/// the bytes of one write of records: the length of the rest as eight big-endian bytes, its
/// [`checksum`] as four, and then each record after its length as four
fn framed(records: &[Bytes]) -> Result<Vec<u8>> {
    let mut body = Vec::new();
    for record in records {
        let length = u32::try_from(record.len()).map_err(|_| NativeError::RecordTooLong {
            length: record.len(),
        })?;
        body.extend_from_slice(&length.to_be_bytes());
        body.extend_from_slice(record);
    }
    let length = u64::try_from(body.len()).unwrap_or(u64::MAX).to_be_bytes();
    let mut buffer = Vec::with_capacity(body.len().saturating_add(12));
    buffer.extend_from_slice(&length);
    buffer.extend_from_slice(&checksum(length, &body).to_be_bytes());
    buffer.extend_from_slice(&body);
    Ok(buffer)
}

/// the body of the first write framed in `bytes` and the bytes after it, or `None` if they do
/// not start with a whole write that matches its checksum
fn unframed(bytes: &[u8]) -> Option<(&[u8], &[u8])> {
    let (length, after) = bytes.split_first_chunk::<8>()?;
    let (sum, after) = after.split_first_chunk::<4>()?;
    let (write, rest) =
        after.split_at_checked(usize::try_from(u64::from_be_bytes(*length)).ok()?)?;
    (checksum(*length, write) == u32::from_be_bytes(*sum)).then_some((write, rest))
}

/// the records of a write's body, or `None` if their lengths do not fill it
fn split_records(mut body: &[u8]) -> Option<Vec<&[u8]>> {
    let mut records = Vec::new();
    while let Some((length, after)) = body.split_first_chunk::<4>() {
        let (record, rest) =
            after.split_at_checked(usize::try_from(u32::from_be_bytes(*length)).ok()?)?;
        records.push(record);
        body = rest;
    }
    body.is_empty().then_some(records)
}

/// whether the write framed at the start of `bytes`, which fails its checksum, has a whole
/// write right after it
fn starts_a_later_write(bytes: &[u8]) -> bool {
    bytes
        .split_first_chunk::<8>()
        .and_then(|(length, _)| usize::try_from(u64::from_be_bytes(*length)).ok())
        .and_then(|length| bytes.get(length.checked_add(12)?..))
        .and_then(unframed)
        .is_some_and(|(write, _)| split_records(write).is_some())
}

/// the crc32c of a write and its length, which is not zero for zeroed bytes
fn checksum(length: [u8; 8], write: &[u8]) -> u32 {
    crc32c::crc32c_append(crc32c::crc32c(&length), write)
}

/// remove the file at `path` if it is there
async fn remove_if_present(path: &Path) -> Result<()> {
    match tokio::fs::remove_file(path).await {
        Err(error) if error.kind() != ErrorKind::NotFound => Err(error.into()),
        Ok(()) | Err(_) => Ok(()),
    }
}

/// create `directory` and its missing parents, returning the ones created, innermost first
async fn create_directories(directory: &Path) -> Result<Vec<PathBuf>> {
    let mut missing = Vec::new();
    for ancestor in directory.ancestors() {
        if ancestor.as_os_str().is_empty() || tokio::fs::try_exists(ancestor).await? {
            break;
        }
        missing.push(ancestor.to_path_buf());
    }
    tokio::fs::create_dir_all(directory).await?;
    Ok(missing)
}

/// the directory that holds `path`'s name, which is `.` for a bare name
fn directory_of(path: &Path) -> PathBuf {
    match path.parent() {
        Some(parent) if !parent.as_os_str().is_empty() => parent.to_path_buf(),
        _ => PathBuf::from("."),
    }
}

/// sync `directory`, taking one this process may not read as one it cannot sync
async fn sync_if_readable(directory: &Path) -> Result<()> {
    match sync_directory(directory).await {
        Err(error) if error.kind() != ErrorKind::PermissionDenied => Err(error.into()),
        Ok(()) | Err(_) => Ok(()),
    }
}

#[cfg(test)]
mod tests {
    use super::{NativeState, StateDir};
    use crate::platform::native::NativeError;
    use crate::platform::{SavedState, StateStore as _};
    use crate::test_support::scratch;
    use bytes::Bytes;
    use std::assert_matches;

    fn records(records: &[&'static [u8]]) -> Vec<Bytes> {
        records
            .iter()
            .map(|record| Bytes::from_static(record))
            .collect()
    }

    fn log_of(saved: &SavedState) -> Vec<&[u8]> {
        saved.records().iter().map(AsRef::as_ref).collect()
    }

    #[tokio::test]
    async fn a_state_starts_empty_and_keeps_what_is_appended_after_its_snapshot() {
        let directory = scratch("appended");
        let files = StateDir::new(&directory);
        assert_eq!(files.load().await.unwrap(), SavedState::default());
        assert_eq!(std::fs::read(directory.join("log")).unwrap(), b"");

        files.append(&records(&[b"one"])).await.unwrap();
        files.append(&[]).await.unwrap();
        files.append(&records(&[b"two", b"three"])).await.unwrap();
        assert_eq!(
            log_of(&files.load().await.unwrap()),
            [b"one".as_slice(), b"two", b"three"]
        );

        files
            .replace(Bytes::from_static(b"snapshot"))
            .await
            .unwrap();
        files.append(&records(&[b"four"])).await.unwrap();
        let saved = files.load().await.unwrap();
        assert_eq!(saved.snapshot().unwrap().as_ref(), b"snapshot");
        assert_eq!(log_of(&saved), [b"four".as_slice()]);

        files.clear().await.unwrap();
        assert_eq!(files.load().await.unwrap(), SavedState::default());
        let _ = std::fs::remove_dir_all(&directory);
    }

    #[tokio::test]
    async fn a_tail_a_crash_filled_with_zeros_or_garbage_is_cut_off() {
        use std::io::Write as _;

        for (name, tail) in [("zeros", [0u8; 4096]), ("garbage", [0x5a; 4096])] {
            let directory = scratch(&format!("tail-{name}"));
            let files = StateDir::new(&directory);
            files.append(&records(&[b"whole"])).await.unwrap();
            let whole = std::fs::read(directory.join("log")).unwrap();
            std::fs::OpenOptions::new()
                .append(true)
                .open(directory.join("log"))
                .unwrap()
                .write_all(&tail)
                .unwrap();

            let saved = files.load().await.unwrap();
            assert_eq!(log_of(&saved), [b"whole".as_slice()], "{name}");
            assert_eq!(
                std::fs::read(directory.join("log")).unwrap(),
                whole,
                "{name}"
            );
            let _ = std::fs::remove_dir_all(&directory);
        }
    }

    #[tokio::test]
    async fn a_damaged_write_cuts_the_log_and_an_append_goes_after_the_cut() {
        let directory = scratch("checksum");
        let files = StateDir::new(&directory);
        let mut ends = Vec::new();
        for record in [b"first", b"secnd", b"third"] {
            files.append(&records(&[record])).await.unwrap();
            ends.push(std::fs::read(directory.join("log")).unwrap().len());
        }
        let mut damaged = std::fs::read(directory.join("log")).unwrap();
        damaged[ends[1] - 1] ^= 1;
        std::fs::write(directory.join("log"), &damaged).unwrap();

        assert_eq!(log_of(&files.load().await.unwrap()), [b"first".as_slice()]);
        assert_eq!(std::fs::read(directory.join("log")).unwrap().len(), ends[0]);
        files.append(&records(&[b"fourth"])).await.unwrap();
        let after = files.load().await.unwrap();
        let _ = std::fs::remove_dir_all(&directory);
        assert_eq!(log_of(&after), [b"first".as_slice(), b"fourth"]);
    }

    #[tokio::test]
    async fn a_crash_inside_the_last_write_is_cut_not_refused() {
        let directory = scratch("torn-last-write");
        let files = StateDir::new(&directory);
        files.append(&records(&[b"first"])).await.unwrap();
        let first_end = std::fs::read(directory.join("log")).unwrap().len();
        files
            .append(&records(&[b"second", b"third"]))
            .await
            .unwrap();
        // a crash before the last append's sync left a block of it unwritten, the rest on disk
        let mut torn = std::fs::read(directory.join("log")).unwrap();
        torn[first_end + 9] ^= 1;
        std::fs::write(directory.join("log"), &torn).unwrap();
        let saved = files.load().await;
        let _ = std::fs::remove_dir_all(&directory);
        assert_eq!(log_of(&saved.unwrap()), [b"first".as_slice()]);
    }

    #[tokio::test]
    async fn an_append_refuses_a_log_damaged_before_its_last_write_and_a_replace_mends_it() {
        let directory = scratch("damaged-append");
        let files = StateDir::new(&directory);
        let mut ends = Vec::new();
        for record in [b"first", b"secnd", b"third"] {
            files.append(&records(&[record])).await.unwrap();
            ends.push(std::fs::read(directory.join("log")).unwrap().len());
        }
        let mut damaged = std::fs::read(directory.join("log")).unwrap();
        damaged[ends[1] - 1] ^= 1;
        std::fs::write(directory.join("log"), &damaged).unwrap();
        files.writing.lock().await.checked = false;

        let refused = files.append(&records(&[b"fourth"])).await;
        let kept = std::fs::read(directory.join("log")).unwrap();
        files
            .replace(Bytes::from_static(b"snapshot"))
            .await
            .unwrap();
        let saved = files.load().await.unwrap();
        let _ = std::fs::remove_dir_all(&directory);
        assert_matches!(
            refused,
            Err(NativeError::Io(error)) if error.kind() == std::io::ErrorKind::InvalidData
        );
        assert_eq!(kept, damaged, "the append cut nothing");
        assert_eq!(saved.snapshot().unwrap().as_ref(), b"snapshot");
        assert_eq!(saved.records(), Vec::<Bytes>::new());
    }

    #[tokio::test]
    async fn a_write_that_failed_partway_is_cut_off_before_the_next() {
        let directory = scratch("partway");
        let files = StateDir::new(&directory);
        files.append(&records(&[b"whole"])).await.unwrap();
        // a write that failed after part of a record reached the file
        let mut bytes = std::fs::read(directory.join("log")).unwrap();
        bytes.extend_from_slice(&[0, 0, 0, 9, b'h', b'a']);
        std::fs::write(directory.join("log"), &bytes).unwrap();
        files.writing.lock().await.checked = false;

        files.append(&records(&[b"after"])).await.unwrap();
        assert_eq!(
            log_of(&files.load().await.unwrap()),
            [b"whole".as_slice(), b"after"]
        );
        let _ = std::fs::remove_dir_all(&directory);
    }

    #[tokio::test]
    async fn a_failed_append_leaves_the_log_as_it_was() {
        let directory = scratch("failed-append");
        let files = StateDir::new(&directory);
        files.append(&records(&[b"first"])).await.unwrap();
        let before = std::fs::read(directory.join("log")).unwrap();
        // a directory where the log goes, so the log cannot be opened
        std::fs::remove_file(directory.join("log")).unwrap();
        std::fs::create_dir_all(directory.join("log")).unwrap();
        files.append(&records(&[b"lost"])).await.unwrap_err();
        std::fs::remove_dir(directory.join("log")).unwrap();
        std::fs::write(directory.join("log"), &before).unwrap();

        files.append(&records(&[b"second"])).await.unwrap();
        let saved = files.load().await;
        let _ = std::fs::remove_dir_all(&directory);
        assert_eq!(log_of(&saved.unwrap()), [b"first".as_slice(), b"second"]);
    }

    #[cfg(unix)]
    #[tokio::test]
    async fn a_directory_whose_parent_cannot_be_read_opens() {
        use std::os::unix::fs::PermissionsExt as _;
        let parent = scratch("unreadable-parent");
        let directory = parent.join("state");
        std::fs::create_dir_all(&directory).unwrap();
        // writable and searchable, as Android's /data/user/0 is to an app, but not readable
        std::fs::set_permissions(&parent, std::fs::Permissions::from_mode(0o311)).unwrap();
        let opened = StateDir::new(&directory).load().await;
        let nested = StateDir::new(parent.join("new").join("nested"))
            .load()
            .await;
        std::fs::set_permissions(&parent, std::fs::Permissions::from_mode(0o755)).unwrap();
        let _ = std::fs::remove_dir_all(&parent);
        opened.unwrap();
        nested.unwrap();
    }

    #[tokio::test]
    async fn a_directory_is_open_in_one_state_dir_at_a_time() {
        let directory = scratch("in-use");
        let files = StateDir::new(&directory);
        files.load().await.unwrap();
        let other = StateDir::new(&directory);
        assert_matches!(other.load().await, Err(NativeError::StateInUse));
        drop(files);
        other.load().await.unwrap();
        assert_eq!(other.directory(), directory);
        let _ = std::fs::remove_dir_all(&directory);
    }

    #[tokio::test]
    async fn a_state_in_memory_keeps_what_is_appended() {
        let state = NativeState::default();
        state.append(&records(&[b"one"])).await.unwrap();
        assert_eq!(log_of(&state.load().await.unwrap()), [b"one".as_slice()]);
        state
            .replace(Bytes::from_static(b"snapshot"))
            .await
            .unwrap();
        assert_eq!(state.load().await.unwrap().records(), Vec::<Bytes>::new());
        state.clear().await.unwrap();
        assert!(state.load().await.unwrap().is_empty());

        let directory = scratch("native-files");
        let files = NativeState::Files(StateDir::new(&directory));
        files.append(&records(&[b"one"])).await.unwrap();
        files
            .replace(Bytes::from_static(b"snapshot"))
            .await
            .unwrap();
        let saved = files.load().await.unwrap();
        files.clear().await.unwrap();
        let _ = std::fs::remove_dir_all(&directory);
        assert_eq!(saved.snapshot().unwrap().as_ref(), b"snapshot");
    }

    #[test]
    fn a_write_frames_its_records_after_a_length_and_a_checksum() {
        assert_matches!(
            super::framed(&[Bytes::from(vec![0u8; 1])]),
            Ok(bytes) if bytes.len() == 17
        );
    }
}
