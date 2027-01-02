//! pushing and pulling many held files at once

use super::tracked::{
    Draft, Failure, MetadataEdit, Newer, Staging, TrackedMut, TrackedRef, Written,
};
use super::{BatchFile, OnConflict, sealed};
use crate::client::edit::{date, install_uuid};
use crate::client::{Client, READ_CONCURRENCY, Start};
use crate::entities::{FileHash, ItemId, ItemRef, PageId};
use crate::error::{AddError, Conflicted, Error, PullAllError, PullError, PushAllError, PushError};
use crate::files::{FileName, MetadataFields, Template};
use crate::platform::Platform;
use crate::raw::{ItemIndex, RootEntry, RootIndex, StagedBlob};
use futures_util::{StreamExt as _, TryStreamExt as _};
use std::collections::{BTreeMap, HashMap, HashSet};

/// the result of a push or pull through the platform `P`
type PushResult<T, P> = Result<T, PushError<<P as Platform>::Error>>;

/// the result of a pull through the platform `P`
type PullResult<T, P> = Result<T, PullError<<P as Platform>::Error>>;

/// the result of a [`Client::push_all`] through the platform `P`
type PushAllResult<P> = Result<(), PushAllError<<P as Platform>::Error>>;

/// the result of a [`Client::pull_all`] through the platform `P`
type PullAllResult<P> = Result<(), PullAllError<<P as Platform>::Error>>;

/// why one attempt at a write of many files failed
#[derive(Debug)]
enum Attempt<T> {
    /// the push failed
    Failed(PushError<T>),
    /// the account's copy of each file at these places in the push changed, and its item is
    /// now at the reference beside it; the first's item is given first
    Conflicts(ItemRef, Vec<(usize, ItemRef)>),
}

impl<T> From<Error<T>> for Attempt<T> {
    fn from(error: Error<T>) -> Self {
        Self::Failed(PushError::Account(error))
    }
}

impl<T> From<PushError<T>> for Attempt<T> {
    fn from(error: PushError<T>) -> Self {
        Self::Failed(error)
    }
}

impl<T> Conflicted for Attempt<T> {
    fn lost_race(&self) -> bool {
        match self {
            Self::Failed(error) => error.lost_race(),
            Self::Conflicts(..) => false,
        }
    }

    fn may_be_stale(&self) -> bool {
        match self {
            Self::Failed(error) => error.may_be_stale(),
            Self::Conflicts(..) => true,
        }
    }
}

/// what one item's write wrote: its new reference, its `.metadata` as written and the hash of
/// its bytes, and the hash of each of its files written, or `None` for one not, by its place
/// in the push
type WrittenItem = (
    ItemRef,
    MetadataFields,
    FileHash,
    Vec<(usize, Option<FileHash>)>,
);

/// files of any items to push or pull together, which [`Client::batch`] starts
///
/// [`add`](Self::add) and [`extend`](Self::extend) take a `&mut` to any
/// [`ClientFile`](super::ClientFile) of the client, or to the
/// [`PageCopies`](crate::PageCopies) a copy made. [`push`](Self::push) writes the edits of
/// every file in one root write, all or none, so a new page goes up with the `.content` that
/// lists it, and [`pull`](Self::pull) merges each onto the account's copy from one read of
/// the root. A batch that holds a file read through another client, or two copies of one
/// file, refuses both, before anything is read.
///
/// # Examples
///
/// ```no_run
/// # #[cfg(feature = "native")]
/// # async fn example(
/// #     api: rmapi::Client<rmapi::platform::native::NativePlatform>,
/// #     document: rmapi::DocumentRef,
/// # ) -> Result<(), Box<dyn std::error::Error>> {
/// use rmapi::files::page::DeviceModel;
/// use rmapi::files::PagePosition;
/// use rmapi::{ClientFiles as _, OnConflict};
///
/// let mut content = api.content(document).await?;
/// let id = content.add_page(PagePosition::End)?;
/// let mut page = api.blank_page(document, id, DeviceModel::Rm110)?;
/// let mut batch = api.batch();
/// batch.add(&mut content)?.add(&mut page)?;
/// batch.push(OnConflict::Merge).await?;
/// # Ok(())
/// # }
/// ```
#[must_use = "a batch writes nothing until it is pushed or pulled"]
pub struct Batch<'files, P: Platform> {
    client: &'files Client<P>,
    files: Vec<TrackedMut<'files>>,
    /// the names of the files held of each item
    names: BTreeMap<ItemId, HashSet<FileName>>,
}

impl<'files, P: Platform> Batch<'files, P> {
    /// add `file` to the batch, or every file of a [`PageCopies`](crate::PageCopies)
    ///
    /// # Errors
    /// [`AddError::OtherClient`] if `file` was read through another client, and
    /// [`AddError::FileTwice`] if the batch already holds a copy of it; the batch is then as
    /// it was.
    pub fn add(&mut self, file: impl BatchFile<'files, P>) -> Result<&mut Self, AddError> {
        let before = self.files.len();
        match sealed::BatchFile::add_to(file, self) {
            Ok(()) => Ok(self),
            Err(error) => {
                self.keep_first(before);
                Err(error)
            }
        }
    }

    /// drop every file past the first `count`
    fn keep_first(&mut self, count: usize) {
        for file in self.files.drain(count..) {
            let file = file.shown();
            if let Some(names) = self.names.get_mut(&file.item().id()) {
                names.remove(&file.name());
            }
        }
    }

    /// add the one file `file`, read through `client`
    pub(super) fn add_file(
        &mut self,
        client: &Client<P>,
        file: TrackedMut<'files>,
    ) -> Result<(), AddError> {
        let shown = file.shown();
        let (id, name) = (shown.item().id(), shown.name());
        if !std::ptr::eq(client, self.client) {
            Err(AddError::OtherClient)
        } else if self.names.entry(id).or_default().insert(name.clone()) {
            self.files.push(file);
            Ok(())
        } else {
            Err(AddError::FileTwice { id, file: name })
        }
    }

    /// add every file of `files` to the batch, such as the pages of `pages.iter_mut()`
    ///
    /// # Errors
    /// As for [`add`](Self::add), for the first file refused; the batch is then as it was
    /// before the call.
    pub fn extend<F: BatchFile<'files, P>>(
        &mut self,
        files: impl IntoIterator<Item = F>,
    ) -> Result<&mut Self, AddError> {
        let before = self.files.len();
        for file in files {
            if let Err(error) = self.add(file) {
                self.keep_first(before);
                return Err(error);
            }
        }
        Ok(self)
    }

    /// write the edits of every file in one root write
    ///
    /// It reads the root at its start. Each file must still be the one the account lists
    /// for its item, whatever else of the item changed. Each item written has its
    /// `.metadata` dated now, unless an edit of it in the batch set its date, and its
    /// version counted up. A page, its layer names and its highlights may be of a page a
    /// `.content` in the batch adds. Once written, each file holds its item's new reference
    /// and what was written as read. A file with no edits writes nothing and is not checked:
    /// if the account's copy of it, or its item, changed, it stays as it was. When the
    /// account's copy of a file with edits changed since the read, `on_conflict` says whether
    /// to fail, or to merge the edits onto the newer copy of each such file and write them all
    /// again.
    ///
    /// # Errors
    /// [`PushError::NotFound`] if the account no longer lists an item with edits,
    /// [`PushError::HashChanged`] with the first such item if the account's copy of a file
    /// changed and `on_conflict` is [`OnConflict::Fail`] or the merges ran out,
    /// [`PushError::PageNotFound`] if a document does not list a page whose file was to be
    /// written, [`PushError::CopyNotPushed`] if a `.content` lists a page copied into it whose
    /// `.rm` file is not in the batch, [`PushError::Merge`] if a merge failed,
    /// [`PushError::TwoNames`] if a template's `.metadata` and definition each give it a
    /// different new name, and
    /// [`Error::GenerationConflict`] if the retries ran out. A failed push writes nothing and
    /// leaves every file and its reference as it was.
    pub async fn push(self, on_conflict: OnConflict) -> PushResult<(), P> {
        self.client.push_tracked(self.files, on_conflict).await
    }

    /// read the account's copy of every file from one read of the root, and merge each
    /// file's edits onto it, to hold as read with its item's reference as the account lists
    /// it now
    ///
    /// # Errors
    /// [`PullError::NotFound`] if the account no longer lists an item,
    /// and [`PullError::Merge`] if a merge failed. A failed pull leaves every file and its
    /// reference as it was.
    pub async fn pull(self) -> PullResult<(), P> {
        self.client.pull_tracked(self.files).await
    }
}

impl<P: Platform> std::fmt::Debug for Batch<'_, P> {
    fn fmt(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        formatter
            .debug_struct("Batch")
            .field("files", &self.files)
            .finish_non_exhaustive()
    }
}

/// a tuple of 1 to 12 files of any kinds, which [`Client::push_all`] and
/// [`Client::pull_all`] take, each a `&mut` to any [`ClientFile`](super::ClientFile) or to a
/// [`PageCopies`](crate::PageCopies)
pub trait BatchFiles<'files, P: Platform>: sealed::BatchFiles<'files, P> {}

/// [`BatchFiles`] for each tuple of the first of these files, the first two, and so on
macro_rules! tuples {
    ($($file:ident: $kind:ident),+) => {
        tuples!(@from [] $($file: $kind),+);
    };
    (@from [$($done:ident: $done_kind:ident,)*]) => {};
    (@from [$($done:ident: $done_kind:ident,)*] $next:ident: $next_kind:ident $(, $file:ident: $kind:ident)*) => {
        tuples!(@impl $($done: $done_kind,)* $next: $next_kind);
        tuples!(@from [$($done: $done_kind,)* $next: $next_kind,] $($file: $kind),*);
    };
    (@impl $($file:ident: $kind:ident),+) => {
        impl<'files, P: Platform, $($kind: BatchFile<'files, P>),+> sealed::BatchFiles<'files, P>
            for ($($kind,)+)
        {
            fn add_to(self, batch: &mut Batch<'files, P>) -> Result<(), AddError> {
                let ($($file,)+) = self;
                $(batch.add($file)?;)+
                Ok(())
            }
        }

        impl<'files, P: Platform, $($kind: BatchFile<'files, P>),+> BatchFiles<'files, P>
            for ($($kind,)+)
        {
        }
    };
}

tuples!(
    one: One, two: Two, three: Three, four: Four, five: Five, six: Six, seven: Seven,
    eight: Eight, nine: Nine, ten: Ten, eleven: Eleven, twelve: Twelve
);

/// push and pull many files at once
impl<P: Platform> Client<P> {
    /// start an empty [`Batch`] of files to push or pull together
    pub const fn batch(&self) -> Batch<'_, P> {
        Batch {
            client: self,
            files: Vec::new(),
            names: BTreeMap::new(),
        }
    }

    /// push the files of the tuple `files`, of 1 to 12 files of any kinds, as a [`Batch`] of
    /// them does: `api.push_all((&mut content, &mut page), OnConflict::Merge)`
    ///
    /// # Errors
    /// [`PushAllError::Refused`] as [`Batch::add`] refuses a file, before anything is read,
    /// and [`PushAllError::Push`] as [`Batch::push`] fails.
    pub async fn push_all<'files>(
        &'files self,
        files: impl BatchFiles<'files, P>,
        on_conflict: OnConflict,
    ) -> PushAllResult<P> {
        let mut batch = self.batch();
        sealed::BatchFiles::add_to(files, &mut batch)?;
        Ok(batch.push(on_conflict).await?)
    }

    /// pull the files of the tuple `files`, of 1 to 12 files of any kinds, as a [`Batch`] of
    /// them does
    ///
    /// # Errors
    /// [`PullAllError::Refused`] as [`Batch::add`] refuses a file, before anything is read,
    /// and [`PullAllError::Pull`] as [`Batch::pull`] fails.
    pub async fn pull_all<'files>(
        &'files self,
        files: impl BatchFiles<'files, P>,
    ) -> PullAllResult<P> {
        let mut batch = self.batch();
        sealed::BatchFiles::add_to(files, &mut batch)?;
        Ok(batch.pull().await?)
    }

    /// [`Batch::push`] of `files`
    pub(super) async fn push_tracked(
        &self,
        mut files: Vec<TrackedMut<'_>>,
        on_conflict: OnConflict,
    ) -> PushResult<(), P> {
        if !files.iter().any(|file| file.shown().edited()) {
            return Ok(());
        }
        let mut drafts: Vec<Option<Draft>> = files.iter().map(|_| None).collect();
        let mut merges = 0u32;
        let written = loop {
            let shown: Vec<TrackedRef<'_>> = files
                .iter()
                .zip(&drafts)
                .map(|(file, draft)| draft.as_ref().map_or_else(|| file.shown(), Draft::shown))
                .collect();
            match self.write_files(&shown).await {
                Ok(written) => break written,
                Err(Attempt::Failed(error)) => return Err(error),
                Err(Attempt::Conflicts(current, conflicts)) => {
                    if on_conflict == OnConflict::Fail || merges >= self.max_generation_retries {
                        return Err(PushError::HashChanged { current });
                    }
                    merges = merges.saturating_add(1);
                    let mut drafted: Vec<(usize, Draft, ItemRef)> = conflicts
                        .into_iter()
                        .filter_map(|(at, current)| Some((at, shown.get(at)?.draft(), current)))
                        .collect();
                    let merging: Vec<_> = drafted
                        .iter_mut()
                        .map(|(_, draft, current)| self.merge_newer(draft, *current))
                        .collect();
                    futures_util::stream::iter(merging)
                        .buffered(READ_CONCURRENCY)
                        .try_collect::<Vec<()>>()
                        .await
                        .map_err(PushError::from)?;
                    for (at, draft, _) in drafted {
                        if let Some(slot) = drafts.get_mut(at) {
                            *slot = Some(draft);
                        }
                    }
                }
            }
        };
        let install = install_uuid(self.raw.install());
        for (file, draft) in files.iter_mut().zip(drafts) {
            if let Some(draft) = draft {
                file.take(draft);
            }
        }
        for (item, metadata, hash, members) in &written {
            for (at, own) in members {
                if let Some(file) = files.get_mut(*at) {
                    file.written(&Written {
                        item: *item,
                        metadata: (metadata, *hash),
                        install: &install,
                        file: *own,
                    });
                }
            }
        }
        for file in &mut files {
            file.settled();
        }
        Ok(())
    }

    /// write the edits of `files` in one root write, from the root read now, or name the
    /// files whose account copy changed
    async fn write_files(
        &self,
        files: &[TrackedRef<'_>],
    ) -> Result<Vec<WrittenItem>, Attempt<P::Error>> {
        let mut groups: Vec<(ItemId, Vec<usize>)> = Vec::new();
        let mut places: HashMap<ItemId, usize> = HashMap::new();
        for (at, file) in files.iter().enumerate() {
            let id = file.item().id();
            let place = *places.entry(id).or_insert_with(|| {
                groups.push((id, Vec::new()));
                groups.len().saturating_sub(1)
            });
            if let Some((_, members)) = groups.get_mut(place) {
                members.push(at);
            }
        }
        let groups = &groups;
        // a check against a held root that another device moved on would send every file
        // before the root write learned of it
        self.with_fresh_retry(|start| async move {
            let install = install_uuid(self.raw.install());
            let now = crate::now_millis();
            let edited = |at: &usize| files.get(*at).is_some_and(|file| file.edited());
            let entries = groups
                .iter()
                .filter_map(|(id, members)| match start.index.get(*id) {
                    Some(entry) => Some(Ok((*entry, members.as_slice()))),
                    None if members.iter().any(edited) => Some(Err(PushError::NotFound(*id))),
                    None => None,
                })
                .collect::<Result<Vec<_>, _>>()?;
            let reads: Vec<_> = entries
                .iter()
                .map(|(entry, _)| self.raw.item_index(entry.item()))
                .collect();
            let held: Vec<ItemIndex> = futures_util::stream::iter(reads)
                .buffered(READ_CONCURRENCY)
                .try_collect()
                .await?;
            let mut conflicts = Vec::new();
            // a file with no edits whose account copy changed writes nothing and stays as it was
            let mut current: Vec<Vec<usize>> = Vec::with_capacity(entries.len());
            for ((entry, members), held) in entries.iter().zip(&held) {
                let by_name = held.by_name();
                let mut kept = Vec::with_capacity(members.len());
                for at in *members {
                    let Some(file) = files.get(*at) else { continue };
                    let listed = by_name.get(&file.name()).map(|listed| listed.hash);
                    if file.item().hash() == entry.hash || listed == file.read_hash() {
                        kept.push(*at);
                    } else if file.edited() {
                        conflicts.push((*at, entry.item()));
                    }
                }
                current.push(kept);
            }
            if let Some(&(_, first)) = conflicts.first() {
                return Err(Attempt::Conflicts(first, conflicts));
            }
            let (start, install) = (&start, install.as_str());
            let staging: Vec<_> = entries
                .iter()
                .zip(&held)
                .zip(&current)
                .map(|(((entry, _), held), members)| {
                    self.stage_group(start, (*entry, held), (files, members), (install, now))
                })
                .collect();
            let staged: Vec<Option<StagedGroup>> = futures_util::stream::iter(staging)
                .buffered(READ_CONCURRENCY)
                .try_collect()
                .await?;
            let mut index = RootIndex::clone(&start.index);
            let mut uploads = Vec::new();
            let mut written = Vec::new();
            for (new_entry, blobs, metadata, hash, own) in staged.into_iter().flatten() {
                index.insert(new_entry);
                uploads.extend(blobs);
                written.push((new_entry.item(), metadata, hash, own));
            }
            if written.is_empty() {
                return start.unwritten(written);
            }
            self.raw.upload_many(uploads).await?;
            self.write_root(&start.root, index).await?;
            Ok(written)
        })
        .await
    }

    /// stage the write of the files of `files` at the places `members`, all of the item
    /// listed as `entry` with the files `held`, or `None` if none has edits
    async fn stage_group(
        &self,
        start: &Start,
        (entry, held): (RootEntry, &ItemIndex),
        (files, members): (&[TrackedRef<'_>], &[usize]),
        (install, now): (&str, u64),
    ) -> Result<Option<StagedGroup>, Attempt<P::Error>> {
        let mut metadata: Option<(MetadataFields, bool)> = None;
        let mut replaced: Vec<StagedBlob> = Vec::new();
        // the definition that names the item, by its place in `replaced`
        let mut naming: Option<usize> = None;
        // each member's place, and whether it staged a file of its own
        let mut own: Vec<(usize, bool)> = Vec::new();
        let mut pages: Vec<PageId> = Vec::new();
        for at in members {
            let Some(file) = files.get(*at) else { continue };
            match file.stage(install) {
                Staging::Unchanged => own.push((*at, false)),
                Staging::Metadata(MetadataEdit { fields, dated }) => {
                    metadata = Some((fields, dated));
                    own.push((*at, false));
                }
                Staging::File(blob, names) => {
                    if names {
                        naming = Some(replaced.len());
                    }
                    own.push((*at, true));
                    pages.extend(file.page());
                    replaced.push(blob);
                }
            }
        }
        if metadata.is_none() && replaced.is_empty() {
            return Ok(None);
        }
        if let (Some((fields, _)), Some(definition)) =
            (&metadata, naming.and_then(|at| replaced.get(at)))
        {
            self.one_new_name(entry.id, held, &fields.name, definition)
                .await?;
        }
        let names_item = naming.is_some();
        if !pages.is_empty() {
            let listed = members.iter().find_map(|at| files.get(*at)?.listed_pages());
            let order: HashSet<PageId> = match listed {
                Some(order) => order,
                None => self
                    .page_order(ItemRef::assume_of(entry.item()), held)
                    .await?
                    .iter()
                    .copied()
                    .collect(),
            };
            if let Some(page) = pages.into_iter().find(|page| !order.contains(page)) {
                return Err(PushError::PageNotFound { id: entry.id, page }.into());
            }
        }
        let batched: Vec<TrackedRef<'_>> = members
            .iter()
            .filter_map(|at| files.get(*at).copied())
            .collect();
        if let Some(page) = copy_left_out(&batched, held) {
            return Err(PushError::CopyNotPushed { id: entry.id, page }.into());
        }
        let edit = |written: &mut MetadataFields| match metadata {
            Some((fields, dated)) => {
                fields.clone_into(written);
                if !dated {
                    date(written, now);
                }
            }
            None => date(written, now),
        };
        let ((new_entry, new_files, blobs), (fields, hash)) = self
            .stage_written_edit(
                entry,
                start.root.schema_version,
                edit,
                (replaced, names_item),
            )
            .await?;
        let before = held.by_name();
        let after: HashMap<&FileName, FileHash> = new_files
            .iter()
            .map(|file| (&file.name, file.hash))
            .collect();
        // a file the write rewrote, such as a definition a rename named anew, moves on too
        let own = own
            .into_iter()
            .map(|(at, staged)| {
                let written = files.get(at).and_then(|file| {
                    let name = file.name();
                    let new = after.get(&name).copied();
                    (staged || new != before.get(&name).map(|listed| listed.hash))
                        .then_some(new)
                        .flatten()
                });
                (at, written)
            })
            .collect();
        Ok(Some((new_entry, blobs, fields, hash, own)))
    }

    /// refuse a write of the item `id`, listing the files `held`, whose `.metadata` and
    /// template definition `definition` each give it another new name, the `.metadata`'s
    /// being `name`
    async fn one_new_name(
        &self,
        id: ItemId,
        held: &ItemIndex,
        name: &str,
        definition: &StagedBlob,
    ) -> Result<(), Attempt<P::Error>> {
        let renames = self.metadata_in(id, held).await?.name() != name;
        let named = Template::parse(definition.bytes(), 0)
            .is_ok_and(|definition| definition.name() != name);
        if renames && named {
            Err(PushError::TwoNames { id }.into())
        } else {
            Ok(())
        }
    }

    /// merge `file`'s edits onto the account's copy at `current`, to hold as read
    async fn merge_newer(&self, file: &mut Draft, current: ItemRef) -> PullResult<(), P> {
        let held = self.raw.item_index(current).await?;
        let metadata = self.metadata_in(current.id(), &held).await?;
        let listed = held.get(&file.shown().name()).cloned();
        let bytes = match &listed {
            Some(listed) => Some(self.raw.blob(listed).await?),
            None => None,
        };
        let seed = crate::files::PageIdSeed::random();
        let newer = Newer {
            file: listed.as_ref().zip(bytes.as_ref()),
            metadata: &metadata,
            seed,
            body_kind: held.body_kind(),
        };
        file.merge_newer(current, newer)
            .map_err(|failure| match failure {
                Failure::Validation(error) => PullError::Account(error.into()),
                Failure::Merge(error) => PullError::Merge(error),
            })
    }

    /// [`pull_all`](Self::pull_all) of `files`
    pub(super) async fn pull_tracked(&self, mut files: Vec<TrackedMut<'_>>) -> PullResult<(), P> {
        let (_, index) = self.root_entries().await?;
        let current = files
            .iter()
            .map(|file| {
                let id = file.shown().item().id();
                Ok(index.get(id).ok_or(PullError::NotFound(id))?.item())
            })
            .collect::<PullResult<Vec<ItemRef>, P>>()?;
        let reads: Vec<_> = files
            .iter()
            .zip(&current)
            .map(|(file, current)| async move {
                let file = file.shown();
                let listed = if *current == file.item() {
                    file.read_hash()
                } else {
                    let held = self.raw.item_index(*current).await?;
                    held.get(&file.name()).map(|listed| listed.hash)
                };
                if listed == file.read_hash() {
                    Ok(None)
                } else {
                    let mut draft = file.draft();
                    self.merge_newer(&mut draft, *current).await?;
                    Ok::<_, PullError<P::Error>>(Some(draft))
                }
            })
            .collect();
        let drafts: Vec<Option<Draft>> = futures_util::stream::iter(reads)
            .buffered(READ_CONCURRENCY)
            .try_collect()
            .await?;
        for ((file, draft), current) in files.iter_mut().zip(drafts).zip(current) {
            match draft {
                Some(draft) => file.take(draft),
                None => file.moved_to(current),
            }
        }
        Ok(())
    }
}

/// a page copied into the `.content` among `files`, of one item, that it still lists and whose
/// `.rm` file is neither among them nor in `held`, the files the account lists
fn copy_left_out(files: &[TrackedRef<'_>], held: &ItemIndex) -> Option<PageId> {
    let content = files.iter().find(|file| !file.copied().is_empty())?;
    let listed = content.listed_pages()?;
    let batched: HashSet<FileName> = files.iter().map(|file| file.name()).collect();
    content.copied().iter().copied().find(|page| {
        let name = FileName::Page(*page);
        listed.contains(page) && !batched.contains(&name) && held.get(&name).is_none()
    })
}

/// what the write of one item stages: its new entry, the blobs to send, its `.metadata` as
/// written and the hash of its bytes, and the hash of each file of it written, by its place in
/// the push
type StagedGroup = (
    RootEntry,
    Vec<StagedBlob>,
    MetadataFields,
    FileHash,
    Vec<(usize, Option<FileHash>)>,
);
