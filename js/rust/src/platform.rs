//! the core's [`Platform`] over the object JavaScript supplies

use crate::convert::{JsFailure, failure};
use js_sys::{Array, Function, Object, Promise, Reflect, Uint8Array};
use rmapi::Bytes;
use rmapi::FileHash;
use rmapi::platform::{
    Blob, Body, BodyFailure, BodyHashes, DEFAULT_MAX_BATCH, Downloaded, Frame, Handshake,
    HashedResponse, Platform, Received, Request, Response, SavedState, Socket, StateStore, Store,
};
use std::collections::HashSet;
use std::num::NonZeroUsize;
use std::time::Duration;
use wasm_bindgen::prelude::*;
use wasm_bindgen_futures::JsFuture;

/// the longest delay `setTimeout` waits, in milliseconds
const MAX_TIMER_MILLIS: f64 = 2_147_483_647.0;

#[wasm_bindgen(typescript_custom_section)]
const PLATFORM: &str = r#"
/** one request to make; the url and headers are the whole of it */
export interface PlatformRequest {
  /** the http method */
  method: "GET" | "PUT" | "POST";
  /** the full url */
  url: string;
  /** the headers to send, authorization included */
  headers: [string, string][];
  /** absent for `upload`, which sends the body it is given, and for `download` */
  body?: Uint8Array;
  /** whether re-sending it after it produced no answer is safe */
  retryable: boolean;
  /**
   * whether only the status is wanted: answer with an empty body, and let go
   * of the response once its status has arrived, without reading its body
   */
  statusOnly: boolean;
}

/** what a server answered: any status, with the whole body */
export interface PlatformResponse {
  /** the http status */
  status: number;
  /** the whole body, or an empty one for a request that set `statusOnly` */
  body: Uint8Array;
}

/** what a server answered to a request of `sendMany`, with the sha-256 of the body */
export interface HashedResponse extends PlatformResponse {
  /** the sha-256 of `body`, in lower-case hex */
  sha256: string;
}

/** a body's hex sha-256, its crc32c, and its length */
export interface BodyHashes {
  /** the sha-256, in lower-case hex */
  sha256: string;
  /** the crc32c (Castagnoli), unsigned */
  crc32c: number;
  /** how many bytes */
  size: number;
}

/** a body with hashes worked out before, so it is read only to be sent */
export interface HashedBody {
  /** the body */
  body: Blob | Uint8Array;
  /** its hashes */
  hashes: BodyHashes;
}

/** a pdf or epub to upload, in whatever form the platform reads */
export type Body = Blob | Uint8Array | HashedBody;

/** a body the platform's store holds, by its hex sha-256, or one handed in */
export type BodySource = string | Body;

/** what a download put in the store */
export interface Stored {
  /** how many bytes were read */
  size: number;
  /** the sha-256 they were stored under, in hex */
  sha256: string;
}

/** an open websocket, read by pulling */
export interface PlatformSocket {
  /** the next text or binary message, or `null` once the socket has closed */
  receive(): Promise<string | Uint8Array | null>;
  /** start the closing handshake */
  close(): void | Promise<void>;
}

/**
 * blobs by the hex sha-256 of their bytes: document bodies, and the pages and
 * copies the offline library works on
 *
 * A mirror rather than a cache: nothing is dropped except by `retain`. `has`
 * and `put` take many blobs at once, since the core gathers every call made in
 * the same moment into one, of at most the platform's `maxBatch` blobs.
 */
export interface Store {
  /** whether each blob is held, in the order asked */
  has(hashes: string[]): Promise<boolean[]>;
  /** a blob, or `undefined` if it is not held */
  get(hash: string): Promise<Uint8Array | undefined>;
  /** stores every blob under its hash, all of them or none */
  put(blobs: [string, Uint8Array][]): Promise<void>;
  /** deletes every blob `keep` does not name */
  retain(keep: string[]): Promise<void>;
}

/** what a {@link StateStore} holds: the last snapshot and the records after it */
export interface SavedState {
  /** the snapshot the records follow, if one was saved */
  snapshot?: Uint8Array;
  /** the records appended since, in order */
  records: Uint8Array[];
}

/**
 * where a library keeps its saved state: a snapshot and the records appended
 * after it
 *
 * Each call happens whole or not at all.
 */
export interface StateStore {
  /** adds the records after those held */
  append(records: Uint8Array[]): Promise<void>;
  /** replaces everything held with this snapshot and no records */
  replace(snapshot: Uint8Array): Promise<void>;
  /** everything held */
  load(): Promise<SavedState>;
  /** removes everything held */
  clear(): Promise<void>;
}

/**
 * everything the core needs from where it runs
 *
 * A promise rejects only when there was no answer at all: a status outside 2xx
 * is an answer. Only a request with `retryable` set may be sent again after a
 * failure.
 */
export interface Platform {
  /**
   * makes every request and settles each, in order, as `Promise.allSettled`
   * does: a request that produced no answer is `rejected` in its own place
   * and fails none of the others
   *
   * Each answer carries the sha-256 of its body, which the core checks a blob
   * it reads against; a `statusOnly` answer carries that of its empty body.
   *
   * Never more than `maxBatch` requests: more than that asked in the same
   * moment come as several calls, out at once. A request that is not
   * `retryable` always comes alone.
   */
  sendMany(
    requests: PlatformRequest[],
  ): Promise<PromiseSettledResult<HashedResponse>[]>;
  /**
   * sends `source` as the body of `request`, rejecting with an
   * `UnavailableError` whose `hash` names a stored source the store lacks
   */
  upload(request: PlatformRequest, source: BodySource): Promise<PlatformResponse>;
  /**
   * makes the `GET` and stores what it reads under its own sha-256, calling
   * `received` with the bytes that have arrived so far as they do, from 0 again
   * if it starts over, and stopping, storing nothing, when `signal` aborts
   */
  download(
    request: PlatformRequest,
    received: (bytes: number) => void,
    signal: AbortSignal,
  ): Promise<Stored | PlatformResponse>;
  /**
   * the hashes of `source`, reading the whole of it unless they came with it,
   * rejecting with an `UnavailableError` whose `hash` names a stored source the
   * store lacks
   */
  hash(source: BodySource): Promise<BodyHashes>;
  /**
   * stores `body` under its own sha-256, whole or not at all, and resolves to
   * its hashes
   */
  keep(body: Body): Promise<BodyHashes>;
  /**
   * opens a websocket with `request`, a `GET` to a `ws:` or `wss:` url with no
   * body, or answers with the response that refused it
   */
  connect(request: PlatformRequest): Promise<PlatformSocket | PlatformResponse>;
  /** where blobs are kept */
  readonly store: Store;
  /** where a library keeps its saved state */
  readonly state: StateStore;
  /**
   * the most requests one `sendMany` call carries, and the most blobs one
   * `has` or `put` of the store: 1024 if absent
   *
   * Read once, when a client is made from the platform.
   */
  readonly maxBatch?: number;
}
"#;

#[wasm_bindgen]
extern "C" {
    /// the platform the TypeScript wrapper supplies
    #[wasm_bindgen(typescript_type = "Platform")]
    #[derive(Debug, Clone)]
    pub type PlatformObject;

    #[wasm_bindgen(method, catch, js_name = sendMany)]
    fn send_many(this: &PlatformObject, requests: Array) -> Result<Promise, JsValue>;

    #[wasm_bindgen(method, catch)]
    fn upload(
        this: &PlatformObject,
        request: &Object,
        source: &JsValue,
    ) -> Result<Promise, JsValue>;

    #[wasm_bindgen(method, catch)]
    fn download(
        this: &PlatformObject,
        request: &Object,
        received: &Function,
        signal: &JsValue,
    ) -> Result<Promise, JsValue>;

    /// the global `AbortController`
    type AbortController;

    #[wasm_bindgen(constructor)]
    fn new() -> AbortController;

    #[wasm_bindgen(method, getter)]
    fn signal(this: &AbortController) -> JsValue;

    #[wasm_bindgen(method)]
    fn abort(this: &AbortController);

    #[wasm_bindgen(method, catch)]
    fn hash(this: &PlatformObject, source: &JsValue) -> Result<Promise, JsValue>;

    #[wasm_bindgen(method, catch)]
    fn keep(this: &PlatformObject, body: &JsValue) -> Result<Promise, JsValue>;

    #[wasm_bindgen(method, catch)]
    fn connect(this: &PlatformObject, request: &Object) -> Result<Promise, JsValue>;

    #[wasm_bindgen(method, getter, catch)]
    fn store(this: &PlatformObject) -> Result<JsValue, JsValue>;

    #[wasm_bindgen(method, getter, catch)]
    fn state(this: &PlatformObject) -> Result<JsValue, JsValue>;

    #[wasm_bindgen(method, getter, catch, js_name = maxBatch)]
    fn max_batch(this: &PlatformObject) -> Result<JsValue, JsValue>;

    /// the platform's store of a library's saved state
    #[wasm_bindgen(typescript_type = "StateStore")]
    #[derive(Debug, Clone)]
    pub type JsState;

    #[wasm_bindgen(method, catch)]
    fn append(this: &JsState, records: Array) -> Result<Promise, JsValue>;

    #[wasm_bindgen(method, catch)]
    fn replace(this: &JsState, snapshot: Uint8Array) -> Result<Promise, JsValue>;

    #[wasm_bindgen(method, catch)]
    fn load(this: &JsState) -> Result<Promise, JsValue>;

    #[wasm_bindgen(method, catch)]
    fn clear(this: &JsState) -> Result<Promise, JsValue>;

    #[wasm_bindgen(js_name = setTimeout)]
    fn set_timeout(handler: &Function, millis: f64) -> JsValue;

    /// the platform's blob store
    #[wasm_bindgen(typescript_type = "Store")]
    #[derive(Debug, Clone)]
    pub type JsStore;

    #[wasm_bindgen(method, catch)]
    fn has(this: &JsStore, hashes: Array) -> Result<Promise, JsValue>;

    #[wasm_bindgen(method, catch)]
    fn get(this: &JsStore, hash: &str) -> Result<Promise, JsValue>;

    #[wasm_bindgen(method, catch)]
    fn put(this: &JsStore, blobs: Array) -> Result<Promise, JsValue>;

    #[wasm_bindgen(method, catch)]
    fn retain(this: &JsStore, keep: Array) -> Result<Promise, JsValue>;

    /// a websocket the platform opened
    #[wasm_bindgen(typescript_type = "PlatformSocket")]
    #[derive(Debug, Clone)]
    pub type JsSocket;

    #[wasm_bindgen(method, catch)]
    fn receive(this: &JsSocket) -> Result<Promise, JsValue>;

    #[wasm_bindgen(method, catch)]
    fn close(this: &JsSocket) -> Result<JsValue, JsValue>;
}

thread_local! {
    /// the property names read and written here
    static KEYS: Keys = Keys::new();
}

struct Keys {
    method: JsValue,
    url: JsValue,
    headers: JsValue,
    body: JsValue,
    retryable: JsValue,
    status_only: JsValue,
    status: JsValue,
    sha256: JsValue,
    crc32c: JsValue,
    size: JsValue,
    receive: JsValue,
    value: JsValue,
    reason: JsValue,
    snapshot: JsValue,
    records: JsValue,
}

impl Keys {
    fn new() -> Self {
        Self {
            method: JsValue::from_str("method"),
            url: JsValue::from_str("url"),
            headers: JsValue::from_str("headers"),
            body: JsValue::from_str("body"),
            retryable: JsValue::from_str("retryable"),
            status_only: JsValue::from_str("statusOnly"),
            status: JsValue::from_str("status"),
            sha256: JsValue::from_str("sha256"),
            crc32c: JsValue::from_str("crc32c"),
            size: JsValue::from_str("size"),
            receive: JsValue::from_str("receive"),
            value: JsValue::from_str("value"),
            reason: JsValue::from_str("reason"),
            snapshot: JsValue::from_str("snapshot"),
            records: JsValue::from_str("records"),
        }
    }
}

/// wait for a promise a JavaScript call returned, or for the error it threw
async fn settle(called: Result<Promise, JsValue>) -> Result<JsValue, JsFailure> {
    let promise = called.map_err(JsFailure::from)?;
    JsFuture::from(promise).await.map_err(JsFailure::from)
}

fn field(value: &JsValue, key: &JsValue) -> Option<JsValue> {
    Reflect::get(value, key)
        .ok()
        .filter(|found| !found.is_undefined() && !found.is_null())
}

fn bytes_of(value: &Uint8Array) -> Bytes {
    Bytes::from(value.to_vec())
}

pub(crate) fn header_pairs<'pair>(
    headers: impl Iterator<Item = (&'pair str, &'pair str)>,
) -> Array {
    headers
        .map(|(name, value)| Array::of2(&JsValue::from_str(name), &JsValue::from_str(value)))
        .collect()
}

fn request_object(keys: &Keys, request: &Request) -> Object {
    let object = Object::new();
    let headers = header_pairs(
        request
            .headers
            .iter()
            .map(|(name, value)| (*name, &**value)),
    );
    let fields = [
        (&keys.method, JsValue::from_str(request.method.as_str())),
        (&keys.url, JsValue::from_str(request.url.as_str())),
        (&keys.headers, headers.into()),
        (&keys.retryable, JsValue::from_bool(request.retryable)),
        (&keys.status_only, JsValue::from_bool(request.status_only)),
    ];
    for (key, value) in fields {
        // setting a property on a fresh object cannot fail
        let _ = Reflect::set(&object, key, &value);
    }
    if let Some(body) = request.body.as_ref() {
        let _ = Reflect::set(&object, &keys.body, &Uint8Array::from(&body[..]));
    }
    object
}

/// a platform's `{ status, body }` as a response
fn response_of(keys: &Keys, answer: &JsValue) -> Result<Response, JsFailure> {
    let status = field(answer, &keys.status)
        .and_then(|status| status.as_f64())
        .and_then(|status| u16::try_from(float_to_u64(status)).ok())
        .ok_or_else(|| JsFailure::new("the platform answered without a status"))?;
    let body = field(answer, &keys.body)
        .and_then(|body| body.dyn_into::<Uint8Array>().ok())
        .map_or_default(|body| bytes_of(&body));
    Ok(Response::new(status, body))
}

/// a platform's `{ status, body, sha256 }` as a hashed response
fn hashed_response_of(keys: &Keys, answer: &JsValue) -> Result<HashedResponse, JsFailure> {
    let sha256 = hash_of(keys, answer)?
        .ok_or_else(|| JsFailure::new("the platform answered without a sha256"))?;
    Ok(HashedResponse::new(response_of(keys, answer)?, sha256))
}

/// one entry of a settled batch, as a hashed response or a failure
fn settled_of(keys: &Keys, settled: &JsValue) -> Result<HashedResponse, JsFailure> {
    match Reflect::get(settled, &keys.value) {
        Ok(value) if !value.is_undefined() => hashed_response_of(keys, &value),
        _ => Err(Reflect::get(settled, &keys.reason).map_or_else(
            |_| JsFailure::new("the platform settled a request as neither answer nor failure"),
            JsFailure::from,
        )),
    }
}

fn hash_of(keys: &Keys, answer: &JsValue) -> Result<Option<FileHash>, JsFailure> {
    field(answer, &keys.sha256)
        .and_then(|value| value.as_string())
        .map(|hex| {
            FileHash::parse(&hex).map_err(|_| JsFailure::new("the platform's sha256 is not a hash"))
        })
        .transpose()
}

fn size_of(keys: &Keys, answer: &JsValue) -> u64 {
    field(answer, &keys.size)
        .and_then(|value| value.as_f64())
        .map_or(0, float_to_u64)
}

/// a platform's `{ sha256, crc32c, size }` as hashes
fn hashes_of(keys: &Keys, answer: &JsValue) -> Result<BodyHashes, JsFailure> {
    let sha256 = hash_of(keys, answer)?
        .ok_or_else(|| JsFailure::new("the platform hashed a body without a sha256"))?;
    let crc32c = field(answer, &keys.crc32c)
        .and_then(|value| value.as_f64())
        .and_then(|value| u32::try_from(float_to_u64(value)).ok())
        .ok_or_else(|| JsFailure::new("the platform hashed a body without a crc32c"))?;
    Ok(BodyHashes::new(sha256, crc32c, size_of(keys, answer)))
}

fn source_value(source: Body<'_, JsValue>) -> JsValue {
    match source {
        Body::Stored(hash) => JsValue::from_str(&hash.to_string()),
        Body::Given(body) => body.clone(),
    }
}

fn hash_list<'hash>(hashes: impl Iterator<Item = &'hash FileHash>) -> Array {
    hashes
        .map(|hash| JsValue::from_str(&hash.to_string()))
        .collect()
}

/// [`Platform`] over the supplied [`PlatformObject`]
#[derive(Debug, Clone)]
pub struct JsPlatform {
    object: PlatformObject,
    store: JsStore,
    state: JsState,
    max_batch: NonZeroUsize,
}

impl JsPlatform {
    /// create a platform that calls into `object`
    ///
    /// # Errors
    /// A `TypeError` if reading `object`'s store or state throws or gives no object, or if
    /// its `maxBatch` is there and is not a whole number of at least one.
    pub fn new(object: PlatformObject) -> Result<Self, JsValue> {
        let max_batch = max_batch_of(&object)
            .ok_or_else(|| failure("TypeError", "the platform's maxBatch is not a count"))?;
        let store = match object.store() {
            Ok(store) if store.is_object() => store.unchecked_into(),
            _ => return Err(failure("TypeError", "the platform has no store")),
        };
        let state = match object.state() {
            Ok(state) if state.is_object() => state.unchecked_into(),
            _ => return Err(failure("TypeError", "the platform has no state store")),
        };
        Ok(Self {
            object,
            store,
            state,
            max_batch,
        })
    }
}

/// the batch size `object` states, the default if it states none, or `None` if it is
/// invalid
fn max_batch_of(object: &PlatformObject) -> Option<NonZeroUsize> {
    let stated = object.max_batch().ok()?;
    if stated.is_undefined() || stated.is_null() {
        Some(DEFAULT_MAX_BATCH)
    } else {
        let count = stated.as_f64().filter(|count| count.fract() == 0.0)?;
        NonZeroUsize::new(usize::try_from(float_to_u64(count)).unwrap_or(usize::MAX))
    }
}

/// a download's controller, aborted if the download is dropped before it settles
struct AbortOnDrop(Option<AbortController>);

impl Drop for AbortOnDrop {
    fn drop(&mut self) {
        if let Some(controller) = self.0.take() {
            controller.abort();
        }
    }
}

/// a guard that closes the socket of a `connect` the core stopped waiting for
struct Unclaimed(Option<Promise>);

impl Drop for Unclaimed {
    fn drop(&mut self) {
        let Some(opening) = self.0.take() else {
            return;
        };
        let close = Closure::once_into_js(|opened: JsValue| {
            if is_socket(&opened) {
                let _ = JsSocket::close(opened.unchecked_ref());
            }
        });
        // a second handler, so a connect that fails is not an unhandled rejection
        let ignore = Closure::once_into_js(|_: JsValue| {});
        if let Ok(then) = Reflect::get(&opening, &JsValue::from_str("then"))
            && let Ok(then) = then.dyn_into::<Function>()
        {
            let _ = then.call2(&opening, &close, &ignore);
        }
    }
}

fn is_socket(value: &JsValue) -> bool {
    KEYS.with(|keys| field(value, &keys.receive).is_some_and(|receive| receive.is_function()))
}

impl Platform for JsPlatform {
    type Error = JsFailure;
    type Body = JsValue;
    type Socket = JsSocket;
    type Store = JsStore;
    type State = JsState;

    async fn send_many(&self, requests: &[Request]) -> Vec<Result<HashedResponse, JsFailure>> {
        let batch: Array = KEYS.with(|keys| {
            requests
                .iter()
                .map(|request| request_object(keys, request))
                .collect()
        });
        let settled = settle(self.object.send_many(batch))
            .await
            .and_then(|answers| {
                answers
                    .dyn_into::<Array>()
                    .map_err(|_| JsFailure::new("the platform answered a batch without a list"))
            });
        match settled {
            Ok(answers) => KEYS.with(|keys| {
                answers
                    .iter()
                    .map(|answer| settled_of(keys, &answer))
                    .collect()
            }),
            Err(failure) => requests.iter().map(|_| Err(failure.clone())).collect(),
        }
    }

    async fn upload(
        &self,
        request: &Request,
        body: Body<'_, JsValue>,
    ) -> Result<Response, BodyFailure<JsFailure>> {
        let sent = KEYS.with(|keys| request_object(keys, request));
        let answer = settle(self.object.upload(&sent, &source_value(body)))
            .await
            .map_err(JsFailure::of_body)?;
        KEYS.with(|keys| response_of(keys, &answer))
            .map_err(BodyFailure::Platform)
    }

    async fn download(
        &self,
        request: &Request,
        received: &Received,
    ) -> Result<Downloaded, JsFailure> {
        let sent = KEYS.with(|keys| request_object(keys, request));
        let reporting = received.clone();
        // held until the download settles, after which the platform does not call it
        let report = Closure::<dyn FnMut(f64)>::new(move |bytes: f64| {
            reporting.report(float_to_u64(bytes));
        });
        let controller = AbortController::new();
        let signal = controller.signal();
        let mut stopping = AbortOnDrop(Some(controller));
        let answer = settle(
            self.object
                .download(&sent, report.as_ref().unchecked_ref(), &signal),
        )
        .await;
        stopping.0 = None;
        let answer = answer?;
        KEYS.with(|keys| match hash_of(keys, &answer)? {
            Some(sha256) => Ok(Downloaded::Stored {
                size: size_of(keys, &answer),
                sha256,
            }),
            None => response_of(keys, &answer).map(Downloaded::Refused),
        })
    }

    async fn hash(&self, body: Body<'_, JsValue>) -> Result<BodyHashes, BodyFailure<JsFailure>> {
        let answer = settle(self.object.hash(&source_value(body)))
            .await
            .map_err(JsFailure::of_body)?;
        KEYS.with(|keys| hashes_of(keys, &answer))
            .map_err(BodyFailure::Platform)
    }

    async fn keep(&self, body: &JsValue) -> Result<BodyHashes, JsFailure> {
        let answer = settle(self.object.keep(body)).await?;
        KEYS.with(|keys| hashes_of(keys, &answer))
    }

    async fn connect(&self, request: &Request) -> Result<Handshake<JsSocket>, JsFailure> {
        let sent = KEYS.with(|keys| request_object(keys, request));
        let opening = self.object.connect(&sent).map_err(JsFailure::from)?;
        let mut unclaimed = Unclaimed(Some(opening.clone()));
        let answer = JsFuture::from(opening).await;
        unclaimed.0 = None;
        let answer = answer.map_err(JsFailure::from)?;
        if is_socket(&answer) {
            Ok(Handshake::Open(answer.unchecked_into()))
        } else {
            KEYS.with(|keys| response_of(keys, &answer).map(Handshake::Refused))
        }
    }

    fn store(&self) -> &JsStore {
        &self.store
    }

    fn state(&self) -> &JsState {
        &self.state
    }

    fn max_batch(&self) -> NonZeroUsize {
        self.max_batch
    }

    async fn sleep(&self, duration: Duration) {
        if duration == Duration::MAX {
            std::future::pending::<()>().await;
        }
        let mut left = duration.as_secs_f64() * 1_000.0;
        loop {
            // `setTimeout` fires at once for a delay past this
            let step = left.min(MAX_TIMER_MILLIS);
            let timer = Promise::new(&mut |resolve, _| {
                set_timeout(&resolve, step);
            });
            // a timer does not fail, and a sleep has nothing to report if one somehow did
            let _ = JsFuture::from(timer).await;
            left -= step;
            if left <= 0.0 {
                break;
            }
        }
    }
}

/// a list of byte arrays, each copied out
fn byte_list(value: JsValue, what: &str) -> Result<Vec<Bytes>, JsFailure> {
    value
        .dyn_into::<Array>()
        .map_err(|_| JsFailure::new(format!("the state store's {what} are not a list")))?
        .iter()
        .map(|record| {
            record
                .dyn_into::<Uint8Array>()
                .map(|bytes| bytes_of(&bytes))
                .map_err(|_| {
                    JsFailure::new(format!("one of the state store's {what} is not bytes"))
                })
        })
        .collect()
}

impl StateStore for JsState {
    type Error = JsFailure;

    async fn append(&self, records: &[Bytes]) -> Result<(), JsFailure> {
        let list: Array = records
            .iter()
            .map(|record| JsValue::from(Uint8Array::from(&record[..])))
            .collect();
        settle(Self::append(self, list)).await.map(|_| ())
    }

    async fn replace(&self, snapshot: Bytes) -> Result<(), JsFailure> {
        settle(Self::replace(self, Uint8Array::from(&snapshot[..])))
            .await
            .map(|_| ())
    }

    async fn load(&self) -> Result<SavedState, JsFailure> {
        let saved = settle(Self::load(self)).await?;
        let (snapshot, records) =
            KEYS.with(|keys| (field(&saved, &keys.snapshot), field(&saved, &keys.records)));
        let snapshot = snapshot
            .map(|snapshot| {
                snapshot
                    .dyn_into::<Uint8Array>()
                    .map(|bytes| bytes_of(&bytes))
                    .map_err(|_| JsFailure::new("the state store's snapshot is not bytes"))
            })
            .transpose()?;
        let records = match records {
            Some(records) => byte_list(records, "records")?,
            None => Vec::new(),
        };
        Ok(SavedState::new(snapshot, records))
    }

    async fn clear(&self) -> Result<(), JsFailure> {
        settle(Self::clear(self)).await.map(|_| ())
    }
}

impl Store for JsStore {
    type Error = JsFailure;

    async fn has(&self, hashes: &[FileHash]) -> Result<Vec<bool>, JsFailure> {
        let held = settle(Self::has(self, hash_list(hashes.iter()))).await?;
        let held: Array = held
            .dyn_into()
            .map_err(|_| JsFailure::new("the store answered a batch without a list"))?;
        Ok(held.iter().map(|value| value.is_truthy()).collect())
    }

    async fn get(&self, hash: FileHash) -> Result<Option<Bytes>, JsFailure> {
        let found = settle(Self::get(self, &hash.to_string())).await?;
        if found.is_undefined() || found.is_null() {
            Ok(None)
        } else {
            let bytes = found
                .dyn_into::<Uint8Array>()
                .map_err(|_| JsFailure::new("the store returned something other than bytes"))?;
            Ok(Some(bytes_of(&bytes)))
        }
    }

    async fn put(&self, blobs: &[Blob]) -> Result<(), JsFailure> {
        let pairs: Array = blobs
            .iter()
            .map(|blob| {
                Array::of2(
                    &JsValue::from_str(&blob.hash().to_string()),
                    &Uint8Array::from(&blob.bytes()[..]),
                )
            })
            .collect();
        settle(Self::put(self, pairs)).await.map(|_| ())
    }

    async fn retain(&self, keep: &HashSet<FileHash>) -> Result<(), JsFailure> {
        settle(Self::retain(self, hash_list(keep.iter())))
            .await
            .map(|_| ())
    }
}

impl Socket for JsSocket {
    type Error = JsFailure;

    async fn receive(&mut self) -> Result<Frame, JsFailure> {
        let message = settle(Self::receive(self)).await?;
        if let Some(text) = message.as_string() {
            Ok(Frame::Text(text))
        } else if message.is_undefined() || message.is_null() {
            Ok(Frame::Closed)
        } else {
            message
                .dyn_into::<Uint8Array>()
                .map(|bytes| Frame::Binary(bytes.to_vec().into()))
                .map_err(|_| JsFailure::new("the socket gave something other than a message"))
        }
    }

    async fn close(&mut self) {
        if let Ok(closing) = Self::close(self)
            && let Ok(promise) = closing.dyn_into::<Promise>()
        {
            let _ = JsFuture::from(promise).await;
        }
    }
}

/// a JavaScript number as an unsigned integer, with negative and `NaN` read as zero
#[expect(
    clippy::cast_possible_truncation,
    clippy::cast_sign_loss,
    reason = "`as` from a float saturates, which is the clamp wanted here"
)]
pub(crate) const fn float_to_u64(value: f64) -> u64 {
    value as u64
}

/// the time now, in milliseconds since the epoch, as `Date.now()` gives it, so a test that
/// fakes `Date` fakes the core's clock
fn now_millis() -> u64 {
    float_to_u64(js_sys::Date::now())
}

/// `bytes` filled from `crypto.getRandomValues`
#[expect(
    clippy::expect_used,
    reason = "a runtime without randomness can mint no ids, and the core's hook has no error"
)]
fn fill_random(bytes: &mut [u8]) {
    getrandom::fill(bytes).expect("the runtime has crypto.getRandomValues");
}

rmapi::define_platform! {
    clock => now_millis,
    rand => fill_random,
}

/// the crc32c of `crc`'s bytes followed by `bytes`, to hash a body in chunks
#[wasm_bindgen(js_name = crc32cAppend)]
#[must_use]
pub fn crc32c_append(crc: u32, bytes: &[u8]) -> u32 {
    crc32c::crc32c_append(crc, bytes)
}
