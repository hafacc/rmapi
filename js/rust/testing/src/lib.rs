//! the in-memory reMarkable cloud of [`rmapi::testing`], for `rmapi-js/testing` and the
//! benchmarks
//!
//! A platform's requests cross as the `PlatformRequest` objects it is handed, and the answers
//! as `PlatformResponse` objects, so the cloud stands in for the network under any platform.
//! It is a module of its own, apart from `rmapi-wasm`'s: the two share no Rust state, since a
//! client reaches the cloud only through its platform's requests and sockets.

#![forbid(unsafe_code)]

use event_listener::Event;
use futures_util::future::{Either, select};
use js_sys::{Array, Object, Promise, Reflect, Uint8Array};
use rmapi::platform::{Frame, Handshake, Method, Request, Response, Socket as _};
use rmapi::testing::{self, CloudError, CloudOptions, NotebookPage, Unreachable};
use rmapi::{Bytes, FileHash, ItemKind, PageId, Parent};
use serde::de::DeserializeOwned;
use serde::{Deserialize, Serialize};
use std::cell::{Cell, RefCell};
use std::collections::HashSet;
use std::fmt::{self, Debug, Formatter};
use std::pin::pin;
use std::rc::Rc;
use std::sync::Arc;
use wasm_bindgen::prelude::*;
use wasm_bindgen_futures::future_to_promise;

#[wasm_bindgen(typescript_custom_section)]
const TESTING: &str = r#"
import type { PlatformRequest, PlatformResponse } from "../wasm/rmapi_wasm.js";

/** how a fake cloud is made */
export interface CloudOptions {
  /** the device its device token names */
  deviceId?: string;
  /** the account every token it issues names */
  accountId?: string;
  /** whether it logs requests and refuses what the account refuses */
  checks?: boolean;
}

/** one item of a fake cloud, as its root index and `.metadata` say */
export interface CloudItem {
  /** the name the root index lists it under, its id */
  id: string;
  /** the hash of its index */
  hash: string;
  /** its name, empty if its `.metadata` is missing or unreadable */
  name: string;
  /** its kind, absent if its `.metadata` is missing or unreadable */
  kind?: "document" | "folder" | "template";
  /** its folder, absent if its `.metadata` is missing or unreadable */
  parent?: string;
  /** whether its `.metadata` says it is deleted */
  deleted: boolean;
}

/** how many requests of each kind a fake cloud was sent */
export interface Traffic {
  /** every request */
  requests: number;
  /** reads of the root pointer */
  rootReads: number;
  /** writes of the root pointer */
  rootWrites: number;
  /** reads of a blob */
  blobReads: number;
  /** writes of a blob */
  blobWrites: number;
  /** bytes of blob bodies answered */
  blobBytesRead: number;
  /** session tokens asked for */
  sessionFetches: number;
  /** uploads to the ingestion endpoint */
  ingests: number;
  /** notification sockets opened */
  socketsOpened: number;
}

/** one request a fake cloud was sent */
export interface LoggedRequest {
  /** the method */
  method: "GET" | "PUT" | "POST";
  /** the full url */
  url: string;
  /** the headers, each a name and a value */
  headers: [string, string][];
  /** the body, empty for none */
  body: Uint8Array;
  /** the status answered, absent for a request that failed at the transport */
  status?: number;
}

/** the hosts a fake cloud answers at, as a client's options name them */
export interface CloudHosts {
  /** the auth host */
  authHost: string;
  /** the storage host */
  rawHost: string;
  /** the ingestion host */
  uploadHost: string;
}

/** one page of a seeded notebook */
export interface NotebookPage {
  /** the page's id */
  id: string;
  /** its `.rm` file, absent for a page never drawn on */
  rm?: Uint8Array;
}
"#;

/// a `TypeError` for an argument JavaScript's types could not rule out
fn type_error(message: &str) -> JsValue {
    js_sys::TypeError::new(message).into()
}

/// `value` as a plain object
fn to_js<T: Serialize + ?Sized>(value: &T) -> Result<JsValue, JsValue> {
    value
        .serialize(&serde_wasm_bindgen::Serializer::json_compatible())
        .map_err(|error| type_error(&error.to_string()))
}

/// a plain object read as `T`
fn from_js<T: DeserializeOwned>(value: JsValue) -> Result<T, JsValue> {
    serde_wasm_bindgen::from_value(value).map_err(|error| type_error(&error.to_string()))
}

fn file_hash(hash: &str) -> Result<FileHash, JsValue> {
    FileHash::parse(hash).map_err(|error| type_error(&error.to_string()))
}

fn page_id(id: &str) -> Result<PageId, JsValue> {
    PageId::parse(id).map_err(|error| type_error(&error.to_string()))
}

const fn kind_name(kind: ItemKind) -> &'static str {
    match kind {
        ItemKind::Document => "document",
        ItemKind::Folder => "folder",
        _ => "template",
    }
}

/// a JavaScript number as an unsigned integer, with negative and `NaN` read as zero
#[expect(
    clippy::cast_possible_truncation,
    clippy::cast_sign_loss,
    reason = "`as` from a float saturates, which is the clamp wanted here"
)]
const fn float_to_u64(value: f64) -> u64 {
    value as u64
}

/// the property names read and written here
struct Keys {
    method: JsValue,
    url: JsValue,
    headers: JsValue,
    body: JsValue,
    retryable: JsValue,
    status_only: JsValue,
    status: JsValue,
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
        }
    }
}

thread_local! {
    static KEYS: Keys = Keys::new();
}

/// the property `key` of `value`, unless it is missing, `undefined` or `null`
fn field(value: &JsValue, key: &JsValue) -> Option<JsValue> {
    Reflect::get(value, key)
        .ok()
        .filter(|found| !found.is_undefined() && !found.is_null())
}

fn bytes_of(value: &Uint8Array) -> Bytes {
    Bytes::from(value.to_vec())
}

fn header_pairs<'pair>(headers: impl Iterator<Item = (&'pair str, &'pair str)>) -> Array {
    headers
        .map(|(name, value)| Array::of2(&JsValue::from_str(name), &JsValue::from_str(value)))
        .collect()
}

/// a flag raised once, which any number of futures wait on
#[derive(Default)]
struct Signal {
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
    fn raise(&self) {
        self.raised.set(true);
        self.event.notify(usize::MAX);
    }

    const fn is_raised(&self) -> bool {
        self.raised.get()
    }

    async fn raised(&self) {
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
async fn unless_raised<F: Future>(work: F, signal: &Signal) -> Option<F::Output> {
    match select(pin!(work), pin!(signal.raised())).await {
        Either::Left((done, _)) => Some(done),
        Either::Right(_) => None,
    }
}

#[derive(Default, Deserialize)]
#[serde(rename_all = "camelCase", default)]
struct OptionsInput {
    device_id: Option<String>,
    account_id: Option<String>,
    checks: Option<bool>,
}

#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
struct ItemOut {
    id: String,
    hash: String,
    name: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    kind: Option<&'static str>,
    #[serde(skip_serializing_if = "Option::is_none")]
    parent: Option<String>,
    deleted: bool,
}

impl ItemOut {
    fn of(item: testing::CloudItem) -> Self {
        Self {
            hash: item.hash.to_string(),
            kind: item.kind.map(kind_name),
            parent: item.parent.map(|parent| parent.to_string()),
            deleted: item.deleted,
            name: item.name,
            id: item.id,
        }
    }
}

#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
struct TrafficOut {
    requests: u64,
    root_reads: u64,
    root_writes: u64,
    blob_reads: u64,
    blob_writes: u64,
    blob_bytes_read: u64,
    session_fetches: u64,
    ingests: u64,
    sockets_opened: u64,
}

#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
#[expect(clippy::struct_field_names, reason = "the names of a client's options")]
struct HostsOut {
    auth_host: &'static str,
    raw_host: &'static str,
    upload_host: &'static str,
}

thread_local! {
    /// every header name a request has carried in, each kept for good, since the core's
    /// requests name headers by `&'static str`; a test sends only a handful
    static HEADER_NAMES: RefCell<HashSet<&'static str>> = RefCell::default();
}

fn header_name(name: &str) -> &'static str {
    HEADER_NAMES.with(|names| {
        let mut names = names.borrow_mut();
        if let Some(&held) = names.get(name) {
            held
        } else {
            let kept: &'static str = Box::leak(name.to_owned().into_boxed_str());
            names.insert(kept);
            kept
        }
    })
}

fn method_of(name: &str) -> Result<Method, JsValue> {
    match name {
        "GET" => Ok(Method::Get),
        "PUT" => Ok(Method::Put),
        "POST" => Ok(Method::Post),
        _ => Err(type_error("a request's method is GET, PUT or POST")),
    }
}

/// a `PlatformRequest` as a request
fn request_of(keys: &Keys, value: &JsValue) -> Result<Request, JsValue> {
    let text = |key: &JsValue, what: &str| {
        field(value, key)
            .and_then(|found| found.as_string())
            .ok_or_else(|| type_error(&format!("a request has no {what}")))
    };
    let method = method_of(&text(&keys.method, "method")?)?;
    let url = text(&keys.url, "url")?;
    let headers = match field(value, &keys.headers) {
        Some(listed) => listed
            .dyn_into::<Array>()
            .map_err(|_| type_error("a request's headers are not a list"))?
            .iter()
            .map(|pair| {
                let pair: Array = pair
                    .dyn_into()
                    .map_err(|_| type_error("a request's header is not a pair"))?;
                match (pair.get(0).as_string(), pair.get(1).as_string()) {
                    (Some(name), Some(header)) => Ok((header_name(&name), Arc::from(header))),
                    _ => Err(type_error("a request's header is not two strings")),
                }
            })
            .collect::<Result<Vec<_>, JsValue>>()?,
        None => Vec::new(),
    };
    let body = field(value, &keys.body)
        .map(|body| {
            body.dyn_into::<Uint8Array>()
                .map(|bytes| bytes_of(&bytes))
                .map_err(|_| type_error("a request's body is not bytes"))
        })
        .transpose()?;
    let mut request = Request::new(method, url, headers, body);
    request.retryable = field(value, &keys.retryable).is_some_and(|flag| flag.is_truthy());
    request.status_only = field(value, &keys.status_only).is_some_and(|flag| flag.is_truthy());
    Ok(request)
}

/// a response as a `PlatformResponse`
fn response_object(keys: &Keys, response: &Response) -> JsValue {
    let object = Object::new();
    // setting a property on a fresh object cannot fail
    let _ = Reflect::set(&object, &keys.status, &JsValue::from(response.status));
    let _ = Reflect::set(&object, &keys.body, &Uint8Array::from(&response.body[..]));
    object.into()
}

fn unreachable_error(unreachable: Unreachable) -> JsValue {
    js_sys::TypeError::new(&unreachable.to_string()).into()
}

fn cloud_error(error: CloudError) -> JsValue {
    js_sys::Error::new(&error.to_string()).into()
}

fn parent_of(parent: &str) -> Result<Parent, JsValue> {
    Parent::parse(parent).map_err(|error| type_error(&error.to_string()))
}

fn bytes_or_undefined(bytes: Option<Vec<u8>>) -> JsValue {
    bytes.map_or(JsValue::UNDEFINED, |bytes| {
        Uint8Array::from(&bytes[..]).into()
    })
}

/// the hosts the cloud answers at, as a client's options name them
///
/// # Errors
/// Never in practice: only if the hosts cannot be made a plain object.
#[wasm_bindgen(js_name = testingHosts, unchecked_return_type = "CloudHosts")]
pub fn testing_hosts() -> Result<JsValue, JsValue> {
    to_js(&HostsOut {
        auth_host: testing::AUTH_HOST,
        raw_host: testing::RAW_HOST,
        upload_host: testing::UPLOAD_HOST,
    })
}

#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
struct DefaultsOut {
    device_id: &'static str,
    account_id: &'static str,
    checks: bool,
}

/// the options a cloud is made with where none are given
///
/// # Errors
/// Never in practice: only if the options cannot be made a plain object.
#[wasm_bindgen(js_name = testingDefaults, unchecked_return_type = "Required<CloudOptions>")]
pub fn testing_defaults() -> Result<JsValue, JsValue> {
    let defaults = CloudOptions::default();
    to_js(&DefaultsOut {
        device_id: defaults.device_id,
        account_id: defaults.account_id,
        checks: defaults.checks,
    })
}

/// a device token, an unsigned jwt naming `device` and `account`
#[wasm_bindgen(js_name = testingDeviceToken)]
#[must_use]
pub fn testing_device_token(device: &str, account: &str) -> String {
    testing::device_token(device, account)
}

/// a session token, an unsigned jwt naming `device`
#[wasm_bindgen(js_name = testingSessionToken)]
#[must_use]
pub fn testing_session_token(device: &str) -> String {
    testing::session_token(device)
}

/// the `x-goog-hash` header a blob write of `bytes` carries
#[wasm_bindgen(js_name = testingChecksumHeader)]
#[must_use]
pub fn testing_checksum_header(bytes: &[u8]) -> String {
    testing::checksum_header(bytes)
}

/// when every seeded item was made and last changed, in epoch milliseconds
#[wasm_bindgen(js_name = testingSeededAt)]
#[must_use]
#[expect(
    clippy::missing_const_for_fn,
    reason = "wasm-bindgen exports no const fn"
)]
pub fn testing_seeded_at() -> u64 {
    testing::SEEDED_AT
}

/// an in-memory reMarkable account
#[wasm_bindgen]
#[derive(Debug, Clone)]
pub struct FakeCloud {
    cloud: testing::FakeCloud,
}

#[wasm_bindgen]
impl FakeCloud {
    /// an empty account
    ///
    /// # Errors
    /// A `TypeError` if `options` is not a `CloudOptions`.
    #[wasm_bindgen(constructor)]
    pub fn new(
        #[wasm_bindgen(unchecked_param_type = "CloudOptions | undefined")] options: JsValue,
    ) -> Result<Self, JsValue> {
        let input: OptionsInput = if options.is_undefined() || options.is_null() {
            OptionsInput::default()
        } else {
            from_js(options)?
        };
        let defaults = CloudOptions::default();
        let options = CloudOptions {
            device_id: input.device_id.as_deref().unwrap_or(defaults.device_id),
            account_id: input.account_id.as_deref().unwrap_or(defaults.account_id),
            checks: input.checks.unwrap_or(defaults.checks),
        };
        Ok(Self {
            cloud: testing::FakeCloud::new(&options),
        })
    }

    /// the device this cloud's device token names
    #[wasm_bindgen(getter, js_name = deviceId)]
    #[must_use]
    pub fn device_id(&self) -> String {
        self.cloud.device_id().to_owned()
    }

    /// the account every token this cloud issues names
    #[wasm_bindgen(getter, js_name = accountId)]
    #[must_use]
    pub fn account_id(&self) -> String {
        self.cloud.account_id().to_owned()
    }

    /// the token of the device `deviceId`, as registering returns it
    #[wasm_bindgen(getter, js_name = deviceToken)]
    #[must_use]
    pub fn device_token(&self) -> String {
        self.cloud.device_token().to_owned()
    }

    /// a new item id, minted in order
    #[wasm_bindgen(js_name = newItemId)]
    #[must_use]
    pub fn new_item_id(&self) -> String {
        self.cloud.new_item_id().to_string()
    }

    /// a new page id, minted in order
    #[wasm_bindgen(js_name = newPageId)]
    #[must_use]
    pub fn new_page_id(&self) -> String {
        self.cloud.new_page_id().to_string()
    }

    /// items to add as another device would, written in one root write by `put`
    #[must_use]
    pub fn seeding(&self) -> Seeding {
        Seeding {
            seeding: self.cloud.seeding(),
        }
    }

    /// the hash of the root index
    #[wasm_bindgen(getter, js_name = rootHash)]
    #[must_use]
    pub fn root_hash(&self) -> String {
        self.cloud.root_hash().to_string()
    }

    /// the account's generation
    #[wasm_bindgen(getter)]
    #[must_use]
    pub fn generation(&self) -> u64 {
        self.cloud.generation()
    }

    /// every item the root index lists, in the order of their ids
    ///
    /// # Errors
    /// Never in practice: only if an item cannot be made a plain object.
    #[wasm_bindgen(unchecked_return_type = "CloudItem[]")]
    pub fn items(&self) -> Result<JsValue, JsValue> {
        let items: Vec<ItemOut> = self.cloud.items().into_iter().map(ItemOut::of).collect();
        to_js(&items)
    }

    /// the item listed as `id`, or `undefined`
    ///
    /// # Errors
    /// Never in practice: only if the item cannot be made a plain object.
    #[wasm_bindgen(unchecked_return_type = "CloudItem | undefined")]
    pub fn item(&self, id: &str) -> Result<JsValue, JsValue> {
        match self.cloud.item(id) {
            Some(item) => to_js(&ItemOut::of(item)),
            None => Ok(JsValue::UNDEFINED),
        }
    }

    /// the names of the item `id`'s files, as its index lists them
    #[wasm_bindgen(js_name = fileNames)]
    #[must_use]
    pub fn file_names(&self, id: &str) -> Vec<String> {
        self.cloud.file_names(id)
    }

    /// the item `id`'s file named `name` in full, or `undefined`
    #[wasm_bindgen(unchecked_return_type = "Uint8Array | undefined")]
    #[must_use]
    pub fn file(&self, id: &str, name: &str) -> JsValue {
        bytes_or_undefined(self.cloud.file(id, name))
    }

    /// the blob stored under `hash`, or `undefined`
    ///
    /// # Errors
    /// A `TypeError` if `hash` is not a hash.
    #[wasm_bindgen(unchecked_return_type = "Uint8Array | undefined")]
    pub fn blob(&self, hash: &str) -> Result<JsValue, JsValue> {
        Ok(bytes_or_undefined(self.cloud.blob(file_hash(hash)?)))
    }

    /// whether every blob the account's indexes name is stored
    #[wasm_bindgen(js_name = isWhole)]
    #[must_use]
    pub fn is_whole(&self) -> bool {
        self.cloud.is_whole()
    }

    /// write the item `id`'s file `name` as another device would, giving the hash of its new
    /// index
    ///
    /// # Errors
    /// An `Error` if the account has no item `id` or cannot read its index.
    #[wasm_bindgen(js_name = writeFile)]
    pub fn write_file(&self, id: &str, name: &str, bytes: &[u8]) -> Result<String, JsValue> {
        self.cloud
            .write_file(id, name, bytes)
            .map(|hash| hash.to_string())
            .map_err(cloud_error)
    }

    /// drop the item `id`'s file `name`, giving the hash of its new index
    ///
    /// # Errors
    /// An `Error` if the account has no item `id` or cannot read its index.
    #[wasm_bindgen(js_name = removeFile)]
    pub fn remove_file(&self, id: &str, name: &str) -> Result<String, JsValue> {
        self.cloud
            .remove_file(id, name)
            .map(|hash| hash.to_string())
            .map_err(cloud_error)
    }

    /// remove the item `id` from the root index, as a purge by another device does
    #[wasm_bindgen(js_name = removeItem)]
    pub fn remove_item(&self, id: &str) {
        self.cloud.remove_item(id);
    }

    /// the item `id`'s `.metadata` to edit and put back, or `undefined`
    #[wasm_bindgen(js_name = metadataEdit)]
    #[must_use]
    pub fn metadata_edit(&self, id: &str) -> Option<MetadataEdit> {
        self.cloud
            .metadata_edit(id)
            .map(|edit| MetadataEdit { edit })
    }

    /// forget every blob larger than `bytes`
    #[wasm_bindgen(js_name = forgetBlobsOver)]
    pub fn forget_blobs_over(&self, bytes: f64) {
        self.cloud.forget_blobs_over(float_to_u64(bytes));
    }

    /// how many requests of each kind the cloud was sent
    ///
    /// # Errors
    /// Never in practice: only if a count is past `Number.MAX_SAFE_INTEGER`.
    #[wasm_bindgen(unchecked_return_type = "Traffic")]
    pub fn traffic(&self) -> Result<JsValue, JsValue> {
        let traffic = self.cloud.traffic();
        to_js(&TrafficOut {
            requests: traffic.requests,
            root_reads: traffic.root_reads,
            root_writes: traffic.root_writes,
            blob_reads: traffic.blob_reads,
            blob_writes: traffic.blob_writes,
            blob_bytes_read: traffic.blob_bytes_read,
            session_fetches: traffic.session_fetches,
            ingests: traffic.ingests,
            sockets_opened: traffic.sockets_opened,
        })
    }

    /// every request the cloud was sent, in order, kept only with checks on
    #[wasm_bindgen(unchecked_return_type = "LoggedRequest[]")]
    #[must_use]
    pub fn requests(&self) -> Array {
        KEYS.with(|keys| {
            self.cloud
                .requests()
                .iter()
                .map(|logged| {
                    let object = Object::new();
                    let headers = header_pairs(
                        logged
                            .headers
                            .iter()
                            .map(|(name, value)| (name.as_str(), value.as_str())),
                    );
                    let fields = [
                        (&keys.method, JsValue::from_str(logged.method.as_str())),
                        (&keys.url, JsValue::from_str(&logged.url)),
                        (&keys.headers, headers.into()),
                        (&keys.body, Uint8Array::from(&logged.body[..]).into()),
                    ];
                    for (key, value) in fields {
                        // setting a property on a fresh object cannot fail
                        let _ = Reflect::set(&object, key, &value);
                    }
                    if let Some(status) = logged.status {
                        let _ = Reflect::set(&object, &keys.status, &JsValue::from(status));
                    }
                    JsValue::from(object)
                })
                .collect()
        })
    }

    /// forget the requests sent and their counts
    #[wasm_bindgen(js_name = resetTraffic)]
    pub fn reset_traffic(&self) {
        self.cloud.reset_traffic();
    }

    /// make the next `count` root writes lose, as though another device wrote first
    #[wasm_bindgen(js_name = stealRaces)]
    pub fn steal_races(&self, count: u32) {
        self.cloud.steal_races(count.into());
    }

    /// fail the next `count` requests at the transport before acting on them
    #[wasm_bindgen(js_name = dropRequests)]
    pub fn drop_requests(&self, count: u32) {
        self.cloud.drop_requests(count.into());
    }

    /// act on the next `count` requests and then fail each at the transport
    #[wasm_bindgen(js_name = loseAnswers)]
    pub fn lose_answers(&self, count: u32) {
        self.cloud.lose_answers(count.into());
    }

    /// fail every request and every socket at the transport, or stop
    #[wasm_bindgen(js_name = setOffline)]
    pub fn set_offline(&self, offline: bool) {
        self.cloud.set_offline(offline);
    }

    /// answer the next `count` requests with a 503, doing nothing
    #[wasm_bindgen(js_name = serverErrors)]
    pub fn server_errors(&self, count: u32) {
        self.cloud.server_errors(count.into());
    }

    /// answer the next `count` requests other than a token's with a 401
    #[wasm_bindgen(js_name = refuseSessions)]
    pub fn refuse_sessions(&self, count: u32) {
        self.cloud.refuse_sessions(count.into());
    }

    /// answer every request that carries the session token `token` with a 401
    #[wasm_bindgen(js_name = expireSession)]
    pub fn expire_session(&self, token: &str) {
        self.cloud.expire_session(token);
    }

    /// answer every request that carries a session token issued so far with a 401
    #[wasm_bindgen(js_name = expireAllSessions)]
    pub fn expire_all_sessions(&self) {
        self.cloud.expire_all_sessions();
    }

    /// answer every session fetch with a 401, as for a device token that was revoked
    #[wasm_bindgen(js_name = revokeDevice)]
    pub fn revoke_device(&self) {
        self.cloud.revoke_device();
    }

    /// answer the next `count` session fetches with a 503
    #[wasm_bindgen(js_name = busyAuth)]
    pub fn busy_auth(&self, count: u32) {
        self.cloud.busy_auth(count.into());
    }

    /// answer the next `count` root reads with the root before the latest move
    #[wasm_bindgen(js_name = serveStaleRoots)]
    pub fn serve_stale_roots(&self, count: u32) {
        self.cloud.serve_stale_roots(count.into());
    }

    /// answer the next `count` blob reads with only the first half of the blob
    #[wasm_bindgen(js_name = truncateReads)]
    pub fn truncate_reads(&self, count: u32) {
        self.cloud.truncate_reads(count.into());
    }

    /// answer every read of the blob `hash` with a 503
    ///
    /// # Errors
    /// A `TypeError` if `hash` is not a hash.
    #[wasm_bindgen(js_name = refuseReadsOf)]
    pub fn refuse_reads_of(&self, hash: &str) -> Result<(), JsValue> {
        self.cloud.refuse_reads_of(file_hash(hash)?);
        Ok(())
    }

    /// answer the reads of the blob `hash` again
    ///
    /// # Errors
    /// A `TypeError` if `hash` is not a hash.
    #[wasm_bindgen(js_name = allowReadsOf)]
    pub fn allow_reads_of(&self, hash: &str) -> Result<(), JsValue> {
        self.cloud.allow_reads_of(file_hash(hash)?);
        Ok(())
    }

    /// answer the next request with `status` and `body`, doing nothing; queued in order
    #[wasm_bindgen(js_name = answerNext)]
    pub fn answer_next(&self, status: u16, body: &[u8]) {
        self.cloud.answer_next(status, body);
    }

    /// whether a root write that asks to tell other devices sends a sync event
    #[wasm_bindgen(js_name = setNotifyOnRootWrite)]
    pub fn set_notify_on_root_write(&self, notify: bool) {
        self.cloud.set_notify_on_root_write(notify);
    }

    /// how many notification sockets are open
    #[wasm_bindgen(getter, js_name = openSockets)]
    #[must_use]
    pub fn open_sockets(&self) -> u64 {
        self.cloud.open_sockets()
    }

    /// the headers of every notification socket handshake, in order
    #[wasm_bindgen(unchecked_return_type = "[string, string][][]")]
    #[must_use]
    pub fn handshakes(&self) -> Array {
        self.cloud
            .handshakes()
            .iter()
            .map(|headers| {
                JsValue::from(header_pairs(
                    headers
                        .iter()
                        .map(|(name, value)| (name.as_str(), value.as_str())),
                ))
            })
            .collect()
    }

    /// tell every open notification socket that `device` sent `event`
    pub fn announce(&self, device: &str, event: &str) {
        self.cloud.announce(device, event);
    }

    /// close every open notification socket from the account's side
    #[wasm_bindgen(js_name = hangUp)]
    pub fn hang_up(&self) {
        self.cloud.hang_up();
    }

    /// answer one request as the network and the account would
    ///
    /// # Errors
    /// A `TypeError` if `request` is not a `PlatformRequest`, or where the request failed at
    /// the transport.
    #[wasm_bindgen(unchecked_return_type = "PlatformResponse")]
    pub fn answer(
        &self,
        #[wasm_bindgen(unchecked_param_type = "PlatformRequest")] request: &JsValue,
    ) -> Result<JsValue, JsValue> {
        KEYS.with(|keys| {
            let request = request_of(keys, request)?;
            let response = self.cloud.answer(&request).map_err(unreachable_error)?;
            Ok(response_object(keys, &response))
        })
    }

    /// open a notification socket, or give the response that refused it
    ///
    /// # Errors
    /// A `TypeError` if `request` is not a `PlatformRequest`, or while the cloud is offline.
    #[wasm_bindgen(unchecked_return_type = "CloudSocket | PlatformResponse")]
    pub fn connect(
        &self,
        #[wasm_bindgen(unchecked_param_type = "PlatformRequest")] request: &JsValue,
    ) -> Result<JsValue, JsValue> {
        KEYS.with(|keys| {
            let request = request_of(keys, request)?;
            match self.cloud.connect(&request).map_err(unreachable_error)? {
                Handshake::Open(socket) => Ok(CloudSocket {
                    socket: Rc::new(async_lock::Mutex::new(socket)),
                    closed: Rc::default(),
                }
                .into()),
                Handshake::Refused(response) => Ok(response_object(keys, &response)),
                _ => Err(type_error("the cloud answered a socket neither way")),
            }
        })
    }
}

/// items to add to a fake cloud as another device would, written in one root write by `put`
#[wasm_bindgen]
#[derive(Debug)]
pub struct Seeding {
    seeding: testing::Seeding,
}

/// a seeded notebook page's id and `.rm` file, copied out of JavaScript
type ReadPage = (PageId, Option<Vec<u8>>);

/// the pages of a seeded notebook, read out of their `NotebookPage` objects
fn notebook_pages(pages: &Array) -> Result<Vec<ReadPage>, JsValue> {
    let id_key = JsValue::from_str("id");
    let rm_key = JsValue::from_str("rm");
    pages
        .iter()
        .map(|page| {
            let id = field(&page, &id_key)
                .and_then(|id| id.as_string())
                .ok_or_else(|| type_error("a notebook page has no id"))?;
            let rm = field(&page, &rm_key)
                .map(|rm| {
                    rm.dyn_into::<Uint8Array>()
                        .map(|bytes| bytes.to_vec())
                        .map_err(|_| type_error("a notebook page's rm is not bytes"))
                })
                .transpose()?;
            Ok((page_id(&id)?, rm))
        })
        .collect()
}

/// a list of byte arrays, each copied out
fn byte_arrays(list: &Array, what: &str) -> Result<Vec<Vec<u8>>, JsValue> {
    list.iter()
        .map(|bytes| {
            bytes
                .dyn_into::<Uint8Array>()
                .map(|bytes| bytes.to_vec())
                .map_err(|_| type_error(&format!("{what} is not bytes")))
        })
        .collect()
}

#[wasm_bindgen]
impl Seeding {
    /// add a folder named `name` under `parent`: `""` for the root, `"trash"`, or a folder's id
    ///
    /// # Errors
    /// A `TypeError` if `parent` is none of these.
    pub fn folder(&mut self, id: &str, name: &str, parent: &str) -> Result<(), JsValue> {
        self.seeding.folder(id, name, parent_of(parent)?);
        Ok(())
    }

    /// add a pdf named `name` under `parent` with `body` as its file
    ///
    /// # Errors
    /// A `TypeError` if `parent` is not a parent.
    pub fn pdf(&mut self, id: &str, name: &str, parent: &str, body: &[u8]) -> Result<(), JsValue> {
        self.seeding.pdf(id, name, parent_of(parent)?, body);
        Ok(())
    }

    /// add an epub named `name` under `parent` with `body` as its file
    ///
    /// # Errors
    /// A `TypeError` if `parent` is not a parent.
    pub fn epub(&mut self, id: &str, name: &str, parent: &str, body: &[u8]) -> Result<(), JsValue> {
        self.seeding.epub(id, name, parent_of(parent)?, body);
        Ok(())
    }

    /// add a notebook named `name` under `parent` of `pages`, in order
    ///
    /// # Errors
    /// A `TypeError` if `parent` is not a parent or a page is not a `NotebookPage`.
    pub fn notebook(
        &mut self,
        id: &str,
        name: &str,
        parent: &str,
        #[wasm_bindgen(unchecked_param_type = "NotebookPage[]")] pages: &Array,
    ) -> Result<(), JsValue> {
        let parent = parent_of(parent)?;
        let read = notebook_pages(pages)?;
        let listed: Vec<NotebookPage<'_>> = read
            .iter()
            .map(|(page, rm)| NotebookPage {
                id: *page,
                rm: rm.as_deref(),
            })
            .collect();
        self.seeding.notebook(id, name, parent, &listed);
        Ok(())
    }

    /// add a template named `name` under `parent` whose `.template` is `definition`
    ///
    /// # Errors
    /// A `TypeError` if `parent` is not a parent.
    pub fn template(
        &mut self,
        id: &str,
        name: &str,
        parent: &str,
        definition: &[u8],
    ) -> Result<(), JsValue> {
        self.seeding
            .template(id, name, parent_of(parent)?, definition);
        Ok(())
    }

    /// add an item made of exactly `files`, each a name in full and its bytes
    ///
    /// # Errors
    /// A `TypeError` if a file is not a name and bytes.
    pub fn files(
        &mut self,
        id: &str,
        #[wasm_bindgen(unchecked_param_type = "[string, Uint8Array][]")] files: &Array,
    ) -> Result<(), JsValue> {
        let read: Vec<(String, Vec<u8>)> = files
            .iter()
            .map(|pair| {
                let pair: Array = pair
                    .dyn_into()
                    .map_err(|_| type_error("a file is not a name and bytes"))?;
                let name = pair
                    .get(0)
                    .as_string()
                    .ok_or_else(|| type_error("a file's name is not a string"))?;
                let bytes = pair
                    .get(1)
                    .dyn_into::<Uint8Array>()
                    .map_err(|_| type_error("a file's bytes are not bytes"))?;
                Ok((name, bytes.to_vec()))
            })
            .collect::<Result<_, JsValue>>()?;
        let listed: Vec<(&str, &[u8])> = read
            .iter()
            .map(|(name, bytes)| (name.as_str(), bytes.as_slice()))
            .collect();
        self.seeding.files(id, &listed);
        Ok(())
    }

    /// add the account the benchmarks share, of `items` items, its notebooks drawn from
    /// `pages` in turn
    ///
    /// # Errors
    /// A `TypeError` if a page is not bytes.
    #[wasm_bindgen(js_name = sampleAccount)]
    pub fn sample_account(
        &mut self,
        items: u32,
        #[wasm_bindgen(unchecked_param_type = "Uint8Array[]")] pages: &Array,
    ) -> Result<(), JsValue> {
        let read = byte_arrays(pages, "a page")?;
        let listed: Vec<&[u8]> = read.iter().map(Vec::as_slice).collect();
        self.seeding.sample_account(items, &listed);
        Ok(())
    }

    /// write every item added in one root write, and start again from none
    ///
    /// # Errors
    /// An `Error` if the account's root index is not one.
    pub fn put(&mut self) -> Result<(), JsValue> {
        self.seeding.put().map_err(cloud_error)
    }
}

/// an item's `.metadata` to edit, written back as another device would by `put`
#[wasm_bindgen]
#[derive(Debug, Clone)]
pub struct MetadataEdit {
    edit: testing::MetadataEdit,
}

#[wasm_bindgen]
impl MetadataEdit {
    /// set the name shown on the device
    #[wasm_bindgen(js_name = setName)]
    pub fn set_name(&mut self, name: &str) {
        self.edit.set_name(name);
    }

    /// set where the item lives: `""` for the root, `"trash"`, or a folder's id
    ///
    /// # Errors
    /// A `TypeError` if `parent` is none of these.
    #[wasm_bindgen(js_name = setParent)]
    pub fn set_parent(&mut self, parent: &str) -> Result<(), JsValue> {
        self.edit.set_parent(parent_of(parent)?);
        Ok(())
    }

    /// set whether the item is starred
    #[wasm_bindgen(js_name = setStarred)]
    #[expect(
        clippy::missing_const_for_fn,
        reason = "wasm-bindgen exports no const fn"
    )]
    pub fn set_starred(&mut self, starred: bool) {
        self.edit.set_starred(starred);
    }

    /// set whether the item is deleted
    #[wasm_bindgen(js_name = setDeleted)]
    #[expect(
        clippy::missing_const_for_fn,
        reason = "wasm-bindgen exports no const fn"
    )]
    pub fn set_deleted(&mut self, deleted: bool) {
        self.edit.set_deleted(deleted);
    }

    /// set when the item last changed, in epoch milliseconds
    #[wasm_bindgen(js_name = setLastModified)]
    #[expect(
        clippy::missing_const_for_fn,
        reason = "wasm-bindgen exports no const fn"
    )]
    pub fn set_last_modified(&mut self, millis: f64) {
        self.edit.set_last_modified(float_to_u64(millis));
    }

    /// write the `.metadata` back, giving the hash of the item's new index
    ///
    /// # Errors
    /// An `Error` if the account no longer has the item or cannot read its index.
    pub fn put(&self) -> Result<String, JsValue> {
        self.edit
            .put()
            .map(|hash| hash.to_string())
            .map_err(cloud_error)
    }
}

/// one notification socket a fake cloud opened
#[wasm_bindgen]
#[derive(Debug)]
pub struct CloudSocket {
    socket: Rc<async_lock::Mutex<testing::CloudSocket>>,
    /// raised by `close`, to end a `receive` that is waiting
    closed: Rc<Signal>,
}

#[wasm_bindgen]
impl CloudSocket {
    /// resolve with the next message, or `null` once the socket has closed
    #[wasm_bindgen(unchecked_return_type = "Promise<string | Uint8Array | null>")]
    pub fn receive(&self) -> Promise {
        let socket = Rc::clone(&self.socket);
        let closed = Rc::clone(&self.closed);
        future_to_promise(async move {
            let mut socket = socket.lock().await;
            if closed.is_raised() {
                return Ok(JsValue::NULL);
            }
            match unless_raised(socket.receive(), &closed).await {
                Some(Ok(Frame::Text(text))) => Ok(JsValue::from_str(&text)),
                Some(Ok(Frame::Binary(bytes))) => Ok(Uint8Array::from(&bytes[..]).into()),
                Some(Err(unreachable)) => Err(unreachable_error(unreachable)),
                _ => Ok(JsValue::NULL),
            }
        })
    }

    /// close the socket, ending a `receive` that is waiting
    #[wasm_bindgen(unchecked_return_type = "Promise<void>")]
    pub fn close(&self) -> Promise {
        self.closed.raise();
        let socket = Rc::clone(&self.socket);
        future_to_promise(async move {
            socket.lock().await.close().await;
            Ok(JsValue::UNDEFINED)
        })
    }
}
