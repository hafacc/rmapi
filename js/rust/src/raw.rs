//! the protocol operations, one call each, and the indexes and blobs they read and write

use crate::auth::{client_options, device_token, session_token};
use crate::client::Core;
use crate::convert::{
    JsError as _, JsFailure, big, body_kind, caused, failure, file_hash, item_id, item_ref,
    read_ref, report, type_error, unavailable, validation,
};
use crate::files::{file_name_object, file_name_of};
use crate::held::Shared as Held;
use crate::library::Cancel;
use crate::platform::{JsPlatform, PlatformObject, float_to_u64};
use crate::stop::{download_reporter, unless_raised};
use js_sys::{Array, Function, Object, Promise, Reflect, Uint8Array};
use rmapi::platform::{Body, BodyFailure, BodyHashes};
use rmapi::raw::{
    BlobName, Broadcast, Generation, IndexEntry, IndexEntryKind, RootEntry, RootInfo,
    SchemaVersion, SendBodyError,
};
use rmapi::{FileHash, ItemFile, ItemId, ItemRef};
use std::collections::HashSet;
use std::rc::Rc;
use wasm_bindgen::prelude::*;
use wasm_bindgen_futures::future_to_promise;

fn object(fields: &[(&str, JsValue)]) -> JsValue {
    let made = Object::new();
    for (key, value) in fields {
        let _ = Reflect::set(&made, &JsValue::from_str(key), value);
    }
    made.into()
}

/// the field `key` of `value`, `undefined` if it has none
fn field(value: &JsValue, key: &str) -> JsValue {
    Reflect::get(value, &JsValue::from_str(key)).unwrap_or(JsValue::UNDEFINED)
}

/// the largest integer a number holds exactly, `Number.MAX_SAFE_INTEGER`
const MAX_SAFE_INTEGER: f64 = 9_007_199_254_740_991.0;

/// a count given as a `bigint` or a number, `None` for a negative, fractional or unsafe one
fn count(value: &JsValue) -> Option<u64> {
    u64::try_from(value.clone()).ok().or_else(|| {
        value
            .as_f64()
            .filter(|number| (0.0..=MAX_SAFE_INTEGER).contains(number) && number.fract() == 0.0)
            .map(float_to_u64)
    })
}

fn hash_text(hash: FileHash) -> JsValue {
    JsValue::from_str(&hash.to_string())
}

fn schema(version: SchemaVersion) -> JsValue {
    JsValue::from(u32::from(version))
}

fn read_schema(version: u32) -> Result<SchemaVersion, JsValue> {
    SchemaVersion::try_from(version).map_err(|error| error.to_js())
}

/// the root as `{ hash, generation, schemaVersion }`
pub(crate) fn root_info(root: &RootInfo) -> JsValue {
    object(&[
        ("hash", hash_text(root.hash)),
        ("generation", big(root.generation.to_raw())),
        ("schemaVersion", schema(root.schema_version)),
    ])
}

/// a file of an item as `{ id, name, hash, size }`
fn item_file(file: &ItemFile) -> JsValue {
    object(&[
        ("id", JsValue::from_str(&file.id.to_string())),
        ("name", file_name_object(file.id, &file.name)),
        ("hash", hash_text(file.hash)),
        ("size", big(file.size)),
    ])
}

/// the file name `{ type, page, name }` of a file of `item`
fn read_file_name(item: ItemId, name: &JsValue) -> Result<rmapi::files::FileName, JsValue> {
    let kind = field(name, "type")
        .as_string()
        .ok_or_else(|| type_error("a file name is { type, page, name }"))?;
    let page = field(name, "page").as_string();
    let whole = field(name, "name").as_string();
    file_name_of(item, &kind, page.as_deref(), whole.as_deref())
}

/// a file of an item from `{ id, name, hash, size }`
fn read_item_file(file: &JsValue) -> Result<ItemFile, JsValue> {
    let id = field(file, "id").as_string();
    let hash = field(file, "hash").as_string();
    let size = count(&field(file, "size"));
    match (id, hash, size) {
        (Some(id), Some(hash), Some(size)) => {
            let id = item_id(&id)?;
            let name = read_file_name(id, &field(file, "name"))?;
            Ok(ItemFile::new(id, name, file_hash(&hash)?, size))
        }
        _ => Err(type_error("a file is { id, name, hash, size }")),
    }
}

fn read_item_files(files: &Array) -> Result<Vec<ItemFile>, JsValue> {
    files.iter().map(|file| read_item_file(&file)).collect()
}

/// an item of the root index as `{ id, hash, subfiles, size }`
fn root_entry(entry: &RootEntry) -> JsValue {
    object(&[
        ("id", JsValue::from_str(&entry.id.to_string())),
        ("hash", hash_text(entry.hash)),
        ("subfiles", JsValue::from(entry.subfiles)),
        ("size", big(entry.size)),
    ])
}

/// an item of the root index from `{ id, hash, subfiles, size }`
fn read_root_entry(entry: &JsValue) -> Result<RootEntry, JsValue> {
    let id = field(entry, "id").as_string();
    let hash = field(entry, "hash").as_string();
    let subfiles = count(&field(entry, "subfiles")).and_then(|count| u32::try_from(count).ok());
    let size = count(&field(entry, "size"));
    match (id, hash, subfiles, size) {
        (Some(id), Some(hash), Some(subfiles), Some(size)) => Ok(RootEntry::new(
            item_id(&id)?,
            file_hash(&hash)?,
            subfiles,
            size,
        )),
        _ => Err(type_error("an entry is { id, hash, subfiles, size }")),
    }
}

/// a line no item or file is read from, as `{ kind, hash, name, subfiles, size }`
fn index_entry(entry: &IndexEntry) -> JsValue {
    let kind = match entry.kind {
        IndexEntryKind::Index => "index",
        _ => "file",
    };
    object(&[
        ("kind", JsValue::from_str(kind)),
        ("hash", hash_text(entry.hash)),
        ("name", JsValue::from_str(&entry.name)),
        ("subfiles", JsValue::from(entry.subfiles)),
        ("size", big(entry.size)),
    ])
}

/// the name a blob goes under, as `{ type, id, name }`
fn blob_name(name: &BlobName) -> JsValue {
    match name {
        BlobName::RootIndex => object(&[("type", JsValue::from_str("rootIndex"))]),
        BlobName::ItemIndex(id) => object(&[
            ("type", JsValue::from_str("itemIndex")),
            ("id", JsValue::from_str(&id.to_string())),
        ]),
        BlobName::File(id, file) => object(&[
            ("type", JsValue::from_str("file")),
            ("id", JsValue::from_str(&id.to_string())),
            ("name", file_name_object(*id, file)),
        ]),
        _ => object(&[
            ("type", JsValue::from_str("other")),
            ("name", JsValue::from_str(&name.to_string())),
        ]),
    }
}

/// a body's hashes as the platform gives them, `{ sha256, crc32c, size }`
#[expect(clippy::cast_precision_loss, reason = "a body stays below 2^53 bytes")]
fn body_hashes(hashes: &BodyHashes) -> JsValue {
    object(&[
        ("sha256", hash_text(hashes.sha256())),
        ("crc32c", JsValue::from(hashes.crc32c())),
        ("size", JsValue::from(hashes.size() as f64)),
    ])
}

fn read_body_hashes(hashes: &JsValue) -> Result<BodyHashes, JsValue> {
    let sha256 = field(hashes, "sha256").as_string();
    let crc32c = count(&field(hashes, "crc32c")).and_then(|crc| u32::try_from(crc).ok());
    let size = count(&field(hashes, "size"));
    match (sha256, crc32c, size) {
        (Some(sha256), Some(crc32c), Some(size)) => {
            Ok(BodyHashes::new(file_hash(&sha256)?, crc32c, size))
        }
        _ => Err(type_error("hashes are { sha256, crc32c, size }")),
    }
}

/// a body the platform could not read
fn body_unread(thrown: &JsFailure) -> JsValue {
    caused(failure("BodyReadError", &thrown.to_string()), thrown)
}

/// a failure of a kind this crate does not yet name
fn failure_of(error: &impl std::fmt::Display) -> JsValue {
    failure("RmapiError", &error.to_string())
}

impl crate::convert::JsError for SendBodyError<JsFailure> {
    fn to_js(&self) -> JsValue {
        match self {
            Self::Account(account) => account.to_js(),
            Self::Unavailable(hash) => unavailable(&report(self), *hash),
            _ => failure_of(self),
        }
    }
}

/// the root index: every item of the account, and the lines that name none, kept as read
#[wasm_bindgen]
#[derive(Debug, Clone)]
pub struct RootIndex {
    inner: rmapi::raw::RootIndex,
}

#[wasm_bindgen]
impl RootIndex {
    /// an index of `entries`, each `{ id, hash, subfiles, size }`
    ///
    /// # Errors
    /// A `TypeError` for an entry that is not one.
    pub fn create(entries: &Array) -> Result<Self, JsValue> {
        let entries = entries
            .iter()
            .map(|entry| read_root_entry(&entry))
            .collect::<Result<Vec<_>, _>>()?;
        Ok(Self {
            inner: rmapi::raw::RootIndex::new(entries),
        })
    }

    /// read a root index from its bytes
    ///
    /// # Errors
    /// A `ValidationError` if the bytes are not a root index the core reads.
    pub fn parse(bytes: &[u8]) -> Result<Self, JsValue> {
        let inner = rmapi::raw::RootIndex::parse(bytes).map_err(|error| validation(&error))?;
        Ok(Self { inner })
    }

    /// the items, in the order of their ids, as `{ id, hash, subfiles, size }`
    #[must_use]
    pub fn items(&self) -> Array {
        self.inner.items().iter().map(root_entry).collect()
    }

    /// the lines whose name is not an item id, as `{ kind, hash, name, subfiles, size }`
    #[must_use]
    pub fn other(&self) -> Array {
        self.inner.other().iter().map(index_entry).collect()
    }

    /// the entry of item `id`, or `undefined`
    ///
    /// # Errors
    /// A `TypeError` if `id` is not an item id.
    pub fn get(&self, id: &str) -> Result<JsValue, JsValue> {
        Ok(self
            .inner
            .get(item_id(id)?)
            .map_or(JsValue::UNDEFINED, root_entry))
    }

    /// list an item, returning the entry it replaces, or `undefined`
    ///
    /// # Errors
    /// A `TypeError` for an entry that is not one.
    pub fn insert(&mut self, entry: &JsValue) -> Result<JsValue, JsValue> {
        let entry = read_root_entry(entry)?;
        Ok(self
            .inner
            .insert(entry)
            .map_or(JsValue::UNDEFINED, |old| root_entry(&old)))
    }

    /// stop listing item `id`, returning its entry, or `undefined`
    ///
    /// # Errors
    /// A `TypeError` if `id` is not an item id.
    pub fn remove(&mut self, id: &str) -> Result<JsValue, JsValue> {
        Ok(self
            .inner
            .remove(item_id(id)?)
            .map_or(JsValue::UNDEFINED, |old| root_entry(&old)))
    }

    /// keep only the items of `ids`
    ///
    /// # Errors
    /// A `TypeError` for an id that is not one.
    #[wasm_bindgen(js_name = retainIds)]
    #[expect(
        clippy::needless_pass_by_value,
        reason = "wasm-bindgen passes a list of strings as an owned one"
    )]
    pub fn retain_ids(&mut self, ids: Vec<String>) -> Result<(), JsValue> {
        let kept = ids
            .iter()
            .map(|id| item_id(id))
            .collect::<Result<HashSet<_>, _>>()?;
        self.inner.retain(|entry| kept.contains(&entry.id));
        Ok(())
    }
}

/// an item's index: its files, and the lines that name none, kept as read
#[wasm_bindgen]
#[derive(Debug, Clone)]
pub struct ItemIndex {
    inner: rmapi::raw::ItemIndex,
}

#[wasm_bindgen]
impl ItemIndex {
    /// an index of `files`, each `{ id, name, hash, size }`
    ///
    /// # Errors
    /// A `TypeError` for a file that is not one.
    pub fn create(files: &Array) -> Result<Self, JsValue> {
        Ok(Self {
            inner: rmapi::raw::ItemIndex::new(read_item_files(files)?),
        })
    }

    /// read item `id`'s index from its bytes
    ///
    /// # Errors
    /// A `TypeError` if `id` is not an item id, a `ValidationError` if the bytes are not an
    /// item index the core reads.
    pub fn parse(id: &str, bytes: &[u8]) -> Result<Self, JsValue> {
        let inner = rmapi::raw::ItemIndex::parse(item_id(id)?, bytes)
            .map_err(|error| validation(&error))?;
        Ok(Self { inner })
    }

    /// the files, in the order the index lists them, as `{ id, name, hash, size }`
    #[must_use]
    pub fn files(&self) -> Array {
        self.inner.files().iter().map(item_file).collect()
    }

    /// the lines that are not plain files, as `{ kind, hash, name, subfiles, size }`
    #[must_use]
    pub fn other(&self) -> Array {
        self.inner.other().iter().map(index_entry).collect()
    }

    /// list a file, returning the file of the same name it replaces, or `undefined`
    ///
    /// # Errors
    /// A `TypeError` for a file that is not one.
    pub fn insert(&mut self, file: &JsValue) -> Result<JsValue, JsValue> {
        let file = read_item_file(file)?;
        Ok(self
            .inner
            .insert(file)
            .map_or(JsValue::UNDEFINED, |old| item_file(&old)))
    }
}

/// a blob hashed and ready to upload
#[wasm_bindgen]
#[derive(Debug, Clone)]
pub struct StagedBlob {
    inner: rmapi::raw::StagedBlob,
}

#[wasm_bindgen]
impl StagedBlob {
    /// the name it is written under, as `{ type, id, name }`
    #[wasm_bindgen(getter)]
    #[must_use]
    pub fn name(&self) -> JsValue {
        blob_name(self.inner.name())
    }

    /// the hash it is stored under
    #[wasm_bindgen(getter)]
    #[must_use]
    pub fn hash(&self) -> String {
        self.inner.hash().to_string()
    }

    /// the number of bytes to send
    #[wasm_bindgen(getter)]
    #[must_use]
    #[expect(
        clippy::missing_const_for_fn,
        reason = "wasm-bindgen exports no const fn"
    )]
    pub fn size(&self) -> u64 {
        self.inner.size()
    }

    /// the blob as a file of its item, `{ id, name, hash, size }`, or `undefined` for an index
    #[wasm_bindgen(getter, js_name = itemFile)]
    #[must_use]
    pub fn item_file(&self) -> JsValue {
        self.inner
            .item_file()
            .map_or(JsValue::UNDEFINED, |file| item_file(&file))
    }

    /// another handle on the same blob
    #[must_use]
    pub fn copy(&self) -> Self {
        self.clone()
    }
}

/// the protocol operations: the root, the indexes and the blobs
#[wasm_bindgen]
pub struct RawClient {
    held: Held,
}

impl std::fmt::Debug for RawClient {
    fn fmt(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        formatter.debug_struct("RawClient").finish_non_exhaustive()
    }
}

impl RawClient {
    pub(crate) const fn of(held: Held) -> Self {
        Self { held }
    }

    fn run<F, Fut>(&self, call: F) -> Promise
    where
        F: FnOnce(Held) -> Fut + 'static,
        Fut: Future<Output = Result<JsValue, JsValue>> + 'static,
    {
        future_to_promise(call(std::sync::Arc::clone(&self.held)))
    }
}

#[wasm_bindgen]
impl RawClient {
    /// a client of `device` that fetches a session when a request first needs one, renewing
    /// it as needed
    ///
    /// # Errors
    /// A `TokenError` if `device` is not a JWT that names a device.
    #[wasm_bindgen(constructor)]
    pub fn new(
        platform: PlatformObject,
        device: String,
        options: JsValue,
    ) -> Result<Self, JsValue> {
        let platform = JsPlatform::new(platform)?;
        let device = device_token(device)?;
        let options = client_options(options)?;
        Ok(Self::of(Held::new(Core::new(platform, &device, &options))))
    }

    /// a client that uses `session` until the account refuses it
    ///
    /// # Errors
    /// A `TokenError` if `session` is not a JWT that names a device.
    #[wasm_bindgen(js_name = fromSession)]
    pub fn from_session(
        platform: PlatformObject,
        session: String,
        options: JsValue,
    ) -> Result<Self, JsValue> {
        let platform = JsPlatform::new(platform)?;
        let session = session_token(session)?;
        let options = client_options(options)?;
        Ok(Self::of(Held::new(Core::from_session(
            platform, session, &options,
        ))))
    }

    /// replace the session
    ///
    /// # Errors
    /// An `OtherDeviceError` for a session of another device.
    #[wasm_bindgen(js_name = setSession)]
    pub fn set_session(&self, session: String) -> Result<(), JsValue> {
        let session = session_token(session)?;
        self.held
            .raw()
            .set_session(session)
            .map_err(|error| error.to_js())
    }

    /// the device each of the client's sessions names
    #[wasm_bindgen(getter, js_name = deviceId)]
    #[must_use]
    pub fn device_id(&self) -> String {
        self.held.raw().device_id().as_str().to_owned()
    }

    /// the root, as `{ hash, generation, schemaVersion }`
    pub fn root(&self) -> Promise {
        self.run(|client| async move {
            let root = client.raw().root().await.map_err(|error| error.to_js())?;
            Ok(root_info(&root))
        })
    }

    /// the root index at `hash`
    #[wasm_bindgen(js_name = rootIndex)]
    pub fn root_index(&self, hash: String) -> Promise {
        self.run(move |client| async move {
            let hash = file_hash(&hash)?;
            let inner = client
                .raw()
                .root_index(hash)
                .await
                .map_err(|error| error.to_js())?;
            Ok(RootIndex { inner }.into())
        })
    }

    /// the index of item `id` at `hash`
    #[wasm_bindgen(js_name = itemIndex)]
    pub fn item_index(&self, id: String, hash: String) -> Promise {
        self.run(move |client| async move {
            let item: ItemRef = read_ref(&id, &hash)?;
            let inner = client
                .raw()
                .item_index(item)
                .await
                .map_err(|error| error.to_js())?;
            Ok(ItemIndex { inner }.into())
        })
    }

    /// the bytes of the index of item `id` at `hash`
    #[wasm_bindgen(js_name = indexBlob)]
    pub fn index_blob(&self, id: String, hash: String) -> Promise {
        self.run(move |client| async move {
            let item: ItemRef = read_ref(&id, &hash)?;
            let bytes = client
                .raw()
                .blob(item)
                .await
                .map_err(|error| error.to_js())?;
            Ok(Uint8Array::from(&bytes[..]).into())
        })
    }

    /// the bytes of a file, `{ id, name, hash, size }`
    #[wasm_bindgen(js_name = fileBlob)]
    pub fn file_blob(&self, file: &JsValue) -> Promise {
        let file = read_item_file(file);
        self.run(move |client| async move {
            let file = file?;
            let bytes = client
                .raw()
                .blob(&file)
                .await
                .map_err(|error| error.to_js())?;
            Ok(Uint8Array::from(&bytes[..]).into())
        })
    }

    /// read a file, `{ id, name, hash, size }`, into the platform's store, resolving to its
    /// size, giving `on_progress` each `{ received, size }`, or resolve with `null` once
    /// `cancel` is raised
    pub fn download(
        &self,
        file: &JsValue,
        on_progress: Option<Function>,
        cancel: &Cancel,
    ) -> Promise {
        let file = read_item_file(file);
        let signal = Rc::clone(&cancel.signal);
        self.run(move |client| async move {
            let file = file?;
            let raw = client.raw();
            let read = raw.download_with_progress(&file, download_reporter(on_progress));
            match unless_raised(read, &signal).await {
                Some(read) => Ok(big(read.map_err(|error| error.to_js())?)),
                None => Ok(JsValue::NULL),
            }
        })
    }

    /// the hashes of a body, as `{ sha256, crc32c, size }`, without sending it
    #[wasm_bindgen(js_name = hashBody)]
    pub fn hash_body(&self, body: JsValue) -> Promise {
        self.run(move |client| async move {
            let hashes = client
                .raw()
                .hash_body(Body::Given(&body))
                .await
                .map_err(|error| match error {
                    BodyFailure::Platform(thrown) => body_unread(&thrown),
                    BodyFailure::Unavailable(hash) => unavailable(&error.to_string(), hash),
                    _ => failure_of(&error),
                })?;
            Ok(body_hashes(&hashes))
        })
    }

    /// send a body whose `hashes` are known as the file `name` of item `id`, unless the
    /// account holds it
    #[wasm_bindgen(js_name = sendBody)]
    pub fn send_body(&self, id: &str, name: &JsValue, body: JsValue, hashes: &JsValue) -> Promise {
        let read = item_id(id).and_then(|id| {
            let name = read_file_name(id, name)?;
            Ok((id, name, read_body_hashes(hashes)?))
        });
        self.run(move |client| async move {
            let (id, name, hashes) = read?;
            client
                .raw()
                .send_body(id, &name, Body::Given(&body), &hashes)
                .await
                .map_err(|error| error.to_js())?;
            Ok(JsValue::UNDEFINED)
        })
    }

    /// those of `files`, each `{ id, name, hash, size }`, the account does not hold
    pub fn missing(&self, files: &Array) -> Promise {
        let files = read_item_files(files);
        self.run(move |client| async move {
            let files = files?;
            let missing = client
                .raw()
                .missing(&files)
                .await
                .map_err(|error| error.to_js())?;
            Ok(missing.into_iter().map(item_file).collect::<Array>().into())
        })
    }

    /// hash `bytes` as the file `name` of item `id`, without sending them
    ///
    /// # Errors
    /// A `TypeError` for an id or a name that is not one.
    #[wasm_bindgen(js_name = stageFile)]
    pub fn stage_file(
        &self,
        id: &str,
        name: &JsValue,
        bytes: Vec<u8>,
    ) -> Result<StagedBlob, JsValue> {
        let id = item_id(id)?;
        let name = read_file_name(id, name)?;
        Ok(StagedBlob {
            inner: self.held.raw().stage_file(id, name, bytes),
        })
    }

    /// hash `text` as the file `name` of item `id`, without sending it
    ///
    /// # Errors
    /// A `TypeError` for an id or a name that is not one.
    #[wasm_bindgen(js_name = stageText)]
    pub fn stage_text(
        &self,
        id: &str,
        name: &JsValue,
        text: String,
    ) -> Result<StagedBlob, JsValue> {
        let id = item_id(id)?;
        let name = read_file_name(id, name)?;
        Ok(StagedBlob {
            inner: self.held.raw().stage_text(id, name, text),
        })
    }

    /// stage a root index, in schema 4
    #[wasm_bindgen(js_name = stageRootIndex)]
    #[must_use]
    pub fn stage_root_index(&self, index: &RootIndex) -> StagedBlob {
        StagedBlob {
            inner: self.held.raw().stage_root_index(&index.inner),
        }
    }

    /// stage the index of item `id`, returning `{ entry, blob }`, where `entry` is what the
    /// root index lists it under
    ///
    /// # Errors
    /// A `TypeError` if `id` is not an item id, a `ValidationError` for a schema the core
    /// does not write.
    #[wasm_bindgen(js_name = stageItemIndex)]
    pub fn stage_item_index(
        &self,
        id: &str,
        index: &ItemIndex,
        schema_version: u32,
    ) -> Result<JsValue, JsValue> {
        let (entry, staged) = self.held.raw().stage_item_index(
            item_id(id)?,
            &index.inner,
            read_schema(schema_version)?,
        );
        Ok(object(&[
            ("entry", root_entry(&entry)),
            ("blob", StagedBlob { inner: staged }.into()),
        ]))
    }

    /// send one staged blob, unless the account holds it
    pub fn upload(&self, staged: &StagedBlob) -> Promise {
        let staged = staged.inner.clone();
        self.run(move |client| async move {
            client
                .raw()
                .upload(staged)
                .await
                .map_err(|error| error.to_js())?;
            Ok(JsValue::UNDEFINED)
        })
    }

    /// send every staged blob, at once, each distinct one once
    #[wasm_bindgen(js_name = uploadMany)]
    pub fn upload_many(&self, staged: Vec<StagedBlob>) -> Promise {
        self.run(move |client| async move {
            client
                .raw()
                .upload_many(staged.into_iter().map(|one| one.inner))
                .await
                .map_err(|error| error.to_js())?;
            Ok(JsValue::UNDEFINED)
        })
    }

    /// point the root at `hash`, if the root is still at `generation`, resolving to
    /// `{ hash, generation }`
    #[wasm_bindgen(js_name = putRoot)]
    pub fn put_root(&self, hash: String, generation: u64, notify: bool) -> Promise {
        self.run(move |client| async move {
            let hash = file_hash(&hash)?;
            let broadcast = if notify {
                Broadcast::Notify
            } else {
                Broadcast::Silent
            };
            let update = client
                .raw()
                .put_root(hash, Generation::from_raw(generation), broadcast)
                .await
                .map_err(|error| error.to_js())?;
            Ok(object(&[
                ("hash", hash_text(update.hash)),
                ("generation", big(update.generation.to_raw())),
            ]))
        })
    }

    /// send a pdf or epub to the ingestion endpoint, which files it at the root
    pub fn ingest(&self, name: String, kind: String, body: JsValue) -> Promise {
        self.run(move |client| async move {
            let kind = body_kind(&kind)?;
            let made = client
                .raw()
                .ingest(&name, kind, Body::Given(&body))
                .await
                .map_err(|error| error.to_js())?;
            Ok(item_ref(made))
        })
    }

    /// make a folder through the ingestion endpoint, at the root
    #[wasm_bindgen(js_name = ingestFolder)]
    pub fn ingest_folder(&self, name: String) -> Promise {
        self.run(move |client| async move {
            let made = client
                .raw()
                .ingest_folder(&name)
                .await
                .map_err(|error| error.to_js())?;
            Ok(item_ref(made))
        })
    }

    /// what the client caches, as text to load back
    #[wasm_bindgen(js_name = dumpCache)]
    #[must_use]
    pub fn dump_cache(&self) -> String {
        self.held.raw().dump_cache()
    }

    /// load what `dumpCache` gave, returning whether it was a dump this version reads
    #[wasm_bindgen(js_name = loadCache)]
    #[must_use]
    pub fn load_cache(&self, dump: &str) -> bool {
        self.held.raw().load_cache(dump)
    }

    /// forget everything cached
    #[wasm_bindgen(js_name = clearCache)]
    pub fn clear_cache(&self) {
        self.held.raw().clear_cache();
    }
}

/// the root index `index` holds, as a wasm handle
pub(crate) const fn root_index_of(index: rmapi::raw::RootIndex) -> RootIndex {
    RootIndex { inner: index }
}
