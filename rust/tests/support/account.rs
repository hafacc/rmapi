//! an account in memory behind a `Platform`, for the allocation tests and the benchmarks

use rmapi::Bytes;
use rmapi::FileHash;
use rmapi::platform::{
    Blob, BodyHashes, Downloaded, Frame, Handshake, HashedResponse, MemoryState, MemoryStore,
    Method, Platform, Received, Request, Response, Socket, Store,
};
use rmapi::platform::{Body, BodyFailure};
use sha2::{Digest as _, Sha256};
use std::collections::HashMap;
use std::fmt::Write as _;
use std::sync::atomic::{AtomicU64, AtomicUsize, Ordering};
use std::sync::{Arc, Mutex};
use std::task::{Poll, Waker};
use std::time::Duration;

pub const RAW_HOST: &str = "https://raw.test";

fn sha256(bytes: &[u8]) -> String {
    const_hex::encode(Sha256::digest(bytes))
}

#[derive(Debug, Clone)]
pub struct Unreachable;

impl std::fmt::Display for Unreachable {
    fn fmt(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        formatter.write_str("no route")
    }
}

impl std::error::Error for Unreachable {}

#[derive(Debug, Default)]
struct State {
    blobs: HashMap<String, Bytes>,
    root: String,
    generation: u64,
    /// sockets waiting for the root to move
    listening: Vec<Waker>,
}

/// one account, shared by every client over it
#[derive(Debug, Clone, Default)]
pub struct Account(Arc<Mutex<State>>);

/// one line of an index: what it names, and its file's hash and size
struct Entry {
    hash: String,
    id: String,
    subfiles: usize,
    size: usize,
}

impl Account {
    /// an account holding nothing
    pub fn new() -> Self {
        let account = Self::default();
        let root = account.index(".", Vec::new());
        let mut state = account.0.lock().unwrap();
        state.root = root.hash;
        state.generation = 1;
        drop(state);
        account
    }

    /// an account of `items` items: a tenth folders, the rest small pdfs spread over them
    pub fn seeded(items: usize) -> Self {
        let account = Self::new();
        let root = account.items(items);
        let root = account.index(".", root);
        account.0.lock().unwrap().root = root.hash;
        account
    }

    /// an account of `items` items and a notebook of `pages`, each an id and its `.rm` file
    pub fn with_notebook(items: usize, pages: &[(&str, Vec<u8>)]) -> (Self, String) {
        let account = Self::new();
        let mut root = account.items(items);
        let id = "bbbbbbbb-cccc-4ddd-8eee-000000000001".to_owned();
        let metadata = r#"{"createdTime":"1700000000000","lastModified":"1700000000000","parent":"","pinned":false,"type":"DocumentType","visibleName":"notebook"}"#;
        let listed: Vec<String> = pages
            .iter()
            .zip(b'a'..)
            .zip(2..)
            .map(|(((page, _), letter), counter)| {
                format!(
                    r#"{{"id":"{page}","idx":{{"timestamp":"1:{counter}","value":"b{}"}},"template":{{"timestamp":"1:{counter}","value":"Blank"}}}}"#,
                    char::from(letter)
                )
            })
            .collect();
        let content = format!(
            r#"{{"coverPageNumber":-1,"documentMetadata":{{}},"extraMetadata":{{}},"fileType":"notebook","fontName":"","lineHeight":-1,"orientation":"portrait","pageCount":{},"textAlignment":"justify","textScale":1,"cPages":{{"lastOpened":{{"timestamp":"1:1","value":"{}"}},"original":{{"timestamp":"0:0","value":-1}},"pages":[{}],"uuids":[{{"first":"495ba59f-c943-2b5c-b455-3682f6948906","second":1}}]}}}}"#,
            pages.len(),
            pages.first().map_or("", |(page, _)| page),
            listed.join(",")
        );
        let mut files = vec![
            account.file(&format!("{id}.metadata"), metadata.as_bytes().to_vec()),
            account.file(&format!("{id}.content"), content.into_bytes()),
        ];
        for (page, bytes) in pages {
            files.push(account.file(&format!("{id}/{page}.rm"), bytes.clone()));
        }
        root.push(account.index(&id, files));
        let root = account.index(".", root);
        account.0.lock().unwrap().root = root.hash;
        (account, id)
    }

    /// `items` items, stored: a tenth folders, the rest small pdfs spread over them
    fn items(&self, items: usize) -> Vec<Entry> {
        let account = self;
        let folders = (items / 10).max(1);
        let mut root = Vec::with_capacity(items);
        for number in 0..items {
            let id = format!("aaaaaaaa-bbbb-4ccc-8ddd-{number:012x}");
            let (parent, kind) = if number < folders {
                (String::new(), "CollectionType")
            } else {
                (
                    format!("aaaaaaaa-bbbb-4ccc-8ddd-{:012x}", number % folders),
                    "DocumentType",
                )
            };
            let metadata = format!(
                r#"{{"createdTime":"1700000000000","lastModified":"1700000000000","parent":"{parent}","pinned":false,"type":"{kind}","visibleName":"item {number}"}}"#
            );
            let mut files = vec![account.file(&format!("{id}.metadata"), metadata.into_bytes())];
            if number < folders {
                files.push(account.file(&format!("{id}.content"), b"{\"tags\":[]}".to_vec()));
            } else {
                let pdf = format!("%PDF-1.4 item {number} {}", "x".repeat(2_000));
                let content = format!(
                    r#"{{"coverPageNumber":-1,"documentMetadata":{{}},"extraMetadata":{{}},"fileType":"pdf","fontName":"","formatVersion":1,"lineHeight":-1,"margins":125,"orientation":"portrait","originalPageCount":1,"pageCount":1,"sizeInBytes":"{}","textAlignment":"justify","textScale":1}}"#,
                    pdf.len()
                );
                files.push(account.file(&format!("{id}.content"), content.into_bytes()));
                files.push(account.file(&format!("{id}.pdf"), pdf.into_bytes()));
            }
            root.push(account.index(&id, files));
        }
        root
    }

    fn store(&self, bytes: Vec<u8>) -> String {
        let hash = sha256(&bytes);
        self.0
            .lock()
            .unwrap()
            .blobs
            .insert(hash.clone(), Bytes::from(bytes));
        hash
    }

    fn file(&self, name: &str, bytes: Vec<u8>) -> Entry {
        let size = bytes.len();
        Entry {
            hash: self.store(bytes),
            id: name.to_owned(),
            subfiles: 0,
            size,
        }
    }

    /// a schema 4 index of `entries`, stored, and the entry naming it
    fn index(&self, id: &str, mut entries: Vec<Entry>) -> Entry {
        entries.sort_by(|left, right| left.id.cmp(&right.id));
        let size: usize = entries.iter().map(|entry| entry.size).sum();
        let mut text = format!("4\n0:{id}:{}:{size}\n", entries.len());
        for entry in &entries {
            let _ = writeln!(
                text,
                "{}:0:{}:{}:{}",
                entry.hash, entry.id, entry.subfiles, entry.size
            );
        }
        Entry {
            hash: self.store(text.into_bytes()),
            id: id.to_owned(),
            subfiles: entries.len(),
            size,
        }
    }

    /// forget every blob larger than `bytes`
    pub fn drop_large(&self, bytes: usize) {
        self.0
            .lock()
            .unwrap()
            .blobs
            .retain(|_, blob| blob.len() <= bytes);
    }

    /// the account's generation, which every root write moves on
    pub fn generation(&self) -> u64 {
        self.0.lock().unwrap().generation
    }

    fn answer(&self, request: &Request, body: Option<&Bytes>) -> Result<Response, Unreachable> {
        let files = format!("{RAW_HOST}/sync/v3/files/");
        let mut state = self.0.lock().unwrap();
        if request.url.as_str() == format!("{RAW_HOST}/sync/v4/root") {
            let body = format!(
                r#"{{"hash":"{}","generation":{},"schemaVersion":4}}"#,
                state.root, state.generation
            );
            Ok(Response::new(200, body.into_bytes()))
        } else if request.url.as_str() == format!("{RAW_HOST}/sync/v3/root") {
            let sent: serde_json::Value =
                serde_json::from_slice(body.ok_or(Unreachable)?).map_err(|_| Unreachable)?;
            // as the cloud does, a write from a root another write moved on from is refused
            if sent["generation"].as_u64() != Some(state.generation) {
                return Ok(Response::new(
                    412,
                    b"{\"message\":\"precondition failed\"}\n".to_vec(),
                ));
            }
            sent["hash"]
                .as_str()
                .ok_or(Unreachable)?
                .clone_into(&mut state.root);
            state.generation += 1;
            for waker in state.listening.drain(..) {
                waker.wake();
            }
            let body = format!(
                r#"{{"hash":"{}","generation":{}}}"#,
                state.root, state.generation
            );
            Ok(Response::new(200, body.into_bytes()))
        } else if let Some(hash) = request.url.as_str().strip_prefix(&files) {
            if request.method == Method::Get {
                Ok(state.blobs.get(hash).map_or_else(
                    || Response::new(404, Vec::new()),
                    |bytes| Response::new(200, bytes.clone()),
                ))
            } else {
                let body = body.ok_or(Unreachable)?.clone();
                state.blobs.insert(hash.to_owned(), body);
                Ok(Response::new(200, Vec::new()))
            }
        } else {
            Err(Unreachable)
        }
    }
}

/// a network's round trip with jitter, its bandwidth and how many requests fly at once
#[derive(Debug, Clone, Copy)]
pub struct Network {
    /// the round trip of a request with no body to speak of
    pub round_trip: Duration,
    /// how far a round trip may stray either way, as a fraction of it
    pub jitter: f64,
    /// bytes a second, each way
    pub bandwidth: u64,
    /// how many requests of a batch are in flight at once
    pub concurrency: usize,
}

impl Network {
    /// a home connection to a cloud bucket: 80 ms ± 25%, 50 Mbit/s, sixteen at once
    pub const fn home() -> Self {
        Self {
            round_trip: Duration::from_millis(80),
            jitter: 0.25,
            bandwidth: 50_000_000 / 8,
            concurrency: 16,
        }
    }
}

/// what the platform was asked to do, for a benchmark to report
#[derive(Debug, Default)]
pub struct Counts {
    /// calls that crossed into the platform with requests: batches, uploads, downloads
    pub crossings: AtomicUsize,
    /// requests sent, however they were batched
    pub requests: AtomicUsize,
    /// calls to the store
    pub store_calls: AtomicUsize,
}

impl Counts {
    pub fn take(&self) -> (usize, usize, usize) {
        (
            self.crossings.swap(0, Ordering::SeqCst),
            self.requests.swap(0, Ordering::SeqCst),
            self.store_calls.swap(0, Ordering::SeqCst),
        )
    }
}

/// the account as a platform, optionally with a network's delays
#[derive(Debug)]
#[expect(
    clippy::partial_pub_fields,
    reason = "a test's platform: the account is all a test reads"
)]
pub struct AccountEnv {
    pub account: Account,
    network: Option<Network>,
    jitter: AtomicU64,
    store: CountedStore,
    state: Arc<MemoryState<Unreachable>>,
    pub counts: Arc<Counts>,
}

impl AccountEnv {
    pub fn new(account: Account) -> Self {
        Self::with_network(account, None)
    }

    /// the same, taking as long as `network` would
    pub fn over(account: Account, network: Network) -> Self {
        Self::with_network(account, Some(network))
    }

    fn with_network(account: Account, network: Option<Network>) -> Self {
        Self::holding(
            account,
            network,
            Arc::new(MemoryStore::new()),
            Arc::new(MemoryState::new()),
        )
    }

    /// the same over a store and saved state that outlive it, as a device's disk outlives a
    /// launch
    pub fn keeping(
        account: Account,
        held: Arc<MemoryStore<Unreachable>>,
        state: Arc<MemoryState<Unreachable>>,
    ) -> Self {
        Self::holding(account, None, held, state)
    }

    fn holding(
        account: Account,
        network: Option<Network>,
        held: Arc<MemoryStore<Unreachable>>,
        state: Arc<MemoryState<Unreachable>>,
    ) -> Self {
        let counts = Arc::new(Counts::default());
        Self {
            account,
            network,
            jitter: AtomicU64::new(0x9e37_79b9_7f4a_7c15),
            store: CountedStore {
                held,
                counts: Arc::clone(&counts),
            },
            state,
            counts,
        }
    }

    /// one round trip, jittered
    fn round_trip(&self, network: &Network) -> Duration {
        let mut state = self.jitter.load(Ordering::Relaxed);
        state ^= state << 13;
        state ^= state >> 7;
        state ^= state << 17;
        self.jitter.store(state, Ordering::Relaxed);
        let unit = f64::from(u32::try_from(state % 10_000).unwrap()) / 10_000.0;
        #[expect(
            clippy::suboptimal_flops,
            reason = "written as the formula reads; a fused multiply would move the benchmarks' timings"
        )]
        let factor = 1.0 + network.jitter * (2.0 * unit - 1.0);
        network.round_trip.mul_f64(factor)
    }

    fn transfer(network: &Network, bytes: usize) -> Duration {
        let nanos = u64::try_from(bytes).unwrap() * 1_000_000_000 / network.bandwidth;
        Duration::from_nanos(nanos)
    }

    /// wait as long as the network takes over requests of these sizes, so many at a time
    async fn wait_for(&self, sizes: &[usize]) {
        let Some(network) = self.network else {
            return;
        };
        let mut lanes = vec![Duration::ZERO; network.concurrency.max(1)];
        for size in sizes {
            let lane = lanes.iter_mut().min().unwrap();
            *lane += self.round_trip(&network) + Self::transfer(&network, *size);
        }
        tokio::time::sleep(lanes.into_iter().max().unwrap_or_default()).await;
    }
}

/// a store in memory that counts what it is asked
#[derive(Debug, Default)]
pub struct CountedStore {
    held: Arc<MemoryStore<Unreachable>>,
    counts: Arc<Counts>,
}

impl Store for CountedStore {
    type Error = Unreachable;

    async fn has(&self, hashes: &[FileHash]) -> Result<Vec<bool>, Unreachable> {
        self.counts.store_calls.fetch_add(1, Ordering::SeqCst);
        self.held.has(hashes).await
    }

    async fn get(&self, hash: FileHash) -> Result<Option<Bytes>, Unreachable> {
        self.counts.store_calls.fetch_add(1, Ordering::SeqCst);
        self.held.get(hash).await
    }

    async fn put(&self, blobs: &[Blob]) -> Result<(), Unreachable> {
        self.counts.store_calls.fetch_add(1, Ordering::SeqCst);
        self.held.put(blobs).await
    }

    async fn retain(&self, keep: &std::collections::HashSet<FileHash>) -> Result<(), Unreachable> {
        self.counts.store_calls.fetch_add(1, Ordering::SeqCst);
        self.held.retain(keep).await
    }
}

/// a notification socket that speaks whenever the account's root moves
#[derive(Debug)]
pub struct AccountSocket {
    account: Account,
    seen: u64,
}

const SYNC_COMPLETE: &str = r#"{"message":{"attributes":{"auth0UserID":"auth0|bench","event":"SyncComplete","sourceDeviceID":"bench-tablet"},"messageid":"1"}}"#;

impl Socket for AccountSocket {
    type Error = Unreachable;

    async fn receive(&mut self) -> Result<Frame, Unreachable> {
        std::future::poll_fn(|context| {
            let mut state = self.account.0.lock().unwrap();
            if state.generation > self.seen {
                self.seen = state.generation;
                Poll::Ready(Ok(Frame::Text(SYNC_COMPLETE.to_owned())))
            } else {
                state.listening.push(context.waker().clone());
                Poll::Pending
            }
        })
        .await
    }

    async fn close(&mut self) {}
}

impl AccountEnv {
    fn bytes_of(&self, body: Body<'_, Bytes>) -> Result<Bytes, BodyFailure<Unreachable>> {
        match body {
            Body::Given(bytes) => Ok(bytes.clone()),
            Body::Stored(hash) => self
                .store
                .held
                .get_now(hash)
                .ok_or(BodyFailure::Unavailable(hash)),
        }
    }
}

impl Platform for AccountEnv {
    type Error = Unreachable;
    type Body = Bytes;
    type Socket = AccountSocket;
    type Store = CountedStore;
    type State = Arc<MemoryState<Unreachable>>;

    async fn send_many(&self, requests: &[Request]) -> Vec<Result<HashedResponse, Unreachable>> {
        self.counts.crossings.fetch_add(1, Ordering::SeqCst);
        self.counts
            .requests
            .fetch_add(requests.len(), Ordering::SeqCst);
        let answers: Vec<Result<Response, Unreachable>> = requests
            .iter()
            .map(|request| self.account.answer(request, request.body.as_ref()))
            .collect();
        let sizes: Vec<usize> = requests
            .iter()
            .zip(&answers)
            .map(|(request, answer)| {
                request.body.as_ref().map_or(0, Bytes::len)
                    + answer.as_ref().map_or(0, |answer| answer.body.len())
            })
            .collect();
        self.wait_for(&sizes).await;
        answers
            .into_iter()
            .map(|answer| answer.map(HashedResponse::of))
            .collect()
    }

    async fn upload(
        &self,
        request: &Request,
        body: Body<'_, Bytes>,
    ) -> Result<Response, BodyFailure<Unreachable>> {
        self.counts.crossings.fetch_add(1, Ordering::SeqCst);
        self.counts.requests.fetch_add(1, Ordering::SeqCst);
        let bytes = self.bytes_of(body)?;
        self.wait_for(&[bytes.len()]).await;
        self.account
            .answer(request, Some(&bytes))
            .map_err(BodyFailure::Platform)
    }

    async fn download(
        &self,
        request: &Request,
        received: &Received,
    ) -> Result<Downloaded, Unreachable> {
        self.counts.crossings.fetch_add(1, Ordering::SeqCst);
        self.counts.requests.fetch_add(1, Ordering::SeqCst);
        let response = self.account.answer(request, None)?;
        self.wait_for(&[response.body.len()]).await;
        if response.is_success() {
            let hashes = BodyHashes::of(&response.body);
            received.report(hashes.size());
            self.store.held.put_now(hashes.sha256(), response.body);
            Ok(Downloaded::Stored {
                size: hashes.size(),
                sha256: hashes.sha256(),
            })
        } else {
            Ok(Downloaded::Refused(response))
        }
    }

    async fn hash(&self, body: Body<'_, Bytes>) -> Result<BodyHashes, BodyFailure<Unreachable>> {
        Ok(BodyHashes::of(&self.bytes_of(body)?))
    }

    async fn keep(&self, body: &Bytes) -> Result<BodyHashes, Unreachable> {
        let hashes = BodyHashes::of(body);
        self.store.held.put_now(hashes.sha256(), body.clone());
        Ok(hashes)
    }

    async fn connect(&self, _request: &Request) -> Result<Handshake<AccountSocket>, Unreachable> {
        self.counts.crossings.fetch_add(1, Ordering::SeqCst);
        self.wait_for(&[0]).await;
        Ok(Handshake::Open(AccountSocket {
            seen: self.account.generation(),
            account: self.account.clone(),
        }))
    }

    fn store(&self) -> &CountedStore {
        &self.store
    }

    fn state(&self) -> &Arc<MemoryState<Unreachable>> {
        &self.state
    }

    async fn sleep(&self, duration: Duration) {
        if self.network.is_some() {
            tokio::time::sleep(duration).await;
        }
    }
}

fn options() -> rmapi::ClientOptions {
    rmapi::ClientOptions {
        raw_host: RAW_HOST.into(),
        ..rmapi::ClientOptions::default()
    }
}

/// the session token a client starts with, a jwt whose device id is `a-device`
fn given_session() -> rmapi::SessionToken {
    rmapi::SessionToken::parse("a.eyJkZXZpY2UtaWQiOiJhLWRldmljZSJ9.session").unwrap()
}

pub fn session(account: &Account) -> rmapi::Client<AccountEnv> {
    rmapi::Client::from_session(
        AccountEnv::new(account.clone()),
        given_session(),
        &options(),
    )
}

/// a client over `account` whose store is `held` and whose saved state is `state`
pub fn session_keeping(
    account: &Account,
    held: &Arc<MemoryStore<Unreachable>>,
    state: &Arc<MemoryState<Unreachable>>,
) -> rmapi::Client<AccountEnv> {
    rmapi::Client::from_session(
        AccountEnv::keeping(account.clone(), Arc::clone(held), Arc::clone(state)),
        given_session(),
        &options(),
    )
}

/// a client over `account` that takes as long as `network` would
pub fn session_over(account: &Account, network: Network) -> rmapi::Client<AccountEnv> {
    rmapi::Client::from_session(
        AccountEnv::over(account.clone(), network),
        given_session(),
        &options(),
    )
}

pub fn block_on<T>(future: impl Future<Output = T>) -> T {
    tokio::runtime::Builder::new_current_thread()
        .build()
        .unwrap()
        .block_on(future)
}

/// run `future` on a runtime whose clock moves only when everything waits
pub fn block_on_paused<T>(future: impl Future<Output = T>) -> T {
    tokio::runtime::Builder::new_current_thread()
        .enable_time()
        .start_paused(true)
        .build()
        .unwrap()
        .block_on(future)
}
