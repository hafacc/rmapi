//! an in-memory reMarkable cloud, for tests of this crate and of the apps built on it
//!
//! [`FakeCloud`] answers what a client sends, as the account does: device registration and
//! session tokens at [`AUTH_HOST`], the root pointer with its generation and the blobs by
//! hash at [`RAW_HOST`], the ingestion endpoint at [`UPLOAD_HOST`], and the notification
//! socket through [`FakeCloud::connect`]. A platform hands each request to
//! [`FakeCloud::answer`] in place of the network. With [checks](CloudOptions::checks) on, the
//! default, it refuses what the account refuses, as answers rather than panics: a token that
//! proves nothing, a blob whose name, checksum or hash is wrong, a root write at another
//! generation or naming a blob never sent. With them off it keeps no request log and checks
//! nothing a benchmark would pay for.
//!
//! Seed an account with [`FakeCloud::seeding`], break it with the failure switches, and read
//! back what a client left with [`FakeCloud::items`], [`FakeCloud::file`] and
//! [`FakeCloud::is_whole`].
//!
//! ```
//! use rmapi::Parent;
//! use rmapi::testing::{CloudOptions, FakeCloud};
//!
//! let cloud = FakeCloud::new(&CloudOptions::default());
//! let folder = cloud.new_item_id().to_string();
//! let mut seeding = cloud.seeding();
//! seeding.folder(&folder, "reading", Parent::Root);
//! seeding.pdf(&cloud.new_item_id().to_string(), "paper", Parent::Root, b"%PDF");
//! seeding.put().unwrap();
//! assert_eq!(cloud.items().len(), 2);
//! assert_eq!(cloud.generation(), 2);
//! ```

use crate::entities::{FileHash, ItemId, ItemKind, PageId, Parent};
use crate::files::Metadata;
use crate::files::MetadataFields;
use crate::platform::{BodyHashes, Frame, Handshake, Method, Request, Response, Socket};
use crate::poison::lock;
use crate::raw::index::{parse_index, schema3_address, serialize_index};
use crate::raw::{IndexEntry, IndexEntryKind, SchemaVersion};
use base64::Engine as _;
use base64::engine::general_purpose::{STANDARD, URL_SAFE_NO_PAD};
use bytes::Bytes;
use serde_json::{Value, json};
use std::collections::{HashMap, HashSet, VecDeque};
use std::sync::{Arc, Mutex};
use std::task::{Poll, Waker};

#[cfg(test)]
mod tests;

/// the auth host the cloud answers at, a client's `auth_host`
pub const AUTH_HOST: &str = "https://auth.test";
/// the storage host the cloud answers at, a client's `raw_host`
pub const RAW_HOST: &str = "https://raw.test";
/// the ingestion host the cloud answers at, a client's `upload_host`
pub const UPLOAD_HOST: &str = "https://upload.test";
/// when every seeded item was made and last changed, in epoch milliseconds
pub const SEEDED_AT: u64 = 1_000;

/// the device a cloud's tokens name unless told otherwise
const DEVICE: &str = "a-device";
/// the account a cloud's tokens name unless told otherwise
const ACCOUNT: &str = "auth0|an-account";

/// options pointing a client at the cloud's hosts
#[must_use]
pub fn client_options() -> crate::ClientOptions {
    crate::ClientOptions {
        auth_host: AUTH_HOST.into(),
        raw_host: RAW_HOST.into(),
        upload_host: UPLOAD_HOST.into(),
        ..crate::ClientOptions::default()
    }
}

/// a device token, an unsigned jwt naming `device` and `account`
#[must_use]
pub fn device_token(device: &str, account: &str) -> String {
    let payload = json!({ "device-id": device, "auth0-userid": account }).to_string();
    format!("a.{}.device", URL_SAFE_NO_PAD.encode(payload))
}

/// a session token, an unsigned jwt naming `device`
#[must_use]
pub fn session_token(device: &str) -> String {
    let payload = json!({ "device-id": device }).to_string();
    format!("a.{}.token", URL_SAFE_NO_PAD.encode(payload))
}

/// the `x-goog-hash` header a blob write of `bytes` carries
#[must_use]
pub fn checksum_header(bytes: &[u8]) -> String {
    BodyHashes::of(bytes).crc32c_header()
}

/// how a [`FakeCloud`] is made
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct CloudOptions<'text> {
    /// the device its device token names (default: `a-device`)
    pub device_id: &'text str,
    /// the account every token it issues names (default: `auth0|an-account`)
    pub account_id: &'text str,
    /// whether it logs requests and refuses what the account refuses (default: true)
    ///
    /// Off, as for a benchmark, it keeps no request log and answers a token, a blob write
    /// and a root write without checking them; only a root write at another generation is
    /// still refused, since that is the race a client must handle.
    pub checks: bool,
}

impl Default for CloudOptions<'_> {
    fn default() -> Self {
        Self {
            device_id: DEVICE,
            account_id: ACCOUNT,
            checks: true,
        }
    }
}

/// what [`FakeCloud::answer`] gives when the request fails at the transport, as with no
/// network
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Unreachable;

impl std::fmt::Display for Unreachable {
    fn fmt(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        formatter.write_str("the fake cloud was told to be unreachable")
    }
}

impl std::error::Error for Unreachable {}

/// why the cloud could not change its account as asked
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[non_exhaustive]
pub enum CloudError {
    /// the root index lists no item of that id
    NoSuchItem,
    /// an index the change reads is not one, as after a raw write of other bytes
    UnreadableIndex,
}

impl std::fmt::Display for CloudError {
    fn fmt(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        formatter.write_str(match self {
            Self::NoSuchItem => "the account has no such item",
            Self::UnreadableIndex => "an index of the account is not readable",
        })
    }
}

impl std::error::Error for CloudError {}

/// how many requests of each kind the cloud was sent, whatever it answered
#[derive(Debug, Default, Clone, Copy, PartialEq, Eq)]
pub struct Traffic {
    /// every request
    pub requests: u64,
    /// reads of the root pointer
    pub root_reads: u64,
    /// writes of the root pointer
    pub root_writes: u64,
    /// reads of a blob
    pub blob_reads: u64,
    /// writes of a blob
    pub blob_writes: u64,
    /// bytes of blob bodies answered
    pub blob_bytes_read: u64,
    /// session tokens asked for, refused or not
    pub session_fetches: u64,
    /// uploads to the ingestion endpoint
    pub ingests: u64,
    /// notification sockets opened
    pub sockets_opened: u64,
}

/// one request the cloud was sent, as it arrived
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct LoggedRequest {
    /// the method
    pub method: Method,
    /// the full url
    pub url: String,
    /// the headers, each a name and a value
    pub headers: Vec<(String, String)>,
    /// the body, empty for none
    pub body: Bytes,
    /// the status answered, or `None` for a request that failed at the transport
    pub status: Option<u16>,
}

impl LoggedRequest {
    /// the value of the first header called `name`, ignoring case
    #[must_use]
    pub fn header(&self, name: &str) -> Option<&str> {
        self.headers
            .iter()
            .find(|(held, _)| held.eq_ignore_ascii_case(name))
            .map(|(_, value)| value.as_str())
    }
}

/// one item of the account, as its root index and `.metadata` say
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct CloudItem {
    /// the name the root index lists it under, its id
    pub id: String,
    /// the hash of its index
    pub hash: FileHash,
    /// its `visibleName`, empty if its `.metadata` is missing or unreadable
    pub name: String,
    /// its `type`, or `None` if its `.metadata` is missing or unreadable
    pub kind: Option<ItemKind>,
    /// its `parent`, or `None` if its `.metadata` is missing or unreadable
    pub parent: Option<Parent>,
    /// whether its `.metadata` says it is deleted
    pub deleted: bool,
}

/// countdowns and switches that make requests fail
#[derive(Debug, Default)]
struct Switches {
    steal_races: u64,
    drop_requests: u64,
    lose_answers: u64,
    server_errors: u64,
    refuse_sessions: u64,
    busy_auth: u64,
    stale_roots: u64,
    truncate_reads: u64,
    offline: bool,
    revoked: bool,
    quiet_root_writes: bool,
}

/// the account and everything the cloud has seen
#[derive(Debug)]
pub(crate) struct State {
    pub(crate) blobs: HashMap<FileHash, Bytes>,
    pub(crate) root: FileHash,
    pub(crate) generation: u64,
    pub(crate) schema: SchemaVersion,
    /// the root and generation before the latest move, for a read that arrives late
    pub(crate) previous: Option<(FileHash, u64)>,
    traffic: Traffic,
    log: Vec<LoggedRequest>,
    switches: Switches,
    /// the session tokens every request with is answered with a 401
    expired: HashSet<String>,
    /// the session tokens issued so far
    issued: Vec<String>,
    /// blobs whose every read is answered with a 503
    refused_reads: HashSet<FileHash>,
    /// answers to give the next requests, in order, without acting on them
    scripted: VecDeque<Response>,
    sockets: Vec<Arc<Mutex<Queue>>>,
    handshakes: Vec<Vec<(String, String)>>,
    /// the last serial given an ingested item, a minted id or a notification
    serial: u64,
}

impl State {
    pub(crate) const fn move_root(&mut self, hash: FileHash) {
        self.previous = Some((self.root, self.generation));
        self.root = hash;
        self.generation = self.generation.saturating_add(1);
    }

    const fn next_serial(&mut self) -> u64 {
        self.serial = self.serial.saturating_add(1);
        self.serial
    }

    /// the text of the blob `hash`, empty if the account has none
    pub(crate) fn text_of(&self, hash: FileHash) -> String {
        self.blobs
            .get(&hash)
            .map_or_default(|bytes| String::from_utf8_lossy(bytes).into_owned())
    }

    /// the lines of the root index
    pub(crate) fn root_entries(&self) -> Result<Vec<IndexEntry>, CloudError> {
        parse_index(&self.text_of(self.root))
            .map(|index| index.entries)
            .map_err(|_| CloudError::UnreadableIndex)
    }

    /// the lines of the index of the item the root index lists as `id`
    pub(crate) fn item_files(&self, id: &str) -> Result<Vec<IndexEntry>, CloudError> {
        let entry = self
            .root_entries()?
            .into_iter()
            .find(|entry| entry.name == id)
            .ok_or(CloudError::NoSuchItem)?;
        parse_index(&self.text_of(entry.hash))
            .map(|index| index.entries)
            .map_err(|_| CloudError::UnreadableIndex)
    }

    /// keep `bytes` and return the line naming them as `name`
    pub(crate) fn store(&mut self, name: &str, bytes: Bytes) -> IndexEntry {
        let hash = FileHash::of(&bytes);
        let size = bytes.len() as u64;
        self.blobs.insert(hash, bytes);
        IndexEntry {
            kind: IndexEntryKind::File,
            hash,
            name: name.to_owned(),
            subfiles: 0,
            size,
        }
    }

    /// the line of an item `id` made of `files`, its index stored
    fn item_entry(&mut self, id: &str, files: &[IndexEntry]) -> IndexEntry {
        let (entry, bytes) = serialize_index(id, files, self.schema);
        self.blobs.insert(entry.hash, Bytes::from(bytes));
        entry
    }

    /// move the root to an index of `entries`
    pub(crate) fn put_root(&mut self, entries: &[IndexEntry]) {
        let (root, bytes) =
            serialize_index(crate::raw::index::ROOT_LIST, entries, SchemaVersion::V4);
        self.blobs.insert(root.hash, Bytes::from(bytes));
        self.move_root(root.hash);
    }

    /// splice an item made of `files` into the account under `id`, moving the generation
    pub(crate) fn commit_item(
        &mut self,
        id: &str,
        files: &[IndexEntry],
    ) -> Result<FileHash, CloudError> {
        let mut entries = self.root_entries()?;
        let entry = self.item_entry(id, files);
        let hash = entry.hash;
        entries.retain(|existing| existing.name != id);
        entries.push(entry);
        self.put_root(&entries);
        Ok(hash)
    }

    /// the `.metadata` of the item `id`, if it has a readable one
    pub(crate) fn metadata_of(&self, id: &str) -> Option<Metadata> {
        let files = self.item_files(id).ok()?;
        metadata_in(self, &files)
    }

    /// tell every open socket that `device` of `account` sent `event`
    fn announce(&mut self, account: &str, device: &str, event: &str) {
        let serial = self.next_serial().to_string();
        let frame = json!({
            "message": {
                "attributes": {
                    "auth0UserID": account,
                    "event": event,
                    "eventType": "SyncEventNotification",
                    "sourceDeviceID": device,
                    "userID": account,
                },
                "messageid": serial,
                "message_id": serial,
            },
            "subscription": "fake",
        })
        .to_string();
        for socket in &self.sockets {
            lock(socket).push(Frame::Text(frame.clone()));
        }
    }
}

/// the `.metadata` among an item's `files`, if it has a readable one
fn metadata_in(state: &State, files: &[IndexEntry]) -> Option<Metadata> {
    let file = files.iter().find(|file| file.name.ends_with(".metadata"))?;
    Metadata::parse(state.blobs.get(&file.hash)?).ok()
}

#[derive(Debug)]
pub(crate) struct Inner {
    checks: bool,
    device: String,
    account: String,
    device_token: String,
    pub(crate) state: Mutex<State>,
    #[cfg(test)]
    pub(crate) knobs: crate::fake::Knobs,
}

/// an in-memory reMarkable account, which every clone shares
///
/// Made with [`new`](Self::new), seeded with [`seeding`](Self::seeding), and sent requests
/// through [`answer`](Self::answer) and [`connect`](Self::connect). See [the
/// module](crate::testing) for what it checks.
#[derive(Debug, Clone)]
pub struct FakeCloud(pub(crate) Arc<Inner>);

impl Default for FakeCloud {
    fn default() -> Self {
        Self::new(&CloudOptions::default())
    }
}

impl FakeCloud {
    /// an empty account
    #[must_use]
    pub fn new(options: &CloudOptions<'_>) -> Self {
        Self::build(options, SchemaVersion::V4)
    }

    /// an empty account whose item indexes are written in `schema`
    pub(crate) fn build(options: &CloudOptions<'_>, schema: SchemaVersion) -> Self {
        let (root, bytes) = serialize_index(crate::raw::index::ROOT_LIST, &[], schema);
        Self(Arc::new(Inner {
            checks: options.checks,
            device: options.device_id.to_owned(),
            account: options.account_id.to_owned(),
            device_token: device_token(options.device_id, options.account_id),
            state: Mutex::new(State {
                blobs: HashMap::from([(root.hash, Bytes::from(bytes))]),
                root: root.hash,
                generation: 1,
                schema,
                previous: None,
                traffic: Traffic::default(),
                log: Vec::new(),
                switches: Switches::default(),
                expired: HashSet::new(),
                issued: Vec::new(),
                refused_reads: HashSet::new(),
                scripted: VecDeque::new(),
                sockets: Vec::new(),
                handshakes: Vec::new(),
                serial: 0,
            }),
            #[cfg(test)]
            knobs: crate::fake::Knobs::default(),
        }))
    }

    /// the device this cloud's device token names
    #[must_use]
    pub fn device_id(&self) -> &str {
        &self.0.device
    }

    /// the account every token this cloud issues names
    #[must_use]
    pub fn account_id(&self) -> &str {
        &self.0.account
    }

    /// the token of the device [`device_id`](Self::device_id), as registering returns it
    #[must_use]
    pub fn device_token(&self) -> &str {
        &self.0.device_token
    }

    /// a new item id, minted in order, so a test makes the same ids each run
    #[must_use]
    pub fn new_item_id(&self) -> ItemId {
        let serial = lock(&self.0.state).next_serial();
        ItemId::from_bytes(minted(
            [0xaa, 0xaa, 0xaa, 0xaa, 0xbb, 0xbb, 0x4c, 0xcc, 0x8d, 0xdd],
            serial,
        ))
    }

    /// a new page id, minted in order
    #[must_use]
    pub fn new_page_id(&self) -> PageId {
        let serial = lock(&self.0.state).next_serial();
        PageId::from_bytes(minted(
            [0xcc, 0xcc, 0xcc, 0xcc, 0xdd, 0xdd, 0x4e, 0xee, 0x8f, 0xff],
            serial,
        ))
    }

    /// items to add as another device would, written in one root write by
    /// [`Seeding::put`]
    #[must_use]
    pub fn seeding(&self) -> Seeding {
        Seeding {
            cloud: self.clone(),
            items: Vec::new(),
        }
    }

    /// the hash of the root index
    #[must_use]
    pub fn root_hash(&self) -> FileHash {
        lock(&self.0.state).root
    }

    /// the account's generation, which each move of the root raises
    #[must_use]
    pub fn generation(&self) -> u64 {
        lock(&self.0.state).generation
    }

    /// every item the root index lists, in the order of their ids
    #[must_use]
    pub fn items(&self) -> Vec<CloudItem> {
        let state = lock(&self.0.state);
        let mut items: Vec<CloudItem> = state
            .root_entries()
            .unwrap_or_default()
            .into_iter()
            .map(|entry| {
                let metadata = parse_index(&state.text_of(entry.hash))
                    .ok()
                    .and_then(|index| metadata_in(&state, &index.entries));
                CloudItem {
                    hash: entry.hash,
                    name: metadata
                        .as_ref()
                        .map_or_else(String::new, |metadata| metadata.name().to_owned()),
                    kind: metadata.as_ref().map(Metadata::kind),
                    parent: metadata.as_ref().map(Metadata::parent),
                    deleted: metadata
                        .as_ref()
                        .is_some_and(|metadata| metadata.deleted() == Some(true)),
                    id: entry.name,
                }
            })
            .collect();
        items.sort_by(|left, right| left.id.cmp(&right.id));
        items
    }

    /// the item listed as `id`, if the account has one
    #[must_use]
    pub fn item(&self, id: &str) -> Option<CloudItem> {
        self.items().into_iter().find(|item| item.id == id)
    }

    /// the `.metadata` of the item `id`, if it has a readable one
    #[must_use]
    pub fn metadata(&self, id: &str) -> Option<Metadata> {
        lock(&self.0.state).metadata_of(id)
    }

    /// the names of the item `id`'s files, as its index lists them
    #[must_use]
    pub fn file_names(&self, id: &str) -> Vec<String> {
        lock(&self.0.state)
            .item_files(id)
            .unwrap_or_default()
            .into_iter()
            .map(|file| file.name)
            .collect()
    }

    /// the item `id`'s file named `name` in full, such as `<id>.content`, if it has one
    #[must_use]
    pub fn file(&self, id: &str, name: &str) -> Option<Vec<u8>> {
        let state = lock(&self.0.state);
        let files = state.item_files(id).ok()?;
        let file = files.iter().find(|file| file.name == name)?;
        state.blobs.get(&file.hash).map(|bytes| bytes.to_vec())
    }

    /// the blob stored under `hash`, whether seeded or sent by a client
    #[must_use]
    pub fn blob(&self, hash: FileHash) -> Option<Vec<u8>> {
        lock(&self.0.state)
            .blobs
            .get(&hash)
            .map(|bytes| bytes.to_vec())
    }

    /// whether every blob the account's indexes name is stored
    #[must_use]
    pub fn is_whole(&self) -> bool {
        let state = lock(&self.0.state);
        let Ok(root) = state.root_entries() else {
            return false;
        };
        root.iter().all(|entry| {
            state.blobs.contains_key(&entry.hash)
                && parse_index(&state.text_of(entry.hash)).is_ok_and(|index| {
                    index
                        .entries
                        .iter()
                        .all(|file| state.blobs.contains_key(&file.hash))
                })
        })
    }

    /// write the item `id`'s file `name` as another device would, moving the generation, and
    /// return the hash of the item's new index
    ///
    /// # Errors
    /// [`CloudError`] if the account has no item `id` or cannot read its index.
    pub fn write_file(&self, id: &str, name: &str, bytes: &[u8]) -> Result<FileHash, CloudError> {
        let mut state = lock(&self.0.state);
        let mut files = state.item_files(id)?;
        let written = state.store(name, Bytes::copy_from_slice(bytes));
        files.retain(|file| file.name != name);
        files.push(written);
        state.commit_item(id, &files)
    }

    /// drop the item `id`'s file `name`, as a half-written upload leaves it, moving the
    /// generation, and return the hash of the item's new index
    ///
    /// # Errors
    /// [`CloudError`] if the account has no item `id` or cannot read its index.
    pub fn remove_file(&self, id: &str, name: &str) -> Result<FileHash, CloudError> {
        let mut state = lock(&self.0.state);
        let mut files = state.item_files(id)?;
        files.retain(|file| file.name != name);
        state.commit_item(id, &files)
    }

    /// remove the item `id` from the root index, as a purge by another device does
    ///
    /// The root moves even if the account had no such item.
    pub fn remove_item(&self, id: &str) {
        let mut state = lock(&self.0.state);
        let mut entries = state.root_entries().unwrap_or_default();
        entries.retain(|entry| entry.name != id);
        state.put_root(&entries);
    }

    /// the item `id`'s `.metadata` to edit and [put](MetadataEdit::put) back, if it has a
    /// readable one
    #[must_use]
    pub fn metadata_edit(&self, id: &str) -> Option<MetadataEdit> {
        let state = lock(&self.0.state);
        let files = state.item_files(id).ok()?;
        let file = files.iter().find(|file| file.name.ends_with(".metadata"))?;
        let fields = serde_json::from_slice(state.blobs.get(&file.hash)?).ok()?;
        Some(MetadataEdit {
            cloud: self.clone(),
            id: id.to_owned(),
            file_name: file.name.clone(),
            fields,
        })
    }

    /// forget every blob larger than `bytes`, so a benchmark's large uploads are not kept
    pub fn forget_blobs_over(&self, bytes: u64) {
        lock(&self.0.state)
            .blobs
            .retain(|_, blob| blob.len() as u64 <= bytes);
    }

    /// how many requests of each kind the cloud was sent
    #[must_use]
    pub fn traffic(&self) -> Traffic {
        lock(&self.0.state).traffic
    }

    /// every request the cloud was sent, in order, kept only with
    /// [checks](CloudOptions::checks) on
    #[must_use]
    pub fn requests(&self) -> Vec<LoggedRequest> {
        lock(&self.0.state).log.clone()
    }

    /// forget the requests sent and their counts
    pub fn reset_traffic(&self) {
        let mut state = lock(&self.0.state);
        state.log.clear();
        state.traffic = Traffic::default();
    }

    /// make the next `count` root writes lose, as though another device wrote first
    pub fn steal_races(&self, count: u64) {
        lock(&self.0.state).switches.steal_races = count;
    }

    /// fail the next `count` requests at the transport before acting on them
    pub fn drop_requests(&self, count: u64) {
        lock(&self.0.state).switches.drop_requests = count;
    }

    /// act on the next `count` requests and then fail each at the transport, the answer lost
    pub fn lose_answers(&self, count: u64) {
        lock(&self.0.state).switches.lose_answers = count;
    }

    /// fail every request and every socket at the transport, as with no network, or stop
    pub fn set_offline(&self, offline: bool) {
        lock(&self.0.state).switches.offline = offline;
    }

    /// answer the next `count` requests with a 503, doing nothing
    pub fn server_errors(&self, count: u64) {
        lock(&self.0.state).switches.server_errors = count;
    }

    /// answer the next `count` requests other than a token's with a 401, as for an expired
    /// session
    pub fn refuse_sessions(&self, count: u64) {
        lock(&self.0.state).switches.refuse_sessions = count;
    }

    /// answer every request that carries the session token `token` with a 401, as once it
    /// expired
    pub fn expire_session(&self, token: &str) {
        lock(&self.0.state).expired.insert(token.to_owned());
    }

    /// answer every request that carries a session token issued so far with a 401
    pub fn expire_all_sessions(&self) {
        let mut state = lock(&self.0.state);
        let issued = std::mem::take(&mut state.issued);
        state.expired.extend(issued);
    }

    /// answer every session fetch with a 401, as for a device token that was revoked
    pub fn revoke_device(&self) {
        lock(&self.0.state).switches.revoked = true;
    }

    /// answer the next `count` session fetches with a 503, as a busy auth host does
    pub fn busy_auth(&self, count: u64) {
        lock(&self.0.state).switches.busy_auth = count;
    }

    /// answer the next `count` root reads with the root before the latest move
    pub fn serve_stale_roots(&self, count: u64) {
        lock(&self.0.state).switches.stale_roots = count;
    }

    /// answer the next `count` blob reads with a 200 and only the first half of the blob
    pub fn truncate_reads(&self, count: u64) {
        lock(&self.0.state).switches.truncate_reads = count;
    }

    /// answer every read of the blob `hash` with a 503, as a server failing one file would
    pub fn refuse_reads_of(&self, hash: FileHash) {
        lock(&self.0.state).refused_reads.insert(hash);
    }

    /// answer the reads of the blob `hash` again, after
    /// [`refuse_reads_of`](Self::refuse_reads_of)
    pub fn allow_reads_of(&self, hash: FileHash) {
        lock(&self.0.state).refused_reads.remove(&hash);
    }

    /// answer the next request with `status` and `body`, doing nothing; queued in order
    pub fn answer_next(&self, status: u16, body: &[u8]) {
        lock(&self.0.state)
            .scripted
            .push_back(Response::new(status, Bytes::copy_from_slice(body)));
    }

    /// whether a root write that asks to tell other devices sends a sync event to every
    /// open socket (default: true)
    pub fn set_notify_on_root_write(&self, notify: bool) {
        lock(&self.0.state).switches.quiet_root_writes = !notify;
    }

    /// how many notification sockets are open
    #[must_use]
    pub fn open_sockets(&self) -> u64 {
        lock(&self.0.state).sockets.len() as u64
    }

    /// the headers of every notification socket handshake, in order
    #[must_use]
    pub fn handshakes(&self) -> Vec<Vec<(String, String)>> {
        lock(&self.0.state).handshakes.clone()
    }

    /// tell every open notification socket that `device` sent `event`, such as
    /// `SyncComplete`
    pub fn announce(&self, device: &str, event: &str) {
        lock(&self.0.state).announce(&self.0.account, device, event);
    }

    /// close every open notification socket from the account's side, as it does every few
    /// minutes
    pub fn hang_up(&self) {
        let sockets = std::mem::take(&mut lock(&self.0.state).sockets);
        for socket in sockets {
            lock(&socket).end();
        }
    }

    /// open a notification socket, as a platform's `connect`
    ///
    /// # Errors
    /// [`Unreachable`] while the cloud is [offline](Self::set_offline).
    pub fn connect(&self, request: &Request) -> Result<Handshake<CloudSocket>, Unreachable> {
        let mut state = lock(&self.0.state);
        state.handshakes.push(
            request
                .headers
                .iter()
                .map(|(name, value)| ((*name).to_owned(), (**value).to_owned()))
                .collect(),
        );
        if state.switches.offline {
            return Err(Unreachable);
        }
        let token = bearer(request);
        let proved = !self.0.checks
            || (request.url.ends_with("/notifications/ws/json/1")
                && token.is_some_and(|token| self.is_session(&state, token)));
        if !proved {
            return Ok(Handshake::Refused(Response::new(
                401,
                b"unauthorized".as_slice(),
            )));
        }
        state.traffic.sockets_opened = state.traffic.sockets_opened.saturating_add(1);
        let queue = Arc::new(Mutex::new(Queue::default()));
        state.sockets.push(Arc::clone(&queue));
        Ok(Handshake::Open(CloudSocket {
            cloud: self.clone(),
            queue,
        }))
    }

    /// answer one request, as the network and the account would: failed, refused, or acted on
    ///
    /// # Errors
    /// [`Unreachable`] where the request failed at the transport, as the failure switches
    /// [`drop_requests`](Self::drop_requests), [`lose_answers`](Self::lose_answers) and
    /// [`set_offline`](Self::set_offline) make some.
    pub fn answer(&self, request: &Request) -> Result<Response, Unreachable> {
        let mut state = lock(&self.0.state);
        state.traffic.requests = state.traffic.requests.saturating_add(1);
        let answer = self.outcome(&mut state, request);
        if self.0.checks {
            let logged = LoggedRequest {
                method: request.method,
                url: request.url.clone(),
                headers: request
                    .headers
                    .iter()
                    .map(|(name, value)| ((*name).to_owned(), (**value).to_owned()))
                    .collect(),
                body: request.body.clone().unwrap_or_default(),
                status: answer.as_ref().ok().map(|response| response.status),
            };
            state.log.push(logged);
        }
        answer
    }

    fn outcome(&self, state: &mut State, request: &Request) -> Result<Response, Unreachable> {
        if state.switches.offline || take(&mut state.switches.drop_requests) {
            return Err(Unreachable);
        }
        if let Some(scripted) = state.scripted.pop_front() {
            return Ok(scripted);
        }
        if take(&mut state.switches.server_errors) {
            return Ok(Response::new(503, b"service unavailable".as_slice()));
        }
        let route = Route::of(&request.url);
        let is_auth = matches!(route, Some(Route::Register | Route::Session));
        if !is_auth && take(&mut state.switches.refuse_sessions) {
            return Ok(Response::new(401, b"token expired".as_slice()));
        }
        let mut response = match route {
            Some(route) => self.respond(state, route, request),
            None => Response::new(404, format!("no route for {}", request.url).into_bytes()),
        };
        if request.status_only {
            response.body = Bytes::new();
        }
        if take(&mut state.switches.lose_answers) {
            Err(Unreachable)
        } else {
            Ok(response)
        }
    }

    /// whether `token` is a session this cloud would act on
    fn is_session(&self, state: &State, token: &str) -> bool {
        !token.is_empty() && token != self.0.device_token && !state.expired.contains(token)
    }

    fn respond(&self, state: &mut State, route: Route, request: &Request) -> Response {
        if self.0.checks
            && let Some(refusal) = self.refusal(route, request)
        {
            return refusal;
        }
        if route == Route::Session {
            state.traffic.session_fetches = state.traffic.session_fetches.saturating_add(1);
            if state.switches.revoked {
                return Response::new(401, b"device token revoked".as_slice());
            }
            if take(&mut state.switches.busy_auth) {
                return Response::new(503, b"busy".as_slice());
            }
        } else if !state.expired.is_empty()
            && bearer(request).is_some_and(|token| state.expired.contains(token))
        {
            return Response::new(401, b"token expired".as_slice());
        }
        match route {
            Route::RootRead => {
                state.traffic.root_reads = state.traffic.root_reads.saturating_add(1);
                let late = take(&mut state.switches.stale_roots);
                let (hash, generation) = match (late, state.previous) {
                    (true, Some(previous)) => previous,
                    _ => (state.root, state.generation),
                };
                json_response(&json!({
                    "hash": hash.to_string(),
                    "generation": generation,
                    "schemaVersion": u32::from(state.schema),
                }))
            }
            Route::RootWrite => {
                state.traffic.root_writes = state.traffic.root_writes.saturating_add(1);
                self.write_root(state, request)
            }
            Route::Blob(hash) if request.method == Method::Get => {
                self.read_blob(state, request, hash)
            }
            Route::Blob(hash) => {
                state.traffic.blob_writes = state.traffic.blob_writes.saturating_add(1);
                // keyed by the url, as the real store is: a schema 3 index is not named by its digest
                state
                    .blobs
                    .insert(hash, request.body.clone().unwrap_or_default());
                Response::new(200, Bytes::new())
            }
            Route::Ingest => {
                state.traffic.ingests = state.traffic.ingests.saturating_add(1);
                Self::ingest(state, request)
            }
            Route::Register => Response::new(200, self.auth_answer_or(&self.0.device_token)),
            Route::Session => {
                let session = self.issue_session(state);
                Response::new(200, self.auth_answer_or(&session))
            }
        }
    }

    /// a session token for the cloud's device that has not expired, noted as issued
    fn issue_session(&self, state: &mut State) -> String {
        let first = session_token(&self.0.device);
        let mut session = first.clone();
        let mut serial = 1u64;
        while state.expired.contains(&session) {
            serial = serial.saturating_add(1);
            session = format!("{first}-{serial}");
        }
        if !state.issued.contains(&session) {
            state.issued.push(session.clone());
        }
        session
    }

    fn auth_answer_or(&self, usual: &str) -> Bytes {
        #[cfg(test)]
        {
            let chosen = lock(&self.0.knobs.auth_answer).take();
            if let Some(chosen) = chosen {
                return Bytes::from(chosen);
            }
        }
        let _ = self;
        Bytes::copy_from_slice(usual.as_bytes())
    }

    fn write_root(&self, state: &mut State, request: &Request) -> Response {
        let Some((hash, sent, broadcast)) = root_write(body_of(request), self.0.checks) else {
            return bad_request("not a root write");
        };
        let stolen = take(&mut state.switches.steal_races);
        if stolen {
            state.generation = state.generation.saturating_add(1);
        }
        if stolen || sent != state.generation {
            self.race_refusal()
        } else if !self.0.checks || state.blobs.contains_key(&hash) {
            state.move_root(hash);
            if broadcast && !state.switches.quiet_root_writes {
                let device = bearer(request)
                    .and_then(|token| crate::SessionToken::parse(token).ok())
                    .map_or_else(
                        || self.0.device.clone(),
                        |session| session.device_id().as_str().to_owned(),
                    );
                state.announce(&self.0.account, &device, "SyncComplete");
            }
            #[cfg(test)]
            if crate::fake::take_one(&self.0.knobs.swallow_next) {
                return self.race_refusal();
            }
            json_response(&json!({
                "hash": hash.to_string(),
                "generation": state.generation,
            }))
        } else {
            bad_request("the root names a blob that was never sent")
        }
    }

    fn race_refusal(&self) -> Response {
        #[cfg(test)]
        {
            let chosen = lock(&self.0.knobs.refusal).clone();
            if let Some(chosen) = chosen {
                return chosen;
            }
        }
        let _ = self;
        Response::new(412, b"{\"message\":\"precondition failed\"}\n".as_slice())
    }

    /// whether the next read of the blob `hash` was set to be cut short, forgetting it if so
    #[cfg_attr(
        not(test),
        expect(
            clippy::missing_const_for_fn,
            reason = "a test cuts a read short by a lock"
        )
    )]
    fn cut(&self, hash: FileHash) -> bool {
        #[cfg(test)]
        if lock(&self.0.knobs.cut_reads).remove(&hash) {
            return true;
        }
        let _ = (self, hash);
        false
    }

    fn read_blob(&self, state: &mut State, request: &Request, hash: FileHash) -> Response {
        state.traffic.blob_reads = state.traffic.blob_reads.saturating_add(1);
        if state.refused_reads.contains(&hash) {
            return Response::new(503, b"service unavailable".as_slice());
        }
        // the real store refuses the ranges tried on it, whether or not it holds the blob
        if request.header("Range").is_some() {
            return Response::new(416, br#"{"message":"invalid range request"}"#.as_slice());
        }
        let truncated = self.cut(hash) || take(&mut state.switches.truncate_reads);
        let Some(bytes) = state.blobs.get(&hash) else {
            return Response::new(404, br#"{"message":"file not found"}"#.as_slice());
        };
        let kept = if truncated {
            bytes.slice(..bytes.len() / 2)
        } else {
            bytes.clone()
        };
        if !request.status_only {
            state.traffic.blob_bytes_read = state
                .traffic
                .blob_bytes_read
                .saturating_add(kept.len() as u64);
        }
        Response::new(200, kept)
    }

    /// build an item the way the ingestion endpoint does: a folder, an epub or a pdf
    fn ingest(state: &mut State, request: &Request) -> Response {
        let serial = state.next_serial();
        let id = format!("11111111-2222-4333-8444-{serial:012x}");
        let name = file_name(request).unwrap_or_else(|| "uploaded".to_owned());
        let mime = request.header("content-type").unwrap_or_default();
        let body = request.body.clone().unwrap_or_default();
        let item = if mime.starts_with("folder") {
            Pending::folder(&id, &name, Parent::Root)
        } else if mime.contains("epub") {
            Pending::bodied(&id, &name, Parent::Root, "epub", body)
        } else {
            Pending::bodied(&id, &name, Parent::Root, "pdf", body)
        };
        match put_items(state, vec![item]) {
            Ok(()) => {
                let hash = state
                    .root_entries()
                    .unwrap_or_default()
                    .into_iter()
                    .find(|entry| entry.name == id)
                    .map(|entry| entry.hash);
                match hash {
                    Some(hash) => json_response(&json!({ "docID": id, "hash": hash.to_string() })),
                    None => Response::new(500, b"the ingested item is missing".as_slice()),
                }
            }
            Err(_) => Response::new(500, b"the root index is unreadable".as_slice()),
        }
    }

    /// what the cloud answers a request it will not act on, or `None` for one it will
    fn refusal(&self, route: Route, request: &Request) -> Option<Response> {
        if !route.takes(request.method) {
            Some(Response::new(405, b"method not allowed".as_slice()))
        } else if !self.authorizes(route, request) {
            Some(Response::new(401, b"unauthorized".as_slice()))
        } else {
            match route {
                Route::Blob(hash) if request.method == Method::Put => {
                    blob_write_refusal(hash, request)
                }
                Route::Ingest => (!is_ingestion(request))
                    .then(|| bad_request("not an upload to the ingestion endpoint")),
                Route::Register => {
                    (!is_registration(body_of(request))).then(|| bad_request("not a registration"))
                }
                _ => None,
            }
        }
    }

    /// whether `request` proves what the route asks: nothing yet, a device, or a session
    fn authorizes(&self, route: Route, request: &Request) -> bool {
        match (route, bearer(request)) {
            (Route::Register, Some(token)) => token.is_empty(),
            (Route::Session, Some(token)) => token == self.0.device_token,
            (_, Some(token)) => !token.is_empty() && token != self.0.device_token,
            (_, None) => false,
        }
    }
}

/// a uuid of the ten bytes `prefix` and the six low bytes of `serial`
fn minted(prefix: [u8; 10], serial: u64) -> [u8; 16] {
    let mut bytes = [0u8; 16];
    let (head, tail) = bytes.split_at_mut(10);
    head.copy_from_slice(&prefix);
    if let Some(low) = serial.to_be_bytes().get(2..) {
        tail.copy_from_slice(low);
    }
    bytes
}

/// whether a countdown had any left, taking one if so
const fn take(left: &mut u64) -> bool {
    match left.checked_sub(1) {
        Some(rest) => {
            *left = rest;
            true
        }
        None => false,
    }
}

/// what a request asks of the account
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum Route {
    RootRead,
    RootWrite,
    Blob(FileHash),
    Ingest,
    Register,
    Session,
}

impl Route {
    /// the route a url names, or `None` where the cloud has none
    pub(crate) fn of(url: &str) -> Option<Self> {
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
}

fn bad_request(message: &str) -> Response {
    Response::new(400, Bytes::copy_from_slice(message.as_bytes()))
}

fn json_response(value: &Value) -> Response {
    Response::new(200, value.to_string().into_bytes())
}

/// the bytes a request carries, or none
fn body_of(request: &Request) -> &[u8] {
    request.body.as_deref().unwrap_or_default()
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
    } else if request.header("x-goog-hash") != Some(&checksum_header(body)) {
        Some(bad_request("the checksum is not the body's"))
    } else if address == hash {
        None
    } else {
        Some(bad_request("the url does not name the body"))
    }
}

/// the hash and generation of a root write, and whether it tells other devices, which
/// `strict` requires it say
fn root_write(body: &[u8], strict: bool) -> Option<(FileHash, u64, bool)> {
    let body: Value = serde_json::from_slice(body).ok()?;
    let broadcast = body.get("broadcast").and_then(Value::as_bool);
    if strict && broadcast.is_none() {
        return None;
    }
    let hash = FileHash::parse(body.get("hash")?.as_str()?).ok()?;
    let generation = body.get("generation")?.as_u64()?;
    Some((hash, generation, broadcast.unwrap_or(false)))
}

/// the file name an upload to the ingestion endpoint gives in its `rm-meta` header
fn file_name(request: &Request) -> Option<String> {
    let meta = STANDARD.decode(request.header("rm-meta")?).ok()?;
    let meta: Value = serde_json::from_slice(&meta).ok()?;
    meta.get("file_name")?.as_str().map(str::to_owned)
}

/// whether `request` carries what the ingestion endpoint reads a file's kind and name from
fn is_ingestion(request: &Request) -> bool {
    let filled = |name: &str| request.header(name).is_some_and(|value| !value.is_empty());
    file_name(request).is_some() && filled("content-type") && filled("rm-source")
}

/// whether `body` registers a device: a connect code, a description and an id
fn is_registration(body: &[u8]) -> bool {
    serde_json::from_slice::<Value>(body).is_ok_and(|body| {
        ["code", "deviceDesc", "deviceID"].iter().all(|field| {
            body.get(*field)
                .and_then(Value::as_str)
                .is_some_and(|text| !text.is_empty())
        })
    })
}

/// one item waiting for a [`Seeding::put`]: its id and its files, each named in full
#[derive(Debug)]
struct Pending {
    id: String,
    files: Vec<(String, Bytes)>,
}

impl Pending {
    fn metadata(name: &str, parent: Parent, kind: ItemKind) -> Bytes {
        Bytes::from(Metadata::new_item_at(name, parent, kind, SEEDED_AT).to_bytes())
    }

    fn folder(id: &str, name: &str, parent: Parent) -> Self {
        Self {
            id: id.to_owned(),
            files: vec![
                (
                    format!("{id}.metadata"),
                    Self::metadata(name, parent, ItemKind::Folder),
                ),
                (
                    format!("{id}.content"),
                    Bytes::from_static(b"{\"tags\":[]}"),
                ),
            ],
        }
    }

    /// a pdf or an epub, by `file_type`
    fn bodied(id: &str, name: &str, parent: Parent, file_type: &str, body: Bytes) -> Self {
        let content = json!({
            "coverPageNumber": -1,
            "documentMetadata": {},
            "extraMetadata": {},
            "fileType": file_type,
            "fontName": "",
            "formatVersion": 1,
            "lineHeight": -1,
            "margins": 125,
            "orientation": "portrait",
            "originalPageCount": 1,
            "pageCount": 1,
            "sizeInBytes": body.len().to_string(),
            "textAlignment": "justify",
            "textScale": 1,
        });
        Self {
            id: id.to_owned(),
            files: vec![
                (
                    format!("{id}.metadata"),
                    Self::metadata(name, parent, ItemKind::Document),
                ),
                (format!("{id}.content"), Bytes::from(content.to_string())),
                (format!("{id}.{file_type}"), body),
            ],
        }
    }

    fn notebook(id: &str, name: &str, parent: Parent, pages: &[NotebookPage<'_>]) -> Self {
        let listed: Vec<Value> = pages
            .iter()
            .enumerate()
            .map(|(index, page)| {
                json!({
                    "id": page.id.to_string(),
                    "idx": { "timestamp": "1:2", "value": page_index(index) },
                    "template": { "timestamp": "1:1", "value": "Blank" },
                })
            })
            .collect();
        let mut c_pages = serde_json::Map::new();
        if let Some(first) = pages.first() {
            c_pages.insert(
                "lastOpened".to_owned(),
                json!({ "timestamp": "1:1", "value": first.id.to_string() }),
            );
        }
        c_pages.insert(
            "original".to_owned(),
            json!({ "timestamp": "0:0", "value": -1 }),
        );
        c_pages.insert("pages".to_owned(), Value::Array(listed));
        c_pages.insert(
            "uuids".to_owned(),
            json!([{ "first": "11111111-2222-4333-8444-555555555555", "second": 1 }]),
        );
        let content = json!({
            "coverPageNumber": 0,
            "documentMetadata": {},
            "extraMetadata": {},
            "fileType": "notebook",
            "fontName": "",
            "formatVersion": 2,
            "lineHeight": -1,
            "orientation": "portrait",
            "pageCount": pages.len(),
            "textAlignment": "justify",
            "textScale": 1,
            "cPages": c_pages,
        });
        let mut files = vec![
            (
                format!("{id}.metadata"),
                Self::metadata(name, parent, ItemKind::Document),
            ),
            (format!("{id}.content"), Bytes::from(content.to_string())),
        ];
        for page in pages {
            if let Some(rm) = page.rm {
                files.push((format!("{id}/{}.rm", page.id), Bytes::copy_from_slice(rm)));
            }
        }
        Self {
            id: id.to_owned(),
            files,
        }
    }
}

/// a page index that sorts as the pages do: `ba`, `bb`, ... `by`, then `ca`, ...
fn page_index(index: usize) -> String {
    const LETTERS: usize = 25;
    let first = u8::try_from(index / LETTERS).map_or(b'z', |high| b'b'.saturating_add(high));
    let second = u8::try_from(index % LETTERS).map_or(b'a', |low| b'a'.saturating_add(low));
    String::from_utf8_lossy(&[first, second]).into_owned()
}

/// store `items` and move the root once to an index listing them, each replacing any item
/// of its id
fn put_items(state: &mut State, items: Vec<Pending>) -> Result<(), CloudError> {
    let mut entries = state.root_entries()?;
    let mut positions: HashMap<String, usize> = entries
        .iter()
        .enumerate()
        .map(|(position, entry)| (entry.name.clone(), position))
        .collect();
    for item in items {
        let files: Vec<IndexEntry> = item
            .files
            .into_iter()
            .map(|(name, bytes)| state.store(&name, bytes))
            .collect();
        let entry = state.item_entry(&item.id, &files);
        if let Some(slot) = positions
            .get(&item.id)
            .and_then(|position| entries.get_mut(*position))
        {
            *slot = entry;
        } else {
            positions.insert(item.id, entries.len());
            entries.push(entry);
        }
    }
    state.put_root(&entries);
    Ok(())
}

/// one page of a seeded notebook: its id and its `.rm` file, if it was drawn on
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct NotebookPage<'page> {
    /// the page's id
    pub id: PageId,
    /// its `.rm` file, or `None` for a page never drawn on
    pub rm: Option<&'page [u8]>,
}

/// items to add to a [`FakeCloud`] as another device would, written in one root write when
/// [`put`](Self::put)
#[derive(Debug)]
pub struct Seeding {
    cloud: FakeCloud,
    items: Vec<Pending>,
}

impl Seeding {
    /// add a folder named `name` under `parent`
    pub fn folder(&mut self, id: &str, name: &str, parent: Parent) -> &mut Self {
        self.items.push(Pending::folder(id, name, parent));
        self
    }

    /// add a pdf named `name` under `parent` with `body` as its file
    pub fn pdf(&mut self, id: &str, name: &str, parent: Parent, body: &[u8]) -> &mut Self {
        self.items.push(Pending::bodied(
            id,
            name,
            parent,
            "pdf",
            Bytes::copy_from_slice(body),
        ));
        self
    }

    /// add an epub named `name` under `parent` with `body` as its file
    pub fn epub(&mut self, id: &str, name: &str, parent: Parent, body: &[u8]) -> &mut Self {
        self.items.push(Pending::bodied(
            id,
            name,
            parent,
            "epub",
            Bytes::copy_from_slice(body),
        ));
        self
    }

    /// add a notebook named `name` under `parent` of `pages`, in order
    pub fn notebook(
        &mut self,
        id: &str,
        name: &str,
        parent: Parent,
        pages: &[NotebookPage<'_>],
    ) -> &mut Self {
        self.items.push(Pending::notebook(id, name, parent, pages));
        self
    }

    /// add a template named `name` under `parent` whose `.template` is `definition`
    pub fn template(
        &mut self,
        id: &str,
        name: &str,
        parent: Parent,
        definition: &[u8],
    ) -> &mut Self {
        self.items.push(Pending {
            id: id.to_owned(),
            files: vec![
                (
                    format!("{id}.metadata"),
                    Pending::metadata(name, parent, ItemKind::Template),
                ),
                (format!("{id}.content"), Bytes::from_static(b"null")),
                (format!("{id}.template"), Bytes::copy_from_slice(definition)),
            ],
        });
        self
    }

    /// add an item made of exactly `files`, each a name in full, such as `<id>.metadata` or
    /// `<id>/<page>.rm`, and its bytes
    pub fn files(&mut self, id: &str, files: &[(&str, &[u8])]) -> &mut Self {
        self.items.push(Pending {
            id: id.to_owned(),
            files: files
                .iter()
                .map(|(name, bytes)| ((*name).to_owned(), Bytes::copy_from_slice(bytes)))
                .collect(),
        });
        self
    }

    /// add the account the benchmarks share, of `items` items: a tenth folders, half pdfs,
    /// and the rest notebooks of one to three pages, each the next of `pages` in turn
    pub fn sample_account(&mut self, items: u32, pages: &[&[u8]]) -> &mut Self {
        let folders = (items / 10).max(1);
        let pdfs = items / 2;
        let mut next_page = 0usize;
        for index in 0..items {
            let parent = if index < folders {
                Parent::Root
            } else {
                Parent::Folder(sample_id(1, index.checked_rem(folders).unwrap_or(0)))
            };
            if index < folders {
                let id = sample_id(1, index).to_string();
                self.folder(&id, &format!("folder {index}"), parent);
            } else if index < folders.saturating_add(pdfs) {
                let id = sample_id(2, index).to_string();
                let filler = "x".repeat(2_000usize.saturating_add(index as usize));
                let pdf = format!("%PDF-1.4 item {index} {filler}");
                self.pdf(&id, &format!("pdf {index}"), parent, pdf.as_bytes());
            } else {
                let id = sample_id(3, index).to_string();
                let count = index.checked_rem(3).unwrap_or(0).saturating_add(1);
                let listed: Vec<NotebookPage<'_>> = (0..count)
                    .map(|page| {
                        let serial = (u64::from(index) << 4) | u64::from(page);
                        let rm = pages
                            .get(next_page.checked_rem(pages.len()).unwrap_or(0))
                            .copied();
                        next_page = next_page.saturating_add(1);
                        NotebookPage {
                            id: PageId::from_bytes(minted(
                                [0xcc, 0xcc, 0xcc, 0xcc, 0xdd, 0xdd, 0x4e, 0xee, 0x8f, 0xff],
                                serial,
                            )),
                            rm,
                        }
                    })
                    .collect();
                self.notebook(&id, &format!("notebook {index}"), parent, &listed);
            }
        }
        self
    }

    /// write every item added in one root write, as one sync of another device, and start
    /// again from none
    ///
    /// # Errors
    /// [`CloudError::UnreadableIndex`] if the account's root index is not one.
    pub fn put(&mut self) -> Result<(), CloudError> {
        let items = std::mem::take(&mut self.items);
        put_items(&mut lock(&self.cloud.0.state), items)
    }
}

/// the id of the sample account's item `index` of the kind numbered `kind`
fn sample_id(kind: u8, index: u32) -> ItemId {
    let mut bytes = minted(
        [0xaa, 0xaa, 0xaa, 0xaa, 0xbb, 0xbb, 0x4c, 0xcc, 0x8d, 0xdd],
        u64::from(index),
    );
    if let Some(high) = bytes.get_mut(10) {
        *high = kind.saturating_mul(16);
    }
    ItemId::from_bytes(bytes)
}

/// an item's `.metadata` to edit, written back as another device would by [`put`](Self::put)
#[derive(Debug, Clone)]
pub struct MetadataEdit {
    cloud: FakeCloud,
    id: String,
    file_name: String,
    fields: MetadataFields,
}

impl MetadataEdit {
    /// set the name shown on the device
    pub fn set_name(&mut self, name: &str) -> &mut Self {
        name.clone_into(&mut self.fields.name);
        self
    }

    /// set where the item lives
    pub const fn set_parent(&mut self, parent: Parent) -> &mut Self {
        self.fields.parent = parent;
        self
    }

    /// set whether the item is starred
    pub const fn set_starred(&mut self, starred: bool) -> &mut Self {
        self.fields.starred = starred;
        self
    }

    /// set whether the item is deleted
    pub const fn set_deleted(&mut self, deleted: bool) -> &mut Self {
        self.fields.deleted = Some(deleted);
        self
    }

    /// set when the item last changed, in epoch milliseconds
    pub const fn set_last_modified(&mut self, millis: u64) -> &mut Self {
        self.fields.last_modified = millis;
        self
    }

    /// write the `.metadata` back, moving the generation, and return the hash of the item's
    /// new index
    ///
    /// # Errors
    /// [`CloudError`] if the account no longer has the item or cannot read its index.
    pub fn put(&self) -> Result<FileHash, CloudError> {
        let bytes = Bytes::from(Metadata::from_fields(self.fields.clone()).to_bytes());
        let mut state = lock(&self.cloud.0.state);
        let mut files = state.item_files(&self.id)?;
        let written = state.store(&self.file_name, bytes);
        files.retain(|file| file.name != self.file_name);
        files.push(written);
        state.commit_item(&self.id, &files)
    }
}

/// what one notification socket has been sent and not yet read
#[derive(Debug, Default)]
struct Queue {
    frames: VecDeque<Frame>,
    ended: bool,
    waiting: Option<Waker>,
}

impl Queue {
    fn push(&mut self, frame: Frame) {
        if !self.ended {
            self.frames.push_back(frame);
            if let Some(waker) = self.waiting.take() {
                waker.wake();
            }
        }
    }

    fn end(&mut self) {
        self.ended = true;
        if let Some(waker) = self.waiting.take() {
            waker.wake();
        }
    }
}

/// one notification socket the cloud opened, which hears every announcement after it
#[derive(Debug)]
pub struct CloudSocket {
    cloud: FakeCloud,
    queue: Arc<Mutex<Queue>>,
}

impl Socket for CloudSocket {
    type Error = Unreachable;

    async fn receive(&mut self) -> Result<Frame, Unreachable> {
        std::future::poll_fn(|context| {
            let mut queue = lock(&self.queue);
            if let Some(frame) = queue.frames.pop_front() {
                Poll::Ready(Ok(frame))
            } else if queue.ended {
                Poll::Ready(Ok(Frame::Closed))
            } else {
                queue.waiting = Some(context.waker().clone());
                Poll::Pending
            }
        })
        .await
    }

    async fn close(&mut self) {
        lock(&self.queue).end();
        lock(&self.cloud.0.state)
            .sockets
            .retain(|open| !Arc::ptr_eq(open, &self.queue));
    }
}
