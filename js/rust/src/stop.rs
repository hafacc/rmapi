//! a flag that ends a wait

use crate::convert::to_js;
use event_listener::Event;
use futures_util::future::{Either, select};
use js_sys::Function;
use rmapi::DownloadProgress;
use serde::Serialize;
use std::cell::Cell;
use std::fmt::{self, Debug, Formatter};
use std::pin::pin;
use wasm_bindgen::JsValue;

/// a flag raised once, which any number of futures wait on
#[derive(Default)]
pub(crate) struct Signal {
    raised: Cell<bool>,
    event: Event,
}

impl Debug for Signal {
    fn fmt(&self, formatter: &mut Formatter<'_>) -> fmt::Result {
        formatter
            .debug_struct("Signal")
            .field("raised", &self.raised.get())
            .finish_non_exhaustive()
    }
}

impl Signal {
    /// raise the flag, returning whether this call raised it
    pub(crate) fn raise(&self) -> bool {
        let first = !self.raised.replace(true);
        self.event.notify(usize::MAX);
        first
    }

    pub(crate) const fn is_raised(&self) -> bool {
        self.raised.get()
    }

    /// wait until the flag is raised
    pub(crate) async fn raised(&self) {
        loop {
            // listening before looking, so a raise between the two is heard
            let listener = self.event.listen();
            if self.raised.get() {
                return;
            }
            listener.await;
        }
    }
}

/// run `work` unless `signal` is raised first, which drops it where it is and gives `None`
pub(crate) async fn unless_raised<F: Future>(work: F, signal: &Signal) -> Option<F::Output> {
    match select(pin!(work), pin!(signal.raised())).await {
        Either::Left((done, _)) => Some(done),
        Either::Right(_) => None,
    }
}

/// a download's progress as `{ received, size }`, for an `onProgress` callback
#[derive(Serialize)]
struct DownloadOut {
    received: u64,
    size: u64,
}

/// give `on_progress`, if there is one, each step of a download
pub(crate) fn download_reporter(on_progress: Option<Function>) -> impl FnMut(DownloadProgress) {
    move |progress| {
        let out = DownloadOut {
            received: progress.received,
            size: progress.size,
        };
        if let (Some(callback), Ok(value)) = (&on_progress, to_js(&out)) {
            // a progress display that throws does not stop a download
            let _ = callback.call1(&JsValue::NULL, &value);
        }
    }
}
