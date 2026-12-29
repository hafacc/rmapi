//! saving the library through the platform's state store

use super::Library;
use super::journal::Snapshot;
use crate::platform::{Platform, StateStore as _};
use crate::poison::lock;
use bytes::Bytes;
use std::sync::atomic::Ordering;

/// about the bytes one item takes in a snapshot
const BYTES_PER_ITEM: usize = 2048;

/// the fewest bytes of records after a snapshot that a sync replaces with a new one
const MIN_COMPACTED: usize = 1 << 20;

/// what the saves of a library know, held while one runs
#[derive(Debug, Default)]
pub(super) struct Saving {
    /// the records a failed save took and did not write, written first by the next
    held: Vec<Bytes>,
    /// the bytes of the records stored after the last snapshot
    logged: usize,
}

impl Saving {
    /// what a library loaded from `logged` bytes of records after its snapshot knows
    pub(super) const fn loaded(logged: usize) -> Self {
        Self {
            held: Vec::new(),
            logged,
        }
    }
}

/// save the library
impl<P: Platform> Library<P> {
    /// save the edits made since the last save through the platform's
    /// [state store](Platform::state)
    ///
    /// A sync saves too, but an edit made since the last sync or save is lost when the program
    /// quits, so call this after edits that must survive a quit. When the records
    /// cannot be added, the save replaces them all with a snapshot instead. A save that fails
    /// keeps what it took, and the next save writes it first.
    ///
    /// # Errors
    /// The state store's error of adding the records, when the snapshot fails too.
    pub async fn save(&self) -> Result<(), P::Error> {
        let appended = {
            let mut saving = self.saving.lock().await;
            self.append(&mut saving).await
        };
        match appended {
            Ok(()) => Ok(()),
            Err(error) => self.compact().await.map_err(|_| error),
        }
    }

    /// add the records written since the last save to the state store
    async fn append(&self, saving: &mut Saving) -> Result<(), P::Error> {
        let (records, seq) = self.take_unsaved();
        saving.held.extend(records);
        if !saving.held.is_empty() {
            self.client.platform().state().append(&saving.held).await?;
            let written: usize = saving.held.iter().map(Bytes::len).sum();
            saving.logged = saving.logged.saturating_add(written);
            saving.held.clear();
        }
        self.mark_saved(seq);
        Ok(())
    }

    /// save, and replace the saved records with a snapshot once they outgrow the last one
    pub(super) async fn save_and_compact(&self) -> Result<(), P::Error> {
        self.save().await?;
        let threshold = self.snapshot_len.load(Ordering::Relaxed).max(MIN_COMPACTED);
        if self.saving.lock().await.logged >= threshold {
            self.compact().await
        } else {
            Ok(())
        }
    }

    /// replace the saved records with a snapshot of the whole library
    pub(crate) async fn compact(&self) -> Result<(), P::Error> {
        let mut saving = self.saving.lock().await;
        let snapshot = self.snapshot();
        self.client
            .platform()
            .state()
            .replace(Bytes::from(snapshot.bytes))
            .await?;
        // taken before the snapshot, so it covers them
        saving.held.clear();
        saving.logged = 0;
        self.mark_saved(snapshot.seq);
        Ok(())
    }

    /// take the log entries written since the last call, with the number of the last
    fn take_unsaved(&self) -> (Vec<Bytes>, u64) {
        let (records, seq) = {
            let mut state = lock(&self.state);
            state.ledger.journal.claim_for(self.client.raw().account());
            state.ledger.flush_sync();
            let seq = state.ledger.last_seq();
            (state.ledger.journal.take(), seq)
        };
        // written after the lock is let go, so readers do not wait on a large entry
        let entries = records
            .iter()
            .map(|record| Bytes::from(record.write()))
            .collect();
        (entries, seq)
    }

    /// record that every entry through `seq` is stored
    fn mark_saved(&self, seq: u64) {
        lock(&self.state).ledger.mark_saved(seq);
    }

    /// whether an entry is not yet stored
    #[cfg(test)]
    pub(crate) fn has_unsaved(&self) -> bool {
        let state = lock(&self.state);
        let journal = &state.ledger.journal;
        journal.saved < journal.seq || journal.sync_due
    }

    /// the whole library as bytes, covering every log entry written so far
    ///
    /// # Panics
    /// If the library fails to serialize.
    #[expect(clippy::expect_used, reason = "serializing plain data cannot fail")]
    pub(crate) fn snapshot(&self) -> Snapshot {
        let dump = self.client.raw().cache_entries();
        let (seq, snapshot, items) = {
            let mut state = lock(&self.state);
            state.ledger.journal.claim_for(self.client.raw().account());
            state.ledger.flush_sync();
            let seq = state.ledger.last_seq();
            let items = state.ledger.base.len();
            (seq, state.ledger.snapshot(Some(dump)), items)
        };
        // the last length and a little more, or a guess from the items for the first
        let last = self.snapshot_len.load(Ordering::Relaxed);
        let estimate = if last == 0 {
            items.saturating_mul(BYTES_PER_ITEM)
        } else {
            last.saturating_add(last / 8)
        };
        let mut bytes = Vec::with_capacity(estimate);
        serde_json::to_writer(&mut bytes, &snapshot)
            .expect("a snapshot is plain data and serializes");
        self.snapshot_len.store(bytes.len(), Ordering::Relaxed);
        Snapshot { bytes, seq }
    }
}
