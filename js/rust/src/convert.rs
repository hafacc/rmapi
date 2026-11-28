//! conversions of values and errors across the boundary
//!
//! Every failure crosses as an instance of one of the error classes of `rmapi-js`, named by
//! the variant that failed, made by the factory [`set_hooks`] installs. A Rust error family
//! maps each of its variants to its class through [`JsError`]; a variant that holds an
//! account error is that error's class.

use js_sys::{Array, Function, Reflect};
use rmapi::{
    AlreadyOpen, BodyKind, ConnectCodeError, DeviceId, Error, FileHash, ItemId, ItemKind, ItemRef,
    OtherDevice, PageId, TokenError, ValidationError,
};
use serde::Serialize;
use serde::de::DeserializeOwned;
use std::cell::RefCell;
use std::fmt::{self, Display, Formatter};
use wasm_bindgen::prelude::*;

/// a JavaScript failure, with its text and the value thrown
#[derive(Debug, Clone)]
pub struct JsFailure {
    message: String,
    thrown: Option<JsValue>,
}

impl JsFailure {
    pub(crate) fn new(message: impl Into<String>) -> Self {
        Self {
            message: message.into(),
            thrown: None,
        }
    }

    /// this as the failure of a body's `upload` or `hash`, where an `UnavailableError` the
    /// platform threw names a stored body the store does not hold
    pub(crate) fn of_body(self) -> rmapi::platform::BodyFailure<Self> {
        match self.thrown.as_ref().and_then(unavailable_hash) {
            Some(hash) => rmapi::platform::BodyFailure::Unavailable(hash),
            None => rmapi::platform::BodyFailure::Platform(self),
        }
    }
}

impl From<JsValue> for JsFailure {
    fn from(value: JsValue) -> Self {
        let message = match value.dyn_ref::<js_sys::Error>() {
            Some(error) => String::from(error.message()),
            None => value.as_string().unwrap_or_else(|| format!("{value:?}")),
        };
        Self {
            message,
            thrown: Some(value),
        }
    }
}

impl Display for JsFailure {
    fn fmt(&self, formatter: &mut Formatter<'_>) -> fmt::Result {
        formatter.write_str(&self.message)
    }
}

impl std::error::Error for JsFailure {}

/// the functions `rmapi-js` hands the module once it loads
#[derive(Default)]
struct Hooks {
    /// `(name, message) => Error`
    error: Option<Function>,
    /// `(id, hash, kind) => ItemRef`, where `kind` is `undefined` for a reference of no kind
    item_ref: Option<Function>,
}

thread_local! {
    static HOOKS: RefCell<Hooks> = RefCell::default();
}

/// install the factories of errors and of item references
#[wasm_bindgen(js_name = setHooks)]
pub fn set_hooks(error: Function, item_ref: Function) {
    HOOKS.with(|hooks| {
        *hooks.borrow_mut() = Hooks {
            error: Some(error),
            item_ref: Some(item_ref),
        };
    });
}

/// a JavaScript error of the class named `name`
pub(crate) fn failure(name: &str, message: &str) -> JsValue {
    let factory = HOOKS.with(|hooks| hooks.borrow().error.clone());
    let made = factory.and_then(|factory| {
        factory
            .call2(
                &JsValue::NULL,
                &JsValue::from_str(name),
                &JsValue::from_str(message),
            )
            .ok()
            .filter(JsValue::is_object)
    });
    made.unwrap_or_else(|| {
        let error = js_sys::Error::new(message);
        error.set_name(name);
        error.into()
    })
}

/// a `TypeError` for an argument JavaScript's types could not rule out
pub(crate) fn type_error(message: &str) -> JsValue {
    failure("TypeError", message)
}

/// `error` with `key` set to `value`
pub(crate) fn with_field(error: JsValue, key: &str, value: &JsValue) -> JsValue {
    // setting a property on a fresh error cannot fail
    let _ = Reflect::set(&error, &JsValue::from_str(key), value);
    error
}

/// `error` with `key` set to an item id
pub(crate) fn with_id(error: JsValue, key: &str, id: ItemId) -> JsValue {
    with_field(error, key, &JsValue::from_str(&id.to_string()))
}

/// `error` with what the platform threw as its `cause`, where it threw anything
pub(crate) fn caused(error: JsValue, failure: &JsFailure) -> JsValue {
    match &failure.thrown {
        Some(thrown) => with_field(error, "cause", thrown),
        None => error,
    }
}

/// `error`, marked as one that calling again later may get past
pub(crate) fn transient(error: JsValue, transient: bool) -> JsValue {
    if transient {
        with_field(error, "transient", &JsValue::TRUE)
    } else {
        error
    }
}

/// `error`'s message followed by the message of each of its sources
pub(crate) fn report(error: &dyn std::error::Error) -> String {
    let causes = std::iter::successors(Some(error), |&error| error.source());
    let messages: Vec<String> = causes.map(ToString::to_string).collect();
    messages.join(": ")
}

/// the name of `value`'s variant in camel case, as an error's `reason` or `kind` spells it
pub(crate) fn variant(value: &impl fmt::Debug) -> String {
    let spelled = format!("{value:?}");
    let name = spelled
        .split(|character: char| !character.is_alphanumeric() && character != '_')
        .next()
        .unwrap_or_default();
    let mut characters = name.chars();
    characters.next().map_or_else(String::new, |first| {
        first.to_lowercase().chain(characters).collect()
    })
}

/// `error` with `reason` set to the name of `value`'s variant
pub(crate) fn with_reason(error: JsValue, value: &impl fmt::Debug) -> JsValue {
    with_field(error, "reason", &JsValue::from_str(&variant(value)))
}

/// a failure of class `name`, carrying the whole report of `error`
pub(crate) fn named(name: &str, error: &dyn std::error::Error) -> JsValue {
    failure(name, &report(error))
}

/// an error that crosses as an instance of one of `rmapi-js`'s error classes
pub(crate) trait JsError {
    /// the error as JavaScript sees it
    fn to_js(&self) -> JsValue;
}

impl JsError for Error<JsFailure> {
    fn to_js(&self) -> JsValue {
        let message = report(self);
        let made = match self {
            Self::Transport(thrown) => caused(failure("TransportError", &message), thrown),
            Self::GenerationConflict { sent } => with_field(
                failure("GenerationConflictError", &message),
                "sent",
                &big(sent.to_raw()),
            ),
            Self::Status { status, body } => {
                let name = if self.is_unauthorized() {
                    "UnauthorizedError"
                } else {
                    "ResponseError"
                };
                let error = with_field(failure(name, &message), "status", &JsValue::from(*status));
                with_field(
                    error,
                    "body",
                    &JsValue::from_str(&String::from_utf8_lossy(body)),
                )
            }
            Self::Validation(invalid) => validation(invalid),
            Self::Unanswered { asked, answered } => {
                let made = failure("UnansweredError", &message);
                let made = with_field(made, "asked", &JsValue::from(*asked));
                with_field(made, "answered", &JsValue::from(*answered))
            }
            _ => failure("RmapiError", &message),
        };
        transient(made, self.is_transient())
    }
}

/// a validation failure, with the text that failed where the account sent it
pub(crate) fn validation(error: &ValidationError) -> JsValue {
    let made = with_field(
        named("ValidationError", error),
        "kind",
        &JsValue::from_str(&variant(error.kind())),
    );
    match error.text() {
        Some(text) => with_field(made, "text", &JsValue::from_str(text)),
        None => made,
    }
}

impl JsError for ValidationError {
    fn to_js(&self) -> JsValue {
        validation(self)
    }
}

impl JsError for AlreadyOpen {
    fn to_js(&self) -> JsValue {
        already_open(self)
    }
}

/// the client or library already holds a copy of the page
pub(crate) fn already_open(error: &AlreadyOpen) -> JsValue {
    let made = with_id(named("AlreadyOpenError", error), "id", error.id);
    with_field(made, "page", &JsValue::from_str(&error.page.to_string()))
}

impl JsError for OtherDevice {
    fn to_js(&self) -> JsValue {
        let made = named("OtherDeviceError", self);
        let made = with_field(made, "expected", &device(&self.expected));
        with_field(made, "found", &device(&self.found))
    }
}

fn device(id: &DeviceId) -> JsValue {
    JsValue::from_str(id.as_str())
}

impl JsError for ConnectCodeError {
    fn to_js(&self) -> JsValue {
        with_field(
            named("ConnectCodeError", self),
            "found",
            &JsValue::from(self.found),
        )
    }
}

impl JsError for TokenError {
    fn to_js(&self) -> JsValue {
        with_reason(named("TokenError", self), self)
    }
}

/// an account error or one of the variants of a family, by the class of each
macro_rules! js_error {
    ($family:ty, |$error:ident, $message:ident| { $($pattern:pat => $made:expr,)* }) => {
        impl crate::convert::JsError for $family {
            fn to_js(&self) -> wasm_bindgen::JsValue {
                let $error = self;
                let $message = crate::convert::report(self);
                let made = match $error {
                    $($pattern => $made,)*
                };
                crate::convert::transient(made, self.is_transient())
            }
        }
    };
}
pub(crate) use js_error;

/// the store does not hold a blob it was asked for
pub(crate) fn unavailable(message: &str, hash: FileHash) -> JsValue {
    with_field(
        failure("UnavailableError", message),
        "hash",
        &JsValue::from_str(&hash.to_string()),
    )
}

/// the blob an `UnavailableError` the platform threw names, or `None` for any other value
pub(crate) fn unavailable_hash(thrown: &JsValue) -> Option<FileHash> {
    let field = |key: &str| {
        Reflect::get(thrown, &JsValue::from_str(key))
            .ok()?
            .as_string()
    };
    if field("name")? == "UnavailableError" {
        FileHash::parse(&field("hash")?).ok()
    } else {
        None
    }
}

/// the account no longer lists the item
pub(crate) fn not_found(message: &str, id: ItemId) -> JsValue {
    with_id(failure("NotFoundError", message), "id", id)
}

/// the account lists the item at another hash than the one given
pub(crate) fn hash_changed(message: &str, current: ItemRef, tag: Option<&str>) -> JsValue {
    with_field(
        failure("HashChangedError", message),
        "current",
        &tagged_ref(current, tag),
    )
}

/// a folder asked for no longer exists
pub(crate) fn parent_not_found(message: &str, id: Option<ItemId>, parent: ItemId) -> JsValue {
    let made = with_id(failure("ParentNotFoundError", message), "parent", parent);
    match id {
        Some(id) => with_id(made, "id", id),
        None => made,
    }
}

/// a folder asked for is the item or inside it
pub(crate) fn parent_inside_item(message: &str, id: ItemId, parent: ItemId) -> JsValue {
    let made = with_id(failure("ParentInsideItemError", message), "id", id);
    with_id(made, "parent", parent)
}

/// a document does not list a page
pub(crate) fn page_not_found(message: &str, id: ItemId, page: PageId) -> JsValue {
    let made = with_id(failure("PageNotFoundError", message), "id", id);
    with_field(made, "page", &JsValue::from_str(&page.to_string()))
}

/// a document has no body of the kind asked for
pub(crate) fn no_body(message: &str, id: ItemId, kind: Option<BodyKind>) -> JsValue {
    let made = with_id(failure("NoBodyError", message), "id", id);
    match kind {
        Some(kind) => with_field(made, "kind", &JsValue::from_str(kind.extension())),
        None => made,
    }
}

/// the kind of item a reference of kind `K` is for, or `None` for any kind
pub(crate) trait Kindred: rmapi::kind::Kind {
    /// the kind, if one
    const NAME: Option<&'static str>;
}

impl Kindred for rmapi::kind::Any {
    const NAME: Option<&'static str> = None;
}

impl Kindred for rmapi::kind::Document {
    const NAME: Option<&'static str> = Some("document");
}

impl Kindred for rmapi::kind::Folder {
    const NAME: Option<&'static str> = Some("folder");
}

impl Kindred for rmapi::kind::Template {
    const NAME: Option<&'static str> = Some("template");
}

/// a kind's name, as `rmapi-js` spells it
pub(crate) const fn kind_name(kind: ItemKind) -> &'static str {
    match kind {
        ItemKind::Document => "document",
        ItemKind::Folder => "folder",
        _ => "template",
    }
}

/// a reference as an `ItemRef` of `rmapi-js`, of the class of its kind
pub(crate) fn item_ref<K: Kindred>(item: ItemRef<K>) -> JsValue {
    make_ref(item.id(), item.hash(), K::NAME)
}

/// a reference of no kind as an `ItemRef` of `rmapi-js` of the kind `tag` names
pub(crate) fn tagged_ref(item: ItemRef, tag: Option<&str>) -> JsValue {
    make_ref(item.id(), item.hash(), tag)
}

fn make_ref(id: ItemId, hash: FileHash, kind: Option<&str>) -> JsValue {
    let factory = HOOKS.with(|hooks| hooks.borrow().item_ref.clone());
    let id = JsValue::from_str(&id.to_string());
    let hash = JsValue::from_str(&hash.to_string());
    let kind = kind.map_or(JsValue::UNDEFINED, JsValue::from_str);
    factory
        .and_then(|factory| factory.call3(&JsValue::NULL, &id, &hash, &kind).ok())
        .unwrap_or_else(|| {
            let pair = Array::of3(&id, &hash, &kind);
            pair.into()
        })
}

/// item ids as an array of their text
pub(crate) fn item_ids<'id>(ids: impl IntoIterator<Item = &'id ItemId>) -> Array {
    ids.into_iter()
        .map(|id| JsValue::from_str(&id.to_string()))
        .collect()
}

/// an item id, checked
pub(crate) fn item_id(id: &str) -> Result<ItemId, JsValue> {
    ItemId::parse(id).map_err(|error| named("TypeError", &error))
}

/// a page id, checked
pub(crate) fn page_id(id: &str) -> Result<PageId, JsValue> {
    PageId::parse(id).map_err(|error| named("TypeError", &error))
}

/// a file hash, checked
pub(crate) fn file_hash(hash: &str) -> Result<FileHash, JsValue> {
    FileHash::parse(hash).map_err(|error| named("TypeError", &error))
}

/// the reference of kind `K` an `ItemRef` of `rmapi-js` carries as its id and hash
///
/// `rmapi-js` makes a reference of a kind only from one the core gave, so the kind is not
/// checked again.
pub(crate) fn read_ref<K: rmapi::kind::Kind>(id: &str, hash: &str) -> Result<ItemRef<K>, JsValue> {
    Ok(ItemRef::from_raw(item_id(id)?, file_hash(hash)?))
}

/// `"pdf"` or `"epub"`
pub(crate) fn body_kind(kind: &str) -> Result<BodyKind, JsValue> {
    match kind {
        "pdf" => Ok(BodyKind::Pdf),
        "epub" => Ok(BodyKind::Epub),
        _ => Err(type_error("a body is \"pdf\" or \"epub\"")),
    }
}

/// a value as the plain object JSON would make of it
pub(crate) fn to_js<T: Serialize + ?Sized>(value: &T) -> Result<JsValue, JsValue> {
    value
        .serialize(&serde_wasm_bindgen::Serializer::json_compatible())
        .map_err(|error| named("TypeError", &error))
}

/// a plain object read as `T`
pub(crate) fn from_js<T: DeserializeOwned>(value: JsValue) -> Result<T, JsValue> {
    serde_wasm_bindgen::from_value(value).map_err(|error| named("TypeError", &error))
}

/// a `u64` as a `bigint`
pub(crate) fn big(value: u64) -> JsValue {
    JsValue::from(value)
}
