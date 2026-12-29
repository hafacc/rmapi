//! one sync pass, which reads the account, merges what changed and sends the queue

use super::document::content_bytes;
use super::files::Settled;
use super::tree::ItemChange;
use super::{
    Active, Carried, FETCH_CONCURRENCY, FetchProgress, Item, ItemEdit, Library, MAX_ATTEMPTS,
    RootBackup, SendProgress, Staged, Stamp, Stamped, SyncError, SyncFailure, SyncFailureKind,
    SyncOutcome, SyncProgress, SyncReport, SyncResult, Tree, derive,
};
use crate::client::{CommitOutcome, Edit, Mutation, Tally, WrittenItem};
use crate::entities::ItemKind;
use crate::entities::{DocumentKind, FileHash, ItemFile, ItemId, ItemRef, PageId, Parent};
use crate::files::Content;
use crate::files::{DocumentContent, Template};
use crate::files::{FileName, FileRole};
use crate::platform::Platform;
use crate::poison::lock;
use crate::raw::{ItemIndex, RootEntry, RootInfo};
use bytes::Bytes;
use futures_util::StreamExt as _;
use futures_util::stream::FuturesUnordered;
use std::collections::{BTreeSet, HashSet};
use std::sync::Arc;
use std::sync::atomic::Ordering;

/// how many of one document's pages to fetch at once
pub(super) const PAGE_CONCURRENCY: usize = 64;
/// how many bodies of documents to send or fetch at once, each of which a platform may hold
/// whole
pub(super) const BODY_CONCURRENCY: usize = 4;

/// the smallest number of fetched items shown in one batch
const FIRST_BATCH: usize = 32;

/// how a [`sync`](Library::sync) runs
#[derive(Debug, Clone, PartialEq, Eq)]
#[expect(
    missing_copy_implementations,
    reason = "a later option may need a heap value, and Copy could not be taken back"
)]
pub struct SyncOptions {
    /// whether a call may share a sync another caller ran meanwhile (default: true)
    pub join_running: bool,
}

impl Default for SyncOptions {
    fn default() -> Self {
        Self { join_running: true }
    }
}

/// sync with the account
impl<P: Platform> Library<P> {
    /// fetch the account, merge it with the library and send the queued edits in one write
    ///
    /// The outcome's [`report`](SyncOutcome::report) lists what did not go as asked, such as
    /// conflicts and lost edits. A sync that loses five races in a row to other clients
    /// returns [`SyncOutcome::Contended`] with the edits still queued. Dropping the future
    /// cancels the sync and keeps every queued edit.
    /// [`sync_until_sent`](Self::sync_until_sent) syncs again until the edits are in. A sync
    /// [saves](Self::save) the library before it sends, so no edit is sent that a crash could
    /// lose, and saves again what it brought in, now and then replacing the saved records
    /// with a snapshot.
    ///
    /// # Errors
    /// [`SyncError::Account`] if the account could not be read or written,
    /// [`SyncError::Store`] if the store fails, and [`SyncError::Save`] if the library could
    /// not be saved.
    pub async fn sync(&self, options: &SyncOptions) -> SyncResult<SyncOutcome, P> {
        self.sync_with_progress(options, |_| {}).await
    }

    /// [`sync`](Self::sync), giving `on_progress` each [`SyncProgress`] as the fetch and the
    /// write go
    ///
    /// # Errors
    /// As for [`sync`](Self::sync).
    pub async fn sync_with_progress(
        &self,
        options: &SyncOptions,
        mut on_progress: impl FnMut(SyncProgress),
    ) -> SyncResult<SyncOutcome, P> {
        let _active = Active::enter(&self.active, &self.state);
        let before = self.root_reads.load(Ordering::Acquire);
        let _gate = self.sync_gate.lock().await;
        // a root read begun before this call may miss the change the call was made for
        let answered = self.answered.load(Ordering::Acquire) > before;
        if options.join_running && answered && self.unsent() == 0 {
            Ok(SyncOutcome::UpToDate {
                report: SyncReport::default(),
            })
        } else {
            self.gated_pass(&mut on_progress).await
        }
    }

    /// save, run one pass and save what it brought in, for a caller holding the sync gate
    pub(super) async fn gated_pass(
        &self,
        on_progress: &mut impl FnMut(SyncProgress),
    ) -> SyncResult<SyncOutcome, P> {
        // closing first saves the edits of a dropped page handle before the pass sends them
        let saved = match self.close_any_dropped().await {
            Ok(()) => self.save().await.map_err(SyncError::Save),
            Err(error) => Err(error.into()),
        };
        let mut outcome = match saved {
            Ok(()) => {
                let mut carried = Carried::take(&self.state);
                self.fetch_and_push(on_progress, &mut carried.report)
                    .await
                    .map(|landed| landed.with(carried.reported()))
            }
            Err(error) => Err(error),
        };
        let read = outcome.is_ok();
        self.reshow_edited().await;
        lock(&self.state).ledger.flush_sync();
        let saved = self.save_and_compact().await;
        outcome = match (outcome, saved) {
            (Ok(landed), Ok(())) => Ok(landed),
            (Ok(landed), Err(error)) => {
                // the next report gives what this one would have
                lock(&self.state).carry(landed.report().clone().losses());
                Err(SyncError::Save(error))
            }
            // the pass's error is the one to report, and the next save writes what this kept
            (Err(error), _) => Err(error),
        };
        let failure = match &outcome {
            Err(error) => Some(SyncFailure {
                at: crate::now_millis(),
                message: crate::error::report(error),
                kind: if error.is_offline() {
                    SyncFailureKind::Offline
                } else if error.is_unauthorized() {
                    SyncFailureKind::Unauthorized
                } else if error.is_transient() {
                    SyncFailureKind::Transient
                } else {
                    SyncFailureKind::Other
                },
            }),
            Ok(_) => None,
        };
        lock(&self.state).last_failure = failure;
        // only a pass that read the account answers the callers queued behind it
        if read {
            let last = self.root_reads.load(Ordering::Acquire);
            self.answered.fetch_max(last, Ordering::AcqRel);
        }
        outcome
    }

    /// run one pass, adding what it finds to `report` as it goes
    async fn fetch_and_push(
        &self,
        on_progress: &mut impl FnMut(SyncProgress),
        report: &mut SyncReport,
    ) -> SyncResult<Landed, P> {
        let mut retries = 0;
        // a round that gives something up stages again without counting, and each gives up
        // at least one item, so those rounds end
        while retries < MAX_ATTEMPTS {
            let mut fetched = self.fetch(on_progress).await?;
            let Some(staged) = self.take_in(&mut fetched, report).await? else {
                retries = retries.saturating_add(1);
                continue;
            };
            let Fetched {
                mut root, snapshot, ..
            } = fetched;

            let mut mutations = mutations_for(&staged.base, &staged.snapshot);
            let files = self.settle_files(&staged, &snapshot, &mutations).await?;
            let unmade = files.unmade(&mutations);
            if !unmade.is_empty() {
                let given_up = self.transition(|ledger| ledger.abandon_templates(unmade));
                report.lost_edits.extend(given_up.lost);
                report.conflicts.extend(given_up.conflicts);
                // staged with templates that are no longer made
                continue;
            }
            mutations.extend(files.mutations.iter().cloned());
            if self.gave_up_restores(&mutations, report).await? {
                // staged with items that are no longer put back
                continue;
            }
            let missing = self.send_bodies(&mutations, on_progress).await?;
            if !missing.is_empty() {
                let given_up = self.transition(|ledger| ledger.abandon(&missing));
                report.lost_edits.extend(given_up.lost);
                report.conflicts.extend(given_up.conflicts);
                // staged with documents that are no longer made
                continue;
            }
            if mutations.is_empty() {
                if staged.has_edits() && !self.confirmed(&mut root).await? {
                    retries = retries.saturating_add(1);
                    continue;
                }
                // the account holds the projection, as after a write whose answer was lost
                let mut landed = (*staged.snapshot).clone();
                files.land(&mut landed);
                let landed = Landing {
                    root,
                    tree: Arc::new(landed),
                    backup: None,
                    rewritten: None,
                };
                self.land(&staged, &files, landed);
                report.add_files(files);
                return Ok(Landed::UpToDate);
            }

            match self.write(&mutations, &root, on_progress).await {
                Ok(outcome) => {
                    let mut landed = landed(&staged.snapshot, &outcome);
                    files.land(&mut landed);
                    let deleted = mutations.iter().any(|mutation| {
                        mutation.edit == Edit::Delete && outcome.applied.contains(&mutation.id)
                    });
                    let backup = deleted.then(|| RootBackup {
                        hash: root.hash,
                        generation: root.generation,
                        replaced_at: crate::now_millis(),
                    });
                    // no await from here to the transition, so a dropped future keeps the commit
                    let landed = Landing {
                        root: RootInfo {
                            hash: outcome.root,
                            generation: outcome.generation,
                            schema_version: root.schema_version,
                        },
                        tree: Arc::new(landed),
                        backup,
                        rewritten: Some(outcome.rewritten()),
                    };
                    self.land(&staged, &files, landed);
                    report.add_files(files);
                    report.not_found = outcome.not_found;
                    report.replaced_root = backup;
                    report.recovered.extend(
                        mutations
                            .iter()
                            .filter(|mutation| matches!(mutation.edit, Edit::Restore { .. }))
                            .map(|mutation| mutation.id)
                            .filter(|id| outcome.applied.contains(id)),
                    );
                    return Ok(Landed::Synced {
                        sent: mutations.len(),
                        retries,
                    });
                }
                Err(error) if error.is_generation_conflict() => retries = retries.saturating_add(1),
                Err(error) => return Err(SyncError::Account(error)),
            }
        }
        Ok(Landed::Contended { retries })
    }

    /// send `mutations` in one write that replaces `root`
    async fn write(
        &self,
        mutations: &[Mutation],
        root: &RootInfo,
        on_progress: &mut impl FnMut(SyncProgress),
    ) -> Result<CommitOutcome, crate::Error<P::Error>> {
        let bodies = bodies_of(mutations).count();
        let body_bytes = body_bytes(mutations);
        lock(&self.state).ledger.writes_over(root.generation);
        let answer = self
            .client
            .commit_reporting(mutations, root.generation, |sent, total| {
                let progress = SendProgress {
                    sent: bodies.saturating_add(sent.files),
                    total: bodies.saturating_add(total.files),
                    sent_bytes: body_bytes.saturating_add(sent.bytes),
                    total_bytes: body_bytes.saturating_add(total.bytes),
                };
                lock(&self.state).sending = Some(progress.clone());
                on_progress(SyncProgress::Sending(progress));
            })
            .await;
        // a batch that applied nothing wrote no root, so it says nothing of an earlier write
        if answer
            .as_ref()
            .is_ok_and(|outcome| !outcome.applied.is_empty())
        {
            lock(&self.state).ledger.heard();
        }
        answer
    }

    /// whether the account is really at `root` and holds `account`, for edits it seems to hold
    /// already to be dropped, taking the generation it has then if it was asked
    // an answer from before a write that landed unheard can show what an edit since set back
    async fn confirmed(&self, root: &mut RootInfo) -> SyncResult<bool, P> {
        let in_doubt = lock(&self.state)
            .ledger
            .may_predate_a_write(root.generation);
        if !in_doubt {
            return Ok(true);
        }
        match self.client.confirm(*root).await {
            Ok(now) if now.hash == root.hash => {
                *root = now;
                lock(&self.state).ledger.heard();
                Ok(true)
            }
            // another call moved the account meanwhile
            Ok(_) => Ok(false),
            Err(error) if error.is_generation_conflict() => Ok(false),
            Err(error) => Err(SyncError::Account(error)),
        }
    }

    /// record that a pass landed
    fn land(&self, staged: &Staged, files: &Settled, landing: Landing) {
        let now = crate::now_millis();
        let settled = self.transition_state(|state| {
            if let Some(rewritten) = landing.rewritten {
                state.ledger.rewritten = rewritten;
            }
            state.ledger.committed(
                staged,
                &landing.root,
                landing.tree,
                now,
                landing.backup,
                &files.outcomes,
            )
        });
        self.settled.fetch_max(settled, Ordering::AcqRel);
    }

    /// [`fold_in`](Self::fold_in) `fetched`, confirming its root if that is asked for, or
    /// return `None` if the account is past it
    async fn take_in(
        &self,
        fetched: &mut Fetched,
        report: &mut SyncReport,
    ) -> SyncResult<Option<Staged>, P> {
        loop {
            if let Some(staged) = self.fold_in(fetched, report) {
                return Ok(Some(staged));
            }
            // a root that is confirmed is no longer in doubt, so this goes round once
            if !self.confirmed(&mut fetched.root).await? {
                return Ok(None);
            }
        }
    }

    /// take a fetched account in as the base and stage what there is to send, less the edits
    /// of what could not be read, or return `None` if its root must be confirmed first
    fn fold_in(&self, fetched: &Fetched, report: &mut SyncReport) -> Option<Staged> {
        let now = crate::now_millis();
        let (tidied, staged) = self.transition_state(|state| {
            let open = state.open.documents();
            let ledger = &mut state.ledger;
            let tidied = ledger.fetched_holding(&fetched.root, &fetched.snapshot, now, &open)?;
            Some((tidied, ledger.stage()))
        })?;
        report.discovered = fetched.discovered;
        report.lost_edits.extend(tidied.lost);
        report.conflicts.extend(tidied.conflicts);
        // a template that lacks only its definition reads again once this sends it
        let mended = |id: &ItemId| fetched.undefined.contains(id) && staged.sends_definition(*id);
        let skipped = fetched.skipped.iter().copied();
        report.skipped = skipped.filter(|id| !mended(id)).collect();
        Some(staged.withholding(&report.skipped))
    }

    async fn fetch(&self, on_progress: &mut impl FnMut(SyncProgress)) -> SyncResult<Fetched, P> {
        self.root_reads.fetch_add(1, Ordering::AcqRel);
        let root = self.client.refresh().await?;
        // the root index, since `list_refs` drops each item's recursive size
        let index = self.client.entries_at(&root).await?;
        let refs = index.items();
        let (known, walked, rewritten) = {
            let state = lock(&self.state);
            (
                Arc::clone(&state.ledger.base),
                state.ledger.root_hash,
                state.ledger.rewritten.clone(),
            )
        };
        let discovered = if walked == Some(root.hash) {
            0
        } else {
            refs.iter()
                .filter(|item| known.get(item.id).and_then(|known| known.hash) != Some(item.hash))
                .count()
        };
        let (mut snapshot, reading) = unread(&known, refs, &rewritten);
        let total = reading.len();
        let mut report = |loaded: usize, last: Option<ItemId>| {
            let progress = FetchProgress {
                loaded,
                total,
                discovered,
                last,
            };
            lock(&self.state).fetching = Some(progress.clone());
            on_progress(SyncProgress::Fetching(progress));
        };
        if total > 0 {
            report(0, None);
        }
        let mut loaded: usize = 0;

        let mut skipped = Vec::new();
        let mut undefined = Vec::new();
        let mut waiting = reading.into_iter();
        let mut reads = FuturesUnordered::new();
        let mut arrived: Vec<(ItemId, Arc<Item>)> = Vec::new();
        let mut shown = lock(&self.state).ledger.derived.len();

        loop {
            while reads.len() < FETCH_CONCURRENCY
                && let Some(entry) = waiting.next()
            {
                reads.push(self.read_item(entry.item(), entry.size));
            }
            let Some(read) = reads.next().await else {
                break;
            };
            loaded = loaded.saturating_add(1);
            let read = match read {
                Ok(read) => read,
                Err(error) => {
                    // what did arrive stays shown
                    self.transition(|ledger| ledger.merged(&arrived));
                    return Err(error);
                }
            };
            let last = read.id();
            match read {
                Read::Mirrored(id, item) => {
                    let item = Arc::new(item);
                    snapshot.insert_shared(id, Arc::clone(&item));
                    arrived.push((id, item));
                }
                Read::Ignored(id) => snapshot.remove(&id),
                Read::Unreadable(id, listed) => {
                    skipped.push(id);
                    let lists_no_definition =
                        |item: &Item| item.template && item.template_file().is_none();
                    let lacking = listed.as_ref().is_some_and(lists_no_definition);
                    if let Some(shown) = shown_unreadable(known.get(id), listed) {
                        if lacking && lists_no_definition(&shown) {
                            undefined.push(id);
                        }
                        let shown = Arc::new(shown);
                        snapshot.insert_shared(id, Arc::clone(&shown));
                        arrived.push((id, shown));
                    }
                }
            }
            // batches grow with the library, so showing it all costs its size once
            let due = arrived.len() >= FIRST_BATCH.max(shown / 4) || loaded == total;
            if due && !arrived.is_empty() {
                let batch = std::mem::take(&mut arrived);
                shown = self.transition(|ledger| {
                    ledger.merged(&batch);
                    ledger.derived.len()
                });
            }
            report(loaded, Some(last));
        }
        Ok(Fetched {
            root,
            snapshot,
            skipped,
            undefined,
            discovered,
        })
    }

    /// read one item from the account
    async fn read_item(&self, item: ItemRef, size_bytes: u64) -> SyncResult<Read, P> {
        let index = match self.client.raw().item_index(item).await {
            Ok(index) => index,
            Err(error) if error.is_unreadable() => return Ok(Read::Unreadable(item.id(), None)),
            Err(error) => return Err(error.into()),
        };
        let Some(entry) = index.role(FileRole::Metadata) else {
            return Ok(Read::Unreadable(item.id(), None));
        };
        // a template's `.content` holds nothing, and its definition is its `.template`
        let listed_template = index.role(FileRole::Template).is_some();
        let content_file = index.role(FileRole::Content).filter(|_| !listed_template);
        let read_content = async |file: Option<&ItemFile>| match file {
            Some(file) => Ok(Some(self.client.json_bytes(file).await?)),
            None => Ok::<_, crate::Error<P::Error>>(None),
        };
        let mirror_template = async {
            if listed_template {
                Some(self.mirror_template(&index).await)
            } else {
                None
            }
        };
        // read together, so the `.content` of an ignored item is read for nothing
        let (metadata, content, mirrored) = futures_util::future::join3(
            self.client.read_metadata(entry),
            read_content(content_file),
            mirror_template,
        )
        .await;
        let metadata = match metadata {
            Ok(metadata) => metadata.into_fields(),
            Err(error) if error.is_unreadable() => return Ok(Read::Unreadable(item.id(), None)),
            Err(error) => return Err(error.into()),
        };
        if metadata.deleted == Some(true) {
            return Ok(Read::Ignored(item.id()));
        }
        let template = metadata.kind == ItemKind::Template;
        let listed = (metadata.kind == ItemKind::Document).then(|| index.body_kind());
        let modified = metadata.last_modified;
        let stamp = Stamp::remote(modified);
        // the position is stamped with the time the item was last opened
        let opened = metadata.last_opened.unwrap_or(0);
        let opened_stamp = Stamp::remote(opened.max(modified));
        let content_file = index.role(FileRole::Content).cloned();
        // what `.metadata` and the index say, which shows an item whose other files do not read
        let mut item_state = Item {
            // an unknown format reads as a notebook
            document_kind: listed,
            template,
            content: None,
            account_size_bytes: size_bytes,
            hash: Some(item.hash()),
            files: index.files.into(),
            name: Stamped::new(metadata.name, stamp),
            parent: Stamped::new(metadata.parent, stamp),
            starred: Stamped::new(metadata.starred, stamp),
            // the position in `.metadata`, since the account does not fill the one in `.content`
            last_opened_page: Stamped::new(metadata.last_opened_page, opened_stamp),
            unreadable: false,
            never_read: false,
        };
        let id = item.id();
        let unreadable = |shown: Item| Ok(Read::Unreadable(id, Some(shown)));
        let content = match (template, mirrored) {
            (true, Some(Ok(true))) => Ok(None),
            (true, Some(Ok(false)) | None) => return unreadable(item_state),
            (true, Some(Err(SyncError::Account(error)))) => Err(error),
            (true, Some(Err(error))) => return Err(error),
            // an item that lists a `.template` but is no template, read as what it is
            (false, Some(_)) => read_content(content_file.as_ref())
                .await
                .and_then(|bytes| parsed_content::<P::Error>(bytes, listed)),
            (false, None) => content.and_then(|bytes| parsed_content::<P::Error>(bytes, listed)),
        };
        // a folder may have no `.content`, as some devices write none for a folder without tags
        let content = match content {
            Ok(Some(content)) => Some(content),
            Ok(None) if metadata.kind != ItemKind::Document => None,
            Ok(None) => return unreadable(item_state),
            Err(error) if error.is_unreadable() => return unreadable(item_state),
            Err(error) => return Err(error.into()),
        };
        let document = content.as_ref().and_then(Content::as_document);
        item_state.document_kind =
            listed.map(|kind| document.map_or(kind, DocumentContent::file_type));
        item_state.content = content.map(super::tree::HashedContent::new);
        // pages are fetched now, so one can be drawn on offline
        if self.fetch_pages {
            use futures_util::TryStreamExt as _;
            let mirrors: Vec<_> = item_state
                .pages()
                .map(|(page, hash)| self.mirror_page(item.id(), page, hash))
                .collect();
            let mirrored = futures_util::stream::iter(mirrors)
                .buffer_unordered(PAGE_CONCURRENCY)
                .try_for_each(|()| std::future::ready(Ok(())))
                .await;
            match mirrored {
                Ok(()) => {}
                Err(SyncError::Account(error)) if error.is_unreadable() => {
                    return unreadable(item_state);
                }
                Err(error) => return Err(error),
            }
        }
        Ok(Read::Mirrored(item.id(), item_state))
    }

    /// put a template's `.template` in the store, unless it is there, and return whether the
    /// item lists one that reads as a definition
    async fn mirror_template(&self, index: &ItemIndex) -> SyncResult<bool, P> {
        let Some(file) = index.role(FileRole::Template) else {
            return Ok(false);
        };
        // a held copy was read when it was stored, so an unchanged hash is not read again
        if !self.holds(file.hash).await? {
            let bytes = self.client.raw().blob(file).await?;
            if Template::parse(&bytes, 0).is_err() {
                return Ok(false);
            }
            self.keep(file.hash, bytes).await?;
        }
        Ok(true)
    }

    /// put one page in the store, unless it is there
    async fn mirror_page(&self, id: ItemId, page: PageId, hash: FileHash) -> SyncResult<(), P> {
        // shared until the page is stored, so another document's same page does not miss
        // the store while the write is landing and read it again
        self.mirroring
            .share(hash, async || {
                if !self.holds(hash).await? {
                    let name = FileName::Page(page);
                    let bytes = self.client.raw().file_blob(id, &name, hash).await?;
                    self.keep(hash, bytes).await?;
                }
                Ok(())
            })
            .await
    }
}

impl<P: Platform> Library<P> {
    /// send the body of every document a batch makes, and return the bodies the store lacks
    async fn send_bodies(
        &self,
        mutations: &[Mutation],
        on_progress: &mut impl FnMut(SyncProgress),
    ) -> SyncResult<Vec<FileHash>, P> {
        let total = Tally {
            files: bodies_of(mutations).count(),
            bytes: body_bytes(mutations),
        };
        let mut missing = Vec::new();
        if total.files > 0 {
            self.report_sending(on_progress, Tally::default(), total);
        }
        // collected first, since a closure held across the awaits is not provably Send
        let sends: Vec<_> = bodies_of(mutations)
            .map(|(id, body)| async move {
                Ok::<_, SyncError<P::Error>>((self.send_body(id, body).await?, body))
            })
            .collect();
        let mut sending = futures_util::stream::iter(sends).buffer_unordered(BODY_CONCURRENCY);
        let mut sent = Tally::default();
        while let Some(outcome) = sending.next().await {
            let (held, body) = outcome?;
            if !held {
                missing.push(body.hash);
            }
            sent = Tally {
                files: sent.files.saturating_add(1),
                bytes: sent.bytes.saturating_add(body.size),
            };
            self.report_sending(on_progress, sent, total);
        }
        Ok(missing)
    }

    /// give up the restores in a batch that cannot be made, and return whether there were any
    async fn gave_up_restores(
        &self,
        mutations: &[Mutation],
        report: &mut SyncReport,
    ) -> SyncResult<bool, P> {
        let unrestorable = self.check_restores(mutations).await?;
        if unrestorable.is_empty() {
            Ok(false)
        } else {
            let given_up = self.transition(|ledger| ledger.unrestorable(&unrestorable));
            report.lost_edits.extend(given_up.lost);
            report.conflicts.extend(given_up.conflicts);
            Ok(true)
        }
    }

    /// send the files of restores that the account lost, returning the items the store lacks
    async fn check_restores(&self, mutations: &[Mutation]) -> SyncResult<Vec<ItemId>, P> {
        let mut needed: Vec<ItemFile> = Vec::new();
        for mutation in mutations {
            let Edit::Restore { files, .. } = &mutation.edit else {
                continue;
            };
            let id = mutation.id;
            let metadata = FileName::Role(FileRole::Metadata);
            let replaced: HashSet<&FileName> = mutations
                .iter()
                .filter(|other| other.id == id)
                .filter_map(|other| match &other.edit {
                    Edit::PutFile { name, .. } => Some(name),
                    _ => None,
                })
                .collect();
            needed.extend(
                files
                    .iter()
                    .filter(|file| file.name != metadata && !replaced.contains(&file.name))
                    .map(|file| ItemFile::new(id, file.name.clone(), file.hash, file.size)),
            );
        }
        if needed.is_empty() {
            return Ok(Vec::new());
        }
        let mut given_up: Vec<ItemId> = Vec::new();
        for lost in self.client.raw().missing(&needed).await? {
            let resent =
                given_up.contains(&lost.id) || self.resend(lost.id, &lost.name, lost.hash).await?;
            if !resent {
                given_up.push(lost.id);
            }
        }
        Ok(given_up)
    }

    /// send a file the account lost from the store, and return whether the store held it
    async fn resend(&self, id: ItemId, name: &FileName, hash: FileHash) -> SyncResult<bool, P> {
        if self.surely_holds(hash).await? {
            self.send_stored(id, name, hash).await
        } else {
            Ok(false)
        }
    }

    fn report_sending(
        &self,
        on_progress: &mut impl FnMut(SyncProgress),
        sent: Tally,
        total: Tally,
    ) {
        let progress = SendProgress {
            sent: sent.files,
            total: total.files,
            sent_bytes: sent.bytes,
            total_bytes: total.bytes,
        };
        lock(&self.state).sending = Some(progress.clone());
        on_progress(SyncProgress::Sending(progress));
    }
}

/// the bodies of the documents a batch makes, each with its document
fn bodies_of(mutations: &[Mutation]) -> impl Iterator<Item = (ItemId, &ItemFile)> {
    mutations
        .iter()
        .filter_map(|mutation| match &mutation.edit {
            Edit::CreateDocument { body, .. } => Some((mutation.id, body)),
            _ => None,
        })
}

/// what shows of an item that does not read, from the base's copy and what its `.metadata`
/// listed
fn shown_unreadable(base: Option<&Item>, listed: Option<Item>) -> Option<Item> {
    // the base's copy stands, so the item is neither deleted nor put back, and one never read
    // shows what its `.metadata` says now
    match (base, listed) {
        (Some(base), _) if !base.never_read => Some(base.clone()),
        (_, Some(listed)) => Some(Item {
            never_read: true,
            ..listed
        }),
        (base, None) => base.cloned(),
    }
    .map(|shown| Item {
        unreadable: true,
        ..shown
    })
}

/// the size in bytes of the bodies of the documents a batch makes
fn body_bytes(mutations: &[Mutation]) -> u64 {
    bodies_of(mutations).fold(0, |sum, (_, body)| sum.saturating_add(body.size))
}

/// the base without the items the account no longer lists, and the items left to read
fn unread(
    known: &Tree,
    refs: &[RootEntry],
    rewritten: &BTreeSet<ItemId>,
) -> (Tree, Vec<RootEntry>) {
    let mut snapshot = known.clone();
    let mut listed: HashSet<ItemId> = HashSet::with_capacity(refs.len());
    let mut still_listed: usize = 0;
    let mut reading = Vec::new();
    for item in refs {
        listed.insert(item.id);
        let held = known
            .get(item.id)
            .map(|known| known.hash == Some(item.hash));
        if held.is_some() {
            still_listed = still_listed.saturating_add(1);
        }
        let unreadable = known.get(item.id).is_some_and(|known| known.unreadable);
        if held != Some(true) || unreadable || rewritten.contains(&item.id) {
            reading.push(*item);
        }
    }
    if still_listed != known.len() {
        for id in known.ids().filter(|id| !listed.contains(id)) {
            snapshot.remove(&id);
        }
    }
    (snapshot, reading)
}

/// how a pass ended
enum Landed {
    UpToDate,
    Synced { sent: usize, retries: u32 },
    Contended { retries: u32 },
}

impl Landed {
    const fn with(self, report: SyncReport) -> SyncOutcome {
        match self {
            Self::UpToDate => SyncOutcome::UpToDate { report },
            Self::Synced { sent, retries } => SyncOutcome::Synced {
                sent,
                retries,
                passes: 1,
                report,
            },
            Self::Contended { retries } => SyncOutcome::Contended { retries, report },
        }
    }
}

/// a `.content` read as bytes, parsed, a document's without `fileType` of kind `listed`
fn parsed_content<E>(
    bytes: Option<Bytes>,
    listed: Option<DocumentKind>,
) -> Result<Option<Content>, crate::Error<E>> {
    bytes
        .map(|bytes| Ok(Content::from_listed(&bytes, listed)?))
        .transpose()
}

/// what a pass that landed left the account holding
struct Landing {
    root: RootInfo,
    tree: Arc<Tree>,
    /// the root a delete in the pass replaced
    backup: Option<RootBackup>,
    /// the items the pass wrote, when it wrote any
    rewritten: Option<BTreeSet<ItemId>>,
}

struct Fetched {
    root: RootInfo,
    snapshot: Tree,
    /// the items that could not be read
    skipped: Vec<ItemId>,
    /// the skipped templates that read but for the `.template` they do not list
    undefined: Vec<ItemId>,
    /// the number of items at a state this device had not seen
    discovered: usize,
}

enum Read {
    /// part of the library
    Mirrored(ItemId, Item),
    /// not part of the library
    Ignored(ItemId),
    /// missing a file it cannot be read without, or listing one that is lost or does not parse,
    /// with what its `.metadata` says if that reads
    Unreadable(ItemId, Option<Item>),
}

impl Read {
    /// the item read
    const fn id(&self) -> ItemId {
        match self {
            Self::Mirrored(id, _) | Self::Ignored(id) | Self::Unreadable(id, _) => *id,
        }
    }
}

/// the mutations that make the account hold `projected` where it holds `base`
pub(super) fn mutations_for(base: &Tree, projected: &Tree) -> Vec<Mutation> {
    let changes = derive(base, projected);
    // only a delete takes an item out of the projection
    let gone = projected
        .changes_from(base)
        .filter_map(|change| match change {
            ItemChange::Removed(id) => Some(Mutation::new(*id, Edit::Delete)),
            _ => None,
        });
    let mut mutations: Vec<Mutation> = gone.collect();
    for change in &changes {
        let mutation = match change {
            ItemEdit::SetName { id, name, stamp } => {
                Mutation::new(*id, Edit::Rename(name.clone())).at(stamp.millis)
            }
            ItemEdit::SetParent { id, parent, stamp } => {
                Mutation::new(*id, Edit::Move(*parent)).at(stamp.millis)
            }
            ItemEdit::SetStarred { id, starred, stamp } => {
                Mutation::new(*id, Edit::SetStarred(*starred)).at(stamp.millis)
            }
            ItemEdit::SetLastOpenedPage { id, page, stamp } => {
                Mutation::new(*id, Edit::SetLastOpenedPage(*page)).at(stamp.millis)
            }
            ItemEdit::Create {
                id,
                name,
                parent,
                document_kind,
                template,
                starred,
                stamp,
                last_opened_page,
                opened_stamp,
                ..
            } => {
                let restored = restored_files(projected, id);
                let kind = match (template, document_kind) {
                    (true, _) => ItemKind::Template,
                    (false, None) => ItemKind::Folder,
                    (false, Some(_)) => ItemKind::Document,
                };
                let document = if kind != ItemKind::Document || restored.is_some() {
                    None
                } else if let Some(made) = created_document(projected, id) {
                    Some(made)
                } else {
                    continue;
                };
                // `commit` coalesces per item, so these still write one `.metadata`
                if *starred || restored.is_some() {
                    mutations.push(Mutation::new(*id, Edit::SetStarred(*starred)).at(stamp.millis));
                }
                if let Some(page) = last_opened_page {
                    mutations.push(
                        Mutation::new(*id, Edit::SetLastOpenedPage(*page)).at(opened_stamp.millis),
                    );
                }
                let (edit, at) = making(name, *parent, kind, restored, document);
                Mutation::new(*id, edit).at(at.unwrap_or(stamp.millis))
            }
            // derive never produces a delete; a missing item is found above
            ItemEdit::Purge { .. } => continue,
        };
        mutations.push(mutation);
    }
    mutations
}

/// the edit that creates or restores an item, with the restore's time if it is a restore
fn making(
    name: &str,
    parent: Parent,
    kind: ItemKind,
    restored: Option<(Arc<[ItemFile]>, u64)>,
    document: Option<(Vec<u8>, ItemFile)>,
) -> (Edit, Option<u64>) {
    let name = name.to_owned();
    match (restored, document) {
        (Some((files, newest)), _) => {
            let restore = Edit::Restore {
                name,
                parent,
                kind,
                files,
            };
            (restore, Some(newest))
        }
        (None, Some((content, body))) => {
            let create = Edit::CreateDocument {
                name,
                parent,
                content: content.into(),
                body,
            };
            (create, None)
        }
        // its `.template` is put by the same write
        (None, None) if kind == ItemKind::Template => (Edit::CreateTemplate { name, parent }, None),
        (None, None) => (Edit::CreateFolder { name, parent }, None),
    }
}

/// the files the account last listed for an item being put back, and its newest stamp
fn restored_files(projected: &Tree, id: &ItemId) -> Option<(Arc<[ItemFile]>, u64)> {
    let item = projected.get(*id).filter(|item| item.hash.is_some())?;
    Some((Arc::clone(&item.files), item.newest_stamp()))
}

/// the `.content` bytes and body file of a document made here
fn created_document(projected: &Tree, id: &ItemId) -> Option<(Vec<u8>, ItemFile)> {
    let item = projected.get(*id).filter(|item| item.hash.is_none())?;
    let content = content_bytes(item.content.as_deref()?);
    Some((content, item.default_body()?.clone()))
}

/// the tree the account holds after a push lands
pub(super) fn landed(projected: &Tree, outcome: &CommitOutcome) -> Tree {
    let mut landed = projected.clone();
    for id in &outcome.not_found {
        landed.remove(id);
    }
    for WrittenItem { entry, files } in &outcome.written {
        landed.update(&entry.id, |item| {
            item.hash = Some(entry.hash);
            item.account_size_bytes = entry.size;
            item.files = Arc::clone(files);
        });
    }
    landed
}

#[cfg(test)]
mod tests {
    use crate::entities::{FileHash, PageId};
    use crate::fake::{FakeCloud, Unreachable};
    use crate::library::LibraryOptions;
    use crate::library::tests::{reopen, this_install};
    use crate::platform::{Blob, MemoryStore, SavedState, Store};
    use crate::test_support::insert_notebook;
    use bytes::Bytes;
    use std::collections::HashSet;
    use std::sync::atomic::{AtomicBool, Ordering};

    /// a memory store whose puts of one blob wait, before storing it, until the test opens them
    #[derive(Debug)]
    struct GatedStore {
        blobs: MemoryStore<Unreachable>,
        gated: FileHash,
        /// whether a put of the gated blob has begun
        entered: AtomicBool,
        /// whether puts of the gated blob may store it
        open: AtomicBool,
    }

    impl Store for GatedStore {
        type Error = Unreachable;

        async fn has(&self, hashes: &[FileHash]) -> Result<Vec<bool>, Unreachable> {
            self.blobs.has(hashes).await
        }

        async fn get(&self, hash: FileHash) -> Result<Option<Bytes>, Unreachable> {
            self.blobs.get(hash).await
        }

        async fn put(&self, blobs: &[Blob]) -> Result<(), Unreachable> {
            if blobs.iter().any(|blob| blob.hash() == self.gated) {
                self.entered.store(true, Ordering::SeqCst);
                while !self.open.load(Ordering::SeqCst) {
                    tokio::task::yield_now().await;
                }
            }
            self.blobs.put(blobs).await
        }

        async fn retain(&self, keep: &HashSet<FileHash>) -> Result<(), Unreachable> {
            self.blobs.retain(keep).await
        }

        async fn clear(&self) -> Result<(), Unreachable> {
            self.blobs.clear().await
        }
    }

    #[tokio::test]
    async fn a_page_is_read_once_while_its_store_write_lands() {
        let cloud = FakeCloud::default();
        let page = b"the bytes of a drawn page".to_vec();
        let first = insert_notebook(&cloud, "first", &[("p0", Some(page.clone()))]);
        let second = insert_notebook(&cloud, "second", &[("q0", Some(page.clone()))]);
        let hash = FileHash::of(&page);
        let store = GatedStore {
            blobs: MemoryStore::new(),
            gated: hash,
            entered: AtomicBool::new(false),
            open: AtomicBool::new(false),
        };
        let options = LibraryOptions::default();
        let library = reopen(
            &cloud,
            &store,
            &SavedState::default(),
            &options,
            this_install(),
        );
        let before = cloud.traffic().blob_reads;

        // the second document's same page is mirrored while the first one's write is landing
        let first_mirror = library.mirror_page(first, PageId::named("p0"), hash);
        let second_mirror = async {
            while !store.entered.load(Ordering::SeqCst) {
                tokio::task::yield_now().await;
            }
            let mirrored = library.mirror_page(second, PageId::named("q0"), hash);
            let opening = async {
                for _ in 0..1_000 {
                    if cloud.traffic().blob_reads > before + 1 {
                        break;
                    }
                    tokio::task::yield_now().await;
                }
                store.open.store(true, Ordering::SeqCst);
            };
            tokio::join!(mirrored, opening).0
        };
        let (first_mirrored, second_mirrored) = tokio::join!(first_mirror, second_mirror);
        first_mirrored.unwrap();
        second_mirrored.unwrap();
        assert_eq!(
            cloud.traffic().blob_reads - before,
            1,
            "the page was read once"
        );
        assert_eq!(
            store.blobs.get(hash).await.unwrap(),
            Some(Bytes::from(page))
        );
    }
}
