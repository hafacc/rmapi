//! the progress and outcome of a sync, and what the library says of its syncs

use super::report::Unreported;
use super::{Library, RootBackup, SyncReport};
use crate::entities::ItemId;
use crate::platform::Platform;
use crate::poison::lock;
use std::sync::atomic::Ordering;

/// the progress of a fetch, reported while there are items to read
#[derive(Debug, Clone, PartialEq, Eq, Default)]
#[non_exhaustive]
pub struct FetchProgress {
    /// the number of items read or skipped so far, of those that need reading
    pub loaded: usize,
    /// the number of items that need reading: those new or changed since the last fetch, and
    /// those that could not be read
    pub total: usize,
    /// the number of items at a state this device has not seen
    pub discovered: usize,
    /// the item just read or skipped, for the progress that follows its read
    pub last: Option<ItemId>,
}

/// the progress of a sync's write
#[derive(Debug, Clone, PartialEq, Eq, Default)]
#[non_exhaustive]
pub struct SendProgress {
    /// the number of files sent so far
    pub sent: usize,
    /// the number of files the write sends
    pub total: usize,
    /// the size in bytes of the files sent so far
    pub sent_bytes: u64,
    /// the size in bytes of the files the write sends
    pub total_bytes: u64,
}

/// the progress a sync reports as it runs
#[derive(Debug, Clone, PartialEq, Eq)]
#[non_exhaustive]
pub enum SyncProgress {
    /// reading the account
    Fetching(FetchProgress),
    /// sending queued edits
    Sending(SendProgress),
}

/// the last sync that failed
#[derive(Debug, Clone, PartialEq, Eq)]
#[non_exhaustive]
pub struct SyncFailure {
    /// the time it failed, in epoch milliseconds
    pub at: u64,
    /// the error's message and those of its causes, joined by `: `
    pub message: String,
    /// what a caller can do about it
    pub kind: SyncFailureKind,
}

impl SyncFailure {
    /// whether syncing again later may succeed
    #[must_use]
    pub const fn is_transient(&self) -> bool {
        matches!(
            self.kind,
            SyncFailureKind::Offline | SyncFailureKind::Transient
        )
    }
}

/// what a caller can do about a [`SyncFailure`]
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
#[non_exhaustive]
pub enum SyncFailureKind {
    /// the account could not be reached, so syncing again later may succeed
    Offline,
    /// the account refused the session, and the client could not renew it from a device
    /// token, as for one revoked or a client made from a session
    Unauthorized,
    /// another failure that syncing again later may get past
    Transient,
    /// a failure that syncing again will meet again
    Other,
}

/// what the library's syncs are doing
#[derive(Debug, Clone, PartialEq, Eq, Default)]
#[non_exhaustive]
pub struct SyncStatus {
    /// the number of syncs in flight, including ones waiting behind another
    pub active: usize,
    /// the progress of the running fetch, if any, once it has found items to read
    pub fetching: Option<FetchProgress>,
    /// the progress of the running write, if any
    pub sending: Option<SendProgress>,
    /// the last sync that failed, cleared when one succeeds
    pub last_failure: Option<SyncFailure>,
}

impl SyncStatus {
    /// whether any sync is in flight
    #[must_use]
    pub const fn is_running(&self) -> bool {
        self.active > 0
    }
}

/// the outcome of a sync
#[derive(Debug, Clone, PartialEq)]
#[non_exhaustive]
pub enum SyncOutcome {
    /// nothing needed sending; what the account had new is merged in
    UpToDate {
        /// what else the sync found
        report: SyncReport,
    },
    /// the queued edits were sent
    Synced {
        /// the number of edits sent
        sent: usize,
        /// the number of races lost on the way
        retries: u32,
        /// the number of passes run
        passes: u32,
        /// what else the sync found
        report: SyncReport,
    },
    /// another client kept writing first, and the edits are still queued
    Contended {
        /// the number of races lost
        retries: u32,
        /// what else the sync found
        report: SyncReport,
    },
}

impl SyncOutcome {
    /// what else the sync found
    #[must_use]
    pub const fn report(&self) -> &SyncReport {
        match self {
            Self::UpToDate { report }
            | Self::Synced { report, .. }
            | Self::Contended { report, .. } => report,
        }
    }

    /// the outcome with what the library held to report
    pub(super) fn reporting(mut self, unreported: Unreported) -> Self {
        match &mut self {
            Self::UpToDate { report }
            | Self::Synced { report, .. }
            | Self::Contended { report, .. } => report.add_unreported(unreported),
        }
        self
    }

    /// the number of edits sent
    #[must_use]
    pub const fn sent(&self) -> usize {
        match self {
            Self::Synced { sent, .. } => *sent,
            Self::UpToDate { .. } | Self::Contended { .. } => 0,
        }
    }

    /// the number of races lost on the way
    #[must_use]
    pub const fn retries(&self) -> u32 {
        match self {
            Self::Synced { retries, .. } | Self::Contended { retries, .. } => *retries,
            Self::UpToDate { .. } => 0,
        }
    }
}

/// follow syncs
impl<P: Platform> Library<P> {
    /// what the library's syncs are doing now
    #[must_use]
    pub fn status(&self) -> SyncStatus {
        let state = lock(&self.state);
        SyncStatus {
            active: self.active.load(Ordering::SeqCst),
            fetching: state.fetching.clone(),
            sending: state.sending.clone(),
            last_failure: state.last_failure.clone(),
        }
    }

    /// the time a fetch last finished, in epoch milliseconds, if one has
    #[must_use]
    pub fn last_synced_at(&self) -> Option<u64> {
        lock(&self.state).ledger.last_synced_at
    }

    /// the number of local edits waiting to be sent
    #[must_use]
    pub fn unsent(&self) -> usize {
        let state = lock(&self.state);
        let files: usize = state
            .ledger
            .documents
            .values()
            .map(|edits| edits.ops.len().max(1))
            .sum();
        state.ledger.changes.len().saturating_add(files)
    }

    /// the last 32 roots replaced by writes that purged something, oldest first
    pub fn root_history(&self) -> impl ExactSizeIterator<Item = RootBackup> + use<P> {
        lock(&self.state).ledger.root_history.clone().into_iter()
    }
}
