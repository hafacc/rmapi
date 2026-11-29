//! rebuilding a library from what its platform saved

use super::journal::{self, LoadError};
use super::ledger::Ledger;
use super::saving::Saving;
use super::{Library, StampSource, State, SyncReport, open};
use crate::client::Client;
use crate::coalesce::Coalescer;
#[cfg(test)]
use crate::entities::InstallId;
use crate::flight::Flights;
use crate::platform::{Platform, SavedState, StateStore as _};
use std::error::Error as StdError;
use std::fmt::{self, Debug, Display, Formatter};
use std::sync::atomic::{AtomicU64, AtomicUsize};
use std::sync::{Arc, Mutex};

/// what a load read from the saved state: the ledger, and the sizes of its snapshot and records
struct ReadState {
    ledger: Ledger,
    sizes: (usize, Saving),
}

/// `ledger` once every saved record is replayed into it
fn settled(mut ledger: Ledger) -> Ledger {
    ledger.reproject();
    ledger.changes_log.reset();
    // edits queued before loading count as position one
    ledger.edits = u64::from(!ledger.changes.is_empty() || !ledger.documents.is_empty());
    ledger.place_queued();
    ledger
}

/// the choices made when a library is loaded
#[derive(Debug, Clone, PartialEq, Eq)]
#[expect(
    missing_copy_implementations,
    reason = "a later option may need a heap value, and Copy could not be taken back"
)]
pub struct LibraryOptions {
    /// whether a sync fetches each document's pages ahead of their first read (default: true)
    pub fetch_pages: bool,
}

impl Default for LibraryOptions {
    fn default() -> Self {
        Self { fetch_pages: true }
    }
}

/// a failed [`load`](Library::load), which gives the client back
///
/// The client can load the library again, for instance once the platform's
/// [state store](Platform::state) is cleared.
pub struct LoadFailed<P: Platform> {
    pub(crate) error: LoadError<P::Error>,
    client: Arc<Client<P>>,
}

impl<P: Platform> LoadFailed<P> {
    /// why the saved state could not be loaded
    #[must_use]
    pub const fn error(&self) -> &LoadError<P::Error> {
        &self.error
    }

    /// the client the load was given
    #[must_use]
    pub fn into_client(self) -> Arc<Client<P>> {
        self.client
    }

    /// why the saved state could not be loaded, and the client the load was given
    #[must_use]
    pub fn into_parts(self) -> (LoadError<P::Error>, Arc<Client<P>>) {
        (self.error, self.client)
    }

    /// clear the platform's [state store](Platform::state) and start an empty library of the
    /// client, which drops the edits the state held; the blobs in the platform's store stay
    ///
    /// # Errors
    /// [`LoadFailed`] with [`LoadError::State`] if the state store could not be cleared.
    pub async fn start_fresh(self, options: &LibraryOptions) -> Result<Library<P>, Self> {
        match self.client.platform().state().clear().await {
            Ok(()) => Ok(Library::from_read(self.client, None, options)),
            Err(error) => Err(Self {
                error: LoadError::State(error),
                client: self.client,
            }),
        }
    }
}

impl<P: Platform> Debug for LoadFailed<P> {
    fn fmt(&self, formatter: &mut Formatter<'_>) -> fmt::Result {
        formatter
            .debug_struct("LoadFailed")
            .field("error", &self.error)
            .field("client", &self.client)
            .finish()
    }
}

impl<P: Platform> Display for LoadFailed<P> {
    fn fmt(&self, formatter: &mut Formatter<'_>) -> fmt::Result {
        Display::fmt(&self.error, formatter)
    }
}

impl<P: Platform> StdError for LoadFailed<P> {
    fn source(&self) -> Option<&(dyn StdError + 'static)> {
        self.error.source()
    }
}

/// load the library
impl<P: Platform> Library<P> {
    /// rebuild the library from what it saved through the platform's
    /// [state store](Platform::state), offline
    ///
    /// `client` is a [`Client`] or an `Arc` of one, which [`client`](Library::client) shares.
    ///
    /// The saved state is tied to the client's device: with nothing saved the library starts
    /// empty under the client's device. State saved under another device, as by an earlier
    /// sign-in, is cleared from the state store and the library starts empty, since its unsent
    /// edits cannot be sent from this one; the blobs in the platform's store stay.
    ///
    /// # Errors
    /// [`LoadFailed`] with a [`LoadError`] if the state store fails, the saved bytes cannot be
    /// read, or the log has a gap; it gives the client back.
    pub async fn load(
        client: impl Into<Arc<Client<P>>>,
        options: &LibraryOptions,
    ) -> Result<Self, LoadFailed<P>> {
        let client = client.into();
        let read = match client.platform().state().load().await {
            Ok(saved) => Self::read_saved(&client, &saved),
            Err(error) => Err(LoadError::State(error)),
        };
        let read = match read {
            Ok(None) => client
                .platform()
                .state()
                .clear()
                .await
                .map(|()| None)
                .map_err(LoadError::State),
            read => read,
        };
        match read {
            Ok(read) => {
                let library = Self::from_read(client, read, options);
                library.reshow_edited().await;
                Ok(library)
            }
            Err(error) => Err(LoadFailed { error, client }),
        }
    }

    /// [`load`](Library::load) from what the state store held, which is left as it is
    #[cfg(test)]
    pub(crate) fn load_saved(
        client: impl Into<Arc<Client<P>>>,
        saved: &SavedState,
        options: &LibraryOptions,
    ) -> Result<Self, LoadFailed<P>> {
        let client = client.into();
        match Self::read_saved(&client, saved) {
            Ok(read) => Ok(Self::from_read(client, read, options)),
            Err(error) => Err(LoadFailed { error, client }),
        }
    }

    /// the library of `client` holding what was read, or an empty one
    fn from_read(
        client: Arc<Client<P>>,
        read: Option<ReadState>,
        options: &LibraryOptions,
    ) -> Self {
        let ReadState { ledger, sizes } = read.unwrap_or_else(|| ReadState {
            ledger: settled(Ledger::empty(client.device_id().clone())),
            sizes: (0, Saving::loaded(0)),
        });
        Self::with_ledger(client, ledger, options, sizes)
    }

    /// the ledger `saved` holds for `client` with the sizes it was saved as, or `None` if it
    /// was saved under another device
    fn read_saved(
        client: &Client<P>,
        saved: &SavedState,
    ) -> Result<Option<ReadState>, LoadError<P::Error>> {
        let snapshot = saved.snapshot().map(AsRef::as_ref);
        let log = saved.records();
        let Some(ledger) = Self::read_ledger(client, snapshot, log)? else {
            return Ok(None);
        };
        let logged = log.iter().map(bytes::Bytes::len).sum();
        Ok(Some(ReadState {
            ledger,
            sizes: (snapshot.map_or(0, <[u8]>::len), Saving::loaded(logged)),
        }))
    }

    /// the ledger the saved state holds, for `client`, or `None` if it is another device's
    fn read_ledger(
        client: &Client<P>,
        snapshot: Option<&[u8]>,
        log: &[impl AsRef<[u8]>],
    ) -> Result<Option<Ledger>, LoadError<P::Error>> {
        let device = client.device_id();
        let snapshot = snapshot.map(journal::read_snapshot).transpose()?;
        let saved = snapshot
            .as_ref()
            .map_or(device, |snapshot| &snapshot.device);
        let covered = snapshot.as_ref().map_or(0, |snapshot| snapshot.seq);
        let records = journal::read_log(covered, log)?;
        if !journal::is_clients(saved, covered, &records, device)? {
            return Ok(None);
        }
        let mut ledger = match snapshot {
            Some(mut snapshot) => {
                if let Some(dump) = snapshot.blob_cache.take() {
                    client.raw().load_cache_entries(dump);
                }
                Ledger::from_snapshot(snapshot)
            }
            None => Ledger::empty(device.clone()),
        };
        for record in records {
            ledger.replay(record);
        }
        Ok(Some(settled(ledger)))
    }

    /// the library holding `ledger`, saved as a snapshot of the length given and `saving`
    fn with_ledger(
        client: Arc<Client<P>>,
        ledger: Ledger,
        options: &LibraryOptions,
        (snapshot_len, saving): (usize, Saving),
    ) -> Self {
        let install = client.raw().library_install();
        let stamps = StampSource::new(install);
        stamps.observe(ledger.clock);
        let max_batch = client.platform().max_batch();
        Self {
            client,
            held: Coalescer::new(max_batch),
            kept: Coalescer::new(max_batch),
            mirroring: Flights::default(),
            stamps,
            state: Mutex::new(State {
                ledger,
                open: open::OpenPages::default(),
                fetching: None,
                sending: None,
                last_failure: None,
                unreported: SyncReport::default(),
                replayed: None,
                merged_page: None,
            }),
            sync_gate: async_lock::Mutex::new(()),
            edit_gate: async_lock::Mutex::new(()),
            root_reads: AtomicU64::new(0),
            answered: AtomicU64::new(0),
            settled: AtomicU64::new(0),
            active: AtomicUsize::new(0),
            fetch_pages: options.fetch_pages,
            stamp: super::reading::next_library_stamp(),
            snapshot_len: AtomicUsize::new(snapshot_len),
            saving: async_lock::Mutex::new(saving),
            moved: event_listener::Event::new(),
        }
    }

    /// the id this copy of the library writes its edits under
    #[cfg(test)]
    pub(crate) const fn install(&self) -> InstallId {
        self.stamps.install()
    }
}
