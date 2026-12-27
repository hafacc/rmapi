//! the stream of the account's sync notifications

use crate::auth::DeviceId;
use crate::backoff::{BASE_BACKOFF, MAX_BACKOFF};
use crate::client::ClientRef;
use crate::error::Error;
use crate::platform::{Frame, Handshake, Method, Platform, Request, Socket as _};
use futures_util::future::{Either, select};
use serde::{Deserialize, Serialize};
use serde_json::{Map, Value};
use std::fmt::{self, Debug, Formatter};
use std::pin::pin;

/// how long a silent socket must stay open, in milliseconds, for its end to count as routine
const SETTLED_AFTER_MILLIS: u64 = 10_000;
/// the event this crate reads
const SYNC_COMPLETE: &str = "SyncComplete";

/// the keys a [`SyncEventAttributes`] names
const ATTRIBUTE_KEYS: &[&str] = &[
    "event",
    "sourceDeviceID",
    "auth0UserID",
    "userID",
    "eventType",
    "eventVersion",
    "orgID",
];
crate::files::extra_without!(attribute_extra, ATTRIBUTE_KEYS);

/// the keys a [`SyncEvent`] names
const EVENT_KEYS: &[&str] = &["attributes", "messageid"];
crate::files::extra_without!(event_extra, EVENT_KEYS);

/// the kind of a notification
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[non_exhaustive]
pub enum SyncEventKind {
    /// a device finished syncing, written `SyncComplete`
    SyncComplete,
}

/// the attributes of a sync notification
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[non_exhaustive]
pub struct SyncEventAttributes {
    /// the kind of event
    pub event: SyncEventKind,
    /// the device that synced, a tablet's serial or a client's registered id
    #[serde(rename = "sourceDeviceID")]
    pub source_device_id: DeviceId,
    /// the account that synced, as an auth0 id
    #[serde(rename = "auth0UserID")]
    pub auth0_user_id: String,
    /// the user id, equal to `auth0_user_id` in every event seen
    #[serde(rename = "userID", skip_serializing_if = "Option::is_none")]
    pub user_id: Option<String>,
    /// the family the event belongs to
    #[serde(rename = "eventType", skip_serializing_if = "Option::is_none")]
    pub event_type: Option<String>,
    /// the version of the event's format
    #[serde(rename = "eventVersion", skip_serializing_if = "Option::is_none")]
    pub event_version: Option<String>,
    /// the organization of a managed account, otherwise empty
    #[serde(rename = "orgID", skip_serializing_if = "Option::is_none")]
    pub org_id: Option<String>,
    /// every other attribute
    #[serde(flatten, serialize_with = "attribute_extra")]
    pub extra: Map<String, Value>,
}

/// the notice that a device finished syncing, written back with serde as the account sent it
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[non_exhaustive]
pub struct SyncEvent {
    /// the attributes of the event
    pub attributes: SyncEventAttributes,
    /// the notification's id, if the server sent one
    #[serde(rename = "messageid", skip_serializing_if = "Option::is_none")]
    pub message_id: Option<String>,
    /// every other field
    #[serde(flatten, serialize_with = "event_extra")]
    pub extra: Map<String, Value>,
}

/// what a [`Notifications`] stream gives
#[derive(Debug, Clone, PartialEq, Eq)]
#[cfg_attr(
    target_pointer_width = "64",
    expect(
        clippy::large_enum_variant,
        reason = "handed out one at a time, never stored in bulk, so a box would only add a heap allocation"
    )
)]
pub enum Notification {
    /// a device finished syncing
    Synced(SyncEvent),
    /// a sync may have been missed, so read the account: a socket opened, the first or one
    /// after another ended, or the account sent a frame this crate cannot read
    MaybeMissed,
}

impl SyncEvent {
    /// whether the device `device` synced, as a client's own writes show
    ///
    /// Programs registered under one device id, as two copies of one program with one
    /// [`ClientOptions::name`](crate::ClientOptions::name) on one machine are by default, cannot
    /// tell each other's syncs from their own; see
    /// [`RegisterOptions::device_id`](crate::RegisterOptions::device_id).
    #[must_use]
    pub fn is_from(&self, device: &DeviceId) -> bool {
        self.attributes.source_device_id == *device
    }
}

/// a frame that is not a notification of any event
#[derive(Debug, PartialEq, Eq)]
pub(crate) struct UnreadableFrame;

/// parse a frame, or return `None` for one of an event that is not a sync
pub(crate) fn parse_sync_event(text: &str) -> Result<Option<SyncEvent>, UnreadableFrame> {
    let mut envelope: Value = serde_json::from_str(text).map_err(|_| UnreadableFrame)?;
    let message = envelope
        .get_mut("message")
        .map(Value::take)
        .ok_or(UnreadableFrame)?;
    let is_sync = message
        .get("attributes")
        .and_then(|attributes| attributes.get("event"))
        .and_then(Value::as_str)
        .ok_or(UnreadableFrame)?
        == SYNC_COMPLETE;
    if is_sync {
        serde_json::from_value(message)
            .map(Some)
            .map_err(|_| UnreadableFrame)
    } else {
        Ok(None)
    }
}

fn socket_url(raw_host: &str) -> String {
    let host = raw_host
        .strip_prefix("http")
        .map_or_else(|| raw_host.to_owned(), |rest| format!("ws{rest}"));
    format!("{host}/notifications/ws/json/1")
}

/// the account's sync notifications
///
/// The account sends a [`SyncEvent`] over a websocket whenever a device finishes syncing.
/// An event names the device that synced and says nothing about what changed.
/// [`is_from`](SyncEvent::is_from) with [`Client::device_id`](crate::Client::device_id) tells
/// the client's own writes apart.
///
/// [`next`](Notifications::next) waits for the next sync. When the socket ends or will not
/// open, it opens one again, waiting longer after each failure in a row, up to 30
/// seconds, for as long as the account may still answer; a refused session or a sign-out
/// ends it. A sync that happens while no socket is open is not delivered, so once a socket
/// opens, the first among them, `next` gives [`Notification::MaybeMissed`]. It gives the same
/// for a frame it cannot read, which may be of a sync, and keeps the socket open. So an app
/// that reads the account at each notification, and at no other time, misses no sync, even
/// if the account changes what it sends.
/// [`ClientFiles::notifications`](crate::ClientFiles::notifications) makes one: called on a
/// `&Client` it borrows the client, and on an `&Arc<Client>` it holds a clone of the `Arc`.
///
/// # Examples
///
/// ```no_run
/// # async fn example<P: rmapi::platform::Platform>(
/// #     api: rmapi::Client<P>,
/// # ) -> Result<(), rmapi::Error<P::Error>> {
/// use rmapi::ClientFiles as _;
/// use rmapi::notifications::Notification;
///
/// let mut notifications = api.notifications();
/// loop {
///     match notifications.next().await? {
///         Notification::Synced(event) => println!("{} synced", event.attributes.source_device_id),
///         Notification::MaybeMissed => println!("a sync may have been missed"),
///     }
///     println!("{} items", api.list_refs().await?.count());
/// }
/// # }
/// ```
#[must_use = "a notification stream does nothing unless awaited with next"]
pub struct Notifications<R: ClientRef> {
    client: R,
    socket: Option<<R::Platform as Platform>::Socket>,
    /// when the open socket opened, in `now_millis` milliseconds
    opened_at: u64,
    /// whether the open socket has delivered a message
    heard: bool,
    /// the number of sockets in a row that ended soon after opening with nothing heard
    cut_short: u32,
}

/// the result of a call through the platform of `R`
type Outcome<T, R> = Result<T, Error<<<R as ClientRef>::Platform as Platform>::Error>>;

impl<R: ClientRef> Debug for Notifications<R> {
    fn fmt(&self, formatter: &mut Formatter<'_>) -> fmt::Result {
        formatter
            .debug_struct("Notifications")
            .field("open", &self.socket.is_some())
            .finish_non_exhaustive()
    }
}

impl<R: ClientRef> Notifications<R> {
    /// a stream, which opens no socket until the first [`next`](Notifications::next)
    #[expect(
        clippy::missing_const_for_fn,
        reason = "holds running state, which const would promise stays a plain field"
    )]
    pub(crate) fn new(client: R) -> Self {
        Self {
            socket: None,
            client,
            opened_at: 0,
            heard: false,
            cut_short: 0,
        }
    }

    /// wait for the next sync, or for a sign that one may have been missed
    ///
    /// The first call opens the socket and gives [`Notification::MaybeMissed`] once it is
    /// open. Dropping a call loses no notification and keeps an open socket, and the next call
    /// waits on it. A call dropped before its socket opened, or during the wait before
    /// opening another, leaves none, and the next call opens one at once, without the rest of
    /// that wait; so a caller that drops calls often, as with a timeout, waits between them
    /// itself.
    ///
    /// # Errors
    /// [`Error::Status`] with a `401` when the session token is refused and not renewed, and
    /// the renewal's error when renewing it fails for good. [`Error::Status`] when the
    /// account refuses the socket for another reason no retry would change, such as a 404.
    /// [`Error::Status`] with a `401` once the library signed out, even for a call already
    /// waiting. The next call after an error opens a socket again.
    pub async fn next(&mut self) -> Outcome<Notification, R> {
        let signed_out = self.client.client().raw().signed_out_later();
        let outcome = match select(pin!(self.pump()), pin!(signed_out)).await {
            Either::Left((outcome, _)) => outcome,
            Either::Right(((), _)) => Err(crate::raw::signed_out()),
        };
        if outcome.is_err() {
            self.close().await;
        }
        outcome
    }

    /// close the open socket with a closing handshake
    pub async fn close(&mut self) {
        if let Some(mut socket) = self.socket.take() {
            socket.close().await;
        }
    }

    async fn pump(&mut self) -> Outcome<Notification, R> {
        loop {
            self.client.client().raw().refuse_signed_out()?;
            if let Some(socket) = self.socket.as_mut() {
                let received = socket.receive().await;
                self.client.client().raw().refuse_signed_out()?;
                match received {
                    Ok(Frame::Text(text)) => match parse_sync_event(&text) {
                        Ok(Some(event)) => {
                            self.heard = true;
                            return Ok(Notification::Synced(event));
                        }
                        Ok(None) => self.heard = true,
                        // it may be of a sync, or of why the socket is about to close
                        Err(UnreadableFrame) => return Ok(Notification::MaybeMissed),
                    },
                    Ok(Frame::Binary(_)) => return Ok(Notification::MaybeMissed),
                    // an opened socket ending, however it ends, is the account's routine hang-up
                    Ok(Frame::Closed) | Err(_) => {
                        self.socket = None;
                        let lived = crate::now_millis().saturating_sub(self.opened_at);
                        self.cut_short = if self.heard || lived >= SETTLED_AFTER_MILLIS {
                            0
                        } else {
                            self.cut_short.saturating_add(1)
                        };
                        self.backoff(self.cut_short).await;
                    }
                }
            } else {
                self.socket = Some(self.open().await?);
                self.opened_at = crate::now_millis();
                self.heard = false;
                return Ok(Notification::MaybeMissed);
            }
        }
    }

    async fn open(&self) -> Outcome<<R::Platform as Platform>::Socket, R> {
        let raw = self.client.client().raw();
        let url = socket_url(raw.raw_host());
        let mut failures: u32 = 0;
        let mut renewals = 0;
        loop {
            // a session the auth host gave no answer for, or was too busy to give, fails this
            // open as no answer from the socket's host would
            match raw.session(None).await {
                Ok((bearer, sent)) => {
                    let headers = bearer
                        .map(|bearer| (crate::raw::AUTHORIZATION, bearer))
                        .into_iter()
                        .collect();
                    let request = Request::new(Method::Get, url.clone(), headers, None);
                    match raw.platform().connect(&request).await {
                        Ok(Handshake::Open(socket)) => return Ok(socket),
                        Ok(Handshake::Refused(response)) => {
                            let refusal = Error::Status {
                                status: response.status,
                                body: response.body.clone(),
                            };
                            if refusal.is_unauthorized() {
                                let before = renewals;
                                match raw.renew_after(sent, &mut renewals).await {
                                    Ok(true) => continue,
                                    Ok(false) => return Err(refusal),
                                    // a renewal that never got an answer is not one the
                                    // limit counts
                                    Err(error) if error.is_transient() => renewals = before,
                                    Err(error) => return Err(error),
                                }
                            } else if !refusal.is_transient() {
                                return Err(refusal);
                            }
                        }
                        Err(_) => {}
                    }
                }
                Err(error) if error.is_transient() => {}
                Err(error) => return Err(error),
            }
            failures = failures.saturating_add(1);
            self.backoff(failures).await;
        }
    }

    /// wait before reopening, for a random time that grows with `failures`
    async fn backoff(&self, failures: u32) {
        let platform = self.client.client().platform();
        crate::backoff::wait(platform, BASE_BACKOFF, MAX_BACKOFF, failures).await;
    }
}

#[cfg(test)]
mod tests;
