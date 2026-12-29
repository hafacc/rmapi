//! the shared fake cloud with its checks off behind a `Platform`, for the allocation tests and
//! the benchmarks

use rmapi::Bytes;
use rmapi::FileHash;
use rmapi::Parent;
use rmapi::platform::{
    Blob, BodyHashes, Downloaded, Handshake, HashedResponse, MemoryState, MemoryStore, Platform,
    Received, Request, Response, Store,
};
use rmapi::platform::{Body, BodyFailure};
pub use rmapi::testing::Unreachable;
use rmapi::testing::{CloudOptions, CloudSocket, FakeCloud};
use std::sync::Arc;
use std::sync::atomic::{AtomicU64, AtomicUsize, Ordering};
use std::time::Duration;

/// one account, shared by every client over it
#[derive(Debug, Clone)]
pub struct Account(pub FakeCloud);

impl Account {
    /// an account holding nothing
    pub fn new() -> Self {
        Self(FakeCloud::new(&CloudOptions {
            checks: false,
            ..CloudOptions::default()
        }))
    }

    /// an account of `items` items: a tenth folders, the rest small pdfs spread over them
    pub fn seeded(items: usize) -> Self {
        let account = Self::new();
        let mut seeding = account.0.seeding();
        Self::items(&mut seeding, items);
        seeding.put().unwrap();
        account
    }

    /// the account every benchmark shares, of `items` items: a tenth folders, half pdfs and
    /// the rest notebooks drawn from `pages`
    pub fn sample(items: u32, pages: &[&[u8]]) -> Self {
        let account = Self::new();
        account
            .0
            .seeding()
            .sample_account(items, pages)
            .put()
            .unwrap();
        account
    }

    /// an account of `items` items and a notebook of `pages`, each an id and its `.rm` file
    pub fn with_notebook(items: usize, pages: &[(&str, Vec<u8>)]) -> (Self, String) {
        let account = Self::new();
        let mut seeding = account.0.seeding();
        Self::items(&mut seeding, items);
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
        let names: Vec<String> = [format!("{id}.metadata"), format!("{id}.content")]
            .into_iter()
            .chain(pages.iter().map(|(page, _)| format!("{id}/{page}.rm")))
            .collect();
        let bodies: Vec<&[u8]> = [metadata.as_bytes(), content.as_bytes()]
            .into_iter()
            .chain(pages.iter().map(|(_, bytes)| bytes.as_slice()))
            .collect();
        let files: Vec<(&str, &[u8])> = names.iter().map(String::as_str).zip(bodies).collect();
        seeding.files(&id, &files);
        seeding.put().unwrap();
        (account, id)
    }

    /// `items` items: a tenth folders, the rest small pdfs spread over them
    fn items(seeding: &mut rmapi::testing::Seeding, items: usize) {
        let folders = (items / 10).max(1);
        for number in 0..items {
            let id = format!("aaaaaaaa-bbbb-4ccc-8ddd-{number:012x}");
            let name = format!("item {number}");
            if number < folders {
                seeding.folder(&id, &name, Parent::Root);
            } else {
                let parent = rmapi::ItemId::parse(&format!(
                    "aaaaaaaa-bbbb-4ccc-8ddd-{:012x}",
                    number % folders
                ))
                .unwrap();
                let pdf = format!("%PDF-1.4 item {number} {}", "x".repeat(2_000));
                seeding.pdf(&id, &name, Parent::Folder(parent), pdf.as_bytes());
            }
        }
    }

    /// forget every blob larger than `bytes`
    pub fn drop_large(&self, bytes: usize) {
        self.0.forget_blobs_over(bytes as u64);
    }

    /// the account's generation, which every root write moves on
    pub fn generation(&self) -> u64 {
        self.0.generation()
    }

    fn answer(&self, request: &Request) -> Result<Response, Unreachable> {
        self.0.answer(request)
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
    /// how many requests of a platform are in flight at once, from every call together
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
    /// one permit for each request that may be in flight
    in_flight: tokio::sync::Semaphore,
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
            in_flight: tokio::sync::Semaphore::new(
                network.map_or(1, |network| network.concurrency.max(1)),
            ),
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

    /// wait as long as the network takes over requests of these sizes, each once it has a
    /// permit
    async fn wait_for(&self, sizes: &[usize]) {
        let Some(network) = self.network else {
            return;
        };
        futures_util::future::join_all(sizes.iter().map(async |size| {
            let _permit = self.in_flight.acquire().await.unwrap();
            tokio::time::sleep(self.round_trip(&network) + Self::transfer(&network, *size)).await;
        }))
        .await;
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

    async fn clear(&self) -> Result<(), Unreachable> {
        self.counts.store_calls.fetch_add(1, Ordering::SeqCst);
        self.held.clear().await
    }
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
    type Socket = CloudSocket;
    type Store = CountedStore;
    type State = Arc<MemoryState<Unreachable>>;

    async fn send_many(&self, requests: &[Request]) -> Vec<Result<HashedResponse, Unreachable>> {
        self.counts.crossings.fetch_add(1, Ordering::SeqCst);
        self.counts
            .requests
            .fetch_add(requests.len(), Ordering::SeqCst);
        let answers: Vec<Result<Response, Unreachable>> = requests
            .iter()
            .map(|request| self.account.answer(request))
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
        let mut sent = request.clone();
        sent.body = Some(bytes);
        self.account.answer(&sent).map_err(BodyFailure::Platform)
    }

    async fn download(
        &self,
        request: &Request,
        received: &Received,
    ) -> Result<Downloaded, Unreachable> {
        self.counts.crossings.fetch_add(1, Ordering::SeqCst);
        self.counts.requests.fetch_add(1, Ordering::SeqCst);
        let response = self.account.answer(request)?;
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

    async fn connect(&self, request: &Request) -> Result<Handshake<CloudSocket>, Unreachable> {
        self.counts.crossings.fetch_add(1, Ordering::SeqCst);
        self.wait_for(&[0]).await;
        self.account.0.connect(request)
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
    rmapi::testing::client_options()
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
