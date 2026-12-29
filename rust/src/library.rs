//! a local copy of an account that works offline and syncs
//!
//! A [`Library`] holds every item of the account: its documents, folders and
//! [templates](Template). An edit applies to it at once and is queued. A [`sync`](Library::sync) fetches the account, merges the queued edits with it
//! and sends the result in one write. When an edit and the account changed the same field,
//! the later change wins, and an edit that loses is reported in
//! [`SyncReport::lost_edits`].
//!
//! [`Handles`] hands out the items, on a `&Library` or an `&Arc<Library>`. An item whose
//! folder is missing, or whose parents lead back to it, is under neither the root nor the
//! trash: its [`top`](Document::top) is [`Top::Stray`] and [`stray`](Handles::stray) lists
//! it. An app should show it with a warning. Nothing is written to fix its parent.
//!
//! A library saves itself through the platform's
//! [state store](crate::platform::Platform::state) when it syncs and when
//! [`save`](Library::save) is called; [`load`](Library::load) rebuilds it. An edit made since
//! then is lost when the program quits, so call `save` after edits that must survive a quit.
//! Document bodies and pages, and template definitions, are kept in the platform's
//! [`Store`](crate::platform::Store).
//!
//! # Examples
//!
//! ```no_run
//! # #[cfg(feature = "native")]
//! # async fn example(api: rmapi::Client<rmapi::platform::native::NativePlatform>)
//! # -> Result<(), Box<dyn std::error::Error>> {
//! use rmapi::library::{Handles, Library, LibraryOptions, Place, SyncOptions};
//!
//! let library = Library::load(api, &LibraryOptions::default()).await?;
//! library.sync(&SyncOptions::default()).await?;
//!
//! library.root().create_folder("reading");
//! library.save().await?;
//! library.sync(&SyncOptions::default()).await?;
//! # Ok(())
//! # }
//! ```

#[cfg(feature = "archive")]
mod archive;
mod change;
#[cfg(test)]
mod convergence;
mod diff;
mod document;
mod entry;
mod error;
mod journal;
mod ledger;
mod report;
mod saved;
mod stamp;
#[cfg(test)]
mod stress;
mod tree;
mod units;

// rustdoc lists the methods of `Library` in the order of these modules
mod loading;

mod reading;

mod editing;

mod bodies;

mod open;

mod files;

mod saving;

mod pass;

mod until_sent;

mod status;

mod upkeep;

mod tags;

#[expect(
    clippy::inline_modules,
    reason = "the sealed-trait idiom: a private module of the markers that seal the library's traits"
)]
mod sealed {
    /// what seals [`LibraryRef`](super::LibraryRef)
    #[expect(
        unnameable_types,
        reason = "sealed: only this crate implements the trait"
    )]
    pub trait LibraryRef {}

    /// what seals [`Handles`](super::Handles)
    #[expect(
        unnameable_types,
        reason = "sealed: only this crate implements the trait"
    )]
    pub trait Handles {}

    /// what seals [`Place`](super::Place)
    #[expect(
        unnameable_types,
        reason = "sealed: only this crate implements the trait"
    )]
    pub trait Place {}
}

#[cfg(feature = "archive")]
pub use archive::ArchiveChunks;
use change::ItemEdit;
use diff::derive;
#[cfg(feature = "bindings")]
pub use document::ConflictKind;
pub use document::{ConflictReason, ContentConflict, CopyError, EditableFile};
pub use entry::{
    Changes, Destination, Document, DocumentPage, Entries, EntriesIntoIter, EntriesIter, Entry,
    EntryFile, Folder, HighlightSource, Location, PageHighlight, Place, Root, Stray, Template, Top,
    Trash,
};
#[cfg(feature = "template")]
pub use error::DrawingError;
#[cfg(feature = "archive")]
pub use error::ExportError;
pub use error::{
    BodyError, ConflictError, ContentError, CopyPagesError, CreateError, DefinitionError,
    FetchError, FileError, MoveError, NotHeld, OpenPageError, PageError, PurgeError, RestoreError,
    StoreBodyError, SyncError, UntilSentError,
};
use error::{FetchFailure, ReadFailure};
pub use files::Conflict;
#[cfg(fuzzing)]
pub(crate) use files::merge_page;
pub use journal::LoadError;
pub use ledger::RootBackup;
use ledger::Staged;
pub use loading::{LibraryOptions, LoadFailed};
pub use open::{OpenPage, PageEdit};
pub use pass::SyncOptions;
pub use reading::{Handles, LibraryRef, LibraryVersion};
pub use report::{
    DocumentFile, FileConflict, LostChange, LostEdit, LostReason, OverwrittenFields, SyncReport,
};
use stamp::Stamp;
use stamp::StampSource;
use stamp::Stamped;
pub use status::{
    FetchProgress, SendProgress, SyncFailure, SyncFailureKind, SyncOutcome, SyncProgress,
    SyncStatus,
};
pub use tags::{TagNames, TagNamesIntoIter, TagNamesIter};
pub use tree::{ContentKind, SharedContent};
use tree::{Item, Tree};

use crate::client::Client;
use crate::coalesce::{Coalescer, Failure};
use crate::entities::{BodyKind, FileHash, ItemFile, ItemId};
use crate::error::Error;
use crate::flight::Flights;
use crate::platform::{Blob, Platform, Store as _};
use crate::poison::lock;
use bytes::Bytes;
use ledger::Ledger;
use std::fmt::{self, Debug, Formatter};
use std::sync::atomic::{AtomicU64, AtomicUsize, Ordering};
use std::sync::{Arc, Mutex};

/// how many item reads to have in flight at once
// each asks for one or two files at a time, so this keeps a platform's 32 requests busy even
// when one answer of a batch is slow, and leaves a call made during a first sync a short queue
const FETCH_CONCURRENCY: usize = 80;

/// how many lost races a sync absorbs before giving up
const MAX_ATTEMPTS: u32 = 5;

/// the result of a page read over the platform `P`
pub(crate) type PageResult<T, P> = Result<T, PageError<<P as Platform>::Error>>;

/// the result of a page open over the platform `P`
pub(crate) type OpenResult<T, P> = Result<T, OpenPageError<<P as Platform>::Error>>;

/// the result of a template definition call over the platform `P`
pub(crate) type DefinitionResult<T, P> = Result<T, DefinitionError<<P as Platform>::Error>>;

/// the result of a read of an item's `.content` over the platform `P`
pub(crate) type ReadResult<T, P> = Result<T, ReadFailure<<P as Platform>::Error>>;

/// the result of a fetch of the account's copy of a file over the platform `P`
pub(crate) type FetchResult<T, P> = Result<T, FetchFailure<<P as Platform>::Error>>;

/// the result of a library call on a `.content` over the platform `P`
pub(crate) type ContentResult<T, P> = Result<T, ContentError<<P as Platform>::Error>>;

/// the result of a copy of pages through the platform `P`
pub(crate) type CopyPagesResult<T, P> = Result<T, CopyPagesError<<P as Platform>::Error>>;

/// the result of a sync over the platform `P`
pub(crate) type SyncResult<T, P> = Result<T, SyncError<<P as Platform>::Error>>;

/// the result of a call of the store of the platform `P`
pub(crate) type StoreResult<T, P> = Result<T, StoreFailure<<P as Platform>::Error>>;

/// one item's answer from the store, or the error that the store gave it none
type Answer<O, T> = Result<O, Error<T>>;

/// the platform's store failed with `T`
#[derive(Debug)]
pub(crate) struct StoreFailure<T>(pub(crate) T);

/// the items of an account, held locally and synced with it
///
/// Create one with [`load`](Library::load). Every method but [`sign_out`](Library::sign_out)
/// takes `&self`, and the library stays readable and editable while a sync runs. Items come
/// from [`Handles`]; [`sync`](Library::sync) sends the edits and [`save`](Library::save)
/// saves them.
///
/// # Examples
///
/// ```no_run
/// # #[cfg(feature = "native")]
/// # async fn example(api: rmapi::Client<rmapi::platform::native::NativePlatform>)
/// # -> Result<(), Box<dyn std::error::Error>> {
/// use rmapi::library::{Handles, Library, LibraryOptions, SyncOptions};
///
/// let library = Library::load(api, &LibraryOptions::default()).await?;
/// let entries = library.entries();
/// for entry in &entries {
///     println!("{} {}", entry.id(), entry.name());
/// }
/// library.sync(&SyncOptions::default()).await?;
/// match library.changes_since(entries.version()) {
///     Some(changes) => {
///         for id in changes.removed() {
///             println!("removed {id}");
///         }
///         for entry in changes.changed() {
///             println!("now {} {}", entry.id(), entry.name());
///         }
///     }
///     None => println!("too far behind: read the entries again"),
/// }
/// # Ok(())
/// # }
/// ```
pub struct Library<P: Platform> {
    client: Arc<Client<P>>,
    /// store lookups made together, sent as one call
    held: Coalescer<FileHash, bool, Option<P::Error>>,
    /// blobs stored together, sent as one call
    kept: Coalescer<Blob, (), Option<P::Error>>,
    /// pages being put in the store, each read from the account once until it is stored
    mirroring: Flights<()>,
    stamps: StampSource,
    /// the lock on the state, not held across an await
    state: Mutex<State>,
    /// the lock that makes syncs run one at a time
    sync_gate: async_lock::Mutex<()>,
    /// the lock that makes `.content` edits and page opens run one at a time
    edit_gate: async_lock::Mutex<()>,
    /// the number of root reads that syncs have begun
    root_reads: AtomicU64,
    /// the number of the root read that the last finished sync was answered from
    answered: AtomicU64,
    /// the position through which every local edit is settled
    settled: AtomicU64,
    /// the number of syncs in flight
    active: AtomicUsize,
    /// whether a fetch mirrors the drawn pages of the documents it reads
    fetch_pages: bool,
    /// the stamp of the library's versions
    stamp: u32,
    /// the length of the last snapshot, which the next one reserves room for
    snapshot_len: AtomicUsize,
    /// the lock that makes saves run one at a time, and what they know
    saving: async_lock::Mutex<saving::Saving>,
    /// the event for every new version
    moved: event_listener::Event,
}

impl<P: Platform> Debug for Library<P> {
    fn fmt(&self, formatter: &mut Formatter<'_>) -> fmt::Result {
        formatter.debug_struct("Library").finish_non_exhaustive()
    }
}

/// the state a library's lock guards
#[derive(Debug)]
struct State {
    ledger: Ledger,
    /// the pages a writer holds
    open: open::OpenPages,
    /// the latest progress of the running fetch
    fetching: Option<FetchProgress>,
    /// the latest progress of the running send
    sending: Option<SendProgress>,
    /// the last sync failure
    last_failure: Option<SyncFailure>,
    /// edits given up by a sync that returned no report
    unreported: SyncReport,
    /// the `.content` a document's edits last made
    replayed: Option<files::Replayed>,
    /// the page a read last merged with a newer account copy
    merged_page: Option<files::MergedPage>,
}

impl State {
    /// keep `losses` for the next report: the overwritten fields in the ledger, which saves
    /// them, and the rest here
    fn carry(&mut self, mut losses: SyncReport) {
        for fields in std::mem::take(&mut losses.overwritten) {
            self.ledger.overwrote(fields);
        }
        self.unreported.absorb(losses);
    }
}

/// a sync's report so far, whose lost edits go to the next report if this one is dropped
struct Carried<'library> {
    state: &'library Mutex<State>,
    report: SyncReport,
}

impl<'library> Carried<'library> {
    /// start from what earlier syncs and puts left behind
    fn take(state: &'library Mutex<State>) -> Self {
        let mut held = lock(state);
        let mut report = std::mem::take(&mut held.unreported);
        report.overwritten.extend(held.ledger.take_overwritten());
        drop(held);
        Carried { state, report }
    }

    /// the report to give the caller
    fn reported(mut self) -> SyncReport {
        std::mem::take(&mut self.report)
    }
}

impl Drop for Carried<'_> {
    fn drop(&mut self) {
        let left = std::mem::take(&mut self.report).losses();
        if left != SyncReport::default() {
            lock(self.state).carry(left);
        }
    }
}

/// a count of one sync in flight, until dropped
struct Active<'library> {
    active: &'library AtomicUsize,
    state: &'library Mutex<State>,
}

impl<'library> Active<'library> {
    fn enter(active: &'library AtomicUsize, state: &'library Mutex<State>) -> Self {
        active.fetch_add(1, Ordering::SeqCst);
        Active { active, state }
    }
}

impl Drop for Active<'_> {
    fn drop(&mut self) {
        // only the last one out, so a waiter does not blank the fetch it queued behind
        if self.active.fetch_sub(1, Ordering::SeqCst) == 1 {
            let mut state = lock(self.state);
            state.fetching = None;
            state.sending = None;
        }
    }
}

impl<P: Platform> Library<P> {
    /// wake the waiters for a change if the version moved
    pub(crate) fn announce(&self) {
        let due = std::mem::take(&mut lock(&self.state).ledger.changes_log.unannounced);
        if due {
            self.moved.notify(usize::MAX);
        }
    }

    /// whether the store holds `hash`, a hash the store gives no answer for reading as not
    /// held, so it is fetched or stored again
    pub(crate) async fn holds(&self, hash: FileHash) -> StoreResult<bool, P> {
        Ok(self.ask_holds(hash).await?.unwrap_or(false))
    }

    /// whether the store holds `hash`, for a sync that gives up what the store does not
    /// hold: a store that gives no answer fails the sync, so the next sync asks again
    pub(crate) async fn surely_holds(&self, hash: FileHash) -> SyncResult<bool, P> {
        self.ask_holds(hash).await?.map_err(SyncError::Account)
    }

    /// whether the store holds `hash`, or the error that it gave no answer for it
    async fn ask_holds(&self, hash: FileHash) -> StoreResult<Answer<bool, P::Error>, P> {
        let store = self.store();
        loop {
            let answer = self
                .held
                .call(hash, async |hashes: &[FileHash]| {
                    each(hashes.len(), store.has(hashes).await)
                })
                .await;
            if let Some(answer) = store_answer(answer) {
                return answer;
            }
        }
    }

    /// whether the store holds each of `hashes`, in the order given, asked a platform's batch
    /// at a time
    pub(crate) async fn store_holds(
        &self,
        hashes: impl Iterator<Item = FileHash>,
    ) -> StoreResult<Vec<bool>, P> {
        let hashes: Vec<FileHash> = hashes.collect();
        let mut held = Vec::with_capacity(hashes.len());
        for batch in hashes.chunks(self.client.platform().max_batch().get()) {
            let mut answers = self.store().has(batch).await.map_err(StoreFailure)?;
            // one the store gives no answer for reads as not held
            answers.resize(batch.len(), false);
            held.append(&mut answers);
        }
        Ok(held)
    }

    /// store `bytes` under `hash`
    pub(crate) async fn keep(&self, hash: FileHash, bytes: Bytes) -> StoreResult<(), P> {
        let store = self.store();
        loop {
            let answer = self
                .kept
                .call(Blob::new(hash, bytes.clone()), async |blobs: &[Blob]| {
                    let count = blobs.len();
                    each(count, store.put(blobs).await.map(|()| vec![(); count]))
                })
                .await;
            // a put answers every blob it was given, so no blob is left without an answer
            if let Some(Ok(answer)) = store_answer(answer).transpose()? {
                return Ok(answer);
            }
        }
    }

    /// store `bytes` under `hash` unless the store holds it
    pub(crate) async fn keep_new(&self, hash: FileHash, bytes: Bytes) -> StoreResult<(), P> {
        if self.holds(hash).await? {
            Ok(())
        } else {
            self.keep(hash, bytes).await
        }
    }

    /// the blob stored under `hash`, if any
    pub(crate) async fn stored(&self, hash: FileHash) -> StoreResult<Option<Bytes>, P> {
        self.store().get(hash).await.map_err(StoreFailure)
    }

    fn stamp(&self) -> Stamp {
        self.stamps.next(crate::now_millis())
    }

    /// a stamp of this install at `millis`, a time an edit recorded, which may be earlier than
    /// the stamps already issued
    fn stamp_at(&self, millis: u64) -> Stamp {
        self.stamps.observe(millis);
        Stamp {
            millis,
            writer: stamp::Writer::Install(self.stamps.install()),
        }
    }

    /// the file of the body `kind` of the document `id`
    fn body_of(
        &self,
        id: &ItemId,
        kind: Option<BodyKind>,
    ) -> Result<ItemFile, StoreBodyError<P::Error>> {
        let state = lock(&self.state);
        let item = state
            .ledger
            .derived
            .get(*id)
            .ok_or(StoreBodyError::NotHeld(*id))?;
        match kind {
            Some(kind) => item.body(kind),
            None => item.default_body(),
        }
        .cloned()
        .ok_or(StoreBodyError::NoBody { id: *id, kind })
    }

    /// apply a sync's change to the library
    fn transition<T>(&self, change: impl FnOnce(&mut Ledger) -> T) -> T {
        self.transition_state(|state| change(&mut state.ledger))
    }

    /// [`transition`](Self::transition) for a change that also reaches the open pages
    fn transition_state<T>(&self, change: impl FnOnce(&mut State) -> T) -> T {
        let changed = {
            let mut state = lock(&self.state);
            let changed = change(&mut state);
            self.stamps.observe(state.ledger.clock);
            changed
        };
        self.announce();
        changed
    }
}

/// split one store call's result among the `asked` items, an error going to the first
fn each<O, E>(asked: usize, answered: Result<Vec<O>, E>) -> Vec<Result<O, Option<E>>> {
    match answered {
        Ok(answers) => answers.into_iter().map(Ok).collect(),
        Err(error) => std::iter::once(Err(Some(error)))
            .chain(std::iter::repeat_with(|| Err(None)).take(asked.saturating_sub(1)))
            .collect(),
    }
}

/// one item's answer from a store call, the error that the store gave it no answer, or
/// `None` if it must ask again
fn store_answer<O, T>(
    answer: Result<O, Failure<Option<T>>>,
) -> Option<Result<Answer<O, T>, StoreFailure<T>>> {
    match answer {
        Ok(answer) => Some(Ok(Ok(answer))),
        Err(Failure::Platform(Some(error))) => Some(Err(StoreFailure(error))),
        Err(Failure::Platform(None)) => None,
        Err(Failure::Unanswered { asked, answered }) => {
            Some(Ok(Err(Error::Unanswered { asked, answered })))
        }
    }
}

#[cfg(test)]
pub(crate) mod tests;
