//! an in-memory reMarkable cloud for tests

use crate::coalesce::YieldNow;
use crate::entities::ItemKind;
use crate::entities::{DocumentKind, FileHash, ItemId, Parent};
use crate::files::{BookInfo, DocumentContent, FolderContent, Orientation, Tags, Template};
use crate::files::{DocumentFields, FolderFields, Metadata, MetadataFields};
use crate::platform::{
    Blob, BodyHashes, Downloaded, Handshake, HashedResponse, MemoryStore, Method, Platform,
    Received, Request, Response, Store,
};
use crate::platform::{Body, BodyFailure};
use crate::poison::lock;
use crate::raw::index::{parse_index, schema3_address, serialize_index};
use crate::raw::{IndexEntry, IndexEntryKind, SchemaVersion};
use base64::Engine as _;
use base64::engine::general_purpose::STANDARD;
use bytes::Bytes;
use serde_json::{Map, json};
use std::collections::HashMap;
use std::num::NonZeroUsize;
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, Mutex};
use std::time::Duration;

/// the session token the fake issues, a jwt whose device id is `a-device`
pub(crate) const SESSION: &str = "a.eyJkZXZpY2UtaWQiOiJhLWRldmljZSJ9.token";
/// the session token a test client starts with, a jwt whose device id is `a-device`
pub(crate) const GIVEN_SESSION: &str = "a.eyJkZXZpY2UtaWQiOiJhLWRldmljZSJ9.session";

/// the session token a test client starts with
pub(crate) fn given_session() -> crate::auth::SessionToken {
    crate::auth::SessionToken::parse(GIVEN_SESSION).expect("the given session is a jwt")
}

/// a session token whose device id is `device`
pub(crate) fn session_of(device: &str) -> crate::auth::SessionToken {
    let payload = format!(r#"{{"device-id":"{device}"}}"#);
    crate::auth::SessionToken::parse(format!(
        "header.{}.signature",
        crate::hash::base64(payload.as_bytes())
            .trim_end_matches('=')
            .replace('+', "-")
            .replace('/', "_")
    ))
    .expect("a jwt that names a device")
}

pub(crate) const RAW_HOST: &str = "https://raw.test";
const UPLOAD_HOST: &str = "https://upload.test";
pub(crate) const AUTH_HOST: &str = "https://auth.test";

/// how the account stands
#[derive(Debug)]
struct Account {
    blobs: HashMap<FileHash, Vec<u8>>,
    root: FileHash,
    generation: u64,
    schema: SchemaVersion,
    /// the root and generation before the latest move, for a read that arrives late
    previous: Option<(FileHash, u64)>,
}

impl Account {
    fn move_root(&mut self, hash: FileHash) {
        self.previous = Some((self.root, self.generation));
        self.root = hash;
        self.generation += 1;
    }
}

/// the requests the cloud has seen
#[derive(Debug, Default, Clone, PartialEq, Eq)]
pub(crate) struct Traffic {
    pub(crate) blob_reads: usize,
    /// how many bytes of blob bodies were handed back
    pub(crate) blob_bytes_read: usize,
    pub(crate) blob_writes: usize,
    pub(crate) root_writes: usize,
    pub(crate) root_reads: usize,
    /// how many session tokens were asked for, refused or not
    pub(crate) session_fetches: usize,
    /// the url of every request a transport must not re-send
    pub(crate) once: Vec<String>,
    /// how many calls to the platform carried requests: batches, uploads and downloads
    pub(crate) crossings: usize,
    /// how many requests each batch carried, in the order the batches were sent
    pub(crate) batches: Vec<usize>,
}

#[derive(Debug)]
struct Inner {
    account: Mutex<Account>,
    traffic: Mutex<Traffic>,
    /// how many more root writes to refuse, whatever generation they carry
    steal_races: AtomicU64,
    /// how many requests to fail before answering, to exercise the error paths
    fail_next: AtomicU64,
    /// how many root writes to apply and then report as refused
    swallow_next: AtomicU64,
    /// how many root reads to answer with the root before the latest move
    stale_reads: AtomicU64,
    /// how many requests to answer with a 503 without acting on them
    server_errors: AtomicU64,
    /// how many requests to answer with a 401 without acting on them
    refused: AtomicU64,
    /// the session tokens every request with is answered with a 401
    expired: Mutex<std::collections::HashSet<String>>,
    /// whether a session fetch is answered with a 401, as for a revoked device token
    revoked: std::sync::atomic::AtomicBool,
    /// how many session fetches to answer with a 503, as from a busy auth host
    busy_auth: AtomicU64,
    /// how many requests to act on and then fail at the transport, the answer lost
    lost_answers: AtomicU64,
    /// how many root writes to act on and then fail at the transport, the answer lost
    lost_root_answers: AtomicU64,
    /// how many blob reads to answer with only the first half of the blob
    truncated_reads: AtomicU64,
    /// blobs whose every read is answered with a 503
    refused_reads: Mutex<std::collections::HashSet<FileHash>>,
    /// blobs whose next read is answered with only the first half of the blob
    cut_reads: Mutex<std::collections::HashSet<FileHash>>,
    /// blobs whose reads wait unanswered until they are let go
    stalled_reads: Mutex<std::collections::HashSet<FileHash>>,
    /// what a root write that lost its race is answered with
    refusal: Mutex<Response>,
    /// the body the next device registration or session fetch is answered with
    auth_answer: Mutex<Option<Vec<u8>>>,
    /// how long a batch and a body take on the way, once set
    pace: Mutex<Option<(Duration, Duration)>>,
    /// each batch and body sent while paced, and each body answered
    paced: Mutex<Vec<String>>,
    /// how many batches to answer with one answer too few
    short_batches: AtomicU64,
}

/// an in-memory account, which every clone shares
#[derive(Debug, Clone)]
pub(crate) struct FakeCloud(Arc<Inner>);

impl FakeCloud {
    /// an empty account on the current schema
    pub(crate) fn new() -> Self {
        Self::with_schema(SchemaVersion::V4)
    }

    pub(crate) fn with_schema(schema: SchemaVersion) -> Self {
        let (root, blobs) = empty_root(schema);
        Self(Arc::new(Inner {
            account: Mutex::new(Account {
                blobs,
                root,
                generation: 1,
                schema,
                previous: None,
            }),
            traffic: Mutex::new(Traffic::default()),
            steal_races: AtomicU64::new(0),
            fail_next: AtomicU64::new(0),
            swallow_next: AtomicU64::new(0),
            stale_reads: AtomicU64::new(0),
            server_errors: AtomicU64::new(0),
            refused: AtomicU64::new(0),
            expired: Mutex::default(),
            revoked: std::sync::atomic::AtomicBool::new(false),
            busy_auth: AtomicU64::new(0),
            lost_answers: AtomicU64::new(0),
            lost_root_answers: AtomicU64::new(0),
            truncated_reads: AtomicU64::new(0),
            refused_reads: Mutex::default(),
            cut_reads: Mutex::default(),
            stalled_reads: Mutex::default(),
            refusal: Mutex::new(Response::new(
                412,
                b"{\"message\":\"precondition failed\"}\n".to_vec(),
            )),
            auth_answer: Mutex::default(),
            pace: Mutex::default(),
            paced: Mutex::default(),
            short_batches: AtomicU64::new(0),
        }))
    }

    /// make each batch take `batch` and each body `body` on the way, noting each in order
    pub(crate) fn pace(&self, batch: Duration, body: Duration) {
        *lock(&self.0.pace) = Some((batch, body));
    }

    /// what was sent and answered while paced, in order
    pub(crate) fn paced(&self) -> Vec<String> {
        lock(&self.0.paced).clone()
    }

    /// note `event` if the cloud is paced, and return how long a batch and a body take
    fn note_paced(&self, event: impl FnOnce() -> String) -> Option<(Duration, Duration)> {
        let pace = *lock(&self.0.pace);
        if pace.is_some() {
            lock(&self.0.paced).push(event());
        }
        pace
    }

    /// answer the next `count` batches with one answer too few
    pub(crate) fn answer_short(&self, count: u64) {
        self.0.short_batches.store(count, Ordering::SeqCst);
    }

    /// answer the next `count` root reads with the root before the latest move
    pub(crate) fn serve_stale_roots(&self, count: u64) {
        self.0.stale_reads.store(count, Ordering::SeqCst);
    }

    /// make the next `count` root writes lose, as though another client got there first
    pub(crate) fn steal_races(&self, count: u64) {
        self.0.steal_races.store(count, Ordering::SeqCst);
    }

    /// answer a root write that lost its race with `status` and `body` from here on
    pub(crate) fn refuse_races_with(&self, status: u16, body: &str) {
        *lock(&self.0.refusal) = Response::new(status, body.as_bytes().to_vec());
    }

    /// answer the next device registration or session fetch with `body`
    pub(crate) fn answer_auth_with(&self, body: &str) {
        *lock(&self.0.auth_answer) = Some(body.as_bytes().to_vec());
    }

    /// make the next `count` requests fail at the transport
    pub(crate) fn fail_requests(&self, count: u64) {
        self.0.fail_next.store(count, Ordering::SeqCst);
    }

    /// apply the next `count` root writes but report them as refused
    pub(crate) fn swallow_responses(&self, count: u64) {
        self.0.swallow_next.store(count, Ordering::SeqCst);
    }

    /// answer the next `count` requests with a 503, doing nothing
    pub(crate) fn server_errors(&self, count: u64) {
        self.0.server_errors.store(count, Ordering::SeqCst);
    }

    /// answer the next `count` requests with a 401, as for a session that has expired
    pub(crate) fn refuse_sessions(&self, count: u64) {
        self.0.refused.store(count, Ordering::SeqCst);
    }

    /// answer every request that sends the session token `token` with a 401, as it expired
    pub(crate) fn expire_session(&self, token: &str) {
        lock(&self.0.expired).insert(token.to_owned());
    }

    /// answer every session fetch with a 401, as for a device token that was revoked
    pub(crate) fn revoke_device(&self) {
        self.0.revoked.store(true, Ordering::SeqCst);
    }

    /// answer the next `count` session fetches with a 503
    pub(crate) fn busy_auth(&self, count: u64) {
        self.0.busy_auth.store(count, Ordering::SeqCst);
    }

    /// act on the next `count` requests and then fail each at the transport
    pub(crate) fn lose_answers(&self, count: u64) {
        self.0.lost_answers.store(count, Ordering::SeqCst);
    }

    /// act on the next `count` root writes and then fail each at the transport
    pub(crate) fn lose_root_write_answers(&self, count: u64) {
        self.0.lost_root_answers.store(count, Ordering::SeqCst);
    }

    /// answer the next `count` blob reads with a 200 and only the first half of the blob
    pub(crate) fn truncate_reads(&self, count: u64) {
        self.0.truncated_reads.store(count, Ordering::SeqCst);
    }

    /// answer every read of the blob `hash` with a 503, as a server failing one file would
    pub(crate) fn refuse_reads_of(&self, hash: FileHash) {
        lock(&self.0.refused_reads).insert(hash);
    }

    /// answer the reads of the blob `hash` again, after [`refuse_reads_of`](Self::refuse_reads_of)
    pub(crate) fn allow_reads_of(&self, hash: FileHash) {
        lock(&self.0.refused_reads).remove(&hash);
    }

    /// leave every read of the blob `hash` unanswered until [`let_go`](Self::let_go)
    pub(crate) fn stall_reads_of(&self, hash: FileHash) {
        lock(&self.0.stalled_reads).insert(hash);
    }

    /// answer the reads of the blob `hash` that [`stall_reads_of`](Self::stall_reads_of) held
    pub(crate) fn let_go(&self, hash: FileHash) {
        lock(&self.0.stalled_reads).remove(&hash);
    }

    /// answer the next read of the blob `hash` with a 200 and only its first half
    pub(crate) fn truncate_next_read_of(&self, hash: FileHash) {
        lock(&self.0.cut_reads).insert(hash);
    }

    pub(crate) fn traffic(&self) -> Traffic {
        lock(&self.0.traffic).clone()
    }

    /// every item in the account, as `(id, visible name, parent)`
    pub(crate) fn items(&self) -> Vec<(String, String, Parent)> {
        let account = lock(&self.0.account);
        let index = parse_index(&text_of(&account, account.root)).expect("a readable root index");
        let mut items: Vec<(String, String, Parent)> = index
            .entries
            .iter()
            .map(|entry| {
                let metadata = read_metadata(&account, entry);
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
        let account = lock(&self.0.account);
        let text = text_of(&account, account.root);
        text.lines().skip(2).map(str::to_owned).collect()
    }

    /// the lines of an item's index after its header, as the account holds them
    pub(crate) fn item_lines(&self, id: &str) -> Vec<String> {
        let entry = self.entry(id).expect("an item of the account");
        let account = lock(&self.0.account);
        let text = text_of(&account, entry.hash);
        let header = if text.starts_with("3\n") { 1 } else { 2 };
        text.lines().skip(header).map(str::to_owned).collect()
    }

    /// add a line to the root index that names a blob and no item, and return the line
    pub(crate) fn insert_root_line(&self, name: &str, bytes: Vec<u8>) -> String {
        let mut account = lock(&self.0.account);
        let added = store(&mut account, name, bytes);
        let mut entries = parse_index(&text_of(&account, account.root))
            .expect("a readable root index")
            .entries;
        entries.push(added.clone());
        let (root, bytes) =
            serialize_index(crate::raw::index::ROOT_LIST, &entries, SchemaVersion::V4);
        account.blobs.insert(root.hash, bytes);
        account.move_root(root.hash);
        format!("{}:0:{name}:0:{}", added.hash, added.size)
    }

    /// replace the root index with `bytes`, whatever they say
    pub(crate) fn set_root_index(&self, bytes: Vec<u8>) {
        let mut account = lock(&self.0.account);
        let hash = FileHash::of(&bytes);
        account.blobs.insert(hash, bytes);
        account.move_root(hash);
    }

    /// replace an item's index with `bytes`, whatever they say, and return the item's hash
    pub(crate) fn set_item_index(&self, id: &str, bytes: Vec<u8>) -> FileHash {
        let mut account = lock(&self.0.account);
        let hash = FileHash::of(&bytes);
        account.blobs.insert(hash, bytes);
        let mut entries = parse_index(&text_of(&account, account.root))
            .expect("a readable root index")
            .entries;
        let entry = entries
            .iter_mut()
            .find(|entry| entry.name == id)
            .expect("an item of the account");
        entry.hash = hash;
        let (root, bytes) =
            serialize_index(crate::raw::index::ROOT_LIST, &entries, SchemaVersion::V4);
        account.blobs.insert(root.hash, bytes);
        account.move_root(root.hash);
        hash
    }

    /// the root index's entry for one item
    pub(crate) fn entry(&self, id: &str) -> Option<IndexEntry> {
        let account = lock(&self.0.account);
        let index = parse_index(&text_of(&account, account.root)).ok()?;
        index.entries.into_iter().find(|entry| entry.name == id)
    }

    pub(crate) fn metadata(&self, id: &str) -> Option<Metadata> {
        let account = lock(&self.0.account);
        let index = parse_index(&text_of(&account, account.root)).ok()?;
        let entry = index.entries.iter().find(|entry| entry.name == id)?;
        Some(read_metadata(&account, entry))
    }

    /// whether every blob the account's indexes name is stored
    pub(crate) fn is_whole(&self) -> bool {
        let account = lock(&self.0.account);
        let Ok(root) = parse_index(&text_of(&account, account.root)) else {
            return false;
        };
        root.entries.iter().all(|entry| {
            account.blobs.contains_key(&entry.hash)
                && parse_index(&text_of(&account, entry.hash)).is_ok_and(|index| {
                    index
                        .entries
                        .iter()
                        .all(|file| account.blobs.contains_key(&file.hash))
                })
        })
    }

    /// whether every item's parent is an item, the root or the trash
    pub(crate) fn has_no_dangling_parents(&self) -> bool {
        let known: Vec<String> = self.items().into_iter().map(|(id, _, _)| id).collect();
        self.items().iter().all(|(_, _, parent)| match parent {
            Parent::Root | Parent::Trash => true,
            Parent::Folder(folder) => known.iter().any(|id| id == folder.text().as_str()),
        })
    }

    /// add a folder as though another client had, which moves the generation
    pub(crate) fn insert_item(&self, id: &str, visible_name: &str, parent: Parent) -> FileHash {
        let mut account = lock(&self.0.account);
        let metadata = Metadata::new_item_at(visible_name, parent, ItemKind::Folder, 1_000);
        let content = FolderContent::from_fields(FolderFields {
            tags: Some(Tags::default()),
            extra: Map::new(),
        });
        let files = vec![
            store(&mut account, &format!("{id}.metadata"), metadata.to_bytes()),
            store(&mut account, &format!("{id}.content"), content.to_bytes()),
        ];
        commit_item(&mut account, id, &files)
    }

    /// add a folder with no `.content`, as the tablet leaves one it never tagged
    pub(crate) fn insert_bare_folder(&self, id: &str, visible_name: &str) -> FileHash {
        let mut account = lock(&self.0.account);
        let metadata = Metadata::new_item_at(visible_name, Parent::Root, ItemKind::Folder, 1_000);
        let files = vec![store(
            &mut account,
            &format!("{id}.metadata"),
            metadata.to_bytes(),
        )];
        commit_item(&mut account, id, &files)
    }

    /// give a folder at the root `content` as its `.content`, as though the tablet had
    pub(crate) fn give_folder_content(
        &self,
        id: &str,
        visible_name: &str,
        content: &serde_json::Value,
    ) {
        let mut account = lock(&self.0.account);
        let metadata = Metadata::new_item_at(visible_name, Parent::Root, ItemKind::Folder, 2_000);
        let files = vec![
            store(&mut account, &format!("{id}.metadata"), metadata.to_bytes()),
            store_json(&mut account, &format!("{id}.content"), content),
        ];
        commit_item(&mut account, id, &files);
    }

    /// rewrite one item's metadata as though the tablet had, which moves the generation
    pub(crate) fn edit_metadata(&self, id: &str, edit: impl FnOnce(&mut MetadataFields)) {
        let mut account = lock(&self.0.account);
        let index = parse_index(&text_of(&account, account.root)).expect("a readable root index");
        let entry = index
            .entries
            .iter()
            .find(|entry| entry.name == id)
            .expect("an item to edit")
            .clone();
        let mut files = parse_index(&text_of(&account, entry.hash))
            .expect("a readable item index")
            .entries;
        let position = files
            .iter()
            .position(|file| file.name.ends_with(".metadata"))
            .expect("an item with metadata");
        let mut metadata: MetadataFields =
            serde_json::from_str(&text_of(&account, files[position].hash)).expect("metadata");
        edit(&mut metadata);
        let name = files[position].name.clone();
        files[position] = store_json(&mut account, &name, &metadata);
        commit_item(&mut account, id, &files);
    }

    /// add a document with a body, as though it had been uploaded elsewhere
    pub(crate) fn insert_document(&self, id: &str, visible_name: &str, body: &[u8]) -> FileHash {
        let mut account = lock(&self.0.account);
        let metadata = Metadata::new_item_at(visible_name, Parent::Root, ItemKind::Document, 1_000);
        let files = vec![
            store(&mut account, &format!("{id}.metadata"), metadata.to_bytes()),
            store(
                &mut account,
                &format!("{id}.content"),
                pdf_content(body.len()).to_bytes(),
            ),
            store(&mut account, &format!("{id}.pdf"), body.to_vec()),
        ];
        commit_item(&mut account, id, &files)
    }

    /// add an item with metadata a test chose, e.g. a template or a tombstone
    ///
    /// A template gets the `.content` stub and the `.template` definition the account
    /// holds, and any other item a pdf's `.content`.
    pub(crate) fn insert_raw(&self, id: &str, metadata: &Metadata) -> FileHash {
        let mut account = lock(&self.0.account);
        let mut files = vec![store(
            &mut account,
            &format!("{id}.metadata"),
            metadata.to_bytes(),
        )];
        if metadata.kind() == ItemKind::Template {
            let definition = Template::new(metadata.name(), Orientation::Portrait);
            files.extend([
                store(
                    &mut account,
                    &format!("{id}.content"),
                    TEMPLATE_STUB.to_vec(),
                ),
                store(
                    &mut account,
                    &format!("{id}.template"),
                    definition.to_bytes(),
                ),
            ]);
        } else {
            files.push(store(
                &mut account,
                &format!("{id}.content"),
                pdf_content(0).to_bytes(),
            ));
        }
        commit_item(&mut account, id, &files)
    }

    /// rewrite one item's `.content` as though the tablet had, which moves the generation
    pub(crate) fn edit_content(&self, id: &str, edit: impl FnOnce(&mut serde_json::Value)) {
        let mut account = lock(&self.0.account);
        let index = parse_index(&text_of(&account, account.root)).expect("a readable root index");
        let entry = index
            .entries
            .iter()
            .find(|entry| entry.name == id)
            .expect("an item to edit")
            .clone();
        let mut files = parse_index(&text_of(&account, entry.hash))
            .expect("a readable item index")
            .entries;
        let position = files
            .iter()
            .position(|file| file.name.ends_with(".content"))
            .expect("an item with content");
        let mut content: serde_json::Value =
            serde_json::from_str(&text_of(&account, files[position].hash)).expect("content");
        edit(&mut content);
        let name = files[position].name.clone();
        files[position] = store_json(&mut account, &name, &content);
        commit_item(&mut account, id, &files);
    }

    /// drop the file ending in `suffix` from one item, as a half-written upload leaves it
    pub(crate) fn remove_file(&self, id: &str, suffix: &str) {
        let mut account = lock(&self.0.account);
        let index = parse_index(&text_of(&account, account.root)).expect("a readable root index");
        let entry = index
            .entries
            .iter()
            .find(|entry| entry.name == id)
            .expect("an item to damage")
            .clone();
        let mut files = parse_index(&text_of(&account, entry.hash))
            .expect("a readable item index")
            .entries;
        files.retain(|file| !file.name.ends_with(suffix));
        commit_item(&mut account, id, &files);
    }

    /// add an item made of exactly the files a test chose, named in full
    pub(crate) fn insert_files(&self, id: &str, files: &[(String, Vec<u8>)]) -> FileHash {
        let mut account = lock(&self.0.account);
        let entries: Vec<IndexEntry> = files
            .iter()
            .map(|(name, bytes)| store(&mut account, name, bytes.clone()))
            .collect();
        commit_item(&mut account, id, &entries)
    }

    /// one of an item's files, named in full, or `None` if the item has no such file
    pub(crate) fn file(&self, id: &str, name: &str) -> Option<Vec<u8>> {
        let account = lock(&self.0.account);
        let index = parse_index(&text_of(&account, account.root)).ok()?;
        let entry = index.entries.iter().find(|entry| entry.name == id)?;
        let files = parse_index(&text_of(&account, entry.hash)).ok()?;
        let file = files.entries.iter().find(|file| file.name == name)?;
        account.blobs.get(&file.hash).cloned()
    }

    /// write one of an item's files, dating the item `last_modified`
    pub(crate) fn put_file(&self, id: &str, name: &str, bytes: Vec<u8>, last_modified: u64) {
        let mut account = lock(&self.0.account);
        let index = parse_index(&text_of(&account, account.root)).expect("a readable root index");
        let entry = index
            .entries
            .iter()
            .find(|entry| entry.name == id)
            .expect("an item to write to")
            .clone();
        let mut files = parse_index(&text_of(&account, entry.hash))
            .expect("a readable item index")
            .entries;
        let written = store(&mut account, name, bytes);
        match files.iter().position(|file| file.name == name) {
            Some(position) => files[position] = written,
            None => files.push(written),
        }
        let position = files
            .iter()
            .position(|file| file.name.ends_with(".metadata"))
            .expect("an item with metadata");
        let mut metadata: MetadataFields =
            serde_json::from_str(&text_of(&account, files[position].hash)).expect("metadata");
        metadata.last_modified = last_modified;
        let metadata_name = files[position].name.clone();
        files[position] = store_json(&mut account, &metadata_name, &metadata);
        commit_item(&mut account, id, &files);
    }

    /// forget a blob, as though the account had collected it
    pub(crate) fn drop_blob(&self, hash: FileHash) {
        lock(&self.0.account).blobs.remove(&hash);
    }

    /// mark an item deleted and parentless
    pub(crate) fn mark_deleted(&self, id: &str) {
        self.edit_metadata(id, |metadata| {
            metadata.deleted = Some(true);
            metadata.parent = Parent::Root;
        });
    }

    /// remove an item as though another client had trashed it for good
    pub(crate) fn remove_item(&self, id: &str) {
        let mut account = lock(&self.0.account);
        let mut entries = parse_index(&text_of(&account, account.root))
            .expect("a readable root index")
            .entries;
        entries.retain(|entry| entry.name != id);
        let (root, bytes) =
            serialize_index(crate::raw::index::ROOT_LIST, &entries, SchemaVersion::V4);
        account.blobs.insert(root.hash, bytes);
        account.move_root(root.hash);
    }

    fn answer(&self, request: &Request) -> Response {
        let mut account = lock(&self.0.account);
        let mut traffic = lock(&self.0.traffic);
        let Some(route) = Route::of(&request.url) else {
            return Response::new(404, format!("no route for {}", request.url).into_bytes());
        };
        if let Some(refusal) = route.refusal(request) {
            return refusal;
        }
        if route == Route::Session {
            traffic.session_fetches += 1;
            if self.0.revoked.load(Ordering::SeqCst) {
                return Response::new(401, b"device token revoked".to_vec());
            }
            if take_one(&self.0.busy_auth) {
                return Response::new(503, b"busy".to_vec());
            }
        } else if bearer(request).is_some_and(|token| lock(&self.0.expired).contains(token)) {
            return Response::new(401, b"token expired".to_vec());
        }
        match route {
            Route::RootRead => {
                traffic.root_reads += 1;
                let late = take_one(&self.0.stale_reads);
                let (hash, generation) = match (late, account.previous) {
                    (true, Some(previous)) => previous,
                    _ => (account.root, account.generation),
                };
                json_response(&json!({
                    "hash": hash.to_string(),
                    "generation": generation,
                    "schemaVersion": u32::from(account.schema),
                }))
            }
            Route::RootWrite => {
                traffic.root_writes += 1;
                self.write_root(&mut account, request)
            }
            Route::Blob(hash) if request.method == Method::Get => {
                self.read_blob(&account, &mut traffic, request, hash)
            }
            Route::Blob(hash) => {
                traffic.blob_writes += 1;
                // keyed by the url, as the real store is: a schema 3 index is not named by its digest
                account.blobs.insert(hash, body_of(request).to_vec());
                Response::new(200, Vec::new())
            }
            Route::Ingest => {
                let id = format!("11111111-2222-3333-4444-{:012x}", account.blobs.len());
                let hash = ingest(&mut account, &id, body_of(request));
                json_response(&json!({ "docID": id, "hash": hash.to_string() }))
            }
            Route::Register => Response::new(200, self.auth_answer_or(DEVICE_TOKEN)),
            Route::Session => Response::new(200, self.auth_answer_or(SESSION)),
        }
    }

    /// the body set for the next auth answer, or `usual`
    fn auth_answer_or(&self, usual: &str) -> Vec<u8> {
        lock(&self.0.auth_answer)
            .take()
            .unwrap_or_else(|| usual.as_bytes().to_vec())
    }

    fn write_root(&self, account: &mut Account, request: &Request) -> Response {
        let Some((hash, sent)) = root_write(body_of(request)) else {
            return bad_request("not a root write");
        };
        let stolen = take_one(&self.0.steal_races);
        if stolen {
            account.generation += 1;
        }
        if stolen || sent != account.generation {
            lock(&self.0.refusal).clone()
        } else if account.blobs.contains_key(&hash) {
            account.move_root(hash);
            if take_one(&self.0.swallow_next) {
                lock(&self.0.refusal).clone()
            } else {
                json_response(&json!({
                    "hash": hash.to_string(),
                    "generation": account.generation,
                }))
            }
        } else {
            bad_request("the root names a blob that was never sent")
        }
    }

    fn read_blob(
        &self,
        account: &Account,
        traffic: &mut Traffic,
        request: &Request,
        hash: FileHash,
    ) -> Response {
        traffic.blob_reads += 1;
        if lock(&self.0.refused_reads).contains(&hash) {
            return Response::new(503, b"service unavailable".to_vec());
        }
        // the real store refuses the ranges tried on it, whether or not it holds the blob
        if request.header("Range").is_some() {
            return Response::new(416, br#"{"message":"invalid range request"}"#.to_vec());
        }
        let truncated = lock(&self.0.cut_reads).remove(&hash) || take_one(&self.0.truncated_reads);
        let Some(bytes) = account.blobs.get(&hash) else {
            return Response::new(404, br#"{"message":"file not found"}"#.to_vec());
        };
        let kept = if truncated {
            bytes.len() / 2
        } else {
            bytes.len()
        };
        if !request.status_only {
            traffic.blob_bytes_read += kept;
        }
        Response::new(200, bytes[..kept].to_vec())
    }
}

/// the device token every registration is answered with, a jwt of
/// `{"device-id":"a-device","auth0-userid":"auth0|an-account"}`
pub(crate) const DEVICE_TOKEN: &str =
    "a.eyJkZXZpY2UtaWQiOiJhLWRldmljZSIsImF1dGgwLXVzZXJpZCI6ImF1dGgwfGFuLWFjY291bnQifQ.device";

/// what a request asks of the account
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Route {
    RootRead,
    RootWrite,
    Blob(FileHash),
    Ingest,
    Register,
    Session,
}

impl Route {
    /// the route a url names, or `None` where the cloud has none
    fn of(url: &str) -> Option<Self> {
        if let Some(path) = url.strip_prefix(RAW_HOST) {
            match path {
                "/sync/v4/root" => Some(Self::RootRead),
                "/sync/v3/root" => Some(Self::RootWrite),
                _ => path
                    .strip_prefix("/sync/v3/files/")
                    .and_then(|hex| FileHash::parse(hex).ok())
                    .map(Self::Blob),
            }
        } else if let Some(path) = url.strip_prefix(UPLOAD_HOST) {
            (path == "/doc/v2/files").then_some(Self::Ingest)
        } else {
            match url.strip_prefix(AUTH_HOST) {
                Some("/token/json/2/device/new") => Some(Self::Register),
                Some("/token/json/2/user/new") => Some(Self::Session),
                _ => None,
            }
        }
    }

    fn takes(self, method: Method) -> bool {
        match self {
            Self::RootRead => method == Method::Get,
            Self::RootWrite => method == Method::Put,
            Self::Blob(_) => matches!(method, Method::Get | Method::Put),
            Self::Ingest | Self::Register | Self::Session => method == Method::Post,
        }
    }

    /// whether `request` proves what the route asks: nothing yet, a device, or a session
    fn authorizes(self, request: &Request) -> bool {
        match (self, bearer(request)) {
            (Self::Register, Some(token)) => token.is_empty(),
            (Self::Session, Some(token)) => token == DEVICE_TOKEN,
            (_, Some(token)) => !token.is_empty() && token != DEVICE_TOKEN,
            (_, None) => false,
        }
    }

    /// what the cloud answers a request it will not act on, or `None` for one it will
    fn refusal(self, request: &Request) -> Option<Response> {
        if !self.takes(request.method) {
            Some(Response::new(405, b"method not allowed".to_vec()))
        } else if !self.authorizes(request) {
            Some(Response::new(401, b"unauthorized".to_vec()))
        } else {
            match self {
                Self::Blob(hash) if request.method == Method::Put => {
                    blob_write_refusal(hash, request)
                }
                Self::Ingest => (!is_ingestion(request))
                    .then(|| bad_request("not an upload to the ingestion endpoint")),
                Self::Register => {
                    (!is_registration(body_of(request))).then(|| bad_request("not a registration"))
                }
                _ => None,
            }
        }
    }
}

fn bad_request(message: &str) -> Response {
    Response::new(400, message.as_bytes().to_vec())
}

/// the token of a request's one authorization header, empty for a bare `Bearer`
fn bearer(request: &Request) -> Option<&str> {
    let mut values = request
        .headers
        .iter()
        .filter(|(name, _)| name.eq_ignore_ascii_case("authorization"))
        .map(|(_, value)| &**value);
    let value = values.next()?;
    if values.next().is_some() {
        None
    } else if value == "Bearer" {
        Some("")
    } else {
        value
            .strip_prefix("Bearer ")
            .filter(|token| !token.is_empty() && !token.contains(char::is_whitespace))
    }
}

/// why a blob write is refused, if it is: its name, its checksum, or the hash in its url
fn blob_write_refusal(hash: FileHash, request: &Request) -> Option<Response> {
    let body = body_of(request);
    let file_name = request.header("rm-filename").unwrap_or_default();
    let is_index = body.starts_with(b"3\n") || body.starts_with(b"4\n");
    let address = std::str::from_utf8(body)
        .ok()
        .and_then(schema3_address)
        .unwrap_or_else(|| FileHash::of(body));
    // the real store refuses an index sent under any name but its .docSchema one
    if file_name.is_empty() || (is_index && !file_name.ends_with(".docSchema")) {
        Some(bad_request("unexpected 'rm-filename' http header"))
    } else if request.header("x-goog-hash") != Some(&BodyHashes::of(body).crc32c_header()) {
        Some(bad_request("the checksum is not the body's"))
    } else if address == hash {
        None
    } else {
        Some(bad_request("the url does not name the body"))
    }
}

/// the hash and generation of a root write that also says whether to tell other devices
fn root_write(body: &[u8]) -> Option<(FileHash, u64)> {
    let body: serde_json::Value = serde_json::from_slice(body).ok()?;
    body["broadcast"].as_bool()?;
    let hash = FileHash::parse(body["hash"].as_str()?).ok()?;
    Some((hash, body["generation"].as_u64()?))
}

/// whether `request` carries what the ingestion endpoint reads a file's kind and name from
fn is_ingestion(request: &Request) -> bool {
    let named = request
        .header("rm-meta")
        .and_then(|meta| STANDARD.decode(meta).ok())
        .and_then(|meta| serde_json::from_slice::<serde_json::Value>(&meta).ok())
        .is_some_and(|meta| meta["file_name"].is_string());
    let filled = |name: &str| request.header(name).is_some_and(|value| !value.is_empty());
    named && filled("content-type") && filled("rm-source")
}

/// whether `body` registers a device: a connect code, a description and an id
fn is_registration(body: &[u8]) -> bool {
    serde_json::from_slice::<serde_json::Value>(body).is_ok_and(|body| {
        ["code", "deviceDesc", "deviceID"]
            .iter()
            .all(|field| body[*field].as_str().is_some_and(|text| !text.is_empty()))
    })
}

/// what a fake transport reports when told to fail
#[derive(Debug)]
pub(crate) struct Unreachable;

impl std::fmt::Display for Unreachable {
    fn fmt(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        formatter.write_str("the fake cloud was told to be unreachable")
    }
}

impl std::error::Error for Unreachable {}

impl FakeCloud {
    /// one request, as the network would treat it: failed, refused, or answered
    async fn send(&self, request: &Request) -> Result<Response, Unreachable> {
        YieldNow::new().await;
        while lock(&self.0.stalled_reads)
            .iter()
            .any(|hash| request.url.contains(&hash.to_string()))
        {
            YieldNow::new().await;
        }
        if !request.retryable {
            lock(&self.0.traffic).once.push(request.url.clone());
        }
        if take_one(&self.0.fail_next) {
            return Err(Unreachable);
        }
        if take_one(&self.0.server_errors) {
            return Ok(Response::new(503, b"service unavailable".to_vec()));
        }
        if take_one(&self.0.refused) {
            return Ok(Response::new(401, b"token expired".to_vec()));
        }
        let mut response = self.answer(request);
        if request.status_only {
            response.body = Bytes::new();
        }
        let root_write = Route::of(&request.url) == Some(Route::RootWrite);
        if take_one(&self.0.lost_answers) || (root_write && take_one(&self.0.lost_root_answers)) {
            Err(Unreachable)
        } else {
            Ok(response)
        }
    }

    fn crossed(&self) {
        lock(&self.0.traffic).crossings += 1;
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
}

impl TestState {
    /// a state holding `saved`
    pub(crate) fn holding(saved: crate::platform::SavedState) -> Self {
        Self {
            saved: crate::platform::MemoryState::holding(saved),
            ..Self::default()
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
        self.write()?;
        self.saved.append(records).await
    }

    async fn replace(&self, snapshot: Bytes) -> Result<(), Unreachable> {
        self.write()?;
        self.saved.replace(snapshot).await
    }

    async fn load(&self) -> Result<crate::platform::SavedState, Unreachable> {
        self.saved.load().await
    }

    async fn clear(&self) -> Result<(), Unreachable> {
        self.write()?;
        self.saved.clear().await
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
        }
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
        lock(&self.cloud.0.traffic).batches.push(requests.len());
        let mut answers = Vec::with_capacity(requests.len());
        for request in requests {
            answers.push(self.cloud.send(request).await.map(HashedResponse::of));
        }
        if take_one(&self.cloud.0.short_batches) {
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
}

/// whether a countdown had any left, taking one if so
fn take_one(counter: &AtomicU64) -> bool {
    counter
        .try_update(Ordering::SeqCst, Ordering::SeqCst, |left| {
            left.checked_sub(1)
        })
        .is_ok()
}

fn empty_root(schema: SchemaVersion) -> (FileHash, HashMap<FileHash, Vec<u8>>) {
    let (entry, bytes) = serialize_index(crate::raw::index::ROOT_LIST, &[], schema);
    (entry.hash, HashMap::from([(entry.hash, bytes)]))
}

fn text_of(account: &Account, hash: FileHash) -> String {
    account
        .blobs
        .get(&hash)
        .map_or_default(|bytes| String::from_utf8_lossy(bytes).into_owned())
}

fn read_metadata(account: &Account, entry: &IndexEntry) -> Metadata {
    let index = parse_index(&text_of(account, entry.hash)).expect("a readable item index");
    let file = index
        .find_suffix(".metadata")
        .expect("an item with metadata");
    Metadata::parse(text_of(account, file.hash).as_bytes()).expect("readable metadata")
}

fn store(account: &mut Account, id: &str, bytes: Vec<u8>) -> IndexEntry {
    let hash = FileHash::of(&bytes);
    let size = bytes.len() as u64;
    account.blobs.insert(hash, bytes);
    IndexEntry {
        kind: IndexEntryKind::File,
        hash,
        name: id.to_owned(),
        subfiles: 0,
        size,
    }
}

/// the `.content` the account gives a template, which holds no fields
pub(crate) const TEMPLATE_STUB: &[u8] = b"null";

fn store_json(account: &mut Account, id: &str, value: &impl serde::Serialize) -> IndexEntry {
    let bytes = serde_json::to_vec(value).expect("a serializable wire type");
    store(account, id, bytes)
}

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

/// build a document the way the ingestion endpoint does, server-side
fn ingest(account: &mut Account, id: &str, body: &[u8]) -> FileHash {
    let metadata = Metadata::new_item_at("uploaded", Parent::Root, ItemKind::Document, 1_000);
    let files = vec![
        store(account, &format!("{id}.metadata"), metadata.to_bytes()),
        store(
            account,
            &format!("{id}.content"),
            pdf_content(body.len()).to_bytes(),
        ),
        store(account, &format!("{id}.pdf"), body.to_vec()),
    ];
    commit_item(account, id, &files)
}

/// splice an item's files into the account under `id`, moving the generation
fn commit_item(account: &mut Account, id: &str, files: &[IndexEntry]) -> FileHash {
    let schema = account.schema;
    let (entry, bytes) = serialize_index(id, files, schema);
    account.blobs.insert(entry.hash, bytes);

    let mut entries = parse_index(&text_of(account, account.root))
        .expect("a readable root index")
        .entries;
    entries.retain(|existing| existing.name != id);
    entries.push(entry.clone());
    let (root, bytes) = serialize_index(crate::raw::index::ROOT_LIST, &entries, SchemaVersion::V4);
    account.blobs.insert(root.hash, bytes);
    account.move_root(root.hash);
    entry.hash
}

fn json_response(value: &serde_json::Value) -> Response {
    Response::new(200, value.to_string().into_bytes())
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
    crate::ClientOptions {
        auth_host: AUTH_HOST.into(),
        raw_host: RAW_HOST.into(),
        upload_host: UPLOAD_HOST.into(),
        ..crate::ClientOptions::default()
    }
}

/// the bytes a request carries, or none
fn body_of(request: &Request) -> &[u8] {
    request.body.as_deref().unwrap_or_default()
}

#[cfg(test)]
mod tests {
    use super::{AUTH_HOST, DEVICE_TOKEN, FakeCloud, RAW_HOST, TestEnv, UPLOAD_HOST};
    use crate::entities::FileHash;
    use crate::platform::{BodyHashes, Method, Platform as _, Request};
    use crate::raw::index::serialize_index;
    use crate::raw::{IndexEntry, IndexEntryKind, SchemaVersion};
    use bytes::Bytes;
    use serde_json::json;
    use std::sync::Arc;

    const SESSION: &str = "Bearer a-session";

    fn request(
        method: Method,
        url: String,
        headers: &[(&'static str, &str)],
        body: Option<&[u8]>,
    ) -> Request {
        let headers = headers
            .iter()
            .map(|(name, value)| (*name, Arc::from(*value)))
            .collect();
        Request::new(method, url, headers, body.map(Bytes::copy_from_slice))
    }

    /// `request` with its header `name` replaced by `value`, or dropped
    fn with_header(mut request: Request, name: &'static str, value: Option<&str>) -> Request {
        request
            .headers
            .retain(|(held, _)| !held.eq_ignore_ascii_case(name));
        if let Some(value) = value {
            request.headers.push((name, Arc::from(value)));
        }
        request
    }

    fn with_method(mut request: Request, method: Method) -> Request {
        request.method = method;
        request
    }

    fn blob_url(hash: FileHash) -> String {
        format!("{RAW_HOST}/sync/v3/files/{hash}")
    }

    /// a write of `body` as the file `name`, under the hash `address`
    fn blob_write(address: FileHash, name: &str, body: &[u8]) -> Request {
        request(
            Method::Put,
            blob_url(address),
            &[
                ("Authorization", SESSION),
                ("rm-filename", name),
                ("x-goog-hash", &BodyHashes::of(body).crc32c_header()),
            ],
            Some(body),
        )
    }

    fn blob_read(hash: FileHash) -> Request {
        request(
            Method::Get,
            blob_url(hash),
            &[("Authorization", SESSION), ("rm-filename", "a.pdf")],
            None,
        )
    }

    fn root_read() -> Request {
        request(
            Method::Get,
            format!("{RAW_HOST}/sync/v4/root"),
            &[("Authorization", SESSION)],
            None,
        )
    }

    /// the account's root hash, as hex, and its generation
    fn root_of(cloud: &FakeCloud) -> (String, u64) {
        let answer: serde_json::Value =
            serde_json::from_slice(&cloud.answer(&root_read()).body).unwrap();
        (
            answer["hash"].as_str().unwrap().to_owned(),
            answer["generation"].as_u64().unwrap(),
        )
    }

    fn root_write(body: &serde_json::Value) -> Request {
        request(
            Method::Put,
            format!("{RAW_HOST}/sync/v3/root"),
            &[("Authorization", SESSION)],
            Some(body.to_string().as_bytes()),
        )
    }

    /// a root write that moves the account to the root it already has
    fn current_root_write(cloud: &FakeCloud) -> Request {
        let (hash, generation) = root_of(cloud);
        root_write(&json!({ "hash": hash, "generation": generation, "broadcast": true }))
    }

    fn ingestion() -> Request {
        let meta = crate::hash::base64(json!({ "file_name": "a.pdf" }).to_string().as_bytes());
        request(
            Method::Post,
            format!("{UPLOAD_HOST}/doc/v2/files"),
            &[
                ("Authorization", SESSION),
                ("Content-Type", "application/pdf"),
                ("rm-meta", &meta),
                ("rm-source", "RoR-Browser"),
            ],
            Some(b"%PDF"),
        )
    }

    fn registration() -> Request {
        let body =
            json!({ "code": "abcdefgh", "deviceDesc": "desktop-linux", "deviceID": "an-id" });
        request(
            Method::Post,
            format!("{AUTH_HOST}/token/json/2/device/new"),
            &[("Authorization", "Bearer")],
            Some(body.to_string().as_bytes()),
        )
    }

    fn session_fetch() -> Request {
        request(
            Method::Post,
            format!("{AUTH_HOST}/token/json/2/user/new"),
            &[("Authorization", &format!("Bearer {DEVICE_TOKEN}"))],
            Some(b""),
        )
    }

    /// one request of each kind the account acts on once a session is proved
    fn session_requests(cloud: &FakeCloud) -> Vec<Request> {
        let body = b"%PDF";
        vec![
            root_read(),
            current_root_write(cloud),
            blob_write(FileHash::of(body), "a.pdf", body),
            blob_read(FileHash::of(body)),
            ingestion(),
        ]
    }

    #[test]
    fn a_request_that_proves_no_session_is_refused() {
        let cloud = FakeCloud::new();
        let device = format!("Bearer {DEVICE_TOKEN}");
        for sent in session_requests(&cloud) {
            assert_eq!(cloud.answer(&sent).status, 200, "{}", sent.url);
            for wrong in [
                None,
                Some(""),
                Some("Bearer"),
                Some("Bearer "),
                Some("a-session"),
                Some("Basic a-session"),
                Some("Bearer a session"),
                Some(device.as_str()),
            ] {
                let refused = with_header(sent.clone(), "Authorization", wrong);
                assert_eq!(
                    cloud.answer(&refused).status,
                    401,
                    "{wrong:?} to {}",
                    sent.url
                );
            }
            let mut twice = sent.clone();
            twice.headers.push(("authorization", Arc::from(SESSION)));
            assert_eq!(cloud.answer(&twice).status, 401, "twice to {}", sent.url);
        }
    }

    #[test]
    fn a_registration_carries_a_bare_bearer_and_names_its_device() {
        let cloud = FakeCloud::new();
        assert_eq!(cloud.answer(&registration()).status, 200);
        for wrong in [None, Some(SESSION), Some("bearer")] {
            let refused = with_header(registration(), "Authorization", wrong);
            assert_eq!(cloud.answer(&refused).status, 401, "{wrong:?}");
        }
        for missing in ["code", "deviceDesc", "deviceID"] {
            let mut body: serde_json::Value =
                serde_json::from_slice(&registration().body.unwrap()).unwrap();
            body.as_object_mut().unwrap().remove(missing);
            let mut refused = registration();
            refused.body = Some(Bytes::from(body.to_string()));
            assert_eq!(cloud.answer(&refused).status, 400, "without {missing}");
        }
    }

    #[test]
    fn a_session_is_given_only_for_a_device_token() {
        let cloud = FakeCloud::new();
        assert_eq!(cloud.answer(&session_fetch()).status, 200);
        for wrong in [None, Some("Bearer"), Some(DEVICE_TOKEN)] {
            let refused = with_header(session_fetch(), "Authorization", wrong);
            assert_eq!(cloud.answer(&refused).status, 401, "{wrong:?}");
        }
    }

    #[test]
    fn a_method_a_route_does_not_take_is_answered_405() {
        let cloud = FakeCloud::new();
        let body = b"%PDF";
        for (sent, wrong) in [
            (root_read(), Method::Put),
            (root_read(), Method::Post),
            (current_root_write(&cloud), Method::Get),
            (current_root_write(&cloud), Method::Post),
            (blob_write(FileHash::of(body), "a.pdf", body), Method::Post),
            (ingestion(), Method::Put),
            (registration(), Method::Get),
            (session_fetch(), Method::Get),
        ] {
            let refused = with_method(sent, wrong);
            assert_eq!(
                cloud.answer(&refused).status,
                405,
                "{wrong:?} {}",
                refused.url
            );
        }
    }

    #[test]
    fn a_url_the_cloud_has_no_route_for_is_answered_404() {
        let cloud = FakeCloud::new();
        for url in [
            format!("{RAW_HOST}/sync/v4/files/{}", FileHash::of(b"")),
            format!("{RAW_HOST}/sync/v3/files/not-a-hash"),
            format!("{UPLOAD_HOST}/sync/v4/root"),
            format!("{AUTH_HOST}/doc/v2/files"),
        ] {
            let sent = request(Method::Get, url, &[("Authorization", SESSION)], None);
            assert_eq!(cloud.answer(&sent).status, 404, "{}", sent.url);
        }
    }

    #[test]
    fn a_blob_whose_checksum_is_not_its_bodys_is_refused() {
        let cloud = FakeCloud::new();
        let body = b"%PDF";
        let sent = blob_write(FileHash::of(body), "a.pdf", body);
        let other = BodyHashes::of(b"other").crc32c_header();
        let bare = BodyHashes::of(body).crc32c_header().replace("crc32c=", "");
        for wrong in [None, Some(""), Some(other.as_str()), Some(bare.as_str())] {
            let refused = with_header(sent.clone(), "x-goog-hash", wrong);
            assert_eq!(cloud.answer(&refused).status, 400, "{wrong:?}");
        }
        assert_eq!(cloud.answer(&blob_read(FileHash::of(body))).status, 404);
        assert_eq!(cloud.answer(&sent).status, 200);
        assert_eq!(cloud.answer(&blob_read(FileHash::of(body))).body, &body[..]);
    }

    #[test]
    fn a_blob_sent_under_a_hash_that_is_not_its_bodys_is_refused() {
        let cloud = FakeCloud::new();
        let elsewhere = FileHash::of(b"other");
        let refused = blob_write(elsewhere, "a.pdf", b"%PDF");
        assert_eq!(cloud.answer(&refused).status, 400);
        assert_eq!(cloud.answer(&blob_read(elsewhere)).status, 404);
    }

    #[test]
    fn a_schema_three_index_is_stored_under_its_files_hashes_and_nowhere_else() {
        let cloud = FakeCloud::new();
        let file = IndexEntry {
            kind: IndexEntryKind::File,
            hash: FileHash::of(b"%PDF"),
            name: "doc.pdf".to_owned(),
            subfiles: 0,
            size: 4,
        };
        let (index, bytes) = serialize_index("doc", &[file], SchemaVersion::V3);
        assert_ne!(index.hash, FileHash::of(&bytes));
        let refused = blob_write(FileHash::of(&bytes), "doc.docSchema", &bytes);
        assert_eq!(cloud.answer(&refused).status, 400);
        let sent = blob_write(index.hash, "doc.docSchema", &bytes);
        assert_eq!(cloud.answer(&sent).status, 200);
    }

    #[test]
    fn a_blob_without_a_file_name_or_an_index_under_a_files_name_is_refused() {
        let cloud = FakeCloud::new();
        let body = b"%PDF";
        let sent = blob_write(FileHash::of(body), "a.pdf", body);
        for wrong in [None, Some("")] {
            let refused = with_header(sent.clone(), "rm-filename", wrong);
            assert_eq!(cloud.answer(&refused).status, 400, "{wrong:?}");
        }
        let (index, bytes) = serialize_index("doc", &[], SchemaVersion::V4);
        let refused = blob_write(index.hash, "doc.content", &bytes);
        assert_eq!(cloud.answer(&refused).status, 400);
        let sent = blob_write(index.hash, "doc.docSchema", &bytes);
        assert_eq!(cloud.answer(&sent).status, 200);
    }

    #[test]
    fn a_root_write_at_another_generation_is_refused() {
        let cloud = FakeCloud::new();
        let (hash, generation) = root_of(&cloud);
        for wrong in [generation - 1, generation + 1] {
            let refused =
                root_write(&json!({ "hash": hash, "generation": wrong, "broadcast": true }));
            assert_eq!(cloud.answer(&refused).status, 412, "{wrong}");
        }
        assert_eq!(root_of(&cloud), (hash, generation));
        assert_eq!(cloud.answer(&current_root_write(&cloud)).status, 200);
        assert_eq!(root_of(&cloud).1, generation + 1);
    }

    #[test]
    fn a_root_write_that_names_a_blob_never_sent_or_is_no_root_write_is_refused() {
        let cloud = FakeCloud::new();
        let (hash, generation) = root_of(&cloud);
        let unsent = FileHash::of(b"never sent").to_string();
        for wrong in [
            json!({ "hash": unsent, "generation": generation, "broadcast": true }),
            json!({ "hash": hash, "generation": generation }),
            json!({ "hash": hash, "generation": generation.to_string(), "broadcast": true }),
            json!({ "hash": "root", "generation": generation, "broadcast": true }),
            json!({ "generation": generation, "broadcast": false }),
        ] {
            assert_eq!(cloud.answer(&root_write(&wrong)).status, 400, "{wrong}");
        }
        assert_eq!(root_of(&cloud), (hash, generation));
    }

    #[test]
    fn a_range_is_answered_416_whether_or_not_the_blob_is_held() {
        let cloud = FakeCloud::new();
        let body = b"%PDF";
        cloud.insert_document("doc", "doc", body);
        for (hash, plain) in [
            (FileHash::of(body), 200),
            (FileHash::of(b"never sent"), 404),
        ] {
            assert_eq!(cloud.answer(&blob_read(hash)).status, plain);
            let ranged = with_header(blob_read(hash), "Range", Some("bytes=0-0"));
            assert_eq!(cloud.answer(&ranged).status, 416);
        }
    }

    #[tokio::test]
    async fn a_status_only_read_is_answered_by_its_status_alone() {
        let cloud = FakeCloud::new();
        let body = b"%PDF";
        cloud.insert_document("doc", "doc", body);
        let env = TestEnv::new(cloud.clone());
        let reads = [
            Request {
                status_only: true,
                ..blob_read(FileHash::of(body))
            },
            Request {
                status_only: true,
                ..blob_read(FileHash::of(b"never sent"))
            },
        ];
        let answers = env.send_many(&reads).await;
        let seen: Vec<(u16, usize)> = answers
            .iter()
            .map(|answer| answer.as_ref().unwrap().response())
            .map(|response| (response.status, response.body.len()))
            .collect();
        assert_eq!(seen, [(200, 0), (404, 0)]);
        assert_eq!(cloud.traffic().blob_bytes_read, 0);
    }

    #[test]
    fn an_ingestion_without_its_kind_name_or_source_is_refused() {
        let cloud = FakeCloud::new();
        for missing in ["Content-Type", "rm-meta", "rm-source"] {
            let refused = with_header(ingestion(), missing, None);
            assert_eq!(cloud.answer(&refused).status, 400, "without {missing}");
        }
        let nameless = crate::hash::base64(b"{}");
        for wrong in ["a.pdf", nameless.as_str()] {
            let refused = with_header(ingestion(), "rm-meta", Some(wrong));
            assert_eq!(cloud.answer(&refused).status, 400, "{wrong}");
        }
        assert_eq!(cloud.items().len(), 0);
        assert_eq!(cloud.answer(&ingestion()).status, 200);
        assert_eq!(cloud.items().len(), 1);
    }
}
