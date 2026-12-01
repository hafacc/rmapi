//! files read through a client, held with it and the item's reference to push back
//!
//! A file class holds its core file in a [`Holding`]: its own, or a core `ClientFile`. A push
//! or pull lends the `ClientFile` out to a [`HeldFiles`], since a promise's future owns what
//! it uses, and the class keeps a copy to read until the file is taken back.

use crate::client::{Client, Core};
use crate::convert::{
    JsError, failure, hash_changed, item_ref, named, not_found, page_not_found, report, tagged_ref,
    transient, type_error, with_field, with_id,
};
use crate::platform::JsPlatform;
use js_sys::Promise;
use rmapi::files::{FileName, FileRole, PageData, PageHighlights, PageMetadata};
use rmapi::kind::{Document, Folder, Template};
use rmapi::{AddError, Batch, FileMergeError, ItemId, OnConflict, PullError, PushError};
use std::fmt::{self, Debug, Formatter};
use std::ops::{Deref, DerefMut};
use std::sync::Arc;
use wasm_bindgen::prelude::*;
use wasm_bindgen_futures::future_to_promise;

/// the client a held file holds
pub(crate) type Shared = Arc<Core>;

/// an item's `.metadata` read through a client, with the kind `rmapi-js` named the item as
pub(crate) struct TaggedMetadata {
    pub(crate) file: rmapi::ClientMetadata<Shared>,
    pub(crate) tag: Option<&'static str>,
}

impl Deref for TaggedMetadata {
    type Target = rmapi::files::Metadata;

    fn deref(&self) -> &Self::Target {
        &self.file
    }
}

impl DerefMut for TaggedMetadata {
    fn deref_mut(&mut self) -> &mut Self::Target {
        &mut self.file
    }
}

/// a held file of any kind
#[expect(
    clippy::large_enum_variant,
    reason = "it is kept boxed, one per file lent"
)]
pub(crate) enum AnyHeld {
    Metadata(TaggedMetadata),
    DocumentContent(rmapi::ClientFile<Shared, rmapi::files::DocumentContent, Document>),
    FolderContent(rmapi::ClientFile<Shared, rmapi::files::FolderContent, Folder>),
    TemplateContent(rmapi::ClientFile<Shared, rmapi::files::TemplateContent, Template>),
    Template(rmapi::ClientTemplate<Shared>),
    Page(rmapi::ClientPage<Shared>),
    PageData(rmapi::ClientPageData<Shared>),
    PageMetadata(rmapi::ClientPageMetadata<Shared>),
    Highlights(rmapi::ClientHighlights<Shared>),
}

/// `$body` with `$file` bound to the core `ClientFile` of whichever kind `$held` is
macro_rules! each {
    ($held:expr, $file:ident => $body:expr) => {
        match $held {
            AnyHeld::Metadata(TaggedMetadata { file: $file, .. }) => $body,
            AnyHeld::DocumentContent($file) => $body,
            AnyHeld::FolderContent($file) => $body,
            AnyHeld::TemplateContent($file) => $body,
            AnyHeld::Template($file) => $body,
            AnyHeld::Page($file) => $body,
            AnyHeld::PageData($file) => $body,
            AnyHeld::PageMetadata($file) => $body,
            AnyHeld::Highlights($file) => $body,
        }
    };
}

impl AnyHeld {
    /// the kind `rmapi-js` names the item's reference as
    const fn tag(&self) -> Option<&'static str> {
        match self {
            Self::Metadata(metadata) => metadata.tag,
            Self::FolderContent(_) => Some("folder"),
            Self::TemplateContent(_) | Self::Template(_) => Some("template"),
            _ => Some("document"),
        }
    }

    /// the item's id
    const fn item_id(&self) -> ItemId {
        each!(self, file => file.item().id())
    }

    /// the item's reference, as `rmapi-js` names it
    fn item_js(&self) -> JsValue {
        match self {
            Self::Metadata(file) => file.item_js(),
            Self::DocumentContent(file) => file.item_js(),
            Self::FolderContent(file) => file.item_js(),
            Self::TemplateContent(file) => file.item_js(),
            Self::Template(file) => file.item_js(),
            Self::Page(file) => file.item_js(),
            Self::PageData(file) => file.item_js(),
            Self::PageMetadata(file) => file.item_js(),
            Self::Highlights(file) => file.item_js(),
        }
    }

    /// push the file as `on_conflict` says
    async fn push(&mut self, on_conflict: OnConflict) -> Result<(), JsValue> {
        let tag = self.tag();
        each!(self, file => file
            .push(on_conflict)
            .await
            .map(drop)
            .map_err(|error| push_error(&error, tag)))
    }

    /// pull the account's copy under the file's edits
    async fn pull(&mut self) -> Result<(), JsValue> {
        each!(self, file => file.pull().await.map_err(|error| pull_error(&error)))
    }

    /// add the file to `batch`, for a push or pull of many files
    ///
    /// # Errors
    /// The `OtherClientError` or `FileTwiceError` of the core's refusal.
    fn add_to<'files>(
        &'files mut self,
        batch: &mut Batch<'files, JsPlatform>,
    ) -> Result<(), JsValue> {
        each!(self, file => batch.add(file).map(|_| ()).map_err(|error| add_error(&error)))
    }
}

/// a core `ClientFile` a file class holds
pub(crate) trait Hold: Sized {
    /// the file it holds
    type File: Clone;

    /// the item's reference, as `rmapi-js` names it
    fn item_js(&self) -> JsValue;

    /// the item's id and the name of the file in its index
    fn key(&self) -> (ItemId, FileName);

    /// add the file to `batch`
    ///
    /// # Errors
    /// The core's refusal.
    fn add_to<'files>(
        &'files mut self,
        batch: &mut Batch<'files, JsPlatform>,
    ) -> Result<(), AddError>;

    /// the file as one of any kind
    fn into_any(self) -> AnyHeld;

    /// the file of `held`, or `held` back if it is of another kind
    ///
    /// # Errors
    /// `held`, if it is another kind of file.
    fn from_any(held: Box<AnyHeld>) -> Result<Self, Box<AnyHeld>>;
}

/// the [`Hold`] of `$held`, a core file of the type `$file` kept as the variant `$variant`
macro_rules! hold {
    (
        $held:ty, $file:ty, $variant:ident,
        |$this:ident| $item:expr,
        |$named:ident| $name:expr,
        |$adding:ident| $added:expr
    ) => {
        impl Hold for $held {
            type File = $file;

            fn item_js(&self) -> JsValue {
                let $this = self;
                $item
            }

            fn key(&self) -> (ItemId, FileName) {
                let $named = self;
                $name
            }

            fn add_to<'files>(
                &'files mut self,
                batch: &mut Batch<'files, JsPlatform>,
            ) -> Result<(), AddError> {
                let $adding = self;
                batch.add($added).map(drop)
            }

            fn into_any(self) -> AnyHeld {
                AnyHeld::$variant(self)
            }

            fn from_any(held: Box<AnyHeld>) -> Result<Self, Box<AnyHeld>> {
                match *held {
                    AnyHeld::$variant(file) => Ok(file),
                    other => Err(Box::new(other)),
                }
            }
        }
    };
}

hold!(
    TaggedMetadata,
    rmapi::files::Metadata,
    Metadata,
    |this| tagged_ref(this.file.item(), this.tag),
    |this| (this.file.item().id(), FileName::Role(FileRole::Metadata)),
    |this| &mut this.file
);
hold!(
    rmapi::ClientFile<Shared, rmapi::files::DocumentContent, Document>,
    rmapi::files::DocumentContent,
    DocumentContent,
    |this| item_ref(this.item()),
    |this| (this.item().id(), FileName::Role(FileRole::Content)),
    |this| this
);
hold!(
    rmapi::ClientFile<Shared, rmapi::files::FolderContent, Folder>,
    rmapi::files::FolderContent,
    FolderContent,
    |this| item_ref(this.item()),
    |this| (this.item().id(), FileName::Role(FileRole::Content)),
    |this| this
);
hold!(
    rmapi::ClientFile<Shared, rmapi::files::TemplateContent, Template>,
    rmapi::files::TemplateContent,
    TemplateContent,
    |this| item_ref(this.item()),
    |this| (this.item().id(), FileName::Role(FileRole::Content)),
    |this| this
);
hold!(
    rmapi::ClientTemplate<Shared>,
    rmapi::files::Template,
    Template,
    |this| item_ref(this.item()),
    |this| (this.item().id(), FileName::Role(FileRole::Template)),
    |this| this
);
hold!(
    rmapi::ClientPage<Shared>,
    rmapi::files::page::Page,
    Page,
    |this| item_ref(this.item()),
    |this| (this.item().id(), FileName::Page(this.id())),
    |this| this
);
hold!(
    rmapi::ClientPageData<Shared>,
    PageData,
    PageData,
    |this| item_ref(this.item()),
    |this| (this.item().id(), FileName::Role(FileRole::PageData)),
    |this| this
);
hold!(
    rmapi::ClientPageMetadata<Shared>,
    PageMetadata,
    PageMetadata,
    |this| item_ref(this.item()),
    |this| (this.item().id(), FileName::PageMetadata(this.id())),
    |this| this
);
hold!(
    rmapi::ClientHighlights<Shared>,
    PageHighlights,
    Highlights,
    |this| item_ref(this.item()),
    |this| (this.item().id(), FileName::Highlights(this.id())),
    |this| this
);

/// a file class's core file: its own, held with a client, or lent to a push or pull
pub(crate) enum Holding<H: Hold> {
    /// a file of its own
    Own(H::File),
    /// a file read through a client
    Held(H),
    /// a copy of the held file and its reference, to read while a push or pull has it
    Lent { copy: H::File, item: JsValue },
}

/// a push or pull of the file is running
fn running() -> JsValue {
    failure(
        "PutRunningError",
        "a push or pull of this file is running; use it once that returns",
    )
}

/// the file is not one read through a client
fn not_held() -> JsValue {
    type_error("the file was not read through a client")
}

impl<H: Hold + Deref<Target = H::File>> Holding<H> {
    /// the held file, to edit or merge into
    ///
    /// # Errors
    /// A `PutRunningError` while it is lent, and a `TypeError` for a file of its own.
    pub(crate) fn held_mut(&mut self) -> Result<&mut H, JsValue> {
        match self {
            Self::Held(held) => Ok(held),
            Self::Lent { .. } => Err(running()),
            Self::Own(_) => Err(not_held()),
        }
    }

    /// the item's reference
    ///
    /// # Errors
    /// A `TypeError` for a file of its own.
    pub(crate) fn item(&self) -> Result<JsValue, JsValue> {
        match self {
            Self::Held(held) => Ok(held.item_js()),
            Self::Lent { item, .. } => Ok(item.clone()),
            Self::Own(_) => Err(not_held()),
        }
    }

    /// lend the held file to `files`, keeping a copy to read
    ///
    /// # Errors
    /// As for [`held_mut`](Self::held_mut).
    pub(crate) fn lend(&mut self, files: &mut HeldFiles) -> Result<(), JsValue> {
        let held = self.held_mut()?;
        let copy = (**held).clone();
        let item = held.item_js();
        if let Self::Held(held) = std::mem::replace(self, Self::Lent { copy, item }) {
            files.files.push(Some(Box::new(held.into_any())));
        }
        Ok(())
    }

    /// take back the file `files` holds at `index`
    ///
    /// # Errors
    /// A `TypeError` if `files` holds no file of this kind there.
    pub(crate) fn take_back(&mut self, files: &mut HeldFiles, index: usize) -> Result<(), JsValue> {
        let place = files
            .files
            .get_mut(index)
            .ok_or_else(|| type_error("no file was lent at this place"))?;
        match place.take().map(H::from_any) {
            Some(Ok(held)) => {
                *self = Self::Held(held);
                Ok(())
            }
            Some(Err(other)) => {
                *place = Some(other);
                Err(type_error("the file lent at this place is of another kind"))
            }
            None => Err(type_error("no file was lent at this place")),
        }
    }

    /// let the client's file go, keeping the file as its own, and return the item's reference
    ///
    /// # Errors
    /// As for [`held_mut`](Self::held_mut).
    pub(crate) fn release(&mut self) -> Result<JsValue, JsValue> {
        let held = self.held_mut()?;
        let item = held.item_js();
        let copy = (**held).clone();
        *self = Self::Own(copy);
        Ok(item)
    }
}

impl<H: Hold + Deref<Target = H::File>> Deref for Holding<H> {
    type Target = H::File;

    fn deref(&self) -> &H::File {
        match self {
            Self::Own(file) | Self::Lent { copy: file, .. } => file,
            Self::Held(held) => held,
        }
    }
}

impl<H: Hold + DerefMut<Target = H::File>> DerefMut for Holding<H> {
    fn deref_mut(&mut self) -> &mut H::File {
        match self {
            // `rmapi-js` refuses edits while a push or pull runs, so the copy is never edited
            Self::Own(file) | Self::Lent { copy: file, .. } => file,
            Self::Held(held) => held,
        }
    }
}

impl<H: Hold> Debug for Holding<H> {
    fn fmt(&self, formatter: &mut Formatter<'_>) -> fmt::Result {
        let state = match self {
            Self::Own(_) => "Own",
            Self::Held(_) => "Held",
            Self::Lent { .. } => "Lent",
        };
        formatter
            .debug_struct("Holding")
            .field("state", &state)
            .finish_non_exhaustive()
    }
}

/// the methods a file class has for the file a client holds: `item`, `lend`, `takeBack` and
/// `release`, over its [`Holding`] field `$field`
macro_rules! holder {
    ($class:ident, $field:ident) => {
        #[wasm_bindgen::prelude::wasm_bindgen(js_class = $class)]
        impl $class {
            /// the item's reference, as of the read or the last push or pull
            ///
            /// # Errors
            /// A `TypeError` for a file not read through a client.
            pub fn item(&self) -> Result<wasm_bindgen::JsValue, wasm_bindgen::JsValue> {
                self.$field.item()
            }

            /// lend the file to `files` for a push or pull, keeping a copy to read
            ///
            /// # Errors
            /// A `PutRunningError` while it is lent, and a `TypeError` for a file not read
            /// through a client.
            pub fn lend(
                &mut self,
                files: &mut crate::held::HeldFiles,
            ) -> Result<(), wasm_bindgen::JsValue> {
                self.$field.lend(files)
            }

            /// take back the file lent to `files` at `index`
            ///
            /// # Errors
            /// A `TypeError` if `files` holds no file of this class there.
            #[wasm_bindgen::prelude::wasm_bindgen(js_name = takeBack)]
            pub fn take_back(
                &mut self,
                files: &mut crate::held::HeldFiles,
                index: usize,
            ) -> Result<(), wasm_bindgen::JsValue> {
                self.$field.take_back(files, index)
            }

            /// note the file in `keys`, for a batch of `keys`'s client
            ///
            /// # Errors
            /// An `OtherClientError` for a file of another client, a `FileTwiceError` if
            /// `keys` notes a copy of it, and as for `lend`.
            #[wasm_bindgen::prelude::wasm_bindgen(js_name = addKey)]
            pub fn add_key(
                &mut self,
                keys: &mut crate::held::BatchKeys,
            ) -> Result<(), wasm_bindgen::JsValue> {
                keys.add(self.$field.held_mut()?)
            }

            /// let the client's file go, keeping the file, and return the item's reference
            ///
            /// # Errors
            /// As for `lend`.
            pub fn release(&mut self) -> Result<wasm_bindgen::JsValue, wasm_bindgen::JsValue> {
                self.$field.release()
            }
        }
    };
}

pub(crate) use holder;

impl JsError for std::convert::Infallible {
    #[expect(
        clippy::uninhabited_references,
        reason = "no value of it exists, so this never runs"
    )]
    fn to_js(&self) -> JsValue {
        match *self {}
    }
}

impl JsError for FileMergeError {
    fn to_js(&self) -> JsValue {
        match self {
            Self::Content(error) => error.to_js(),
            Self::Page(error) => error.to_js(),
            _ => named("MergeError", self),
        }
    }
}

/// a failed push, its references named as of the kind `tag`
fn push_error<K: rmapi::kind::Kind>(
    error: &PushError<crate::convert::JsFailure, K>,
    tag: Option<&str>,
) -> JsValue {
    let message = report(error);
    let made = match error {
        PushError::Account(account) => account.to_js(),
        PushError::NotFound(id) => not_found(&message, *id),
        PushError::HashChanged { current } => hash_changed(&message, current.untyped(), tag),
        PushError::PageNotFound { id, page } => page_not_found(&message, *id, *page),
        PushError::Merge(merge) => merge.to_js(),
        PushError::TwoNames { id } => with_id(failure("TwoNamesError", &message), "id", *id),
        _ => failure("RmapiError", &message),
    };
    transient(made, error.is_transient())
}

/// a failed pull
fn pull_error(error: &PullError<crate::convert::JsFailure>) -> JsValue {
    let message = report(error);
    let made = match error {
        PullError::Account(account) => account.to_js(),
        PullError::NotFound(id) => not_found(&message, *id),
        PullError::Merge(merge) => merge.to_js(),
        _ => failure("RmapiError", &message),
    };
    transient(made, error.is_transient())
}

/// a file a batch refused
fn add_error(error: &AddError) -> JsValue {
    let message = report(error);
    match error {
        AddError::OtherClient => failure("OtherClientError", &message),
        AddError::FileTwice { id, file } => with_field(
            with_id(failure("FileTwiceError", &message), "id", *id),
            "file",
            &crate::files::file_name_object(*id, file),
        ),
        _ => failure("RmapiError", &message),
    }
}

/// `"fail"` or `"merge"`
fn on_conflict(name: &str) -> Result<OnConflict, JsValue> {
    match name {
        "fail" => Ok(OnConflict::Fail),
        "merge" => Ok(OnConflict::Merge),
        _ => Err(type_error("a conflict is met with \"fail\" or \"merge\"")),
    }
}

/// files lent out of their classes for one push or pull, and how it went
#[wasm_bindgen]
#[derive(Default)]
pub struct HeldFiles {
    files: Vec<Option<Box<AnyHeld>>>,
    failed: Option<JsValue>,
}

impl Debug for HeldFiles {
    fn fmt(&self, formatter: &mut Formatter<'_>) -> fmt::Result {
        formatter
            .debug_struct("HeldFiles")
            .field("count", &self.files.len())
            .finish_non_exhaustive()
    }
}

impl HeldFiles {
    /// these files, leaving none in their place
    fn take(&mut self) -> Self {
        std::mem::take(self)
    }

    /// the kind `rmapi-js` names the reference of the file of the item `id` as
    fn tag_of(&self, id: ItemId) -> Option<&'static str> {
        self.files
            .iter()
            .flatten()
            .filter(|file| file.item_id() == id)
            .find_map(|file| file.tag())
    }

    /// the one file lent, or a `TypeError`
    fn one(&mut self) -> Result<&mut AnyHeld, JsValue> {
        match self.files.as_mut_slice() {
            [Some(file)] => Ok(file),
            _ => Err(type_error("one file was to be lent")),
        }
    }

    /// these files, holding how `run` went on them, as a promise
    fn settle(
        mut self,
        run: impl AsyncFnOnce(&mut Self) -> Result<(), JsValue> + 'static,
    ) -> Promise {
        future_to_promise(async move {
            self.failed = run(&mut self).await.err();
            Ok(self.into())
        })
    }
}

#[wasm_bindgen]
impl HeldFiles {
    /// no files yet
    #[wasm_bindgen(constructor)]
    #[must_use]
    pub fn new() -> Self {
        Self::default()
    }

    /// why the push or pull failed, or `undefined` if it did not
    #[wasm_bindgen(getter)]
    #[must_use]
    pub fn failed(&self) -> JsValue {
        self.failed.clone().unwrap_or(JsValue::UNDEFINED)
    }

    /// the reference of the item of the file lent at `index`, as of the push or pull
    ///
    /// # Errors
    /// A `TypeError` if no file is lent there.
    pub fn item(&self, index: usize) -> Result<JsValue, JsValue> {
        self.files
            .get(index)
            .and_then(Option::as_ref)
            .map(|file| file.item_js())
            .ok_or_else(|| type_error("no file was lent at this place"))
    }

    /// push the one file lent as `onConflict` says, resolving to these files, which this then
    /// no longer holds
    #[wasm_bindgen(js_name = pushOne)]
    pub fn push_one(&mut self, on_conflict: String) -> Promise {
        self.take().settle(async move |files| {
            let on_conflict = crate::held::on_conflict(&on_conflict)?;
            files.one()?.push(on_conflict).await
        })
    }

    /// pull the one file lent, resolving to these files, which this then no longer holds
    #[wasm_bindgen(js_name = pullOne)]
    pub fn pull_one(&mut self) -> Promise {
        self.take()
            .settle(async move |files| files.one()?.pull().await)
    }

    /// set the page count of the one document `.content` lent, resolving to these files, which
    /// this then no longer holds
    #[wasm_bindgen(js_name = setPageCount)]
    pub fn set_page_count(&mut self, count: u32) -> Promise {
        self.take().settle(async move |files| match files.one()? {
            AnyHeld::DocumentContent(content) => content
                .set_page_count(count)
                .await
                .map(drop)
                .map_err(|error| error.to_js()),
            _ => Err(type_error("a page count is set on a document's `.content`")),
        })
    }
}

/// the files noted for a batch of one client, to refuse a file of another or a copy of one
/// noted, as the core's batch does, when it is added
#[wasm_bindgen]
pub struct BatchKeys {
    core: Shared,
    keys: Vec<(ItemId, FileName)>,
}

impl Debug for BatchKeys {
    fn fmt(&self, formatter: &mut Formatter<'_>) -> fmt::Result {
        formatter
            .debug_struct("BatchKeys")
            .field("keys", &self.keys)
            .finish_non_exhaustive()
    }
}

impl BatchKeys {
    /// note `held`
    ///
    /// # Errors
    /// An `OtherClientError` for a file of another client, and a `FileTwiceError` for a copy
    /// of one noted.
    pub(crate) fn add<H: Hold>(&mut self, held: &mut H) -> Result<(), JsValue> {
        let mut batch = self.core.batch();
        held.add_to(&mut batch).map_err(|error| add_error(&error))?;
        drop(batch);
        let (id, file) = held.key();
        if self.keys.iter().any(|key| key.0 == id && key.1 == file) {
            Err(add_error(&AddError::FileTwice { id, file }))
        } else {
            self.keys.push((id, file));
            Ok(())
        }
    }
}

#[wasm_bindgen]
impl BatchKeys {
    /// forget every file past the first `length` noted
    pub fn truncate(&mut self, length: usize) {
        self.keys.truncate(length);
    }
}

/// the pushes and pulls of many held files at once
#[wasm_bindgen]
impl Client {
    /// no files noted yet, for a batch of this client
    #[wasm_bindgen(js_name = batchKeys)]
    #[must_use]
    pub fn batch_keys(&self) -> BatchKeys {
        BatchKeys {
            core: self.core(),
            keys: Vec::new(),
        }
    }

    /// push every file lent to `files` in one root write, as `onConflict` says, resolving to
    /// the files, which `files` then no longer holds
    #[wasm_bindgen(js_name = pushAll)]
    pub fn push_all(&self, files: &mut HeldFiles, on_conflict: String) -> Promise {
        let core = self.core();
        files.take().settle(async move |files| {
            let on_conflict = crate::held::on_conflict(&on_conflict)?;
            let mut batch = core.batch();
            for file in files.files.iter_mut().flatten() {
                file.add_to(&mut batch)?;
            }
            let pushed = batch.push(on_conflict).await;
            pushed.map_err(|error| batch_error(&error, files))
        })
    }

    /// pull every file lent to `files` from one read of the root, resolving to the files,
    /// which `files` then no longer holds
    #[wasm_bindgen(js_name = pullAll)]
    pub fn pull_all(&self, files: &mut HeldFiles) -> Promise {
        let core = self.core();
        files.take().settle(async move |files| {
            let mut batch = core.batch();
            for file in files.files.iter_mut().flatten() {
                file.add_to(&mut batch)?;
            }
            batch.pull().await.map_err(|error| pull_error(&error))
        })
    }
}

/// a failed push of `files`, a changed reference named as of the kind of its file
fn batch_error<K: rmapi::kind::Kind>(
    error: &PushError<crate::convert::JsFailure, K>,
    files: &HeldFiles,
) -> JsValue {
    let tag = match error {
        PushError::HashChanged { current } => files.tag_of(current.id()),
        _ => None,
    };
    push_error(error, tag)
}
