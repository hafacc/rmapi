//! the client's commands

use crate::auth::{client_options, session_token};
use crate::convert::{
    JsError, big, body_kind, caused, failure, from_js, hash_changed, item_ref, js_error, kind_name,
    named, no_body, not_found, page_id, page_not_found, parent_inside_item, parent_not_found,
    read_ref, tagged_ref, transient, type_error, with_field, with_id, with_reason,
};
use crate::files::{
    DocumentContent, FolderContent, Metadata, PageData, PageHighlights, PageMetadata, Template,
    TemplateContent,
};
use crate::held::{Shared, TaggedMetadata};
use crate::library::Cancel;
use crate::platform::{JsPlatform, PlatformObject};
use crate::stop::{download_reporter, unless_raised};
use js_sys::{Array, Function, Promise, Reflect, Uint8Array};
use rmapi::ClientFiles as _;
use rmapi::files::{BackgroundFilter, CoverPage, CustomZoom, Orientation, TextAlignment, Zoom};
use rmapi::kind::{Document, Folder};
use rmapi::library::Library;
use rmapi::{
    ArchiveError, ArchiveOptions, BodyError, CreateDocumentError, CreateError, Destination,
    DocumentBody, DocumentOptions, ExportError, FolderRef, ImportError, ItemError, ItemRef,
    KindError, ListedItem, ListedItemWithContent, ManyResult, MoveError, MoveManyError,
    PageCountError, PageError, PageId, PutPageError, RestoreError,
};
use serde::Deserialize;
use serde_json::{Map, Value};
use std::rc::Rc;
use std::sync::Arc;
use wasm_bindgen::prelude::*;
use wasm_bindgen_futures::future_to_promise;

/// the core's client over the JavaScript platform
pub(crate) type Core = rmapi::Client<JsPlatform>;

/// the core's library over the JavaScript platform
pub(crate) type CoreLibrary = Library<JsPlatform>;

/// a client of the reMarkable cloud
#[wasm_bindgen]
pub struct Client {
    core: Shared,
}

impl std::fmt::Debug for Client {
    fn fmt(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        formatter.debug_struct("Client").finish_non_exhaustive()
    }
}

impl Client {
    fn of(core: Core) -> Self {
        Self { core: core.into() }
    }

    /// the client, shared with every file read through it and any library loaded with it
    pub(crate) fn core(&self) -> Shared {
        Arc::clone(&self.core)
    }

    /// run `call` on the client, as a promise
    pub(crate) fn run<F, Fut>(&self, call: F) -> Promise
    where
        F: FnOnce(Shared) -> Fut + 'static,
        Fut: Future<Output = Result<JsValue, JsValue>> + 'static,
    {
        future_to_promise(call(self.core()))
    }
}

/// a kind name as `rmapi-js` passes it, for the references a call gives back
pub(crate) fn tag(kind: Option<&str>) -> Result<Option<&'static str>, JsValue> {
    match kind {
        None => Ok(None),
        Some("document") => Ok(Some("document")),
        Some("folder") => Ok(Some("folder")),
        Some("template") => Ok(Some("template")),
        Some(_) => Err(type_error(
            "a kind is \"document\", \"folder\" or \"template\"",
        )),
    }
}

/// where to put an item: `"root"`, `"trash"`, or `"folder"` with the folder's id and hash
pub(crate) fn destination(
    place: &str,
    id: Option<String>,
    hash: Option<String>,
) -> Result<Destination, JsValue> {
    match (place, id, hash) {
        ("root", _, _) => Ok(Destination::Root),
        ("trash", _, _) => Ok(Destination::Trash),
        ("folder", Some(id), Some(hash)) => Ok(Destination::Folder(read_ref(&id, &hash)?)),
        _ => Err(type_error(
            "a destination is \"root\", \"trash\" or a folder",
        )),
    }
}

/// the error of an edit of one item whose reference was of kind `tag`
pub(crate) fn item_error<K: rmapi::kind::Kind>(
    error: &ItemError<crate::convert::JsFailure, K>,
    tag: Option<&str>,
) -> JsValue {
    let message = crate::convert::report(error);
    let made = match error {
        ItemError::Account(account) => account.to_js(),
        ItemError::NotFound(id) => not_found(&message, *id),
        ItemError::HashChanged { current } => hash_changed(&message, current.untyped(), tag),
        _ => failure("RmapiError", &message),
    };
    transient(made, error.is_transient())
}

fn move_error<K: rmapi::kind::Kind>(
    error: &MoveError<crate::convert::JsFailure, K>,
    tag: Option<&str>,
) -> JsValue {
    let message = crate::convert::report(error);
    let made = match error {
        MoveError::Account(account) => account.to_js(),
        MoveError::NotFound(id) => not_found(&message, *id),
        MoveError::HashChanged { current } => hash_changed(&message, current.untyped(), tag),
        MoveError::ParentNotFound { id, parent } => parent_not_found(&message, Some(*id), *parent),
        MoveError::ParentInsideItem { id, parent } => parent_inside_item(&message, *id, *parent),
        _ => failure("RmapiError", &message),
    };
    transient(made, error.is_transient())
}

fn restore_error<K: rmapi::kind::Kind>(
    error: &RestoreError<crate::convert::JsFailure, K>,
    tag: Option<&str>,
) -> JsValue {
    let message = crate::convert::report(error);
    let made = match error {
        RestoreError::Account(account) => account.to_js(),
        RestoreError::NotFound(id) => not_found(&message, *id),
        RestoreError::HashChanged { current } => hash_changed(&message, current.untyped(), tag),
        RestoreError::NotInTrash(id) => with_id(failure("NotInTrashError", &message), "id", *id),
        RestoreError::ParentNotFound { id, parent } => {
            parent_not_found(&message, Some(*id), *parent)
        }
        RestoreError::ParentInsideItem { id, parent } => parent_inside_item(&message, *id, *parent),
        RestoreError::ParentInTrash { id, parent } => with_id(
            with_id(failure("ParentInTrashError", &message), "id", *id),
            "parent",
            *parent,
        ),
        _ => failure("RmapiError", &message),
    };
    transient(made, error.is_transient())
}

js_error!(rmapi::PurgeItemsError<crate::convert::JsFailure>, |error, message| {
    rmapi::PurgeItemsError::Account(account) => account.to_js(),
    rmapi::PurgeItemsError::NotFound(id) => not_found(&message, *id),
    rmapi::PurgeItemsError::NotInTrash(id) => {
        with_id(failure("NotInTrashError", &message), "id", *id)
    },
    _ => failure("RmapiError", &message),
});

js_error!(KindError<crate::convert::JsFailure>, |error, message| {
    KindError::Account(account) => account.to_js(),
    KindError::WrongKind { id, expected, actual } => {
        let made = with_id(failure("WrongKindError", &message), "id", *id);
        let made = with_field(
            made,
            "expected",
            &JsValue::from_str(kind_name(*expected)),
        );
        with_field(made, "actual", &JsValue::from_str(kind_name(*actual)))
    },
    _ => failure("RmapiError", &message),
});

js_error!(MoveManyError<crate::convert::JsFailure>, |error, message| {
    MoveManyError::Account(account) => account.to_js(),
    MoveManyError::ParentNotFound { id, parent } => parent_not_found(&message, Some(*id), *parent),
    MoveManyError::ParentInsideItem { id, parent } => parent_inside_item(&message, *id, *parent),
    _ => failure("RmapiError", &message),
});

js_error!(CreateDocumentError<crate::convert::JsFailure>, |error, message| {
    CreateDocumentError::Account(account) => account.to_js(),
    CreateDocumentError::ParentNotFound { parent } => parent_not_found(&message, None, *parent),
    CreateDocumentError::Body(thrown) => caused(failure("BodyReadError", &message), thrown),
    CreateDocumentError::Unavailable(hash) => crate::convert::unavailable(&message, *hash),
    _ => failure("RmapiError", &message),
});

js_error!(CreateError<crate::convert::JsFailure>, |error, message| {
    CreateError::Account(account) => account.to_js(),
    CreateError::ParentNotFound { parent } => parent_not_found(&message, None, *parent),
    _ => failure("RmapiError", &message),
});

js_error!(BodyError<crate::convert::JsFailure>, |error, message| {
    BodyError::Account(account) => account.to_js(),
    BodyError::NoBody { id, kind } => no_body(&message, *id, *kind),
    _ => failure("RmapiError", &message),
});

js_error!(PageError<crate::convert::JsFailure>, |error, message| {
    PageError::Account(account) => account.to_js(),
    PageError::PageNotFound { id, page } => page_not_found(&message, *id, *page),
    _ => failure("RmapiError", &message),
});

js_error!(PageCountError<crate::convert::JsFailure>, |error, message| {
    PageCountError::Account(account) => account.to_js(),
    PageCountError::Edit(refused) => refused.to_js(),
    _ => failure("RmapiError", &message),
});

js_error!(PutPageError<crate::convert::JsFailure>, |error, message| {
    PutPageError::Account(account) => account.to_js(),
    PutPageError::NotFound(id) => not_found(&message, *id),
    PutPageError::HashChanged { current } => {
        hash_changed(&message, current.untyped(), Some("document"))
    },
    PutPageError::PagesNotFound { id, pages } => {
        let pages: Array = pages.iter().map(|page| JsValue::from_str(&page.to_string())).collect();
        let made = with_id(failure("PageNotFoundError", &message), "id", *id);
        let made = with_field(made, "page", &pages.get(0));
        with_field(made, "pages", &pages)
    },
    PutPageError::PageTwice { id, .. } => with_id(failure("FileTwiceError", &message), "id", *id),
    _ => failure("RmapiError", &message),
});

/// `error` as thrown, a `FileTwiceError` naming the page's file `file` if a page is listed twice
fn put_page_error(
    error: &PutPageError<crate::convert::JsFailure>,
    file: fn(PageId) -> rmapi::files::FileName,
) -> JsValue {
    if let PutPageError::PageTwice { id, page } = error {
        with_field(
            error.to_js(),
            "file",
            &crate::files::file_name_object(*id, &file(*page)),
        )
    } else {
        error.to_js()
    }
}

impl JsError for ArchiveError {
    fn to_js(&self) -> JsValue {
        let made = with_reason(named("ArchiveError", self), self);
        let text = |made: JsValue, key: &str, value: &str| {
            with_field(made, key, &JsValue::from_str(value))
        };
        match self {
            Self::TooLarge { limit } => with_field(made, "limit", &big(*limit)),
            Self::NestedMetadata { path } | Self::UnusableName { path } => text(made, "path", path),
            Self::MisnamedFile { path, id } => text(text(made, "path", path), "id", id),
            Self::NotADocument { kind } => text(made, "kind", kind_name(*kind)),
            _ => made,
        }
    }
}

js_error!(ExportError<crate::convert::JsFailure>, |error, message| {
    ExportError::Account(account) => account.to_js(),
    ExportError::Unwritable(_) => with_field(
        failure("ArchiveError", &message),
        "reason",
        &JsValue::from_str("unwritable"),
    ),
    _ => failure("ArchiveError", &message),
});

js_error!(ImportError<crate::convert::JsFailure>, |error, message| {
    ImportError::Account(account) => account.to_js(),
    ImportError::Archive(archive) => archive.to_js(),
    ImportError::ParentNotFound { parent, .. } => parent_not_found(&message, None, *parent),
    ImportError::ParentNotAFolder { id, parent } => with_id(
        with_id(failure("ParentNotAFolderError", &message), "id", *id),
        "parent",
        *parent,
    ),
    _ => failure("ArchiveError", &message),
});

/// a done, changed and not found split, as `{ done, changed, notFound }`
fn many<K: rmapi::kind::Kind>(result: &ManyResult<K>, tag: Option<&str>) -> JsValue {
    let list = |items: &[ItemRef<K>]| -> Array {
        items
            .iter()
            .map(|item| tagged_ref(item.untyped(), tag))
            .collect()
    };
    let object = js_sys::Object::new();
    for (key, items) in [
        ("done", result.done()),
        ("changed", result.changed()),
        ("notFound", result.not_found()),
    ] {
        let _ = Reflect::set(&object, &JsValue::from_str(key), &list(items));
    }
    object.into()
}

/// references read out of `ids` and `hashes`, two lists of the same length
fn refs_of(ids: &[String], hashes: &[String]) -> Result<Vec<ItemRef>, JsValue> {
    if ids.len() == hashes.len() {
        ids.iter()
            .zip(hashes)
            .map(|(id, hash)| read_ref(id, hash))
            .collect()
    } else {
        Err(type_error("as many hashes as ids"))
    }
}

/// a zoom as `rmapi-js` spells one
#[derive(Debug, Clone, Deserialize)]
#[serde(untagged)]
enum ZoomInput {
    Mode(String),
    #[serde(rename_all = "camelCase")]
    Custom {
        scale: f64,
        center_x: f64,
        center_y: f64,
        page_width: f64,
        page_height: f64,
        orientation: Orientation,
    },
}

fn zoom(input: ZoomInput) -> Result<Zoom, JsValue> {
    match input {
        ZoomInput::Mode(mode) => match mode.as_str() {
            "bestFit" => Ok(Zoom::BestFit),
            "fitToHeight" => Ok(Zoom::FitToHeight),
            "fitToWidth" => Ok(Zoom::FitToWidth),
            _ => Err(type_error(
                "a zoom is \"bestFit\", \"fitToHeight\", \"fitToWidth\" or a custom view",
            )),
        },
        ZoomInput::Custom {
            scale,
            center_x,
            center_y,
            page_width,
            page_height,
            orientation,
        } => Ok(Zoom::Custom(CustomZoom {
            scale,
            center_x,
            center_y,
            page_width,
            page_height,
            orientation,
        })),
    }
}

/// the cover page as `rmapi-js` spells it: `"lastVisited"` or a page's place
#[derive(Debug, Deserialize)]
#[serde(untagged)]
enum CoverInput {
    Place(u32),
    Named(String),
}

/// a new document's options as `rmapi-js` spells them
#[derive(Debug, Default, Deserialize)]
#[serde(rename_all = "camelCase", default)]
pub(crate) struct DocumentOptionsInput {
    starred: Option<bool>,
    cover: Option<CoverInput>,
    authors: Option<Vec<String>>,
    title: Option<String>,
    publication_date: Option<String>,
    publisher: Option<String>,
    extra_metadata: Option<Map<String, Value>>,
    font_name: Option<String>,
    line_height: Option<u32>,
    margins: Option<u32>,
    orientation: Option<Orientation>,
    tags: Option<Vec<String>>,
    text_alignment: Option<TextAlignment>,
    text_scale: Option<f64>,
    zoom: Option<ZoomInput>,
    background_filter: Option<BackgroundFilter>,
}

impl DocumentOptionsInput {
    /// the options in `value`, `undefined` for the defaults
    pub(crate) fn read(value: JsValue) -> Result<Self, JsValue> {
        if value.is_undefined() || value.is_null() {
            Ok(Self::default())
        } else {
            from_js(value)
        }
    }
}

/// the lists of strings document options borrow
pub(crate) struct Borrowed<'input> {
    authors: Option<Vec<&'input str>>,
    tags: Vec<&'input str>,
}

impl<'input> Borrowed<'input> {
    pub(crate) fn of(input: &'input DocumentOptionsInput) -> Self {
        Self {
            authors: input
                .authors
                .as_ref()
                .map(|authors| authors.iter().map(String::as_str).collect()),
            tags: input.tags.iter().flatten().map(String::as_str).collect(),
        }
    }

    /// the core's options, from `input`
    pub(crate) fn options(
        &'input self,
        input: &'input DocumentOptionsInput,
    ) -> Result<DocumentOptions<'input>, JsValue> {
        let defaults = DocumentOptions::default();
        let cover = match &input.cover {
            None => defaults.cover,
            Some(CoverInput::Place(place)) => CoverPage::Page(*place),
            Some(CoverInput::Named(name)) if name == "lastVisited" => CoverPage::LastVisited,
            Some(CoverInput::Named(_)) => {
                return Err(type_error("a cover is \"lastVisited\" or a page's place"));
            }
        };
        Ok(DocumentOptions {
            starred: input.starred.unwrap_or(defaults.starred),
            cover,
            authors: self.authors.as_deref(),
            title: input.title.as_deref(),
            publication_date: input.publication_date.as_deref(),
            publisher: input.publisher.as_deref(),
            extra_metadata: input.extra_metadata.as_ref(),
            font_name: input.font_name.as_deref().unwrap_or(defaults.font_name),
            line_height: input.line_height.or(defaults.line_height),
            margins: input.margins.unwrap_or(defaults.margins),
            orientation: input.orientation.clone().unwrap_or(defaults.orientation),
            tags: &self.tags,
            text_alignment: input
                .text_alignment
                .clone()
                .unwrap_or(defaults.text_alignment),
            text_scale: input.text_scale.unwrap_or(defaults.text_scale),
            zoom: match &input.zoom {
                Some(given) => zoom(given.clone())?,
                None => defaults.zoom,
            },
            background_filter: input
                .background_filter
                .clone()
                .or(defaults.background_filter),
        })
    }
}

/// a pdf or epub the platform's store holds, from `storeBody`
#[wasm_bindgen]
#[derive(Debug, Clone, Copy)]
pub struct StoredBody {
    inner: rmapi::StoredBody,
}

#[wasm_bindgen]
impl StoredBody {
    /// its SHA-256 in hex, which the store holds it under
    #[wasm_bindgen(getter)]
    #[must_use]
    pub fn sha256(&self) -> String {
        self.inner.sha256().to_string()
    }

    /// `"pdf"` or `"epub"`
    #[wasm_bindgen(getter)]
    #[must_use]
    pub fn kind(&self) -> String {
        self.inner.kind().extension().to_owned()
    }

    /// its size in bytes
    #[wasm_bindgen(getter)]
    #[must_use]
    #[expect(
        clippy::missing_const_for_fn,
        reason = "wasm-bindgen exports no const fn"
    )]
    pub fn size(&self) -> u64 {
        self.inner.size()
    }

    /// a copy, for a call that takes one
    #[must_use]
    #[expect(
        clippy::missing_const_for_fn,
        reason = "wasm-bindgen exports no const fn"
    )]
    pub fn copy(&self) -> Self {
        *self
    }
}

impl StoredBody {
    /// a stored body of the core's
    pub(crate) const fn of(inner: rmapi::StoredBody) -> Self {
        Self { inner }
    }

    /// the core's stored body
    pub(crate) const fn inner(&self) -> rmapi::StoredBody {
        self.inner
    }
}

/// a listing, held so its files are read out only when asked for
#[wasm_bindgen]
#[derive(Debug)]
pub struct Listing {
    items: Items,
    unreadable: Vec<(ItemRef, rmapi::Error<crate::convert::JsFailure>)>,
}

#[derive(Debug)]
enum Items {
    Plain(Vec<ListedItem>),
    WithContent(Vec<ListedItemWithContent>),
}

#[wasm_bindgen]
impl Listing {
    /// every item as a buffer of kind 4
    #[must_use]
    pub fn buffer(&self) -> Uint8Array {
        let bytes = match &self.items {
            Items::Plain(items) => rmapi::views::items::encode(items),
            Items::WithContent(items) => rmapi::views::items::encode_with_content(items),
        };
        Uint8Array::from(&bytes[..])
    }

    /// the `.metadata` of the item at `index`
    #[must_use]
    pub fn metadata(&self, index: usize) -> Option<Metadata> {
        let metadata = match &self.items {
            Items::Plain(items) => items.get(index).map(ListedItem::metadata),
            Items::WithContent(items) => items.get(index).map(ListedItemWithContent::metadata),
        };
        metadata.cloned().map(Metadata::new)
    }

    /// the `.content` of the item at `index`, if the listing read it
    #[must_use]
    pub fn content(&self, index: usize) -> JsValue {
        let Items::WithContent(items) = &self.items else {
            return JsValue::UNDEFINED;
        };
        match items.get(index) {
            Some(ListedItemWithContent::Document { content, .. }) => {
                crate::files::document_content(content.clone())
            }
            Some(ListedItemWithContent::Folder { content, .. }) => {
                crate::files::folder_content(content.clone())
            }
            Some(ListedItemWithContent::Template { content, .. }) => {
                crate::files::template_content(content.clone())
            }
            _ => JsValue::UNDEFINED,
        }
    }

    /// each item that could not be read, as `[ItemRef, Error]`
    #[must_use]
    pub fn unreadable(&self) -> Array {
        self.unreadable
            .iter()
            .map(|(item, error)| JsValue::from(Array::of2(&item_ref(*item), &error.to_js())))
            .collect()
    }
}

#[wasm_bindgen]
impl Client {
    /// a client of `device` that fetches a session when a call first needs one, renewing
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
        let device = crate::auth::device_token(device)?;
        let options = client_options(options)?;
        Ok(Self::of(Core::new(platform, &device, &options)))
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
        Ok(Self::of(Core::from_session(platform, session, &options)))
    }

    /// replace the session
    ///
    /// # Errors
    /// An `OtherDeviceError` for a session of another device.
    #[wasm_bindgen(js_name = setSession)]
    pub fn set_session(&self, session: String) -> Result<(), JsValue> {
        let session = session_token(session)?;
        self.core()
            .set_session(session)
            .map_err(|error| error.to_js())
    }

    /// the device the client is signed in as
    ///
    /// # Errors
    /// A `SignedOutError` once its library is signed out of.
    #[wasm_bindgen(getter, js_name = deviceId)]
    pub fn device_id(&self) -> Result<String, JsValue> {
        Ok(self.core().device_id().as_str().to_owned())
    }

    /// the raw protocol operations
    ///
    /// # Errors
    /// A `SignedOutError` once its library is signed out of.
    pub fn raw(&self) -> Result<crate::raw::RawClient, JsValue> {
        Ok(crate::raw::RawClient::of(self.core()))
    }

    /// the account's sync notifications
    ///
    /// # Errors
    /// A `SignedOutError` once its library is signed out of.
    pub fn notifications(&self) -> Result<crate::notifications::Notifications, JsValue> {
        Ok(crate::notifications::Notifications::new(&self.core()))
    }

    /// every item in the account now, resolving to a `RootIndex`
    #[wasm_bindgen(js_name = rootIndex)]
    pub fn root_index(&self) -> Promise {
        self.run(|client| async move {
            let index = client.root_index().await.map_err(|error| error.to_js())?;
            Ok(crate::raw::root_index_of((*index).clone()).into())
        })
    }

    /// read the root, resolving to `{ hash, generation, schemaVersion }`
    pub fn refresh(&self) -> Promise {
        self.run(|client| async move {
            let root = client.refresh().await.map_err(|error| error.to_js())?;
            Ok(crate::raw::root_info(&root))
        })
    }

    /// every item at its current state, as references of no kind
    #[wasm_bindgen(js_name = listRefs)]
    pub fn list_refs(&self) -> Promise {
        self.run(|client| async move {
            let refs = client.list_refs().await.map_err(|error| error.to_js())?;
            Ok(refs.map(item_ref).collect::<Array>().into())
        })
    }

    /// every item with its `.metadata`, and its `.content` when `with_content`
    #[wasm_bindgen(js_name = listItems)]
    pub fn list_items(&self, with_content: bool) -> Promise {
        self.run(move |client| async move {
            let listing = if with_content {
                let (items, unreadable) = client
                    .list_items_with_content()
                    .await
                    .map_err(|error| error.to_js())?
                    .into_parts();
                Listing {
                    items: Items::WithContent(items),
                    unreadable,
                }
            } else {
                let (items, unreadable) = client
                    .list_items()
                    .await
                    .map_err(|error| error.to_js())?
                    .into_parts();
                Listing {
                    items: Items::Plain(items),
                    unreadable,
                }
            };
            Ok(listing.into())
        })
    }

    /// an item's `.metadata`, held with the client and the item's reference, named as of
    /// the kind `kind`
    pub fn metadata(&self, id: String, hash: String, kind: Option<String>) -> Promise {
        self.run(|client| async move {
            let tag = tag(kind.as_deref())?;
            let item: ItemRef = read_ref(&id, &hash)?;
            let file = (&client)
                .metadata(item)
                .await
                .map_err(|error| error.to_js())?;
            Ok(Metadata::held(TaggedMetadata { file, tag }).into())
        })
    }

    /// the item as a reference of its kind, `kind` if given
    #[wasm_bindgen(js_name = checkKind)]
    pub fn check_kind(&self, id: String, hash: String, kind: Option<String>) -> Promise {
        self.run(|client| async move {
            let item: ItemRef = read_ref(&id, &hash)?;
            let checked = match tag(kind.as_deref())? {
                Some("document") => client.check_kind::<Document>(item).await.map(item_ref),
                Some("folder") => client.check_kind::<Folder>(item).await.map(item_ref),
                Some(_) => client
                    .check_kind::<rmapi::kind::Template>(item)
                    .await
                    .map(item_ref),
                None => {
                    let metadata = (&client)
                        .metadata(item)
                        .await
                        .map_err(|error| error.to_js())?;
                    let kind = kind_name(metadata.kind());
                    return Ok(tagged_ref(item, Some(kind)));
                }
            };
            checked.map_err(|error| error.to_js())
        })
    }

    /// an item's `.content`, as the class of its kind `kind`, read from its `.metadata` when
    /// not given, held with the client and the item's reference
    pub fn content(&self, id: String, hash: String, kind: Option<String>) -> Promise {
        self.run(|client| async move {
            let kind = if let Some(kind) = tag(kind.as_deref())? {
                kind
            } else {
                let item: ItemRef = read_ref(&id, &hash)?;
                let metadata = (&client)
                    .metadata(item)
                    .await
                    .map_err(|error| error.to_js())?;
                kind_name(metadata.kind())
            };
            let read = match kind {
                "document" => (&client)
                    .content(read_ref::<Document>(&id, &hash)?)
                    .await
                    .map(|held| DocumentContent::held(held).into()),
                "folder" => (&client)
                    .content(read_ref::<Folder>(&id, &hash)?)
                    .await
                    .map(|held| FolderContent::held(held).into()),
                _ => (&client)
                    .content(read_ref::<rmapi::kind::Template>(&id, &hash)?)
                    .await
                    .map(|held| TemplateContent::held(held).into()),
            };
            read.map_err(|error| error.to_js())
        })
    }

    /// write `metadata` with its edits, resolving to the item's new reference
    #[wasm_bindgen(js_name = putMetadata)]
    pub fn put_metadata(
        &self,
        id: String,
        hash: String,
        kind: Option<String>,
        metadata: &Metadata,
    ) -> Promise {
        let mut metadata = metadata.clone();
        self.run(move |client| async move {
            let tag = tag(kind.as_deref())?;
            let item: ItemRef = read_ref(&id, &hash)?;
            let done = client
                .put_metadata(item, metadata.inner_mut())
                .await
                .map_err(|error| item_error(&error, tag))?;
            Ok(Array::of2(&tagged_ref(done, tag), &metadata.into()).into())
        })
    }

    /// rename an item
    pub fn rename(&self, id: String, hash: String, kind: Option<String>, name: String) -> Promise {
        self.run(move |client| async move {
            let tag = tag(kind.as_deref())?;
            let item: ItemRef = read_ref(&id, &hash)?;
            let done = client
                .rename(item, &name)
                .await
                .map_err(|error| item_error(&error, tag))?;
            Ok(tagged_ref(done, tag))
        })
    }

    /// move an item to the root, the trash or a folder
    #[wasm_bindgen(js_name = moveTo)]
    pub fn move_to(
        &self,
        id: String,
        hash: String,
        kind: Option<String>,
        place: String,
        folder_id: Option<String>,
        folder_hash: Option<String>,
    ) -> Promise {
        self.run(move |client| async move {
            let tag = tag(kind.as_deref())?;
            let item: ItemRef = read_ref(&id, &hash)?;
            let to = destination(&place, folder_id, folder_hash)?;
            let done = client
                .move_to(item, to)
                .await
                .map_err(|error| move_error(&error, tag))?;
            Ok(tagged_ref(done, tag))
        })
    }

    /// take an item out of the trash, into `folder` when given
    pub fn restore(
        &self,
        id: String,
        hash: String,
        kind: Option<String>,
        folder_id: Option<String>,
        folder_hash: Option<String>,
    ) -> Promise {
        self.run(move |client| async move {
            let tag = tag(kind.as_deref())?;
            let item: ItemRef = read_ref(&id, &hash)?;
            let done = match (folder_id, folder_hash) {
                (Some(folder_id), Some(folder_hash)) => {
                    let folder: FolderRef = read_ref(&folder_id, &folder_hash)?;
                    client.restore_into(item, folder).await
                }
                _ => client.restore(item).await,
            };
            let done = done.map_err(|error| restore_error(&error, tag))?;
            Ok(tagged_ref(done, tag))
        })
    }

    /// move an item to the trash
    pub fn trash(&self, id: String, hash: String, kind: Option<String>) -> Promise {
        self.run(move |client| async move {
            let tag = tag(kind.as_deref())?;
            let item: ItemRef = read_ref(&id, &hash)?;
            let done = client
                .trash(item)
                .await
                .map_err(|error| item_error(&error, tag))?;
            Ok(tagged_ref(done, tag))
        })
    }

    /// star or unstar an item
    pub fn star(&self, id: String, hash: String, kind: Option<String>, starred: bool) -> Promise {
        self.run(move |client| async move {
            let tag = tag(kind.as_deref())?;
            let item: ItemRef = read_ref(&id, &hash)?;
            let done = client
                .star(item, starred)
                .await
                .map_err(|error| item_error(&error, tag))?;
            Ok(tagged_ref(done, tag))
        })
    }

    /// delete an item for good
    pub fn purge(&self, id: String, hash: String, kind: Option<String>) -> Promise {
        self.run(move |client| async move {
            let tag = tag(kind.as_deref())?;
            let item: ItemRef = read_ref(&id, &hash)?;
            client
                .purge(item)
                .await
                .map_err(|error| item_error(&error, tag))?;
            Ok(JsValue::UNDEFINED)
        })
    }

    /// delete a folder and everything in it for good, resolving to the ids deleted
    #[wasm_bindgen(js_name = purgeAll)]
    pub fn purge_all(&self, id: String, hash: String) -> Promise {
        self.run(move |client| async move {
            let folder: FolderRef = read_ref(&id, &hash)?;
            let done = client
                .purge_all(folder)
                .await
                .map_err(|error| item_error(&error, Some("folder")))?;
            Ok(crate::convert::item_ids(&done).into())
        })
    }

    /// delete everything in the trash for good, resolving to the ids deleted
    #[wasm_bindgen(js_name = purgeTrash)]
    pub fn purge_trash(&self) -> Promise {
        self.run(|client| async move {
            let done = client.purge_trash().await.map_err(|error| error.to_js())?;
            Ok(crate::convert::item_ids(&done).into())
        })
    }

    /// delete exactly the items `ids`, each in the trash, for good in one root write
    #[wasm_bindgen(js_name = purgeTrashItems)]
    pub fn purge_trash_items(&self, ids: Vec<String>) -> Promise {
        self.run(move |client| async move {
            let ids = ids
                .iter()
                .map(|id| crate::convert::item_id(id))
                .collect::<Result<Vec<_>, _>>()?;
            client
                .purge_trash_items(&ids)
                .await
                .map_err(|error| error.to_js())?;
            Ok(JsValue::UNDEFINED)
        })
    }

    /// move many items, resolving to `{ done, changed, notFound }`
    #[wasm_bindgen(js_name = moveMany)]
    pub fn move_many(
        &self,
        ids: Vec<String>,
        hashes: Vec<String>,
        place: String,
        folder_id: Option<String>,
        folder_hash: Option<String>,
    ) -> Promise {
        self.run(move |client| async move {
            let items = refs_of(&ids, &hashes)?;
            let to = destination(&place, folder_id, folder_hash)?;
            let done = client
                .move_many(&items, to)
                .await
                .map_err(|error| error.to_js())?;
            Ok(many(&done, None))
        })
    }

    /// move many items to the trash, resolving to `{ done, changed, notFound }`
    #[wasm_bindgen(js_name = trashMany)]
    pub fn trash_many(&self, ids: Vec<String>, hashes: Vec<String>) -> Promise {
        self.run(move |client| async move {
            let items = refs_of(&ids, &hashes)?;
            let done = client
                .trash_many(&items)
                .await
                .map_err(|error| error.to_js())?;
            Ok(many(&done, None))
        })
    }

    /// delete many items for good, resolving to `{ done, changed, notFound }`
    #[wasm_bindgen(js_name = purgeMany)]
    pub fn purge_many(&self, ids: Vec<String>, hashes: Vec<String>) -> Promise {
        self.run(move |client| async move {
            let items = refs_of(&ids, &hashes)?;
            let done = client
                .purge_many(&items)
                .await
                .map_err(|error| error.to_js())?;
            Ok(many(&done, None))
        })
    }

    /// create a document from a body the caller hands in, of `kind`
    #[wasm_bindgen(js_name = createDocument)]
    #[expect(
        clippy::too_many_arguments,
        reason = "a body and a destination, flattened"
    )]
    pub fn create_document(
        &self,
        name: String,
        body: JsValue,
        stored: Option<StoredBody>,
        kind: String,
        place: String,
        folder_id: Option<String>,
        folder_hash: Option<String>,
        options: JsValue,
    ) -> Promise {
        self.run(move |client| async move {
            let to = destination(&place, folder_id, folder_hash)?;
            let input = DocumentOptionsInput::read(options)?;
            let borrowed = Borrowed::of(&input);
            let options = borrowed.options(&input)?;
            let body = match stored {
                Some(stored) => DocumentBody::Stored(stored.inner),
                None => DocumentBody::Given {
                    body: &body,
                    kind: body_kind(&kind)?,
                },
            };
            let created = client
                .create_document(&name, body, to, &options)
                .await
                .map_err(|error| error.to_js())?;
            Ok(item_ref(created))
        })
    }

    /// create a folder
    #[wasm_bindgen(js_name = createFolder)]
    pub fn create_folder(
        &self,
        name: String,
        place: String,
        folder_id: Option<String>,
        folder_hash: Option<String>,
    ) -> Promise {
        self.run(move |client| async move {
            let to = destination(&place, folder_id, folder_hash)?;
            let created = client
                .create_folder(&name, to)
                .await
                .map_err(|error| error.to_js())?;
            Ok(item_ref(created))
        })
    }

    /// create a template from its definition, named as the definition names it
    #[wasm_bindgen(js_name = createTemplate)]
    pub fn create_template(
        &self,
        template: &Template,
        place: String,
        folder_id: Option<String>,
        folder_hash: Option<String>,
    ) -> Promise {
        let mut template = template.clone();
        self.run(move |client| async move {
            let to = destination(&place, folder_id, folder_hash)?;
            let created = client
                .create_template(template.inner_mut(), to)
                .await
                .map_err(|error| error.to_js())?;
            Ok(item_ref(created))
        })
    }

    /// a document's pdf or epub, of `kind` or its own, as `[kind, bytes]`
    pub fn body(&self, id: String, hash: String, kind: Option<String>) -> Promise {
        self.run(move |client| async move {
            let item = read_ref(&id, &hash)?;
            let kind = kind.as_deref().map(body_kind).transpose()?;
            let (kind, bytes) = client
                .body(item, kind)
                .await
                .map_err(|error| error.to_js())?;
            Ok(Array::of2(
                &JsValue::from_str(kind.extension()),
                &Uint8Array::from(&bytes[..]),
            )
            .into())
        })
    }

    /// read a document's pdf or epub into the platform's store, giving `on_progress` each
    /// `{ received, size }`, or resolve with `null` once `cancel` is raised
    #[wasm_bindgen(js_name = storeBody)]
    pub fn store_body(
        &self,
        id: String,
        hash: String,
        kind: Option<String>,
        on_progress: Option<Function>,
        cancel: &Cancel,
    ) -> Promise {
        let signal = Rc::clone(&cancel.signal);
        self.run(move |client| async move {
            let item = read_ref(&id, &hash)?;
            let kind = kind.as_deref().map(body_kind).transpose()?;
            let stored =
                client.store_body_with_progress(item, kind, download_reporter(on_progress));
            match unless_raised(stored, &signal).await {
                Some(stored) => {
                    let stored = stored.map_err(|error| error.to_js())?;
                    Ok(StoredBody { inner: stored }.into())
                }
                None => Ok(JsValue::NULL),
            }
        })
    }

    /// a template's `.template`, held with the client and the template's reference
    pub fn template(&self, id: String, hash: String) -> Promise {
        self.run(move |client| async move {
            let item = read_ref(&id, &hash)?;
            let held = (&client)
                .template(item)
                .await
                .map_err(|error| error.to_js())?;
            Ok(Template::held(held).into())
        })
    }

    /// a document's `.pagedata`, the template name of each page, held with the client
    #[wasm_bindgen(js_name = pageData)]
    pub fn page_data(&self, id: String, hash: String) -> Promise {
        self.run(move |client| async move {
            let item = read_ref(&id, &hash)?;
            let held = (&client)
                .page_data(item)
                .await
                .map_err(|error| error.to_js())?;
            Ok(PageData::held(held).into())
        })
    }

    /// write a document's `.pagedata`, resolving to the document's new reference and the
    /// file as written
    #[wasm_bindgen(js_name = putPageData)]
    pub fn put_page_data(&self, id: String, hash: String, data: &PageData) -> Promise {
        let mut data = data.clone();
        self.run(move |client| async move {
            let item = read_ref(&id, &hash)?;
            let done = client
                .put_page_data(item, data.inner_mut())
                .await
                .map_err(|error| item_error(&error, Some("document")))?;
            Ok(Array::of2(&item_ref(done), &data.into()).into())
        })
    }

    /// a page's layer names, held with the client
    #[wasm_bindgen(js_name = pageMetadata)]
    pub fn page_metadata(&self, id: String, hash: String, page: String) -> Promise {
        self.run(move |client| async move {
            let item = read_ref(&id, &hash)?;
            let page = page_id(&page)?;
            let held = (&client)
                .page_metadata(item, page)
                .await
                .map_err(|error| error.to_js())?;
            Ok(PageMetadata::held(held).into())
        })
    }

    /// every page's layer names that has them, in page order, each held with the client
    #[wasm_bindgen(js_name = allPageMetadata)]
    pub fn all_page_metadata(&self, id: String, hash: String) -> Promise {
        self.run(move |client| async move {
            let item = read_ref(&id, &hash)?;
            let read = (&client)
                .all_page_metadata(item)
                .await
                .map_err(|error| error.to_js())?;
            Ok(read
                .into_iter()
                .map(|held| JsValue::from(PageMetadata::held(held)))
                .collect::<Array>()
                .into())
        })
    }

    /// write pages' layer names, the page ids `pages` beside their files `files`, resolving to
    /// the document's new reference and the files as written
    #[wasm_bindgen(js_name = putPageMetadata)]
    pub fn put_page_metadata(
        &self,
        id: String,
        hash: String,
        pages: Vec<String>,
        mut files: Vec<PageMetadata>,
    ) -> Promise {
        self.run(move |client| async move {
            let item = read_ref(&id, &hash)?;
            let ids = page_ids(&pages)?;
            let done = client
                .put_many_page_metadata(
                    item,
                    ids.into_iter()
                        .zip(files.iter_mut().map(PageMetadata::inner_mut)),
                )
                .await
                .map_err(|error| put_page_error(&error, rmapi::files::FileName::PageMetadata))?;
            let written: Array = files.into_iter().map(JsValue::from).collect();
            Ok(Array::of2(&item_ref(done), &written).into())
        })
    }

    /// a page's highlights, held with the client
    pub fn highlights(&self, id: String, hash: String, page: String) -> Promise {
        self.run(move |client| async move {
            let item = read_ref(&id, &hash)?;
            let page = page_id(&page)?;
            let held = (&client)
                .highlights(item, page)
                .await
                .map_err(|error| error.to_js())?;
            Ok(PageHighlights::held(held).into())
        })
    }

    /// every page's highlights that has them, in page order, each held with the client
    #[wasm_bindgen(js_name = allHighlights)]
    pub fn all_highlights(&self, id: String, hash: String) -> Promise {
        self.run(move |client| async move {
            let item = read_ref(&id, &hash)?;
            let read = (&client)
                .all_highlights(item)
                .await
                .map_err(|error| error.to_js())?;
            Ok(read
                .into_iter()
                .map(|held| JsValue::from(PageHighlights::held(held)))
                .collect::<Array>()
                .into())
        })
    }

    /// write pages' highlights, the page ids `pages` beside their files `files`, resolving to
    /// the document's new reference and the files as written
    #[wasm_bindgen(js_name = putHighlights)]
    pub fn put_highlights(
        &self,
        id: String,
        hash: String,
        pages: Vec<String>,
        mut files: Vec<PageHighlights>,
    ) -> Promise {
        self.run(move |client| async move {
            let item = read_ref(&id, &hash)?;
            let ids = page_ids(&pages)?;
            let done = client
                .put_many_highlights(
                    item,
                    ids.into_iter()
                        .zip(files.iter_mut().map(PageHighlights::inner_mut)),
                )
                .await
                .map_err(|error| put_page_error(&error, rmapi::files::FileName::Highlights))?;
            let written: Array = files.into_iter().map(JsValue::from).collect();
            Ok(Array::of2(&item_ref(done), &written).into())
        })
    }

    /// every file of a document, zipped under the names the cloud gives them
    #[wasm_bindgen(js_name = documentArchive)]
    pub fn document_archive(&self, id: String, hash: String) -> Promise {
        self.run(move |client| async move {
            let item = read_ref(&id, &hash)?;
            let bytes = client
                .document_archive(item)
                .await
                .map_err(|error| error.to_js())?;
            Ok(Uint8Array::from(&bytes[..]).into())
        })
    }

    /// create a document from an archive `documentArchive` made
    #[wasm_bindgen(js_name = createDocumentFromArchive)]
    pub fn create_document_from_archive(
        &self,
        archive: Vec<u8>,
        name: Option<String>,
        place: Option<String>,
        folder_id: Option<String>,
        folder_hash: Option<String>,
        max_bytes: Option<u64>,
    ) -> Promise {
        self.run(move |client| async move {
            let parent = place
                .map(|place| destination(&place, folder_id, folder_hash))
                .transpose()?;
            let options = ArchiveOptions {
                parent,
                name: name.as_deref(),
                max_bytes: max_bytes.unwrap_or(ArchiveOptions::DEFAULT_MAX_BYTES),
            };
            let created = client
                .create_document_from_archive(&archive, &options)
                .await
                .map_err(|error| error.to_js())?;
            Ok(item_ref(created))
        })
    }

    /// drop what the client caches of items the account no longer lists
    #[wasm_bindgen(js_name = pruneCache)]
    pub fn prune_cache(&self) -> Promise {
        self.run(|client| async move {
            client.prune_cache().await.map_err(|error| error.to_js())?;
            Ok(JsValue::UNDEFINED)
        })
    }
}

/// the page ids `pages`
fn page_ids(pages: &[String]) -> Result<Vec<PageId>, JsValue> {
    pages.iter().map(|page| page_id(page)).collect()
}

/// the `.content` classes, for a put of each
#[wasm_bindgen]
impl Client {
    /// write a document's `.content` with its edits
    #[wasm_bindgen(js_name = putDocumentContent)]
    pub fn put_document_content(
        &self,
        id: String,
        hash: String,
        content: &DocumentContent,
    ) -> Promise {
        let mut content = content.clone();
        self.run(move |client| async move {
            let item = read_ref::<Document>(&id, &hash)?;
            let done = client
                .put_content(item, content.inner_mut())
                .await
                .map_err(|error| item_error(&error, Some("document")))?;
            Ok(Array::of2(&item_ref(done), &content.into()).into())
        })
    }

    /// write a folder's `.content` with its edits
    #[wasm_bindgen(js_name = putFolderContent)]
    pub fn put_folder_content(&self, id: String, hash: String, content: &FolderContent) -> Promise {
        let mut content = content.clone();
        self.run(move |client| async move {
            let item = read_ref::<Folder>(&id, &hash)?;
            let done = client
                .put_content(item, content.inner_mut())
                .await
                .map_err(|error| item_error(&error, Some("folder")))?;
            Ok(Array::of2(&item_ref(done), &content.into()).into())
        })
    }

    /// write a template's `.content` with its edits
    #[wasm_bindgen(js_name = putTemplateContent)]
    pub fn put_template_content(
        &self,
        id: String,
        hash: String,
        content: &TemplateContent,
    ) -> Promise {
        let mut content = content.clone();
        self.run(move |client| async move {
            let item = read_ref::<rmapi::kind::Template>(&id, &hash)?;
            let done = client
                .put_content(item, content.inner_mut())
                .await
                .map_err(|error| item_error(&error, Some("template")))?;
            Ok(Array::of2(&item_ref(done), &content.into()).into())
        })
    }

    /// write a template's `.template` with its edits
    #[wasm_bindgen(js_name = putTemplate)]
    pub fn put_template(&self, id: String, hash: String, template: &Template) -> Promise {
        let mut template = template.clone();
        self.run(move |client| async move {
            let item = read_ref::<rmapi::kind::Template>(&id, &hash)?;
            let done = client
                .put_template(item, template.inner_mut())
                .await
                .map_err(|error| item_error(&error, Some("template")))?;
            Ok(Array::of2(&item_ref(done), &template.into()).into())
        })
    }
}
