//! the bytes a library is saved as, in snapshots and log entries

use super::change::ItemEdit;
use super::document::{ConflictReason, EditableFile, FileOp, Kept, Logged, PageOp, Pending};
use super::ledger::{NewDocument, RootBackup};
use super::report::{OverwrittenFields, Unreported};
use super::saved;
use super::stamp::Stamp;
use super::tree::{Item, ItemChange, Tree};
use crate::auth::{AccountId, DeviceId};
use crate::cache::CacheDump;
use crate::entities::{FileHash, InstallId, ItemId, PageId};
use crate::error::Cause;
use crate::raw::Generation;
use serde::{Deserialize, Serialize};
use std::collections::{BTreeMap, BTreeSet};
use std::fmt::{self, Display, Formatter};
use std::sync::Arc;

/// the version snapshots and log entries are written in
pub(crate) const FORMAT_VERSION: u32 = 1;

/// the error of loading a saved library
#[derive(Debug)]
#[non_exhaustive]
pub enum LoadError<T> {
    /// the platform's state store could not be read
    State(T),
    /// the bytes were written in a version this build cannot read
    Version {
        /// the version found
        found: u32,
        /// the version this build writes
        expected: u32,
    },
    /// the bytes are not a snapshot or a log entry
    Malformed(Cause),
    /// the log is missing entries
    Gap {
        /// the number of the entry the log should hold next
        expected: u64,
        /// the number of the entry it holds instead
        found: u64,
    },
}

impl<T> Display for LoadError<T> {
    fn fmt(&self, formatter: &mut Formatter<'_>) -> fmt::Result {
        match self {
            Self::State(_) => {
                formatter.write_str("the saved state could not be read from the platform")
            }
            Self::Version { found, expected } => write!(
                formatter,
                "the saved state is version {found}, but this build reads {expected}"
            ),
            Self::Malformed(_) => formatter.write_str("the saved state could not be read"),
            Self::Gap { expected, found } => write!(
                formatter,
                "the saved log holds entry {found} where entry {expected} should be"
            ),
        }
    }
}

impl<T: std::error::Error + 'static> std::error::Error for LoadError<T> {
    fn source(&self) -> Option<&(dyn std::error::Error + 'static)> {
        match self {
            Self::State(error) => Some(error),
            Self::Malformed(cause) => Some(cause.error()),
            Self::Version { .. } | Self::Gap { .. } => None,
        }
    }
}

impl<T> LoadError<T> {
    pub(crate) fn malformed(cause: impl crate::error::IntoCause) -> Self {
        Self::Malformed(Cause::of(cause))
    }
}

/// the whole library as bytes, covering every log entry through `seq`
pub(crate) struct Snapshot {
    pub(crate) bytes: Vec<u8>,
    pub(crate) seq: u64,
}

/// the whole state, as a snapshot holds it
#[derive(Debug, Clone, Serialize, Deserialize)]
pub(crate) struct State {
    pub(crate) version: u32,
    /// the number of the last log entry this covers
    pub(crate) seq: u64,
    /// the device the library was saved under
    pub(crate) device: DeviceId,
    /// the account it is of, or `None` if an earlier build saved it or no token named one
    #[serde(default, skip_serializing_if = "Option::is_none", with = "saved")]
    pub(crate) account: Option<AccountId>,
    /// the authors its edits are signed as, or `None` if an earlier build saved it
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub(crate) authors: Option<Authors>,
    pub(crate) root_hash: Option<FileHash>,
    /// the generation of that root, or `None` if an earlier build saved it
    #[serde(default, skip_serializing_if = "Option::is_none", with = "saved")]
    pub(crate) root_generation: Option<Generation>,
    pub(crate) last_synced_at: Option<u64>,
    pub(crate) base: Tree,
    pub(crate) changes: Vec<ItemEdit>,
    #[serde(with = "saved")]
    pub(crate) root_history: Vec<RootBackup>,
    /// the newest time stamped or observed
    pub(crate) clock: u64,
    /// the client's blob cache
    pub(crate) blob_cache: Option<CacheDump>,
    /// the document files with edits the account has not merged in
    pub(crate) documents: Vec<Pending>,
    /// the document files whose edits were not sent and are kept
    pub(crate) kept: Vec<Kept>,
    /// the items the last write made, which the next fetch reads again
    pub(crate) rewritten: BTreeSet<ItemId>,
    /// the documents made here that no sync has sent
    pub(crate) created: BTreeMap<ItemId, NewDocument>,
    /// the copies of pages that writers edited and have not closed
    pub(crate) copies: Vec<Pending>,
    /// the highest counter of the ids each page edited here has held
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub(crate) page_counters: Vec<(ItemId, PageId, u64)>,
    /// the items another device deleted that this device is putting back
    pub(crate) restoring: BTreeMap<ItemId, Arc<Item>>,
    /// what the next report lists
    #[serde(default, skip_serializing_if = "Unreported::is_empty")]
    pub(crate) unreported: Unreported,
    /// the overwritten fields an earlier build saved to report
    #[serde(default, skip_serializing, with = "saved")]
    pub(crate) overwritten: Vec<OverwrittenFields>,
}

/// one log entry
#[derive(Debug, Serialize, Deserialize)]
pub(crate) struct Record {
    pub(crate) version: u32,
    /// the entry's number, one more than the entry before it
    pub(crate) seq: u64,
    pub(crate) entry: Entry,
}

/// one change to the library, as a log entry records it
#[derive(Debug, Clone, Serialize, Deserialize)]
pub(crate) enum Entry {
    /// the device the log is written under, as its first entry
    Device(DeviceId),
    /// the account the log is written under, once a token names it
    Account(#[serde(with = "saved")] AccountId),
    /// the authors the edits of the log are signed as, before the first of them
    Authors(Authors),
    /// a local edit was queued
    Edit(ItemEdit),
    /// a sync changed the base, recorded as a difference, and the queue, recorded whole
    Synced {
        root_hash: Option<FileHash>,
        /// the generation of that root, or `None` if an earlier build saved it
        #[serde(default, skip_serializing_if = "Option::is_none", with = "saved")]
        root_generation: Option<Generation>,
        last_synced_at: Option<u64>,
        upserted: Vec<(ItemId, Arc<Item>)>,
        removed: Vec<ItemId>,
        changes: Vec<ItemEdit>,
        #[serde(with = "saved")]
        root_history: Vec<RootBackup>,
        clock: u64,
        /// the document edits, recorded whole
        documents: Vec<Pending>,
        kept: Vec<Kept>,
        rewritten: BTreeSet<ItemId>,
        created: BTreeMap<ItemId, NewDocument>,
        restoring: BTreeMap<ItemId, Arc<Item>>,
        #[serde(default, skip_serializing_if = "Unreported::is_empty")]
        unreported: Unreported,
        /// the overwritten fields an earlier build saved to report
        #[serde(default, skip_serializing, with = "saved")]
        overwritten: Vec<OverwrittenFields>,
    },
    /// a document was made here
    Created {
        change: ItemEdit,
        document: NewDocument,
    },
    /// a document file's edits start again from a new local copy
    Anchored(Pending),
    /// a document file was edited
    FileEdit {
        id: ItemId,
        #[serde(with = "saved")]
        file: EditableFile,
        edit: Logged,
    },
    /// a conflict copy was discarded
    Discarded {
        id: ItemId,
        #[serde(with = "saved")]
        file: EditableFile,
        /// the copy the edits start from, which only an entry without `at` is read by
        anchor: FileHash,
        /// the copy's place in the list of them, or `None` if an earlier build saved it, which
        /// discarded each one on the anchor
        #[serde(default, skip_serializing_if = "Option::is_none")]
        at: Option<usize>,
    },
    /// a writer made the first edit to its copy of a page
    CopyOpened(Pending),
    /// a writer edited its copy of a page
    CopyEdit {
        id: ItemId,
        #[serde(with = "saved")]
        file: EditableFile,
        edit: Logged,
    },
    /// a writer's copy of a page was merged into the page's edits
    CopyClosed {
        id: ItemId,
        #[serde(with = "saved")]
        file: EditableFile,
        /// the highest counter of the page's ids, if it was merged
        #[serde(default, skip_serializing_if = "Option::is_none")]
        counter: Option<u64>,
    },
    /// a writer's copy of a page could not be merged and was kept
    CopyKept {
        id: ItemId,
        #[serde(with = "saved")]
        file: EditableFile,
        #[serde(with = "saved")]
        reason: ConflictReason,
    },
    /// a document another device deleted is being put back
    Restoring { id: ItemId, item: Arc<Item> },
    /// an edit or a merge found fields both sides changed, for the next report
    Overwritten(#[serde(with = "saved")] OverwrittenFields),
}

/// what a sync's entry records besides the base and the times
#[derive(Debug, Clone, PartialEq)]
pub(crate) struct Synced {
    pub(crate) root_hash: Option<FileHash>,
    pub(crate) root_generation: Option<Generation>,
    pub(crate) changes: Vec<ItemEdit>,
    pub(crate) root_history: Vec<RootBackup>,
    pub(crate) documents: Vec<Pending>,
    pub(crate) kept: Vec<Kept>,
    pub(crate) rewritten: BTreeSet<ItemId>,
    pub(crate) created: BTreeMap<ItemId, NewDocument>,
    pub(crate) restoring: BTreeMap<ItemId, Arc<Item>>,
    pub(crate) unreported: Unreported,
}

/// the device and account a library is saved under
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct Owner {
    pub(crate) device: DeviceId,
    /// absent until a token names one
    pub(crate) account: Option<AccountId>,
}

/// the authors a library signs its edits as
///
/// Both are drawn at random with each new library, so no two libraries, not even one signed in
/// again as the same device, give an id twice.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub(crate) struct Authors {
    /// the author of what is drawn on a page
    pub(crate) pages: InstallId,
    /// the author of the page list of a `.content`
    pub(crate) contents: InstallId,
}

impl Authors {
    /// one new author of both
    pub(crate) fn mint() -> Self {
        Self::one(InstallId::mint())
    }

    /// `install` as the author of both
    pub(crate) const fn one(install: InstallId) -> Self {
        Self {
            pages: install,
            contents: install,
        }
    }

    /// a new author of pages for a library an earlier build saved, whose saved edits to a
    /// `.content` are made again as `derived`, the author it had
    pub(crate) fn upgraded(derived: InstallId) -> Self {
        Self {
            pages: InstallId::mint(),
            contents: derived,
        }
    }
}

#[cfg(test)]
impl Owner {
    /// the device `device` of an account no token named
    pub(crate) fn named(device: &str) -> Self {
        Self {
            device: DeviceId::new(device),
            account: None,
        }
    }
}

/// the entries written since they were last taken to save, and what the log records so far
#[derive(Debug)]
pub(crate) struct Journal {
    /// the number of the last entry written
    pub(crate) seq: u64,
    /// the number of the last entry the platform has stored
    pub(crate) saved: u64,
    pub(crate) unsaved: Vec<Record>,
    /// the base as the log records it
    pub(crate) saved_base: Arc<Tree>,
    /// what the last sync's entry recorded, if this journal wrote one
    pub(crate) last_sync: Option<Synced>,
    /// whether another entry has been written since the last sync's
    pub(crate) edited: bool,
    /// whether a sync has changed the library without writing its entry yet
    pub(crate) sync_due: bool,
    pub(crate) owner: Owner,
    /// whether the saved state lacks the owner's account, which the next entry then names
    account_due: bool,
    /// absent until a load gives them
    pub(crate) authors: Option<Authors>,
    /// the authors if the saved state lacks them, which the next entry then names
    authors_due: Option<Authors>,
}

impl Journal {
    pub(crate) const fn new(seq: u64, saved_base: Arc<Tree>, owner: Owner) -> Self {
        Self {
            seq,
            saved: seq,
            unsaved: Vec::new(),
            saved_base,
            last_sync: None,
            edited: false,
            sync_due: false,
            owner,
            account_due: seq == 0,
            authors: None,
            authors_due: None,
        }
    }

    /// sign the edits as `authors`, which the saved state does not hold yet
    pub(crate) const fn sign_as(&mut self, authors: Authors) {
        self.authors = Some(authors);
        self.authors_due = Some(authors);
    }

    /// take `account` for the owner's if the saved state names none
    pub(crate) fn claim_for(&mut self, account: Option<AccountId>) {
        if self.owner.account.is_none() && account.is_some() {
            self.owner.account = account;
            self.account_due = true;
        }
    }

    pub(crate) fn record(&mut self, entry: Entry) {
        if self.seq == 0 {
            self.push(Entry::Device(self.owner.device.clone()));
        }
        if std::mem::take(&mut self.account_due)
            && let Some(account) = self.owner.account.clone()
        {
            self.push(Entry::Account(account));
        }
        if let Some(authors) = self.authors_due.take() {
            self.push(Entry::Authors(authors));
        }
        self.push(entry);
    }

    fn push(&mut self, entry: Entry) {
        self.edited = true;
        self.seq = self.seq.saturating_add(1);
        self.unsaved.push(Record {
            version: FORMAT_VERSION,
            seq: self.seq,
            entry,
        });
    }

    /// the difference between `base` and the base the log last recorded
    pub(crate) fn base_change(
        &mut self,
        base: &Arc<Tree>,
    ) -> (Vec<(ItemId, Arc<Item>)>, Vec<ItemId>) {
        let mut upserted = Vec::new();
        let mut removed = Vec::new();
        for change in base.changes_from(&self.saved_base) {
            match change {
                ItemChange::Added(id, item)
                | ItemChange::Changed {
                    id, after: item, ..
                } => {
                    upserted.push((*id, Arc::clone(item)));
                }
                ItemChange::Removed(id) => removed.push(*id),
            }
        }
        self.saved_base = Arc::clone(base);
        (upserted, removed)
    }

    /// the records not yet taken, to write outside the lock that guards the journal
    pub(crate) fn take(&mut self) -> Vec<Record> {
        std::mem::take(&mut self.unsaved)
    }
}

/// more than a page edit's entry takes besides the op's bytes
const PAGE_EDIT_ROOM: usize = 128;

/// about the bytes one item takes in a sync's entry, which lists each item the base changed
const ENTRY_BYTES_PER_ITEM: usize = 1200;

/// about the bytes an entry takes besides the items it lists
const ENTRY_ROOM: usize = 512;

impl Entry {
    /// about the bytes the entry takes as json, to size the buffer it is written into
    const fn written_estimate(&self) -> usize {
        let items = match self {
            Self::Synced {
                upserted, changes, ..
            } => upserted.len().saturating_add(changes.len()),
            _ => 0,
        };
        items
            .saturating_mul(ENTRY_BYTES_PER_ITEM)
            .saturating_add(ENTRY_ROOM)
    }
}

/// the first byte of a page edit's entry
const BINARY: u8 = 0;

/// the first byte of the entry of an edit to a writer's copy of a page
const COPY_BINARY: u8 = 1;

/// a page edit's entry, with every field of its [`Record`] and the op's bytes
#[derive(Serialize)]
struct PageEditOut<'record> {
    version: u32,
    seq: u64,
    id: ItemId,
    page: PageId,
    stamp: Stamp,
    op: &'record [u8],
}

#[derive(Deserialize)]
struct PageEditIn {
    version: u32,
    seq: u64,
    id: ItemId,
    page: PageId,
    stamp: Stamp,
    op: Vec<u8>,
}

impl Record {
    #[expect(clippy::expect_used, reason = "serializing plain data cannot fail")]
    pub(crate) fn write(&self) -> Vec<u8> {
        if let Entry::FileEdit {
            id,
            file: EditableFile::Page(page),
            edit:
                Logged {
                    op: FileOp::Page(PageOp(op)),
                    stamp,
                },
        }
        | Entry::CopyEdit {
            id,
            file: EditableFile::Page(page),
            edit:
                Logged {
                    op: FileOp::Page(PageOp(op)),
                    stamp,
                },
        } = &self.entry
        {
            let entry = PageEditOut {
                version: self.version,
                seq: self.seq,
                id: *id,
                page: *page,
                stamp: *stamp,
                op,
            };
            let first = if matches!(self.entry, Entry::CopyEdit { .. }) {
                COPY_BINARY
            } else {
                BINARY
            };
            let mut out = Vec::with_capacity(op.len().saturating_add(PAGE_EDIT_ROOM));
            out.push(first);
            postcard::to_extend(&entry, out).expect("a log entry is plain data and serializes")
        } else {
            let mut out = Vec::with_capacity(self.entry.written_estimate());
            serde_json::to_writer(&mut out, self)
                .expect("a log entry is plain data and serializes");
            out
        }
    }

    /// read a log entry, with its number, or only its number for one that changes nothing now
    fn read<T>(bytes: &[u8]) -> Result<(u64, Option<Self>), LoadError<T>> {
        if let Some((&first @ (BINARY | COPY_BINARY), rest)) = bytes.split_first() {
            let PageEditIn {
                version,
                seq,
                id,
                page,
                stamp,
                op,
            } = postcard::from_bytes(rest).map_err(LoadError::malformed)?;
            readable(version)?;
            let file = EditableFile::Page(page);
            let edit = Logged {
                op: FileOp::Page(PageOp(op.into())),
                stamp,
            };
            let entry = if first == COPY_BINARY {
                Entry::CopyEdit { id, file, edit }
            } else {
                Entry::FileEdit { id, file, edit }
            };
            Ok((
                seq,
                Some(Self {
                    version,
                    seq,
                    entry,
                }),
            ))
        } else {
            match read_versioned::<Self, T>(bytes) {
                Ok(mut record) => {
                    readable(record.version)?;
                    record.entry = record.entry.listed();
                    Ok((record.seq, Some(record)))
                }
                Err(error) => match serde_json::from_slice(bytes) {
                    Ok(Retired {
                        version,
                        seq,
                        entry: RetiredEntry::Saving,
                    }) => {
                        readable(version)?;
                        Ok((seq, None))
                    }
                    Err(_) => Err(error),
                },
            }
        }
    }
}

/// a log entry earlier builds wrote that changes nothing now
#[derive(Deserialize)]
struct Retired {
    version: u32,
    seq: u64,
    entry: RetiredEntry,
}

#[derive(Deserialize)]
enum RetiredEntry {
    /// entries were taken to save for the first time
    Saving,
}

pub(crate) fn read_snapshot<T>(bytes: &[u8]) -> Result<State, LoadError<T>> {
    let mut state: State = read_versioned(bytes)?;
    readable(state.version)?;
    state.created = listed_documents(std::mem::take(&mut state.created));
    state.restoring = listed_items(std::mem::take(&mut state.restoring));
    Ok(state)
}

/// saved documents, their bodies named as files of the ids they are kept under
fn listed_documents(documents: BTreeMap<ItemId, NewDocument>) -> BTreeMap<ItemId, NewDocument> {
    documents
        .into_iter()
        .map(|(id, document)| (id, document.listed_under(id)))
        .collect()
}

/// saved items, their files named as files of the ids they are kept under
fn listed_items<Items: FromIterator<(ItemId, Arc<Item>)>>(
    items: impl IntoIterator<Item = (ItemId, Arc<Item>)>,
) -> Items {
    items
        .into_iter()
        .map(|(id, item)| (id, Item::shared_under(item, id)))
        .collect()
}

impl Entry {
    /// the same entry, each item's files named as files of that item, as a saved entry is
    /// read back
    fn listed(self) -> Self {
        match self {
            Self::Synced {
                root_hash,
                root_generation,
                last_synced_at,
                upserted,
                removed,
                changes,
                root_history,
                clock,
                documents,
                kept,
                rewritten,
                created,
                restoring,
                unreported,
                overwritten,
            } => Self::Synced {
                root_hash,
                root_generation,
                last_synced_at,
                upserted: listed_items(upserted),
                removed,
                changes,
                root_history,
                clock,
                documents,
                kept,
                rewritten,
                created: listed_documents(created),
                restoring: listed_items(restoring),
                unreported,
                overwritten,
            },
            Self::Created { change, document } => {
                let id = change.id();
                Self::Created {
                    change,
                    document: document.listed_under(id),
                }
            }
            Self::Restoring { id, item } => Self::Restoring {
                id,
                item: Item::shared_under(item, id),
            },
            other => other,
        }
    }
}

/// read a snapshot or a json log entry, which the caller checks the version of
// one of another version may not read at all, and then its version is the error
fn read_versioned<'bytes, T: Deserialize<'bytes>, E>(
    bytes: &'bytes [u8],
) -> Result<T, LoadError<E>> {
    serde_json::from_slice(bytes).map_err(|error| match check_version(bytes) {
        Ok(()) => LoadError::malformed(error),
        Err(version) => version,
    })
}

/// read log entries in order, skipping those up to `covered` and repeats
pub(crate) fn read_log<T>(
    covered: u64,
    log: impl IntoIterator<Item = impl AsRef<[u8]>>,
) -> Result<Vec<Record>, LoadError<T>> {
    let mut records = log
        .into_iter()
        .map(|bytes| Record::read(bytes.as_ref()))
        .collect::<Result<Vec<(u64, Option<Record>)>, LoadError<T>>>()?;
    records.sort_by_key(|(seq, _)| *seq);
    records.dedup_by_key(|(seq, _)| *seq);
    records.retain(|(seq, _)| *seq > covered);
    for (expected, (found, _)) in (covered.saturating_add(1)..).zip(&records) {
        if *found != expected {
            return Err(LoadError::Gap {
                expected,
                found: *found,
            });
        }
    }
    Ok(records
        .into_iter()
        .filter_map(|(_, record)| record)
        .collect())
}

/// whether `snapshot` and the log entries `records` after it are all `client`'s
///
/// The accounts are compared only where both sides name one.
pub(crate) fn is_clients<T>(
    snapshot: Option<&State>,
    records: &[Record],
    client: &Owner,
) -> Result<bool, LoadError<T>> {
    let unnamed = snapshot.is_none_or(|snapshot| snapshot.seq == 0)
        && records
            .first()
            .is_some_and(|record| record.seq != 1 || !matches!(record.entry, Entry::Device(_)));
    let devices = records.iter().filter_map(|record| match &record.entry {
        Entry::Device(device) => Some(device),
        _ => None,
    });
    let accounts = records.iter().filter_map(|record| match &record.entry {
        Entry::Account(account) => Some(account),
        _ => None,
    });
    if unnamed {
        Err(LoadError::malformed(
            <serde_json::Error as serde::de::Error>::custom(
                "the log does not start with its device",
            ),
        ))
    } else {
        let same_device = snapshot
            .map(|snapshot| &snapshot.device)
            .into_iter()
            .chain(devices)
            .all(|device| *device == client.device);
        let same_account = client.account.as_ref().is_none_or(|client| {
            snapshot
                .and_then(|snapshot| snapshot.account.as_ref())
                .into_iter()
                .chain(accounts)
                .all(|account| account == client)
        });
        Ok(same_device && same_account)
    }
}

/// check the version of what did not read
fn check_version<T>(bytes: &[u8]) -> Result<(), LoadError<T>> {
    #[derive(Deserialize)]
    struct Versioned {
        version: u32,
    }
    let Versioned { version } = serde_json::from_slice(bytes).map_err(LoadError::malformed)?;
    readable(version)
}

const fn readable<T>(version: u32) -> Result<(), LoadError<T>> {
    if version == FORMAT_VERSION {
        Ok(())
    } else {
        Err(LoadError::Version {
            found: version,
            expected: FORMAT_VERSION,
        })
    }
}

#[cfg(test)]
mod tests {
    use super::{Entry, FORMAT_VERSION, Owner, Record, State};
    use crate::auth::DeviceId;
    use crate::entities::PageId;
    use crate::fake::id;
    use crate::library::document::{EditableFile, FileOp, Logged, PageOp};
    use crate::library::stamp::Stamp;
    use std::assert_matches;
    use std::error::Error as _;

    /// the error of a load from memory, which cannot fail to read its store
    type LoadError = super::LoadError<std::convert::Infallible>;

    fn read_snapshot(bytes: &[u8]) -> Result<State, LoadError> {
        super::read_snapshot(bytes)
    }

    fn read_log(
        covered: u64,
        log: impl IntoIterator<Item = impl AsRef<[u8]>>,
    ) -> Result<Vec<Record>, LoadError> {
        super::read_log(covered, log)
    }

    /// the parts of a fuzz seed, which `fuzz/src/lib.rs` splits the same way
    fn parts(mut seed: &[u8]) -> Vec<&[u8]> {
        const SEPARATOR: &[u8] = b"\xffRMFUZZ\xff";
        let mut out = Vec::new();
        while let Some(at) = seed
            .windows(SEPARATOR.len())
            .position(|window| window == SEPARATOR)
        {
            out.push(&seed[..at]);
            seed = &seed[at + SEPARATOR.len()..];
        }
        out.push(seed);
        out
    }

    /// the fuzz seeds hold a snapshot and the log entries of every kind, as they were saved
    #[test]
    fn a_state_saved_earlier_reads_and_is_written_back_byte_for_byte() {
        let seeds = std::path::Path::new(concat!(
            env!("CARGO_MANIFEST_DIR"),
            "/../fuzz/seeds/restore"
        ));
        if !seeds.is_dir() {
            // the published crate carries no fuzz seeds
            eprintln!("note: fuzz/seeds is absent; skipping the saved state check");
            return;
        }
        let (mut snapshots, mut entries) = (0, 0);
        for name in ["log-only", "snapshot-and-log", "snapshot-only"] {
            let seed = std::fs::read(seeds.join(name)).unwrap();
            let parts = parts(&seed);
            let (snapshot, log) = parts.split_first().unwrap();
            if !snapshot.is_empty() {
                let state: State = read_snapshot(snapshot).unwrap();
                assert_eq!(serde_json::to_vec(&state).unwrap(), *snapshot, "{name}");
                snapshots += 1;
            }
            for entry in log {
                let (_, record) = Record::read::<std::convert::Infallible>(entry).unwrap();
                assert_eq!(record.unwrap().write(), *entry, "{name}");
                entries += 1;
            }
        }
        assert!(snapshots == 2 && entries > 20, "{snapshots} {entries}");
    }

    #[test]
    fn every_error_renders_its_message() {
        let json = serde_json::from_slice::<serde_json::Value>(b"{").unwrap_err();
        let cases = [
            (
                LoadError::Version {
                    found: 2,
                    expected: 1,
                },
                "the saved state is version 2, but this build reads 1".to_owned(),
            ),
            (
                LoadError::malformed(json),
                "the saved state could not be read".to_owned(),
            ),
            (
                LoadError::malformed(postcard::Error::DeserializeUnexpectedEnd),
                "the saved state could not be read".to_owned(),
            ),
            (
                LoadError::Gap {
                    expected: 2,
                    found: 4,
                },
                "the saved log holds entry 4 where entry 2 should be".to_owned(),
            ),
        ];
        for (error, text) in cases {
            assert_eq!(error.to_string(), text);
        }
    }

    #[test]
    fn unreadable_state_keeps_its_cause_as_its_source() {
        let error = read_snapshot(b"not json").unwrap_err();
        assert_matches!(error, LoadError::Malformed(_));
        assert!(
            error
                .source()
                .is_some_and(|source| source.downcast_ref::<crate::JsonError>().is_some())
        );
        let page_edit = Record::read::<std::convert::Infallible>(&[super::BINARY, 1]).unwrap_err();
        assert_matches!(page_edit, LoadError::Malformed(_));
        assert!(
            page_edit
                .source()
                .is_some_and(|source| source.downcast_ref::<crate::PostcardError>().is_some())
        );
        assert_matches!(
            read_log(0, &[br#"{"version":7}"#.to_vec()]),
            Err(LoadError::Version {
                found: 7,
                expected: 1
            })
        );
    }

    #[test]
    fn what_earlier_builds_saved_about_saving_still_loads() {
        let snapshot =
            crate::library::ledger::Ledger::empty(Owner::named("a-device")).snapshot(None);
        let mut saved = serde_json::to_value(&snapshot).unwrap();
        saved["saves"] = serde_json::Value::Bool(true);
        assert!(read_snapshot(&serde_json::to_vec(&saved).unwrap()).is_ok());

        let device = Record {
            version: FORMAT_VERSION,
            seq: 1,
            entry: Entry::Device(DeviceId::new("a-device")),
        };
        let saving = br#"{"version":1,"seq":2,"entry":"Saving"}"#.to_vec();
        let closed = Record {
            version: FORMAT_VERSION,
            seq: 3,
            entry: Entry::CopyClosed {
                id: id("doc"),
                file: EditableFile::Page(PageId::named("page")),
                counter: None,
            },
        };
        let records = read_log(0, [device.write(), saving, closed.write()]).unwrap();
        let seqs: Vec<u64> = records.iter().map(|record| record.seq).collect();
        assert_eq!(seqs, [1, 3]);
    }

    #[test]
    fn a_snapshot_and_the_log_entries_are_saved_under_these_names() {
        let snapshot =
            crate::library::ledger::Ledger::empty(Owner::named("a-device")).snapshot(None);
        let saved = serde_json::to_value(&snapshot).unwrap();
        assert_eq!(saved["version"], 1);
        let keys: Vec<&str> = saved
            .as_object()
            .unwrap()
            .keys()
            .map(String::as_str)
            .collect();
        assert_eq!(
            keys,
            [
                "version",
                "seq",
                "device",
                "root_hash",
                "last_synced_at",
                "base",
                "changes",
                "root_history",
                "clock",
                "blob_cache",
                "documents",
                "kept",
                "rewritten",
                "created",
                "copies",
                "restoring",
            ]
        );
        assert!(read_snapshot(&serde_json::to_vec(&snapshot).unwrap()).is_ok());

        let record = |entry| {
            let record = Record {
                version: FORMAT_VERSION,
                seq: 7,
                entry,
            };
            serde_json::from_slice::<serde_json::Value>(&record.write()).unwrap()
        };
        let closed = record(Entry::CopyClosed {
            id: id("doc"),
            file: EditableFile::Page(PageId::named("page")),
            counter: None,
        });
        assert_eq!(
            closed["entry"],
            serde_json::json!({"CopyClosed": {"id": id("doc"), "file": {"Page": PageId::named("page")}}})
        );
        let names = [
            "Device",
            "Account",
            "Authors",
            "Edit",
            "Synced",
            "Created",
            "Anchored",
            "FileEdit",
            "Discarded",
            "CopyOpened",
            "CopyEdit",
            "CopyClosed",
            "CopyKept",
            "Restoring",
            "Overwritten",
        ];
        // a name that is not an entry's is refused, so every name above is one
        for name in names {
            let unit = format!(r#"{{"version":1,"seq":1,"entry":"{name}"}}"#);
            let error = match read_log(0, &[unit.into_bytes()]) {
                Ok(_) => continue,
                Err(error @ LoadError::Malformed(_)) => error.source().unwrap().to_string(),
                Err(other) => panic!("{other:?}"),
            };
            assert!(!error.contains("unknown variant"), "{name}: {error}");
        }
        let unknown = br#"{"version":1,"seq":1,"entry":"Forgotten"}"#.to_vec();
        assert_matches!(read_log(0, &[unknown]), Err(LoadError::Malformed(_)));
    }

    #[test]
    fn a_page_edit_of_another_version_is_refused() {
        let edit = |version: u32, copy: bool| {
            let id = id("doc");
            let file = EditableFile::Page(PageId::named("page"));
            let edit = Logged {
                op: FileOp::Page(PageOp(vec![1, 2, 3].into())),
                stamp: Stamp::never(),
            };
            let entry = if copy {
                Entry::CopyEdit { id, file, edit }
            } else {
                Entry::FileEdit { id, file, edit }
            };
            Record {
                version,
                seq: 1,
                entry,
            }
            .write()
        };
        for copy in [false, true] {
            assert_eq!(read_log(0, &[edit(FORMAT_VERSION, copy)]).unwrap().len(), 1);
            for other in [0, 2, 5] {
                assert_matches!(
                    read_log(0, &[edit(other, copy)]),
                    Err(LoadError::Version { found, expected: 1 }) if found == other
                );
            }
        }
    }
}
