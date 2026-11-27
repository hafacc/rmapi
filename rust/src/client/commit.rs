//! a batch of edits in one root write

use super::edit::date;
use super::{Client, READ_CONCURRENCY};
use crate::entities::{FileHash, ItemFile, ItemId, ItemKind, Parent};
use crate::error::{Error, Result};
use crate::files::FileName;
use crate::files::{Metadata, MetadataFields};
use crate::platform::Platform;
use crate::raw::StagedBlob;
use crate::raw::{Generation, RootEntry, RootIndex, RootInfo, RootUpdate, SchemaVersion};
use bytes::Bytes;
use futures_util::{StreamExt as _, TryStreamExt as _};
use std::collections::{HashMap, HashSet};
use std::sync::Arc;

/// an edited item staged, as its new entry, the files it lists, and what to upload
type StagedEdit = (RootEntry, Vec<ItemFile>, Vec<StagedBlob>);

/// a staged new item
pub(super) struct NewItem {
    /// its entry in the root index
    pub(super) entry: RootEntry,
    /// the files its index lists
    pub(super) files: Arc<[ItemFile]>,
    /// its new files and its index, to upload
    pub(super) uploads: Vec<StagedBlob>,
}

/// the most files of a write in flight at once
const UPLOAD_CONCURRENCY: usize = 64;

impl<P: Platform> Client<P> {
    /// the parent and kind of each item, less the items whose `.metadata` is missing or
    /// unreadable
    pub(super) async fn parents(
        &self,
        entries: &[RootEntry],
    ) -> Result<Vec<(ItemId, Parent, ItemKind)>, P> {
        let reads: Vec<_> = entries
            .iter()
            .map(|entry| async move {
                match self.entry_metadata(*entry).await {
                    Ok(metadata) => Ok(Some((entry.id, metadata.parent(), metadata.kind()))),
                    Err(error) if error.is_unreadable() => Ok(None),
                    Err(error) => Err(error),
                }
            })
            .collect();
        futures_util::stream::iter(reads)
            .buffered(READ_CONCURRENCY)
            .try_filter_map(|read| std::future::ready(Ok(read)))
            .try_collect()
            .await
    }

    pub(super) async fn entry_metadata(&self, entry: RootEntry) -> Result<Metadata, P> {
        let files = self.raw.item_index(entry.item()).await?;
        self.metadata_in(entry.id, &files).await
    }

    /// an item's edits in a batch, with its `.metadata` rewritten and its files replaced
    async fn stage_batch(
        &self,
        entry: RootEntry,
        batch: &[&Mutation],
        schema: SchemaVersion,
        modified: u64,
    ) -> Result<StagedEdit, P> {
        let mut files = Vec::new();
        super::create::stage_put_files(entry.id, batch, &mut files);
        self.stage_item_edit(
            entry,
            schema,
            |metadata| edit_metadata(metadata, batch, modified),
            files,
        )
        .await
    }

    /// stage every item a batch edits
    async fn stage_edits(
        &self,
        edited: Vec<(ItemId, Vec<&Mutation>, RootEntry)>,
        schema: SchemaVersion,
        now: u64,
    ) -> Result<HashMap<ItemId, StagedEdit>, P> {
        let staging: Vec<_> = edited
            .into_iter()
            .map(|(id, batch, current)| async move {
                let modified = modified(&batch, now);
                let staged = self.stage_batch(current, &batch, schema, modified).await?;
                Ok::<_, Error<P::Error>>((id, staged))
            })
            .collect();
        futures_util::stream::iter(staging)
            .buffered(READ_CONCURRENCY)
            .try_collect()
            .await
    }

    /// stage every item a batch makes or restores
    async fn stage_new_items(
        &self,
        created: &[&ItemId],
        grouped: &HashMap<ItemId, Vec<&Mutation>>,
        schema: SchemaVersion,
        now: u64,
    ) -> Result<HashMap<ItemId, NewItem>, P> {
        let staging: Vec<_> = created
            .iter()
            .filter_map(|id| {
                let batch = live(grouped.get(*id)?);
                (!batch.is_empty()).then_some((**id, batch))
            })
            .map(|(id, batch)| async move {
                let modified = modified(&batch, now);
                let staged = self
                    .stage_restored_item(id, &batch, schema, modified)
                    .await?;
                Ok::<_, Error<P::Error>>((id, staged))
            })
            .collect();
        futures_util::stream::iter(staging)
            .buffered(READ_CONCURRENCY)
            .try_collect()
            .await
    }

    /// send every file of a write, then the root index
    async fn send_write(
        &self,
        uploads: Vec<StagedBlob>,
        root: &RootInfo,
        index: RootIndex,
        on_sent: &mut impl FnMut(Tally, Tally),
    ) -> Result<RootUpdate, P> {
        let staged_root = self.raw.stage_root_index(&index);
        let total = uploads
            .iter()
            .chain([&staged_root])
            .fold(Tally::default(), |tally, staged| tally.and(staged.size()));
        on_sent(Tally::default(), total);
        let sending: Vec<_> = uploads
            .into_iter()
            .map(|staged| {
                let size = staged.size();
                async move { self.raw.upload(staged).await.map(|()| size) }
            })
            .collect();
        let mut sending = futures_util::stream::iter(sending).buffer_unordered(UPLOAD_CONCURRENCY);
        let mut sent = Tally::default();
        while let Some(result) = sending.next().await {
            sent = sent.and(result?);
            on_sent(sent, total);
        }
        let update = self.write_staged_root(root, staged_root, index).await?;
        on_sent(total, total);
        Ok(update)
    }

    /// [`commit_reporting`](Client::commit_reporting) without progress
    #[cfg(test)]
    pub(crate) async fn commit(
        &self,
        mutations: &[Mutation],
        generation: Generation,
    ) -> Result<CommitOutcome, P> {
        self.commit_reporting(mutations, generation, |_, _| {})
            .await
    }

    /// apply a batch of edits in one root write, calling `on_sent(sent, total)` as files land
    pub(crate) async fn commit_reporting(
        &self,
        mutations: &[Mutation],
        generation: Generation,
        mut on_sent: impl FnMut(Tally, Tally),
    ) -> Result<CommitOutcome, P> {
        // a held root at the batch's generation is the account's then, and one past it already
        // tells of a lost race; only one behind it may be stale
        let root = match self.held_root() {
            Some(held) if held.generation >= generation => held,
            _ => self.refresh().await?,
        };
        if root.generation != generation {
            // the same outcome as losing the swap, without paying for the uploads first
            return Err(Error::GenerationConflict { sent: generation });
        }
        let index = self.entries_at(&root).await?;

        let (order, grouped) = group_by_item(mutations);
        let making = created_items(&order, &grouped);
        let created: HashSet<ItemId> = making.iter().map(|id| **id).collect();
        let going: HashSet<ItemId> = order
            .iter()
            .filter(|id| grouped.get(*id).is_some_and(|group| is_deleted(group)))
            .filter(|id| index.get(**id).is_some())
            .copied()
            .collect();

        let mut outcome = CommitOutcome::nothing_at(&root);
        let mut uploads = Vec::new();

        let now = crate::now_millis();
        let edited: Vec<(ItemId, Vec<&Mutation>, RootEntry)> = order
            .iter()
            .filter(|id| !going.contains(*id) && !created.contains(id))
            .filter_map(|id| {
                let batch = live(grouped.get(id)?);
                let current = *index.get(*id)?;
                (!batch.is_empty()).then_some((*id, batch, current))
            })
            .collect();
        let (mut staged, mut made) = futures_util::future::try_join(
            self.stage_edits(edited, root.schema_version, now),
            self.stage_new_items(&making, &grouped, root.schema_version, now),
        )
        .await?;

        // listed together once the batch is walked, as each alone would shift the whole index
        let mut listed_now: Vec<RootEntry> = Vec::new();
        for id in &order {
            if going.contains(id) {
                outcome.applied.push(*id);
                continue;
            }
            let Some(group) = grouped.get(id) else {
                continue;
            };
            let batch = live(group);
            let present = index.get(*id).is_some();
            if batch.is_empty() {
                if !present {
                    outcome.not_found.push(*id);
                }
                continue;
            }
            if created.contains(id) {
                if let Some(new) = made.remove(id) {
                    listed_now.push(new.entry);
                    outcome.written.push(WrittenItem {
                        entry: new.entry,
                        files: new.files,
                    });
                    uploads.extend(new.uploads);
                    outcome.applied.push(*id);
                }
                continue;
            }

            // by id, not hash: a batch's snapshot knows names but not current entry hashes
            let found = present.then(|| staged.remove(id)).flatten();
            let Some((new_entry, listed, files)) = found else {
                outcome.not_found.push(*id);
                continue;
            };
            outcome.written.push(WrittenItem {
                entry: new_entry,
                files: listed.into(),
            });
            listed_now.push(new_entry);
            uploads.extend(files);
            outcome.applied.push(*id);
        }

        if outcome.applied.is_empty() {
            // an identical root index would burn a generation to say nothing
            return Ok(outcome);
        }

        // the one copy of the root index a write makes
        let mut index = RootIndex::clone(&index);
        index.retain(|entry| !going.contains(&entry.id));
        index.insert_all(listed_now);
        let update = self.send_write(uploads, &root, index, &mut on_sent).await?;
        outcome.root = update.hash;
        outcome.generation = update.generation;
        Ok(outcome)
    }
}

/// a count of a write's files and their bytes
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub(crate) struct Tally {
    /// the number of files
    pub(crate) files: usize,
    /// their size in bytes
    pub(crate) bytes: u64,
}

impl Tally {
    /// this count with one more file of `bytes`
    const fn and(self, bytes: u64) -> Self {
        Self {
            files: self.files.saturating_add(1),
            bytes: self.bytes.saturating_add(bytes),
        }
    }
}

/// one edit in a [`commit_reporting`](Client::commit_reporting) batch
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) enum Edit {
    /// remove it from the account for good
    Delete,
    /// change the name shown on the device
    Rename(String),
    /// move it, including into and out of the trash
    Move(Parent),
    /// star or unstar it
    SetStarred(bool),
    /// set the page it was last left on, counting from zero, and when it was opened
    SetLastOpenedPage(u32),
    /// create a folder under an id the caller chose
    CreateFolder {
        /// the name to show
        name: String,
        /// where to put it
        parent: Parent,
    },
    /// create a pdf or epub document whose body the account already holds
    CreateDocument {
        /// the name to show
        name: String,
        /// where to put it
        parent: Parent,
        /// its `.content`
        content: Bytes,
        /// its pdf or epub
        body: ItemFile,
    },
    /// create a template, whose `.template` a [`PutFile`](Edit::PutFile) of the same batch
    /// writes
    CreateTemplate {
        /// the name to show
        name: String,
        /// where to put it
        parent: Parent,
    },
    /// write one of the item's files, replacing any of the same name
    PutFile {
        /// which of the item's files
        name: FileName,
        /// the hash of the bytes, which the caller worked out
        hash: FileHash,
        /// the bytes to write
        bytes: Bytes,
    },
    /// put back an item the account no longer lists, from the files its last index named
    Restore {
        /// the name to show
        name: String,
        /// where to put it
        parent: Parent,
        /// its kind
        kind: ItemKind,
        /// every file its last index named
        files: Arc<[ItemFile]>,
    },
}

/// one edit to one item
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct Mutation {
    /// the item
    pub(crate) id: ItemId,
    /// the edit
    pub(crate) edit: Edit,
    /// the `lastModified` to write, or the current time when absent
    pub(crate) modified_millis: Option<u64>,
}

impl Mutation {
    /// a mutation dated when it is sent
    #[must_use]
    pub(crate) const fn new(id: ItemId, edit: Edit) -> Self {
        Self {
            id,
            edit,
            modified_millis: None,
        }
    }

    /// set the time the change was made
    #[must_use]
    pub(crate) const fn at(mut self, modified_millis: u64) -> Self {
        self.modified_millis = Some(modified_millis);
        self
    }
}

/// the result of a batch
#[derive(Debug)]
pub(crate) struct CommitOutcome {
    /// the root the account is now on
    pub(crate) root: FileHash,
    /// the generation for the next write
    pub(crate) generation: Generation,
    /// the items that were written
    pub(crate) applied: Vec<ItemId>,
    /// the items that were not in the root index
    pub(crate) not_found: Vec<ItemId>,
    /// every item the batch wrote, as the new root index lists it
    pub(crate) written: Vec<WrittenItem>,
}

impl CommitOutcome {
    /// the items the batch wrote
    pub(crate) fn rewritten(&self) -> std::collections::BTreeSet<ItemId> {
        self.written.iter().map(|item| item.entry.id).collect()
    }
    /// an outcome with nothing done, at `root`
    const fn nothing_at(root: &RootInfo) -> Self {
        Self {
            root: root.hash,
            generation: root.generation,
            applied: Vec::new(),
            not_found: Vec::new(),
            written: Vec::new(),
        }
    }
}

/// one item a batch wrote
#[derive(Debug)]
pub(crate) struct WrittenItem {
    /// its entry in the new root index
    pub(crate) entry: RootEntry,
    /// the files its index lists
    pub(crate) files: Arc<[ItemFile]>,
}

/// the items a batch makes and does not delete
fn created_items<'batch>(
    order: &'batch [ItemId],
    grouped: &HashMap<ItemId, Vec<&Mutation>>,
) -> Vec<&'batch ItemId> {
    order
        .iter()
        .filter(|id| {
            let batch = &grouped[*id];
            !is_deleted(batch)
                && batch.iter().any(|mutation| {
                    matches!(
                        mutation.edit,
                        Edit::CreateFolder { .. }
                            | Edit::CreateDocument { .. }
                            | Edit::CreateTemplate { .. }
                            | Edit::Restore { .. }
                    )
                })
        })
        .collect()
}

/// a batch's mutations per item, and the items in the order the batch first names them
fn group_by_item(mutations: &[Mutation]) -> (Vec<ItemId>, HashMap<ItemId, Vec<&Mutation>>) {
    let mut order: Vec<ItemId> = Vec::new();
    let mut grouped: HashMap<ItemId, Vec<&Mutation>> = HashMap::new();
    for mutation in mutations {
        let batch = grouped.entry(mutation.id).or_insert_with(|| {
            order.push(mutation.id);
            Vec::new()
        });
        batch.push(mutation);
    }
    (order, grouped)
}

pub(super) fn edit_metadata(metadata: &mut MetadataFields, batch: &[&Mutation], modified: u64) {
    for mutation in batch {
        match &mutation.edit {
            Edit::Rename(name) => metadata.name.clone_from(name),
            Edit::Move(parent) => metadata.parent = *parent,
            Edit::SetStarred(starred) => metadata.starred = *starred,
            Edit::SetLastOpenedPage(page) => {
                metadata.last_opened_page = Some(*page);
                let opened = mutation.modified_millis.unwrap_or(modified);
                metadata.last_opened = Some(opened);
            }
            Edit::CreateFolder { .. }
            | Edit::CreateDocument { .. }
            | Edit::CreateTemplate { .. }
            | Edit::Restore { .. }
            | Edit::Delete
            | Edit::PutFile { .. } => {}
        }
    }
    date(metadata, modified);
}

/// the mutations of an item that are not deletes
fn live<'batch>(group: &[&'batch Mutation]) -> Vec<&'batch Mutation> {
    group
        .iter()
        .filter(|mutation| mutation.edit != Edit::Delete)
        .copied()
        .collect()
}

/// the latest time a batch carries for its item, or `now`
fn modified(batch: &[&Mutation], now: u64) -> u64 {
    batch
        .iter()
        .filter_map(|mutation| mutation.modified_millis)
        .max()
        .unwrap_or(now)
}

fn is_deleted(batch: &[&Mutation]) -> bool {
    batch.iter().any(|mutation| mutation.edit == Edit::Delete)
}
