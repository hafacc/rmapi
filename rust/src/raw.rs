//! the protocol operations of an account, and the values they take
//!
//! Every blob is stored under the SHA-256 of its contents. An item is a document, a folder or
//! a template, and its entry index is a blob that lists its files. The root index lists every
//! item, and the root pointer names the root index. [`RawClient::put_root`] moves the root
//! pointer if its generation is still current.
//!
//! An item has these files.
//! - `<id>.metadata` holds its name, parent and timestamps ([`Metadata`]).
//! - `<id>.content` holds how to render it, and its tags ([`Content`]).
//! - `<id>.pagedata` holds one template name per page.
//! - `<id>.template` holds a template item's definition ([`Template`]), and its `.content` holds none.
//! - `<id>.pdf` or `<id>.epub` holds the source document.
//! - `<id>/<page>.rm` holds the strokes of one page.
//! - `<id>/<page>-metadata.json` holds the layer names of one page ([`PageMetadata`]).
//! - `<id>.highlights/<page>.json` holds the highlighted text of one page
//!   ([`PageHighlights`]).
//!
//! A root index that omits an item deletes it, and one that names a blob the account lacks
//! makes the item unreadable. [`Client`][crate::Client] writes only complete states.
#![cfg_attr(
    not(feature = "client"),
    doc = "",
    doc = "[crate::Client]: crate#features"
)]

pub(crate) mod options;

pub(crate) mod index;

pub use index::{
    BlobName, Generation, IndexEntry, IndexEntryKind, ItemIndex, RootEntry, RootIndex, RootInfo,
    RootUpdate, SchemaVersion,
};

use crate::auth::{
    AccountId, DeviceId, DeviceToken, OtherAccount, OtherDevice, SessionToken, SetSessionError,
    TokenError,
};
use crate::cache::{BlobCache, Cached};
use crate::coalesce::Coalescer;
use crate::entities::BodyKind;
use crate::entities::{DocumentRef, FileHash, FolderRef, InstallId, ItemFile, ItemId, ItemRef};
use crate::error::{Cause, Error, Result, ValidationError, ValidationErrorKind, refuses_session};
use crate::files::FileName;
#[cfg(doc)]
use crate::files::{Content, Metadata, PageHighlights, PageMetadata, Template};
use crate::flight::Flights;
use crate::hash::{base64, sha256};
use crate::kind::Kind;
use crate::platform::{Body, BodyFailure};
use crate::platform::{
    BodyHashes, Downloaded, HashedResponse, Method, Platform, Received, Request, Response,
};
use crate::poison::lock;
use crate::raw::index::{Named, schema3_address};
use bytes::Bytes;
use futures_util::future::try_join_all;
use options::ClientOptions;
use serde::de::DeserializeOwned;
use serde_json::json;
use std::borrow::Cow;
use std::collections::HashSet;
use std::error::Error as StdError;
use std::fmt::{self, Display, Formatter};
use std::sync::{Arc, Mutex};

/// what [`RawClient::blob`] reads: an item's index, by its [`ItemRef`], or one of its files,
/// by its [`ItemFile`]
pub trait BlobOf: blob_of::Sealed {}

#[expect(
    clippy::inline_modules,
    reason = "the sealed-trait idiom: a private module in the file of the trait it seals"
)]
mod blob_of {
    use crate::entities::{FileHash, ItemFile, ItemId, ItemRef};
    use crate::files::FileName;

    /// what seals [`BlobOf`](super::BlobOf)
    #[expect(
        unnameable_types,
        reason = "sealed: only this crate implements the trait"
    )]
    pub trait Sealed {
        /// the item, and the file of it, or `None` for its index
        fn named(&self) -> (ItemId, Option<&FileName>);

        /// the hash it is stored under
        fn hash(&self) -> FileHash;
    }

    impl<K: crate::kind::Kind> Sealed for ItemRef<K> {
        fn named(&self) -> (ItemId, Option<&FileName>) {
            (self.id(), None)
        }

        fn hash(&self) -> FileHash {
            Self::hash(self)
        }
    }

    impl Sealed for &ItemFile {
        fn named(&self) -> (ItemId, Option<&FileName>) {
            (self.id, Some(&self.name))
        }

        fn hash(&self) -> FileHash {
            self.hash
        }
    }
}

impl<K: Kind> BlobOf for ItemRef<K> {}
impl BlobOf for &ItemFile {}

/// the status of a refusal for a precondition that did not hold
const PRECONDITION_FAILED: u16 = 412;

/// the status of a read of a blob the account does not hold
const NOT_FOUND: u16 = 404;

/// the status of a read of a blob the account holds
const OK: u16 = 200;

/// the body of a refusal for a stale generation
const PRECONDITION_MESSAGE: &str = "precondition failed";

/// whether a root write was refused for a stale generation
fn lost_race(response: &Response) -> bool {
    #[derive(serde::Deserialize)]
    struct Refusal {
        message: String,
    }
    response.status == PRECONDITION_FAILED
        || ((400..500).contains(&response.status)
            && serde_json::from_slice::<Refusal>(&response.body).is_ok_and(|refusal| {
                refusal
                    .message
                    .trim()
                    .eq_ignore_ascii_case(PRECONDITION_MESSAGE)
            }))
}

/// the client name sent to the ingestion endpoint
const UPLOAD_SOURCE: &str = "RoR-Browser";

/// the header that carries the session's authorization
pub(crate) const AUTHORIZATION: &str = "Authorization";

/// the header that names the file a blob is
const FILE_NAME: &str = "rm-filename";

/// the header that carries the checksum of a blob sent
const CHECKSUM: &str = "x-goog-hash";

/// what follows the host in the url of a blob
const BLOB_PATH: &str = "/sync/v3/files/";

/// a request's headers, with room for the authorization that goes first
fn headers<const N: usize>(named: [(&'static str, Arc<str>); N]) -> Vec<(&'static str, Arc<str>)> {
    let mut headers = Vec::with_capacity(N.saturating_add(1));
    headers.extend(named);
    headers
}

/// a blob that has been hashed but not yet sent
#[must_use = "a StagedBlob that is dropped is never uploaded; its entry would name a blob the server does not have"]
#[derive(Debug, Clone)]
pub struct StagedBlob {
    /// the name the upload goes under
    name: BlobName,
    hash: FileHash,
    bytes: Bytes,
    /// whether `bytes` are text, which is cached after the upload
    text: bool,
}

impl StagedBlob {
    /// the name the blob is written under
    #[must_use]
    pub const fn name(&self) -> &BlobName {
        &self.name
    }

    /// the hash the blob is stored under
    #[must_use]
    pub const fn hash(&self) -> FileHash {
        self.hash
    }

    /// the number of bytes to send
    #[must_use]
    pub const fn size(&self) -> u64 {
        self.bytes.len() as u64
    }

    /// the bytes to send
    #[cfg(feature = "client")]
    pub(crate) const fn bytes(&self) -> &Bytes {
        &self.bytes
    }

    /// the blob as a file of its item, or `None` for an index
    #[must_use]
    pub fn item_file(&self) -> Option<ItemFile> {
        match &self.name {
            BlobName::File(id, name) => {
                Some(ItemFile::new(*id, name.clone(), self.hash, self.size()))
            }
            _ => None,
        }
    }
}

/// how much of a download has been read, of one file or, for a call that stores several, of
/// them together
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[non_exhaustive]
pub struct DownloadProgress {
    /// the bytes read so far
    pub received: u64,
    /// the size of the file or files, as the account's index gives it
    pub size: u64,
}

/// a blob read as text
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct FileText(Bytes);

impl FileText {
    /// the text
    #[must_use]
    pub fn as_str(&self) -> &str {
        // checked when it was read, so the fallback is never taken
        std::str::from_utf8(&self.0).unwrap_or_default()
    }

    /// the text as bytes
    #[must_use]
    pub fn into_bytes(self) -> Bytes {
        self.0
    }
}

/// why [`RawClient::send_body`] or [`RawClient::ingest`] failed
#[derive(Debug)]
#[non_exhaustive]
pub enum SendBodyError<T> {
    /// a request failed
    Account(Error<T>),
    /// the store does not hold the [stored](Body::Stored) body named
    Unavailable(FileHash),
}

impl<T> From<Error<T>> for SendBodyError<T> {
    fn from(error: Error<T>) -> Self {
        Self::Account(error)
    }
}

impl<T: Display> Display for SendBodyError<T> {
    fn fmt(&self, formatter: &mut Formatter<'_>) -> fmt::Result {
        match self {
            Self::Account(error) => Display::fmt(error, formatter),
            Self::Unavailable(hash) => write!(formatter, "the store does not hold blob {hash}"),
        }
    }
}

impl<T: StdError + 'static> StdError for SendBodyError<T> {
    fn source(&self) -> Option<&(dyn StdError + 'static)> {
        match self {
            Self::Account(error) => error.source(),
            Self::Unavailable(_) => None,
        }
    }
}

/// whether a root write tells the account's other devices
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Broadcast {
    /// they are told at once
    Notify,
    /// they are not told
    Silent,
}

/// a session's authorization, and the ids the client edits pages as
struct Session {
    /// the value of the `Authorization` header, absent until the first session is fetched
    bearer: Option<Arc<str>>,
    /// the account the client is of, absent until a token names one
    account: Option<AccountId>,
    /// how many times the token was replaced
    replaced: u64,
    /// how many renewals from the device token failed
    failed_renewals: u64,
    /// why the last of them failed
    refusal: Option<Refusal>,
    /// the id the client edits pages as
    install: InstallId,
    /// the id the libraries of earlier versions made their edits as
    #[cfg(feature = "library")]
    library: InstallId,
    /// the id a test has the client's new libraries edit as
    #[cfg(all(test, feature = "library"))]
    given: Option<InstallId>,
    /// whether the library signed out, which fails every later request unsent
    signed_out: bool,
}

impl Session {
    fn new(
        device: &DeviceId,
        account: Option<AccountId>,
        bearer: Option<Arc<str>>,
        name: &[u8; 32],
    ) -> Self {
        let install = InstallId::derive(device, name);
        #[cfg(feature = "library")]
        let library = InstallId::derive_library(device, name);
        Self {
            bearer,
            account,
            replaced: 0,
            failed_renewals: 0,
            refusal: None,
            install,
            #[cfg(feature = "library")]
            library,
            #[cfg(all(test, feature = "library"))]
            given: None,
            signed_out: false,
        }
    }

    /// send later requests with `token`, unless the library signed out
    fn replace(&mut self, token: SessionToken) {
        if !self.signed_out {
            if self.account.is_none() {
                self.account = token.account().cloned();
            }
            self.bearer = Some(bearer_of(token));
            self.replaced = self.replaced.wrapping_add(1);
        }
    }
}

/// why a fetch of a session from the device token failed for good, kept to fail the requests
/// that waited on it with the same error
#[derive(Debug, Clone)]
enum Refusal {
    /// the auth host refused the device token
    Status { status: u16, body: Bytes },
    /// the auth host answered with something that is not a session token
    NotASession(TokenError),
    /// the auth host answered with a session token of another device
    OtherDevice(OtherDevice),
}

impl Refusal {
    /// the refusal `error` is, or `None` when a later fetch may succeed
    fn of<T>(error: &Error<T>) -> Option<Self> {
        match error {
            Error::Status { status, body } if !error.is_transient() => Some(Self::Status {
                status: *status,
                body: body.clone(),
            }),
            Error::Validation(invalid) => match invalid.kind() {
                ValidationErrorKind::SessionToken(token) => Some(Self::NotASession(token.clone())),
                ValidationErrorKind::SessionDevice(other) => Some(Self::OtherDevice(other.clone())),
                _ => None,
            },
            _ => None,
        }
    }

    /// the error the fetch failed with
    fn error<T>(self) -> Error<T> {
        match self {
            Self::Status { status, body } => Error::Status { status, body },
            Self::NotASession(token) => ValidationErrorKind::SessionToken(token).into(),
            Self::OtherDevice(other) => ValidationErrorKind::SessionDevice(other).into(),
        }
    }
}

/// what became of a request's turn to fetch a session
enum Fetched {
    /// a session newer than the one it was sent with is set
    Renewed,
    /// a fetch since it was sent failed for good
    RefusedSince,
}

/// the error of a request after the library signed out, as the account refuses a session
pub(crate) const fn signed_out<T>() -> Error<T> {
    Error::Status {
        status: 401,
        body: Bytes::new(),
    }
}

/// the hash of the client's name, which its install ids derive from
pub(crate) fn name_of(options: &ClientOptions) -> [u8; 32] {
    sha256(options.name.as_bytes())
}

/// put `bearer`, if there is one, first among the headers of `request`, in place of the one
/// there
fn authorize(request: &mut Request, bearer: Option<Arc<str>>) {
    if let Some(bearer) = bearer {
        match request.headers.first_mut() {
            Some((AUTHORIZATION, value)) => *value = bearer,
            _ => request.headers.insert(0, (AUTHORIZATION, bearer)),
        }
    }
}

/// the value of the `Authorization` header that sends `token`
fn bearer_of(token: SessionToken) -> Arc<str> {
    let mut bearer = token.into_inner();
    bearer.insert_str(0, "Bearer ");
    Arc::from(bearer)
}

/// the session a request was sent with, to tell after a refusal what happened since
#[derive(Debug, Clone, Copy)]
pub(crate) struct SentWith {
    replaced: u64,
    failed_renewals: u64,
}

/// the device token a client fetches a new session with
struct Renewal {
    /// absent once the library signed out
    device: Mutex<Option<DeviceToken>>,
    /// held by the one request that fetches a session, which the others that need one wait
    /// on and then share
    gate: async_lock::Mutex<()>,
}

/// a client with one method for each protocol operation
///
/// The client caches the blobs it has read and sent. The [module docs](self) say what a
/// write must hold for an item to stay readable.
///
/// It fetches and renews its session as a [`Client`] does; requests that need a session at
/// the same time share one fetch.
///
/// # Examples
///
/// ```no_run
/// # async fn example<P: rmapi::platform::Platform>(
/// #     raw: &rmapi::raw::RawClient<P>,
/// # ) -> Result<(), rmapi::Error<P::Error>> {
/// let root = raw.root().await?;
/// let index = raw.root_index(root.hash).await?;
/// println!("{} items at generation {}", index.items().len(), root.generation);
/// # Ok(())
/// # }
/// ```
#[cfg_attr(feature = "client", doc = "[`Client`]: crate::Client")]
#[cfg_attr(not(feature = "client"), doc = "[`Client`]: crate#features")]
pub struct RawClient<P: Platform> {
    platform: P,
    /// the device the client was made for, which every session token must name
    device: DeviceId,
    session: Mutex<Session>,
    /// absent for a client made from a session
    renewal: Option<Renewal>,
    max_session_renewals: u32,
    auth_host: Cow<'static, str>,
    raw_host: Cow<'static, str>,
    upload_host: Cow<'static, str>,
    /// the blob cache, never locked across an await
    cache: Mutex<BlobCache>,
    /// the blob reads in flight
    flights: Flights<Bytes>,
    /// requests made in the same moment, sent to the platform as one batch
    batches: Coalescer<Request, HashedResponse, P::Error>,
    /// told when the library signs out
    #[cfg(feature = "library")]
    signing_out: event_listener::Event,
}

impl<P: Platform> fmt::Debug for RawClient<P> {
    fn fmt(&self, formatter: &mut Formatter<'_>) -> fmt::Result {
        formatter
            .debug_struct("RawClient")
            .field("raw_host", &self.raw_host)
            .field("upload_host", &self.upload_host)
            .finish_non_exhaustive()
    }
}

impl<P: Platform> RawClient<P> {
    /// create a client of `device` that fetches a session when a request first needs one,
    /// and renews it
    ///
    /// It makes no request. A request that fails to fetch the session fails with that
    /// fetch's error: [`Error::Status`] if the device token is no longer accepted.
    pub fn new(platform: P, device: &DeviceToken, options: &ClientOptions) -> Self {
        let renewal = Renewal {
            device: Mutex::new(Some(device.clone())),
            gate: async_lock::Mutex::new(()),
        };
        let account = Some(device.account().clone());
        let device = device.device_id().clone();
        let session = Session::new(&device, account, None, &name_of(options));
        Self::with_session(platform, device, session, options, Some(renewal))
    }

    /// create a client from a session token, which it cannot renew
    pub fn from_session(platform: P, token: SessionToken, options: &ClientOptions) -> Self {
        let device = token.device_id().clone();
        let account = token.account().cloned();
        let session = Session::new(&device, account, Some(bearer_of(token)), &name_of(options));
        Self::with_session(platform, device, session, options, None)
    }

    fn with_session(
        platform: P,
        device: DeviceId,
        session: Session,
        options: &ClientOptions,
        renewal: Option<Renewal>,
    ) -> Self {
        let cache = BlobCache::new(options.max_cache_chars);
        let batches = Coalescer::new(platform.max_batch());
        Self {
            platform,
            device,
            session: Mutex::new(session),
            renewal,
            max_session_renewals: options.max_session_renewals,
            auth_host: options.auth_host.clone(),
            raw_host: options.raw_host.clone(),
            upload_host: options.upload_host.clone(),
            cache: Mutex::new(cache),
            flights: Flights::default(),
            batches,
            #[cfg(feature = "library")]
            signing_out: event_listener::Event::new(),
        }
    }

    /// the platform this client was built with
    #[expect(
        clippy::missing_const_for_fn,
        reason = "holds running state, which const would promise stays a plain field"
    )]
    pub fn platform(&self) -> &P {
        &self.platform
    }

    /// replace the session token with another of the same device and account
    ///
    /// Once a library signed out through this client, it ignores the token and returns `Ok`.
    ///
    /// # Errors
    /// [`SetSessionError`] if `session` names another device, or another account than the
    /// client's device token, an earlier session or the state of the library loaded named, and
    /// the old token stays. A token that names no account is taken.
    pub fn set_session(&self, session: SessionToken) -> std::result::Result<(), SetSessionError> {
        self.check_device(&session)?;
        let mut held = lock(&self.session);
        match (&held.account, session.account()) {
            (Some(expected), Some(found)) if expected != found => Err(OtherAccount {
                expected: expected.clone(),
                found: found.clone(),
            }
            .into()),
            _ => {
                held.replace(session);
                Ok(())
            }
        }
    }

    /// fail for a session token of another device
    fn check_device(&self, session: &SessionToken) -> std::result::Result<(), OtherDevice> {
        if *session.device_id() == self.device {
            Ok(())
        } else {
            Err(OtherDevice {
                expected: self.device.clone(),
                found: session.device_id().clone(),
            })
        }
    }

    #[cfg(feature = "client")]
    pub(crate) fn raw_host(&self) -> &str {
        &self.raw_host
    }

    /// forget the session, the device token and the cached blobs, so every later request
    /// fails unsent as unauthorized
    #[cfg(feature = "library")]
    pub(crate) fn sign_out(&self) {
        {
            let mut session = lock(&self.session);
            session.bearer = None;
            session.signed_out = true;
        }
        if let Some(renewal) = &self.renewal {
            *lock(&renewal.device) = None;
        }
        self.clear_cache();
        self.signing_out.notify(usize::MAX);
    }

    /// a future that ends once the library signed out after this call, which a caller
    /// checks with [`refuse_signed_out`](Self::refuse_signed_out) after making it
    #[cfg(feature = "library")]
    pub(crate) fn signed_out_later(&self) -> event_listener::EventListener {
        self.signing_out.listen()
    }

    /// a future that never ends, since a client with no library never signs out
    #[cfg(all(feature = "client", not(feature = "library")))]
    #[expect(
        clippy::unused_self,
        reason = "the same call as the one a library's client makes"
    )]
    pub(crate) fn signed_out_later(&self) -> std::future::Pending<()> {
        std::future::pending()
    }

    /// run `storing` to its end, or drop it once the library signs out, so what it stores does
    /// not land in the store the sign-out empties
    #[cfg(feature = "library")]
    async fn unless_signed_out<T>(
        &self,
        storing: impl Future<Output = Result<T, P>>,
    ) -> Result<T, P> {
        use futures_util::future::{Either, select};
        let signed_out = self.signing_out.listen();
        self.refuse_signed_out()?;
        match select(signed_out, std::pin::pin!(storing)).await {
            Either::Left(_) => Err(crate::raw::signed_out()),
            Either::Right((stored, _)) => stored,
        }
    }

    /// run `storing` to its end, since a client with no library never signs out
    #[cfg(not(feature = "library"))]
    async fn unless_signed_out<T>(
        &self,
        storing: impl Future<Output = Result<T, P>>,
    ) -> Result<T, P> {
        storing.await
    }

    /// fail as unauthorized once the library signed out
    pub(crate) fn refuse_signed_out(&self) -> Result<(), P> {
        if lock(&self.session).signed_out {
            Err(signed_out())
        } else {
            Ok(())
        }
    }

    /// the value of the `Authorization` header, made when the session was set, or empty
    /// before the first
    #[cfg(all(test, feature = "client"))]
    pub(crate) fn bearer(&self) -> Arc<str> {
        lock(&self.session)
            .bearer
            .clone()
            .unwrap_or_else(|| Arc::from(""))
    }

    /// the device each of this client's session tokens names
    #[must_use]
    pub const fn device_id(&self) -> &DeviceId {
        &self.device
    }

    /// the account the client is of, if a token has named one
    #[cfg(feature = "library")]
    pub(crate) fn account(&self) -> Option<AccountId> {
        lock(&self.session).account.clone()
    }

    /// take `account`, which a loaded library was saved for, for the client's if no token has
    /// named one
    #[cfg(feature = "library")]
    pub(crate) fn claim_for(&self, account: &AccountId) {
        lock(&self.session)
            .account
            .get_or_insert_with(|| account.clone());
    }

    /// the value of the `Authorization` header, absent before the first session, and the
    /// session it sends
    fn authorization(&self) -> (Option<Arc<str>>, SentWith) {
        let session = lock(&self.session);
        let sent = SentWith {
            replaced: session.replaced,
            failed_renewals: session.failed_renewals,
        };
        (session.bearer.clone(), sent)
    }

    /// the session a request would be sent with now
    pub(crate) fn sent_with(&self) -> SentWith {
        self.authorization().1
    }

    /// the value of the `Authorization` header, after fetching the first session if none
    /// was, and the session it sends
    ///
    /// Requests that need the first session at the same time share one fetch, and when it
    /// fails for good, as since `since` if given, each fails with its error unsent.
    ///
    /// # Errors
    /// The error of the fetch, which is unauthorized if the device token was revoked.
    pub(crate) async fn session(
        &self,
        since: Option<SentWith>,
    ) -> Result<(Option<Arc<str>>, SentWith), P> {
        self.refuse_signed_out()?;
        let (bearer, mut sent) = self.authorization();
        if let Some(since) = since {
            sent.failed_renewals = since.failed_renewals;
        }
        match (&bearer, &self.renewal) {
            (None, Some(renewal)) => {
                if matches!(
                    self.fetch_session(renewal, sent).await?,
                    Fetched::RefusedSince
                ) && let Some(refusal) = lock(&self.session).refusal.clone()
                {
                    return Err(refusal.error());
                }
                let (bearer, now) = self.authorization();
                sent.replaced = now.replaced;
                Ok((bearer, sent))
            }
            _ => Ok((bearer, sent)),
        }
    }

    /// whether a request that has renewed the session `renewals` times may renew it again
    const fn may_renew(&self, renewals: u32) -> bool {
        self.renewal.is_some() && renewals < self.max_session_renewals
    }

    /// after the account refused the session `sent`, whether to send the request again
    ///
    /// The request renews the session unless it was replaced since `sent`, or a renewal
    /// since `sent` failed, so the requests refused together renew it once.
    ///
    /// # Errors
    /// The error of the renewal, which is unauthorized if the device token was revoked.
    pub(crate) async fn renew_after(&self, sent: SentWith, renewals: &mut u32) -> Result<bool, P> {
        let Some(renewal) = self.renewal.as_ref().filter(|_| self.may_renew(*renewals)) else {
            return Ok(false);
        };
        *renewals = renewals.saturating_add(1);
        let fetched = self.fetch_session(renewal, sent).await?;
        Ok(matches!(fetched, Fetched::Renewed))
    }

    /// fetch a session from the device token, unless one was set since `sent`, which the
    /// caller then sends again with, or a fetch since `sent` failed for good
    ///
    /// # Errors
    /// The error of the fetch.
    async fn fetch_session(&self, renewal: &Renewal, sent: SentWith) -> Result<Fetched, P> {
        let _turn = renewal.gate.lock().await;
        let (_, now) = self.authorization();
        if now.replaced != sent.replaced {
            Ok(Fetched::Renewed)
        } else if now.failed_renewals != sent.failed_renewals {
            Ok(Fetched::RefusedSince)
        } else {
            let Some(device) = lock(&renewal.device).clone() else {
                return Err(signed_out());
            };
            let fetched = crate::auth::fetch(&self.platform, &device, &self.auth_host)
                .await
                .and_then(|token| {
                    self.check_device(&token)
                        .map_err(ValidationErrorKind::SessionDevice)?;
                    // fetched with the client's own device token, so of its account
                    lock(&self.session).replace(token);
                    Ok(())
                });
            // only a failure no later fetch would change fails the requests waiting on this
            // one; after no answer or a busy host each fetches in turn
            if let Err(error) = &fetched
                && let Some(refusal) = Refusal::of(error)
            {
                let mut session = lock(&self.session);
                session.failed_renewals = session.failed_renewals.wrapping_add(1);
                session.refusal = Some(refusal);
            }
            fetched.map(|()| Fetched::Renewed)
        }
    }

    /// send `request` with `attempt`, authorized, and again with a renewed session while
    /// `refused` says the answer refused the session
    ///
    /// A request that waited on another for the same answer gives the session it started
    /// with as `since`, so a renewal that failed while it waited is not tried again.
    async fn renewing<T, Attempt>(
        &self,
        mut request: Request,
        since: Option<SentWith>,
        attempt: impl Fn(Request) -> Attempt,
        refused: impl Fn(&T) -> bool,
    ) -> Result<T, P>
    where
        Attempt: Future<Output = Result<T, P>>,
    {
        let (bearer, mut sent) = self.session(since).await?;
        authorize(&mut request, bearer);
        let mut renewals = 0;
        loop {
            if !self.may_renew(renewals) {
                return attempt(request).await;
            }
            let answer = attempt(request.clone()).await?;
            if !refused(&answer) || !self.renew_after(sent, &mut renewals).await? {
                return Ok(answer);
            }
            let (bearer, renewed) = self.authorization();
            authorize(&mut request, bearer);
            sent = renewed;
        }
    }

    /// send `request`, authorized, in a batch with the others made at the same time
    pub(crate) async fn send(&self, request: Request) -> Result<Response, P> {
        Ok(self.send_since(request, None).await?.into_response())
    }

    /// [`send`](Self::send) `request`, as made at `since` if given, with the hash of the body
    async fn send_since(
        &self,
        request: Request,
        since: Option<SentWith>,
    ) -> Result<HashedResponse, P> {
        self.renewing(
            request,
            since,
            |request| self.send_authorized(request),
            |answer: &HashedResponse| refuses_session(answer.response().status),
        )
        .await
    }

    /// send `request`, which carries its authorization, in a batch with the others made at
    /// the same time
    async fn send_authorized(&self, request: Request) -> Result<HashedResponse, P> {
        if request.retryable {
            Ok(self
                .batches
                .call(request, async |requests: &[Request]| {
                    self.platform.send_many(requests).await
                })
                .await?)
        } else {
            crate::platform::send_one(&self.platform, &request).await
        }
    }

    async fn send_ok(&self, request: Request) -> Result<Response, P> {
        Ok(self.send_ok_since(request, None).await?.into_response())
    }

    async fn send_ok_since(
        &self,
        request: Request,
        since: Option<SentWith>,
    ) -> Result<HashedResponse, P> {
        let answer = self.send_since(request, since).await?;
        if answer.response().is_success() {
            Ok(answer)
        } else {
            let response = answer.into_response();
            Err(Error::Status {
                status: response.status,
                body: response.body,
            })
        }
    }

    /// the current root pointer and the account's index format
    ///
    /// # Errors
    /// [`Error::Status`] if the request was refused, [`Error::Validation`] if the answer
    /// was not a root pointer or names a schema this crate does not implement.
    pub async fn root(&self) -> Result<RootInfo, P> {
        let url = format!("{}/sync/v4/root", self.raw_host);
        let response = self
            .send_ok(Request::new(Method::Get, url, Vec::new(), None))
            .await?;
        let parsed: RootResponse = decode(&response.text())?;
        Ok(RootInfo {
            hash: FileHash::sent(&parsed.hash)?,
            generation: Generation(parsed.generation),
            schema_version: SchemaVersion::try_from(parsed.schema_version)?,
        })
    }

    /// the root index stored under `hash`
    ///
    /// # Errors
    /// [`Error::Status`] if the request was refused, [`Error::Validation`] if the blob is
    /// not an index this crate understands.
    pub async fn root_index(&self, hash: FileHash) -> Result<RootIndex, P> {
        let bytes = self.read(Named::RootIndex, hash).await?;
        Ok(RootIndex::parse(&bytes)?)
    }

    /// the files of one item
    ///
    /// # Errors
    /// As for [`root_index`](RawClient::root_index).
    pub async fn item_index<K: Kind>(&self, item: ItemRef<K>) -> Result<ItemIndex, P> {
        let bytes = self.blob(item).await?;
        Ok(ItemIndex::parse(item.id(), &bytes)?)
    }

    /// move the root pointer if `generation` is still current
    ///
    /// # Errors
    /// [`Error::GenerationConflict`] if the account moved since `generation` was read.
    pub async fn put_root(
        &self,
        hash: FileHash,
        generation: Generation,
        broadcast: Broadcast,
    ) -> Result<RootUpdate, P> {
        let url = format!("{}/sync/v3/root", self.raw_host);
        let body = Bytes::from(
            json!({
                "hash": hash.to_string(),
                "generation": generation.0,
                "broadcast": broadcast == Broadcast::Notify,
            })
            .to_string(),
        );
        // never retried: re-sending a compare-and-swap whose answer was lost reports a conflict
        let response = self
            .send(Request {
                retryable: false,
                ..Request::new(Method::Put, url, Vec::new(), Some(body))
            })
            .await?;
        if response.is_success() {
            let text = response.text();
            let parsed: UpdatedRootResponse = decode(&text)?;
            Ok(RootUpdate {
                hash: FileHash::sent(&parsed.hash)?,
                generation: Generation(parsed.generation),
            })
        } else if lost_race(&response) {
            Err(Error::GenerationConflict { sent: generation })
        } else {
            Err(Error::Status {
                status: response.status,
                body: response.body,
            })
        }
    }

    /// the bytes of an item's index, for an [`ItemRef`], or of one of its files, for an
    /// [`&ItemFile`](ItemFile), checked against the hash they are stored under
    ///
    /// [`item_index`](RawClient::item_index) reads an index parsed, and
    /// [`ItemIndex::parse`] parses the bytes of one.
    ///
    /// # Errors
    /// [`Error::Status`] if the blob was refused or is not there, and [`Error::Validation`] if
    /// what was read does not match its hash.
    pub async fn blob(&self, of: impl BlobOf) -> Result<Bytes, P> {
        let name = match of.named() {
            (item, Some(file)) => Named::File(item, file),
            (item, None) => Named::ItemIndex(item),
        };
        self.read(name, of.hash()).await
    }

    /// the bytes of the file `name` of `item`, stored under `hash`, as [`blob`](Self::blob)
    /// reads them
    #[cfg(feature = "library")]
    pub(crate) async fn file_blob(
        &self,
        item: ItemId,
        name: &FileName,
        hash: FileHash,
    ) -> Result<Bytes, P> {
        self.read(Named::File(item, name), hash).await
    }

    /// the bytes stored under `hash`, through the cache
    async fn read(&self, name: Named<'_>, hash: FileHash) -> Result<Bytes, P> {
        if let Some(Cached::Text(text)) = self.cached(hash) {
            Ok(text)
        } else {
            let bytes = self.fetch(name, hash).await?;
            // a text file is kept to read again, and of any other, only that the server has it
            let kept = if name.is_text() && std::str::from_utf8(&bytes).is_ok() {
                Cached::Text(bytes.clone())
            } else {
                Cached::Exists
            };
            self.remember(hash, kept);
            Ok(bytes)
        }
    }

    /// read a blob, sharing the read with others of the same hash
    async fn fetch(&self, file_name: Named<'_>, hash: FileHash) -> Result<Bytes, P> {
        let joined = self.sent_with();
        self.flights
            .share(hash, async || {
                self.fetch_once(file_name, hash, joined).await
            })
            .await
    }

    async fn fetch_once(
        &self,
        file_name: Named<'_>,
        hash: FileHash,
        since: SentWith,
    ) -> Result<Bytes, P> {
        let answer = self
            .send_ok_since(self.blob_read(file_name, hash), Some(since))
            .await?;
        let sha256 = answer.sha256();
        let body = answer.into_response().body;
        if addressed_by(file_name, &body, sha256, hash) {
            Ok(body)
        } else {
            Err(ValidationErrorKind::HashMismatch {
                file: file_name.owned(),
                hash,
            }
            .into())
        }
    }

    /// the `GET` of the blob `file_name` stored under `hash`, without authorization
    fn blob_read(&self, file_name: Named<'_>, hash: FileHash) -> Request {
        Request::new(
            Method::Get,
            self.blob_url(hash),
            headers([(FILE_NAME, file_name.header())]),
            None,
        )
    }

    fn blob_url(&self, hash: FileHash) -> String {
        let mut hex = const_hex::Buffer::<32>::new();
        let mut url = String::with_capacity(
            self.raw_host
                .len()
                .saturating_add(BLOB_PATH.len())
                .saturating_add(crate::hash::HASH_LEN),
        );
        url.push_str(&self.raw_host);
        url.push_str(BLOB_PATH);
        url.push_str(hex.format(hash.as_bytes()));
        url
    }

    /// read `file` into the platform's store and return its size
    ///
    /// # Errors
    /// [`Error::Status`] if the account refused it, [`Error::Validation`] if what was read
    /// is not what its hash names.
    pub async fn download(&self, file: &ItemFile) -> Result<u64, P> {
        self.download_with_progress(file, |_| {}).await
    }

    /// [`download`](Self::download), giving `on_progress` each [`DownloadProgress`] as the
    /// file arrives, the last at its whole size once it is stored
    ///
    /// Dropping the future, or signing out the library loaded into the client, stops the
    /// download where it is and stores nothing.
    ///
    /// # Errors
    /// As for [`download`](Self::download).
    pub async fn download_with_progress(
        &self,
        file: &ItemFile,
        mut on_progress: impl FnMut(DownloadProgress),
    ) -> Result<u64, P> {
        let hash = file.hash;
        let file_name = Named::File(file.id, &file.name);
        let received = Received::default();
        let mut report = |received: u64| {
            on_progress(DownloadProgress {
                received,
                size: file.size,
            });
        };
        let downloading = received.hear(
            self.renewing(
                self.blob_read(file_name, hash),
                None,
                |request| {
                    let received = &received;
                    async move {
                        self.platform
                            .download(&request, received)
                            .await
                            .map_err(Error::Transport)
                    }
                },
                |downloaded| {
                    matches!(downloaded, Downloaded::Refused(response) if refuses_session(response.status))
                },
            ),
            &mut report,
        );
        match self.unless_signed_out(downloading).await? {
            Downloaded::Stored { size, sha256 } if sha256 == hash => {
                self.remember(hash, Cached::Exists);
                // a count of 0 is never heard, so an empty file still reports once
                if received.bytes() != size || size == 0 {
                    report(size);
                }
                Ok(size)
            }
            Downloaded::Stored { .. } => Err(ValidationErrorKind::HashMismatch {
                file: file_name.owned(),
                hash,
            }
            .into()),
            Downloaded::Refused(response) => Err(Error::Status {
                status: response.status,
                body: response.body,
            }),
        }
    }

    /// compute a body's hashes without sending it
    ///
    /// # Errors
    /// [`BodyFailure::Platform`] if the platform could not read the body, and
    /// [`BodyFailure::Unavailable`] if the store does not hold it.
    pub async fn hash_body(
        &self,
        body: Body<'_, P::Body>,
    ) -> std::result::Result<BodyHashes, BodyFailure<P::Error>> {
        self.platform.hash(body).await
    }

    /// send a body whose `hashes` are known, unless the account holds it
    ///
    /// # Errors
    /// [`Error::Status`] if the account refused it, and [`SendBodyError::Unavailable`] if the
    /// store does not hold it.
    pub async fn send_body(
        &self,
        item: ItemId,
        name: &FileName,
        body: Body<'_, P::Body>,
        hashes: &BodyHashes,
    ) -> std::result::Result<(), SendBodyError<P::Error>> {
        if self.is_known(hashes.sha256) {
            Ok(())
        } else {
            let request = Request::new(
                Method::Put,
                self.blob_url(hashes.sha256),
                headers([
                    (FILE_NAME, Named::File(item, name).header()),
                    (CHECKSUM, Arc::from(hashes.crc32c_header())),
                ]),
                None,
            );
            let response = self.upload_body(request, body).await?;
            if response.is_success() {
                self.remember(hashes.sha256, Cached::Exists);
                Ok(())
            } else {
                Err(Error::Status {
                    status: response.status,
                    body: response.body,
                }
                .into())
            }
        }
    }

    /// whether this client knows the account holds `hash`
    #[must_use]
    pub(crate) fn is_known(&self, hash: FileHash) -> bool {
        lock(&self.cache).contains(&hash)
    }

    /// the files of `files` that the account does not hold, in the order given
    ///
    /// # Errors
    /// [`Error::Status`] if a read was answered with anything but 200 or 404.
    pub async fn missing<'files>(
        &self,
        files: &'files [ItemFile],
    ) -> Result<Vec<&'files ItemFile>, P> {
        // a plain read, since the cloud answers a byte range with 416 and HEAD with 405 either way
        let reads = files.iter().map(|file| {
            let read = self.blob_read(Named::File(file.id, &file.name), file.hash);
            self.send(Request {
                status_only: true,
                ..read
            })
        });
        let answers = try_join_all(reads).await?;
        let mut missing = Vec::new();
        for (file, response) in files.iter().zip(answers) {
            match response.status {
                OK => {
                    if !lock(&self.cache).contains(&file.hash) {
                        self.remember(file.hash, Cached::Exists);
                    }
                }
                NOT_FOUND => {
                    lock(&self.cache).remove(&file.hash);
                    missing.push(file);
                }
                status => {
                    return Err(Error::Status {
                        status,
                        body: response.body,
                    });
                }
            }
        }
        Ok(missing)
    }

    /// hash the bytes of the file `name` of `item` without sending them
    pub fn stage_file(&self, item: ItemId, name: FileName, bytes: impl Into<Bytes>) -> StagedBlob {
        let bytes = bytes.into();
        staged_file(item, name, FileHash::of(&bytes), bytes)
    }

    /// hash the text of the file `name` of `item` without sending it
    pub fn stage_text(&self, item: ItemId, name: FileName, text: impl Into<Bytes>) -> StagedBlob {
        staged_text(item, name, text)
    }

    /// stage a root index, in schema 4
    pub fn stage_root_index(&self, index: &RootIndex) -> StagedBlob {
        let (hash, bytes) = index.write();
        StagedBlob {
            name: BlobName::RootIndex,
            hash,
            bytes: bytes.into(),
            text: true,
        }
    }

    /// stage the index of `item`, and return the entry the root index lists it under
    pub fn stage_item_index(
        &self,
        item: ItemId,
        index: &ItemIndex,
        schema_version: SchemaVersion,
    ) -> (RootEntry, StagedBlob) {
        staged_index(item, index.write(item, schema_version))
    }

    /// send one staged blob, unless the account holds it
    ///
    /// # Errors
    /// [`Error::Status`] if the write was refused.
    pub async fn upload(&self, staged: StagedBlob) -> Result<(), P> {
        let hash = staged.hash;
        if !lock(&self.cache).contains(&hash) {
            let checksum = BodyHashes {
                sha256: hash,
                crc32c: crc32c::crc32c(&staged.bytes),
                size: staged.bytes.len() as u64,
            }
            .crc32c_header();
            let headers = headers([
                (FILE_NAME, staged.name.borrowed().header()),
                (CHECKSUM, Arc::from(checksum)),
            ]);
            self.send_ok(Request::new(
                Method::Put,
                self.blob_url(hash),
                headers,
                Some(staged.bytes.clone()),
            ))
            .await?;
            // cached only now, so a staged blob that never went is not a cache hit for a later
            // upload; a text blob is kept as a read keeps it, so a dump writes it back as the
            // same bytes
            let kept = if staged.text && std::str::from_utf8(&staged.bytes).is_ok() {
                Cached::Text(staged.bytes)
            } else {
                Cached::Exists
            };
            self.remember(hash, kept);
        }
        Ok(())
    }

    /// send every staged blob, concurrently, each distinct one once
    ///
    /// # Errors
    /// The first failure. The uploads still running are dropped.
    pub async fn upload_many(&self, staged: impl IntoIterator<Item = StagedBlob>) -> Result<(), P> {
        let mut seen: HashSet<FileHash> = HashSet::new();
        let distinct = staged.into_iter().filter(|one| seen.insert(one.hash));
        try_join_all(distinct.map(|one| self.upload(one))).await?;
        Ok(())
    }

    /// hand a body to the ingestion endpoint, which builds the document
    ///
    /// # Errors
    /// [`Error::Status`] if the upload was refused, [`Error::Validation`] if the answer was
    /// not an item reference, and [`SendBodyError::Unavailable`] if the store does not hold
    /// the body.
    pub async fn ingest(
        &self,
        name: &str,
        kind: BodyKind,
        body: Body<'_, P::Body>,
    ) -> std::result::Result<DocumentRef, SendBodyError<P::Error>> {
        let response = self
            .upload_body(self.ingest_request(name, kind.mime()), body)
            .await?;
        Ok(Self::ingested(&response)?)
    }

    /// send `body` as the body of `request`, authorized
    async fn upload_body(
        &self,
        request: Request,
        body: Body<'_, P::Body>,
    ) -> std::result::Result<Response, SendBodyError<P::Error>> {
        // a missing body is an answer here, so the renewal sees only the platform's failures
        let answer = self
            .renewing(
                request,
                None,
                |request| async move {
                    match self.platform.upload(&request, body).await {
                        Ok(response) => Ok(Ok(response)),
                        Err(BodyFailure::Unavailable(hash)) => Ok(Err(hash)),
                        Err(BodyFailure::Platform(error)) => Err(Error::Transport(error)),
                    }
                },
                |answer: &std::result::Result<Response, FileHash>| {
                    answer
                        .as_ref()
                        .is_ok_and(|response| refuses_session(response.status))
                },
            )
            .await?;
        answer.map_err(SendBodyError::Unavailable)
    }

    /// have the ingestion endpoint make a folder
    ///
    /// # Errors
    /// As for [`ingest`](RawClient::ingest).
    pub async fn ingest_folder(&self, name: &str) -> Result<FolderRef, P> {
        let mut request = self.ingest_request(name, "folder");
        request.body = Some(Bytes::new());
        let response = self.send(request).await?;
        Self::ingested(&response)
    }

    /// the request that hands a file to the ingestion endpoint, without its body
    fn ingest_request(&self, name: &str, mime: &str) -> Request {
        let url = format!("{}/doc/v2/files", self.upload_host);
        let meta = base64(json!({ "file_name": name }).to_string().as_bytes());
        let headers = headers([
            ("Content-Type", Arc::from(mime)),
            ("rm-meta", Arc::from(meta)),
            ("rm-source", Arc::from(UPLOAD_SOURCE)),
        ]);
        Request {
            retryable: false,
            ..Request::new(Method::Post, url, headers, None)
        }
    }

    /// the item the ingestion endpoint made, from its response
    ///
    /// # Errors
    /// [`Error::Status`] if the upload was refused, [`Error::Validation`] if the answer was
    /// not an item reference.
    fn ingested<K: Kind>(response: &Response) -> Result<ItemRef<K>, P> {
        if response.is_success() {
            let parsed: IngestedResponse = decode(&response.text())?;
            Ok(ItemRef::assume(
                ItemId::sent(&parsed.doc_id)?,
                FileHash::sent(&parsed.hash)?,
            ))
        } else {
            Err(Error::Status {
                status: response.status,
                body: response.body.clone(),
            })
        }
    }

    fn cached(&self, hash: FileHash) -> Option<Cached> {
        lock(&self.cache).get(&hash).cloned()
    }

    fn remember(&self, hash: FileHash, entry: Cached) {
        lock(&self.cache).insert(hash, entry);
        // a read sent before a sign-out lands after its clear; the flag is set before the
        // clear, so either this sees it or the clear comes after the insert
        if lock(&self.session).signed_out {
            lock(&self.cache).remove(&hash);
        }
    }

    /// the id this client edits pages as, a hash of the session's device id and the client's name
    #[cfg_attr(
        not(feature = "client"),
        expect(dead_code, reason = "only a client's pages are edited as it")
    )]
    pub(crate) fn install(&self) -> InstallId {
        lock(&self.session).install
    }

    /// the id a library of this client that an earlier version saved made its edits as
    #[cfg(feature = "library")]
    pub(crate) fn library_install(&self) -> InstallId {
        lock(&self.session).library
    }

    /// edit pages as `install`, here and in the client's library
    #[cfg(all(test, feature = "library"))]
    pub(crate) fn set_install(&self, install: InstallId) {
        let mut session = lock(&self.session);
        session.install = install;
        session.library = install;
        session.given = Some(install);
    }

    /// the install a test gave this client's new libraries
    #[cfg(all(test, feature = "library"))]
    pub(crate) fn given_install(&self) -> Option<InstallId> {
        lock(&self.session).given
    }

    /// the cache as a string, for a later client's [`load_cache`](Self::load_cache)
    #[must_use]
    pub fn dump_cache(&self) -> String {
        lock(&self.cache).dump()
    }

    /// replace the cache with a [`dump_cache`](Self::dump_cache), and whether `dump` was one
    ///
    /// A dump this build cannot read leaves the cache as it was.
    #[must_use = "a dump that cannot be read is not loaded"]
    pub fn load_cache(&self, dump: &str) -> bool {
        let mut cache = lock(&self.cache);
        match BlobCache::load(dump, cache.max_chars()) {
            Some(loaded) => {
                *cache = loaded;
                true
            }
            None => false,
        }
    }

    /// the cache's entries, to hold in a library's snapshot
    #[cfg(feature = "library")]
    pub(crate) fn cache_entries(&self) -> crate::cache::CacheDump {
        lock(&self.cache).entries()
    }

    /// replace the cache with its saved entries
    #[cfg(feature = "library")]
    pub(crate) fn load_cache_entries(&self, dump: crate::cache::CacheDump) {
        let mut cache = lock(&self.cache);
        *cache = BlobCache::of(dump, cache.max_chars());
    }

    /// clear the cache
    pub fn clear_cache(&self) {
        lock(&self.cache).clear();
    }

    /// every hash held
    #[cfg(all(test, feature = "client"))]
    pub(crate) fn cached_hashes(&self) -> Vec<FileHash> {
        lock(&self.cache).hashes()
    }

    /// forget everything `keep` does not name
    #[cfg(feature = "client")]
    pub(crate) fn retain_cache(&self, keep: impl Fn(&FileHash) -> bool) {
        lock(&self.cache).retain(keep);
    }
}

/// the text of the file `name` of `item`, hashed to send
pub(crate) fn staged_text(item: ItemId, name: FileName, text: impl Into<Bytes>) -> StagedBlob {
    let bytes = text.into();
    let mut staged = staged_file(item, name, FileHash::of(&bytes), bytes);
    staged.text = true;
    staged
}

/// the file `name` of `item` to send, whose hash `hash` the caller worked out
pub(crate) const fn staged_file(
    item: ItemId,
    name: FileName,
    hash: FileHash,
    bytes: Bytes,
) -> StagedBlob {
    StagedBlob {
        name: BlobName::File(item, name),
        hash,
        bytes,
        text: false,
    }
}

/// stage an index of `files` for `item`
#[cfg(feature = "client")]
pub(crate) fn stage_files_index(
    item: ItemId,
    files: &[ItemFile],
    schema_version: SchemaVersion,
) -> (RootEntry, StagedBlob) {
    staged_index(
        item,
        index::write_item_index(item, files, &[], schema_version),
    )
}

fn staged_index(item: ItemId, (entry, bytes): (RootEntry, Vec<u8>)) -> (RootEntry, StagedBlob) {
    let staged = StagedBlob {
        name: BlobName::ItemIndex(item),
        hash: entry.hash,
        bytes: bytes.into(),
        text: true,
    };
    (entry, staged)
}

/// whether `hash` names `bytes` of the blob `name`, whose SHA-256 is `sha256`, or for a
/// schema 3 index the hashes it lists
fn addressed_by(name: Named<'_>, bytes: &[u8], sha256: FileHash, hash: FileHash) -> bool {
    let is_index = !matches!(name, Named::File(..));
    sha256 == hash
        || (is_index
            && std::str::from_utf8(bytes)
                .ok()
                .and_then(schema3_address)
                .is_some_and(|address| address == hash))
}

/// parse json, keeping the text that failed
fn decode<T: DeserializeOwned>(text: &str) -> std::result::Result<T, ValidationError> {
    serde_json::from_str(text).map_err(|error| {
        ValidationError::new(ValidationErrorKind::Json(Cause::of(error))).with_text(text)
    })
}

#[derive(serde::Deserialize)]
struct RootResponse {
    hash: String,
    generation: u64,
    #[serde(rename = "schemaVersion")]
    schema_version: u32,
}

#[derive(serde::Deserialize)]
struct UpdatedRootResponse {
    hash: String,
    generation: u64,
}

#[derive(serde::Deserialize)]
struct IngestedResponse {
    #[serde(rename = "docID")]
    doc_id: String,
    hash: String,
}

#[cfg(test)]
mod tests {
    use super::addressed_by;
    use crate::entities::{FileHash, ItemId};
    use crate::files::{FileName, FileRole};
    use crate::raw::index::{Named, serialize_index};
    use crate::raw::{IndexEntry, IndexEntryKind, SchemaVersion};

    #[test]
    fn only_an_index_is_addressed_by_the_hashes_it_lists() {
        let listed = IndexEntry {
            kind: IndexEntryKind::File,
            hash: FileHash::of(b"a file"),
            name: "a".to_owned(),
            subfiles: 0,
            size: 6,
        };
        let (index, bytes) = serialize_index("doc", &[listed], SchemaVersion::V3);
        let sha256 = FileHash::of(&bytes);
        let item = ItemId::from_bytes([1; 16]);
        let content = FileName::Role(FileRole::Content);
        let file = Named::File(item, &content);
        assert!(addressed_by(
            Named::ItemIndex(item),
            &bytes,
            sha256,
            index.hash
        ));
        assert!(!addressed_by(file, &bytes, sha256, index.hash));
        assert!(addressed_by(file, &bytes, sha256, sha256));
    }
}
