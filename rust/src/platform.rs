//! the [`Platform`] trait a host implements
//!
//! A platform supplies http, hashing, a blob store, a store for a library's saved state, a
//! websocket, a timer and, where the host has one, an id of the machine and its user. Use
//! [`NativePlatform`][crate::platform::native::NativePlatform] on tokio, or implement the
//! trait for another host.
#![cfg_attr(
    not(feature = "native"),
    doc = "",
    doc = "[crate::platform::native::NativePlatform]: crate#features"
)]

#[cfg(feature = "native")]
pub mod native;

use crate::entities::FileHash;
use bytes::Bytes;
use futures_util::task::AtomicWaker;
use std::collections::HashSet;
use std::error::Error as StdError;
use std::fmt::{self, Debug, Display, Formatter};
use std::num::NonZeroUsize;
use std::sync::Arc;
use std::sync::atomic::{AtomicU64, Ordering};
use std::time::Duration;

/// the http methods this crate uses
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
#[non_exhaustive]
pub enum Method {
    /// read a blob, an index, or the root pointer
    Get,
    /// write a blob, or compare-and-swap the root pointer
    Put,
    /// register, exchange a token, or hand a file to the ingestion endpoint
    Post,
}

impl Method {
    /// the method name as sent
    #[must_use]
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Get => "GET",
            Self::Put => "PUT",
            Self::Post => "POST",
        }
    }
}

/// one request to make
#[derive(Clone, PartialEq, Eq)]
#[non_exhaustive]
pub struct Request {
    /// the method
    pub method: Method,
    /// the full url
    pub url: String,
    /// the headers to send, in order, each a name and a value
    pub headers: Vec<(&'static str, Arc<str>)>,
    /// the body to send, if any
    pub body: Option<Bytes>,
    /// whether the request may be sent again after it got no answer (default: true)
    pub retryable: bool,
    /// whether only the status is wanted and the body is not read (default: false)
    pub status_only: bool,
}

impl Request {
    /// create a retryable request that reads the whole answer
    #[must_use]
    pub fn new(
        method: Method,
        url: impl Into<String>,
        headers: Vec<(&'static str, Arc<str>)>,
        body: Option<Bytes>,
    ) -> Self {
        Self {
            method,
            url: url.into(),
            headers,
            body,
            retryable: true,
            status_only: false,
        }
    }

    /// the value of the first header called `name`, ignoring case
    #[must_use]
    pub fn header(&self, name: &str) -> Option<&str> {
        self.headers
            .iter()
            .find(|(held, _)| held.eq_ignore_ascii_case(name))
            .map(|(_, value)| &**value)
    }
}

/// the request with its `authorization` header hidden and its body as a length, since both
/// can hold a token
impl Debug for Request {
    fn fmt(&self, formatter: &mut Formatter<'_>) -> fmt::Result {
        formatter
            .debug_struct("Request")
            .field("method", &self.method)
            .field("url", &self.url)
            .field("headers", &Headers(&self.headers))
            .field("body", &self.body.as_ref().map(|body| Length(body.len())))
            .field("retryable", &self.retryable)
            .field("status_only", &self.status_only)
            .finish()
    }
}

/// headers to show, with the value of `authorization` hidden
struct Headers<'headers>(&'headers [(&'static str, Arc<str>)]);

impl Debug for Headers<'_> {
    fn fmt(&self, formatter: &mut Formatter<'_>) -> fmt::Result {
        let shown = self.0.iter().map(|(name, value)| {
            let value: &str = if name.eq_ignore_ascii_case("authorization") {
                "<redacted>"
            } else {
                value
            };
            (name, value)
        });
        formatter.debug_list().entries(shown).finish()
    }
}

/// a body shown as its length
struct Length(usize);

impl Debug for Length {
    fn fmt(&self, formatter: &mut Formatter<'_>) -> fmt::Result {
        write!(formatter, "<{} bytes>", self.0)
    }
}

/// the response to a request
#[derive(Clone, PartialEq, Eq)]
#[non_exhaustive]
pub struct Response {
    /// the http status
    pub status: u16,
    /// the body, empty for a [status only](Request::status_only) request
    pub body: Bytes,
}

/// the response with its body as a length, since a session's body is its token
impl Debug for Response {
    fn fmt(&self, formatter: &mut Formatter<'_>) -> fmt::Result {
        formatter
            .debug_struct("Response")
            .field("status", &self.status)
            .field("body", &Length(self.body.len()))
            .finish()
    }
}

impl Response {
    /// create a response from a status and a body
    #[must_use]
    pub fn new(status: u16, body: impl Into<Bytes>) -> Self {
        Self {
            status,
            body: body.into(),
        }
    }

    /// whether the status is a 2xx
    #[must_use]
    pub fn is_success(&self) -> bool {
        (200..300).contains(&self.status)
    }

    /// the body as text, with invalid utf-8 replaced
    #[must_use]
    pub fn text(&self) -> std::borrow::Cow<'_, str> {
        String::from_utf8_lossy(&self.body)
    }
}

/// a response from [`send_many`](Platform::send_many), with the SHA-256 of its body
///
/// The client checks a blob it reads against this hash, so a platform with a faster
/// SHA-256 than this crate's hashes the body with it as it arrives.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct HashedResponse {
    response: Response,
    sha256: FileHash,
}

impl HashedResponse {
    /// a response whose body has the SHA-256 `sha256`
    #[must_use]
    pub const fn new(response: Response, sha256: FileHash) -> Self {
        Self { response, sha256 }
    }

    /// a response with its body hashed by this crate's SHA-256
    #[must_use]
    pub fn of(response: Response) -> Self {
        let sha256 = FileHash::of(&response.body);
        Self { response, sha256 }
    }

    /// the response
    #[must_use]
    pub const fn response(&self) -> &Response {
        &self.response
    }

    /// the SHA-256 of the body
    #[must_use]
    pub const fn sha256(&self) -> FileHash {
        self.sha256
    }

    /// the response, without its hash
    #[must_use]
    pub fn into_response(self) -> Response {
        self.response
    }
}

/// a pdf or epub to send, either handed in or already in the platform's store
#[derive(Debug)]
pub enum Body<'body, B> {
    /// the blob the platform's [`Store`] holds under this hash
    Stored(FileHash),
    /// a body the caller handed in
    Given(&'body B),
}

impl<B> Clone for Body<'_, B> {
    fn clone(&self) -> Self {
        *self
    }
}

impl<B> Copy for Body<'_, B> {}

/// the SHA-256, crc32c and length of a body
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub struct BodyHashes {
    pub(crate) sha256: FileHash,
    pub(crate) crc32c: u32,
    pub(crate) size: u64,
}

impl BodyHashes {
    /// compute the hashes of `bytes`
    #[must_use]
    pub fn of(bytes: &[u8]) -> Self {
        Self {
            sha256: FileHash::of(bytes),
            crc32c: crc32c::crc32c(bytes),
            size: bytes.len() as u64,
        }
    }

    /// the hashes a platform computed of one body
    #[must_use]
    pub const fn new(sha256: FileHash, crc32c: u32, size: u64) -> Self {
        Self {
            sha256,
            crc32c,
            size,
        }
    }

    /// the SHA-256
    #[must_use]
    pub const fn sha256(&self) -> FileHash {
        self.sha256
    }

    /// the crc32c (Castagnoli)
    #[must_use]
    pub const fn crc32c(&self) -> u32 {
        self.crc32c
    }

    /// the number of bytes
    #[must_use]
    pub const fn size(&self) -> u64 {
        self.size
    }

    /// the `x-goog-hash` header value of a blob write
    #[must_use]
    pub(crate) fn crc32c_header(&self) -> String {
        format!("crc32c={}", crate::hash::base64(&self.crc32c.to_be_bytes()))
    }
}

/// a body with the hash it is stored under
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Blob {
    hash: FileHash,
    bytes: Bytes,
}

impl Blob {
    /// a blob of `bytes`, which must hash to `hash`
    #[must_use]
    pub const fn new(hash: FileHash, bytes: Bytes) -> Self {
        Self { hash, bytes }
    }

    /// a blob of `bytes` under their SHA-256
    pub fn of(bytes: impl Into<Bytes>) -> Self {
        let bytes = bytes.into();
        Self {
            hash: FileHash::of(&bytes),
            bytes,
        }
    }

    /// the SHA-256 of the body
    #[must_use]
    pub const fn hash(&self) -> FileHash {
        self.hash
    }

    /// the body
    #[must_use]
    pub const fn bytes(&self) -> &Bytes {
        &self.bytes
    }
}

/// why a platform's [`upload`](Platform::upload) or [`hash`](Platform::hash) of a body failed
#[derive(Debug)]
#[non_exhaustive]
pub enum BodyFailure<E> {
    /// the platform failed
    Platform(E),
    /// the store does not hold the [stored](Body::Stored) body named
    Unavailable(FileHash),
}

impl<E: Display> Display for BodyFailure<E> {
    fn fmt(&self, formatter: &mut Formatter<'_>) -> fmt::Result {
        match self {
            Self::Platform(error) => Display::fmt(error, formatter),
            Self::Unavailable(hash) => write!(formatter, "the store does not hold blob {hash}"),
        }
    }
}

impl<E: StdError + 'static> StdError for BodyFailure<E> {
    fn source(&self) -> Option<&(dyn StdError + 'static)> {
        match self {
            Self::Platform(error) => error.source(),
            Self::Unavailable(_) => None,
        }
    }
}

/// the result of a [`download`](Platform::download)
#[derive(Debug, Clone, PartialEq, Eq)]
#[non_exhaustive]
pub enum Downloaded {
    /// the body was stored under the SHA-256 of the bytes read
    Stored {
        /// the SHA-256 of the bytes read
        sha256: FileHash,
        /// the number of bytes read
        size: u64,
    },
    /// the server answered outside 2xx and nothing was stored
    Refused(Response),
}

/// the bytes of a [`download`](Platform::download) that have arrived so far, which the
/// platform reports as they do
///
/// A download that starts over, as on a retry, reports from 0 again.
#[derive(Debug, Clone, Default)]
pub struct Received(Arc<Arrived>);

/// what a [`Received`] and its clones share
#[derive(Debug, Default)]
struct Arrived {
    /// the bytes reported last
    bytes: AtomicU64,
    /// the task that awaits the next report
    waker: AtomicWaker,
}

impl Received {
    /// report that `bytes` of the body have arrived so far
    pub fn report(&self, bytes: u64) {
        self.0.bytes.store(bytes, Ordering::Release);
        self.0.waker.wake();
    }

    /// the bytes reported last
    pub(crate) fn bytes(&self) -> u64 {
        self.0.bytes.load(Ordering::Acquire)
    }

    /// run `download`, giving `on_bytes` each count of bytes reported while it runs
    pub(crate) async fn hear<F: Future>(
        &self,
        download: F,
        mut on_bytes: impl FnMut(u64),
    ) -> F::Output {
        let mut download = std::pin::pin!(download);
        let mut heard = 0;
        std::future::poll_fn(|context| {
            // registered first, so a report made while the download is polled wakes it again
            self.0.waker.register(context.waker());
            let polled = download.as_mut().poll(context);
            let bytes = self.bytes();
            if bytes != heard {
                heard = bytes;
                on_bytes(bytes);
            }
            polled
        })
        .await
    }
}

/// one message from a websocket
#[derive(Debug, Clone, PartialEq, Eq)]
#[non_exhaustive]
pub enum Frame {
    /// a text message
    Text(String),
    /// a binary message
    Binary(Bytes),
    /// the socket closed in an orderly way
    Closed,
}

/// the result of opening a websocket
#[derive(Debug)]
#[non_exhaustive]
pub enum Handshake<S> {
    /// the server upgraded the connection
    Open(S),
    /// the server answered the upgrade with an ordinary http response
    Refused(Response),
}

/// an open websocket
pub trait Socket {
    /// the error of a broken connection
    type Error;

    /// wait for the next message
    ///
    /// Ping the server, and return `Err` when no answer comes. Answer the server's pings, drop
    /// its pongs, and return [`Closed`](Frame::Closed) when it closes the socket. This is not
    /// called again after it returns [`Closed`](Frame::Closed) or `Err`. A wait may be dropped,
    /// so a message is taken from the socket only when it is returned.
    fn receive(&mut self) -> impl Future<Output = Result<Frame, Self::Error>>;

    /// start the closing handshake
    fn close(&mut self) -> impl Future<Output = ()>;
}

/// the platform's blobs, keyed by content hash
pub trait Store {
    /// the error of a failed read or write
    type Error;

    /// whether each blob is held, in the order asked
    fn has(&self, hashes: &[FileHash]) -> impl Future<Output = Result<Vec<bool>, Self::Error>>;

    /// the blob, if it is held
    fn get(&self, hash: FileHash) -> impl Future<Output = Result<Option<Bytes>, Self::Error>>;

    /// store each blob under its hash, atomically
    fn put(&self, blobs: &[Blob]) -> impl Future<Output = Result<(), Self::Error>>;

    /// delete every blob `keep` does not name
    ///
    /// [`Library::prune_store`][crate::library::Library::prune_store] calls it while other
    /// calls may be writing, so a blob still being written stays, and so does the store
    /// itself, even when `keep` is empty, as it is for an empty account.
    #[cfg_attr(
        not(feature = "library"),
        doc = "",
        doc = "[crate::library::Library::prune_store]: crate#features"
    )]
    fn retain(&self, keep: &HashSet<FileHash>) -> impl Future<Output = Result<(), Self::Error>>;

    /// delete every blob, as a sign-out does, and whatever the store made to hold them
    ///
    /// Unlike [`retain`](Self::retain), it may also delete what a dropped or cut-off write left.
    fn clear(&self) -> impl Future<Output = Result<(), Self::Error>>;
}

/// what a [`StateStore`] holds: the last snapshot and the records added after it
#[derive(Clone, Default, PartialEq, Eq)]
pub struct SavedState {
    snapshot: Option<Bytes>,
    records: Vec<Bytes>,
}

impl SavedState {
    /// a saved state of `snapshot` and the `records` added after it, in order
    #[must_use]
    pub const fn new(snapshot: Option<Bytes>, records: Vec<Bytes>) -> Self {
        Self { snapshot, records }
    }

    /// the last snapshot, if one was stored
    #[must_use]
    pub const fn snapshot(&self) -> Option<&Bytes> {
        self.snapshot.as_ref()
    }

    /// the records added after the snapshot, in order
    #[must_use]
    pub fn records(&self) -> &[Bytes] {
        &self.records
    }

    /// whether nothing is held
    #[must_use]
    pub const fn is_empty(&self) -> bool {
        self.snapshot.is_none() && self.records.is_empty()
    }
}

/// the snapshot as its size and the records as their count
impl Debug for SavedState {
    fn fmt(&self, formatter: &mut Formatter<'_>) -> fmt::Result {
        formatter
            .debug_struct("SavedState")
            .field(
                "snapshot",
                &self.snapshot.as_ref().map(|bytes| Length(bytes.len())),
            )
            .field("records", &self.records.len())
            .finish()
    }
}

/// the platform's store of a library's saved state: a snapshot and the records added after it
///
/// A [`Library`][crate::library::Library] appends a record for each change when it saves,
/// and now and then replaces them all with a snapshot. Each call is atomic: a record that is half written
/// reads back as not added.
#[cfg_attr(
    not(feature = "library"),
    doc = "",
    doc = "[crate::library::Library]: crate#features"
)]
pub trait StateStore {
    /// the error of a failed read or write
    type Error;

    /// add `records` after the ones held, in order
    fn append(&self, records: &[Bytes]) -> impl Future<Output = Result<(), Self::Error>>;

    /// replace everything held with `snapshot` and no records
    fn replace(&self, snapshot: Bytes) -> impl Future<Output = Result<(), Self::Error>>;

    /// the snapshot and the records after it
    fn load(&self) -> impl Future<Output = Result<SavedState, Self::Error>>;

    /// remove everything held
    fn clear(&self) -> impl Future<Output = Result<(), Self::Error>>;
}

/// the default [`Platform::max_batch`]
pub const DEFAULT_MAX_BATCH: NonZeroUsize = NonZeroUsize::new(32).unwrap();

/// what a host supplies to this crate
///
/// A [`Client`][crate::Client] and a [`Library`][crate::library::Library] are generic over a
/// platform. Small files travel as bytes through [`send_many`](Platform::send_many). A pdf
/// or epub is sent with [`upload`](Platform::upload), read into the store with
/// [`download`](Platform::download) and put there with [`keep`](Platform::keep). A library
/// saves itself in the [state store](Platform::state). The time and random bytes are not
/// part of it: [`now_millis`](crate::now_millis) and [`fill_random`](crate::fill_random)
/// read them.
///
/// The trait's futures are not bound by `Send`, since a wasm host's are not. A client's
/// futures are `Send` where the platform's are, as on
/// [`NativePlatform`][crate::platform::native::NativePlatform], so code that spawns them on
/// a threaded runtime names a concrete platform rather than a generic `P: Platform`.
///
/// An implementation must follow these rules.
/// - Send a [`Request`] with the url and headers it has, adding none.
/// - Return `Ok` for any response the server gave, whatever its status.
/// - Send a [`Request`] again only if its [`retryable`](Request::retryable) is true.
///
/// # Examples
///
/// A platform that keeps its blobs in memory.
///
/// ```
/// use rmapi::Bytes;
/// use rmapi::platform::{
///     Body, BodyFailure, BodyHashes, Downloaded, Frame, Handshake, HashedResponse, MemoryState,
///     MemoryStore, Platform, Received, Request, Response, Socket,
/// };
/// use std::io::Error as HostError;
/// use std::time::Duration;
///
/// struct HostSocket;
///
/// impl Socket for HostSocket {
///     type Error = HostError;
///
///     async fn receive(&mut self) -> Result<Frame, HostError> {
///         todo!("the next message off the host's websocket")
///     }
///
///     async fn close(&mut self) {}
/// }
///
/// struct HostPlatform {
///     store: MemoryStore<HostError>,
///     state: MemoryState<HostError>,
/// }
///
/// impl HostPlatform {
///     fn body(&self, body: Body<'_, Bytes>) -> Result<Bytes, BodyFailure<HostError>> {
///         match body {
///             Body::Given(bytes) => Ok(bytes.clone()),
///             Body::Stored(hash) => self
///                 .store
///                 .get_now(hash)
///                 .ok_or(BodyFailure::Unavailable(hash)),
///         }
///     }
/// }
///
/// impl Platform for HostPlatform {
///     type Error = HostError;
///     type Body = Bytes;
///     type Socket = HostSocket;
///     type Store = MemoryStore<HostError>;
///     type State = MemoryState<HostError>;
///
///     async fn send_many(
///         &self,
///         requests: &[Request],
///     ) -> Vec<Result<HashedResponse, HostError>> {
///         todo!("send each request with the host's http client and hash each body; any status is `Ok`")
///     }
///
///     async fn upload(
///         &self,
///         request: &Request,
///         body: Body<'_, Bytes>,
///     ) -> Result<Response, BodyFailure<HostError>> {
///         let body = self.body(body)?;
///         todo!("send `body` as the body of `request`")
///     }
///
///     async fn download(
///         &self,
///         request: &Request,
///         received: &Received,
///     ) -> Result<Downloaded, HostError> {
///         todo!("store the body under its SHA-256, reporting its bytes so far to `received`")
///     }
///
///     async fn hash(&self, body: Body<'_, Bytes>) -> Result<BodyHashes, BodyFailure<HostError>> {
///         Ok(BodyHashes::of(&self.body(body)?))
///     }
///
///     async fn keep(&self, body: &Bytes) -> Result<BodyHashes, HostError> {
///         let hashes = BodyHashes::of(body);
///         self.store.put_now(hashes.sha256(), body.clone());
///         Ok(hashes)
///     }
///
///     async fn connect(&self, request: &Request) -> Result<Handshake<HostSocket>, HostError> {
///         Err(HostError::other("this host has no websockets"))
///     }
///
///     fn store(&self) -> &MemoryStore<HostError> {
///         &self.store
///     }
///
///     fn state(&self) -> &MemoryState<HostError> {
///         &self.state
///     }
///
///     async fn sleep(&self, duration: Duration) {
///         todo!("the host's timer")
///     }
/// }
/// ```
#[cfg_attr(
    not(feature = "client"),
    doc = "",
    doc = "[crate::Client]: crate#features"
)]
#[cfg_attr(
    not(feature = "library"),
    doc = "",
    doc = "[crate::library::Library]: crate#features"
)]
#[cfg_attr(
    not(feature = "native"),
    doc = "",
    doc = "[crate::platform::native::NativePlatform]: crate#features"
)]
pub trait Platform {
    /// the error of every method
    type Error: StdError + 'static;
    /// a body the caller hands in to upload
    type Body;
    /// an open websocket
    type Socket: Socket<Error = Self::Error>;
    /// the blob store
    type Store: Store<Error = Self::Error>;
    /// the store of a library's saved state
    type State: StateStore<Error = Self::Error>;

    /// make every request and answer each in order, with the SHA-256 of the body it returns
    ///
    /// Put an `Err` in the place of a request that got no answer. `requests` is no longer than
    /// [`max_batch`](Platform::max_batch), and a request that is not
    /// [`retryable`](Request::retryable) comes alone. A [status only](Request::status_only)
    /// answer has the hash of its empty body.
    fn send_many(
        &self,
        requests: &[Request],
    ) -> impl Future<Output = Vec<Result<HashedResponse, Self::Error>>>;

    /// send `body` as the body of `request`
    ///
    /// Fail with [`BodyFailure::Unavailable`] if the store does not hold a stored body.
    fn upload(
        &self,
        request: &Request,
        body: Body<'_, Self::Body>,
    ) -> impl Future<Output = Result<Response, BodyFailure<Self::Error>>>;

    /// make the `GET` and store the body under its SHA-256, whole or not at all, reporting
    /// to `received` the bytes that have arrived as they do
    fn download(
        &self,
        request: &Request,
        received: &Received,
    ) -> impl Future<Output = Result<Downloaded, Self::Error>>;

    /// compute the hashes of `body`
    ///
    /// Fail with [`BodyFailure::Unavailable`] if the store does not hold a stored body.
    fn hash(
        &self,
        body: Body<'_, Self::Body>,
    ) -> impl Future<Output = Result<BodyHashes, BodyFailure<Self::Error>>>;

    /// store `body` in the [store](Platform::store) under its SHA-256, whole or not at all, and
    /// return its hashes
    fn keep(&self, body: &Self::Body) -> impl Future<Output = Result<BodyHashes, Self::Error>>;

    /// open a websocket with `request`
    ///
    /// The request is a `GET` to a `ws://` or `wss://` url with no body. Return
    /// [`Handshake::Refused`] when the server answers the upgrade with an http response, and
    /// `Err` when it gives no answer.
    fn connect(
        &self,
        request: &Request,
    ) -> impl Future<Output = Result<Handshake<Self::Socket>, Self::Error>>;

    /// the blob store
    fn store(&self) -> &Self::Store;

    /// the store of a library's saved state
    fn state(&self) -> &Self::State;

    /// the most requests in one `send_many` and blobs in one `has` or `put` (default: 32)
    fn max_batch(&self) -> NonZeroUsize {
        DEFAULT_MAX_BATCH
    }

    /// finish after `duration`
    fn sleep(&self, duration: Duration) -> impl Future<Output = ()>;

    /// the SHA-256 of an id that stays with this machine and the user running this, such as
    /// the system's machine id hashed with the user's, or `None` where there is none
    /// (default: `None`)
    ///
    /// [`DeviceToken::register`](crate::DeviceToken::register) derives its default device id
    /// from it and the client's name, so signing in again on the same machine gives the same
    /// device id; with `None` it picks a random one. An id shared by the machine's users would
    /// give each of them the same device id for one program.
    fn machine_id(&self) -> impl Future<Output = Option<[u8; 32]>> {
        std::future::ready(None)
    }
}

/// implement `$trait` for a reference to and an `Arc` of any `$trait`, forwarding each method
/// to the value behind `self`
macro_rules! forward_through_pointers {
    ($trait:ident, $inner:ident, { $($body:tt)* }) => {
        impl<$inner: $trait> $trait for &$inner {
            $($body)*
        }

        impl<$inner: $trait> $trait for Arc<$inner> {
            $($body)*
        }
    };
}

forward_through_pointers!(Store, S, {
    type Error = S::Error;

    fn has(&self, hashes: &[FileHash]) -> impl Future<Output = Result<Vec<bool>, Self::Error>> {
        (**self).has(hashes)
    }

    fn get(&self, hash: FileHash) -> impl Future<Output = Result<Option<Bytes>, Self::Error>> {
        (**self).get(hash)
    }

    fn put(&self, blobs: &[Blob]) -> impl Future<Output = Result<(), Self::Error>> {
        (**self).put(blobs)
    }

    fn retain(&self, keep: &HashSet<FileHash>) -> impl Future<Output = Result<(), Self::Error>> {
        (**self).retain(keep)
    }

    fn clear(&self) -> impl Future<Output = Result<(), Self::Error>> {
        (**self).clear()
    }
});

forward_through_pointers!(StateStore, S, {
    type Error = S::Error;

    fn append(&self, records: &[Bytes]) -> impl Future<Output = Result<(), Self::Error>> {
        (**self).append(records)
    }

    fn replace(&self, snapshot: Bytes) -> impl Future<Output = Result<(), Self::Error>> {
        (**self).replace(snapshot)
    }

    fn load(&self) -> impl Future<Output = Result<SavedState, Self::Error>> {
        (**self).load()
    }

    fn clear(&self) -> impl Future<Output = Result<(), Self::Error>> {
        (**self).clear()
    }
});

forward_through_pointers!(Platform, P, {
    type Error = P::Error;
    type Body = P::Body;
    type Socket = P::Socket;
    type Store = P::Store;
    type State = P::State;

    fn send_many(
        &self,
        requests: &[Request],
    ) -> impl Future<Output = Vec<Result<HashedResponse, Self::Error>>> {
        (**self).send_many(requests)
    }

    fn upload(
        &self,
        request: &Request,
        body: Body<'_, Self::Body>,
    ) -> impl Future<Output = Result<Response, BodyFailure<Self::Error>>> {
        (**self).upload(request, body)
    }

    fn download(
        &self,
        request: &Request,
        received: &Received,
    ) -> impl Future<Output = Result<Downloaded, Self::Error>> {
        (**self).download(request, received)
    }

    fn hash(
        &self,
        body: Body<'_, Self::Body>,
    ) -> impl Future<Output = Result<BodyHashes, BodyFailure<Self::Error>>> {
        (**self).hash(body)
    }

    fn keep(&self, body: &Self::Body) -> impl Future<Output = Result<BodyHashes, Self::Error>> {
        (**self).keep(body)
    }

    fn connect(
        &self,
        request: &Request,
    ) -> impl Future<Output = Result<Handshake<Self::Socket>, Self::Error>> {
        (**self).connect(request)
    }

    fn store(&self) -> &Self::Store {
        (**self).store()
    }

    fn state(&self) -> &Self::State {
        (**self).state()
    }

    fn max_batch(&self) -> NonZeroUsize {
        (**self).max_batch()
    }

    fn sleep(&self, duration: Duration) -> impl Future<Output = ()> {
        (**self).sleep(duration)
    }

    fn machine_id(&self) -> impl Future<Output = Option<[u8; 32]>> {
        (**self).machine_id()
    }
});

/// send one request on its own
pub(crate) async fn send_one<P: Platform>(
    platform: &P,
    request: &Request,
) -> Result<HashedResponse, crate::error::Error<P::Error>> {
    let mut answers = platform.send_many(std::slice::from_ref(request)).await;
    let answered = answers.len();
    match answers.pop() {
        Some(answer) if answered == 1 => answer.map_err(crate::error::Error::Transport),
        _ => Err(crate::error::Error::Unanswered { asked: 1, answered }),
    }
}

/// a [`Store`] held in memory
pub struct MemoryStore<E> {
    blobs: std::sync::Mutex<std::collections::HashMap<FileHash, Bytes>>,
    error: std::marker::PhantomData<fn() -> E>,
}

impl<E> Debug for MemoryStore<E> {
    fn fmt(&self, formatter: &mut Formatter<'_>) -> fmt::Result {
        formatter
            .debug_struct("MemoryStore")
            .field("blobs", &crate::poison::lock(&self.blobs).len())
            .finish()
    }
}

impl<E> Default for MemoryStore<E> {
    fn default() -> Self {
        Self {
            blobs: std::sync::Mutex::default(),
            error: std::marker::PhantomData,
        }
    }
}

impl<E> MemoryStore<E> {
    /// create an empty store
    #[must_use]
    pub fn new() -> Self {
        Self::default()
    }

    /// the number of blobs held
    #[must_use]
    pub fn len(&self) -> usize {
        crate::poison::lock(&self.blobs).len()
    }

    /// whether nothing is held
    #[must_use]
    pub fn is_empty(&self) -> bool {
        crate::poison::lock(&self.blobs).is_empty()
    }

    /// the blob, if it is held, without waiting
    #[must_use]
    pub fn get_now(&self, hash: FileHash) -> Option<Bytes> {
        crate::poison::lock(&self.blobs).get(&hash).cloned()
    }

    /// store one blob, without waiting
    pub fn put_now(&self, hash: FileHash, bytes: Bytes) {
        crate::poison::lock(&self.blobs).insert(hash, bytes);
    }

    /// remove one blob
    #[cfg(all(test, feature = "library"))]
    pub(crate) fn lose(&self, hash: FileHash) {
        crate::poison::lock(&self.blobs).remove(&hash);
    }
}

impl<E> Store for MemoryStore<E> {
    type Error = E;

    fn has(&self, hashes: &[FileHash]) -> impl Future<Output = Result<Vec<bool>, E>> {
        let blobs = crate::poison::lock(&self.blobs);
        std::future::ready(Ok(hashes
            .iter()
            .map(|hash| blobs.contains_key(hash))
            .collect()))
    }

    fn get(&self, hash: FileHash) -> impl Future<Output = Result<Option<Bytes>, E>> {
        std::future::ready(Ok(self.get_now(hash)))
    }

    fn put(&self, blobs: &[Blob]) -> impl Future<Output = Result<(), E>> {
        let mut held = crate::poison::lock(&self.blobs);
        for blob in blobs {
            held.insert(blob.hash(), blob.bytes().clone());
        }
        std::future::ready(Ok(()))
    }

    fn retain(&self, keep: &HashSet<FileHash>) -> impl Future<Output = Result<(), E>> {
        crate::poison::lock(&self.blobs).retain(|hash, _| keep.contains(hash));
        std::future::ready(Ok(()))
    }

    fn clear(&self) -> impl Future<Output = Result<(), E>> {
        crate::poison::lock(&self.blobs).clear();
        std::future::ready(Ok(()))
    }
}

/// a [`StateStore`] held in memory
pub struct MemoryState<E> {
    saved: std::sync::Mutex<SavedState>,
    error: std::marker::PhantomData<fn() -> E>,
}

impl<E> Debug for MemoryState<E> {
    fn fmt(&self, formatter: &mut Formatter<'_>) -> fmt::Result {
        formatter
            .debug_struct("MemoryState")
            .field("saved", &*crate::poison::lock(&self.saved))
            .finish()
    }
}

impl<E> Default for MemoryState<E> {
    fn default() -> Self {
        Self::holding(SavedState::default())
    }
}

impl<E> MemoryState<E> {
    /// create an empty store
    #[must_use]
    pub fn new() -> Self {
        Self::default()
    }

    /// create a store that holds `saved`
    #[must_use]
    pub const fn holding(saved: SavedState) -> Self {
        Self {
            saved: std::sync::Mutex::new(saved),
            error: std::marker::PhantomData,
        }
    }

    /// what is held, without waiting
    #[must_use]
    pub fn saved_now(&self) -> SavedState {
        crate::poison::lock(&self.saved).clone()
    }
}

impl<E> StateStore for MemoryState<E> {
    type Error = E;

    fn append(&self, records: &[Bytes]) -> impl Future<Output = Result<(), E>> {
        crate::poison::lock(&self.saved)
            .records
            .extend_from_slice(records);
        std::future::ready(Ok(()))
    }

    fn replace(&self, snapshot: Bytes) -> impl Future<Output = Result<(), E>> {
        *crate::poison::lock(&self.saved) = SavedState::new(Some(snapshot), Vec::new());
        std::future::ready(Ok(()))
    }

    fn load(&self) -> impl Future<Output = Result<SavedState, E>> {
        std::future::ready(Ok(self.saved_now()))
    }

    fn clear(&self) -> impl Future<Output = Result<(), E>> {
        *crate::poison::lock(&self.saved) = SavedState::default();
        std::future::ready(Ok(()))
    }
}

#[cfg(test)]
mod tests {
    use super::{Blob, Body, BodyHashes, MemoryStore, Method, Request, Response, Store};
    use crate::entities::FileHash;
    use bytes::Bytes;
    use std::collections::HashSet;
    use std::sync::Arc;

    #[test]
    fn methods_spell_themselves_the_way_the_wire_does() {
        assert_eq!(Method::Get.as_str(), "GET");
        assert_eq!(Method::Put.as_str(), "PUT");
        assert_eq!(Method::Post.as_str(), "POST");
    }

    #[test]
    fn a_request_and_a_response_show_no_token() {
        let request = Request::new(
            Method::Post,
            "https://example.test",
            vec![
                ("authorization", "Bearer secret".into()),
                ("rm-filename", "a".into()),
            ],
            Some(Bytes::from_static(b"device secret")),
        );
        let shown = format!("{request:?}");
        assert!(!shown.contains("secret"), "{shown}");
        assert!(
            shown.contains("<redacted>") && shown.contains("<13 bytes>"),
            "{shown}"
        );
        assert!(shown.contains("rm-filename"), "{shown}");
        let response = Response::new(200, Bytes::from_static(b"session secret"));
        let shown = format!("{response:?}");
        assert!(!shown.contains("secret"), "{shown}");
    }

    #[test]
    fn a_request_is_retryable_unless_it_says_otherwise() {
        let request = Request::new(
            Method::Get,
            "https://example.test",
            vec![("Rm-Filename", "a".into())],
            None,
        );
        assert!(request.retryable);
        assert!(!request.status_only);
        assert_eq!(request.header("rm-filename"), Some("a"));
        assert_eq!(request.header("authorization"), None);
    }

    #[test]
    fn a_response_reads_its_own_status_and_body() {
        assert!(Response::new(204, Bytes::new()).is_success());
        assert!(!Response::new(404, b"gone".to_vec()).is_success());
        assert_eq!(Response::new(200, b"hello".to_vec()).text(), "hello");
        // lossy, because a body that is not utf-8 is still worth reporting
        assert_ne!(Response::new(200, vec![0xff]).text(), "");
    }

    #[test]
    fn hashes_are_worked_out_as_the_cloud_checks_them() {
        let hashes = BodyHashes::of(b"The quick brown fox jumps over the lazy dog");
        assert_eq!(hashes.crc32c_header(), "crc32c=ImIEBA==");
        assert_eq!(hashes.size, 43);
        assert_eq!(
            hashes.sha256,
            FileHash::of(b"The quick brown fox jumps over the lazy dog")
        );
        let given = Bytes::from_static(b"x");
        let source = Body::Given(&given);
        let copied = source;
        assert!(matches!((source, copied), (Body::Given(_), Body::Given(_))));
    }

    #[tokio::test]
    async fn a_platform_works_through_a_reference_and_through_an_arc() {
        use super::{Downloaded, Handshake, Platform};
        use crate::fake::{FakeCloud, RAW_HOST, TestEnv};
        use std::time::Duration;

        async fn exercise<P: Platform<Body = Bytes>>(platform: P) {
            let session = ("Authorization", "Bearer a-session".into());
            let root = Request::new(
                Method::Get,
                format!("{RAW_HOST}/sync/v4/root"),
                vec![session.clone()],
                None,
            );
            let answers = platform.send_many(std::slice::from_ref(&root)).await;
            assert!(answers[0].as_ref().unwrap().response().is_success());
            let body = Bytes::from_static(b"body");
            let hashes = platform.hash(Body::Given(&body)).await.unwrap();
            let blob = format!("{RAW_HOST}/sync/v3/files/{}", hashes.sha256);
            let written = vec![
                session.clone(),
                ("rm-filename", "a".into()),
                ("x-goog-hash", hashes.crc32c_header().into()),
            ];
            let put = Request::new(Method::Put, blob.clone(), written, None);
            assert!(
                platform
                    .upload(&put, Body::Given(&body))
                    .await
                    .unwrap()
                    .is_success()
            );
            let kept = Bytes::from_static(b"kept");
            let kept_hashes = platform.keep(&kept).await.unwrap();
            assert_eq!(kept_hashes, BodyHashes::of(&kept));
            assert_eq!(
                platform.store().get(kept_hashes.sha256).await.unwrap(),
                Some(kept)
            );
            let get = Request::new(Method::Get, blob, vec![session], None);
            assert_eq!(
                platform
                    .download(&get, &super::Received::default())
                    .await
                    .unwrap(),
                Downloaded::Stored {
                    size: 4,
                    sha256: hashes.sha256
                }
            );
            assert_eq!(
                platform.store().has(&[hashes.sha256]).await.unwrap(),
                [true]
            );
            assert!(matches!(
                platform
                    .connect(&Request::new(
                        Method::Get,
                        "wss://raw.test",
                        Vec::new(),
                        None
                    ))
                    .await,
                Ok(Handshake::Refused(_))
            ));
            platform.sleep(Duration::from_millis(2)).await;
        }

        let env = TestEnv::new(FakeCloud::default());
        let before = crate::now_millis();
        exercise(&env).await;
        exercise(Arc::new(env)).await;
        assert_eq!(
            crate::now_millis(),
            before + 4,
            "each sleep moves the platform's time"
        );
    }

    #[tokio::test]
    async fn a_memory_store_holds_blobs_by_address_however_it_is_shared() {
        let store: MemoryStore<std::convert::Infallible> = MemoryStore::new();
        assert!(store.is_empty());
        let kept = FileHash::of(b"kept");
        let dropped = FileHash::of(b"dropped");
        store
            .put(&[
                Blob::new(kept, Bytes::from_static(b"kept")),
                Blob::new(dropped, Bytes::from_static(b"dropped")),
            ])
            .await
            .unwrap();
        assert_eq!(store.len(), 2);
        assert_eq!(store.has(&[kept, dropped]).await.unwrap(), [true, true]);
        assert_eq!(store.get(kept).await.unwrap().unwrap(), "kept");

        Store::retain(&&store, &HashSet::from([kept]))
            .await
            .unwrap();
        assert_eq!(Store::has(&&store, &[dropped]).await.unwrap(), [false]);
        assert!(Store::get(&&store, dropped).await.unwrap().is_none());
        Store::put(&&store, &[Blob::new(dropped, Bytes::new())])
            .await
            .unwrap();

        let shared = Arc::new(store);
        assert_eq!(Store::has(&shared, &[dropped]).await.unwrap(), [true]);
        assert!(Store::get(&shared, kept).await.unwrap().is_some());
        Store::put(&shared, &[]).await.unwrap();
        Store::retain(&shared, &HashSet::new()).await.unwrap();
        assert!(shared.is_empty());
    }
}
