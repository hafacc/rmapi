//! the [`Ledger`] a library holds, which is the fetched account, the queued changes and their sum

mod changes;
mod judge;

pub(crate) use changes::ChangeLog;
pub(crate) use changes::Delta;
use judge::{Verdict, creates, judge_queue, purges};

use super::change::{ItemEdit, apply};
use super::document::content_bytes;
use super::document::{ConflictReason, EditableFile, FileEdits, FileKey, Kept, Logged, Pending};
use super::journal::{Entry, FORMAT_VERSION, Journal, Owner, Record, State as Snapshot, Synced};
use super::report::{FileConflict, Lost, LostEdit, OverwrittenFields, Unreported};
use super::saved;
use super::tree::{HashedContent, Item, ItemChange, Tree, same};
use super::units::Unit;
use crate::cache::CacheDump;
use crate::entities::{FileHash, ItemFile, ItemId, PageId, Parent};
use crate::files::{Content, FileRole};
use crate::raw::{Generation, RootInfo};
use serde::{Deserialize, Serialize};
use std::collections::{BTreeMap, BTreeSet, HashMap, HashSet, VecDeque};
use std::sync::{Arc, OnceLock};

/// a root the account had just before a write purged something
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[non_exhaustive]
pub struct RootBackup {
    /// the hash of the replaced root
    pub hash: FileHash,
    /// its generation
    pub generation: Generation,
    /// the time it was replaced, in epoch milliseconds
    pub replaced_at: u64,
}

/// the writes of the root whose answers have not come, until the account shows what they did
#[derive(Debug, Clone)]
pub(crate) struct Unheard {
    /// the latest generation one was to replace, or `None` if it may be any, as for one made
    /// before the library was loaded
    replaced: Option<Generation>,
    /// the items being put back that one may have put back
    put_back: BTreeSet<ItemId>,
}

/// the number of replaced roots a library keeps
pub(crate) const ROOT_HISTORY_KEPT: usize = 32;

/// what taking in a fetched account does to what is queued
#[derive(Debug)]
struct Judged {
    /// the items to put back
    restoring: BTreeMap<ItemId, Arc<Item>>,
    /// what becomes of each queued edit, in order
    verdicts: Vec<Verdict>,
}

/// what a sync did with one document file's staged edits
#[derive(Debug, Clone)]
pub(crate) struct FileOutcome {
    pub(crate) id: ItemId,
    pub(crate) file: EditableFile,
    /// the [list](FileEdits::list) they were staged from
    pub(crate) list: u64,
    /// the number of its edits that were staged
    pub(crate) cut: usize,
    pub(crate) result: FileResult,
    /// the copies later edits continue from once these land, for a file merged three ways
    pub(crate) sent: Option<SentCopies>,
}

/// the hashes of what a sync sent of a file's edits, both kept in the store
#[derive(Debug, Clone, Copy)]
pub(crate) struct SentCopies {
    /// the local copy the staged edits made
    pub(crate) ours: FileHash,
    /// the account's copy with them merged in
    pub(crate) landed: FileHash,
}

#[derive(Debug, Clone)]
pub(crate) enum FileResult {
    /// the account holds the edits
    Landed,
    /// the edits are ink on a page the staged `.content` edits took out, which goes with it
    /// unless a later edit may have put the page back
    Dropped,
    /// the edits were not sent and go into a conflict copy
    Kept(ConflictReason),
}

/// the state a push sends, covering everything queued when it was staged
#[derive(Debug)]
pub(crate) struct Staged {
    /// what the account is believed to hold
    pub(crate) base: Arc<Tree>,
    /// what it should hold instead
    pub(crate) snapshot: Arc<Tree>,
    /// the number of queued changes this covers
    pub(crate) cut: usize,
    /// the document files with edits, as they were when staged
    pub(crate) files: Vec<Pending>,
    /// which of those go together or not at all
    pub(crate) units: Vec<Unit>,
    /// the [position](Ledger::edits) of the last local edit this covers
    pub(crate) at: u64,
    /// the position of the first document file edit left out for being unsaved, if any
    pub(crate) held: Option<u64>,
    /// the items whose edits are left out, as the fetch could not read them or a file they
    /// cannot be made without is unsaved
    pub(crate) withheld: HashSet<ItemId>,
    /// the items with a document file edit left out
    waiting: HashSet<ItemId>,
    /// the position of the first queued edit of each item with one
    first_edits: BTreeMap<ItemId, u64>,
    /// the position of the first edit left out with its item, if any
    withheld_from: Option<u64>,
}

impl Staged {
    /// the position through which every local edit is settled once this lands
    pub(crate) fn settles(&self) -> u64 {
        [self.held, self.withheld_from]
            .into_iter()
            .flatten()
            .fold(self.at, |settles, first| {
                settles.min(first.saturating_sub(1))
            })
    }

    /// whether this covers any edit
    pub(crate) const fn has_edits(&self) -> bool {
        self.cut > 0 || !self.files.is_empty()
    }

    /// leave out the edits of `skipped`, the items the fetch could not read
    pub(crate) fn withholding(mut self, skipped: &[ItemId]) -> Self {
        if !skipped.is_empty() {
            let first = skipped
                .iter()
                .filter_map(|id| self.first_edits.get(id).copied());
            self.withheld_from = first.chain(self.withheld_from).min();
            let snapshot = Arc::make_mut(&mut self.snapshot);
            for id in skipped {
                match self.base.get_arc(*id) {
                    Some(item) => snapshot.insert_shared(*id, Arc::clone(item)),
                    None => snapshot.remove(id),
                }
            }
            self.files.retain(|pending| !skipped.contains(&pending.id));
            self.withheld.extend(skipped);
        }
        self
    }

    /// whether the whole `.template` of the template `id` is staged
    pub(crate) fn sends_definition(&self, id: ItemId) -> bool {
        self.files
            .iter()
            .any(|pending| pending.id == id && pending.file == EditableFile::Template)
    }
}

/// the library and the tree a reader sees
#[derive(Debug)]
pub(crate) struct Ledger {
    pub(crate) root_hash: Option<FileHash>,
    /// the generation of that root, or `None` if an earlier build saved it
    pub(crate) root_generation: Option<Generation>,
    pub(crate) last_synced_at: Option<u64>,
    pub(crate) base: Arc<Tree>,
    pub(crate) changes: Vec<ItemEdit>,
    pub(crate) root_history: Vec<RootBackup>,
    /// the newest time stamped here or observed from the account
    pub(crate) clock: u64,
    /// `base` with `changes` applied
    pub(crate) derived: Arc<Tree>,
    /// `derived` as a reader sees it, with any parent cycle and any item whose folder is gone
    /// marked stray
    pub(crate) shown: Arc<Tree>,
    /// the log entries not yet saved
    pub(crate) journal: Journal,
    /// the document files with edits the account has not merged in
    pub(crate) documents: BTreeMap<(ItemId, EditableFile), FileEdits>,
    /// the edits that were not sent and are kept
    pub(crate) kept: Vec<Kept>,
    /// the copy and edits of each page a writer edited and has not closed
    pub(crate) copies: BTreeMap<(ItemId, EditableFile), FileEdits>,
    /// the highest counter of the ids each page edited here has held, which a new id goes past
    /// even if the account goes back to an older page
    page_counters: BTreeMap<(ItemId, PageId), u64>,
    /// the number of lists of a file's edits begun since loading; not saved
    lists: u64,
    /// the items the last write made, which the next fetch reads again
    pub(crate) rewritten: BTreeSet<ItemId>,
    /// the version and the items each recent version changed
    pub(crate) changes_log: ChangeLog,
    /// the document files with edits not yet saved
    unsaved_files: HashMap<(ItemId, EditableFile), HeldBack>,
    /// the documents made here that no sync has sent, by id
    pub(crate) created: BTreeMap<ItemId, NewDocument>,
    /// the items another device deleted that have local edits, until a write puts them back
    pub(crate) restoring: BTreeMap<ItemId, Arc<Item>>,
    /// what was lost, kept back or put back and no report that was returned has listed
    pub(crate) unreported: Unreported,
    /// the documents another device deleted while a writer held them; not saved
    held_open: BTreeMap<ItemId, Arc<Item>>,
    /// the writes whose answers have not come; not saved
    pub(crate) unheard: Option<Unheard>,
    /// the items that could not be put back; not saved
    unrestorable: BTreeSet<ItemId>,
    /// the number of local edits made since loading, which is the position of the last one
    pub(crate) edits: u64,
    /// the blobs the saved log builds on that an unsaved entry replaced, by entry; not saved
    pub(crate) let_go: Vec<(u64, FileHash)>,
    /// the [position](Ledger::edits) of the first queued edit of each item with one; not saved
    first_edits: BTreeMap<ItemId, u64>,
    /// the `.content` with its unsent edits of each item with some, as last worked out, which
    /// `shown` shows; not saved
    edited: imbl::OrdMap<ItemId, HashedContent>,
}

/// what the account will hold of a pdf or epub document made here, besides its `.metadata`
#[derive(Debug, Clone, Serialize, Deserialize)]
pub(crate) struct NewDocument {
    #[serde(with = "saved")]
    pub(crate) body: ItemFile,
    pub(crate) content: HashedContent,
    /// the files the account will list for it, worked out once
    #[serde(skip)]
    files: OnceLock<Arc<[ItemFile]>>,
}

impl PartialEq for NewDocument {
    fn eq(&self, other: &Self) -> bool {
        self.body == other.body && self.content == other.content
    }
}

impl NewDocument {
    /// the same document, its body named as a file of `id`, as a saved document is read back
    pub(crate) const fn listed_under(mut self, id: ItemId) -> Self {
        self.body.id = id;
        self
    }

    /// a document of `content` and the pdf or epub `body`
    pub(crate) fn new(body: ItemFile, content: Content) -> Self {
        Self {
            body,
            content: HashedContent::new(content),
            files: OnceLock::new(),
        }
    }

    /// the files the account will list for it, except its `.metadata`
    fn files(&self) -> Arc<[ItemFile]> {
        let files = self.files.get_or_init(|| {
            let content = content_bytes(&self.content);
            let id = self.body.id;
            Arc::from([
                ItemFile::new(
                    id,
                    FileRole::Content.into(),
                    self.content.hash(),
                    content.len() as u64,
                ),
                ItemFile::new(id, FileRole::PageData.into(), FileHash::of(b"\n"), 1),
                self.body.clone(),
            ])
        });
        Arc::clone(files)
    }
}

/// how many of a document file's edits are not yet saved
// unsaved edits are not sent, so a crash cannot lose an edit whose ids the account holds
#[derive(Debug)]
struct HeldBack {
    /// the entry that anchored the file, until it is saved
    anchor: Option<u64>,
    /// the number of the file's edits that are saved
    from: usize,
    /// each later edit, as its entry number and its [position](Ledger::edits)
    edits: VecDeque<(u64, u64)>,
    /// the position of the first edit that is not saved
    since: u64,
}

impl HeldBack {
    /// record that every entry through `seq` is saved, and return whether any edit is not
    fn stored_through(&mut self, seq: u64) -> bool {
        if self.anchor.is_some_and(|anchor| anchor <= seq) {
            self.anchor = None;
        }
        if self.anchor.is_none() {
            while self.edits.front().is_some_and(|(entry, _)| *entry <= seq) {
                self.edits.pop_front();
                self.from = self.from.saturating_add(1);
            }
            if let Some((_, position)) = self.edits.front() {
                self.since = *position;
            }
        }
        self.anchor.is_some() || !self.edits.is_empty()
    }
}

impl Ledger {
    /// a library of nothing, saved under `owner`
    pub(crate) fn empty(owner: Owner) -> Self {
        Self {
            root_hash: None,
            root_generation: None,
            last_synced_at: None,
            base: Arc::new(Tree::default()),
            changes: Vec::new(),
            root_history: Vec::new(),
            clock: 0,
            derived: Arc::new(Tree::default()),
            shown: Arc::new(Tree::default()),
            journal: Journal::new(0, Arc::new(Tree::default()), owner),
            documents: BTreeMap::new(),
            kept: Vec::new(),
            copies: BTreeMap::new(),
            page_counters: BTreeMap::new(),
            lists: 0,
            rewritten: BTreeSet::new(),
            changes_log: ChangeLog::default(),
            unsaved_files: HashMap::new(),
            created: BTreeMap::new(),
            restoring: BTreeMap::new(),
            unreported: Unreported::default(),
            held_open: BTreeMap::new(),
            unheard: None,
            unrestorable: BTreeSet::new(),
            edits: 0,
            let_go: Vec::new(),
            first_edits: BTreeMap::new(),
            edited: imbl::OrdMap::new(),
        }
    }

    /// the library a snapshot holds
    pub(crate) fn from_snapshot(snapshot: Snapshot) -> Self {
        let base = Arc::new(snapshot.base);
        let owner = Owner {
            device: snapshot.device,
            account: snapshot.account,
        };
        let mut ledger = Self {
            root_hash: snapshot.root_hash,
            root_generation: snapshot.root_generation,
            last_synced_at: snapshot.last_synced_at,
            base: Arc::clone(&base),
            changes: snapshot.changes,
            root_history: snapshot.root_history,
            clock: snapshot.clock,
            derived: Arc::new(Tree::default()),
            shown: Arc::new(Tree::default()),
            journal: Journal::new(snapshot.seq, base, owner),
            documents: BTreeMap::new(),
            kept: snapshot.kept,
            copies: snapshot
                .copies
                .into_iter()
                .map(|Pending { id, file, edits }| ((id, file), edits))
                .collect(),
            page_counters: snapshot
                .page_counters
                .into_iter()
                .map(|(id, page, counter)| ((id, page), counter))
                .collect(),
            lists: 0,
            rewritten: snapshot.rewritten,
            changes_log: ChangeLog::default(),
            unsaved_files: HashMap::new(),
            created: snapshot.created,
            restoring: snapshot.restoring,
            unreported: snapshot.unreported,
            held_open: BTreeMap::new(),
            unheard: None,
            unrestorable: BTreeSet::new(),
            edits: 0,
            let_go: Vec::new(),
            first_edits: BTreeMap::new(),
            edited: imbl::OrdMap::new(),
        };
        for fields in snapshot.overwritten {
            ledger.unreported.overwrote(fields);
        }
        ledger.journal.authors = snapshot.authors;
        ledger.set_documents(snapshot.documents);
        ledger.reproject();
        ledger
    }

    /// the whole state, covering every entry written so far
    pub(crate) fn snapshot(&self, blob_cache: Option<CacheDump>) -> Snapshot {
        Snapshot {
            version: FORMAT_VERSION,
            seq: self.journal.seq,
            device: self.journal.owner.device.clone(),
            account: self.journal.owner.account.clone(),
            authors: self.journal.authors,
            root_hash: self.root_hash,
            root_generation: self.root_generation,
            last_synced_at: self.last_synced_at,
            base: (*self.base).clone(),
            changes: self.changes.clone(),
            root_history: self.root_history.clone(),
            clock: self.clock,
            blob_cache,
            documents: self.pending_files(),
            kept: self.kept.clone(),
            copies: self
                .copies
                .iter()
                .map(|((id, file), edits)| Pending {
                    id: *id,
                    file: *file,
                    edits: edits.clone(),
                })
                .collect(),
            page_counters: self
                .page_counters
                .iter()
                .map(|((id, page), counter)| (*id, *page, *counter))
                .collect(),
            rewritten: self.rewritten.clone(),
            created: self.created.clone(),
            restoring: self.restoring.clone(),
            unreported: self.unreported.clone(),
            overwritten: Vec::new(),
        }
    }

    /// the document files with edits, as a snapshot lists them
    pub(crate) fn pending_files(&self) -> Vec<Pending> {
        self.documents
            .iter()
            .map(|((id, file), edits)| Pending {
                id: *id,
                file: *file,
                edits: edits.clone(),
            })
            .collect()
    }

    fn set_documents(&mut self, documents: Vec<Pending>) {
        self.documents = documents
            .into_iter()
            .map(|Pending { id, file, edits }| ((id, file), edits))
            .collect();
    }

    /// apply a saved entry, without updating the derived tree
    pub(crate) fn replay(&mut self, record: Record) {
        match record.entry {
            Entry::Device(_) => {}
            Entry::Account(account) => self.journal.owner.account = Some(account),
            Entry::Authors(authors) => self.journal.authors = Some(authors),
            Entry::Edit(change) => {
                self.clock = self.clock.max(change.stamp().millis);
                self.changes.push(change);
            }
            Entry::Created { change, document } => {
                self.clock = self.clock.max(change.stamp().millis);
                self.created.insert(change.id(), document);
                self.changes.push(change);
            }
            Entry::Synced {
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
            } => {
                let base = Arc::make_mut(&mut self.base);
                for id in &removed {
                    base.remove(id);
                }
                for (id, item) in upserted {
                    base.insert_shared(id, item);
                }
                self.root_hash = root_hash;
                self.root_generation = root_generation;
                self.last_synced_at = last_synced_at;
                self.changes = changes;
                self.root_history = root_history;
                self.clock = self.clock.max(clock);
                self.set_documents(documents);
                self.kept = kept;
                self.rewritten = rewritten;
                self.created = created;
                self.restoring = restoring;
                self.unreported = unreported;
                for fields in overwritten {
                    self.unreported.overwrote(fields);
                }
                self.journal.saved_base = Arc::clone(&self.base);
                self.reproject();
            }
            Entry::Anchored(pending) => {
                self.set_anchor(pending);
            }
            Entry::FileEdit { id, file, edit } => self.push_file_edit(id, file, edit),
            Entry::Discarded {
                id,
                file,
                anchor,
                at,
            } => self.replay_discard(id, file, anchor, at),
            Entry::CopyOpened(pending) => self.set_copy(pending),
            Entry::CopyEdit { id, file, edit } => self.push_copy_edit(id, file, edit),
            Entry::CopyClosed { id, file, counter } => {
                self.copies.remove(&(id, file));
                self.count_page(id, file, counter);
            }
            Entry::CopyKept { id, file, reason } => self.set_kept_copy(id, file, reason),
            Entry::Restoring { id, item } => {
                self.restoring.insert(id, item);
                self.reproject();
            }
            Entry::Overwritten(fields) => self.unreported.overwrote(fields),
        }
        self.journal.seq = record.seq;
        self.journal.saved = record.seq;
    }

    /// write the entry for what syncs changed since the last one, if anything
    fn record_sync(&mut self) {
        self.journal.sync_due = false;
        let (upserted, removed) = self.journal.base_change(&self.base);
        let synced = Synced {
            root_hash: self.root_hash,
            root_generation: self.root_generation,
            changes: self.changes.clone(),
            root_history: self.root_history.clone(),
            documents: self.pending_files(),
            kept: self.kept.clone(),
            rewritten: self.rewritten.clone(),
            created: self.created.clone(),
            restoring: self.restoring.clone(),
            unreported: self.unreported.clone(),
        };
        let idle = upserted.is_empty()
            && removed.is_empty()
            && !self.journal.edited
            && self.journal.last_sync.as_ref() == Some(&synced);
        if idle {
            return;
        }
        let Synced {
            root_hash,
            root_generation,
            changes,
            root_history,
            documents,
            kept,
            rewritten,
            created,
            restoring,
            unreported,
        } = synced.clone();
        self.journal.record(Entry::Synced {
            root_hash,
            root_generation,
            last_synced_at: self.last_synced_at,
            upserted,
            removed,
            changes,
            root_history,
            clock: self.clock,
            documents,
            kept,
            rewritten,
            created,
            restoring,
            unreported,
            overwritten: Vec::new(),
        });
        self.journal.last_sync = Some(synced);
        self.journal.edited = false;
    }

    /// keep `fields`, which an edit or a merge found both sides changed, for the next report
    pub(crate) fn overwrote(&mut self, fields: OverwrittenFields) {
        self.journal.record(Entry::Overwritten(fields.clone()));
        self.unreported.overwrote(fields);
    }

    /// take what there is to report, for a call that returns it, which the next save records
    // recorded no sooner, so a crash before the caller has it reports it again
    pub(crate) fn report(&mut self) -> Unreported {
        if !self.unreported.is_empty() {
            self.journal.sync_due = true;
        }
        std::mem::take(&mut self.unreported)
    }

    /// write the entry of a sync that ended without sending
    pub(crate) fn flush_sync(&mut self) {
        if self.journal.sync_due {
            self.record_sync();
        }
    }

    /// queue a document made here
    pub(crate) fn create_document(&mut self, change: ItemEdit, document: NewDocument) {
        self.next_edit(change.id());
        self.journal.record(Entry::Created {
            change: change.clone(),
            document: document.clone(),
        });
        self.created.insert(change.id(), document);
        self.push(change);
    }

    /// drop the files of documents whose create has left the queue
    fn forget_sent(&mut self) {
        let creating: HashSet<&ItemId> = creates(&self.changes).collect();
        self.created.retain(|id, _| creating.contains(id));
    }

    /// give up the documents made here whose bodies the store does not hold
    pub(crate) fn abandon(&mut self, bodies: &[FileHash]) {
        let gone: HashSet<ItemId> = self
            .created
            .iter()
            .filter(|(_, document)| bodies.contains(&document.body.hash))
            .map(|(id, _)| *id)
            .collect();
        self.created.retain(|id, _| !gone.contains(id));
        self.give_up(&gone, &Lost::NoBody, &ConflictReason::Purged);
    }

    /// give up the templates made here whose definitions are kept as conflicts, each for its
    /// reason
    pub(crate) fn abandon_templates(&mut self, templates: Vec<(ItemId, ConflictReason)>) {
        for (id, reason) in templates {
            self.give_up(&HashSet::from([id]), &Lost::NoBody, &reason);
        }
    }

    /// drop the queued edits of `ids` as `lost`, and keep their document files with their
    /// edits not sent as conflicts for `reason`
    fn give_up(&mut self, ids: &HashSet<ItemId>, lost: &Lost, reason: &ConflictReason) {
        let (dropped, queued) = std::mem::take(&mut self.changes)
            .into_iter()
            .partition(|change| ids.contains(&change.id()));
        self.changes = queued;
        for edit in dropped {
            self.lose(edit, lost.clone());
        }
        self.keep_files(ids, reason);
        self.reproject();
        self.journal.sync_due = true;
    }

    /// report `edit`, which has left the queue, as `lost`
    fn lose(&mut self, edit: ItemEdit, lost: Lost) {
        self.unreported.lost_edits.push(LostEdit { edit, lost });
    }

    /// keep the files of the documents `ids` with their edits not sent as conflicts for
    /// `reason`
    fn keep_files(&mut self, ids: &HashSet<ItemId>, reason: &ConflictReason) {
        let orphaned: Vec<(ItemId, EditableFile)> = self
            .documents
            .keys()
            .filter(|(id, _)| ids.contains(id))
            .copied()
            .collect();
        for (id, file) in orphaned {
            self.keep(id, file, reason.clone());
        }
    }

    /// the number of the last entry written
    pub(crate) const fn last_seq(&self) -> u64 {
        self.journal.seq
    }

    /// record that every entry through `seq` is saved
    pub(crate) fn mark_saved(&mut self, seq: u64) {
        // entries not yet taken that a stored snapshot covers
        self.journal.unsaved.retain(|record| record.seq > seq);
        self.unsaved_files
            .retain(|_, held| held.stored_through(seq));
        self.let_go.retain(|(entry, _)| *entry > seq);
        self.journal.saved = self.journal.saved.max(seq);
    }

    /// keep the blobs of edits the last entry replaced until a prune after that entry is saved
    fn let_go(&mut self, replaced: &FileEdits) {
        // a crash before the save loads the log that still builds on them
        let entry = self.journal.seq;
        self.let_go
            .extend(replaced.blobs().map(|hash| (entry, hash)));
    }

    /// start a document file's edits again from a new local copy
    pub(crate) fn anchor(&mut self, pending: Pending) {
        self.next_edit(pending.id);
        self.journal.record(Entry::Anchored(pending.clone()));
        let key = (pending.id, pending.file);
        // the replaced copy's unsaved edits stay unsaved
        let since = self
            .unsaved_files
            .get(&key)
            .map_or(self.edits, |unsaved| unsaved.since);
        self.unsaved_files.insert(
            key,
            HeldBack {
                anchor: Some(self.journal.seq),
                from: pending.edits.ops.len(),
                edits: VecDeque::new(),
                since,
            },
        );
        if let Some(replaced) = self.set_anchor(pending) {
            self.let_go(&replaced);
        }
    }

    /// set a document file's edits and return the ones they replace
    fn set_anchor(
        &mut self,
        Pending {
            id,
            file,
            mut edits,
        }: Pending,
    ) -> Option<FileEdits> {
        self.lists = self.lists.saturating_add(1);
        edits.list = self.lists;
        self.clock = self.clock.max(edits.changed_at);
        self.changes_log.touched([id]);
        self.documents.insert((id, file), edits)
    }

    /// record an edit to a document file that has an anchor
    pub(crate) fn file_edit(&mut self, id: ItemId, file: EditableFile, edit: Logged) {
        self.next_edit(id);
        let key = (id, file);
        let done = self.documents.get(&key).map_or(0, |edits| edits.ops.len());
        self.journal.record(Entry::FileEdit {
            id,
            file,
            edit: edit.clone(),
        });
        self.unsaved_files
            .entry(key)
            .or_insert(HeldBack {
                anchor: None,
                from: done,
                edits: VecDeque::new(),
                since: self.edits,
            })
            .edits
            .push_back((self.journal.seq, self.edits));
        self.push_file_edit(id, file, edit);
    }

    fn push_file_edit(&mut self, id: ItemId, file: EditableFile, edit: Logged) {
        self.clock = self.clock.max(edit.stamp.millis);
        // a page's edits arrive when a writer's copy closes
        if !matches!(file, EditableFile::Page(_)) {
            self.changes_log.touched([id]);
        }
        if let Some(edits) = self.documents.get_mut(&(id, file)) {
            edits.changed_at = edits.changed_at.max(edit.stamp.millis);
            edits.ops.push_back(edit);
        }
    }

    /// start the log of a writer's copy of a page
    pub(crate) fn open_copy(&mut self, pending: Pending) {
        self.journal.record(Entry::CopyOpened(pending.clone()));
        self.set_copy(pending);
    }

    fn set_copy(&mut self, Pending { id, file, edits }: Pending) {
        self.clock = self.clock.max(edits.changed_at);
        self.copies.insert((id, file), edits);
    }

    /// record an edit to a writer's copy of a page
    pub(crate) fn copy_edit(&mut self, id: ItemId, file: EditableFile, edit: Logged) {
        self.journal.record(Entry::CopyEdit {
            id,
            file,
            edit: edit.clone(),
        });
        self.push_copy_edit(id, file, edit);
    }

    fn push_copy_edit(&mut self, id: ItemId, file: EditableFile, edit: Logged) {
        self.clock = self.clock.max(edit.stamp.millis);
        if let Some(edits) = self.copies.get_mut(&(id, file)) {
            edits.changed_at = edits.changed_at.max(edit.stamp.millis);
            edits.ops.push_back(edit);
        }
    }

    /// drop a writer's copy that was merged into the file's edits, whose ids go up to
    /// `counter`, or that is given up with none
    pub(crate) fn close_copy(&mut self, id: ItemId, file: EditableFile, counter: Option<u64>) {
        self.journal.record(Entry::CopyClosed { id, file, counter });
        self.count_page(id, file, counter);
        if let Some(copy) = self.copies.remove(&(id, file)) {
            self.let_go(&copy);
        }
    }

    /// record that a page's ids go up to `counter`
    fn count_page(&mut self, id: ItemId, file: EditableFile, counter: Option<u64>) {
        if let (EditableFile::Page(page), Some(counter)) = (file, counter) {
            let highest = self.page_counters.entry((id, page)).or_default();
            *highest = counter.max(*highest);
        }
    }

    /// the highest counter of the ids a page edited here has held, or 0 for any other
    pub(crate) fn page_counter(&self, id: ItemId, page: PageId) -> u64 {
        self.page_counters.get(&(id, page)).copied().unwrap_or(0)
    }

    /// drop the unsent file edits of a document that was purged here, and return them
    fn drop_files(&mut self, id: &ItemId) -> Vec<FileEdits> {
        self.documents
            .extract_if(.., |(document, _), _| document == id)
            .map(|(key, edits)| {
                self.unsaved_files.remove(&key);
                edits
            })
            .collect()
    }

    /// drop the writers' copies of a document that was purged here
    fn drop_copies(&mut self, id: &ItemId) {
        let copies: Vec<EditableFile> = self
            .copies
            .keys()
            .filter(|(document, _)| document == id)
            .map(|(_, file)| *file)
            .collect();
        for file in copies {
            self.close_copy(*id, file, None);
        }
    }

    /// move a writer's copy into a conflict copy
    pub(crate) fn keep_copy(&mut self, id: ItemId, file: EditableFile, reason: ConflictReason) {
        self.journal.record(Entry::CopyKept {
            id,
            file,
            reason: reason.clone(),
        });
        self.set_kept_copy(id, file, reason);
    }

    fn set_kept_copy(&mut self, id: ItemId, file: EditableFile, reason: ConflictReason) {
        if let Some(edits) = self.copies.remove(&(id, file)) {
            self.keep_edits(id, file, reason, edits);
        }
    }

    /// keep `edits` of a file as a conflict and report it
    fn keep_edits(
        &mut self,
        id: ItemId,
        file: EditableFile,
        reason: ConflictReason,
        edits: FileEdits,
    ) {
        self.changes_log.touched([id]);
        let kept = Kept {
            id,
            file,
            reason,
            edits,
        };
        self.unreported.conflicts.push(kept.conflict());
        self.kept.push(kept);
    }

    /// the place of the conflict copy `conflict` stands for
    pub(crate) fn kept_as(&self, conflict: &FileConflict) -> Option<usize> {
        self.kept.iter().position(|kept| {
            kept.id == conflict.id
                && kept.file == conflict.file
                && kept.edits.name() == conflict.hash
        })
    }

    /// discard the conflict copy `conflict` stands for and return whether there was one
    pub(crate) fn discard(&mut self, conflict: &FileConflict) -> bool {
        let Some(at) = self.kept_as(conflict) else {
            return false;
        };
        let kept = self.take_kept(at);
        self.changes_log.touched([kept.id]);
        self.journal.record(Entry::Discarded {
            id: kept.id,
            file: kept.file,
            anchor: kept.edits.anchor,
            at: Some(at),
        });
        self.let_go(&kept.edits);
        true
    }

    /// take out the conflict copy at `at`, which no report need list any more
    fn take_kept(&mut self, at: usize) -> Kept {
        let kept = self.kept.remove(at);
        let conflict = kept.conflict();
        let unreported = &mut self.unreported.conflicts;
        if let Some(at) = unreported.iter().position(|other| *other == conflict) {
            unreported.remove(at);
        }
        kept
    }

    /// drop the conflict copy a saved entry discarded
    fn replay_discard(
        &mut self,
        id: ItemId,
        file: EditableFile,
        anchor: FileHash,
        at: Option<usize>,
    ) {
        if let Some(at) = at {
            if at < self.kept.len() {
                self.take_kept(at);
            }
        } else {
            let discarded =
                |kept: &Kept| kept.id == id && kept.file == file && kept.edits.anchor == anchor;
            while let Some(at) = self.kept.iter().position(discarded) {
                self.take_kept(at);
            }
        }
        self.changes_log.touched([id]);
    }

    /// move a document file's edits, if it has any, into a conflict copy
    fn keep(&mut self, id: ItemId, file: EditableFile, reason: ConflictReason) {
        self.unsaved_files.remove(&(id, file));
        if let Some(edits) = self.documents.remove(&(id, file)) {
            self.keep_edits(id, file, reason, edits);
        }
    }

    pub(crate) fn reproject(&mut self) {
        let mut derived = (*self.base).clone();
        for (id, item) in &self.restoring {
            if derived.get(*id).is_none() {
                derived.insert_shared(*id, Arc::clone(item));
            }
        }
        apply(&mut derived, &self.changes);
        self.show(derived);
        self.forget_first_edits();
    }

    /// give the next local edit, which is of `id`, its position
    fn next_edit(&mut self, id: ItemId) {
        self.edits = self.edits.saturating_add(1);
        self.first_edits.entry(id).or_insert(self.edits);
    }

    /// give every queued edit the position of the last edit, as after loading
    pub(crate) fn place_queued(&mut self) {
        let edits = self.edits;
        let queued = self
            .changes
            .iter()
            .map(ItemEdit::id)
            .chain(self.documents.keys().map(|(id, _)| *id));
        self.first_edits = queued.map(|id| (id, edits)).collect();
    }

    /// drop the first edit positions of items with no queued edit
    fn forget_first_edits(&mut self) {
        if !self.first_edits.is_empty() {
            let queued: HashSet<ItemId> = self
                .changes
                .iter()
                .map(ItemEdit::id)
                .chain(self.documents.keys().map(|(id, _)| *id))
                .collect();
            self.first_edits.retain(|id, _| queued.contains(id));
        }
    }

    /// the items of `skipped` with an edit at or before position `target`
    pub(crate) fn edited_by(&self, target: u64, skipped: &[ItemId]) -> Box<[ItemId]> {
        skipped
            .iter()
            .filter(|id| {
                self.first_edits
                    .get(id)
                    .is_some_and(|first| *first <= target)
            })
            .copied()
            .collect()
    }

    /// queue a local edit and apply it to the derived tree
    pub(crate) fn edit(&mut self, change: ItemEdit) {
        self.next_edit(change.id());
        self.journal.record(Entry::Edit(change.clone()));
        self.push(change);
    }

    fn show(&mut self, mut derived: Tree) {
        for id in self.created.keys() {
            overlay_created(&self.created, &mut derived, id);
        }
        self.derived = Arc::new(derived);
        self.reshow();
    }

    /// update the shown tree and record what changed in it
    fn reshow(&mut self) {
        let documents = &self.documents;
        let unsent = |id: &ItemId| documents.contains_key(&(*id, EditableFile::Content));
        let sent: Vec<ItemId> = self
            .edited
            .keys()
            .copied()
            .filter(|id| !unsent(id))
            .collect();
        for id in &sent {
            self.edited.remove(id);
        }
        self.changes_log.touched(sent);
        let shown = Tree::showing_edits(Tree::shown(&self.derived), self.edited.clone());
        let changed = shown.differing(&self.shown);
        self.shown = shown;
        self.changes_log.touched(changed);
    }

    /// show `content` as the `.content` of item `id`, with its edits not yet sent
    pub(crate) fn show_edited(&mut self, id: ItemId, content: HashedContent) {
        let changed = self
            .edited
            .get(&id)
            .is_none_or(|shown| !shown.same(&content) && **shown != *content);
        if changed {
            self.edited.insert(id, content);
            self.changes_log.touched([id]);
            self.reshow();
        }
    }

    /// apply one queued change to the derived tree
    fn push(&mut self, change: ItemEdit) {
        self.clock = self.clock.max(change.stamp().millis);
        let id = change.id();
        let derived = Arc::make_mut(&mut self.derived);
        apply(derived, std::slice::from_ref(&change));
        overlay_created(&self.created, derived, &id);
        self.changes.push(change);
        self.reshow();
    }

    /// show items from a fetch that is still running, without changing the base
    pub(crate) fn merged(&mut self, arrived: &[(ItemId, Arc<Item>)]) {
        let changed: Vec<&(ItemId, Arc<Item>)> = arrived
            .iter()
            .filter(|(id, item)| self.base.get(*id).is_none_or(|base| !same(base, item)))
            .collect();
        if changed.is_empty() {
            return;
        }
        let mut queued: HashMap<ItemId, Vec<&ItemEdit>> = HashMap::new();
        for change in &self.changes {
            queued.entry(change.id()).or_default().push(change);
        }
        let derived = Arc::make_mut(&mut self.derived);
        for (id, item) in changed {
            let Some(edits) = queued.get(id) else {
                derived.insert_shared(*id, Arc::clone(item));
                overlay_created(&self.created, derived, id);
                continue;
            };
            let mut alone = Tree::from_shared([(*id, Arc::clone(item))]);
            apply(&mut alone, edits.iter().copied());
            match alone.get_arc(*id) {
                Some(shown) => derived.insert_shared(*id, Arc::clone(shown)),
                None => derived.remove(id),
            }
            overlay_created(&self.created, derived, id);
        }
        self.reshow();
    }

    /// record that a write is to replace the root of `generation`
    ///
    /// Returns the items this is the first write to put back, for [`unwritten`](Self::unwritten).
    pub(crate) fn writes_over(&mut self, generation: Generation) -> Vec<ItemId> {
        let unheard = self.unheard.get_or_insert_with(|| Unheard {
            replaced: Some(generation),
            put_back: BTreeSet::new(),
        });
        unheard.replaced = unheard.replaced.map(|earlier| earlier.max(generation));
        let ids = self.restoring.keys().copied();
        ids.filter(|id| unheard.put_back.insert(*id)).collect()
    }

    /// record that the account did not take the write that was the first to put back `ids`
    // the write stays unheard, as one the account took can be answered as refused
    pub(crate) fn unwritten(&mut self, ids: &[ItemId]) {
        if let Some(unheard) = &mut self.unheard {
            unheard.put_back.retain(|id| !ids.contains(id));
        }
    }

    /// record that writes made before this was loaded may have gone unanswered
    pub(crate) fn loaded(&mut self) {
        self.unheard = Some(Unheard {
            replaced: None,
            put_back: self.restoring.keys().copied().collect(),
        });
    }

    /// whether a root of `generation` may be from before a write of this library's that landed
    // the account refuses a write once its root is past the generation the write replaces
    pub(crate) fn may_predate_a_write(&self, generation: Generation) -> bool {
        self.unheard.as_ref().is_some_and(|unheard| {
            let replaced = unheard.replaced;
            replaced.is_none_or(|replaced| generation <= replaced)
        })
    }

    /// record that the account is known to be `account`, whatever writes went unanswered
    pub(crate) fn heard(&mut self, account: &Tree) {
        self.note_put_back(account);
        self.unheard = None;
    }

    /// report the items that `account` holds since a write whose answer never came
    fn note_put_back(&mut self, account: &Tree) {
        if let Some(unheard) = &mut self.unheard {
            let shown = |id: &ItemId| account.get(*id).is_some();
            let put_back = unheard.put_back.extract_if(.., shown);
            self.unreported.recovered.extend(put_back);
        }
    }

    /// a test of whether another device deleted an item, going by `account` and what is queued
    /// now
    fn deleted_from<'account>(
        &self,
        account: &'account Tree,
    ) -> impl Fn(&ItemId) -> bool + use<'account> {
        let made_or_purged = creates(&self.changes).chain(purges(&self.changes));
        let ours: HashSet<ItemId> = made_or_purged.copied().collect();
        move |id| account.get(*id).is_none() && !ours.contains(id)
    }

    /// work out what taking in `account` does to what is queued
    fn judge(&self, account: &Tree) -> Judged {
        let creating: HashSet<ItemId> = creates(&self.changes).copied().collect();
        let restoring = self.restorable(&self.base, self.deleted_from(account));
        let verdicts = judge_queue(&self.changes, &self.base, account, &creating, &restoring);
        Judged {
            restoring,
            verdicts,
        }
    }

    /// take in a fetched account as the new base, where `open` is the documents a writer holds,
    /// and return whether it was
    ///
    /// It is not if that would drop a queued edit as already there while the root may be from
    /// before a write of this library's. The caller then confirms the root and calls again.
    // the edits are judged and dropped under one lock, so none is dropped on another judgment
    pub(crate) fn fetched_holding(
        &mut self,
        root: &RootInfo,
        account: &Tree,
        now_millis: u64,
        open: &HashSet<ItemId>,
    ) -> bool {
        let Judged {
            restoring,
            verdicts,
        } = self.judge(account);
        let settles = |verdict: &Verdict| matches!(verdict, Verdict::Settled);
        if verdicts.iter().any(settles) && self.may_predate_a_write(root.generation) {
            return false;
        }
        if self.may_predate_a_write(root.generation) {
            self.note_put_back(account);
        } else {
            // the account can no longer take the writes, so this shows all they did
            self.heard(account);
        }
        let before = Arc::clone(&self.base);
        self.unrestorable.retain(|id| account.get(*id).is_none());
        let deleted_elsewhere = self.deleted_from(account);
        if let Some(unheard) = &mut self.unheard {
            unheard.put_back.retain(|id| restoring.contains_key(id));
        }
        self.restoring = restoring;
        self.held_open = open
            .iter()
            .filter(|id| {
                deleted_elsewhere(id)
                    && !self.unrestorable.contains(*id)
                    && !self.restoring.contains_key(*id)
            })
            .filter_map(|id| {
                let item = before.get_arc(*id).or_else(|| self.held_open.get(id))?;
                Some((*id, Arc::clone(item)))
            })
            .collect();
        let mut surviving = Vec::with_capacity(self.changes.len());
        for (change, verdict) in std::mem::take(&mut self.changes).into_iter().zip(verdicts) {
            match verdict {
                Verdict::Keep => surviving.push(change),
                Verdict::Settled => {
                    if let ItemEdit::Purge { id, .. } = change {
                        self.drop_copies(&id);
                        for edits in self.drop_files(&id) {
                            self.let_go(&edits);
                        }
                    }
                }
                Verdict::LostEdit(lost) => self.lose(change, lost),
            }
        }
        self.changes = surviving;
        let seen = account
            .changes_from(&before)
            .filter_map(|change| match change {
                ItemChange::Added(_, item) | ItemChange::Changed { after: item, .. } => {
                    Some(item.newest_stamp())
                }
                ItemChange::Removed(_) => None,
            })
            .max();
        self.clock = self.clock.max(seen.unwrap_or(0));
        self.base = Arc::new(account.clone());
        self.rewritten.clear();
        self.root_hash = Some(root.hash);
        self.root_generation = Some(root.generation);
        self.last_synced_at = Some(now_millis);
        // a document purged here already took its edits with it
        let gone: HashSet<ItemId> = self
            .documents
            .keys()
            .map(|(id, _)| *id)
            .filter(|id| deleted_elsewhere(id) && !self.restoring.contains_key(id))
            .collect();
        self.keep_files(&gone, &ConflictReason::Purged);
        self.settle(&before);
        self.forget_sent();
        self.reproject();
        // the entry is written by `flush_sync`
        self.journal.sync_due = true;
        true
    }

    /// [`fetched_holding`](Ledger::fetched_holding) with no writer holding anything, returning
    /// what there is to report
    #[cfg(test)]
    pub(crate) fn fetched(
        &mut self,
        root: &RootInfo,
        account: &Tree,
        now_millis: u64,
    ) -> Unreported {
        let taken = self.fetched_holding(root, account, now_millis, &HashSet::new());
        assert!(taken, "the root is in doubt");
        std::mem::take(&mut self.unreported)
    }

    /// the items another device deleted that have local edits, as the account last listed them
    fn restorable(
        &self,
        before: &Tree,
        deleted_elsewhere: impl Fn(&ItemId) -> bool,
    ) -> BTreeMap<ItemId, Arc<Item>> {
        let last_seen = |id: &ItemId| -> Option<Arc<Item>> {
            if deleted_elsewhere(id) && !self.unrestorable.contains(id) {
                self.restoring
                    .get(id)
                    .or_else(|| before.get_arc(*id))
                    .or_else(|| self.held_open.get(id))
                    .cloned()
            } else {
                None
            }
        };
        let edited = self
            .changes
            .iter()
            .map(ItemEdit::id)
            .chain(self.documents.keys().map(|(id, _)| *id))
            .chain(self.copies.keys().map(|(id, _)| *id));
        let mut restoring: BTreeMap<ItemId, Arc<Item>> = BTreeMap::new();
        for id in edited {
            if !restoring.contains_key(&id)
                && let Some(item) = last_seen(&id)
            {
                restoring.insert(id, item);
            }
        }
        restoring
    }

    /// give up putting back `ids`, whose files are no longer in the account or the store
    pub(crate) fn unrestorable(&mut self, ids: &[ItemId]) {
        for id in ids {
            self.restoring.remove(id);
            self.unrestorable.insert(*id);
        }
        let ids: HashSet<ItemId> = ids.iter().copied().collect();
        self.give_up(&ids, &Lost::Unrecoverable, &ConflictReason::Unrecoverable);
    }

    /// the items another device deleted that are being put back or that a writer holds
    pub(crate) fn deleted_elsewhere(&self) -> impl Iterator<Item = &Item> {
        self.restoring
            .values()
            .chain(self.held_open.values())
            .map(|item| &**item)
    }

    /// put back a document deleted while a writer held it, and return whether it was one
    pub(crate) fn restore_held(&mut self, id: &ItemId) -> bool {
        if self.derived.get(*id).is_some() {
            return false;
        }
        let Some(item) = self.held_open.remove(id) else {
            return false;
        };
        self.journal.record(Entry::Restoring {
            id: *id,
            item: Arc::clone(&item),
        });
        self.restoring.insert(*id, item);
        self.reproject();
        true
    }

    /// keep or give up each queued change against a fetched base
    fn settle(&mut self, before: &Tree) {
        let reachable = self.base.reachable();
        // an item in the library only because our trashing is unsent was not restored
        let was_trashed = before.reachable();
        let restored = |change: &ItemEdit| matches!(change, ItemEdit::Purge { id, .. } if reachable.in_root(*id) && was_trashed.in_trash(*id));
        let (dropped, kept): (Vec<ItemEdit>, Vec<ItemEdit>) = std::mem::take(&mut self.changes)
            .into_iter()
            .partition(restored);
        self.changes = kept;
        for change in dropped {
            self.lose(change, Lost::Restored);
        }
        self.drop_not_inside();
    }

    /// give up each purge an item was taken along in whose folder or the trash no longer
    /// holds it
    fn drop_not_inside(&mut self) {
        let along = |change: &ItemEdit| {
            matches!(
                change,
                ItemEdit::Purge {
                    within: Some(_),
                    ..
                }
            )
        };
        if !self.changes.iter().any(along) {
            return;
        }
        let mut placed = (*self.base).clone();
        for (id, item) in &self.restoring {
            if placed.get(*id).is_none() {
                placed.insert_shared(*id, Arc::clone(item));
            }
        }
        let is_purge = |change: &&ItemEdit| matches!(change, ItemEdit::Purge { .. });
        apply(
            &mut placed,
            self.changes.iter().filter(|change| !is_purge(change)),
        );
        let asked: HashSet<ItemId> = self
            .changes
            .iter()
            .filter_map(|change| match change {
                ItemEdit::Purge {
                    id, within: None, ..
                } => Some(*id),
                _ => None,
            })
            .collect();
        let left = |change: &ItemEdit| match change {
            ItemEdit::Purge {
                id,
                within: Some(within @ Parent::Trash),
                ..
            } => left_from(&placed, *id, *within),
            ItemEdit::Purge {
                id,
                within: Some(within @ Parent::Folder(folder)),
                ..
            } => {
                if asked.contains(folder) || placed.get(*folder).is_none() {
                    left_from(&placed, *id, *within)
                } else {
                    Some(Lost::MovedOut)
                }
            }
            _ => None,
        };
        let mut kept: Vec<ItemEdit> = Vec::with_capacity(self.changes.len());
        for change in std::mem::take(&mut self.changes) {
            match left(&change) {
                Some(lost) => self.lose(change, lost),
                None => kept.push(change),
            }
        }
        self.changes = kept;
    }

    /// what there is to send, less the edits not saved and each [`Unit`] with such an edit in it
    ///
    /// The next save releases what this leaves out. A unit that is staged is kept together
    /// once its files are merged by [`Settled::keep_lists_of_lost_pages`] and [`Settled::unmade`].
    ///
    /// [`Settled::keep_lists_of_lost_pages`]: super::files::Settled::keep_lists_of_lost_pages
    /// [`Settled::unmade`]: super::files::Settled::unmade
    pub(crate) fn stage(&mut self) -> Staged {
        let held = self.held();
        let mut unsaved: HashSet<FileKey> = HashSet::new();
        let mut files: Vec<Pending> = Vec::with_capacity(self.documents.len());
        for mut pending in self.pending_files() {
            let key = (pending.id, pending.file);
            match self.unsaved_files.get(&key) {
                Some(edits) if edits.anchor.is_some() || edits.from == 0 => {
                    unsaved.insert(key);
                    continue;
                }
                Some(edits) => pending.edits.ops.truncate(edits.from),
                None => {}
            }
            files.push(pending);
        }
        let (broken, units): (Vec<Unit>, Vec<Unit>) = self.units().into_iter().partition(|unit| {
            let mut parts = unit.files().into_iter();
            parts.any(|file| unsaved.contains(&(unit.id(), file)))
        });
        let mut unmade: Vec<ItemId> = Vec::new();
        for unit in &broken {
            unsaved.extend(unit.files().into_iter().map(|file| (unit.id(), file)));
            if let Unit::Template(id) = unit {
                unmade.push(*id);
            }
        }
        files.retain(|pending| !unsaved.contains(&(pending.id, pending.file)));
        for pending in &files {
            self.may_send(pending);
        }
        let first_of_broken = broken
            .iter()
            .filter_map(|unit| self.first_edits.get(&unit.id()).copied())
            .min();
        let waiting = self
            .unsaved_files
            .keys()
            .chain(&unsaved)
            .map(|(id, _)| *id)
            .collect();
        Staged {
            base: Arc::clone(&self.base),
            snapshot: Arc::clone(&self.derived),
            cut: self.changes.len(),
            files,
            units,
            at: self.edits,
            held,
            withheld: HashSet::new(),
            waiting,
            first_edits: self.first_edits.clone(),
            withheld_from: first_of_broken,
        }
        .withholding(&unmade)
    }

    /// the files with unsent edits that the account can take only together
    fn units(&self) -> Vec<Unit> {
        let mut edited: BTreeMap<ItemId, Vec<EditableFile>> = BTreeMap::new();
        for (id, file) in self.documents.keys() {
            edited.entry(*id).or_default().push(*file);
        }
        edited
            .into_iter()
            .filter_map(|(id, files)| {
                let item = self.base.get(id).or_else(|| self.derived.get(id))?;
                Unit::of(id, &files, item)
            })
            .collect()
    }

    /// note that the account may be sent the edits of `staged`
    // the fetch before it has the next save write every file's edits, with this
    fn may_send(&mut self, staged: &Pending) {
        // a page's edits are merged by their ids alone
        if matches!(staged.file, EditableFile::Page(_)) {
            return;
        }
        let point = staged.edits.point(staged.edits.ops.len());
        if let Some(edits) = self.documents.get_mut(&(staged.id, staged.file)) {
            edits.sent_at(point);
        }
    }

    /// take every edit loaded as one the account may have been sent, since a crash can come
    /// between a write and the save of its answer
    pub(crate) fn loaded_edits_may_be_sent(&mut self) {
        for ((_, file), edits) in &mut self.documents {
            if !matches!(file, EditableFile::Page(_)) && edits.sent_at(edits.point(edits.ops.len()))
            {
                // saved with the next edit, or a second load would count that one as sent too
                self.journal.sync_due = true;
            }
        }
    }

    /// the position of the first document file edit held back as unsaved
    pub(crate) fn held(&self) -> Option<u64> {
        self.unsaved_files
            .iter()
            .filter(|(key, _)| self.documents.contains_key(*key))
            .map(|(_, unsaved)| unsaved.since)
            .min()
    }

    /// record that a staged push reached the account, making `landed` the new base, and return
    /// the [position](Ledger::edits) through which every local edit is settled
    pub(crate) fn committed(
        &mut self,
        staged: &Staged,
        root: &RootInfo,
        landed: Arc<Tree>,
        now_millis: u64,
        backup: Option<RootBackup>,
        files: &[FileOutcome],
    ) -> u64 {
        self.base = landed;
        let base = Arc::clone(&self.base);
        let put_back = self
            .restoring
            .extract_if(.., |id, _| base.get(*id).is_some())
            .map(|(id, _)| id);
        self.unreported.recovered.extend(put_back);
        let (waiting, sent): (Vec<ItemEdit>, Vec<ItemEdit>) = self
            .changes
            .drain(..staged.cut.min(self.changes.len()))
            .partition(|change| staged.withheld.contains(&change.id()));
        self.changes.splice(0..0, waiting);
        let mut landed_edits: Vec<FileEdits> = Vec::new();
        for id in purges(&sent) {
            if base.get(*id).is_none() {
                self.drop_copies(id);
                landed_edits.extend(self.drop_files(id));
            }
        }
        // looked at before the outcomes below take the staged edits out
        let lists_edited: HashSet<ItemId> = files
            .iter()
            .filter(|outcome| outcome.file == EditableFile::Content && self.edited_since(outcome))
            .map(|outcome| outcome.id)
            .collect();
        let mut put_off: HashSet<ItemId> = HashSet::new();
        for outcome in files {
            let key = (outcome.id, outcome.file);
            match &outcome.result {
                FileResult::Dropped if lists_edited.contains(&outcome.id) => {
                    put_off.insert(outcome.id);
                }
                FileResult::Landed | FileResult::Dropped => {
                    landed_edits.extend(self.settle_landed(key, outcome));
                }
                FileResult::Kept(reason) => {
                    self.keep(outcome.id, outcome.file, reason.clone());
                }
            }
        }
        self.root_hash = Some(root.hash);
        self.root_generation = Some(root.generation);
        self.last_synced_at = Some(now_millis);
        self.root_history.extend(backup);
        let surplus = self.root_history.len().saturating_sub(ROOT_HISTORY_KEPT);
        self.root_history.drain(..surplus);
        self.forget_sent();
        let first_put_off = put_off
            .iter()
            .filter_map(|id| self.first_edits.get(id))
            .min();
        let settled = first_put_off.map_or_else(
            || staged.settles(),
            |first| staged.settles().min(first.saturating_sub(1)),
        );
        // what is still queued of an item with nothing left out was made after staging
        for (id, first) in &mut self.first_edits {
            let left_out = staged.withheld.contains(id) || staged.waiting.contains(id);
            if !left_out && !put_off.contains(id) {
                *first = (*first).max(staged.at.saturating_add(1));
            }
        }
        self.reproject();
        self.record_sync();
        for edits in &landed_edits {
            self.let_go(edits);
        }
        settled
    }

    /// whether a file was edited after the edits `outcome` is of
    fn edited_since(&self, outcome: &FileOutcome) -> bool {
        self.documents
            .get(&(outcome.id, outcome.file))
            .is_some_and(|edits| edits.list != outcome.list || edits.ops.len() != outcome.cut)
    }

    /// drop the edits of a file that `outcome` landed, so the ones made since continue from
    /// what was sent, and return the edits as they were if any were dropped
    fn settle_landed(&mut self, key: FileKey, outcome: &FileOutcome) -> Option<FileEdits> {
        let edits = self.documents.get_mut(&key)?;
        // not by the anchor, which a merge made meanwhile can give again
        let staged = edits.list == outcome.list;
        if staged && edits.ops.len() == outcome.cut {
            self.unsaved_files.remove(&key);
            return self.documents.remove(&key);
        }
        // a page's edits merge again by their ids
        let sent = outcome.sent?;
        let before = edits.clone();
        edits.sent.clear();
        if staged {
            self.lists = self.lists.saturating_add(1);
            edits.list = self.lists;
            edits.anchor = sent.ours;
            edits.merged_with = Some(sent.ours);
            edits.ops = edits.ops.split_off(outcome.cut);
            if let Some(unsaved) = self.unsaved_files.get_mut(&key) {
                unsaved.from = unsaved.from.saturating_sub(outcome.cut);
            }
        } else {
            // an edit made since merged in the account's copy, as this sync did
            edits.merged_with = Some(sent.landed);
        }
        Some(before)
    }
}

/// why `id` is no longer `within` or below it in `placed`, or `None` if it still is
fn left_from(placed: &Tree, id: ItemId, within: Parent) -> Option<Lost> {
    if within == Parent::Folder(id) {
        return None;
    }
    if placed.get(id).is_none() {
        return Some(Lost::FolderPurged);
    }
    let mut top = id;
    for folder in placed.ancestors(id) {
        if within == Parent::Folder(folder) {
            return None;
        }
        top = folder;
    }
    match placed.get(top).map(|item| item.parent.value) {
        Some(parent) if parent == within => None,
        Some(Parent::Folder(missing)) if placed.get(missing).is_none() => Some(Lost::FolderPurged),
        _ => Some(Lost::MovedOut),
    }
}

/// add the files of a document made here to its item in `derived`
fn overlay_created(created: &BTreeMap<ItemId, NewDocument>, derived: &mut Tree, id: &ItemId) {
    let Some(document) = created.get(id) else {
        return;
    };
    if derived.get(*id).is_some_and(|item| item.hash.is_none()) {
        derived.update(id, |item| {
            item.content = Some(document.content.clone());
            item.account_size_bytes = document.body.size;
            item.files = document.files();
        });
    }
}

#[cfg(test)]
mod tests;
