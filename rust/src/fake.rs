//! what this crate's own tests add to the shared [`FakeCloud`]: a platform over it, its
//! test-only failure switches, and the helpers that seed it one item at a time

use crate::coalesce::YieldNow;
use crate::entities::{DocumentKind, FileHash, ItemId, ItemKind, Parent};
use crate::files::{BookInfo, DocumentContent, FolderContent, Orientation, Tags, Template};
use crate::files::{DocumentFields, FolderFields, Metadata, MetadataFields};
use crate::platform::{
    Blob, BodyHashes, Downloaded, Handshake, HashedResponse, MemoryStore, Platform, Received,
    Request, Response, Store,
};
use crate::platform::{Body, BodyFailure};
use crate::poison::lock;
use crate::raw::{IndexEntry, SchemaVersion};
pub(crate) use crate::testing::{AUTH_HOST, FakeCloud, RAW_HOST, Unreachable};
use crate::testing::{CloudOptions, Route};
use bytes::Bytes;
use serde_json::Map;
use std::collections::{HashSet, VecDeque};
use std::num::NonZeroUsize;
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, Mutex};
use std::time::Duration;

/// the session token the fake issues, a jwt whose device id is `a-device`
pub(crate) const SESSION: &str = "a.eyJkZXZpY2UtaWQiOiJhLWRldmljZSJ9.token";
/// the session token a test client starts with, a jwt whose device id is `a-device`
pub(crate) const GIVEN_SESSION: &str = "a.eyJkZXZpY2UtaWQiOiJhLWRldmljZSJ9.session";
/// the device token every registration is answered with, a jwt of
/// `{"device-id":"a-device","auth0-userid":"auth0|an-account"}`
pub(crate) const DEVICE_TOKEN: &str =
    "a.eyJkZXZpY2UtaWQiOiJhLWRldmljZSIsImF1dGgwLXVzZXJpZCI6ImF1dGgwfGFuLWFjY291bnQifQ.device";

/// the session token a test client starts with
pub(crate) fn given_session() -> crate::auth::SessionToken {
    crate::auth::SessionToken::parse(GIVEN_SESSION).expect("the given session is a jwt")
}

/// a session token whose device id is `device`
pub(crate) fn session_of(device: &str) -> crate::auth::SessionToken {
    session_with(&format!(r#"{{"device-id":"{device}"}}"#))
}

/// a session token whose device id is `device` and which names `account`, as a real one does
pub(crate) fn session_for(device: &str, account: &str) -> crate::auth::SessionToken {
    session_with(&format!(
        r#"{{"auth0-profile":{{"UserID":"{account}"}},"device-id":"{device}"}}"#
    ))
}

/// a session token whose claims are `payload`
fn session_with(payload: &str) -> crate::auth::SessionToken {
    crate::auth::SessionToken::parse(format!(
        "header.{}.signature",
        crate::hash::base64(payload.as_bytes())
            .trim_end_matches('=')
            .replace('+', "-")
            .replace('/', "_")
    ))
    .expect("a jwt that names a device")
}

/// the calls a [`TestEnv`] carried requests in
#[derive(Debug, Default, Clone, PartialEq, Eq)]
pub(crate) struct Calls {
    /// the url of every request a transport must not re-send
    pub(crate) once: Vec<String>,
    /// how many calls to the platform carried requests: batches, uploads and downloads
    pub(crate) crossings: usize,
    /// how many requests each batch carried, in the order the batches were sent
    pub(crate) batches: Vec<usize>,
}

/// the failure switches only this crate's tests flip
#[derive(Debug, Default)]
pub(crate) struct Knobs {
    /// how many root writes to apply and then report as refused
    pub(crate) swallow_next: AtomicU64,
    /// how many root writes to act on and then fail at the transport, the answer lost
    lost_root_answers: AtomicU64,
    /// how many root writes to act on and leave unanswered until they are released
    held_root_answers: AtomicU64,
    /// how many root writes are acted on and not answered yet
    root_writes_waiting: AtomicU64,
    /// the roots the next root reads are answered with, in order
    old_roots: Mutex<VecDeque<(FileHash, u64)>>,
    /// blobs whose next read is answered with only the first half of the blob
    pub(crate) cut_reads: Mutex<HashSet<FileHash>>,
    /// blobs whose reads wait unanswered until they are let go
    stalled_reads: Mutex<HashSet<FileHash>>,
    /// what a root write that lost its race is answered with, if not the usual 412
    pub(crate) refusal: Mutex<Option<Response>>,
    /// the body the next device registration or session fetch is answered with
    pub(crate) auth_answer: Mutex<Option<Vec<u8>>>,
    /// how long a batch and a body take on the way, once set
    pace: Mutex<Option<(Duration, Duration)>>,
    /// each batch and body sent while paced, and each body answered
    paced: Mutex<Vec<String>>,
    /// how many batches to answer with one answer too few
    short_batches: AtomicU64,
    calls: Mutex<Calls>,
}

/// whether a countdown had any left, taking one if so
pub(crate) fn take_one(counter: &AtomicU64) -> bool {
    counter
        .try_update(Ordering::SeqCst, Ordering::SeqCst, |left| {
            left.checked_sub(1)
        })
        .is_ok()
}

impl FakeCloud {
    /// an empty account whose item indexes are written in `schema`
    pub(crate) fn with_schema(schema: SchemaVersion) -> Self {
        Self::build(&CloudOptions::default(), schema)
    }

    /// make each batch take `batch` and each body `body` on the way, noting each in order
    pub(crate) fn pace(&self, batch: Duration, body: Duration) {
        *lock(&self.0.knobs.pace) = Some((batch, body));
    }

    /// what was sent and answered while paced, in order
    pub(crate) fn paced(&self) -> Vec<String> {
        lock(&self.0.knobs.paced).clone()
    }

    /// note `event` if the cloud is paced, and return how long a batch and a body take
    fn note_paced(&self, event: impl FnOnce() -> String) -> Option<(Duration, Duration)> {
        let pace = *lock(&self.0.knobs.pace);
        if pace.is_some() {
            lock(&self.0.knobs.paced).push(event());
        }
        pace
    }

    /// the calls a platform over this cloud carried requests in
    pub(crate) fn calls(&self) -> Calls {
        lock(&self.0.knobs.calls).clone()
    }

    /// answer the next `count` batches with one answer too few
    pub(crate) fn answer_short(&self, count: u64) {
        self.0.knobs.short_batches.store(count, Ordering::SeqCst);
    }

    /// answer a root write that lost its race with `status` and `body` from here on
    pub(crate) fn refuse_races_with(&self, status: u16, body: &str) {
        *lock(&self.0.knobs.refusal) = Some(Response::new(status, body.as_bytes().to_vec()));
    }

    /// answer the next device registration or session fetch with `body`
    pub(crate) fn answer_auth_with(&self, body: &str) {
        *lock(&self.0.knobs.auth_answer) = Some(body.as_bytes().to_vec());
    }

    /// make the next `count` requests fail at the transport
    pub(crate) fn fail_requests(&self, count: u64) {
        self.drop_requests(count);
    }

    /// apply the next `count` root writes but report them as refused
    pub(crate) fn swallow_responses(&self, count: u64) {
        self.0.knobs.swallow_next.store(count, Ordering::SeqCst);
    }

    /// act on the next `count` root writes and then fail each at the transport
    pub(crate) fn lose_root_write_answers(&self, count: u64) {
        self.0
            .knobs
            .lost_root_answers
            .store(count, Ordering::SeqCst);
    }

    /// answer the next root reads with `roots`, one each, whatever the account is at by then
    pub(crate) fn answer_roots_with(&self, roots: impl IntoIterator<Item = (FileHash, u64)>) {
        *lock(&self.0.knobs.old_roots) = roots.into_iter().collect();
    }

    /// act on the next root write and leave it unanswered until
    /// [`answer_root_write`](Self::answer_root_write)
    pub(crate) fn hold_root_answer(&self) {
        self.0.knobs.held_root_answers.store(1, Ordering::SeqCst);
    }

    /// wait until a root write is acted on and not answered
    pub(crate) async fn root_write_waits(&self) {
        while self.0.knobs.root_writes_waiting.load(Ordering::SeqCst) == 0 {
            YieldNow::new().await;
        }
    }

    /// whether a root write is acted on and not answered
    pub(crate) fn holds_root_answer(&self) -> bool {
        self.0.knobs.root_writes_waiting.load(Ordering::SeqCst) > 0
    }

    /// answer the root write that waits, and hold no later one
    pub(crate) fn answer_root_write(&self) {
        self.0.knobs.held_root_answers.store(0, Ordering::SeqCst);
        self.0.knobs.root_writes_waiting.store(0, Ordering::SeqCst);
    }

    /// leave every read of the blob `hash` unanswered until [`let_go`](Self::let_go)
    pub(crate) fn stall_reads_of(&self, hash: FileHash) {
        lock(&self.0.knobs.stalled_reads).insert(hash);
    }

    /// answer the reads of the blob `hash` that [`stall_reads_of`](Self::stall_reads_of) held
    pub(crate) fn let_go(&self, hash: FileHash) {
        lock(&self.0.knobs.stalled_reads).remove(&hash);
    }

    /// answer the next read of the blob `hash` with a 200 and only its first half
    pub(crate) fn truncate_next_read_of(&self, hash: FileHash) {
        lock(&self.0.knobs.cut_reads).insert(hash);
    }

    /// write the root before the latest move back as the newest, as a client restoring it would
    pub(crate) fn restore_previous_root(&self) {
        let mut state = lock(&self.0.state);
        let (hash, _) = state.previous.expect("a root that moved");
        state.move_root(hash);
    }

    /// go back to the root and generation before the latest move, as a server restored from a
    /// backup does
    pub(crate) fn rewind(&self) {
        let mut state = lock(&self.0.state);
        (state.root, state.generation) = state.previous.take().expect("a root that moved");
    }

    /// every item in the account, as `(id, visible name, parent)`
    pub(crate) fn named_items(&self) -> Vec<(String, String, Parent)> {
        let state = lock(&self.0.state);
        let index = state.root_entries().expect("a readable root index");
        let mut items: Vec<(String, String, Parent)> = index
            .iter()
            .map(|entry| {
                let metadata = state.metadata_of(&entry.name).expect("readable metadata");
                (
                    entry.name.clone(),
                    metadata.name().to_owned(),
                    metadata.parent(),
                )
            })
            .collect();
        items.sort();
        items
    }

    /// the lines of the root index after its header, as the account holds them
    pub(crate) fn root_lines(&self) -> Vec<String> {
        let state = lock(&self.0.state);
        let text = state.text_of(state.root);
        text.lines().skip(2).map(str::to_owned).collect()
    }

    /// the lines of an item's index after its header, as the account holds them
    pub(crate) fn item_lines(&self, id: &str) -> Vec<String> {
        let entry = self.entry(id).expect("an item of the account");
        let text = lock(&self.0.state).text_of(entry.hash);
        let header = if text.starts_with("3\n") { 1 } else { 2 };
        text.lines().skip(header).map(str::to_owned).collect()
    }

    /// add a line to the root index that names a blob and no item, and return the line
    pub(crate) fn insert_root_line(&self, name: &str, bytes: Vec<u8>) -> String {
        let mut state = lock(&self.0.state);
        let added = state.store(name, Bytes::from(bytes));
        let mut entries = state.root_entries().expect("a readable root index");
        entries.push(added.clone());
        state.put_root(&entries);
        format!("{}:0:{name}:0:{}", added.hash, added.size)
    }

    /// replace the root index with `bytes`, whatever they say
    pub(crate) fn set_root_index(&self, bytes: Vec<u8>) {
        let mut state = lock(&self.0.state);
        let hash = FileHash::of(&bytes);
        state.blobs.insert(hash, Bytes::from(bytes));
        state.move_root(hash);
    }

    /// replace an item's index with `bytes`, whatever they say, and return the item's hash
    pub(crate) fn set_item_index(&self, id: &str, bytes: Vec<u8>) -> FileHash {
        let mut state = lock(&self.0.state);
        let hash = FileHash::of(&bytes);
        state.blobs.insert(hash, Bytes::from(bytes));
        let mut entries = state.root_entries().expect("a readable root index");
        let entry = entries
            .iter_mut()
            .find(|entry| entry.name == id)
            .expect("an item of the account");
        entry.hash = hash;
        state.put_root(&entries);
        hash
    }

    /// the root index's entry for one item
    pub(crate) fn entry(&self, id: &str) -> Option<IndexEntry> {
        let state = lock(&self.0.state);
        let entries = state.root_entries().ok()?;
        entries.into_iter().find(|entry| entry.name == id)
    }

    /// whether every item's parent is an item, the root or the trash
    pub(crate) fn has_no_dangling_parents(&self) -> bool {
        let items = self.named_items();
        items.iter().all(|(_, _, parent)| match parent {
            Parent::Root | Parent::Trash => true,
            Parent::Folder(folder) => items.iter().any(|(id, _, _)| id == folder.text().as_str()),
        })
    }

    /// splice an item of `files`, each a name and its bytes, into the account under `id`
    fn commit(&self, id: &str, files: Vec<(String, Vec<u8>)>) -> FileHash {
        let mut state = lock(&self.0.state);
        let entries: Vec<IndexEntry> = files
            .into_iter()
            .map(|(name, bytes)| state.store(&name, Bytes::from(bytes)))
            .collect();
        state
            .commit_item(id, &entries)
            .expect("a readable root index")
    }

    /// add a folder as though another client had, which moves the generation
    pub(crate) fn insert_item(&self, id: &str, visible_name: &str, parent: Parent) -> FileHash {
        let metadata = Metadata::new_item_at(visible_name, parent, ItemKind::Folder, 1_000);
        let content = FolderContent::from_fields(FolderFields {
            tags: Some(Tags::default()),
            extra: Map::new(),
        });
        self.commit(
            id,
            vec![
                (format!("{id}.metadata"), metadata.to_bytes()),
                (format!("{id}.content"), content.to_bytes()),
            ],
        )
    }

    /// add a folder with no `.content`, as the tablet leaves one it never tagged
    pub(crate) fn insert_bare_folder(&self, id: &str, visible_name: &str) -> FileHash {
        let metadata = Metadata::new_item_at(visible_name, Parent::Root, ItemKind::Folder, 1_000);
        self.commit(id, vec![(format!("{id}.metadata"), metadata.to_bytes())])
    }

    /// give a folder at the root `content` as its `.content`, as though the tablet had
    pub(crate) fn give_folder_content(
        &self,
        id: &str,
        visible_name: &str,
        content: &serde_json::Value,
    ) {
        let metadata = Metadata::new_item_at(visible_name, Parent::Root, ItemKind::Folder, 2_000);
        self.commit(
            id,
            vec![
                (format!("{id}.metadata"), metadata.to_bytes()),
                (
                    format!("{id}.content"),
                    serde_json::to_vec(content).expect("json"),
                ),
            ],
        );
    }

    /// rewrite the file of one item whose name ends in `suffix`, as though the tablet had,
    /// which moves the generation
    fn edit_json<T: serde::Serialize + serde::de::DeserializeOwned>(
        &self,
        id: &str,
        suffix: &str,
        edit: impl FnOnce(&mut T),
    ) {
        let mut state = lock(&self.0.state);
        let mut files = state.item_files(id).expect("an item to edit");
        let position = files
            .iter()
            .position(|file| file.name.ends_with(suffix))
            .expect("an item with the file");
        let mut value: T =
            serde_json::from_str(&state.text_of(files[position].hash)).expect("json");
        edit(&mut value);
        let name = files[position].name.clone();
        files[position] = state.store(
            &name,
            Bytes::from(serde_json::to_vec(&value).expect("a serializable wire type")),
        );
        state
            .commit_item(id, &files)
            .expect("a readable root index");
    }

    /// rewrite one item's metadata as though the tablet had, which moves the generation
    pub(crate) fn edit_metadata(&self, id: &str, edit: impl FnOnce(&mut MetadataFields)) {
        self.edit_json(id, ".metadata", edit);
    }

    /// rewrite one item's `.content` as though the tablet had, which moves the generation
    pub(crate) fn edit_content(&self, id: &str, edit: impl FnOnce(&mut serde_json::Value)) {
        self.edit_json(id, ".content", edit);
    }

    /// add a document with a body, as though it had been uploaded elsewhere
    pub(crate) fn insert_document(&self, id: &str, visible_name: &str, body: &[u8]) -> FileHash {
        let metadata = Metadata::new_item_at(visible_name, Parent::Root, ItemKind::Document, 1_000);
        self.commit(
            id,
            vec![
                (format!("{id}.metadata"), metadata.to_bytes()),
                (format!("{id}.content"), pdf_content(body.len()).to_bytes()),
                (format!("{id}.pdf"), body.to_vec()),
            ],
        )
    }

    /// add an item with metadata a test chose, e.g. a template or a tombstone
    ///
    /// A template gets the `.content` stub and the `.template` definition the account
    /// holds, and any other item a pdf's `.content`.
    pub(crate) fn insert_raw(&self, id: &str, metadata: &Metadata) -> FileHash {
        let mut files = vec![(format!("{id}.metadata"), metadata.to_bytes())];
        if metadata.kind() == ItemKind::Template {
            let definition = Template::new(metadata.name(), Orientation::Portrait);
            files.extend([
                (format!("{id}.content"), TEMPLATE_STUB.to_vec()),
                (format!("{id}.template"), definition.to_bytes()),
            ]);
        } else {
            files.push((format!("{id}.content"), pdf_content(0).to_bytes()));
        }
        self.commit(id, files)
    }

    /// drop the file ending in `suffix` from one item, as a half-written upload leaves it
    pub(crate) fn remove_file_ending(&self, id: &str, suffix: &str) {
        let mut state = lock(&self.0.state);
        let mut files = state.item_files(id).expect("an item to damage");
        files.retain(|file| !file.name.ends_with(suffix));
        state
            .commit_item(id, &files)
            .expect("a readable root index");
    }

    /// add an item made of exactly the files a test chose, named in full
    pub(crate) fn insert_files(&self, id: &str, files: &[(String, Vec<u8>)]) -> FileHash {
        self.commit(id, files.to_vec())
    }

    /// write one of an item's files, dating the item `last_modified`
    pub(crate) fn put_file(&self, id: &str, name: &str, bytes: Vec<u8>, last_modified: u64) {
        let mut state = lock(&self.0.state);
        let mut files = state.item_files(id).expect("an item to write to");
        let written = state.store(name, Bytes::from(bytes));
        match files.iter().position(|file| file.name == name) {
            Some(position) => files[position] = written,
            None => files.push(written),
        }
        let position = files
            .iter()
            .position(|file| file.name.ends_with(".metadata"))
            .expect("an item with metadata");
        let mut metadata: MetadataFields =
            serde_json::from_str(&state.text_of(files[position].hash)).expect("metadata");
        metadata.last_modified = last_modified;
        let metadata_name = files[position].name.clone();
        files[position] = state.store(
            &metadata_name,
            Bytes::from(serde_json::to_vec(&metadata).expect("metadata")),
        );
        state
            .commit_item(id, &files)
            .expect("a readable root index");
    }

    /// forget a blob, as though the account had collected it
    pub(crate) fn drop_blob(&self, hash: FileHash) {
        lock(&self.0.state).blobs.remove(&hash);
    }

    /// mark an item deleted and parentless
    pub(crate) fn mark_deleted(&self, id: &str) {
        self.edit_metadata(id, |metadata| {
            metadata.deleted = Some(true);
            metadata.parent = Parent::Root;
        });
    }

    /// one request, as the network would treat it: failed, refused, or answered
    async fn send(&self, request: &Request) -> Result<Response, Unreachable> {
        YieldNow::new().await;
        while lock(&self.0.knobs.stalled_reads)
            .iter()
            .any(|hash| request.url.contains(&hash.to_string()))
        {
            YieldNow::new().await;
        }
        if !request.retryable {
            lock(&self.0.knobs.calls).once.push(request.url.clone());
        }
        let route = Route::of(&request.url);
        let mut answer = self.answer(request);
        if route == Some(Route::RootRead)
            && let Ok(response) = &mut answer
            && response.is_success()
            && let Some((hash, generation)) = lock(&self.0.knobs.old_roots).pop_front()
        {
            let schema = u32::from(lock(&self.0.state).schema);
            let old = serde_json::json!({
                "hash": hash,
                "generation": generation,
                "schemaVersion": schema,
            });
            *response = Response::new(200, old.to_string().into_bytes());
        }
        let root_write = route == Some(Route::RootWrite);
        if root_write && take_one(&self.0.knobs.held_root_answers) {
            self.0.knobs.root_writes_waiting.store(1, Ordering::SeqCst);
            while self.0.knobs.root_writes_waiting.load(Ordering::SeqCst) > 0 {
                YieldNow::new().await;
            }
        }
        if answer.is_ok() && root_write && take_one(&self.0.knobs.lost_root_answers) {
            Err(Unreachable)
        } else {
            answer
        }
    }

    fn crossed(&self) {
        lock(&self.0.knobs.calls).crossings += 1;
    }
}

/// a library's saved state in memory, whose writes a test can make fail
#[derive(Debug, Default)]
pub(crate) struct TestState {
    saved: crate::platform::MemoryState<Unreachable>,
    failing: std::sync::atomic::AtomicBool,
    /// how many of the next appends fail
    failing_appends: AtomicU64,
    /// how many appends and replaces succeeded
    writes: AtomicU64,
    /// whether each write waits once before it takes effect and once after
    slow: bool,
}

impl TestState {
    /// a state holding `saved`
    pub(crate) fn holding(saved: crate::platform::SavedState) -> Self {
        Self {
            saved: crate::platform::MemoryState::holding(saved),
            ..Self::default()
        }
    }

    /// an empty state whose every write waits once before it takes effect and once after, so a
    /// process can end on either side of it
    pub(crate) fn slow() -> Self {
        Self {
            slow: true,
            ..Self::default()
        }
    }

    async fn pause(&self) {
        if self.slow {
            YieldNow::new().await;
        }
    }

    /// what is held
    pub(crate) fn saved(&self) -> crate::platform::SavedState {
        self.saved.saved_now()
    }

    /// fail every append and replace from here on, or stop failing them
    pub(crate) fn fail_writes(&self, failing: bool) {
        self.failing.store(failing, Ordering::SeqCst);
    }

    /// fail the next `count` appends, and no replace
    pub(crate) fn fail_appends(&self, count: u64) {
        self.failing_appends.store(count, Ordering::SeqCst);
    }

    /// how many appends and replaces succeeded
    pub(crate) fn writes(&self) -> u64 {
        self.writes.load(Ordering::SeqCst)
    }

    fn write(&self) -> Result<(), Unreachable> {
        if self.failing.load(Ordering::SeqCst) {
            Err(Unreachable)
        } else {
            self.writes.fetch_add(1, Ordering::SeqCst);
            Ok(())
        }
    }
}

impl crate::platform::StateStore for TestState {
    type Error = Unreachable;

    async fn append(&self, records: &[Bytes]) -> Result<(), Unreachable> {
        if take_one(&self.failing_appends) {
            return Err(Unreachable);
        }
        self.pause().await;
        self.write()?;
        self.saved.append(records).await?;
        self.pause().await;
        Ok(())
    }

    async fn replace(&self, snapshot: Bytes) -> Result<(), Unreachable> {
        self.pause().await;
        self.write()?;
        self.saved.replace(snapshot).await?;
        self.pause().await;
        Ok(())
    }

    async fn load(&self) -> Result<crate::platform::SavedState, Unreachable> {
        self.saved.load().await
    }

    async fn clear(&self) -> Result<(), Unreachable> {
        self.pause().await;
        self.write()?;
        self.saved.clear().await?;
        self.pause().await;
        Ok(())
    }
}

/// the fake cloud as a platform, whose sleeps move the test thread's clock when they finish
///
/// Its sleeps run on tokio's timer, so a test that pauses tokio's time has them finish in
/// order of their ends, as soon as everything else waits.
#[derive(Debug)]
pub(crate) struct TestEnv<S = MemoryStore<Unreachable>> {
    cloud: FakeCloud,
    store: Arc<S>,
    state: Arc<TestState>,
    sockets: crate::fake_socket::FakeSockets,
    slept: Arc<Mutex<Vec<Duration>>>,
    uploads: Arc<AtomicU64>,
    max_batch: NonZeroUsize,
    machine: Option<[u8; 32]>,
}

impl<S> Clone for TestEnv<S> {
    fn clone(&self) -> Self {
        Self {
            cloud: self.cloud.clone(),
            store: Arc::clone(&self.store),
            state: Arc::clone(&self.state),
            sockets: self.sockets.clone(),
            slept: Arc::clone(&self.slept),
            uploads: Arc::clone(&self.uploads),
            max_batch: self.max_batch,
            machine: self.machine,
        }
    }
}

impl TestEnv {
    pub(crate) fn new(cloud: FakeCloud) -> Self {
        Self::with_store(cloud, MemoryStore::new())
    }

    /// [`seeded`](TestEnv::seeded), but minting ids from the whole counter
    pub(crate) fn wide(cloud: FakeCloud, seed: u64) -> Self {
        Self::new(cloud).minting_from(seed, true)
    }

    /// the same, but minting from `seed` on, so two clients of one account mint distinct ids
    pub(crate) fn seeded(cloud: FakeCloud, seed: u64) -> Self {
        Self::new(cloud).minting_from(seed, false)
    }
}

impl<S> TestEnv<S> {
    pub(crate) fn with_store(cloud: FakeCloud, store: S) -> Self {
        Self {
            cloud,
            store: Arc::new(store),
            state: Arc::default(),
            sockets: crate::fake_socket::FakeSockets::default(),
            slept: Arc::new(Mutex::new(Vec::new())),
            uploads: Arc::new(AtomicU64::new(0)),
            max_batch: crate::platform::DEFAULT_MAX_BATCH,
            machine: None,
        }
    }

    /// the same platform, on a machine whose id hashes to `machine`
    pub(crate) const fn with_machine_id(mut self, machine: [u8; 32]) -> Self {
        self.machine = Some(machine);
        self
    }

    /// the same platform, taking at most `max_batch` in one call
    pub(crate) fn with_max_batch(mut self, max_batch: usize) -> Self {
        self.max_batch = NonZeroUsize::new(max_batch).unwrap_or(NonZeroUsize::MIN);
        self
    }

    /// the same platform, the test thread minting from `seed` on, from the whole counter if
    /// `wide`
    pub(crate) fn minting_from(self, seed: u64, wide: bool) -> Self {
        crate::link::test_platform::mint_from(seed, wide);
        self
    }

    /// the same platform, saving a library's state in `state`
    pub(crate) fn with_state(mut self, state: Arc<TestState>) -> Self {
        self.state = state;
        self
    }

    /// the same platform, opening sockets that play `sockets`
    pub(crate) fn with_sockets(mut self, sockets: crate::fake_socket::FakeSockets) -> Self {
        self.sockets = sockets;
        self
    }

    pub(crate) fn cloud(&self) -> &FakeCloud {
        &self.cloud
    }

    /// every wait asked for so far, in order
    pub(crate) fn slept(&self) -> Vec<Duration> {
        lock(&self.slept).clone()
    }

    /// how many bodies the platform has sent from where it holds them
    pub(crate) fn uploads(&self) -> u64 {
        self.uploads.load(Ordering::SeqCst)
    }

    /// move the clock forward, leaving the sleeps under way as they were, so a test can put
    /// two edits in different milliseconds
    #[expect(
        clippy::unused_self,
        reason = "a test moves the time through the platform it holds"
    )]
    pub(crate) fn advance(&self, millis: u64) {
        crate::link::test_platform::advance(millis);
    }
}

impl<S: Store<Error = Unreachable>> TestEnv<S> {
    async fn bytes_of(&self, body: Body<'_, Bytes>) -> Result<Bytes, BodyFailure<Unreachable>> {
        match body {
            Body::Given(bytes) => Ok(bytes.clone()),
            Body::Stored(hash) => self
                .store
                .get(hash)
                .await
                .map_err(BodyFailure::Platform)?
                .ok_or(BodyFailure::Unavailable(hash)),
        }
    }
}

impl<S: Store<Error = Unreachable>> Platform for TestEnv<S> {
    type Error = Unreachable;
    type Body = Bytes;
    type Socket = crate::fake_socket::FakeSocket;
    type Store = Arc<S>;
    type State = Arc<TestState>;

    async fn send_many(&self, requests: &[Request]) -> Vec<Result<HashedResponse, Unreachable>> {
        if let Some((batch, _)) = self
            .cloud
            .note_paced(|| format!("batch of {} out", requests.len()))
        {
            tokio::time::sleep(batch).await;
        }
        self.cloud.crossed();
        lock(&self.cloud.0.knobs.calls).batches.push(requests.len());
        let mut answers = Vec::with_capacity(requests.len());
        for request in requests {
            answers.push(self.cloud.send(request).await.map(HashedResponse::of));
        }
        if take_one(&self.cloud.0.knobs.short_batches) {
            answers.pop();
        }
        answers
    }

    async fn upload(
        &self,
        request: &Request,
        body: Body<'_, Bytes>,
    ) -> Result<Response, BodyFailure<Unreachable>> {
        let paced = self.cloud.note_paced(|| "body out".to_owned());
        if let Some((_, body)) = paced {
            tokio::time::sleep(body).await;
        }
        self.cloud.crossed();
        self.uploads.fetch_add(1, Ordering::SeqCst);
        let mut sent = request.clone();
        sent.body = Some(self.bytes_of(body).await?);
        let answer = self.cloud.send(&sent).await;
        self.cloud.note_paced(|| "body in".to_owned());
        answer.map_err(BodyFailure::Platform)
    }

    async fn download(
        &self,
        request: &Request,
        received: &Received,
    ) -> Result<Downloaded, Unreachable> {
        self.cloud.crossed();
        let response = self.cloud.send(request).await?;
        if response.is_success() {
            let sha256 = FileHash::of(&response.body);
            let size = response.body.len() as u64;
            // half first, so a caller sees a body arrive in more than one piece
            received.report(size / 2);
            YieldNow::new().await;
            received.report(size);
            self.store.put(&[Blob::new(sha256, response.body)]).await?;
            Ok(Downloaded::Stored { size, sha256 })
        } else {
            Ok(Downloaded::Refused(response))
        }
    }

    async fn hash(&self, body: Body<'_, Bytes>) -> Result<BodyHashes, BodyFailure<Unreachable>> {
        Ok(BodyHashes::of(&self.bytes_of(body).await?))
    }

    async fn keep(&self, body: &Bytes) -> Result<BodyHashes, Unreachable> {
        let hashes = BodyHashes::of(body);
        self.store
            .put(&[Blob::new(hashes.sha256, body.clone())])
            .await?;
        Ok(hashes)
    }

    fn connect(
        &self,
        request: &Request,
    ) -> impl Future<Output = Result<Handshake<crate::fake_socket::FakeSocket>, Unreachable>> {
        std::future::ready(self.sockets.connect(request))
    }

    fn store(&self) -> &Arc<S> {
        &self.store
    }

    fn state(&self) -> &Arc<TestState> {
        &self.state
    }

    fn max_batch(&self) -> NonZeroUsize {
        self.max_batch
    }

    fn sleep(&self, duration: Duration) -> impl Future<Output = ()> {
        lock(&self.slept).push(duration);
        let due = crate::now_millis()
            .saturating_add(u64::try_from(duration.as_millis()).unwrap_or(u64::MAX));
        let timer = tokio::time::sleep(duration);
        async move {
            timer.await;
            crate::link::test_platform::reach(due);
        }
    }

    fn machine_id(&self) -> impl Future<Output = Option<[u8; 32]>> {
        std::future::ready(self.machine)
    }
}

/// the `.content` the account gives a template, which holds no fields
pub(crate) const TEMPLATE_STUB: &[u8] = b"null";

/// a document `.content` for a pdf of `size` bytes
pub(crate) fn pdf_content(size: usize) -> DocumentContent {
    DocumentContent::from_fields(pdf_fields(size))
}

/// the fields of [`pdf_content`]
pub(crate) fn pdf_fields(size: usize) -> DocumentFields {
    DocumentFields {
        file_type: DocumentKind::Pdf,
        cover_page_number: -1,
        book_info: BookInfo::default(),
        extra_metadata: Map::new(),
        font_name: String::new(),
        line_height: -1,
        orientation: Orientation::Portrait,
        page_count: 1,
        text_alignment: crate::files::TextAlignment::Justify,
        text_scale: 1.0.into(),
        margins: Some(125),
        tags: None,
        page_tags: None,
        format_version: Some(1),
        last_opened_page: None,
        original_page_count: Some(1),
        pages: None,
        redirection_page_map: None,
        size_in_bytes: Some(size.to_string()),
        dummy_document: None,
        zoom_mode: None,
        custom_zoom_center_x: None,
        custom_zoom_center_y: None,
        custom_zoom_orientation: None,
        custom_zoom_page_height: None,
        custom_zoom_page_width: None,
        custom_zoom_scale: None,
        view_background_filter: None,
        transform: None,
        keyboard_metadata: None,
        page_list: None,
        extra: Map::new(),
    }
}

/// a distinct uuid per label, so a test can name items in words
pub(crate) fn id(label: &str) -> ItemId {
    let digest = &crate::hash::to_hex(&crate::hash::sha256(label.as_bytes()))[..12];
    ItemId::parse(&format!("aaaaaaaa-bbbb-4ccc-8ddd-{digest}")).expect("a uuid-shaped test id")
}

/// a client of `cloud`, with a session already given
#[cfg(feature = "client")]
pub(crate) fn client(cloud: &FakeCloud) -> crate::Client<TestEnv> {
    from_session(TestEnv::new(cloud.clone()), given_session(), &options())
}

/// [`Client::from_session`](crate::Client::from_session) over `env`
#[cfg(feature = "client")]
pub(crate) fn from_session<S: Store<Error = Unreachable>>(
    env: TestEnv<S>,
    session: crate::auth::SessionToken,
    options: &crate::ClientOptions,
) -> crate::Client<TestEnv<S>> {
    crate::Client::from_session(env, session, options)
}

/// [`Client::new`](crate::Client::new) over `env`
#[cfg(feature = "client")]
pub(crate) fn of_device<S: Store<Error = Unreachable>>(
    env: TestEnv<S>,
    device: &crate::auth::DeviceToken,
    options: &crate::ClientOptions,
) -> crate::Client<TestEnv<S>> {
    crate::Client::new(env, device, options)
}

/// options pointing a client at the fake cloud
pub(crate) fn options() -> crate::ClientOptions {
    crate::testing::client_options()
}
