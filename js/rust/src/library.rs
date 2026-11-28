//! the offline library

use crate::client::{Borrowed, Client, CoreLibrary, DocumentOptionsInput, StoredBody};
use crate::convert::{
    JsError, JsFailure, big, body_kind, caused, failure, item_id, js_error, kind_name, no_body,
    page_id, page_not_found, parent_inside_item, report, to_js, transient, type_error, unavailable,
    with_field, with_id,
};
use crate::files::{Template as Definition, document_content, folder_content};
use crate::platform::{JsPlatform, PlatformObject};
use crate::stop::{Signal, download_reporter, unless_raised};
use futures_util::future::{Either, select};
use js_sys::{Array, Function, Promise, Uint8Array};
use rmapi::files::PagePosition;
use rmapi::library::{
    BodyError, ConflictError, ConflictKind, ConflictReason, ContentConflict, ContentError,
    CopyError, CreateError, DefinitionError, Destination, Document, DocumentPage, DrawingError,
    EditableFile, Entry, FetchError, FileConflict, FileError, Folder, Handles as _,
    HighlightSource, LibraryOptions, LibraryVersion, LoadError, LostChange, LostReason, MoveError,
    NotHeld, OpenPageError, PageError, PageHighlight, Place as _, RestoreError, RootBackup,
    StoreBodyError, SyncError, SyncFailureKind, SyncOptions, SyncOutcome, SyncProgress, SyncReport,
    Template, UntilSentError,
};
use rmapi::{DocumentBody, ItemId, Parent};
use serde::Serialize;
use std::cell::RefCell;
use std::pin::pin;
use std::rc::Rc;
use std::sync::Arc;
use std::time::Duration;
use wasm_bindgen::prelude::*;
use wasm_bindgen_futures::future_to_promise;

type Shared = Arc<CoreLibrary>;

impl JsError for NotHeld {
    fn to_js(&self) -> JsValue {
        not_held(&report(self), self.0)
    }
}

/// the library holds no such item
fn not_held(message: &str, id: ItemId) -> JsValue {
    with_id(failure("NotHeldError", message), "id", id)
}

/// a failure of the platform's store, with what it threw
fn store_failed(message: &str, thrown: &JsFailure) -> JsValue {
    caused(failure("StoreError", message), thrown)
}

/// how a local copy failed, as a `FileConflict` or a `CopyError` names it
const fn copy_reason(error: &CopyError) -> &'static str {
    match error {
        CopyError::NotEditable(_) => "notEditable",
        CopyError::Unavailable(_) => "unavailable",
        CopyError::Damaged(_) => "damaged",
        _ => "other",
    }
}

/// a local copy that was discarded or could not be read
fn copy_error(error: &CopyError) -> JsValue {
    let failed = with_field(
        failure("CopyError", &report(error)),
        "reason",
        &JsValue::from_str(copy_reason(error)),
    );
    match error {
        CopyError::Unavailable(hash) | CopyError::Damaged(hash) => {
            with_field(failed, "hash", &JsValue::from_str(&hash.to_string()))
        }
        _ => failed,
    }
}

/// the item's `.content` is not of the kind the call needs
fn wrong_content(message: &str, id: ItemId, kind: rmapi::ItemKind) -> JsValue {
    with_field(
        with_id(failure("WrongContentError", message), "id", id),
        "kind",
        &JsValue::from_str(kind_name(kind)),
    )
}

/// the template has no `.template`
fn no_definition(message: &str, id: ItemId) -> JsValue {
    with_id(failure("NoDefinitionError", message), "id", id)
}

impl JsError for rmapi::library::PurgeError {
    fn to_js(&self) -> JsValue {
        let message = report(self);
        match self {
            Self::NotHeld(id) => not_held(&message, *id),
            Self::NotInTrash(id) => with_id(failure("NotInTrashError", &message), "id", *id),
            _ => failure("RmapiError", &message),
        }
    }
}

/// a document's archive, zipped a file at a time
#[wasm_bindgen]
#[derive(Debug)]
pub struct ArchiveChunks {
    /// the core's, out while a piece is read
    inner: Rc<RefCell<Option<rmapi::library::ArchiveChunks<Shared>>>>,
}

#[wasm_bindgen]
impl ArchiveChunks {
    /// the next bytes of the zip, or `undefined` once it is all handed out
    ///
    /// It rejects with what `archive` rejects with, and with a `TypeError` while another
    /// call reads.
    #[wasm_bindgen(js_name = nextChunk)]
    pub fn next_chunk(&self) -> Promise {
        let held = Rc::clone(&self.inner);
        future_to_promise(async move {
            let mut chunks = held
                .borrow_mut()
                .take()
                .ok_or_else(|| type_error("the archive is already being read"))?;
            let next = chunks.next_chunk().await;
            *held.borrow_mut() = Some(chunks);
            let next = next.map_err(|error| error.to_js())?;
            Ok(next.map_or(JsValue::UNDEFINED, |chunk| {
                Uint8Array::from(&chunk[..]).into()
            }))
        })
    }
}

impl JsError for MoveError {
    fn to_js(&self) -> JsValue {
        let message = report(self);
        match self {
            Self::NotHeld(id) => not_held(&message, *id),
            Self::ParentInsideItem { id, parent } => parent_inside_item(&message, *id, *parent),
            _ => type_error(&message),
        }
    }
}

impl JsError for RestoreError {
    fn to_js(&self) -> JsValue {
        let message = report(self);
        match self {
            Self::NotHeld(id) => not_held(&message, *id),
            Self::NotInTrash(id) => with_id(failure("NotInTrashError", &message), "id", *id),
            Self::ParentInsideItem { id, parent } => parent_inside_item(&message, *id, *parent),
            Self::ParentInTrash { id, parent } => with_id(
                with_id(failure("ParentInTrashError", &message), "id", *id),
                "parent",
                *parent,
            ),
            _ => type_error(&message),
        }
    }
}

impl JsError for CreateError<JsFailure> {
    fn to_js(&self) -> JsValue {
        let message = report(self);
        match self {
            Self::Body(thrown) => caused(failure("BodyReadError", &message), thrown),
            Self::Store(thrown) => store_failed(&message, thrown),
            Self::Unavailable(hash) => unavailable(&message, *hash),
            _ => failure("RmapiError", &message),
        }
    }
}

js_error!(BodyError<JsFailure>, |error, message| {
    BodyError::Account(account) => account.to_js(),
    BodyError::Store(thrown) => store_failed(&message, thrown),
    BodyError::NotHeld(id) => not_held(&message, *id),
    BodyError::NoBody { id, kind } => no_body(&message, *id, *kind),
    BodyError::Unavailable(hash) => unavailable(&message, *hash),
    _ => failure("RmapiError", &message),
});

js_error!(StoreBodyError<JsFailure>, |error, message| {
    StoreBodyError::Account(account) => account.to_js(),
    StoreBodyError::Store(thrown) => store_failed(&message, thrown),
    StoreBodyError::NotHeld(id) => not_held(&message, *id),
    StoreBodyError::NoBody { id, kind } => no_body(&message, *id, *kind),
    _ => failure("RmapiError", &message),
});

impl JsError for ContentError<JsFailure> {
    fn to_js(&self) -> JsValue {
        let message = report(self);
        match self {
            Self::Store(thrown) => store_failed(&message, thrown),
            Self::NotHeld(id) => not_held(&message, *id),
            Self::WrongContent { id, kind } => wrong_content(&message, *id, *kind),
            Self::PageNotFound { id, page } => page_not_found(&message, *id, *page),
            Self::OtherDocument(page) => with_field(
                failure("OtherDocumentError", &message),
                "page",
                &JsValue::from_str(&page.to_string()),
            ),
            Self::Copy(copy) => copy_error(copy),
            Self::Edit(refused) => refused.to_js(),
            _ => failure("RmapiError", &message),
        }
    }
}

js_error!(PageError<JsFailure>, |error, message| {
    PageError::Account(account) => account.to_js(),
    PageError::Store(thrown) => store_failed(&message, thrown),
    PageError::NotHeld(id) => not_held(&message, *id),
    PageError::WrongContent { id, kind } => wrong_content(&message, *id, *kind),
    PageError::PageNotFound { id, page } => page_not_found(&message, *id, *page),
    PageError::Copy(copy) => copy_error(copy),
    _ => failure("RmapiError", &message),
});

js_error!(OpenPageError<JsFailure>, |error, message| {
    OpenPageError::Account(account) => account.to_js(),
    OpenPageError::Store(thrown) => store_failed(&message, thrown),
    OpenPageError::NotHeld(id) => not_held(&message, *id),
    OpenPageError::WrongContent { id, kind } => wrong_content(&message, *id, *kind),
    OpenPageError::PageNotFound { id, page } => page_not_found(&message, *id, *page),
    OpenPageError::NoPageIds(id) => with_id(failure("NoPageIdsError", &message), "id", *id),
    OpenPageError::Copy(copy) => copy_error(copy),
    OpenPageError::AlreadyOpen(open) => open.to_js(),
    _ => failure("RmapiError", &message),
});

js_error!(DefinitionError<JsFailure>, |error, message| {
    DefinitionError::Account(account) => account.to_js(),
    DefinitionError::Store(thrown) => store_failed(&message, thrown),
    DefinitionError::NotHeld(id) => not_held(&message, *id),
    DefinitionError::NoDefinition(id) => no_definition(&message, *id),
    DefinitionError::Copy(copy) => copy_error(copy),
    _ => failure("RmapiError", &message),
});

js_error!(DrawingError<JsFailure>, |error, message| {
    DrawingError::Account(account) => account.to_js(),
    DrawingError::Store(thrown) => store_failed(&message, thrown),
    DrawingError::NotHeld(id) => not_held(&message, *id),
    DrawingError::NoDefinition(id) => no_definition(&message, *id),
    DrawingError::OnTablet => failure("OnTabletError", &message),
    DrawingError::Copy(copy) => copy_error(copy),
    DrawingError::Layout(layout) => crate::template::layout_error(*layout),
    _ => failure("RmapiError", &message),
});

js_error!(rmapi::library::ExportError<JsFailure>, |error, message| {
    rmapi::library::ExportError::Account(account) => account.to_js(),
    rmapi::library::ExportError::Store(thrown) => store_failed(&message, thrown),
    rmapi::library::ExportError::NotHeld(id) => not_held(&message, *id),
    rmapi::library::ExportError::Copy(copy) => copy_error(copy),
    rmapi::library::ExportError::Unwritable(_) => with_field(
        failure("ArchiveError", &message),
        "reason",
        &JsValue::from_str("unwritable"),
    ),
    _ => failure("RmapiError", &message),
});

impl JsError for ConflictError<JsFailure> {
    fn to_js(&self) -> JsValue {
        let message = report(self);
        match self {
            Self::Store(thrown) => store_failed(&message, thrown),
            Self::Copy(copy) => copy_error(copy),
            _ => failure("ConflictError", &message),
        }
    }
}

js_error!(SyncError<JsFailure>, |error, message| {
    SyncError::Account(account) => account.to_js(),
    SyncError::Store(thrown) => store_failed(&message, thrown),
    SyncError::Save(thrown) => caused(failure("SaveError", &message), thrown),
    _ => failure("RmapiError", &message),
});

js_error!(FetchError<JsFailure>, |error, message| {
    FetchError::Account(account) => account.to_js(),
    FetchError::Store(thrown) => store_failed(&message, thrown),
    _ => failure("RmapiError", &message),
});

js_error!(FileError<JsFailure>, |error, message| {
    FileError::Account(account) => account.to_js(),
    FileError::Store(thrown) => store_failed(&message, thrown),
    FileError::NotHeld(id) => not_held(&message, *id),
    _ => failure("RmapiError", &message),
});

impl JsError for UntilSentError<JsFailure> {
    fn to_js(&self) -> JsValue {
        let message = report(self);
        let made = match self {
            Self::Sync(error) => return error.to_js(),
            Self::TimedOut(Some(last)) => {
                with_field(failure("TimedOutError", &message), "cause", &last.to_js())
            }
            Self::TimedOut(None) => failure("TimedOutError", &message),
            Self::Withheld(ids) => with_field(
                failure("WithheldError", &message),
                "ids",
                &ids.iter()
                    .map(|id| JsValue::from_str(&id.to_string()))
                    .collect::<Array>(),
            ),
            _ => failure("RmapiError", &message),
        };
        transient(made, self.is_transient())
    }
}

impl JsError for LoadError<JsFailure> {
    fn to_js(&self) -> JsValue {
        let message = report(self);
        let reason =
            |made: JsValue, reason: &str| with_field(made, "reason", &JsValue::from_str(reason));
        let made = failure("LoadError", &message);
        match self {
            Self::State(thrown) => reason(caused(made, thrown), "state"),
            Self::Version { found, expected } => {
                let made = with_field(made, "found", &JsValue::from(*found));
                reason(
                    with_field(made, "expected", &JsValue::from(*expected)),
                    "version",
                )
            }
            Self::Malformed(_) => reason(made, "malformed"),
            Self::Gap { expected, found } => {
                let made = with_field(made, "found", &big(*found));
                reason(with_field(made, "expected", &big(*expected)), "gap")
            }
            _ => made,
        }
    }
}

/// the item `id` of `library`
fn entry(library: &Shared, id: &str) -> Result<Entry<Shared>, JsValue> {
    let id = item_id(id)?;
    library
        .entry(id)
        .ok_or_else(|| not_held(&format!("the library has no item {id}"), id))
}

/// the document `id` of `library`
fn document(library: &Shared, id: &str) -> Result<Document<Shared>, JsValue> {
    let id = item_id(id)?;
    library
        .document(id)
        .ok_or_else(|| not_held(&format!("the library has no document {id}"), id))
}

/// the folder `id` of `library`
fn folder(library: &Shared, id: &str) -> Result<Folder<Shared>, JsValue> {
    let id = item_id(id)?;
    library
        .folder(id)
        .ok_or_else(|| not_held(&format!("the library has no folder {id}"), id))
}

/// the template `id` of `library`
fn template(library: &Shared, id: &str) -> Result<Template<Shared>, JsValue> {
    let id = item_id(id)?;
    library
        .template(id)
        .ok_or_else(|| not_held(&format!("the library has no template {id}"), id))
}

/// the error of a tag edit of an item that has no tags
fn untaggable() -> JsValue {
    type_error("only a document or a folder has tags")
}

/// the page of the document `id` that `page` names, or for a page with no id the one at
/// `index`
async fn document_page(
    library: &Shared,
    id: &str,
    page: Option<String>,
    index: u32,
) -> Result<DocumentPage<Shared>, JsValue> {
    let held = document(library, id)?;
    if let Some(page) = page {
        let page = page_id(&page)?;
        held.page(page)
            .await
            .map_err(|error| error.to_js())?
            .ok_or_else(|| {
                page_not_found(
                    &format!("document {} does not list page {page}", held.id()),
                    held.id(),
                    page,
                )
            })
    } else {
        held.pages()
            .await
            .map_err(|error| error.to_js())?
            .nth(usize::try_from(index).unwrap_or(usize::MAX))
            .ok_or_else(|| {
                failure(
                    "RangeError",
                    &format!("document {} has no page at index {index}", held.id()),
                )
            })
    }
}

/// a page as `{ id, index, sourcePage }`, its id left out when it has none
#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
struct PageOut {
    #[serde(skip_serializing_if = "Option::is_none")]
    id: Option<String>,
    index: u32,
    #[serde(skip_serializing_if = "Option::is_none")]
    source_page: Option<u32>,
}

fn page_out(page: &DocumentPage<Shared>) -> Result<JsValue, JsValue> {
    to_js(&PageOut {
        id: page.id().map(|id| id.to_string()),
        index: page.index(),
        source_page: page.source_page(),
    })
}

#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
struct RectangleOut {
    x: f64,
    y: f64,
    width: f64,
    height: f64,
}

#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
struct HighlightOut {
    text: String,
    color: u32,
    #[serde(skip_serializing_if = "Option::is_none")]
    start: Option<u32>,
    #[serde(skip_serializing_if = "Option::is_none")]
    length: Option<u32>,
    rectangles: Vec<RectangleOut>,
    source: &'static str,
}

impl HighlightOut {
    fn of(highlight: PageHighlight) -> Self {
        Self {
            text: highlight.text,
            color: highlight.color.code(),
            start: highlight.start,
            length: highlight.length,
            rectangles: highlight
                .rectangles
                .iter()
                .map(|rectangle| RectangleOut {
                    x: rectangle.x,
                    y: rectangle.y,
                    width: rectangle.width,
                    height: rectangle.height,
                })
                .collect(),
            source: match highlight.source {
                HighlightSource::Highlights => "highlights",
                _ => "page",
            },
        }
    }
}

/// the file of `held` named `name` in its index
fn entry_file<'item>(
    held: &'item Entry<Shared>,
    name: &str,
) -> Result<rmapi::library::EntryFile<'item, Shared>, JsValue> {
    let item = held.id();
    held.files()
        .find(|file| file.name().display(item).to_string() == name)
        .ok_or_else(|| type_error(&format!("item {item} lists no file {name}")))
}

/// `"start"` or `"end"`
fn position(at: &str) -> Result<PagePosition, JsValue> {
    match at {
        "start" => Ok(PagePosition::Start),
        "end" => Ok(PagePosition::End),
        _ => Err(type_error("a page goes at \"start\" or \"end\"")),
    }
}

/// `"root"`, `"trash"`, or `"folder"` with the folder's id
fn destination(
    library: &Shared,
    place: &str,
    id: Option<String>,
) -> Result<Destination<Shared>, JsValue> {
    match (place, id) {
        ("root", _) => Ok(Destination::Root),
        ("trash", _) => Ok(Destination::Trash),
        ("folder", Some(id)) => Ok(Destination::Folder(folder(library, &id)?)),
        _ => Err(type_error(
            "a destination is the root, the trash or a folder",
        )),
    }
}

fn ids(ids: impl IntoIterator<Item = ItemId>) -> Array {
    ids.into_iter()
        .map(|id| JsValue::from_str(&id.to_string()))
        .collect()
}

fn version_out(version: LibraryVersion) -> JsValue {
    let (stamp, number) = version.to_raw();
    Array::of2(&JsValue::from(stamp), &big(number)).into()
}

#[derive(Serialize)]
#[serde(tag = "stage", rename_all = "camelCase")]
enum ProgressOut {
    Fetching(FetchOut),
    Sending(SendOut),
}

/// a sync's progress, passed on to a callback that may be absent
fn reporter(on_progress: Option<Function>) -> impl FnMut(SyncProgress) {
    move |progress| {
        let out = match progress {
            SyncProgress::Fetching(fetch) => ProgressOut::Fetching(FetchOut::of(&fetch)),
            SyncProgress::Sending(send) => ProgressOut::Sending(SendOut::of(&send)),
            _ => return,
        };
        if let (Some(callback), Ok(value)) = (&on_progress, to_js(&out)) {
            // a progress display that throws does not stop a sync
            let _ = callback.call1(&JsValue::NULL, &value);
        }
    }
}

#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
struct FetchOut {
    loaded: usize,
    total: usize,
    discovered: usize,
    #[serde(skip_serializing_if = "Option::is_none")]
    last: Option<String>,
}

impl FetchOut {
    fn of(fetch: &rmapi::library::FetchProgress) -> Self {
        Self {
            loaded: fetch.loaded,
            total: fetch.total,
            discovered: fetch.discovered,
            last: fetch.last.as_ref().map(ToString::to_string),
        }
    }
}

#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
struct SendOut {
    sent: usize,
    total: usize,
    sent_bytes: u64,
    total_bytes: u64,
}

impl SendOut {
    const fn of(send: &rmapi::library::SendProgress) -> Self {
        Self {
            sent: send.sent,
            total: send.total,
            sent_bytes: send.sent_bytes,
            total_bytes: send.total_bytes,
        }
    }
}

#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
struct FailureOut {
    at: u64,
    message: String,
    kind: &'static str,
}

#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
struct StatusOut {
    active: usize,
    #[serde(skip_serializing_if = "Option::is_none")]
    fetching: Option<FetchOut>,
    #[serde(skip_serializing_if = "Option::is_none")]
    sending: Option<SendOut>,
    #[serde(skip_serializing_if = "Option::is_none")]
    last_failure: Option<FailureOut>,
}

#[derive(Serialize)]
#[serde(tag = "kind", rename_all = "camelCase")]
enum ChangeOut {
    Created,
    Renamed { name: String },
    Moved { parent: String },
    Starred { starred: bool },
    LastOpened { page: u32 },
    Purged,
    Other,
}

impl ChangeOut {
    fn of(change: LostChange<'_>) -> Self {
        match change {
            LostChange::Created => Self::Created,
            LostChange::Renamed(name) => Self::Renamed {
                name: name.to_owned(),
            },
            LostChange::Moved(parent) => Self::Moved {
                parent: parent_text(parent),
            },
            LostChange::Starred(starred) => Self::Starred { starred },
            LostChange::LastOpened(page) => Self::LastOpened { page },
            LostChange::Purged => Self::Purged,
            _ => Self::Other,
        }
    }
}

fn parent_text(parent: Parent) -> String {
    match parent {
        Parent::Root => String::new(),
        Parent::Trash => "trash".to_owned(),
        Parent::Folder(id) => id.to_string(),
    }
}

#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
struct LostOut {
    id: String,
    change: ChangeOut,
    reason: &'static str,
    #[serde(skip_serializing_if = "Option::is_none")]
    overruled_by: Option<ChangeOut>,
}

const fn lost_reason(reason: LostReason) -> &'static str {
    match reason {
        LostReason::Overruled => "overruled",
        LostReason::Purged => "purged",
        LostReason::Restored => "restored",
        LostReason::MovedOut => "movedOut",
        LostReason::FolderPurged => "folderPurged",
        LostReason::NoBody => "noBody",
        LostReason::Unrecoverable => "unrecoverable",
        _ => "other",
    }
}

#[derive(Serialize)]
struct FileOut {
    id: String,
    file: &'static str,
    #[serde(skip_serializing_if = "Option::is_none")]
    page: Option<String>,
}

impl FileOut {
    fn of(id: ItemId, file: EditableFile) -> Self {
        let (kind, page) = match file {
            EditableFile::Page(page) => ("page", Some(page.to_string())),
            EditableFile::Template => ("template", None),
            _ => ("content", None),
        };
        Self {
            id: id.to_string(),
            file: kind,
            page,
        }
    }
}

#[derive(Serialize)]
struct ConflictOut {
    id: String,
    file: &'static str,
    #[serde(skip_serializing_if = "Option::is_none")]
    page: Option<String>,
    reason: &'static str,
    #[serde(skip_serializing_if = "Option::is_none")]
    copy: Option<&'static str>,
    #[serde(skip_serializing_if = "Option::is_none")]
    content: Option<&'static str>,
    message: String,
    hash: String,
}

/// why a `.content` could not be merged, as a `FileConflict`'s `content` names it
const fn content_conflict(conflict: &ContentConflict) -> &'static str {
    match conflict {
        ContentConflict::Authors(_) => "authors",
        ContentConflict::Kinds => "kinds",
        ContentConflict::Unreadable => "unreadable",
        _ => "other",
    }
}

/// the error a conflict's reason holds: a `MergeError`, a `ResolveError`, the `AuthorError`
/// of a `.content` whose author tables cannot be combined, or the `CopyError` of a local copy
/// that could not be read
fn conflict_error(reason: &ConflictReason) -> Option<JsValue> {
    match reason {
        ConflictReason::Page(error) => Some(error.to_js()),
        ConflictReason::Unresolved(error) => Some(error.to_js()),
        ConflictReason::Content(ContentConflict::Authors(error)) => Some(error.to_js()),
        ConflictReason::Unreadable(copy) => Some(copy_error(copy)),
        _ => None,
    }
}

/// set each of `conflicts`, plain objects of `files`, to carry the error its reason holds
fn with_conflict_errors<'file>(
    conflicts: &JsValue,
    files: impl IntoIterator<Item = &'file FileConflict>,
) {
    let listed = Array::from(conflicts);
    for (conflict, file) in listed.iter().zip(files) {
        if let Some(error) = conflict_error(file.reason()) {
            let _ = js_sys::Reflect::set(&conflict, &JsValue::from_str("error"), &error);
        }
    }
}

const fn conflict_kind(kind: ConflictKind) -> &'static str {
    match kind {
        ConflictKind::Page => "page",
        ConflictKind::Unresolved => "unresolved",
        ConflictKind::Content => "content",
        ConflictKind::Purged => "purged",
        ConflictKind::PageDeleted => "pageDeleted",
        ConflictKind::Unreadable => "unreadable",
        ConflictKind::Unrecoverable => "unrecoverable",
        ConflictKind::AccountUnreadable => "accountUnreadable",
        _ => "other",
    }
}

impl ConflictOut {
    fn of(conflict: &FileConflict) -> Self {
        let file = FileOut::of(conflict.id(), conflict.file());
        Self {
            id: file.id,
            file: file.file,
            page: file.page,
            reason: conflict_kind(conflict.reason().kind()),
            copy: match conflict.reason() {
                ConflictReason::Unreadable(copy) => Some(copy_reason(copy)),
                _ => None,
            },
            content: match conflict.reason() {
                ConflictReason::Content(content) => Some(content_conflict(content)),
                _ => None,
            },
            message: conflict.reason().to_string(),
            hash: conflict.hash().to_string(),
        }
    }
}

#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
struct BackupOut {
    hash: String,
    generation: u64,
    replaced_at: u64,
}

impl BackupOut {
    fn of(backup: &RootBackup) -> Self {
        Self {
            hash: backup.hash.to_string(),
            generation: backup.generation.to_raw(),
            replaced_at: backup.replaced_at,
        }
    }
}

#[derive(Serialize)]
struct OverwrittenOut {
    id: String,
    fields: Vec<String>,
}

#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
struct ReportOut {
    discovered: usize,
    lost_edits: Vec<LostOut>,
    not_found: Vec<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    replaced_root: Option<BackupOut>,
    skipped: Vec<String>,
    merged: Vec<FileOut>,
    conflicts: Vec<ConflictOut>,
    overwritten: Vec<OverwrittenOut>,
    recovered: Vec<String>,
}

fn texts(ids: &[ItemId]) -> Vec<String> {
    ids.iter().map(ToString::to_string).collect()
}

impl ReportOut {
    fn of(report: &SyncReport) -> Self {
        Self {
            discovered: report.discovered(),
            lost_edits: report
                .lost_edits()
                .iter()
                .map(|lost| LostOut {
                    id: lost.id().to_string(),
                    change: ChangeOut::of(lost.change()),
                    reason: lost_reason(lost.reason()),
                    overruled_by: lost.overruled_by().map(ChangeOut::of),
                })
                .collect(),
            not_found: texts(report.not_found()),
            replaced_root: report.replaced_root().as_ref().map(BackupOut::of),
            skipped: texts(report.skipped()),
            merged: report
                .merged()
                .iter()
                .map(|file| FileOut::of(file.id(), file.file()))
                .collect(),
            conflicts: report.conflicts().iter().map(ConflictOut::of).collect(),
            overwritten: report
                .overwritten()
                .iter()
                .map(|overwritten| OverwrittenOut {
                    id: overwritten.id().to_string(),
                    fields: overwritten.fields().iter().map(str::to_owned).collect(),
                })
                .collect(),
            recovered: texts(report.recovered()),
        }
    }
}

#[derive(Serialize)]
#[serde(tag = "kind", rename_all = "camelCase")]
enum OutcomeOut {
    UpToDate {
        report: ReportOut,
    },
    Synced {
        sent: usize,
        retries: u32,
        passes: u32,
        report: ReportOut,
    },
    Contended {
        retries: u32,
        report: ReportOut,
    },
}

fn outcome(outcome: &SyncOutcome) -> Result<JsValue, JsValue> {
    let out = match outcome {
        SyncOutcome::UpToDate { report } => OutcomeOut::UpToDate {
            report: ReportOut::of(report),
        },
        SyncOutcome::Synced {
            sent,
            retries,
            passes,
            report,
        } => OutcomeOut::Synced {
            sent: *sent,
            retries: *retries,
            passes: *passes,
            report: ReportOut::of(report),
        },
        // an outcome this version does not know reads as one that left edits queued
        other => OutcomeOut::Contended {
            retries: other.retries(),
            report: ReportOut::of(other.report()),
        },
    };
    let made = to_js(&out)?;
    let report = js_sys::Reflect::get(&made, &JsValue::from_str("report"))?;
    let conflicts = js_sys::Reflect::get(&report, &JsValue::from_str("conflicts"))?;
    with_conflict_errors(&conflicts, outcome.report().conflicts());
    Ok(made)
}

/// a flag that ends a `waitForChange`
#[wasm_bindgen]
#[derive(Debug, Default)]
pub struct Cancel {
    pub(crate) signal: Rc<Signal>,
}

#[wasm_bindgen]
impl Cancel {
    /// a flag not yet raised
    #[wasm_bindgen(constructor)]
    #[must_use]
    pub fn new() -> Self {
        Self::default()
    }

    /// end every wait this was passed to
    pub fn cancel(&self) {
        self.signal.raise();
    }
}

/// a library that would not load, which can start again empty
#[wasm_bindgen]
#[derive(Debug)]
pub struct LoadFailed {
    /// `None` once started again
    held: RefCell<Option<rmapi::library::LoadFailed<JsPlatform>>>,
}

#[wasm_bindgen]
impl LoadFailed {
    /// clear the platform's state store and start an empty library of the client
    #[wasm_bindgen(js_name = startFresh)]
    pub fn start_fresh(&self, fetch_pages: bool) -> Promise {
        let Some(failed) = self.held.borrow_mut().take() else {
            return Promise::reject(&type_error("the library was already started again"));
        };
        future_to_promise(async move {
            let options = LibraryOptions { fetch_pages };
            match failed.start_fresh(&options).await {
                Ok(library) => Ok(Library::of(library).into()),
                Err(again) => Err(load_failed(again)),
            }
        })
    }
}

/// the `LoadError` of `failed`, holding it as `failed`
fn load_failed(failed: rmapi::library::LoadFailed<JsPlatform>) -> JsValue {
    let error = failed.error().to_js();
    let held = LoadFailed {
        held: RefCell::new(Some(failed)),
    };
    with_field(error, "failed", &held.into())
}

/// the offline library
#[wasm_bindgen]
#[derive(Debug)]
pub struct Library {
    /// the library, until it is signed out of
    held: RefCell<Option<Shared>>,
}

impl Library {
    fn of(library: CoreLibrary) -> Self {
        Self {
            held: RefCell::new(Some(Arc::new(library))),
        }
    }

    /// the library, or a `SignedOutError` once it was signed out of
    fn held(&self) -> Result<Shared, JsValue> {
        self.held
            .borrow()
            .clone()
            .ok_or_else(|| failure("SignedOutError", "the library was signed out of"))
    }

    /// run `call` on the library, as a promise
    fn run<F, Fut>(&self, call: F) -> Promise
    where
        F: FnOnce(Shared) -> Fut + 'static,
        Fut: Future<Output = Result<JsValue, JsValue>> + 'static,
    {
        match self.held() {
            Ok(held) => future_to_promise(call(held)),
            Err(error) => Promise::reject(&error),
        }
    }
}

#[wasm_bindgen]
impl Library {
    /// rebuild the library `client`'s platform saved, sharing the client
    ///
    /// A `LoadError` it rejects with holds a `LoadFailed` as `failed`.
    pub fn load(client: &Client, fetch_pages: bool) -> Promise {
        let core = client.core();
        future_to_promise(async move {
            let options = LibraryOptions { fetch_pages };
            match CoreLibrary::load(core, &options).await {
                Ok(library) => Ok(Self::of(library).into()),
                Err(failed) => Err(load_failed(failed)),
            }
        })
    }

    /// every item, as a buffer of kind 3
    ///
    /// # Errors
    /// A `SignedOutError` once signed out of.
    pub fn tree(&self) -> Result<Uint8Array, JsValue> {
        let held = self.held()?;
        let bytes = rmapi::views::library::encode_tree(&held.entries());
        Ok(Uint8Array::from(&bytes[..]))
    }

    /// the ids of the topmost stray items, in id order
    ///
    /// # Errors
    /// A `SignedOutError` once signed out of.
    pub fn stray(&self) -> Result<Array, JsValue> {
        Ok(ids(self.held()?.stray().children().map(|entry| entry.id())))
    }

    /// the items changed since the version `[stamp, number]`, as a buffer of kind 3, or
    /// `undefined` if the library no longer remembers it
    ///
    /// # Errors
    /// A `SignedOutError` once signed out of.
    #[wasm_bindgen(js_name = changesSince)]
    pub fn changes_since(&self, stamp: u32, number: u64) -> Result<Option<Uint8Array>, JsValue> {
        let held = self.held()?;
        let since = LibraryVersion::from_raw((stamp, number));
        Ok(held
            .changes_since(since)
            .map(|changes| Uint8Array::from(&rmapi::views::library::encode_delta(&changes)[..])))
    }

    /// the version now, as `[stamp, number]`
    ///
    /// # Errors
    /// A `SignedOutError` once signed out of.
    pub fn version(&self) -> Result<JsValue, JsValue> {
        Ok(version_out(self.held()?.version()))
    }

    /// resolve with the first version past `[stamp, number]`, or `null` once `cancel` is
    /// raised
    #[wasm_bindgen(js_name = waitForChange)]
    pub fn wait_for_change(&self, stamp: u32, number: u64, cancel: &Cancel) -> Promise {
        let signal = Rc::clone(&cancel.signal);
        self.run(move |library| async move {
            let since = LibraryVersion::from_raw((stamp, number));
            let changed = pin!(library.wait_for_change(since));
            match select(changed, pin!(signal.raised())).await {
                Either::Left((version, _)) => Ok(version_out(version)),
                Either::Right(_) => Ok(JsValue::NULL),
            }
        })
    }

    /// what the syncs are doing
    ///
    /// # Errors
    /// A `SignedOutError` once signed out of.
    pub fn status(&self) -> Result<JsValue, JsValue> {
        let status = self.held()?.status();
        to_js(&StatusOut {
            active: status.active,
            fetching: status.fetching.as_ref().map(FetchOut::of),
            sending: status.sending.as_ref().map(SendOut::of),
            last_failure: status.last_failure.map(|last| FailureOut {
                at: last.at,
                message: last.message,
                kind: match last.kind {
                    SyncFailureKind::Offline => "offline",
                    SyncFailureKind::Unauthorized => "unauthorized",
                    SyncFailureKind::Transient => "transient",
                    _ => "other",
                },
            }),
        })
    }

    /// when a fetch last finished, in epoch milliseconds
    ///
    /// # Errors
    /// A `SignedOutError` once signed out of.
    #[wasm_bindgen(js_name = lastSyncedAt)]
    pub fn last_synced_at(&self) -> Result<Option<f64>, JsValue> {
        Ok(self.held()?.last_synced_at().map(crate::files::millis))
    }

    /// the number of edits waiting to be sent
    ///
    /// # Errors
    /// A `SignedOutError` once signed out of.
    pub fn unsent(&self) -> Result<usize, JsValue> {
        Ok(self.held()?.unsent())
    }

    /// the roots replaced by writes that purged something, oldest first
    ///
    /// # Errors
    /// A `SignedOutError` once signed out of.
    #[wasm_bindgen(js_name = rootHistory)]
    pub fn root_history(&self) -> Result<JsValue, JsValue> {
        let history: Vec<BackupOut> = self
            .held()?
            .root_history()
            .map(|backup| BackupOut::of(&backup))
            .collect();
        to_js(&history)
    }

    /// the document files whose local edits were not sent
    ///
    /// # Errors
    /// A `SignedOutError` once signed out of.
    pub fn conflicts(&self) -> Result<JsValue, JsValue> {
        let held = self.held()?;
        let kept: Vec<_> = held.conflicts().collect();
        let conflicts: Vec<ConflictOut> = kept
            .iter()
            .map(|conflict| ConflictOut::of(conflict.file()))
            .collect();
        let made = to_js(&conflicts)?;
        with_conflict_errors(&made, kept.iter().map(rmapi::library::Conflict::file));
        Ok(made)
    }

    /// the bytes the local edits of a kept conflict make
    #[wasm_bindgen(js_name = conflictBytes)]
    pub fn conflict_bytes(
        &self,
        id: String,
        file: String,
        page: Option<String>,
        hash: String,
    ) -> Promise {
        self.run(move |library| async move {
            let conflict = kept(&library, &id, &file, page, &hash)?;
            let bytes = conflict.bytes().await.map_err(|error| error.to_js())?;
            Ok(Uint8Array::from(&bytes[..]).into())
        })
    }

    /// discard a kept conflict, returning whether it was still kept
    ///
    /// # Errors
    /// A `SignedOutError` once signed out of.
    #[wasm_bindgen(js_name = discardConflict)]
    pub fn discard_conflict(
        &self,
        id: &str,
        file: &str,
        page: Option<String>,
        hash: &str,
    ) -> Result<bool, JsValue> {
        let library = self.held()?;
        match kept(&library, id, file, page, hash) {
            Ok(conflict) => Ok(conflict.discard()),
            Err(_) => Ok(false),
        }
    }

    /// save what changed since the last save
    pub fn save(&self) -> Promise {
        self.run(|library| async move {
            library.save().await.map_err(|thrown| {
                caused(
                    failure("SaveError", "the library could not be saved"),
                    &thrown,
                )
            })?;
            Ok(JsValue::UNDEFINED)
        })
    }

    /// fetch the account, merge the queued edits and send them
    pub fn sync(&self, join_running: bool, on_progress: Option<Function>) -> Promise {
        self.run(move |library| async move {
            let options = SyncOptions { join_running };
            let done = library
                .sync_with_progress(&options, reporter(on_progress))
                .await
                .map_err(|error| error.to_js())?;
            outcome(&done)
        })
    }

    /// sync until every edit made before the call is sent, or `timeoutMillis` pass, never for infinity
    #[wasm_bindgen(js_name = syncUntilSent)]
    pub fn sync_until_sent(&self, timeout_millis: f64, on_progress: Option<Function>) -> Promise {
        self.run(move |library| async move {
            let timeout = Duration::try_from_secs_f64(timeout_millis.max(0.0) / 1000.0)
                .unwrap_or(Duration::MAX);
            let done = library
                .sync_until_sent_with_progress(timeout, reporter(on_progress))
                .await
                .map_err(|error| error.to_js())?;
            outcome(&done)
        })
    }

    /// delete blobs the library no longer refers to
    #[wasm_bindgen(js_name = pruneStore)]
    pub fn prune_store(&self) -> Promise {
        self.run(|library| async move {
            library.prune_store().await.map_err(|error| error.to_js())?;
            Ok(JsValue::UNDEFINED)
        })
    }

    /// the tags of a page of document `id`, with the edits not yet sent
    #[wasm_bindgen(js_name = pageTags)]
    pub fn page_tags(&self, id: String, page: Option<String>, index: u32) -> Promise {
        self.run(move |library| async move {
            Ok(document_page(&library, &id, page, index)
                .await?
                .tags()
                .map(JsValue::from_str)
                .collect::<Array>()
                .into())
        })
    }

    /// every tag name in use outside the trash
    pub fn tags(&self) -> Promise {
        self.run(|library| async move {
            let names = library
                .tags()
                .await
                .map_err(|thrown| store_failed("the store could not be read", &thrown))?;
            Ok(names
                .iter()
                .map(JsValue::from_str)
                .collect::<Array>()
                .into())
        })
    }

    /// empty the store, the cache and the saved state, and drop the library
    #[wasm_bindgen(js_name = signOut)]
    pub fn sign_out(&self) -> Promise {
        let Some(shared) = self.held.borrow_mut().take() else {
            return Promise::reject(&failure("SignedOutError", "the library was signed out of"));
        };
        match Arc::try_unwrap(shared) {
            Ok(library) => future_to_promise(async move {
                library.sign_out().await.map_err(|thrown| {
                    store_failed("the library's state could not be emptied", &thrown)
                })?;
                Ok(JsValue::UNDEFINED)
            }),
            Err(shared) => {
                *self.held.borrow_mut() = Some(shared);
                Promise::reject(&failure(
                    "LibraryInUseError",
                    "an open page or a running call holds the library",
                ))
            }
        }
    }

    /// create a folder in `place`, returning its id
    ///
    /// # Errors
    /// A `NotHeldError` for a folder the library does not hold.
    #[wasm_bindgen(js_name = createFolder)]
    pub fn create_folder(
        &self,
        place: &str,
        folder_id: Option<String>,
        name: &str,
    ) -> Result<String, JsValue> {
        let library = self.held()?;
        let made = match destination(&library, place, folder_id)? {
            Destination::Root => library.root().create_folder(name),
            Destination::Trash => library.trash().create_folder(name),
            Destination::Folder(folder) => folder.create_folder(name),
        };
        Ok(made.id().to_string())
    }

    /// create a template of `definition` in `place`, returning its id
    #[wasm_bindgen(js_name = createTemplate)]
    pub fn create_template(
        &self,
        place: String,
        folder_id: Option<String>,
        definition: &Definition,
    ) -> Promise {
        let mut definition = definition.clone();
        self.run(move |library| async move {
            let definition = definition.inner_mut();
            let made = match destination(&library, &place, folder_id)? {
                Destination::Root => library.root().create_template(definition).await,
                Destination::Trash => library.trash().create_template(definition).await,
                Destination::Folder(folder) => folder.create_template(definition).await,
            };
            let made = made.map_err(|thrown| store_failed(&report(&thrown), &thrown))?;
            Ok(JsValue::from_str(&made.id().to_string()))
        })
    }

    /// a template's definition with the edits not yet sent
    pub fn definition(&self, id: String) -> Promise {
        self.run(move |library| async move {
            let definition = template(&library, &id)?
                .definition()
                .await
                .map_err(|error| error.to_js())?;
            Ok(Definition::new(definition).into())
        })
    }

    /// queue the edits made to `definition` as edits of the template `id`, returning the
    /// definition with them taken as made
    #[wasm_bindgen(js_name = putDefinition)]
    pub fn put_definition(&self, id: String, definition: &Definition) -> Promise {
        let mut definition = definition.clone();
        self.run(move |library| async move {
            template(&library, &id)?
                .put_definition(definition.inner_mut())
                .await
                .map_err(|error| error.to_js())?;
            Ok(definition.into())
        })
    }

    /// create a document in `place` from a body handed in or stored, returning its id
    #[wasm_bindgen(js_name = createDocument)]
    #[expect(clippy::too_many_arguments, reason = "a body and a place, flattened")]
    pub fn create_document(
        &self,
        place: String,
        folder_id: Option<String>,
        name: String,
        body: JsValue,
        stored: Option<StoredBody>,
        kind: String,
        options: JsValue,
    ) -> Promise {
        self.run(move |library| async move {
            let input = DocumentOptionsInput::read(options)?;
            let borrowed = Borrowed::of(&input);
            let options = borrowed.options(&input)?;
            let body = match stored {
                Some(stored) => DocumentBody::Stored(stored.inner()),
                None => DocumentBody::Given {
                    body: &body,
                    kind: body_kind(&kind)?,
                },
            };
            let made = match destination(&library, &place, folder_id)? {
                Destination::Root => library.root().create_document(&name, body, &options).await,
                Destination::Trash => library.trash().create_document(&name, body, &options).await,
                Destination::Folder(folder) => folder.create_document(&name, body, &options).await,
            };
            let made = made.map_err(|error| error.to_js())?;
            Ok(JsValue::from_str(&made.id().to_string()))
        })
    }

    /// rename an item
    ///
    /// # Errors
    /// A `NotHeldError` if the library does not hold it.
    pub fn rename(&self, id: &str, name: &str) -> Result<(), JsValue> {
        let library = self.held()?;
        entry(&library, id)?
            .rename(name)
            .map(drop)
            .map_err(|error| error.to_js())
    }

    /// move an item to `place`
    ///
    /// # Errors
    /// A `NotHeldError` or `ParentInsideItemError`.
    #[wasm_bindgen(js_name = moveTo)]
    pub fn move_to(&self, id: &str, place: &str, folder_id: Option<String>) -> Result<(), JsValue> {
        let library = self.held()?;
        let to = destination(&library, place, folder_id)?;
        entry(&library, id)?
            .move_to(to)
            .map(drop)
            .map_err(|error| error.to_js())
    }

    /// move an item to the trash
    ///
    /// # Errors
    /// A `NotHeldError` if the library does not hold it.
    pub fn trash(&self, id: &str) -> Result<(), JsValue> {
        let library = self.held()?;
        entry(&library, id)?
            .trash()
            .map(drop)
            .map_err(|error| error.to_js())
    }

    /// move an item out of the trash, into `folder` when given and to the root otherwise
    ///
    /// # Errors
    /// A `NotHeldError`, `NotInTrashError`, `ParentInsideItemError` or `ParentInTrashError`.
    pub fn restore(&self, id: &str, folder_id: Option<String>) -> Result<(), JsValue> {
        let library = self.held()?;
        let held = entry(&library, id)?;
        let restored = match folder_id {
            Some(folder_id) => held.restore_into(&folder(&library, &folder_id)?),
            None => held.restore(),
        };
        restored.map(drop).map_err(|error| error.to_js())
    }

    /// star or unstar an item
    ///
    /// # Errors
    /// A `NotHeldError` if the library does not hold it.
    pub fn star(&self, id: &str, starred: bool) -> Result<(), JsValue> {
        let library = self.held()?;
        entry(&library, id)?
            .star(starred)
            .map(drop)
            .map_err(|error| error.to_js())
    }

    /// tag a document or a folder
    #[wasm_bindgen(js_name = addTag)]
    pub fn add_tag(&self, id: String, name: String) -> Promise {
        self.run(move |library| async move {
            let tagged = match entry(&library, &id)? {
                Entry::Document(held) => held.add_tag(&name).await.map(drop),
                Entry::Folder(held) => held.add_tag(&name).await.map(drop),
                _ => return Err(untaggable()),
            };
            tagged.map_err(|error| error.to_js())?;
            Ok(JsValue::UNDEFINED)
        })
    }

    /// untag a document or a folder
    #[wasm_bindgen(js_name = removeTag)]
    pub fn remove_tag(&self, id: String, name: String) -> Promise {
        self.run(move |library| async move {
            let untagged = match entry(&library, &id)? {
                Entry::Document(held) => held.remove_tag(&name).await.map(drop),
                Entry::Folder(held) => held.remove_tag(&name).await.map(drop),
                _ => return Err(untaggable()),
            };
            untagged.map_err(|error| error.to_js())?;
            Ok(JsValue::UNDEFINED)
        })
    }

    /// purge an item
    ///
    /// # Errors
    /// A `NotHeldError` if the library does not hold it.
    pub fn purge(&self, id: &str) -> Result<(), JsValue> {
        let library = self.held()?;
        entry(&library, id)?.purge().map_err(|error| error.to_js())
    }

    /// purge an item and everything inside it, returning the ids queued to purge
    ///
    /// # Errors
    /// A `NotHeldError` if the library does not hold it.
    #[wasm_bindgen(js_name = purgeAll)]
    pub fn purge_all(&self, id: &str) -> Result<Array, JsValue> {
        let library = self.held()?;
        let purged = entry(&library, id)?
            .purge_all()
            .map_err(|error| error.to_js())?;
        Ok(ids(purged))
    }

    /// purge everything in the trash, returning the ids queued to purge
    ///
    /// # Errors
    /// A `SignedOutError` once signed out of.
    #[wasm_bindgen(js_name = purgeTrash)]
    pub fn purge_trash(&self) -> Result<Array, JsValue> {
        Ok(ids(self.held()?.trash().purge()))
    }

    /// purge exactly the items `ids`, each in the trash
    ///
    /// # Errors
    /// A `NotHeldError` or `NotInTrashError` for an id, purging none, and a `SignedOutError`
    /// once signed out of.
    #[wasm_bindgen(js_name = purgeTrashItems)]
    pub fn purge_trash_items(&self, ids: Vec<String>) -> Result<(), JsValue> {
        let ids = ids
            .into_iter()
            .map(|id| item_id(&id))
            .collect::<Result<Vec<_>, _>>()?;
        self.held()?
            .trash()
            .purge_items(&ids)
            .map_err(|error| error.to_js())
    }

    /// the size of an item's files the store holds, in bytes
    #[wasm_bindgen(js_name = localSizeBytes)]
    pub fn local_size_bytes(&self, id: String) -> Promise {
        self.run(move |library| async move {
            let size = entry(&library, &id)?
                .local_size_bytes()
                .await
                .map_err(|error| error.to_js())?;
            Ok(big(size))
        })
    }

    /// one file of an item as the account has it, by its name in the item's index
    #[wasm_bindgen(js_name = fileBytes)]
    pub fn file_bytes(&self, id: String, name: String) -> Promise {
        self.run(move |library| async move {
            let held = entry(&library, &id)?;
            let bytes = entry_file(&held, &name)?
                .bytes()
                .await
                .map_err(|error| error.to_js())?;
            Ok(Uint8Array::from(&bytes[..]).into())
        })
    }

    /// whether the store holds one file of an item, by its name in the item's index
    #[wasm_bindgen(js_name = isFileStored)]
    pub fn is_file_stored(&self, id: String, name: String) -> Promise {
        self.run(move |library| async move {
            let held = entry(&library, &id)?;
            let stored = entry_file(&held, &name)?
                .is_stored()
                .await
                .map_err(|error| error.to_js())?;
            Ok(JsValue::from_bool(stored))
        })
    }

    /// fetch one file of an item into the store, by its name in the item's index, giving
    /// `on_progress` each `{ received, size }`, or resolve with `null` once `cancel` is raised
    #[wasm_bindgen(js_name = storeFile)]
    pub fn store_file(
        &self,
        id: String,
        name: String,
        on_progress: Option<Function>,
        cancel: &Cancel,
    ) -> Promise {
        let signal = Rc::clone(&cancel.signal);
        self.run(move |library| async move {
            let held = entry(&library, &id)?;
            let file = entry_file(&held, &name)?;
            let stored = file.store_with_progress(download_reporter(on_progress));
            match unless_raised(stored, &signal).await {
                Some(stored) => {
                    stored.map_err(|error| error.to_js())?;
                    Ok(JsValue::UNDEFINED)
                }
                None => Ok(JsValue::NULL),
            }
        })
    }

    /// fetch every file of an item into the store
    #[wasm_bindgen(js_name = storeFiles)]
    pub fn store_files(&self, id: String) -> Promise {
        self.run(move |library| async move {
            entry(&library, &id)?
                .store_files()
                .await
                .map_err(|error| error.to_js())?;
            Ok(JsValue::UNDEFINED)
        })
    }

    /// the ids of everything inside an item, through folders
    ///
    /// # Errors
    /// A `NotHeldError` if the library does not hold it.
    pub fn descendants(&self, id: &str) -> Result<Array, JsValue> {
        let library = self.held()?;
        Ok(ids(entry(&library, id)?
            .descendants()
            .map(|inside| inside.id())))
    }

    /// the ids of everything in the trash, folders and what is inside them
    ///
    /// # Errors
    /// A `SignedOutError` once signed out of.
    #[wasm_bindgen(js_name = trashAll)]
    pub fn trash_all(&self) -> Result<Array, JsValue> {
        Ok(ids(self.held()?.trash().all().map(|inside| inside.id())))
    }

    /// what `template` draws on a page of `width` by `height` grown `page_height` tall, as a
    /// template buffer, or `undefined` for a template item the library does not hold
    #[wasm_bindgen(js_name = templateDrawing)]
    pub fn template_drawing(
        &self,
        template: JsValue,
        width: f32,
        height: f32,
        page_height: f32,
    ) -> Promise {
        self.run(move |library| async move {
            let template = crate::template::page_template_in(template)?;
            let size = rmapi::files::template::PageSize::new(width, height)
                .and_then(|size| size.scrolled(page_height))
                .map_err(|error| crate::convert::named("RangeError", &error))?;
            let drawing = library
                .template_drawing(&template, size)
                .await
                .map_err(|error| error.to_js())?;
            Ok(Uint8Array::from(&rmapi::views::template::encode(&drawing)[..]).into())
        })
    }

    /// empty the store and the saved state of `platform`, with no library loaded
    pub fn erase(platform: PlatformObject) -> Promise {
        future_to_promise(async move {
            let platform = JsPlatform::new(platform)?;
            CoreLibrary::erase(&platform).await.map_err(|thrown| {
                store_failed("the library's state could not be emptied", &thrown)
            })?;
            Ok(JsValue::UNDEFINED)
        })
    }

    /// a document's pdf or epub, as `[kind, bytes]`
    pub fn body(&self, id: String, kind: Option<String>) -> Promise {
        self.run(move |library| async move {
            let kind = kind.as_deref().map(body_kind).transpose()?;
            let (read, bytes) = document(&library, &id)?
                .body(kind)
                .await
                .map_err(|error| error.to_js())?;
            Ok(Array::of2(
                &JsValue::from_str(read.extension()),
                &Uint8Array::from(&bytes[..]),
            )
            .into())
        })
    }

    /// fetch a document's pdf or epub into the store, giving `on_progress` each
    /// `{ received, size }`, or resolve with `null` once `cancel` is raised
    #[wasm_bindgen(js_name = storeBody)]
    pub fn store_body(
        &self,
        id: String,
        kind: Option<String>,
        on_progress: Option<Function>,
        cancel: &Cancel,
    ) -> Promise {
        let signal = Rc::clone(&cancel.signal);
        self.run(move |library| async move {
            let kind = kind.as_deref().map(body_kind).transpose()?;
            let held = document(&library, &id)?;
            let stored = held.store_body_with_progress(kind, download_reporter(on_progress));
            match unless_raised(stored, &signal).await {
                Some(stored) => {
                    let stored = stored.map_err(|error| error.to_js())?;
                    Ok(StoredBody::of(stored).into())
                }
                None => Ok(JsValue::NULL),
            }
        })
    }

    /// an item's `.content` with the edits not yet sent
    pub fn content(&self, id: String) -> Promise {
        self.run(move |library| async move {
            match entry(&library, &id)? {
                Entry::Document(held) => {
                    let content = held.content().await.map_err(|error| error.to_js())?;
                    Ok(document_content(content.into_owned()))
                }
                Entry::Folder(held) => {
                    let content = held.content().await.map_err(|error| error.to_js())?;
                    Ok(folder_content(content.into_owned()))
                }
                _ => Err(type_error("an entry of a kind this binding does not know")),
            }
        })
    }

    /// an item's `.content` as the account last listed it, or `undefined`
    ///
    /// # Errors
    /// A `NotHeldError` if the library does not hold it.
    #[wasm_bindgen(js_name = accountContent)]
    pub fn account_content(&self, id: &str) -> Result<JsValue, JsValue> {
        match entry(&self.held()?, id)? {
            Entry::Document(held) => Ok(held
                .account_content()
                .map_or(JsValue::UNDEFINED, |content| {
                    document_content(content.clone())
                })),
            Entry::Folder(held) => Ok(held
                .account_content()
                .map_or(JsValue::UNDEFINED, |content| {
                    folder_content(content.clone())
                })),
            _ => Err(type_error("an entry of a kind this binding does not know")),
        }
    }

    /// a document's or folder's tags as the account last listed them
    ///
    /// # Errors
    /// A `NotHeldError` if the library does not hold it.
    #[wasm_bindgen(js_name = accountTags)]
    pub fn account_tags(&self, id: &str) -> Result<Array, JsValue> {
        let tags = match entry(&self.held()?, id)? {
            Entry::Document(held) => held.account_tags().map(JsValue::from_str).collect(),
            Entry::Folder(held) => held.account_tags().map(JsValue::from_str).collect(),
            _ => return Err(untaggable()),
        };
        Ok(tags)
    }

    /// set a document's `.content` field, by its key in the file
    #[wasm_bindgen(js_name = setField)]
    pub fn set_field(&self, id: String, key: String, value: JsValue) -> Promise {
        self.run(move |library| async move {
            let value: serde_json::Value = crate::convert::from_js(value)?;
            let field = rmapi::views::content::content_field(&key, &value)
                .ok_or_else(|| type_error(&format!("not a value of the field {key}")))?;
            document(&library, &id)?
                .set_field(&field)
                .await
                .map_err(|error| error.to_js())?;
            Ok(JsValue::UNDEFINED)
        })
    }

    /// a document's pages, in page order, each as `{ id, index, sourcePage }`
    pub fn pages(&self, id: String) -> Promise {
        self.run(move |library| async move {
            let pages = document(&library, &id)?
                .pages()
                .await
                .map_err(|error| error.to_js())?;
            let made = Array::new();
            for page in pages {
                made.push(&page_out(&page)?);
            }
            Ok(made.into())
        })
    }

    /// the page the reader was last on as `{ id, index, sourcePage }`, if any
    #[wasm_bindgen(js_name = lastOpenedPage)]
    pub fn last_opened_page(&self, id: String) -> Promise {
        self.run(move |library| async move {
            let page = document(&library, &id)?
                .last_opened_page()
                .await
                .map_err(|error| error.to_js())?;
            page.map_or(Ok(JsValue::UNDEFINED), |page| page_out(&page))
        })
    }

    /// the number of pages a document's `pages` gives
    ///
    /// # Errors
    /// A `NotHeldError` if the library does not hold it.
    #[wasm_bindgen(js_name = pageCount)]
    pub fn page_count(&self, id: &str) -> Result<u32, JsValue> {
        Ok(document(&self.held()?, id)?.page_count())
    }

    /// whether a document is an EPUB the tablet never laid out, which lists no page ids
    ///
    /// # Errors
    /// A `NotHeldError` if the library does not hold it.
    #[wasm_bindgen(js_name = needsPageIds)]
    pub fn needs_page_ids(&self, id: &str) -> Result<bool, JsValue> {
        Ok(document(&self.held()?, id)?.needs_page_ids())
    }

    /// give an EPUB that lists no page ids `count` of them, unless it needs none
    #[wasm_bindgen(js_name = givePageIds)]
    pub fn give_page_ids(&self, id: String, count: u32) -> Promise {
        self.run(move |library| async move {
            document(&library, &id)?
                .give_page_ids(count)
                .await
                .map_err(|error| error.to_js())?;
            Ok(JsValue::UNDEFINED)
        })
    }

    /// a document zipped with the edits not yet sent, as `documentArchive` zips the account's
    pub fn archive(&self, id: String) -> Promise {
        self.run(move |library| async move {
            let written = document(&library, &id)?
                .archive(Vec::new())
                .await
                .map_err(|error| error.to_js())?;
            Ok(Uint8Array::from(&written[..]).into())
        })
    }

    /// a document's archive, handed out a piece at a time, as an `ArchiveChunks`
    #[wasm_bindgen(js_name = archiveChunks)]
    pub fn archive_chunks(&self, id: String) -> Promise {
        self.run(move |library| async move {
            let chunks = document(&library, &id)?
                .archive_chunks()
                .await
                .map_err(|error| error.to_js())?;
            Ok(ArchiveChunks {
                inner: Rc::new(RefCell::new(Some(chunks))),
            }
            .into())
        })
    }

    /// the kinds of body a document has, the epub first and then the pdf
    ///
    /// # Errors
    /// A `NotHeldError` if the library does not hold it.
    pub fn bodies(&self, id: &str) -> Result<Vec<String>, JsValue> {
        Ok(document(&self.held()?, id)?
            .bodies()
            .map(|kind| kind.extension().to_owned())
            .collect())
    }

    /// set the page a document's reader was last on by its index, first giving an EPUB
    /// without a PDF or `cPages` page ids up to it
    #[wasm_bindgen(js_name = setLastOpenedIndex)]
    pub fn set_last_opened_index(&self, id: String, index: u32) -> Promise {
        self.run(move |library| async move {
            document(&library, &id)?
                .set_last_opened_index(index)
                .await
                .map_err(|error| error.to_js())?;
            Ok(JsValue::UNDEFINED)
        })
    }

    /// set the page ids of a document without `cPages`, as the reMarkable Mac app does
    #[wasm_bindgen(js_name = setPages)]
    pub fn set_pages(&self, id: String, pages: Vec<String>) -> Promise {
        self.run(move |library| async move {
            let pages = pages
                .iter()
                .map(|page| page_id(page))
                .collect::<Result<Vec<_>, _>>()?;
            document(&library, &id)?
                .set_pages(&pages)
                .await
                .map_err(|error| error.to_js())?;
            Ok(JsValue::UNDEFINED)
        })
    }

    /// set an EPUB's page ids to `count`
    #[wasm_bindgen(js_name = setPageCount)]
    pub fn set_page_count(&self, id: String, count: u32) -> Promise {
        self.run(move |library| async move {
            document(&library, &id)?
                .set_page_count(count)
                .await
                .map_err(|error| error.to_js())?;
            Ok(JsValue::UNDEFINED)
        })
    }

    /// add a blank page at `"start"` or `"end"`, returning it as `{ id, index, sourcePage }`
    #[wasm_bindgen(js_name = addPage)]
    pub fn add_page(&self, id: String, at: String) -> Promise {
        self.run(move |library| async move {
            let at = position(&at)?;
            let page = document(&library, &id)?
                .add_page(at)
                .await
                .map_err(|error| error.to_js())?;
            page_out(&page)
        })
    }

    /// add a blank page right after a page, returning it as `{ id, index, sourcePage }`
    #[wasm_bindgen(js_name = addPageAfter)]
    pub fn add_page_after(&self, id: String, page: Option<String>, index: u32) -> Promise {
        self.run(move |library| async move {
            let made = document_page(&library, &id, page, index)
                .await?
                .add_page_after()
                .await
                .map_err(|error| error.to_js())?;
            page_out(&made)
        })
    }

    /// move a page to `"start"` or `"end"`, returning it as it is now
    #[wasm_bindgen(js_name = movePage)]
    pub fn move_page(&self, id: String, page: Option<String>, index: u32, at: String) -> Promise {
        self.run(move |library| async move {
            let at = position(&at)?;
            let moved = document_page(&library, &id, page, index)
                .await?
                .move_to(at)
                .await
                .map_err(|error| error.to_js())?;
            page_out(&moved)
        })
    }

    /// move a page right after another, returning it as it is now
    #[wasm_bindgen(js_name = movePageAfter)]
    pub fn move_page_after(
        &self,
        id: String,
        page: Option<String>,
        index: u32,
        after_id: String,
        after: Option<String>,
        after_index: u32,
    ) -> Promise {
        self.run(move |library| async move {
            let moving = document_page(&library, &id, page, index).await?;
            let after = document_page(&library, &after_id, after, after_index).await?;
            let moved = moving
                .move_after(&after)
                .await
                .map_err(|error| error.to_js())?;
            page_out(&moved)
        })
    }

    /// delete a page
    #[wasm_bindgen(js_name = deletePage)]
    pub fn delete_page(&self, id: String, page: Option<String>, index: u32) -> Promise {
        self.run(move |library| async move {
            document_page(&library, &id, page, index)
                .await?
                .delete()
                .await
                .map_err(|error| error.to_js())?;
            Ok(JsValue::UNDEFINED)
        })
    }

    /// tag a page, returning it as it is now
    #[wasm_bindgen(js_name = addPageTag)]
    pub fn add_page_tag(
        &self,
        id: String,
        page: Option<String>,
        index: u32,
        name: String,
    ) -> Promise {
        self.run(move |library| async move {
            let tagged = document_page(&library, &id, page, index)
                .await?
                .add_tag(&name)
                .await
                .map_err(|error| error.to_js())?;
            page_out(&tagged)
        })
    }

    /// untag a page, returning it as it is now
    #[wasm_bindgen(js_name = removePageTag)]
    pub fn remove_page_tag(
        &self,
        id: String,
        page: Option<String>,
        index: u32,
        name: String,
    ) -> Promise {
        self.run(move |library| async move {
            let untagged = document_page(&library, &id, page, index)
                .await?
                .remove_tag(&name)
                .await
                .map_err(|error| error.to_js())?;
            page_out(&untagged)
        })
    }

    /// make a page the one the reader was last on, returning it as it is now
    #[wasm_bindgen(js_name = setLastOpened)]
    pub fn set_last_opened(&self, id: String, page: Option<String>, index: u32) -> Promise {
        self.run(move |library| async move {
            let opened = document_page(&library, &id, page, index)
                .await?
                .set_last_opened()
                .await
                .map_err(|error| error.to_js())?;
            page_out(&opened)
        })
    }

    /// a page's highlights, those of its `.rm` file and then those of its `.highlights` file
    #[wasm_bindgen(js_name = pageHighlights)]
    pub fn page_highlights(&self, id: String, page: Option<String>, index: u32) -> Promise {
        self.run(move |library| async move {
            let highlights = document_page(&library, &id, page, index)
                .await?
                .highlights()
                .await
                .map_err(|error| error.to_js())?;
            let out: Vec<HighlightOut> = highlights.into_iter().map(HighlightOut::of).collect();
            to_js(&out)
        })
    }

    /// the template a page is drawn over, as `pageTemplate` gives it, or `undefined`
    #[wasm_bindgen(js_name = pageTemplate)]
    pub fn page_template(&self, id: String, page: Option<String>, index: u32) -> Promise {
        self.run(move |library| async move {
            let template = document_page(&library, &id, page, index)
                .await?
                .template()
                .await
                .map_err(|error| error.to_js())?;
            Ok(template.map_or(JsValue::UNDEFINED, |template| {
                crate::template::page_template_object(&template)
            }))
        })
    }
}

/// the conflict the library keeps for the file of `id` whose local copy is `hash`
fn kept(
    library: &Shared,
    id: &str,
    file: &str,
    page: Option<String>,
    hash: &str,
) -> Result<rmapi::library::Conflict<Shared>, JsValue> {
    let id = item_id(id)?;
    let file = match (file, page) {
        ("page", Some(page)) => EditableFile::Page(page_id(&page)?),
        ("template", _) => EditableFile::Template,
        ("content", _) => EditableFile::Content,
        _ => return Err(type_error("a file is \"content\", \"template\" or a page")),
    };
    library
        .conflicts()
        .find(|conflict| {
            let kept = conflict.file();
            kept.id() == id && kept.file() == file && kept.hash().to_string() == hash
        })
        .ok_or_else(|| failure("ConflictError", "the library keeps no such conflict"))
}

type CoreOpenPage = rmapi::library::OpenPage<Shared>;

/// a page of a document of the library opened for writing, until closed
///
/// Freeing it without closing it lets the library close it before the page is next read
/// or opened.
#[wasm_bindgen]
#[derive(Debug)]
pub struct OpenPage {
    /// `None` once closed
    held: Option<CoreOpenPage>,
}

impl OpenPage {
    fn closed() -> JsValue {
        type_error("the page was closed")
    }
}

impl crate::page::ReadPage for OpenPage {
    fn read_page<T>(
        &self,
        read: impl FnOnce(&rmapi::files::page::Page) -> T,
    ) -> Result<T, JsValue> {
        self.held
            .as_ref()
            .map(|open| read(open))
            .ok_or_else(Self::closed)
    }
}

impl crate::page::EditPage for OpenPage {
    fn edit_page<T>(
        &mut self,
        edit: impl FnOnce(&mut rmapi::files::page::PageMut<'_>) -> Result<T, JsValue>,
    ) -> Result<T, JsValue> {
        let open = self.held.as_mut().ok_or_else(Self::closed)?;
        let mut editing = open.edit().map_err(|error| error.to_js())?;
        edit(&mut editing)
    }
}

crate::page::page_reads!(OpenPage);
crate::page::page_edits!(OpenPage);

#[wasm_bindgen]
impl OpenPage {
    /// merge the edits into the library's page, for the next sync to send
    pub fn close(&mut self) -> Promise {
        let held = self.held.take();
        future_to_promise(async move {
            if let Some(open) = held {
                open.close().await.map_err(|error| error.to_js())?;
            }
            Ok(JsValue::UNDEFINED)
        })
    }
}

#[wasm_bindgen]
impl Library {
    /// a page of the document `id` as the library has it, or `undefined` if it has none
    /// drawn
    #[wasm_bindgen(js_name = readPage)]
    pub fn read_page(&self, id: String, page: Option<String>, index: u32) -> Promise {
        self.run(move |library| async move {
            let read = document_page(&library, &id, page, index)
                .await?
                .read()
                .await
                .map_err(|error| error.to_js())?;
            Ok(read.map_or(JsValue::UNDEFINED, |read| {
                crate::page::Page::of(read).into()
            }))
        })
    }

    /// open a page of the document `id` for writing, as the tablet `model` would
    #[wasm_bindgen(js_name = openPage)]
    pub fn open_page(
        &self,
        id: String,
        page: Option<String>,
        index: u32,
        model: String,
    ) -> Promise {
        self.run(move |library| async move {
            let model = crate::page::device_model(&model)?;
            let open = document_page(&library, &id, page, index)
                .await?
                .open(model)
                .await
                .map_err(|error| error.to_js())?;
            Ok(OpenPage { held: Some(open) }.into())
        })
    }
}
