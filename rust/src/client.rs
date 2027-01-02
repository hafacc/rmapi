//! the [`Client`], and reading the root and each item's json files

use crate::ClientOptions;
use crate::auth::{DeviceId, DeviceToken, SessionToken, SetSessionError};
use crate::entities::{FileHash, ItemFile, ItemId, ItemRef, PageId};
use crate::error::{Conflicted, Error, KindError, Result, ValidationError, ValidationErrorKind};
use crate::files::{FileRole, Metadata};
use crate::kind::sealed::ContentOf;
use crate::kind::{Kind, OneKind};
use crate::platform::Platform;
use crate::poison::lock;
use crate::raw::{
    BlobName, Broadcast, Generation, ItemIndex, RawClient, RootIndex, RootInfo, RootUpdate,
    StagedBlob,
};
use bytes::Bytes;
use futures_util::{StreamExt as _, TryStreamExt as _};
use std::collections::HashSet;
use std::sync::{Arc, Mutex};
use std::time::Duration;

#[cfg(feature = "archive")]
mod archive;
mod bodies;
#[cfg_attr(
    not(feature = "library"),
    expect(
        dead_code,
        reason = "the batch commit serves the library; the client keeps only its lookups"
    )
)]
mod commit;
pub(crate) mod create;
mod edit;
mod files;
mod held;
mod listing;
mod page;

#[cfg(all(feature = "archive", feature = "library"))]
pub(crate) use archive::zip_options;
#[cfg(feature = "archive")]
pub use archive::{ArchiveError, ArchiveOptions, ExportError, ImportError};
#[cfg(feature = "library")]
pub(crate) use commit::{CommitOutcome, Tally, WrittenItem};
#[cfg(any(feature = "library", test))]
pub(crate) use commit::{Edit, Mutation};
pub use create::DocumentOptions;
pub use edit::ManyResult;
pub use held::{
    Batch, BatchFile, BatchFiles, ClientContent, ClientFile, ClientFiles, ClientHighlights,
    ClientMetadata, ClientPage, ClientPageData, ClientPageMetadata, ClientRef, ClientTemplate,
    HeldFile, OnConflict, PageCopies,
};
pub use listing::{ItemRefs, ListedItem, ListedItemWithContent, Listing};
#[cfg(feature = "library")]
pub(crate) use page::PageClaim;

/// the wait before the first retry after a lost race, doubled each time after
const GENERATION_BASE_BACKOFF: Duration = Duration::from_millis(25);

/// the longest wait before one retry
const MAX_GENERATION_BACKOFF: Duration = Duration::from_secs(30);

/// the most reads of items in flight at once
const READ_CONCURRENCY: usize = 256;

/// a client of the reMarkable cloud
///
/// A client lists, reads, creates, renames, moves, stars, trashes, restores and purges items.
/// Each edit of one item takes its [`ItemRef`], and an edit that keeps the item returns its new
/// reference. An edit that loses a race to another client is retried.
///
/// A reference says the [`kind`](crate::kind) of item it is for: the calls for documents
/// take a [`DocumentRef`](crate::DocumentRef), and the calls for any item take any reference.
/// [`list_items`](Client::list_items) and the create calls give references of a known kind,
/// [`list_refs`](Client::list_refs) and a reference read back with serde do not, and
/// [`check_kind`](Client::check_kind) reads which kind an item is.
///
/// Create one with [`new`](Client::new) or [`from_session`](Client::from_session).
/// [`ClientOptions`] sets the hosts, the cache size, the retries and the name.
/// [`raw`](Client::raw) gives the protocol operations, and
/// [`notifications`](ClientFiles::notifications) says when another device has synced.
///
/// A client made with [`new`](Client::new) keeps the device token and makes no request until
/// a call needs one; the first such call fetches the session, and calls made together share
/// one fetch. A session is short-lived: when the account refuses a request's session the
/// client fetches a new one and sends the request again, up to
/// [`ClientOptions::max_session_renewals`] times a request; requests refused with the same
/// session share one renewal. A request still fails with
/// [`is_unauthorized`](Error::is_unauthorized) when the fetch or renewal is refused, as for a
/// revoked device token, when the new session is refused as well, or when renewals are off. A client
/// made with [`from_session`](Client::from_session) keeps no device token: when a request
/// fails with [`is_unauthorized`](Error::is_unauthorized), fetch a new session with
/// [`SessionToken::fetch`] and give it to [`set_session`](Client::set_session).
///
/// Each call's error holds an [`Error`] for what any request can hit, and adds what that
/// call can hit of its own.
///
/// [`ClientFiles`], called on `&client` or on `&Arc<Client>`, reads an item's files, its
/// `.metadata`, `.content`, template definition, pages, `.pagedata`, page metadata and
/// highlights, each as a [`ClientFile`] that holds the client and the item's reference, to
/// edit and [`push`](ClientFile::push) back in one root write. A push fails with
/// [`PushError::HashChanged`](crate::PushError::HashChanged) when the account's copy changed
/// since the read, unless given [`OnConflict::Merge`], which merges the edits onto the newer
/// copy and pushes that. A [`batch`](Client::batch) writes the files of many items in one
/// root write. The `put_*` calls write plain files.
///
/// A client edits pages as an install id made from its device token and
/// [`ClientOptions::name`], and holds one copy of each page at a time. Two clients in one
/// program made from the same token and name share that install id and do not see each
/// other's held pages, so their edits to one page can collide. Make one client per name.
/// Two copies of one program running at once on one machine, or on two with one machine id,
/// as clones of a virtual machine have, with one name share it as well, and by default the
/// device id, so each takes the other's syncs for its own; register the second with a
/// [`RegisterOptions::device_id`](crate::RegisterOptions::device_id) or another name.
///
/// Every put of an item's other files, its `.content`, `.template`, pages, page metadata or
/// highlights, also dates its `.metadata` now and counts its version up, in the same root
/// write.
///
/// # Examples
///
/// Rename the items whose name starts with "draft", and move the trashed ones to the root.
///
/// ```no_run
/// # #[cfg(feature = "native")]
/// # async fn example() -> Result<(), Box<dyn std::error::Error>> {
/// use rmapi::platform::native::NativePlatform;
/// use rmapi::{Client, ClientOptions, Destination, DeviceToken, Parent};
///
/// let device = DeviceToken::parse(std::fs::read_to_string("device-token")?)?;
/// let api = Client::new(NativePlatform::default(), &device, &ClientOptions::default());
///
/// let mut trashed = Vec::new();
/// let listing = api.list_items().await?;
/// for listed in listing.items() {
///     let mut item = listed.item().untyped();
///     let metadata = listed.metadata();
///     if let Some(rest) = metadata.name().strip_prefix("draft") {
///         item = api.rename(item, rest.trim_start()).await?;
///     }
///     if metadata.parent() == Parent::Trash {
///         trashed.push(item);
///     }
/// }
/// let moved = api.move_many(&trashed, Destination::Root).await?;
/// println!("{} not found", moved.not_found().len());
/// # Ok(())
/// # }
/// ```
pub struct Client<P: Platform> {
    raw: RawClient<P>,
    /// the newest root read or written, which a stale read does not take the client back from
    newest_root: Mutex<Option<RootInfo>>,
    /// the newest root a library loaded into this client had seen when it was saved, which a
    /// stale read does not take the client back from either, without its generation if an
    /// earlier version saved it
    saved_root: Mutex<Option<(FileHash, Option<Generation>)>>,
    /// the last root index read or written
    root_index: Mutex<Option<(FileHash, Arc<RootIndex>)>>,
    /// the page order of the last `.content` read for its pages
    page_order: Mutex<Option<(FileHash, Arc<[PageId]>)>>,
    max_generation_retries: u32,
    /// the pages a copy is held of
    claims: page::Claims,
}

impl<P: Platform> std::fmt::Debug for Client<P> {
    fn fmt(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        formatter
            .debug_struct("Client")
            .field("raw", &self.raw)
            .field("newest_root", &self.newest_root)
            .field("max_generation_retries", &self.max_generation_retries)
            .finish_non_exhaustive()
    }
}

impl<P: Platform> Client<P> {
    /// create a client of `device` that fetches a session when a call first needs one, and
    /// renews it
    ///
    /// It makes no request, so a library can load into it offline. A call
    /// that fails to fetch the session fails with that fetch's error: [`Error::Status`] if
    /// the device token is no longer accepted.
    pub fn new(platform: P, device: &DeviceToken, options: &ClientOptions) -> Self {
        Self::of_raw(RawClient::new(platform, device, options), options)
    }

    /// create a client from a session token, which it cannot renew
    pub fn from_session(platform: P, token: SessionToken, options: &ClientOptions) -> Self {
        Self::of_raw(RawClient::from_session(platform, token, options), options)
    }

    fn of_raw(raw: RawClient<P>, options: &ClientOptions) -> Self {
        Self {
            raw,
            newest_root: Mutex::new(None),
            saved_root: Mutex::new(None),
            root_index: Mutex::new(None),
            page_order: Mutex::new(None),
            max_generation_retries: options.max_generation_retries,
            claims: page::Claims::default(),
        }
    }

    /// the client of protocol operations
    #[expect(
        clippy::missing_const_for_fn,
        reason = "holds running state, which const would promise stays a plain field"
    )]
    pub fn raw(&self) -> &RawClient<P> {
        &self.raw
    }

    /// the platform this client was built with
    pub fn platform(&self) -> &P {
        self.raw.platform()
    }

    /// replace the session token with another of the same device and account
    ///
    /// Once a library signed out through this client, it ignores the token and returns `Ok`.
    ///
    /// # Errors
    /// [`SetSessionError`] if `token` names another device, or another account than the
    /// client's device token, an earlier session or the state of the library loaded named, and
    /// the old token stays. A token that names no account is taken.
    pub fn set_session(&self, token: SessionToken) -> std::result::Result<(), SetSessionError> {
        self.raw.set_session(token)
    }

    /// the device each of this client's session tokens names
    #[must_use]
    pub const fn device_id(&self) -> &DeviceId {
        self.raw.device_id()
    }

    /// read the root pointer from the account
    ///
    /// Every listing and every push of held files reads it at its start. Any other edit
    /// starts from the root this client last read or wrote, and reads it only when it holds
    /// none, or when the edit fails or would write nothing from the root it holds.
    ///
    /// An answer older than a root this client has seen is refused, and the newer root is
    /// returned, unless the account itself went back, as a server that was reset does. To tell
    /// the two apart it writes the older root back at the older generation, which the account
    /// refuses unless it is still there. The first answer after loading a library that an
    /// earlier version saved, which kept no generation to compare, is checked the same way
    /// unless it is the root saved, and read again if it is refused.
    ///
    /// # Errors
    /// [`Error::Status`] if the request was refused, and [`Error::GenerationConflict`] if the
    /// first answer after such a load stays out of date.
    pub async fn refresh(&self) -> Result<RootInfo, P> {
        let mut attempt = 0;
        loop {
            let fetched = self.raw.root().await?;
            if let Some(newer) = self.newer_than(&fetched) {
                // a failure proves nothing, and the next stale read asks again
                return Ok(self.confirm(fetched).await.unwrap_or(newer));
            }
            if !self.may_be_older(&fetched) {
                return Ok(self.remember_root(fetched));
            }
            match self.confirm(fetched).await {
                Err(error) if error.lost_race() && attempt < self.max_generation_retries => {
                    self.wait_to_retry(attempt).await;
                    attempt = attempt.saturating_add(1);
                }
                confirmed => return confirmed,
            }
        }
    }

    /// wait before the retry after `attempt` others
    async fn wait_to_retry(&self, attempt: u32) {
        crate::backoff::wait(
            self.raw.platform(),
            GENERATION_BASE_BACKOFF,
            MAX_GENERATION_BACKOFF,
            attempt,
        )
        .await;
    }

    /// whether `fetched`, the first root read, may be older than the one the library loaded had
    /// seen, whose generation is not known
    fn may_be_older(&self, fetched: &RootInfo) -> bool {
        self.held_root().is_none()
            && matches!(*lock(&self.saved_root), Some((hash, None)) if hash != fetched.hash)
    }

    /// the newest root seen, here or by the library loaded, if it is newer than `fetched`
    fn newer_than(&self, fetched: &RootInfo) -> Option<RootInfo> {
        let saved = lock(&self.saved_root).and_then(|(hash, generation)| {
            Some(RootInfo {
                hash,
                generation: generation?,
                schema_version: fetched.schema_version,
            })
        });
        self.held_root()
            .into_iter()
            .chain(saved)
            .max_by_key(|root| root.generation)
            .filter(|root| root.generation > fetched.generation)
    }

    /// `fetched` as the account now has it, after writing it back, which fails unless the
    /// account is really at it
    pub(crate) async fn confirm(&self, fetched: RootInfo) -> Result<RootInfo, P> {
        let before = self.held_root();
        let update = self
            .raw
            .put_root(fetched.hash, fetched.generation, Broadcast::Silent)
            .await?;
        let root = RootInfo {
            hash: update.hash,
            generation: update.generation,
            schema_version: fetched.schema_version,
        };
        *lock(&self.saved_root) = None;
        let mut held = lock(&self.newest_root);
        match *held {
            // another call read or wrote a later one while this waited for its answer
            Some(later) if *held != before && later.generation > root.generation => Ok(later),
            _ => {
                *held = Some(root);
                Ok(root)
            }
        }
    }

    /// refuse a root older than the one stored under `hash`, which a library saved with its
    /// generation unless an earlier version did
    #[cfg(feature = "library")]
    pub(crate) fn resume_from(&self, hash: FileHash, generation: Option<Generation>) {
        *lock(&self.saved_root) = Some((hash, generation));
    }

    fn remember_root(&self, root: RootInfo) -> RootInfo {
        let mut held = lock(&self.newest_root);
        match held.as_ref() {
            Some(newer) if newer.generation > root.generation => *newer,
            _ => {
                *held = Some(root);
                root
            }
        }
    }

    /// the root this client last read or wrote
    fn held_root(&self) -> Option<RootInfo> {
        *lock(&self.newest_root)
    }

    /// run `operation` from the root this client holds, and again from the root read anew
    /// after a lost race, or, without counting as a retry, after a failure or an unwritten
    /// result a stale held root could explain
    async fn with_generation_retry<T, E, Attempt>(
        &self,
        // the future of an `AsyncFn` cannot be proved `Send`
        operation: impl Fn(Start) -> Attempt,
    ) -> std::result::Result<T, E>
    where
        E: Conflicted + From<Error<P::Error>>,
        Attempt: Future<Output = std::result::Result<T, E>>,
    {
        self.retry_from(self.held_root(), operation).await
    }

    /// run `operation` as [`with_generation_retry`](Self::with_generation_retry) does, but
    /// from the root read now
    async fn with_fresh_retry<T, E, Attempt>(
        &self,
        operation: impl Fn(Start) -> Attempt,
    ) -> std::result::Result<T, E>
    where
        E: Conflicted + From<Error<P::Error>>,
        Attempt: Future<Output = std::result::Result<T, E>>,
    {
        self.retry_from(None, operation).await
    }

    /// run `operation` from `held`, or the root read now if `None`, retrying as
    /// [`with_generation_retry`](Self::with_generation_retry) does
    async fn retry_from<T, E, Attempt>(
        &self,
        mut held: Option<RootInfo>,
        operation: impl Fn(Start) -> Attempt,
    ) -> std::result::Result<T, E>
    where
        E: Conflicted + From<Error<P::Error>>,
        Attempt: Future<Output = std::result::Result<T, E>>,
    {
        let mut attempt = 0;
        loop {
            let start = self.start_at(held.take()).await?;
            let from_held = start.held;
            match operation(start).await {
                Err(error) if from_held && error.may_be_stale() => {}
                Err(error) if error.lost_race() => {
                    if attempt >= self.max_generation_retries {
                        return Err(error);
                    }
                    self.wait_to_retry(attempt).await;
                    attempt = attempt.saturating_add(1);
                }
                other => return other,
            }
        }
    }

    /// the root an edit starts from: `held`, or the root read now if there is none
    async fn start_at(&self, held: Option<RootInfo>) -> Result<Start, P> {
        let (root, held) = match held {
            Some(root) => (root, true),
            None => (self.refresh().await?, false),
        };
        let index = self.entries_at(&root).await?;
        Ok(Start { root, index, held })
    }

    /// the root as the account has it now, and its index
    async fn root_entries(&self) -> Result<(RootInfo, Arc<RootIndex>), P> {
        let root = self.refresh().await?;
        let index = self.entries_at(&root).await?;
        Ok((root, index))
    }

    /// the index of `root`
    pub(crate) async fn entries_at(&self, root: &RootInfo) -> Result<Arc<RootIndex>, P> {
        let held = lock(&self.root_index)
            .as_ref()
            .filter(|(hash, _)| *hash == root.hash)
            .map(|(_, index)| Arc::clone(index));
        if let Some(index) = held {
            Ok(index)
        } else {
            let index = self.raw.root_index(root.hash).await?;
            Ok(self.hold_root_index(root.hash, index))
        }
    }

    fn hold_root_index(&self, hash: FileHash, index: RootIndex) -> Arc<RootIndex> {
        let index = Arc::new(index);
        *lock(&self.root_index) = Some((hash, Arc::clone(&index)));
        index
    }

    /// the page order held for the `.content` stored under `hash`
    fn page_order_of(&self, hash: FileHash) -> Option<Arc<[PageId]>> {
        lock(&self.page_order)
            .as_ref()
            .filter(|(held, _)| *held == hash)
            .map(|(_, order)| Arc::clone(order))
    }

    /// hold the page order of the `.content` stored under `hash`
    fn hold_page_order(&self, hash: FileHash, order: Arc<[PageId]>) {
        *lock(&self.page_order) = Some((hash, order));
    }

    /// every item in the account now
    ///
    /// It reads the root each call, and the root index only when it changed.
    ///
    /// # Errors
    /// [`Error::Status`] if a request was refused, [`Error::Validation`] if the root index
    /// could not be read.
    pub async fn root_index(&self) -> Result<Arc<RootIndex>, P> {
        let (_, index) = self.root_entries().await?;
        Ok(index)
    }

    /// every item in the account, as references in the order of their ids
    ///
    /// # Errors
    /// As for [`root_index`](Client::root_index).
    pub async fn list_refs(&self) -> Result<ItemRefs, P> {
        Ok(ItemRefs::new(self.root_index().await?))
    }

    /// the bytes of the json file `file`, checked to be text
    pub(crate) async fn json_bytes(&self, file: &ItemFile) -> Result<Bytes, P> {
        let bytes = self.raw.blob(file).await?;
        text_of(file, &bytes)?;
        Ok(bytes)
    }

    /// the `.metadata` `file`, parsed, with no edits
    pub(crate) async fn read_metadata(&self, file: &ItemFile) -> Result<Metadata, P> {
        let bytes = self.json_bytes(file).await?;
        Ok(Metadata::parse(&bytes)?)
    }

    /// an item's `.metadata`
    pub(crate) async fn metadata_of<K: Kind>(&self, item: ItemRef<K>) -> Result<Metadata, P> {
        let files = self.raw.item_index(item).await?;
        self.metadata_in(item.id(), &files).await
    }

    /// the `.metadata` that `files`, the files of item `id`, list
    pub(super) async fn metadata_in(&self, id: ItemId, files: &ItemIndex) -> Result<Metadata, P> {
        let file = listed_file(id, files, FileRole::Metadata)?;
        self.read_metadata(file).await
    }

    /// `item`, as a reference of kind `K` if its `.metadata` says it is of it
    ///
    /// # Errors
    /// [`KindError::WrongKind`] if the item is of another kind.
    pub async fn check_kind<K: OneKind>(
        &self,
        item: ItemRef,
    ) -> std::result::Result<ItemRef<K>, KindError<P::Error>> {
        let kind = self.metadata_of(item).await?.kind();
        if kind == K::KIND {
            Ok(ItemRef::assume_of(item))
        } else {
            Err(KindError::WrongKind {
                id: item.id(),
                expected: K::KIND,
                actual: kind,
            })
        }
    }

    /// an item's `.content`, of its kind's type, where a folder with none has no tags, read
    /// as of the date of its `.metadata`
    pub(crate) async fn content_of<K: Kind>(&self, item: ItemRef<K>) -> Result<K::Content, P> {
        let files = self.raw.item_index(item).await?;
        let metadata = self.metadata_in(item.id(), &files).await?;
        self.content_in(item.id(), &files, &metadata).await
    }

    /// the `.content` that `files`, the files of item `id` whose `.metadata` is `metadata`,
    /// list, read as of the date of `metadata`
    pub(super) async fn content_in<C: ContentOf>(
        &self,
        id: ItemId,
        files: &ItemIndex,
        metadata: &Metadata,
    ) -> Result<C, P> {
        let read_at = metadata.last_modified();
        let content = if let Some(file) = files.role(FileRole::Content) {
            let bytes = self.json_bytes(file).await?;
            let seed = crate::files::PageIdSeed::random();
            C::parse_for(&bytes, metadata.kind(), files.body_kind(), read_at, seed)?
        } else {
            C::absent(metadata.kind(), read_at).ok_or(ValidationErrorKind::MissingFile {
                id,
                file: FileRole::Content,
            })?
        };
        Ok(content)
    }

    /// stage the new root index, upload it, and move the root pointer
    async fn write_root(&self, root: &RootInfo, index: RootIndex) -> Result<RootUpdate, P> {
        let staged = self.raw.stage_root_index(&index);
        self.write_staged_root(root, staged, index).await
    }

    /// [`write_root`](Self::write_root) with `index` already staged as `staged`
    async fn write_staged_root(
        &self,
        root: &RootInfo,
        staged: StagedBlob,
        index: RootIndex,
    ) -> Result<RootUpdate, P> {
        let hash = staged.hash();
        self.raw.upload(staged).await?;
        let update = self
            .raw
            .put_root(hash, root.generation, Broadcast::Notify)
            .await?;
        let _held = self.hold_root_index(hash, index);
        self.remember_root(RootInfo {
            hash: update.hash,
            generation: update.generation,
            schema_version: root.schema_version,
        });
        Ok(update)
    }

    /// drop every cached blob the account no longer refers to, reading every item to find them
    ///
    /// It skips an item whose index cannot be read, as a listing does.
    ///
    /// # Errors
    /// [`Error::Status`] if a request was refused.
    pub async fn prune_cache(&self) -> Result<(), P> {
        let (root, index) = self.root_entries().await?;
        let mut reachable: HashSet<FileHash> = HashSet::from([root.hash]);
        reachable.extend(index.items().iter().map(|entry| entry.hash));
        reachable.extend(index.other().iter().map(|entry| entry.hash));
        let reads: Vec<_> = index
            .items()
            .iter()
            .filter(|entry| entry.subfiles > 0)
            .map(|entry| async move {
                match self.raw.item_index(entry.item()).await {
                    Ok(files) => Ok(Some(files)),
                    Err(error) if error.is_unreadable() => Ok(None),
                    Err(error) => Err(error),
                }
            })
            .collect();
        let listed: Vec<ItemIndex> = futures_util::stream::iter(reads)
            .buffered(READ_CONCURRENCY)
            .try_filter_map(|read| std::future::ready(Ok(read)))
            .try_collect()
            .await?;
        for files in listed {
            reachable.extend(files.files.iter().map(|file| file.hash));
            reachable.extend(files.other().iter().map(|entry| entry.hash));
        }
        self.raw.retain_cache(|hash| reachable.contains(hash));
        Ok(())
    }

    /// sign out of the account: forget the session, the device token, the cached blobs and
    /// the root, root index and page order held, so every later request fails unsent
    #[cfg(feature = "library")]
    pub(crate) fn sign_out(&self) {
        self.raw.sign_out();
        *lock(&self.newest_root) = None;
        *lock(&self.saved_root) = None;
        *lock(&self.root_index) = None;
        *lock(&self.page_order) = None;
    }
}

/// the root an attempt at an edit starts from
struct Start {
    /// the root
    root: RootInfo,
    /// its index
    index: Arc<RootIndex>,
    /// whether it is the root held from before, which another client may have moved on from
    held: bool,
}

impl Start {
    /// `value`, the result of an attempt that wrote nothing, unless the root was held, when
    /// only a root read now can confirm it
    fn unwritten<T, E: From<Error<P>>, P>(&self, value: T) -> std::result::Result<T, E> {
        if self.held {
            Err(Error::GenerationConflict {
                sent: self.root.generation,
            }
            .into())
        } else {
            Ok(value)
        }
    }
}

/// the file `role` that `files`, the files of item `id`, must list
fn listed_file(
    id: ItemId,
    files: &ItemIndex,
    role: FileRole,
) -> std::result::Result<&ItemFile, ValidationError> {
    files
        .role(role)
        .ok_or_else(|| ValidationErrorKind::MissingFile { id, file: role }.into())
}

/// the text of `file`, read as `bytes`
pub(crate) fn text_of<'bytes>(
    file: &ItemFile,
    bytes: &'bytes [u8],
) -> std::result::Result<&'bytes str, ValidationError> {
    std::str::from_utf8(bytes).map_err(|_| {
        ValidationErrorKind::NotUtf8 {
            file: BlobName::File(file.id, file.name.clone()),
        }
        .into()
    })
}

#[cfg(test)]
mod tests;
