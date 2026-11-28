//! the account's sync notifications

use crate::convert::{JsError as _, to_js};
use crate::held::Shared as Held;
use crate::stop::Signal;
use async_lock::Mutex;
use futures_util::future::{Either, select};
use js_sys::Promise;
use rmapi::notifications::{Notification, SyncEvent, SyncEventKind};
use serde::Serialize;
use serde_json::{Map, Value};
use std::fmt::{self, Debug, Formatter};
use std::pin::pin;
use std::rc::Rc;
use wasm_bindgen::prelude::*;
use wasm_bindgen_futures::{future_to_promise, spawn_local};

type Stream = rmapi::notifications::Notifications<Held>;

/// an event, in camel case
#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
struct AttributesOut<'event> {
    event: &'static str,
    source_device_id: &'event str,
    auth0_user_id: &'event str,
    #[serde(skip_serializing_if = "Option::is_none")]
    user_id: Option<&'event str>,
    #[serde(skip_serializing_if = "Option::is_none")]
    event_type: Option<&'event str>,
    #[serde(skip_serializing_if = "Option::is_none")]
    event_version: Option<&'event str>,
    #[serde(skip_serializing_if = "Option::is_none")]
    org_id: Option<&'event str>,
    extra: &'event Map<String, Value>,
}

#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
struct EventOut<'event> {
    attributes: AttributesOut<'event>,
    #[serde(skip_serializing_if = "Option::is_none")]
    message_id: Option<&'event str>,
    extra: &'event Map<String, Value>,
}

/// a notification, as `{ kind: "synced", event }` or `{ kind: "reconnected" }`
#[derive(Serialize)]
#[serde(tag = "kind", rename_all = "camelCase")]
enum NotificationOut<'event> {
    Synced { event: EventOut<'event> },
    Reconnected,
}

impl<'event> NotificationOut<'event> {
    fn of(notification: &'event Notification) -> Self {
        match notification {
            Notification::Synced(event) => Self::Synced {
                event: EventOut::of(event),
            },
            Notification::Reconnected => Self::Reconnected,
        }
    }
}

impl<'event> EventOut<'event> {
    fn of(event: &'event SyncEvent) -> Self {
        let attributes = &event.attributes;
        EventOut {
            attributes: AttributesOut {
                event: match attributes.event {
                    SyncEventKind::SyncComplete => "syncComplete",
                    _ => "other",
                },
                source_device_id: attributes.source_device_id.as_str(),
                auth0_user_id: &attributes.auth0_user_id,
                user_id: attributes.user_id.as_deref(),
                event_type: attributes.event_type.as_deref(),
                event_version: attributes.event_version.as_deref(),
                org_id: attributes.org_id.as_deref(),
                extra: &attributes.extra,
            },
            message_id: event.message_id.as_deref(),
            extra: &event.extra,
        }
    }
}

/// the account's sync notifications
///
/// Freeing it closes it.
#[wasm_bindgen]
pub struct Notifications {
    stream: Rc<Mutex<Stream>>,
    /// raised by `close`, to end a `next` that is waiting
    closed: Rc<Signal>,
}

impl Debug for Notifications {
    fn fmt(&self, formatter: &mut Formatter<'_>) -> fmt::Result {
        formatter
            .debug_struct("Notifications")
            .field("closed", &self.closed)
            .finish_non_exhaustive()
    }
}

impl Notifications {
    pub(crate) fn new(held: &Held) -> Self {
        Self {
            stream: Rc::new(Mutex::new(rmapi::ClientFiles::notifications(held))),
            closed: Rc::default(),
        }
    }

    /// close the socket once the `next` that holds the stream releases it
    fn shut(&self) -> impl Future<Output = ()> + 'static {
        let stream = Rc::clone(&self.stream);
        async move { stream.lock().await.close().await }
    }
}

impl Drop for Notifications {
    fn drop(&mut self) {
        if self.closed.raise() {
            spawn_local(self.shut());
        }
    }
}

#[wasm_bindgen]
impl Notifications {
    /// resolve with the next notification, or `null` once closed
    ///
    /// Rejects with an `UnauthorizedError` when the session is refused or the library signed
    /// out, and with a `ResponseError` when the account refuses the socket for good.
    pub fn next(&self) -> Promise {
        let stream = Rc::clone(&self.stream);
        let closed = Rc::clone(&self.closed);
        future_to_promise(async move {
            let mut stream = stream.lock().await;
            if closed.is_raised() {
                return Ok(JsValue::NULL);
            }
            let outcome = {
                let event = pin!(stream.next());
                match select(event, pin!(closed.raised())).await {
                    Either::Left((outcome, _)) => Some(outcome),
                    Either::Right(_) => None,
                }
            };
            match outcome {
                Some(Ok(notification)) => to_js(&NotificationOut::of(&notification)),
                Some(Err(error)) => Err(error.to_js()),
                None => {
                    stream.close().await;
                    Ok(JsValue::NULL)
                }
            }
        })
    }

    /// close the socket and end a `next` that is waiting
    pub fn close(&self) -> Promise {
        self.closed.raise();
        let shut = self.shut();
        future_to_promise(async move {
            shut.await;
            Ok(JsValue::UNDEFINED)
        })
    }
}
