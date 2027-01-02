//! the [`Platform`] for tokio, built on reqwest and tokio-tungstenite

/// the impl of a trait for an enum of a `Memory` and a `Files` variant, each call forwarded to
/// the variant held
macro_rules! forward_by_variant {
    ($trait:ident for $type:ident {
        $(async fn $method:ident(&self $(, $arg:ident: $arg_type:ty)*) -> $output:ty;)*
    }) => {
        impl $trait for $type {
            type Error = NativeError;

            $(async fn $method(&self $(, $arg: $arg_type)*) -> $output {
                match self {
                    Self::Memory(memory) => memory.$method($($arg),*).await,
                    Self::Files(files) => files.$method($($arg),*).await,
                }
            })*
        }
    };
}

mod error;
mod socket;
mod state;
mod store;

pub use error::NativeError;
/// the reqwest client of [`NativeOptions::client`]
pub use reqwest::Client as HttpClient;
/// the reqwest builder of [`NativeOptions::client_builder`]
pub use reqwest::ClientBuilder as HttpClientBuilder;
pub use socket::NativeSocket;
pub use state::{NativeState, StateDir};
pub use store::{FileStore, NativeStore};

use crate::auth::AccountId;
use crate::backoff::{BASE_BACKOFF, MAX_BACKOFF};
use crate::entities::FileHash;
use crate::platform::{
    Blob, BodyHashes, DEFAULT_MAX_BATCH, Downloaded, Handshake, HashedResponse, Method, Platform,
    Received, Request, Response, Store as _,
};
use crate::platform::{Body, BodyFailure};
use bytes::{Bytes, BytesMut};
use futures_util::{StreamExt as _, TryStreamExt as _};
use sha2::{Digest as _, Sha256};
use std::fmt::{self, Formatter};
use std::num::NonZeroUsize;
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::time::Duration;
use tokio::io::{AsyncReadExt as _, AsyncWriteExt as _};
use tokio::sync::Semaphore;

/// the status that asks a client to slow down
const TOO_MANY_REQUESTS: u16 = 429;
/// the default number of requests of a batch in flight at once
const DEFAULT_CONCURRENCY: NonZeroUsize = NonZeroUsize::new(32).unwrap();
/// the default time a socket may be silent before a ping, and the time a pong may take
const DEFAULT_PING_INTERVAL: Duration = Duration::from_secs(30);
/// the bytes of a file read or copied at a time
const CHUNK: usize = 256 * 1024;
/// the default time a connection may take to open
const DEFAULT_CONNECT_TIMEOUT: Duration = Duration::from_secs(30);
/// the default time a request may go without a byte of its response
const DEFAULT_READ_TIMEOUT: Duration = Duration::from_secs(60);

/// a body to upload, either bytes or a file
#[derive(Debug, Clone)]
pub struct NativeBody {
    held: Held,
}

#[derive(Debug, Clone)]
enum Held {
    Bytes(Bytes),
    File(PathBuf),
}

impl NativeBody {
    /// create a body from bytes in memory
    #[must_use]
    pub fn from_bytes(bytes: impl Into<Bytes>) -> Self {
        Self {
            held: Held::Bytes(bytes.into()),
        }
    }

    /// create a body from a file
    #[must_use]
    pub fn from_file(path: impl Into<PathBuf>) -> Self {
        Self {
            held: Held::File(path.into()),
        }
    }
}

/// the bytes or the file of a resolved body
enum Payload {
    Bytes(Bytes),
    File(PathBuf, u64),
}

/// the callback of [`NativeOptions::on_answer`], given each request and the status of its answer
///
/// Any `Fn(&Request, u16) + Send + Sync + 'static` is one.
pub trait OnAnswer: Send + Sync + 'static {
    /// note that `request` was answered with `status`
    fn answered(&self, request: &Request, status: u16);
}

impl<Callback: Fn(&Request, u16) + Send + Sync + 'static> OnAnswer for Callback {
    fn answered(&self, request: &Request, status: u16) {
        self(request, status);
    }
}

/// the default [`OnAnswer`], which does nothing
#[derive(Debug, Clone, Copy, Default)]
pub struct IgnoreAnswers;

impl OnAnswer for IgnoreAnswers {
    fn answered(&self, _: &Request, _: u16) {}
}

/// the http client, retries, batching and socket of a [`NativePlatform`]
pub struct NativeOptions<A: OnAnswer = IgnoreAnswers> {
    /// the reqwest client to send through, best built from
    /// [`client_builder`](Self::client_builder) (default: 30 second connect and 60 second
    /// read timeouts)
    pub client: reqwest::Client,
    /// how many times a request is retried after a transient failure (default: 3)
    pub max_transient_retries: u32,
    /// how many requests are in flight at once, across every batch the platform sends
    /// (default: 32)
    ///
    /// A call that has started and is no longer polled still counts the requests it has out.
    /// So awaiting another call while it is paused, as in a branch of a `select!` over a pinned
    /// sync, can wait forever: poll both together, such as with `join!`, spawn one, or drop it.
    pub concurrency: NonZeroUsize,
    /// the most requests in one batch and blobs in one store call (default: 32)
    pub max_batch: NonZeroUsize,
    /// how long a notification socket waits to open, between pings, and for each pong
    /// (default: 30 seconds)
    pub ping_interval: Duration,
    /// a callback given each request and the status of each answer, retried or not, set with
    /// [`with_on_answer`](Self::with_on_answer) (default: [`IgnoreAnswers`])
    pub on_answer: A,
}

impl Default for NativeOptions {
    fn default() -> Self {
        Self {
            client: default_client(),
            max_transient_retries: 3,
            concurrency: DEFAULT_CONCURRENCY,
            max_batch: DEFAULT_MAX_BATCH,
            ping_interval: DEFAULT_PING_INTERVAL,
            on_answer: IgnoreAnswers,
        }
    }
}

impl<A: OnAnswer> NativeOptions<A> {
    /// these options with `on_answer` called on each answer
    #[must_use]
    pub fn with_on_answer<B: OnAnswer>(self, on_answer: B) -> NativeOptions<B> {
        NativeOptions {
            client: self.client,
            max_transient_retries: self.max_transient_retries,
            concurrency: self.concurrency,
            max_batch: self.max_batch,
            ping_interval: self.ping_interval,
            on_answer,
        }
    }
}

impl NativeOptions {
    /// a builder of [`HttpClient`]s over rustls with ring and webpki's roots, as the default
    /// client is
    ///
    /// A plain [`HttpClient::builder`] has no TLS provider to build with, and panics on
    /// [`build`](HttpClientBuilder::build) unless the program installed one first.
    ///
    /// # Panics
    /// Never, as ring supports every protocol version rustls takes as safe.
    #[expect(
        clippy::expect_used,
        reason = "ring supports every protocol version rustls takes as safe"
    )]
    pub fn client_builder() -> HttpClientBuilder {
        let roots = rustls::RootCertStore {
            roots: webpki_roots::TLS_SERVER_ROOTS.to_vec(),
        };
        let mut tls = rustls::ClientConfig::builder_with_provider(Arc::new(
            rustls::crypto::ring::default_provider(),
        ))
        .with_safe_default_protocol_versions()
        .expect("ring supports the safe default protocol versions")
        .with_root_certificates(roots)
        .with_no_client_auth();
        // reqwest sets this only on a config it builds itself
        tls.alpn_protocols = vec![b"http/1.1".to_vec()];
        reqwest::Client::builder().tls_backend_preconfigured(tls)
    }
}

/// the client of [`NativeOptions::default`]
#[expect(
    clippy::expect_used,
    reason = "a builder with its TLS config set and two timeouts has nothing left to fail on"
)]
fn default_client() -> reqwest::Client {
    NativeOptions::client_builder()
        .connect_timeout(DEFAULT_CONNECT_TIMEOUT)
        .read_timeout(DEFAULT_READ_TIMEOUT)
        .build()
        .expect("the default client builds")
}

impl<A: OnAnswer> fmt::Debug for NativeOptions<A> {
    fn fmt(&self, formatter: &mut Formatter<'_>) -> fmt::Result {
        formatter
            .debug_struct("NativeOptions")
            .field("max_transient_retries", &self.max_transient_retries)
            .field("concurrency", &self.concurrency)
            .field("max_batch", &self.max_batch)
            .field("ping_interval", &self.ping_interval)
            .finish_non_exhaustive()
    }
}

/// a [`Platform`] built on reqwest and tokio
///
/// [`NativeOptions`] sets its http client, retries, batching and socket. A request that may
/// be sent again is retried with backoff after a network failure, a 5xx or a 429. Blobs are
/// kept in a [`NativeStore`] and a library's saved state in a [`NativeState`], both in memory
/// by default.
///
/// [`in_directory`](Self::in_directory) keeps both on disk, in a directory for the account
/// inside the one given, so another account signed in there sees none of them: blobs in
/// `<account>/blobs` and the saved state in `<account>/state`, where `<account>` is the
/// account's [`storage_name`](AccountId::storage_name). Signing out removes the account's
/// directory.
///
/// Its [`machine_id`](Platform::machine_id) is the system's machine id hashed with the user
/// running it, so two users of one machine get different ids: the hardware uuid on macOS,
/// `/var/lib/dbus/machine-id` or else `/etc/machine-id` on Linux and `MachineGuid` on Windows,
/// with the user id on macOS and Linux and the user name on Windows.
///
/// # Examples
///
/// A platform that keeps blobs in files, with shorter timeouts and a trace of every
/// response.
///
/// ```no_run
/// # async fn example() -> Result<(), Box<dyn std::error::Error>> {
/// use rmapi::platform::native::{NativeOptions, NativePlatform};
/// use rmapi::{Client, ClientOptions, DeviceToken};
/// use std::time::Duration;
///
/// let client = NativeOptions::client_builder()
///     .connect_timeout(Duration::from_secs(10))
///     .read_timeout(Duration::from_secs(30))
///     .build()?;
/// let options = NativeOptions {
///     client,
///     ..NativeOptions::default()
/// }
/// .with_on_answer(|request: &rmapi::platform::Request, status| {
///     eprintln!("{status} {}", request.url.as_str());
/// });
/// let device = DeviceToken::parse(std::fs::read_to_string("device-token")?)?;
/// let platform = NativePlatform::in_directory("rmapi", device.account(), options);
/// let api = Client::new(platform, &device, &ClientOptions::default());
/// # Ok(())
/// # }
/// ```
pub struct NativePlatform<A: OnAnswer = IgnoreAnswers> {
    options: NativeOptions<A>,
    store: NativeStore,
    state: NativeState,
    in_flight: Semaphore,
}

impl<A: OnAnswer> fmt::Debug for NativePlatform<A> {
    fn fmt(&self, formatter: &mut Formatter<'_>) -> fmt::Result {
        formatter
            .debug_struct("NativePlatform")
            .field("options", &self.options)
            .field("store", &self.store)
            .field("state", &self.state)
            .finish_non_exhaustive()
    }
}

impl Default for NativePlatform {
    fn default() -> Self {
        Self::new(
            NativeStore::default(),
            NativeState::default(),
            NativeOptions::default(),
        )
    }
}

impl<A: OnAnswer> NativePlatform<A> {
    /// create a platform that keeps blobs in `store` and a library's saved state in `state`
    #[must_use]
    pub const fn new(store: NativeStore, state: NativeState, options: NativeOptions<A>) -> Self {
        let concurrency = options.concurrency.get();
        let permits = if concurrency < Semaphore::MAX_PERMITS {
            concurrency
        } else {
            Semaphore::MAX_PERMITS
        };
        Self {
            options,
            store,
            state,
            in_flight: Semaphore::const_new(permits),
        }
    }

    /// create a platform that keeps `account`'s blobs in files under
    /// `<directory>/<account>/blobs` and a library's saved state in a [`StateDir`] at
    /// `<directory>/<account>/state`, where `<account>` is its
    /// [`storage_name`](AccountId::storage_name)
    #[must_use]
    pub fn in_directory(
        directory: impl AsRef<Path>,
        account: &AccountId,
        options: NativeOptions<A>,
    ) -> Self {
        let directory = directory.as_ref().join(account.storage_name());
        Self::new(
            NativeStore::Files(FileStore::in_account(directory.join("blobs"))),
            NativeState::Files(StateDir::in_account(directory.join("state"))),
            options,
        )
    }

    fn builder(&self, request: &Request) -> reqwest::RequestBuilder {
        let method = match request.method {
            Method::Get => reqwest::Method::GET,
            Method::Put => reqwest::Method::PUT,
            Method::Post => reqwest::Method::POST,
        };
        let mut builder = self.options.client.request(method, &request.url);
        for (name, value) in &request.headers {
            builder = builder.header(*name, &**value);
        }
        builder
    }

    /// send what `make` builds and read the response with `read`, retrying while `request` allows
    async fn send_retrying<Make, Built, Read, Reading, Answer>(
        &self,
        request: &Request,
        make: Make,
        read: Read,
    ) -> Result<Answer, NativeError>
    where
        Make: Fn() -> Built,
        Built: Future<Output = Result<reqwest::RequestBuilder, NativeError>>,
        Read: Fn(u16, reqwest::Response) -> Reading,
        Reading: Future<Output = Result<Answer, NativeError>>,
    {
        let mut attempt = 0;
        loop {
            let retries_left = request.retryable && attempt < self.options.max_transient_retries;
            // safe to repeat without a whole answer, since non-idempotent writes are unretryable
            let failed = match make().await?.send().await {
                Ok(response) => {
                    let status = response.status().as_u16();
                    self.options.on_answer.answered(request, status);
                    if retries_left && (status >= 500 || status == TOO_MANY_REQUESTS) {
                        None
                    } else {
                        match read(status, response).await {
                            Ok(answer) => return Ok(answer),
                            Err(error) => Some(error),
                        }
                    }
                }
                Err(error) => Some(NativeError::http(error)),
            };
            match failed {
                Some(error) if !(retries_left && matches!(error, NativeError::Http(_))) => {
                    return Err(error);
                }
                _ => {
                    self.backoff(attempt).await;
                    attempt = attempt.saturating_add(1);
                }
            }
        }
    }

    async fn send_one(&self, request: &Request) -> Result<Response, NativeError> {
        self.send_retrying(
            request,
            || async move {
                let mut builder = self.builder(request);
                if let Some(body) = &request.body {
                    // hyper omits an empty body's length, which the auth host answers with 411
                    builder = builder
                        .header(reqwest::header::CONTENT_LENGTH, body.len())
                        .body(body.clone());
                }
                Ok(builder)
            },
            |status, response| async move {
                if request.status_only {
                    // dropped unread, which closes the connection rather than draining it
                    drop(response);
                    Ok(Response::new(status, Bytes::new()))
                } else {
                    whole(status, response).await
                }
            },
        )
        .await
    }

    /// wait with exponential backoff and full jitter
    async fn backoff(&self, attempt: u32) {
        crate::backoff::wait(self, BASE_BACKOFF, MAX_BACKOFF, attempt).await;
    }

    /// the bytes or the file of `body`
    async fn payload(
        &self,
        body: Body<'_, NativeBody>,
    ) -> Result<Payload, BodyFailure<NativeError>> {
        match body {
            Body::Given(NativeBody {
                held: Held::Bytes(bytes),
            }) => Ok(Payload::Bytes(bytes.clone())),
            Body::Given(NativeBody {
                held: Held::File(path),
            }) => match tokio::fs::metadata(path).await {
                Ok(metadata) => Ok(Payload::File(path.clone(), metadata.len())),
                Err(error) => Err(BodyFailure::Platform(error.into())),
            },
            Body::Stored(hash) => match &self.store {
                NativeStore::Memory(memory) => memory
                    .get_now(hash)
                    .map(Payload::Bytes)
                    .ok_or(BodyFailure::Unavailable(hash)),
                NativeStore::Files(files) => {
                    let path = files.path_for(hash);
                    match tokio::fs::metadata(&path).await {
                        Ok(metadata) => Ok(Payload::File(path, metadata.len())),
                        Err(error) if error.kind() == std::io::ErrorKind::NotFound => {
                            Err(BodyFailure::Unavailable(hash))
                        }
                        Err(error) => Err(BodyFailure::Platform(error.into())),
                    }
                }
            },
        }
    }

    /// store a body as it arrives, under the digest of what arrived
    async fn keep_arriving(
        &self,
        response: reqwest::Response,
        received: &Received,
    ) -> Result<Downloaded, NativeError> {
        let mut chunks = response.bytes_stream();
        let mut hasher = BodyHasher::default();
        received.report(0);
        match &self.store {
            NativeStore::Memory(memory) => {
                let mut held = BytesMut::new();
                while let Some(chunk) = chunks.try_next().await.map_err(NativeError::http)? {
                    hasher.update(&chunk);
                    held.extend_from_slice(&chunk);
                    received.report(hasher.size);
                }
                let BodyHashes { sha256, size, .. } = hasher.finish();
                memory.put_now(sha256, held.freeze());
                Ok(Downloaded::Stored { size, sha256 })
            }
            NativeStore::Files(files) => {
                // removed again if this is dropped or fails before the file is in place
                let temporary = files.temporary();
                if let Some(parent) = temporary.path().parent() {
                    tokio::fs::create_dir_all(parent).await?;
                }
                let mut file = tokio::fs::File::create(temporary.path()).await?;
                while let Some(chunk) = chunks.try_next().await.map_err(NativeError::http)? {
                    hasher.update(&chunk);
                    file.write_all(&chunk).await?;
                    received.report(hasher.size);
                }
                file.sync_all().await?;
                let BodyHashes { sha256, size, .. } = hasher.finish();
                files.commit(temporary, sha256).await?;
                Ok(Downloaded::Stored { size, sha256 })
            }
        }
    }
}

/// a response with its whole body
async fn whole(status: u16, response: reqwest::Response) -> Result<Response, NativeError> {
    Ok(Response::new(
        status,
        response.bytes().await.map_err(NativeError::http)?,
    ))
}

/// the hashes of a body, taken a chunk at a time
#[derive(Default)]
struct BodyHasher {
    sha: Sha256,
    crc: u32,
    size: u64,
}

impl BodyHasher {
    /// hash the next chunk of the body
    fn update(&mut self, chunk: &[u8]) {
        self.sha.update(chunk);
        self.crc = crc32c::crc32c_append(self.crc, chunk);
        self.size = self.size.saturating_add(chunk.len() as u64);
    }

    /// the hashes of every chunk so far
    fn finish(self) -> BodyHashes {
        BodyHashes {
            sha256: FileHash::from_bytes(<[u8; 32]>::from(self.sha.finalize())),
            crc32c: self.crc,
            size: self.size,
        }
    }
}

/// the hashes of a file, read a chunk at a time
async fn hash_file(path: &Path) -> Result<BodyHashes, NativeError> {
    let mut file = tokio::fs::File::open(path).await?;
    let mut hasher = BodyHasher::default();
    let mut buffer = vec![0; CHUNK];
    loop {
        let read = file.read(&mut buffer).await?;
        let Some(chunk) = buffer.get(..read).filter(|chunk| !chunk.is_empty()) else {
            break;
        };
        hasher.update(chunk);
    }
    Ok(hasher.finish())
}

/// a file as a request body, read a chunk at a time as it is sent
fn file_body(file: tokio::fs::File) -> reqwest::Body {
    let chunks = futures_util::stream::try_unfold(file, |mut file| async move {
        let mut buffer = vec![0; CHUNK];
        let read = file.read(&mut buffer).await?;
        if read == 0 {
            Ok::<_, std::io::Error>(None)
        } else {
            buffer.truncate(read);
            Ok(Some((Bytes::from(buffer), file)))
        }
    });
    reqwest::Body::wrap_stream(chunks)
}

impl<A: OnAnswer> Platform for NativePlatform<A> {
    type Error = NativeError;
    type Body = NativeBody;
    type Socket = NativeSocket;
    type Store = NativeStore;
    type State = NativeState;

    async fn send_many(&self, requests: &[Request]) -> Vec<Result<HashedResponse, NativeError>> {
        // collected first, since a closure over a borrowed request held here is not provably Send
        let sends: Vec<_> = requests
            .iter()
            .map(|request| async move {
                // never closed, so acquiring only waits
                let _permit = self.in_flight.acquire().await;
                self.send_one(request).await.map(HashedResponse::of)
            })
            .collect();
        futures_util::stream::iter(sends)
            .buffered(self.options.concurrency.get())
            .collect()
            .await
    }

    async fn upload(
        &self,
        request: &Request,
        body: Body<'_, NativeBody>,
    ) -> Result<Response, BodyFailure<NativeError>> {
        let payload = &self.payload(body).await?;
        self.send_retrying(
            request,
            || async move {
                let builder = self.builder(request);
                Ok(match &payload {
                    Payload::Bytes(bytes) => builder
                        .header(reqwest::header::CONTENT_LENGTH, bytes.len())
                        .body(bytes.clone()),
                    Payload::File(path, size) => builder
                        .header(reqwest::header::CONTENT_LENGTH, *size)
                        .body(file_body(tokio::fs::File::open(path).await?)),
                })
            },
            whole,
        )
        .await
        .map_err(BodyFailure::Platform)
    }

    async fn download(
        &self,
        request: &Request,
        received: &Received,
    ) -> Result<Downloaded, NativeError> {
        self.send_retrying(
            request,
            || async move { Ok(self.builder(request)) },
            |status, response| async move {
                if (200..300).contains(&status) {
                    self.keep_arriving(response, received).await
                } else {
                    whole(status, response).await.map(Downloaded::Refused)
                }
            },
        )
        .await
    }

    async fn hash(
        &self,
        body: Body<'_, NativeBody>,
    ) -> Result<BodyHashes, BodyFailure<NativeError>> {
        match self.payload(body).await? {
            Payload::Bytes(bytes) => Ok(BodyHashes::of(&bytes)),
            Payload::File(path, _) => hash_file(&path).await.map_err(BodyFailure::Platform),
        }
    }

    async fn keep(&self, body: &NativeBody) -> Result<BodyHashes, NativeError> {
        match (&self.store, &body.held) {
            (NativeStore::Files(files), Held::File(path)) => files.keep_file(path).await,
            (store, Held::Bytes(bytes)) => {
                let hashes = BodyHashes::of(bytes);
                store
                    .put(&[Blob::new(hashes.sha256, bytes.clone())])
                    .await?;
                Ok(hashes)
            }
            (NativeStore::Memory(memory), Held::File(path)) => {
                let bytes = Bytes::from(tokio::fs::read(path).await?);
                let hashes = BodyHashes::of(&bytes);
                memory.put_now(hashes.sha256, bytes);
                Ok(hashes)
            }
        }
    }

    async fn connect(&self, request: &Request) -> Result<Handshake<NativeSocket>, NativeError> {
        socket::connect(request, self.options.ping_interval).await
    }

    fn store(&self) -> &NativeStore {
        &self.store
    }

    fn state(&self) -> &NativeState {
        &self.state
    }

    fn max_batch(&self) -> NonZeroUsize {
        self.options.max_batch
    }

    async fn sleep(&self, duration: Duration) {
        tokio::time::sleep(duration).await;
    }

    fn machine_id(&self) -> impl Future<Output = Option<[u8; 32]>> {
        std::future::ready(machine_id())
    }
}

/// the SHA-256 of the system's machine id and the user running this, if it has a machine id
#[cfg(any(target_os = "linux", target_os = "macos", target_os = "windows"))]
fn machine_id() -> Option<[u8; 32]> {
    machine_uid::get()
        .ok()
        .filter(|id| names_machine(id))
        .map(|machine| machine_of_user(&machine, &os_user()))
}

/// whether `id` is a machine's own, and not the placeholder systemd leaves until the first
/// boot sets one
#[cfg(any(target_os = "linux", target_os = "macos", target_os = "windows"))]
fn names_machine(id: &str) -> bool {
    !matches!(id.trim(), "" | "uninitialized")
}

/// the SHA-256 of the machine id `machine` and the user `user`, a line each, as rmapi-ffi
/// hashes them
#[cfg(any(target_os = "linux", target_os = "macos", target_os = "windows"))]
fn machine_of_user(machine: &str, user: &str) -> [u8; 32] {
    Sha256::digest(format!("{machine}\n{user}").as_bytes()).into()
}

/// the id of the user running this
#[cfg(any(target_os = "linux", target_os = "macos"))]
fn os_user() -> String {
    rustix::process::getuid().as_raw().to_string()
}

/// the name of the user running this, or empty where it is not set
#[cfg(target_os = "windows")]
fn os_user() -> String {
    std::env::var("USERNAME").unwrap_or_default()
}

/// none, as the crate reads a machine id only on Linux, macOS and Windows
#[cfg(not(any(target_os = "linux", target_os = "macos", target_os = "windows")))]
const fn machine_id() -> Option<[u8; 32]> {
    None
}

#[cfg(test)]
mod tests;
