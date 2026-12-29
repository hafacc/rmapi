//! reading and editing a document's pages and `.content` and a template's `.template`, and
//! what a sync sends for them

use super::document::{
    ConflictReason, ContentConflict, ContentOp, EditableFile, FileEdits, FileOp, Kept, Logged, Ops,
    Pending, SentAt, apply_content, content_bytes, content_hash, read_content, read_page,
    read_template, refusal, replay_content, replay_page, replay_template,
};
use super::ledger::{FileOutcome, FileResult, Ledger, SentCopies};
use super::pass::{BODY_CONCURRENCY, PAGE_CONCURRENCY};
use super::report::FileConflict;
use super::report::{DocumentFile, OverwrittenFields};
use super::stamp::{Stamp, Stamped};
use super::tree::{HashedContent, Item, Tree};
use super::units::{Unit, listed};
use super::{
    ConflictError, ContentError, ContentResult, CopyError, CopyPagesError, CopyPagesResult,
    DefinitionError, DefinitionResult, FetchFailure, FetchResult, FileError, ItemEdit, Library,
    LibraryRef, PageError, PageResult, ReadFailure, ReadResult, Staged, State, StoreFailure,
    StoreResult, SyncError, SyncResult,
};
use crate::DownloadProgress;
use crate::client::{Edit, Mutation};
use crate::entities::{BodyKind, FileHash, ItemFile, ItemId, ItemKind, PageId, Parent};
use crate::files::edit::{
    ContentEditError, DocumentEditError, LegacyOp, PageCopy, PageSlot, copy_document_pages,
    rebase_legacy,
};
use crate::files::page::blocks::BlocksPage;
use crate::files::page::{MergeError, MergeSide, Page, merge_bytes_into};
#[cfg(feature = "template")]
use crate::files::template::{Drawing, PageSize, PageTemplate};
use crate::files::{
    Content, ContentField, DocumentContent, DocumentFields, Edited, FileName, FileRole,
    FolderContent, Template, TemplateChange,
};
#[cfg(feature = "template")]
use crate::library::DrawingError;
use crate::platform::Platform;
use crate::poison::lock;
use bytes::Bytes;
use futures_util::future::try_join_all;
use futures_util::{StreamExt as _, TryStreamExt as _};
use std::collections::{BTreeMap, HashMap, HashSet};
use std::sync::{Arc, Mutex};

/// a kind of document file, for the parts of editing and syncing that differ by kind
pub(crate) trait Kind {
    type Value;

    fn read(bytes: &[u8], hash: FileHash) -> Result<Self::Value, CopyError>;

    fn write(value: &Self::Value) -> Vec<u8>;

    fn replay(
        anchor: &[u8],
        hash: FileHash,
        uuid: &str,
        ops: &Ops,
    ) -> Result<Self::Value, CopyError>;

    /// merge ours, which `ops` made as the install `uuid`, with theirs, and return any fields
    /// both changed
    fn merge(
        base: Option<&Self::Value>,
        ours: (&Self::Value, u64),
        theirs: (&Self::Value, u64),
        ops: (&Ops, &str),
    ) -> Result<(Self::Value, Vec<String>), ConflictReason>;

    /// whether [`merge`](Kind::merge) reads its base
    const THREE_WAY: bool;

    /// the value `edits` make as the install `uuid`, if `kept` is that value
    fn recall(kept: Option<&Replayed>, edits: &FileEdits, uuid: &str) -> Option<Self::Value>;

    /// the value `edits` make as the install `uuid`, to keep for the next edit
    fn keep(edits: &FileEdits, uuid: &str, value: &Self::Value) -> Option<Replayed>;

    /// the account's copy as the library lists it with the item, if this kind is listed
    fn listed(_content: &HashedContent) -> Option<Self::Value> {
        None
    }

    /// the merge of `edits` with the account's copy `theirs`, and its anchor, if `kept` is it
    fn recall_merged(
        _kept: Option<&MergedPage>,
        _edits: &FileEdits,
        _theirs: FileHash,
    ) -> Option<(FileHash, Self::Value)> {
        None
    }

    /// our stored anchor merged with the account's copy as blocks, if this kind merges its
    /// bytes, which saves holding either as a value
    fn merge_stored(_ours: &Bytes, _theirs: &Bytes) -> Option<Result<BlocksPage, ConflictReason>> {
        None
    }

    /// the value merged blocks make, if this kind merges its bytes
    fn of_merged(_merged: &BlocksPage) -> Option<Self::Value> {
        None
    }

    /// the `.content` a value is, for a kind that is one
    fn into_content(_value: Self::Value) -> Option<Content> {
        None
    }

    /// the merge of `edits` with the account's copy `theirs`, to keep for the next read
    fn keep_merged(
        _edits: &FileEdits,
        _theirs: FileHash,
        _merged: (FileHash, &Self::Value),
    ) -> Option<MergedPage> {
        None
    }
}

/// the last page a read merged with a newer account copy, kept so the next read does not merge
#[derive(Debug)]
pub(crate) struct MergedPage {
    /// the edits that were merged
    edits: Made,
    /// the account's copy they were merged with
    theirs: FileHash,
    /// the hash the merged page is stored under
    anchor: FileHash,
    page: Page,
}

/// the `.content` some edits made, kept so the next edit does not replay them all
#[derive(Debug)]
pub(crate) struct Replayed {
    edits: Made,
    uuid: String,
    value: HashedContent,
}

/// the list of a file's edits a kept value was made from; a later list with the same anchor,
/// length and last stamp is the same list, since a list only grows on its anchor
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) struct Made {
    anchor: FileHash,
    merged_with: Option<FileHash>,
    changed_at: u64,
    ops: usize,
    last: Option<Stamp>,
}

impl Made {
    pub(crate) fn of(edits: &FileEdits) -> Self {
        Self {
            anchor: edits.anchor,
            merged_with: edits.merged_with,
            changed_at: edits.changed_at,
            ops: edits.ops.len(),
            last: edits.ops.last().map(|logged| logged.stamp),
        }
    }
}

/// whether two lists of a file's edits are the same, by what [`Made`] holds
fn same_edits(left: Option<&FileEdits>, right: Option<&FileEdits>) -> bool {
    let points = |edits: Option<&FileEdits>| edits.map(|edits| edits.sent.clone());
    left.map(Made::of) == right.map(Made::of) && points(left) == points(right)
}

pub(crate) struct PageFile;

/// why a page did not merge with the account's copy
fn page_conflict(error: MergeError) -> ConflictReason {
    match error {
        MergeError::Unreadable {
            side: MergeSide::Theirs,
            ..
        } => ConflictReason::AccountUnreadable,
        MergeError::Unreadable {
            side: MergeSide::Ours,
            error,
        } => ConflictReason::Unreadable(CopyError::NotEditable(error)),
        // the sides order their items in ways that contradict, see docs/crdt.md §5.1.2
        MergeError::Unresolved(error) => ConflictReason::Unresolved(error),
        error => ConflictReason::Page(error),
    }
}

/// merge ours with the account's copy of a page
pub(crate) fn merge_page(ours: &Page, theirs: &Page) -> Result<Page, ConflictReason> {
    ours.merge_into(theirs).map_err(page_conflict)
}

/// a page's bytes merged into the account's copy's bytes, as [`merge_page`] merges the pages,
/// where `ours` is bytes this crate wrote
pub(crate) fn merge_page_bytes(ours: &Bytes, theirs: &Bytes) -> Result<BlocksPage, ConflictReason> {
    merge_bytes_into(ours.clone(), theirs.clone()).map_err(page_conflict)
}

impl Kind for PageFile {
    type Value = Page;
    const THREE_WAY: bool = false;

    // a page's edits are a writer's, who holds the page they make
    fn recall(_: Option<&Replayed>, _: &FileEdits, _: &str) -> Option<Page> {
        None
    }

    fn keep(_: &FileEdits, _: &str, _: &Page) -> Option<Replayed> {
        None
    }

    fn read(bytes: &[u8], hash: FileHash) -> Result<Page, CopyError> {
        read_page(bytes, hash)
    }

    fn write(value: &Page) -> Vec<u8> {
        value.to_bytes()
    }

    fn replay(anchor: &[u8], hash: FileHash, _: &str, ops: &Ops) -> Result<Page, CopyError> {
        replay_page(anchor, hash, ops)
    }

    fn merge(
        _: Option<&Page>,
        ours: (&Page, u64),
        theirs: (&Page, u64),
        _: (&Ops, &str),
    ) -> Result<(Page, Vec<String>), ConflictReason> {
        Ok((merge_page(ours.0, theirs.0)?, Vec::new()))
    }

    fn recall_merged(
        kept: Option<&MergedPage>,
        edits: &FileEdits,
        theirs: FileHash,
    ) -> Option<(FileHash, Page)> {
        kept.filter(|kept| kept.theirs == theirs && kept.edits == Made::of(edits))
            .map(|kept| (kept.anchor, kept.page.clone()))
    }

    fn merge_stored(ours: &Bytes, theirs: &Bytes) -> Option<Result<BlocksPage, ConflictReason>> {
        Some(merge_page_bytes(ours, theirs))
    }

    fn of_merged(merged: &BlocksPage) -> Option<Page> {
        Page::of_merged(merged).ok()
    }

    fn keep_merged(
        edits: &FileEdits,
        theirs: FileHash,
        (anchor, page): (FileHash, &Page),
    ) -> Option<MergedPage> {
        Some(MergedPage {
            edits: Made::of(edits),
            theirs,
            anchor,
            page: page.clone(),
        })
    }
}

struct ContentFile;

impl Kind for ContentFile {
    type Value = HashedContent;
    const THREE_WAY: bool = true;

    fn listed(content: &HashedContent) -> Option<HashedContent> {
        Some(content.clone())
    }

    fn into_content(value: HashedContent) -> Option<Content> {
        Some(value.into_owned())
    }

    fn recall(kept: Option<&Replayed>, edits: &FileEdits, uuid: &str) -> Option<HashedContent> {
        kept.filter(|kept| kept.uuid == uuid && kept.edits == Made::of(edits))
            .map(|kept| kept.value.clone())
    }

    fn keep(edits: &FileEdits, uuid: &str, value: &HashedContent) -> Option<Replayed> {
        Some(Replayed {
            edits: Made::of(edits),
            uuid: uuid.to_owned(),
            value: value.clone(),
        })
    }

    fn read(bytes: &[u8], hash: FileHash) -> Result<HashedContent, CopyError> {
        read_content(bytes, hash).map(HashedContent::new)
    }

    fn write(value: &HashedContent) -> Vec<u8> {
        content_bytes(value)
    }

    fn replay(
        anchor: &[u8],
        hash: FileHash,
        uuid: &str,
        ops: &Ops,
    ) -> Result<HashedContent, CopyError> {
        replay_content(anchor, hash, uuid, ops).map(HashedContent::new)
    }

    fn merge(
        base: Option<&HashedContent>,
        ours: (&HashedContent, u64),
        theirs: (&HashedContent, u64),
        (ops, uuid): (&Ops, &str),
    ) -> Result<(HashedContent, Vec<String>), ConflictReason> {
        let base = base.map(|base| &**base);
        let (ours, theirs) = (Edited::new(ours.0, ours.1), Edited::new(theirs.0, theirs.1));
        let mut merged = crate::files::merge::merge_three(base, ours, theirs)
            .map_err(|error| ConflictReason::Content(error.into()))?;
        if let (Some(ours), Some(theirs), Content::Document(document_merged)) = (
            document_fields(ours.content),
            document_fields(theirs.content),
            &mut merged.content,
        ) {
            let legacy: Vec<LegacyOp> = ops
                .iter()
                .filter_map(|logged| match &logged.op {
                    FileOp::Content(op) => op.legacy(),
                    FileOp::Page(_) | FileOp::Template(_) => None,
                })
                .collect();
            rebase_legacy(
                base.and_then(document_fields),
                (ours, theirs),
                document_merged.fields_mut(),
                &legacy,
                uuid,
            );
        }
        Ok((HashedContent::new(merged.content), merged.overwritten))
    }
}

/// whether `ops` put the page `page` in a `.content`
fn adds(ops: &Ops, page: PageId) -> bool {
    ops.iter().any(|logged| match &logged.op {
        FileOp::Content(ContentOp::AddPage { page: added, .. }) => *added == page,
        FileOp::Content(ContentOp::CopyPages { pages, .. }) => {
            pages.iter().any(|copy| copy.page == page)
        }
        FileOp::Content(
            ContentOp::SetPages { pages } | ContentOp::SetPageCount { minted: pages, .. },
        ) => pages.contains(&page),
        _ => false,
    })
}

/// the fields of a document's `.content`
fn document_fields(content: &Content) -> Option<&DocumentFields> {
    content.as_document().map(DocumentContent::fields)
}

struct TemplateFile;

impl Kind for TemplateFile {
    type Value = Template;
    const THREE_WAY: bool = true;

    // a definition is small, so its edits are replayed each time
    fn recall(_: Option<&Replayed>, _: &FileEdits, _: &str) -> Option<Template> {
        None
    }

    fn keep(_: &FileEdits, _: &str, _: &Template) -> Option<Replayed> {
        None
    }

    fn read(bytes: &[u8], hash: FileHash) -> Result<Template, CopyError> {
        read_template(bytes, hash)
    }

    fn write(value: &Template) -> Vec<u8> {
        value.to_bytes()
    }

    fn replay(anchor: &[u8], hash: FileHash, _: &str, ops: &Ops) -> Result<Template, CopyError> {
        replay_template(anchor, hash, ops)
    }

    fn merge(
        base: Option<&Template>,
        ours: (&Template, u64),
        theirs: (&Template, u64),
        _: (&Ops, &str),
    ) -> Result<(Template, Vec<String>), ConflictReason> {
        Template::merge_three(base, ours, theirs)
            .map_err(|_| ConflictReason::Content(ContentConflict::Unreadable))
    }
}

/// whether `file` is a document's body
const fn is_body(file: &ItemFile) -> bool {
    matches!(file.name, FileName::Role(FileRole::Body(_)))
}

/// the progress of several downloads reported as one
struct Together<F> {
    /// the bytes that arrived of each file
    received: Vec<u64>,
    /// the sum of `received`
    arrived: u64,
    size: u64,
    on_progress: F,
}

impl<F: FnMut(DownloadProgress)> Together<F> {
    /// the progress of `files`, none of which has begun
    fn over(files: &[&ItemFile], on_progress: F) -> Self {
        Self {
            received: vec![0; files.len()],
            arrived: 0,
            size: total(files.iter().map(|file| file.size)),
            on_progress,
        }
    }

    /// report that `received` bytes of the file at `place` have arrived
    fn arrived(&mut self, place: usize, received: u64) {
        if let Some(held) = self.received.get_mut(place) {
            self.arrived = self.arrived.saturating_sub(*held).saturating_add(received);
            *held = received;
        }
        self.report();
    }

    fn report(&mut self) {
        (self.on_progress)(DownloadProgress {
            received: self.arrived,
            size: self.size,
        });
    }
}

/// the sum of `sizes`
fn total(sizes: impl Iterator<Item = u64>) -> u64 {
    sizes.fold(0, u64::saturating_add)
}

/// what an edit found when it started
pub(crate) struct Found {
    pub(crate) edits: Option<FileEdits>,
    /// the hash of the account's copy
    pub(crate) theirs: Option<FileHash>,
    /// the account's copy of a `.content`, which `theirs` is the hash of
    content: Option<HashedContent>,
    /// the document's `lastModified`
    theirs_at: u64,
}

impl Found {
    /// whether the file's edits and the account's copy are still as found
    pub(crate) fn still(&self, ledger: &Ledger, id: &ItemId, file: EditableFile) -> bool {
        // the base's copy, or one a running fetch has found
        let item = ledger.base.get(*id).or_else(|| ledger.derived.get(*id));
        // the same value has the same hash, which saves writing and hashing it under the lock
        let unchanged = match (&self.content, item.and_then(|item| item.content.as_ref())) {
            (Some(found), Some(held)) if found.same(held) => true,
            _ => item.and_then(|item| copy_hash(file, item)) == self.theirs,
        };
        same_edits(ledger.documents.get(&(*id, file)), self.edits.as_ref()) && unchanged
    }
}

/// the edits a file is shown with, to anchor before another edit
pub(crate) struct Anchor {
    pub(crate) edits: FileEdits,
    /// the fields that merging them with the account's copy found both sides changed, which
    /// no later merge finds
    clashes: Vec<String>,
}

impl Anchor {
    /// `edits` that took in no copy they clash with
    const fn new(edits: FileEdits) -> Self {
        Self {
            edits,
            clashes: Vec::new(),
        }
    }

    /// make these the edits of `file` in `ledger`, with the fields that clashed to report
    pub(crate) fn anchor(mut self, ledger: &mut Ledger, id: ItemId, file: EditableFile) {
        ledger.anchor(Pending {
            id,
            file,
            edits: self.edits,
        });
        if file == EditableFile::Template {
            // the item's name decides the definition's, and a lost rename is reported as such
            self.clashes.retain(|field| field != "name");
        }
        if !self.clashes.is_empty() {
            ledger.overwrote(OverwrittenFields {
                id,
                fields: crate::files::Overwritten::new(self.clashes),
            });
        }
    }
}

/// what a sync sends for the document files with edits, and the outcome of each
#[derive(Default)]
pub(crate) struct Settled {
    pub(crate) mutations: Vec<Mutation>,
    pub(crate) outcomes: Vec<FileOutcome>,
    pub(crate) merged: Vec<DocumentFile>,
    pub(crate) overwritten: Vec<OverwrittenFields>,
    /// what the account will hold for each file
    pub(crate) landed: Vec<(ItemId, Landed)>,
}

pub(crate) enum Landed {
    /// a page, the hash of its `.rm` file and the file's size
    Page(PageId, FileHash, u64),
    Content(HashedContent),
    /// a template's definition, the hash of its `.template` and the file's size
    Template(FileHash, u64),
}

impl Settled {
    /// keep each `.content` of `units` that lists a new page kept as a conflict
    fn keep_lists_of_lost_pages(&mut self, units: &[Unit]) {
        for unit in units {
            if let Unit::Pages { id, pages } = unit
                && let Some(reason) = self.lost_page(*id, pages)
            {
                self.keep_content(*id, &reason);
            }
        }
    }

    /// the pages of `files` that the `.content` the account is to hold does not list, where
    /// `held` gives the item of a document whose `.content` this sync does not send
    // no device shows ink on such a page, so none is sent
    fn left_out<'held>(
        &self,
        files: &[Pending],
        held: impl Fn(ItemId) -> Option<&'held Item>,
    ) -> Vec<(ItemId, PageId)> {
        let mut lists: HashMap<ItemId, HashSet<PageId>> = HashMap::new();
        files
            .iter()
            .filter_map(|pending| Some((pending.id, pending.file.page()?)))
            .filter(|(id, page)| {
                let pages = lists.entry(*id).or_insert_with(|| {
                    let sent = self.landed.iter().find_map(|(other, landed)| match landed {
                        Landed::Content(content) if other == id => Some(content),
                        _ => None,
                    });
                    let content = sent.or_else(|| held(*id)?.content.as_ref());
                    listed(content.map(|content| &**content))
                });
                !pages.contains(page)
            })
            .collect()
    }

    /// why `file` of item `id` is kept as a conflict, if it is
    fn kept(&self, id: ItemId, file: EditableFile) -> Option<&ConflictReason> {
        self.outcomes
            .iter()
            .find_map(|outcome| match &outcome.result {
                FileResult::Kept(reason) if outcome.id == id && outcome.file == file => {
                    Some(reason)
                }
                FileResult::Kept(_) | FileResult::Landed | FileResult::Dropped => None,
            })
    }

    /// why the first of `pages` that is kept as a conflict is, though the `.content` this sync
    /// sends for document `id` lists it
    fn lost_page(&self, id: ItemId, pages: &[PageId]) -> Option<ConflictReason> {
        let sent = self
            .landed
            .iter()
            .find_map(|(other, landed)| match landed {
                Landed::Content(content) if *other == id => content.as_document(),
                _ => None,
            })?;
        sent.page_order()
            .filter(|page| pages.contains(page))
            .find_map(|page| self.kept(id, EditableFile::Page(page)))
            .cloned()
    }

    /// keep the `.content` edits of document `id` as a conflict for `reason`
    fn keep_content(&mut self, id: ItemId, reason: &ConflictReason) {
        let content = FileName::Role(FileRole::Content);
        self.landed
            .retain(|(other, landed)| *other != id || !matches!(landed, Landed::Content(_)));
        self.merged
            .retain(|merged| merged.id != id || merged.file != EditableFile::Content);
        self.overwritten.retain(|fields| fields.id != id);
        self.mutations.retain(|mutation| {
            mutation.id != id
                || !matches!(&mutation.edit, Edit::PutFile { name, .. } if *name == content)
        });
        for outcome in &mut self.outcomes {
            if outcome.id == id && outcome.file == EditableFile::Content {
                outcome.result = FileResult::Kept(reason.clone());
                outcome.sent = None;
            }
        }
    }

    /// each template `mutations` make whose definition this sync does not send, with the reason
    pub(crate) fn unmade(&self, mutations: &[Mutation]) -> Vec<(ItemId, ConflictReason)> {
        mutations
            .iter()
            .filter(|mutation| matches!(mutation.edit, Edit::CreateTemplate { .. }))
            .map(|mutation| mutation.id)
            .filter(|id| {
                !self
                    .landed
                    .iter()
                    .any(|(other, landed)| other == id && matches!(landed, Landed::Template(..)))
            })
            .map(|id| {
                let reason = self.kept(id, EditableFile::Template);
                (id, reason.cloned().unwrap_or(ConflictReason::Purged))
            })
            .collect()
    }

    /// send none of the pages of `unlisted`, each given with whether it was deleted here: one
    /// that was is dropped, and any other is kept as the document not listing it
    fn hold_back(&mut self, unlisted: &HashMap<(ItemId, PageId), bool>) {
        if unlisted.is_empty() {
            return;
        }
        let held_back = |id: ItemId, page: PageId| unlisted.contains_key(&(id, page));
        self.landed.retain(
            |(id, landed)| !matches!(landed, Landed::Page(page, ..) if held_back(*id, *page)),
        );
        self.merged.retain(
            |merged| !matches!(merged.file, EditableFile::Page(page) if held_back(merged.id, page)),
        );
        self.mutations.retain(|mutation| {
            !matches!(
                &mutation.edit,
                Edit::PutFile { name: FileName::Page(page), .. } if held_back(mutation.id, *page)
            )
        });
        for outcome in &mut self.outcomes {
            let EditableFile::Page(page) = outcome.file else {
                continue;
            };
            if let Some(deleted) = unlisted.get(&(outcome.id, page)) {
                if *deleted {
                    outcome.result = FileResult::Dropped;
                } else if matches!(outcome.result, FileResult::Landed) {
                    outcome.result = FileResult::Kept(ConflictReason::PageDeleted);
                }
            }
        }
    }

    /// update `tree` to what the account holds once the files have landed
    pub(crate) fn land(&self, tree: &mut Tree) {
        for (id, landed) in &self.landed {
            tree.update(id, |item| match landed {
                Landed::Page(page, hash, size) => item.set_page(*id, *page, *hash, *size),
                Landed::Content(content) => item.content = Some(content.clone()),
                Landed::Template(hash, size) => {
                    item.set_file(&ItemFile::new(*id, FileRole::Template.into(), *hash, *size));
                }
            });
        }
    }
}

/// why the library's own copy of a file could not be had
#[derive(Debug)]
pub(crate) enum CopyFailure<T> {
    /// the store failed
    Store(T),
    /// the copy could not be read
    Copy(CopyError),
}

/// the result of a read of the library's own copy of a file through the platform `P`
pub(crate) type CopyResult<T, P> = Result<T, CopyFailure<<P as Platform>::Error>>;

impl<T> From<StoreFailure<T>> for CopyFailure<T> {
    fn from(StoreFailure(error): StoreFailure<T>) -> Self {
        Self::Store(error)
    }
}

impl<T> From<CopyError> for CopyFailure<T> {
    fn from(error: CopyError) -> Self {
        Self::Copy(error)
    }
}

/// read and edit a document's pages and its `.content`
impl<P: Platform> Library<P> {
    pub(crate) async fn blob(&self, hash: FileHash) -> CopyResult<Bytes, P> {
        self.stored(hash)
            .await?
            .ok_or(CopyFailure::Copy(CopyError::Unavailable(hash)))
    }

    /// fetch the account's copy of a file into the store and return it
    pub(crate) async fn account_copy(
        &self,
        id: &ItemId,
        file: EditableFile,
        item: &Item,
    ) -> FetchResult<Option<(FileHash, Bytes)>, P> {
        match file {
            EditableFile::Content => Ok(self.content_copy(item).await?),
            EditableFile::Page(_) | EditableFile::Template => {
                let Some(hash) = copy_hash(file, item) else {
                    return Ok(None);
                };
                let bytes = if let Some(bytes) = self.stored(hash).await? {
                    bytes
                } else {
                    let name = file.file_name();
                    let bytes = self.client.raw().file_blob(*id, &name, hash).await?;
                    self.keep(hash, bytes.clone()).await?;
                    bytes
                };
                Ok(Some((hash, bytes)))
            }
        }
    }

    /// the account's `.content` of `item`, which the library holds with the item, kept in the
    /// store
    async fn content_copy(&self, item: &Item) -> StoreResult<Option<(FileHash, Bytes)>, P> {
        let Some(content) = &item.content else {
            return Ok(None);
        };
        let hash = content.hash();
        let bytes = if let Some(bytes) = self.stored(hash).await? {
            bytes
        } else {
            let bytes = Bytes::from(content_bytes(content));
            self.keep_new(hash, bytes.clone()).await?;
            bytes
        };
        Ok(Some((hash, bytes)))
    }

    /// the value a file's edits make
    pub(crate) async fn ours<K: Kind>(
        &self,
        edits: &FileEdits,
        uuid: &str,
    ) -> CopyResult<K::Value, P> {
        // boxed to keep it out of the future
        let kept = K::recall(lock(&self.state).replayed.as_ref(), edits, uuid).map(Box::new);
        // a store that lost the anchor fails as a replay from it does
        if let Some(value) = kept
            && self.holds(edits.anchor).await?
        {
            return Ok(*value);
        }
        let bytes = self.blob(edits.anchor).await?;
        let value = K::replay(&bytes, edits.anchor, uuid, &edits.ops)?;
        if let Some(kept) = K::keep(edits, uuid, &value) {
            lock(&self.state).replayed = Some(kept);
        }
        Ok(value)
    }

    /// the base item for `id`, if it is a document
    pub(crate) fn document_item(&self, id: &ItemId) -> ReadResult<Item, P> {
        let state = lock(&self.state);
        let item = state
            .ledger
            .derived
            .get(*id)
            .ok_or(ReadFailure::NotHeld(*id))?;
        let is_document = !item.is_folder()
            && item
                .content
                .as_deref()
                .and_then(Content::as_document)
                .is_some();
        if is_document {
            Ok(state.ledger.base.get(*id).unwrap_or(item).clone())
        } else {
            Err(ReadFailure::WrongContent {
                id: *id,
                kind: item.kind(),
            })
        }
    }

    /// the base item for `id`, if it is a document, or a folder for its `.content`
    fn edited_item(&self, id: &ItemId, file: EditableFile) -> ReadResult<Item, P> {
        let folder = {
            let state = lock(&self.state);
            let ledger = &state.ledger;
            let item = ledger.derived.get(*id).ok_or(ReadFailure::NotHeld(*id))?;
            let is_folder = item.is_folder()
                && file == EditableFile::Content
                && item
                    .content
                    .as_deref()
                    .is_none_or(|content| content.as_folder().is_some());
            is_folder.then(|| ledger.base.get(*id).unwrap_or(item).clone())
        };
        match folder {
            Some(folder) => Ok(folder),
            None => self.document_item(id),
        }
    }

    /// the account's copy a file's edits last merged in, for a three-way merge
    async fn base_of<K: Kind>(&self, edits: &FileEdits) -> CopyResult<Option<K::Value>, P> {
        match edits.merged_with {
            Some(hash) if K::THREE_WAY => {
                let bytes = self.blob(hash).await?;
                Ok(Some(K::read(&bytes, hash)?))
            }
            _ => Ok(None),
        }
    }

    /// the value `ours` that `edits` make merged with the account's copy `theirs`, or why it
    /// does not merge
    ///
    /// Each stretch of edits between two points that may have been sent is merged on its own,
    /// against the local copy it started from.
    async fn merged_onto<K: Kind>(
        &self,
        edits: &FileEdits,
        ours: &K::Value,
        theirs: K::Value,
        theirs_at: u64,
    ) -> StoreResult<Result<Merging<K::Value>, ConflictReason>, P> {
        // boxed to keep it out of the future
        let merging = Box::pin(self.merge_stretches::<K>(edits, ours, theirs, theirs_at));
        match merging.await {
            Ok(merged) => Ok(merged),
            Err(CopyFailure::Copy(error)) => Ok(Err(ConflictReason::Unreadable(error))),
            Err(CopyFailure::Store(error)) => Err(StoreFailure(error)),
        }
    }

    /// [`merged_onto`](Self::merged_onto), failing if a local copy cannot be read
    async fn merge_stretches<K: Kind>(
        &self,
        edits: &FileEdits,
        ours: &K::Value,
        theirs: K::Value,
        theirs_at: u64,
    ) -> CopyResult<Result<Merging<K::Value>, ConflictReason>, P> {
        let uuid = self.stamps.uuid();
        let mut merging = Merging {
            value: theirs,
            points: Vec::new(),
            clashes: Vec::new(),
        };
        let mut base = self.base_of::<K>(edits).await?;
        let mut from = 0;
        for point in &edits.sent {
            let anchor = self.blob(point.anchor).await?;
            // only the last copy the edits are made to has had any
            let (ops, stretch) = if point.anchor == edits.anchor {
                (edits.between(0, point.ops), edits.between(from, point.ops))
            } else {
                (Ops::new(), Ops::new())
            };
            let copy = K::replay(&anchor, point.anchor, uuid, &ops)?;
            let merged = K::merge(
                base.as_ref(),
                (&copy, point.changed_at),
                (&merging.value, theirs_at),
                (&stretch, uuid),
            );
            if let Err(reason) = merging.take(merged) {
                return Ok(Err(reason));
            }
            merging
                .points
                .push((point.changed_at, Bytes::from(K::write(&merging.value))));
            base = Some(copy);
            from = point.ops;
        }
        let merged = K::merge(
            base.as_ref(),
            (ours, edits.changed_at),
            (&merging.value, theirs_at),
            (&edits.between(from, edits.ops.len()), uuid),
        );
        Ok(merging.take(merged).map(|()| merging))
    }

    /// a file as this device shows it, if any, and a new anchor if the account's copy changed
    pub(crate) async fn shown_file<K: Kind>(
        &self,
        found: &Found,
        theirs: Option<(FileHash, Bytes)>,
    ) -> CopyResult<(Option<Anchor>, Option<K::Value>), P> {
        let Some(edits) = &found.edits else {
            let Some((hash, bytes)) = theirs else {
                return Ok((None, None));
            };
            // the item lists the account's copy as a value already, which saves reading it
            let listed = found
                .content
                .as_ref()
                .filter(|content| content.hash() == hash)
                .and_then(K::listed);
            let value = match listed {
                Some(listed) => listed,
                None => K::read(&bytes, hash)?,
            };
            let edits = FileEdits {
                anchor: hash,
                merged_with: found.theirs,
                changed_at: 0,
                ops: Ops::new(),
                sent: Vec::new(),
                list: 0,
            };
            return Ok((Some(Anchor::new(edits)), Some(value)));
        };
        if let Some((hash, _)) = &theirs
            && Some(*hash) != edits.merged_with
        {
            // boxed to keep it out of the future
            let kept = K::recall_merged(lock(&self.state).merged_page.as_ref(), edits, *hash)
                .map(Box::new);
            if let Some(kept) = kept
                && self.holds(kept.0).await?
            {
                let (anchor, merged) = *kept;
                let anchor = Anchor::new(edits.merged(anchor, *hash));
                return Ok((Some(anchor), Some(merged)));
            }
        }
        let unmerged = async || Ok((None, Some(self.ours::<K>(edits, self.stamps.uuid()).await?)));
        let Some((hash, bytes)) = theirs.filter(|(hash, _)| Some(*hash) != edits.merged_with)
        else {
            return unmerged().await;
        };
        if edits.ops.is_empty()
            && let Some(merged) = self.merged_stored::<K>(edits, &bytes).await?
        {
            let Some((anchor, merged)) = merged else {
                return unmerged().await;
            };
            self.remember_merge::<K>(edits, hash, (anchor, &merged));
            let anchor = Anchor::new(edits.merged(anchor, hash));
            return Ok((Some(anchor), Some(merged)));
        }
        let ours = self.ours::<K>(edits, self.stamps.uuid()).await?;
        let theirs = K::read(&bytes, hash)?;
        // without the last merged copy they do not merge, and the sync reports it
        let Ok(Merging {
            value,
            points,
            clashes,
        }) = self
            .merged_onto::<K>(edits, &ours, theirs, found.theirs_at)
            .await?
        else {
            return Ok((None, Some(ours)));
        };
        let bytes = K::write(&value);
        let anchor = FileHash::of(&bytes);
        self.keep_new(anchor, Bytes::from(bytes)).await?;
        self.remember_merge::<K>(edits, hash, (anchor, &value));
        let mut merged = edits.merged(anchor, hash);
        for (changed_at, bytes) in points {
            let anchor = FileHash::of(&bytes);
            self.keep_new(anchor, bytes).await?;
            merged.sent_at(SentAt {
                anchor,
                ops: 0,
                changed_at,
            });
        }
        let anchor = Anchor {
            edits: merged,
            clashes,
        };
        Ok((Some(anchor), Some(value)))
    }

    /// keep the merge of `edits` with the account's copy `theirs` for the next read
    fn remember_merge<K: Kind>(
        &self,
        edits: &FileEdits,
        theirs: FileHash,
        merged: (FileHash, &K::Value),
    ) {
        if let Some(kept) = K::keep_merged(edits, theirs, merged) {
            lock(&self.state).merged_page = Some(kept);
        }
    }

    /// the anchor of `edits` merged with the account's copy `theirs`, kept in the store, and
    /// what it shows, if `K` merges its stored bytes; `None` inside for a merge that failed
    async fn merged_stored<K: Kind>(
        &self,
        edits: &FileEdits,
        theirs: &Bytes,
    ) -> CopyResult<Option<Option<(FileHash, K::Value)>>, P> {
        let anchor = self.blob(edits.anchor).await?;
        let Some(merged) = K::merge_stored(&anchor, theirs) else {
            return Ok(None);
        };
        let Some(value) = merged.ok().and_then(|merged| {
            let value = K::of_merged(&merged)?;
            Some((merged.to_bytes(), value))
        }) else {
            return Ok(Some(None));
        };
        let (bytes, value) = value;
        let hash = FileHash::of(&bytes);
        self.keep_new(hash, Bytes::from(bytes)).await?;
        Ok(Some(Some((hash, value))))
    }

    /// download the account's copy of a page into the store, if the library's page does not
    /// merge it in yet, for a caller about to take the edit gate
    pub(crate) async fn fetch_page(&self, id: &ItemId, page: PageId) -> FetchResult<(), P> {
        let file = EditableFile::Page(page);
        // the call that takes the gate reports why it does not edit a document
        let Ok(item) = self.document_item(id) else {
            return Ok(());
        };
        let edits = lock(&self.state)
            .ledger
            .documents
            .get(&(*id, file))
            .cloned();
        self.account_copy_unmerged(id, file, &item, edits.as_ref())
            .await?;
        Ok(())
    }

    /// the account's copy of a file, unless `edits` already merged it in
    pub(crate) async fn account_copy_unmerged(
        &self,
        id: &ItemId,
        file: EditableFile,
        item: &Item,
        edits: Option<&FileEdits>,
    ) -> FetchResult<Option<(FileHash, Bytes)>, P> {
        if merged_in(file, item, edits) {
            Ok(None)
        } else {
            self.account_copy(id, file, item).await
        }
    }

    /// the account's `.content` of `item`, unless `edits` already merged it in
    async fn content_copy_unmerged(
        &self,
        item: &Item,
        edits: Option<&FileEdits>,
    ) -> StoreResult<Option<(FileHash, Bytes)>, P> {
        if merged_in(EditableFile::Content, item, edits) {
            Ok(None)
        } else {
            self.content_copy(item).await
        }
    }

    /// the file's edits and the account's copy
    pub(crate) fn found(&self, id: &ItemId, file: EditableFile, item: &Item) -> Found {
        let state = lock(&self.state);
        let ledger = &state.ledger;
        Found {
            edits: ledger.documents.get(&(*id, file)).cloned(),
            theirs: copy_hash(file, item),
            content: match file {
                EditableFile::Content => item.content.clone(),
                EditableFile::Page(_) | EditableFile::Template => None,
            },
            theirs_at: item.name.stamp.millis,
        }
    }

    /// a document's or folder's `.content` with its unsent edits, or `None` if the account keeps
    /// none
    pub(crate) async fn content(&self, id: ItemId) -> ReadResult<Option<HashedContent>, P> {
        let item = self.edited_item(&id, EditableFile::Content)?;
        Ok(self.content_of(&id, &item).await?)
    }

    /// the `.content` of `item`, the item held as `id`, with its unsent edits
    pub(crate) async fn content_of(
        &self,
        id: &ItemId,
        item: &Item,
    ) -> CopyResult<Option<HashedContent>, P> {
        let file = EditableFile::Content;
        let edits = lock(&self.state)
            .ledger
            .documents
            .get(&(*id, file))
            .cloned();
        if edits.is_none()
            && let Some(listed) = item.content.as_ref().and_then(ContentFile::listed)
        {
            return Ok(Some(listed));
        }
        let theirs = self.content_copy_unmerged(item, edits.as_ref()).await?;
        let Some(edits) = edits else {
            return match theirs {
                Some((hash, bytes)) => Ok(Some(ContentFile::read(&bytes, hash)?)),
                None => Ok(None),
            };
        };
        let ours = self.ours::<ContentFile>(&edits, self.stamps.uuid()).await?;
        match theirs {
            Some((hash, bytes)) if Some(hash) != edits.merged_with => {
                let theirs = ContentFile::read(&bytes, hash)?;
                let merged = self
                    .merged_onto::<ContentFile>(&edits, &ours, theirs, item.name.stamp.millis)
                    .await?;
                // a file that does not merge shows as ours until a sync reports it
                Ok(Some(merged.map_or(ours, |merged| merged.value)))
            }
            _ => Ok(Some(ours)),
        }
    }

    /// the ids of a document's pages in order, with its unsent edits
    pub(crate) async fn page_order(&self, id: ItemId) -> ReadResult<Vec<PageId>, P> {
        let listed = {
            let state = lock(&self.state);
            let ledger = &state.ledger;
            let edited = ledger.documents.contains_key(&(id, EditableFile::Content));
            // a document purged here is still in the base, and `content` refuses it
            let held = ledger.derived.get(id).is_some();
            ledger
                .base
                .get(id)
                .or_else(|| ledger.derived.get(id))
                .filter(|_| held && !edited)
                .and_then(|item| item.content.as_deref())
                .and_then(Content::as_document)
                .map(|document| document.page_order().collect())
        };
        if let Some(order) = listed {
            return Ok(order);
        }
        let content = self.content(id).await?;
        Ok(content
            .as_deref()
            .and_then(Content::as_document)
            .map_or_default(|document| document.page_order().collect()))
    }

    /// one page of a document with its unsent edits, or `None` if nothing is drawn on it
    pub(crate) async fn page(&self, id: ItemId, page: PageId) -> PageResult<Option<Page>, P> {
        self.close_any_dropped().await?;
        let file = EditableFile::Page(page);
        let item = self.document_item(&id)?;
        let found = self.found(&id, file, &item);
        let theirs = self
            .account_copy_unmerged(&id, file, &item, found.edits.as_ref())
            .await?;
        match self.shown_file::<PageFile>(&found, theirs).await {
            Ok((_, Some(shown))) => Ok(Some(shown)),
            Ok((_, None)) => Ok(None),
            Err(CopyFailure::Copy(CopyError::NotEditable(_))) => {
                match self.account_copy(&id, file, &item).await? {
                    Some((hash, bytes)) => Page::read(&bytes)
                        .map(Some)
                        .map_err(|_| PageError::Copy(CopyError::Damaged(hash))),
                    None => Ok(None),
                }
            }
            Err(error) => Err(error.into()),
        }
    }

    /// a file the account lists for an item, without this device's unsent edits
    pub(crate) async fn file(
        &self,
        id: ItemId,
        file: &ItemFile,
    ) -> Result<Bytes, FileError<P::Error>> {
        if lock(&self.state).ledger.derived.get(id).is_none() {
            return Err(FileError::NotHeld(id));
        }
        if let Some(bytes) = self.stored(file.hash).await? {
            Ok(bytes)
        } else {
            let bytes = self.client.raw().blob(file).await?;
            self.keep_new(file.hash, bytes.clone()).await?;
            Ok(bytes)
        }
    }

    /// whether the store holds a file the account lists for an item
    pub(crate) async fn is_stored(
        &self,
        id: ItemId,
        file: &ItemFile,
    ) -> Result<bool, FileError<P::Error>> {
        if lock(&self.state).ledger.derived.get(id).is_none() {
            return Err(FileError::NotHeld(id));
        }
        Ok(self.holds(file.hash).await?)
    }

    /// fetch a file the account lists for an item into the store, unless it holds it, a body
    /// streamed into it
    pub(crate) async fn store_file(
        &self,
        id: ItemId,
        file: &ItemFile,
        mut on_progress: impl FnMut(DownloadProgress),
    ) -> Result<(), FileError<P::Error>> {
        if self.is_stored(id, file).await? {
            on_progress(DownloadProgress {
                received: file.size,
                size: file.size,
            });
            Ok(())
        } else {
            self.fetch_file(file, on_progress).await
        }
    }

    /// the files of `files`, those the account lists for the item `id`, that the store does
    /// not hold
    pub(crate) async fn unstored<'files>(
        &self,
        id: ItemId,
        files: &'files [ItemFile],
    ) -> Result<Vec<&'files ItemFile>, FileError<P::Error>> {
        if lock(&self.state).ledger.derived.get(id).is_none() {
            return Err(FileError::NotHeld(id));
        }
        let held = self.store_holds(files.iter().map(|file| file.hash)).await?;
        Ok(files
            .iter()
            .zip(held)
            .filter(|(_, held)| !held)
            .map(|(file, _)| file)
            .collect())
    }

    /// fetch each file of `files`, those the account lists for the item `id`, that the store
    /// does not hold into it, giving `on_progress` the bytes of all of them together
    pub(crate) async fn store_files(
        &self,
        id: ItemId,
        files: &[ItemFile],
        on_progress: impl FnMut(DownloadProgress),
    ) -> Result<(), FileError<P::Error>> {
        let mut unstored = self.unstored(id, files).await?;
        let mut seen = HashSet::new();
        unstored.retain(|file| seen.insert(file.hash));
        let together = Mutex::new(Together::over(&unstored, on_progress));
        let together = &together;
        lock(together).report();
        let fetches = |bodies: bool| -> Vec<_> {
            unstored
                .iter()
                .enumerate()
                .filter(|(_, file)| is_body(file) == bodies)
                .map(|(place, file)| {
                    self.fetch_file(file, move |progress: DownloadProgress| {
                        lock(together).arrived(place, progress.received);
                    })
                })
                .collect()
        };
        let bodies = futures_util::stream::iter(fetches(true)).buffer_unordered(BODY_CONCURRENCY);
        let others = futures_util::stream::iter(fetches(false)).buffer_unordered(PAGE_CONCURRENCY);
        futures_util::stream::select(bodies, others)
            .try_for_each(|()| std::future::ready(Ok(())))
            .await
    }

    /// fetch a file into the store, a body streamed into it
    async fn fetch_file(
        &self,
        file: &ItemFile,
        mut on_progress: impl FnMut(DownloadProgress),
    ) -> Result<(), FileError<P::Error>> {
        if is_body(file) {
            self.client
                .raw()
                .download_with_progress(file, on_progress)
                .await?;
        } else {
            let bytes = self.client.raw().blob(file).await?;
            self.keep_new(file.hash, bytes).await?;
            on_progress(DownloadProgress {
                received: file.size,
                size: file.size,
            });
        }
        Ok(())
    }

    /// make one edit to a document's or folder's `.content` and log it, unless the edit
    /// changes nothing, and return the tree that first shows it
    async fn edit_content(&self, id: &ItemId, op: ContentOp) -> ContentResult<Arc<Tree>, P> {
        self.edit_content_with(id, op, Vec::new()).await
    }

    /// [`edit_content`](Self::edit_content), storing the `.rm` bytes of each new page of
    /// `pages` and anchoring its file at them in the same step as the edit, so a save or a
    /// sync takes the pages and the edit that lists them together
    async fn edit_content_with(
        &self,
        id: &ItemId,
        op: ContentOp,
        pages: Vec<(PageId, Bytes)>,
    ) -> ContentResult<Arc<Tree>, P> {
        let file = EditableFile::Content;
        let _edits = self.edit_gate.lock().await;
        // stored under the gate, which a prune of the store takes too
        let mut anchors = Vec::with_capacity(pages.len());
        let mut blobs: BTreeMap<FileHash, Bytes> = BTreeMap::new();
        for (page, bytes) in pages {
            let anchor = FileHash::of(&bytes);
            blobs.insert(anchor, bytes);
            anchors.push((page, anchor));
        }
        // asked together, which makes one `has` and one `put` of them
        let keeping: Vec<_> = blobs
            .into_iter()
            .map(|(hash, bytes)| self.keep_new(hash, bytes))
            .collect();
        try_join_all(keeping).await?;
        loop {
            let item = self.edited_item(id, file)?;
            let found = self.found(id, file, &item);
            let theirs = self
                .content_copy_unmerged(&item, found.edits.as_ref())
                .await?;
            let (anchored, value) = self.shown_file::<ContentFile>(&found, theirs).await?;
            let (anchored, mut value) = if let Some(value) = value {
                (anchored, value)
            } else {
                self.empty_content_anchor(id, &item).await?
            };
            // the kept copy shares the value, which the edit would copy rather than change
            lock(&self.state).replayed = None;
            let stamp = self.stamp();
            if op.of_document() && value.as_document().is_none() {
                return Err(ContentError::WrongContent {
                    id: *id,
                    kind: ItemKind::Document,
                });
            }
            if op.changes_nothing(&value) {
                return Ok(Arc::clone(&lock(&self.state).ledger.shown));
            }
            let content = value.make_mut();
            apply_content(content, self.stamps.uuid(), &op, stamp.millis)
                .map_err(|refused| refusal(refused, *id, || content_hash(content)))?;
            let op = FileOp::Content(op.clone());

            let mut state = lock(&self.state);
            let State {
                ledger, replayed, ..
            } = &mut *state;
            if !found.still(ledger, id, file) {
                continue;
            }
            for (page, anchor) in &anchors {
                ledger.anchor(Pending {
                    id: *id,
                    file: EditableFile::Page(*page),
                    edits: FileEdits {
                        anchor: *anchor,
                        merged_with: None,
                        changed_at: stamp.millis,
                        ops: Ops::new(),
                        sent: Vec::new(),
                        list: 0,
                    },
                });
            }
            // a merged anchor is read back from its bytes, which `value` was not; an anchor
            // that is the account's copy as found is what those bytes read as
            let replays = anchored.is_none() || found.edits.is_none();
            if let Some(anchored) = anchored {
                anchored.anchor(ledger, *id, file);
            }
            ledger.file_edit(*id, file, Logged { op, stamp });
            ledger.show_edited(*id, value.clone());
            let kept = ledger
                .documents
                .get(&(*id, file))
                .filter(|_| replays)
                .and_then(|edits| ContentFile::keep(edits, self.stamps.uuid(), &value));
            if kept.is_some() {
                *replayed = kept;
            }
            let tree = Arc::clone(&ledger.shown);
            drop(state);
            self.announce();
            return Ok(tree);
        }
    }

    /// the `.content` an edit of a folder the account holds none for starts from, kept in the
    /// store as the anchor of the edits
    async fn empty_content_anchor(
        &self,
        id: &ItemId,
        item: &Item,
    ) -> ContentResult<(Option<Anchor>, HashedContent), P> {
        // a folder without tags may have no `.content`
        if !item.is_folder() {
            return Err(ContentError::WrongContent {
                id: *id,
                kind: ItemKind::Document,
            });
        }
        let empty = HashedContent::new(Content::Folder(FolderContent::default()));
        let bytes = ContentFile::write(&empty);
        let anchor = FileHash::of(&bytes);
        self.keep_new(anchor, Bytes::from(bytes)).await?;
        // no `.content` is an empty one, so the empty anchor is its own base
        let edits = FileEdits {
            anchor,
            merged_with: Some(anchor),
            changed_at: 0,
            ops: Ops::new(),
            sent: Vec::new(),
            list: 0,
        };
        Ok((Some(Anchor::new(edits)), empty))
    }

    /// add a tag to a document or folder, and return the tree that first shows it
    pub(crate) async fn add_tag(&self, id: ItemId, name: &str) -> ContentResult<Arc<Tree>, P> {
        let name = name.to_owned();
        self.edit_content(&id, ContentOp::AddTag { name }).await
    }

    /// remove a tag from a document or folder, and return the tree that first shows it
    pub(crate) async fn remove_tag(&self, id: ItemId, name: &str) -> ContentResult<Arc<Tree>, P> {
        let name = name.to_owned();
        self.edit_content(&id, ContentOp::RemoveTag { name }).await
    }

    /// add a tag to a page of a document, and return the tree that first shows it
    pub(crate) async fn add_page_tag(
        &self,
        id: ItemId,
        page: PageId,
        name: &str,
    ) -> ContentResult<Arc<Tree>, P> {
        let name = name.to_owned();
        self.edit_content(&id, ContentOp::AddPageTag { page, name })
            .await
    }

    /// remove a tag from a page of a document, and return the tree that first shows it
    pub(crate) async fn remove_page_tag(
        &self,
        id: ItemId,
        page: PageId,
        name: &str,
    ) -> ContentResult<Arc<Tree>, P> {
        let name = name.to_owned();
        self.edit_content(&id, ContentOp::RemovePageTag { page, name })
            .await
    }

    /// add a page to a document, and return its id with the tree that first shows it
    pub(crate) async fn add_page_shown(
        &self,
        id: ItemId,
        at: PageSlot,
    ) -> ContentResult<(PageId, Arc<Tree>), P> {
        let page = PageId::mint();
        let tree = self
            .edit_content(&id, ContentOp::AddPage { page, at })
            .await?;
        Ok((page, tree))
    }

    /// add `copies` to a document, the first at `at` and each other right after the one
    /// before it, each with the `.rm` bytes beside it, and return the tree that first shows
    /// them
    pub(crate) async fn copy_pages(
        &self,
        id: ItemId,
        copies: Vec<(PageCopy, Option<Bytes>)>,
        at: PageSlot,
    ) -> CopyPagesResult<Arc<Tree>, P> {
        let mut inks = Vec::with_capacity(copies.len());
        let mut pages = Vec::with_capacity(copies.len());
        for (copy, ink) in copies {
            inks.extend(ink.map(|bytes| (copy.page, bytes)));
            pages.push(copy);
        }
        let op = ContentOp::CopyPages { pages, at };
        self.edit_content_with(&id, op, inks)
            .await
            .map_err(|error| CopyPagesError::of_content(id, error))
    }

    /// check that a document whose `.content` is `document` takes `copies`, the first at `at`
    pub(crate) fn check_copies(
        &self,
        document: &DocumentFields,
        copies: &[PageCopy],
        at: PageSlot,
    ) -> Result<(), DocumentEditError> {
        if copies.is_empty() {
            Ok(())
        } else {
            let mut document = document.clone();
            copy_document_pages(&mut document, self.stamps.uuid(), copies, at).map(|_stamped| ())
        }
    }

    /// delete a page from a document, and return the tree that first shows it
    pub(crate) async fn delete_page(
        &self,
        id: ItemId,
        page: PageId,
    ) -> ContentResult<Arc<Tree>, P> {
        self.edit_content(&id, ContentOp::DeletePage { page }).await
    }

    /// move a page within a document, and return the tree that first shows it
    pub(crate) async fn move_page(
        &self,
        id: ItemId,
        page: PageId,
        at: PageSlot,
    ) -> ContentResult<Arc<Tree>, P> {
        self.edit_content(&id, ContentOp::MovePage { page, at })
            .await
    }

    /// set the page ids of a document without `cPages`, and return the tree that first shows
    /// it
    pub(crate) async fn set_pages(
        &self,
        id: ItemId,
        pages: &[PageId],
    ) -> ContentResult<Arc<Tree>, P> {
        let pages = pages.to_vec();
        self.edit_content(&id, ContentOp::SetPages { pages }).await
    }

    /// set the page ids of an EPUB without `cPages` or a PDF to a count, and return the tree
    /// that first shows it
    pub(crate) async fn set_page_count(
        &self,
        id: ItemId,
        count: u32,
    ) -> ContentResult<Arc<Tree>, P> {
        let pdf = FileName::Role(FileRole::Body(BodyKind::Pdf));
        if self
            .document_item(&id)?
            .files
            .iter()
            .any(|file| file.name == pdf)
        {
            Err(ContentError::Edit(ContentEditError::HasPdf))
        } else {
            let minted = std::iter::repeat_with(PageId::mint)
                .take(usize::try_from(count).unwrap_or(usize::MAX))
                .collect();
            self.edit_content(&id, ContentOp::SetPageCount { count, minted })
                .await
        }
    }

    /// set one field of a document's `.content`, and return the tree that first shows it
    pub(crate) async fn set_content_field(
        &self,
        id: ItemId,
        field: &ContentField<'_>,
    ) -> ContentResult<Arc<Tree>, P> {
        self.edit_content(&id, ContentOp::SetField(field.into()))
            .await
    }
}

/// read, edit and create templates
impl<P: Platform> Library<P> {
    /// the base item for `id`, if it is a template
    fn template_item(&self, id: &ItemId) -> DefinitionResult<Item, P> {
        let state = lock(&self.state);
        let item = state
            .ledger
            .derived
            .get(*id)
            .filter(|item| item.template)
            .ok_or(DefinitionError::NotHeld(*id))?;
        Ok(state.ledger.base.get(*id).unwrap_or(item).clone())
    }

    /// a template's definition with its unsent edits, its later edits timed by the client's
    /// clock
    pub(crate) async fn definition(&self, id: ItemId) -> DefinitionResult<Template, P> {
        let file = EditableFile::Template;
        let item = self.template_item(&id)?;
        let found = self.found(&id, file, &item);
        let theirs = self
            .account_copy_unmerged(&id, file, &item, found.edits.as_ref())
            .await?;
        match self.shown_file::<TemplateFile>(&found, theirs).await? {
            (_, Some(mut definition)) => {
                if let Some(name) = self.shown_name(&id) {
                    definition.named_as_read(&name);
                }
                Ok(definition)
            }
            (_, None) => Err(no_definition(id)),
        }
    }

    /// the drawing of `template` laid out on a page of `size`
    ///
    /// A paper of the tablet's is drawn as rmapi's version of it, and a template item of the
    /// account as its [`definition`](super::Template::definition) with the edits not yet
    /// sent.
    ///
    /// # Errors
    /// As for [`definition`](super::Template::definition), [`DrawingError::OnTablet`] for a
    /// template [`OnTablet`](PageTemplate::OnTablet), and [`DrawingError::Layout`] if the
    /// definition cannot be laid out.
    #[cfg(feature = "template")]
    pub async fn template_drawing(
        &self,
        template: &PageTemplate,
        size: PageSize,
    ) -> Result<Drawing, DrawingError<P::Error>> {
        let definition = match template {
            PageTemplate::BuiltIn(paper) => paper.template(),
            PageTemplate::Account { id, .. } => self
                .definition(*id)
                .await
                .map_err(DrawingError::of_definition)?,
            PageTemplate::OnTablet { .. } => return Err(DrawingError::OnTablet),
        };
        definition.layout(size).map_err(DrawingError::Layout)
    }

    /// the name the item shows, which a template's definition is named by
    fn shown_name(&self, id: &ItemId) -> Option<String> {
        let state = lock(&self.state);
        state
            .ledger
            .derived
            .get(*id)
            .map(|item| item.name.value.clone())
    }

    /// queue the edits made to `definition` that win over the library's definition as edits
    /// of the template `id`, take `definition` as the library now has it, and return the tree
    /// that first shows it
    ///
    /// A field changed since `definition` was read keeps the later change, as a sync's merge
    /// does: the library's is dated by its queued edit or by the item's time on the account.
    /// The fields both changed to different values go to the next sync's report as
    /// overwritten. A name edit renames the item.
    pub(crate) async fn put_definition(
        &self,
        id: ItemId,
        definition: &mut Template,
    ) -> DefinitionResult<Arc<Tree>, P> {
        let file = EditableFile::Template;
        let _edits = self.edit_gate.lock().await;
        loop {
            let item = self.template_item(&id)?;
            if !definition.has_edits() {
                return Ok(Arc::clone(&lock(&self.state).ledger.shown));
            }
            let found = self.found(&id, file, &item);
            let theirs = self
                .account_copy_unmerged(&id, file, &item, found.edits.as_ref())
                .await?;
            let (anchored, shown) = self.shown_file::<TemplateFile>(&found, theirs).await?;
            let Some(mut current) = shown else {
                return Err(no_definition(id));
            };
            let mut state = lock(&self.state);
            if !found.still(&state.ledger, &id, file) {
                continue;
            }
            let Some(name) = state.ledger.derived.get(id).map(|item| item.name.clone()) else {
                return Err(DefinitionError::NotHeld(id));
            };
            current.named_as_read(&name.value);
            let merged = anchored.as_ref().map(|anchored| &anchored.edits);
            let edits = merged.or(found.edits.as_ref());
            let (floor, dates) = definition_dates(found.theirs_at, edits, &name);
            let mut current = current.dated(floor, dates);
            let now = crate::now_millis();
            // a clock ahead of the library's would date every later edit after it
            let (kept, overwritten) = definition.still_applying(&current, now);
            let ledger = &mut state.ledger;
            // with nothing to queue, the account's copy needs no anchor
            if let Some(anchored) = anchored.filter(|_| !kept.is_empty()) {
                anchored.anchor(ledger, id, file);
            }
            for (at, change) in kept {
                current.apply_change(&change);
                let stamp = self.stamp_at(at);
                match change {
                    // the item's name is the definition's, and its `.template` follows it
                    TemplateChange::Name(name) => {
                        ledger.edit(ItemEdit::SetName { id, name, stamp });
                    }
                    change => {
                        let op = FileOp::Template(change);
                        ledger.file_edit(id, file, Logged { op, stamp });
                    }
                }
            }
            let tree = Arc::clone(&ledger.shown);
            if !overwritten.is_empty() {
                state.ledger.overwrote(OverwrittenFields {
                    id,
                    fields: crate::files::Overwritten::new(overwritten),
                });
            }
            drop(state);
            definition.put_as(&current, now);
            self.announce();
            return Ok(tree);
        }
    }

    /// create a template of `definition` in `parent`, named as the definition names itself,
    /// and return its id with the tree that first shows it
    pub(crate) async fn create_template_in(
        &self,
        definition: &Template,
        parent: Parent,
    ) -> Result<(ItemId, Arc<Tree>), P::Error> {
        let bytes = Bytes::from(definition.to_bytes());
        let size = bytes.len() as u64;
        let anchor = FileHash::of(&bytes);
        // held from the store to the queue, so `prune_store` does not delete it between
        let _edits = self.edit_gate.lock().await;
        self.keep_new(anchor, bytes)
            .await
            .map_err(|StoreFailure(error)| error)?;
        let id = ItemId::mint();
        let tree = {
            let mut state = lock(&self.state);
            let stamp = self.stamp();
            state.ledger.edit(ItemEdit::Create {
                id,
                name: definition.name().to_owned(),
                parent,
                document_kind: None,
                template: true,
                starred: false,
                size_bytes: size,
                stamp,
                last_opened_page: None,
                opened_stamp: stamp,
            });
            state.ledger.anchor(Pending {
                id,
                file: EditableFile::Template,
                edits: FileEdits {
                    anchor,
                    merged_with: None,
                    changed_at: stamp.millis,
                    ops: Ops::new(),
                    sent: Vec::new(),
                    list: 0,
                },
            });
            Arc::clone(&state.ledger.shown)
        };
        self.announce();
        Ok((id, tree))
    }
}

/// when a template's definition last changed here, given the item's time on the account
/// `theirs_at`: each field at its queued edit, the name at the item's name, and every field
/// no earlier than `theirs_at`, or than the last edit if the edits were merged into the copy
/// they apply to
fn definition_dates(
    theirs_at: u64,
    edits: Option<&FileEdits>,
    name: &Stamped<String>,
) -> (u64, Vec<(u64, TemplateChange)>) {
    let mut dates = vec![(name.stamp.millis, TemplateChange::Name(name.value.clone()))];
    let Some(edits) = edits else {
        return (theirs_at, dates);
    };
    for logged in &edits.ops {
        if let FileOp::Template(change) = &logged.op {
            dates.push((logged.stamp.millis, change.clone()));
        }
    }
    let folded = edits.merged_with != Some(edits.anchor);
    let floor = if folded {
        theirs_at.max(edits.changed_at)
    } else {
        theirs_at
    };
    (floor, dates)
}

/// a `.template`'s bytes with the definition named `name`, or `None` if it is already or
/// does not read
fn template_named(bytes: &[u8], hash: FileHash, name: &str) -> Option<Bytes> {
    let mut definition = read_template(bytes, hash).ok()?;
    (definition.name() != name).then(|| {
        definition.named_as_read(name);
        Bytes::from(definition.to_bytes())
    })
}

/// the error of a template the account lists no `.template` for
const fn no_definition<T>(id: ItemId) -> DefinitionError<T> {
    DefinitionError::NoDefinition(id)
}

/// read and discard the document files whose local edits were not sent
impl<P: Platform> Library<P> {
    pub(crate) fn kept_conflicts(&self) -> Vec<FileConflict> {
        let state = lock(&self.state);
        state.ledger.kept.iter().map(Kept::conflict).collect()
    }

    /// the bytes of the file a conflict's local edits make
    pub(crate) async fn conflict_bytes(
        &self,
        conflict: &FileConflict,
    ) -> Result<Bytes, ConflictError<P::Error>> {
        let edits = {
            let state = lock(&self.state);
            let kept = state.ledger.kept_as(conflict);
            kept.and_then(|at| state.ledger.kept.get(at))
                .map(|kept| kept.edits.clone())
                .ok_or(ConflictError::Discarded)?
        };
        let uuid = self.stamps.uuid();
        let bytes = match &conflict.file {
            EditableFile::Content => {
                ContentFile::write(&self.ours::<ContentFile>(&edits, uuid).await?)
            }
            EditableFile::Page(_) => PageFile::write(&self.ours::<PageFile>(&edits, uuid).await?),
            EditableFile::Template => {
                TemplateFile::write(&self.ours::<TemplateFile>(&edits, uuid).await?)
            }
        };
        Ok(Bytes::from(bytes))
    }

    /// discard a conflict's local copy and return whether it was still kept
    pub(crate) fn discard_conflict(&self, conflict: &FileConflict) -> bool {
        let found = lock(&self.state).ledger.discard(conflict);
        self.announce();
        found
    }
}

/// a document file whose local edits were not sent, kept until [`discard`](Conflict::discard)
///
/// [`Handles::conflicts`](super::Handles::conflicts) hands them out.
#[derive(Debug, Clone)]
pub struct Conflict<R> {
    library: R,
    kept: FileConflict,
}

impl<R: LibraryRef + Clone> Conflict<R> {
    /// the conflicts `library` keeps
    pub(crate) fn list(library: R) -> impl ExactSizeIterator<Item = Self> {
        let kept = library.library().kept_conflicts();
        kept.into_iter().map(move |kept| Self {
            library: library.clone(),
            kept,
        })
    }
}

impl<R: LibraryRef> Conflict<R> {
    /// the file and why its edits were not sent
    #[must_use]
    pub const fn file(&self) -> &FileConflict {
        &self.kept
    }

    /// the bytes of the file the local edits make
    ///
    /// # Errors
    /// [`ConflictError::Discarded`] if the conflict was discarded, [`ConflictError::Copy`] if the
    /// local copy cannot be read, and [`ConflictError::Store`] if the store fails.
    pub async fn bytes(&self) -> Result<Bytes, ConflictError<<R::Platform as Platform>::Error>> {
        self.library.library().conflict_bytes(&self.kept).await
    }

    /// discard the local copy and return whether it was still kept
    pub fn discard(self) -> bool {
        self.library.library().discard_conflict(&self.kept)
    }
}

impl<P: Platform> Library<P> {
    /// what the account needs to hold each edited file as this device shows it
    pub(crate) async fn settle_files(
        &self,
        staged: &Staged,
        account: &Tree,
        mutations: &[Mutation],
    ) -> SyncResult<Settled, P> {
        let projected = &*staged.snapshot;
        let mut settled = Settled::default();
        for pending in &staged.files {
            // a document this device purges takes its unsent edits with it, an unsent document
            // goes with its create, and one being put back with its restore
            let Some(shown) = projected.get(pending.id) else {
                continue;
            };
            let item = account.get(pending.id).unwrap_or(shown);
            let restoring = item.hash.is_some() && account.get(pending.id).is_none();
            match &pending.file {
                EditableFile::Content => {
                    self.settle_file::<ContentFile>(pending, item, restoring, None, &mut settled)
                        .await?;
                }
                EditableFile::Page(_) => {
                    self.settle_file::<PageFile>(pending, item, restoring, None, &mut settled)
                        .await?;
                }
                EditableFile::Template => {
                    let named = Some(shown.name());
                    self.settle_file::<TemplateFile>(pending, item, restoring, named, &mut settled)
                        .await?;
                }
            }
        }
        settled.keep_lists_of_lost_pages(&staged.units);
        let held = |id: ItemId| account.get(id).or_else(|| projected.get(id));
        let left_out = settled.left_out(&staged.files, held);
        settled.hold_back(&self.deleted_here(left_out, &staged.files).await?);
        self.rename_templates(account, projected, mutations, &mut settled)
            .await?;
        Ok(settled)
    }

    /// `pages` with whether the `.content` edits of `files` took each out of its document
    async fn deleted_here(
        &self,
        pages: Vec<(ItemId, PageId)>,
        files: &[Pending],
    ) -> SyncResult<HashMap<(ItemId, PageId), bool>, P> {
        let mut found: HashMap<(ItemId, PageId), bool> = HashMap::with_capacity(pages.len());
        for (id, page) in pages {
            let mut contents = files
                .iter()
                .filter(|pending| pending.id == id && pending.file == EditableFile::Content);
            let deleted = match contents.next() {
                Some(Pending { edits, .. }) => match self.takes_out(edits, page).await {
                    Ok(deleted) => deleted,
                    // edits that do not replay deleted nothing
                    Err(CopyFailure::Copy(_)) => false,
                    Err(CopyFailure::Store(error)) => return Err(SyncError::Store(error)),
                },
                None => false,
            };
            found.insert((id, page), deleted);
        }
        Ok(found)
    }

    /// whether the `.content` edits `edits` leave out `page`, which they or a copy they were
    /// made to listed
    async fn takes_out(&self, edits: &FileEdits, page: PageId) -> CopyResult<bool, P> {
        let lists = |content: &HashedContent| {
            let mut pages = content
                .as_document()
                .into_iter()
                .flat_map(DocumentContent::page_order);
            pages.any(|listed| listed == page)
        };
        if lists(&self.ours::<ContentFile>(edits, self.stamps.uuid()).await?) {
            return Ok(false);
        }
        if adds(&edits.ops, page) {
            return Ok(true);
        }
        let anchor = self.blob(edits.anchor).await?;
        if lists(&ContentFile::read(&anchor, edits.anchor)?) {
            return Ok(true);
        }
        let base = self.base_of::<ContentFile>(edits).await?;
        Ok(base.as_ref().is_some_and(lists))
    }

    /// write the `.template` of each template a sync renames whose definition this sync does
    /// not send, named as the item
    async fn rename_templates(
        &self,
        account: &Tree,
        projected: &Tree,
        mutations: &[Mutation],
        settled: &mut Settled,
    ) -> SyncResult<(), P> {
        for mutation in mutations {
            let (id, Edit::Rename(name)) = (mutation.id, &mutation.edit) else {
                continue;
            };
            // a definition whose edits are held back leaves the account's copy to be renamed
            let sent = settled.outcomes.iter().any(|outcome| {
                outcome.id == id
                    && outcome.file == EditableFile::Template
                    && matches!(outcome.result, FileResult::Landed)
            });
            let template = projected.get(id).is_some_and(|item| item.template);
            let Some(item) = account.get(id).filter(|_| template && !sent) else {
                continue;
            };
            let Some((hash, bytes)) = self.account_copy(&id, EditableFile::Template, item).await?
            else {
                continue;
            };
            // one that does not read is left as it is
            let Some(renamed) = template_named(&bytes, hash, name) else {
                continue;
            };
            let hash = FileHash::of(&renamed);
            self.keep_new(hash, renamed.clone()).await?;
            settled
                .landed
                .push((id, Landed::Template(hash, renamed.len() as u64)));
            let put = Edit::PutFile {
                name: EditableFile::Template.file_name(),
                hash,
                bytes: renamed,
            };
            let mut put = Mutation::new(id, put);
            put.modified_millis = mutation.modified_millis;
            settled.mutations.push(put);
        }
        Ok(())
    }

    /// settle one file, a template's `.template` with the definition named `named`, as its item
    async fn settle_file<K: Kind>(
        &self,
        pending: &Pending,
        item: &Item,
        restoring: bool,
        named: Option<&str>,
        settled: &mut Settled,
    ) -> SyncResult<(), P> {
        let uuid = self.stamps.uuid();
        let Pending { id, file, edits } = pending;
        let outcome = |result| FileOutcome {
            id: *id,
            file: *file,
            list: edits.list,
            cut: edits.ops.len(),
            result,
            sent: None,
        };
        let theirs = match self
            .account_copy_unmerged(id, *file, item, Some(edits))
            .await
        {
            Ok(theirs) => theirs,
            // ours holds what the lost copy of a document being put back held
            Err(FetchFailure::Account(crate::Error::Status { status: 404, .. })) if restoring => {
                None
            }
            Err(error) => return Err(error.into()),
        };
        let Settling {
            mut bytes,
            mut hash,
            value,
            mut clashes,
            ours,
        } = match self.settled_bytes::<K>(edits, item, uuid, theirs).await? {
            Ok(settling) => settling,
            Err(reason) => {
                settled.outcomes.push(outcome(FileResult::Kept(reason)));
                return Ok(());
            }
        };
        if let Some(name) = named {
            // the item's name decides the definition's, and a lost rename is reported as such
            clashes.retain(|field| field != "name");
            if let Some(renamed) = template_named(&bytes, hash, name) {
                hash = FileHash::of(&renamed);
                bytes = renamed;
            }
        }
        let landed = match file {
            EditableFile::Content => {
                let content = match value.and_then(K::into_content) {
                    Some(content) => content,
                    None => match read_content(&bytes, hash) {
                        Ok(content) => content,
                        Err(error) => {
                            let kept = FileResult::Kept(ConflictReason::Unreadable(error));
                            settled.outcomes.push(outcome(kept));
                            return Ok(());
                        }
                    },
                };
                Landed::Content(HashedContent::with_hash(content, hash))
            }
            EditableFile::Page(page) => Landed::Page(*page, hash, bytes.len() as u64),
            EditableFile::Template => Landed::Template(hash, bytes.len() as u64),
        };
        if !clashes.is_empty() {
            settled.overwritten.push(OverwrittenFields {
                id: *id,
                fields: crate::files::Overwritten::new(clashes),
            });
        }
        let (ours, ours_bytes) = match ours {
            Some(ours) => ours,
            None => (hash, bytes.clone()),
        };
        // what edits made while this is sent continue from
        if K::THREE_WAY && ours != edits.anchor {
            self.keep_new(ours, ours_bytes).await?;
        }
        if copy_hash(*file, item) != Some(hash) {
            if hash != edits.anchor && (hash != ours || !K::THREE_WAY) {
                self.keep_new(hash, bytes.clone()).await?;
            }
            settled.merged.push(DocumentFile {
                id: *id,
                file: *file,
            });
            settled.mutations.push(
                Mutation::new(
                    *id,
                    Edit::PutFile {
                        name: file.file_name(),
                        hash,
                        bytes,
                    },
                )
                .at(edits.changed_at),
            );
        }
        settled.landed.push((*id, landed));
        settled.outcomes.push(FileOutcome {
            sent: K::THREE_WAY.then_some(SentCopies { ours, landed: hash }),
            ..outcome(FileResult::Landed)
        });
        Ok(())
    }

    /// the bytes the account is to hold for a file's edits, merged with `theirs` if it is the
    /// account's copy they have not merged in
    async fn settled_bytes<K: Kind>(
        &self,
        edits: &FileEdits,
        item: &Item,
        uuid: &str,
        theirs: Option<(FileHash, Bytes)>,
    ) -> SyncResult<Result<Settling<K::Value>, ConflictReason>, P> {
        let theirs = theirs.filter(|(hash, _)| Some(*hash) != edits.merged_with);
        if edits.ops.is_empty() {
            // the anchor was written by this crate, so its bytes and hash are the file's
            let anchor = match self.blob(edits.anchor).await {
                Ok(anchor) => anchor,
                Err(CopyFailure::Copy(error)) => {
                    return Ok(Err(ConflictReason::Unreadable(error)));
                }
                Err(CopyFailure::Store(error)) => return Err(SyncError::Store(error)),
            };
            let unmerged = |bytes: Bytes| Settling {
                bytes,
                hash: edits.anchor,
                value: None,
                clashes: Vec::new(),
                ours: None,
            };
            match &theirs {
                None => return Ok(Ok(unmerged(anchor))),
                Some((_, bytes)) if *bytes == anchor => return Ok(Ok(unmerged(anchor))),
                Some((_, bytes)) => {
                    if let Some(merged) = K::merge_stored(&anchor, bytes) {
                        return Ok(merged.map(|merged| {
                            let bytes = Bytes::from(merged.to_bytes());
                            Settling {
                                hash: FileHash::of(&bytes),
                                bytes,
                                value: None,
                                clashes: Vec::new(),
                                ours: None,
                            }
                        }));
                    }
                }
            }
        }
        let ours = match self.ours::<K>(edits, uuid).await {
            Ok(ours) => ours,
            Err(CopyFailure::Copy(error)) => {
                return Ok(Err(ConflictReason::Unreadable(error)));
            }
            Err(CopyFailure::Store(error)) => return Err(SyncError::Store(error)),
        };
        let (value, clashes, ours) = match theirs {
            Some((hash, bytes)) => {
                let Ok(theirs) = K::read(&bytes, hash) else {
                    return Ok(Err(ConflictReason::AccountUnreadable));
                };
                let merged = self
                    .merged_onto::<K>(edits, &ours, theirs, item.name.stamp.millis)
                    .await?;
                let Merging { value, clashes, .. } = match merged {
                    Ok(merged) => merged,
                    Err(reason) => return Ok(Err(reason)),
                };
                let ours = K::THREE_WAY.then(|| {
                    let bytes = Bytes::from(K::write(&ours));
                    (FileHash::of(&bytes), bytes)
                });
                (value, clashes, ours)
            }
            None => (ours, Vec::new(), None),
        };
        let bytes = Bytes::from(K::write(&value));
        Ok(Ok(Settling {
            hash: FileHash::of(&bytes),
            bytes,
            value: Some(value),
            clashes,
            ours,
        }))
    }
}

/// what the account is to hold for a file's edits
struct Settling<V> {
    bytes: Bytes,
    hash: FileHash,
    /// the value the bytes hold, if it is in hand
    value: Option<V>,
    /// the fields both sides changed
    clashes: Vec<String>,
    /// the hash and bytes of the local copy the edits make, if they are not the account's
    ours: Option<(FileHash, Bytes)>,
}

/// a file's edits merged onto the account's copy
struct Merging<V> {
    value: V,
    /// the merge of the edits by each point that may have been sent, as the time of the latest
    /// and the bytes
    points: Vec<(u64, Bytes)>,
    /// the fields both sides changed
    clashes: Vec<String>,
}

impl<V> Merging<V> {
    /// go on from the merge of the next stretch of edits
    fn take(
        &mut self,
        merged: Result<(V, Vec<String>), ConflictReason>,
    ) -> Result<(), ConflictReason> {
        let (value, clashes) = merged?;
        self.value = value;
        for field in clashes {
            if !self.clashes.contains(&field) {
                self.clashes.push(field);
            }
        }
        Ok(())
    }
}

/// the hash of the account's copy of `file`, as the item lists it
pub(crate) fn copy_hash(file: EditableFile, item: &Item) -> Option<FileHash> {
    match file {
        EditableFile::Content => item.content.as_ref().map(HashedContent::hash),
        EditableFile::Page(page) => item.page(page),
        EditableFile::Template => item.template_file().map(|file| file.hash),
    }
}

/// whether `edits` already merged in the account's copy of `file` that `item` lists
fn merged_in(file: EditableFile, item: &Item, edits: Option<&FileEdits>) -> bool {
    edits.is_some_and(|edits| {
        copy_hash(file, item).is_some_and(|hash| Some(hash) == edits.merged_with)
    })
}

#[cfg(test)]
mod tests;
