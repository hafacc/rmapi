//! what the fuzz targets share: splitting one input into several, and a client with no
//! network behind it

use rmapi::SessionToken;
use rmapi::platform::{
    Body, BodyFailure, BodyHashes, Downloaded, Frame, Handshake, HashedResponse, MemoryState,
    MemoryStore, Platform, Received, Request, Response, SavedState, Socket,
};
use rmapi::{Bytes, Client, ClientOptions};
use std::fmt::{self, Display, Formatter};
use std::pin::pin;
use std::sync::atomic::{AtomicU8, AtomicU64, Ordering};
use std::task::{Context, Poll, Waker};
use std::time::Duration;

pub mod files;

/// what separates the parts of an input that carries more than one file
pub const SEPARATOR: &[u8] = b"\xffRMFUZZ\xff";

/// the parts of an input, split at each [`SEPARATOR`]
#[must_use]
pub fn split(data: &[u8]) -> Vec<&[u8]> {
    let mut parts = Vec::new();
    let mut rest = data;
    while let Some(at) = rest
        .windows(SEPARATOR.len())
        .position(|window| window == SEPARATOR)
    {
        parts.push(&rest[..at]);
        rest = &rest[at + SEPARATOR.len()..];
    }
    parts.push(rest);
    parts
}

/// what the platform says to every request
#[derive(Debug, Clone)]
pub struct Offline;

impl Display for Offline {
    fn fmt(&self, formatter: &mut Formatter<'_>) -> fmt::Result {
        formatter.write_str("offline")
    }
}

impl std::error::Error for Offline {}

/// a socket that is never opened
#[derive(Debug)]
pub struct NoSocket;

impl Socket for NoSocket {
    type Error = Offline;

    fn receive(&mut self) -> impl Future<Output = Result<Frame, Offline>> {
        std::future::ready(Err(Offline))
    }

    fn close(&mut self) -> impl Future<Output = ()> {
        std::future::ready(())
    }
}

/// the time every offline client reads, in milliseconds since the unix epoch
pub const NOW_MILLIS: u64 = 1_700_000_000_000;

/// how many times the fuzz targets have drawn random bytes
static MINTED: AtomicU8 = AtomicU8::new(0);

/// the time the clock reads now, in milliseconds since the unix epoch
static NOW: AtomicU64 = AtomicU64::new(NOW_MILLIS);

/// set the time the clock reads, in milliseconds since the unix epoch
pub fn set_now(millis: u64) {
    NOW.store(millis, Ordering::SeqCst);
}

rmapi::define_platform! {
    clock => || NOW.load(Ordering::SeqCst),
    rand => |bytes: &mut [u8]| {
        // a counter for randomness, so a run is reproducible
        let seed = MINTED.fetch_add(1, Ordering::SeqCst);
        for (index, byte) in bytes.iter_mut().enumerate() {
            *byte = seed.wrapping_add(index.to_le_bytes()[0]);
        }
    },
}

/// stores in memory, with no network
#[derive(Debug, Default)]
pub struct OfflinePlatform {
    store: MemoryStore<Offline>,
    state: MemoryState<Offline>,
}

impl OfflinePlatform {
    /// a platform whose state store holds `saved`
    #[must_use]
    pub fn holding(saved: SavedState) -> Self {
        Self {
            store: MemoryStore::default(),
            state: MemoryState::holding(saved),
        }
    }
}

impl Platform for OfflinePlatform {
    type Error = Offline;
    type Body = Bytes;
    type Socket = NoSocket;
    type Store = MemoryStore<Offline>;
    type State = MemoryState<Offline>;

    fn send_many(
        &self,
        requests: &[Request],
    ) -> impl Future<Output = Vec<Result<HashedResponse, Offline>>> {
        std::future::ready(requests.iter().map(|_| Err(Offline)).collect())
    }

    fn upload(
        &self,
        _: &Request,
        _: Body<'_, Bytes>,
    ) -> impl Future<Output = Result<Response, BodyFailure<Offline>>> {
        std::future::ready(Err(BodyFailure::Platform(Offline)))
    }

    fn download(
        &self,
        _: &Request,
        _: &Received,
    ) -> impl Future<Output = Result<Downloaded, Offline>> {
        std::future::ready(Err(Offline))
    }

    fn hash(
        &self,
        _: Body<'_, Bytes>,
    ) -> impl Future<Output = Result<BodyHashes, BodyFailure<Offline>>> {
        std::future::ready(Err(BodyFailure::Platform(Offline)))
    }

    fn keep(&self, body: &Bytes) -> impl Future<Output = Result<BodyHashes, Offline>> {
        let hashes = BodyHashes::of(body);
        self.store.put_now(hashes.sha256(), body.clone());
        std::future::ready(Ok(hashes))
    }

    fn connect(&self, _: &Request) -> impl Future<Output = Result<Handshake<NoSocket>, Offline>> {
        std::future::ready(Err(Offline))
    }

    fn store(&self) -> &MemoryStore<Offline> {
        &self.store
    }

    fn state(&self) -> &MemoryState<Offline> {
        &self.state
    }

    fn sleep(&self, _: Duration) -> impl Future<Output = ()> {
        std::future::ready(())
    }
}

/// a client whose every request fails
///
/// # Panics
/// Never: the session token it parses is a constant that parses.
#[must_use]
pub fn offline_client() -> Client<OfflinePlatform> {
    offline_client_on(OfflinePlatform::default())
}

/// a client on `platform`, under the device the restore seeds were saved by
///
/// # Panics
/// Never: the session token it parses is a constant that parses.
#[must_use]
pub fn offline_client_on(platform: OfflinePlatform) -> Client<OfflinePlatform> {
    Client::from_session(
        platform,
        SessionToken::parse("a.eyJkZXZpY2UtaWQiOiJhLWRldmljZSJ9.session").unwrap(),
        &ClientOptions::default(),
    )
}

/// run a future that never waits on anything outside itself
///
/// # Panics
/// If the future is still pending after many polls, which here means it hung.
pub fn block_on<T>(future: impl Future<Output = T>) -> T {
    let mut future = pin!(future);
    let mut context = Context::from_waker(Waker::noop());
    for _ in 0..1_000_000 {
        if let Poll::Ready(value) = future.as_mut().poll(&mut context) {
            return value;
        }
    }
    panic!("a future with nothing to wait on never finished");
}
