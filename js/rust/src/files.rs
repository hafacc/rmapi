//! an item's `.metadata`, `.content` and `.template`: read, edited as recorded, timed edits,
//! merged onto a newer version, and written

use crate::convert::{JsError, from_js, named, page_id, to_js, type_error, with_field};
use crate::held::{Holding, Shared};
use js_sys::{Array, Uint8Array};
use rmapi::files::template::PageSize;
use rmapi::files::{
    AnyContentMergeError, ContentEditError, ContentMergeError, DocumentEditError, Nullable,
    Orientation, PageNotFound, PagePosition, SupportedScreen, Tags,
};
use rmapi::{DocumentKind, PageId};
use serde_json::{Map, Value};
use wasm_bindgen::prelude::*;

/// a time in epoch milliseconds, as JavaScript's number holds one
#[expect(
    clippy::cast_precision_loss,
    reason = "a time in milliseconds stays below 2^53 for the next quarter million years"
)]
pub(crate) const fn millis(time: u64) -> f64 {
    time as f64
}

/// a JavaScript time in epoch milliseconds, with one before the epoch read as the epoch
pub(crate) const fn millis_of(time: f64) -> u64 {
    crate::platform::float_to_u64(time)
}

fn bytes(file: &[u8]) -> Uint8Array {
    Uint8Array::from(file)
}

fn names(tags: Option<&Tags>) -> Array {
    tags.into_iter()
        .flat_map(Tags::names)
        .map(JsValue::from_str)
        .collect()
}

/// a page position, `"start"` or `"end"`
fn position(position: &str) -> Result<PagePosition, JsValue> {
    match position {
        "start" => Ok(PagePosition::Start),
        "end" => Ok(PagePosition::End),
        _ => Err(type_error("a page position is \"start\" or \"end\"")),
    }
}

fn orientation(wire: &str) -> Result<Orientation, JsValue> {
    from_js(JsValue::from_str(wire))
}

impl JsError for PageNotFound {
    fn to_js(&self) -> JsValue {
        let made = named("PageNotFoundError", self);
        with_field(made, "page", &JsValue::from_str(&self.0.to_string()))
    }
}

impl JsError for DocumentEditError {
    fn to_js(&self) -> JsValue {
        match self {
            Self::PageNotFound(page) => {
                let made = named("PageNotFoundError", self);
                with_field(made, "page", &JsValue::from_str(&page.to_string()))
            }
            Self::PageList(refused) => refused.to_js(),
            _ => named("ContentEditError", self),
        }
    }
}

impl JsError for ContentEditError {
    fn to_js(&self) -> JsValue {
        let reason = match self {
            Self::NoPageList => "noPageList",
            Self::NoRoom => "noRoom",
            Self::AuthorsFull => "authorsFull",
            Self::DamagedAuthorTable => "damagedAuthorTable",
            Self::CountersUsedUp => "countersUsedUp",
            Self::HasPageList => "hasPageList",
            Self::DuplicatePage(_) => "duplicatePage",
            Self::NotEpub => "notEpub",
            Self::HasPdf => "hasPdf",
            _ => "other",
        };
        let made = with_field(
            named("ContentEditError", self),
            "reason",
            &JsValue::from_str(reason),
        );
        match self {
            Self::DuplicatePage(page) => {
                with_field(made, "page", &JsValue::from_str(&page.to_string()))
            }
            _ => made,
        }
    }
}

impl JsError for ContentMergeError {
    fn to_js(&self) -> JsValue {
        named("ContentMergeError", self)
    }
}

impl JsError for AnyContentMergeError {
    fn to_js(&self) -> JsValue {
        named("ContentMergeError", self)
    }
}

/// the methods every recorded file shares, over the core file `$inner` it holds as its own or
/// as `$held` read through a client
macro_rules! recorded {
    ($wrapper:ident, $inner:ty, $held:ty) => {
        impl $wrapper {
            pub(crate) const fn new(inner: $inner) -> Self {
                Self {
                    inner: Holding::Own(inner),
                }
            }

            /// `held`, to hand to JavaScript
            pub(crate) const fn held(held: $held) -> Self {
                Self {
                    inner: Holding::Held(held),
                }
            }
        }

        impl Clone for $wrapper {
            /// a copy of the file, of its own
            fn clone(&self) -> Self {
                Self::new((*self.inner).clone())
            }
        }

        crate::held::holder!($wrapper, inner);

        #[wasm_bindgen(js_class = $wrapper)]
        impl $wrapper {
            /// whether an edit changes the file from the version as read
            #[wasm_bindgen(js_name = hasEdits)]
            #[must_use]
            pub fn has_edits(&self) -> bool {
                self.inner.has_edits()
            }

            /// the file with its edits made, as the account holds it
            #[wasm_bindgen(js_name = toBytes)]
            #[must_use]
            pub fn to_bytes(&self) -> Uint8Array {
                bytes(&self.inner.to_bytes())
            }
        }
    };
}

/// the file of `$wrapper`, of the core type `$inner`, for a put to edit
macro_rules! put_file {
    ($wrapper:ident, $inner:ty) => {
        impl $wrapper {
            pub(crate) fn inner_mut(&mut self) -> &mut $inner {
                &mut self.inner
            }
        }

        #[wasm_bindgen(js_class = $wrapper)]
        impl $wrapper {
            /// hold the file of `written`, as a put wrote it, keeping the client's hold
            #[wasm_bindgen(js_name = setFile)]
            pub fn set_file(&mut self, written: &Self) {
                *self.inner_mut() = (*written.inner).clone();
            }

            /// a copy of the file, of its own, for a put that takes files by value
            #[must_use]
            pub fn copy(&self) -> Self {
                self.clone()
            }
        }
    };
}

/// the methods of a recorded JSON file, for the keys the core does not read
macro_rules! json_file {
    ($wrapper:ident) => {
        #[wasm_bindgen(js_class = $wrapper)]
        impl $wrapper {
            /// every key the core does not read, as a JSON object
            ///
            /// # Errors
            /// Never, in practice: the keys are JSON.
            pub fn extra(&self) -> Result<JsValue, JsValue> {
                to_js(self.inner.extra())
            }

            /// set a key of the file, where a key the core reads sets its field and any
            /// other is kept in `extra`
            ///
            /// # Warning
            /// A key the core reads is written as given, past the rules its own setter keeps,
            /// so it can leave the file at odds with itself. Prefer the field's own setter.
            ///
            /// # Errors
            /// A `TypeError` if `value` is not JSON, and a `ValidationError` if it is not a
            /// value of the field `key` names; the file is then left as it was.
            #[wasm_bindgen(js_name = setExtra)]
            pub fn set_extra(&mut self, key: String, value: JsValue) -> Result<(), JsValue> {
                let value: Value = from_js(value)?;
                self.inner
                    .set_extra(key, value)
                    .map(drop)
                    .map_err(|error| error.to_js())
            }

            /// remove a key of the file, where a key the core reads clears its field
            ///
            /// # Warning
            /// As for `setExtra`.
            ///
            /// # Errors
            /// A `ValidationError` if `key` names a field the file must have; the file is then
            /// left as it was.
            #[wasm_bindgen(js_name = removeExtra)]
            pub fn remove_extra(&mut self, key: &str) -> Result<(), JsValue> {
                self.inner
                    .remove_extra(key)
                    .map(drop)
                    .map_err(|error| error.to_js())
            }
        }
    };
}

/// a merge's overwritten fields, as an array of their paths
fn overwritten(fields: &rmapi::files::Overwritten) -> Array {
    fields.iter().map(JsValue::from_str).collect()
}

/// an item's `.metadata`
#[wasm_bindgen]
#[derive(Debug)]
pub struct Metadata {
    inner: Holding<crate::held::TaggedMetadata>,
}

recorded!(
    Metadata,
    rmapi::files::Metadata,
    crate::held::TaggedMetadata
);
put_file!(Metadata, rmapi::files::Metadata);
json_file!(Metadata);

#[wasm_bindgen]
impl Metadata {
    /// the `.metadata` of a new item named `name` of `kind`, in `parent`: `""` for the root,
    /// `"trash"` or a folder's id
    ///
    /// # Errors
    /// A `TypeError` for a parent or kind that is none of these.
    pub fn create(name: String, parent: &str, kind: &str) -> Result<Self, JsValue> {
        let parent =
            rmapi::Parent::parse(parent).map_err(|error| type_error(&error.to_string()))?;
        let kind = match kind {
            "document" => rmapi::ItemKind::Document,
            "folder" => rmapi::ItemKind::Folder,
            "template" => rmapi::ItemKind::Template,
            _ => {
                return Err(type_error(
                    "an item is a \"document\", \"folder\" or \"template\"",
                ));
            }
        };
        Ok(Self::new(rmapi::files::Metadata::new_item(
            name, parent, kind,
        )))
    }

    /// a `.metadata` read from `bytes`, with no edits
    ///
    /// # Errors
    /// A `ValidationError` if the bytes are not a `.metadata`.
    pub fn parse(bytes: &[u8]) -> Result<Self, JsValue> {
        rmapi::files::Metadata::parse(bytes)
            .map(Self::new)
            .map_err(|error| error.to_js())
    }

    /// the name shown
    #[wasm_bindgen(getter)]
    #[must_use]
    pub fn name(&self) -> String {
        self.inner.name().to_owned()
    }

    /// `""` for the root, `"trash"`, or the id of the folder it is in
    #[wasm_bindgen(getter)]
    #[must_use]
    pub fn parent(&self) -> String {
        self.inner.parent().to_string()
    }

    /// whether it is starred
    #[wasm_bindgen(getter)]
    #[must_use]
    pub fn starred(&self) -> bool {
        self.inner.starred()
    }

    /// `"document"`, `"folder"` or `"template"`
    #[wasm_bindgen(getter)]
    #[must_use]
    pub fn kind(&self) -> String {
        crate::convert::kind_name(self.inner.kind()).to_owned()
    }

    /// when it last changed, in epoch milliseconds
    #[wasm_bindgen(getter, js_name = lastModified)]
    #[must_use]
    pub fn last_modified(&self) -> f64 {
        millis(self.inner.last_modified())
    }

    /// when it was made, in epoch milliseconds
    #[wasm_bindgen(getter, js_name = createdTime)]
    #[must_use]
    pub fn created_time(&self) -> Option<f64> {
        self.inner.created_time().map(millis)
    }

    /// when it was last opened, in epoch milliseconds
    #[wasm_bindgen(getter, js_name = lastOpened)]
    #[must_use]
    pub fn last_opened(&self) -> Option<f64> {
        self.inner.last_opened().map(millis)
    }

    /// the page it was last open at
    #[wasm_bindgen(getter, js_name = lastOpenedPage)]
    #[must_use]
    pub fn last_opened_page(&self) -> Option<u32> {
        self.inner.last_opened_page()
    }

    /// the `deleted` flag
    #[wasm_bindgen(getter)]
    #[must_use]
    pub fn deleted(&self) -> Option<bool> {
        self.inner.deleted()
    }

    /// the `metadatamodified` flag
    #[wasm_bindgen(getter, js_name = metadataModified)]
    #[must_use]
    pub fn metadata_modified(&self) -> Option<bool> {
        self.inner.metadata_modified()
    }

    /// the `modified` flag
    #[wasm_bindgen(getter)]
    #[must_use]
    pub fn modified(&self) -> Option<bool> {
        self.inner.modified()
    }

    /// the `synced` flag
    #[wasm_bindgen(getter)]
    #[must_use]
    pub fn synced(&self) -> Option<bool> {
        self.inner.synced()
    }

    /// the `new` flag
    #[wasm_bindgen(getter, js_name = isNew)]
    #[must_use]
    pub fn is_new(&self) -> Option<bool> {
        self.inner.is_new()
    }

    /// where it came from
    #[wasm_bindgen(getter)]
    #[must_use]
    pub fn source(&self) -> Option<String> {
        self.inner.source().map(str::to_owned)
    }

    /// the version count
    #[wasm_bindgen(getter)]
    #[must_use]
    #[expect(
        clippy::cast_precision_loss,
        reason = "a count of versions stays far below 2^53"
    )]
    pub fn version(&self) -> Option<f64> {
        self.inner.version().map(|version| version as f64)
    }

    /// rename it
    #[wasm_bindgen(js_name = setName)]
    pub fn set_name(&mut self, name: String) {
        self.inner.set_name(name);
    }

    /// star or unstar it
    #[wasm_bindgen(js_name = setStarred)]
    pub fn set_starred(&mut self, starred: bool) {
        self.inner.set_starred(starred);
    }

    /// set when it last changed, in epoch milliseconds
    #[wasm_bindgen(js_name = setLastModified)]
    pub fn set_last_modified(&mut self, time: f64) {
        self.inner.set_last_modified(millis_of(time));
    }

    /// set when it was last opened, in epoch milliseconds
    #[wasm_bindgen(js_name = setLastOpened)]
    pub fn set_last_opened(&mut self, time: Option<f64>) {
        self.inner.set_last_opened(time.map(millis_of));
    }

    /// set the page it was last open at
    #[wasm_bindgen(js_name = setLastOpenedPage)]
    pub fn set_last_opened_page(&mut self, page: Option<u32>) {
        self.inner.set_last_opened_page(page);
    }

    /// put this file's edits on `newer`, a newer copy, and hold that, returning the fields
    /// both changed
    pub fn merge(&mut self, newer: &Self) -> Array {
        overwritten(&self.inner.merge(&newer.inner))
    }
}

/// a document's `.content` as its class
pub(crate) fn document_content(content: rmapi::files::DocumentContent) -> JsValue {
    DocumentContent::new(content).into()
}

/// a document's `.content`
#[wasm_bindgen]
#[derive(Debug)]
pub struct DocumentContent {
    inner: Holding<rmapi::ClientFile<Shared, rmapi::files::DocumentContent, rmapi::kind::Document>>,
}

recorded!(DocumentContent, rmapi::files::DocumentContent, rmapi::ClientFile<Shared, rmapi::files::DocumentContent, rmapi::kind::Document>);
put_file!(DocumentContent, rmapi::files::DocumentContent);
json_file!(DocumentContent);

#[wasm_bindgen]
impl DocumentContent {
    /// a document's `.content` read from `bytes` as of `read_at`, in epoch milliseconds
    ///
    /// # Errors
    /// A `ValidationError` if the bytes are not a document's `.content`.
    pub fn parse(bytes: &[u8], read_at: f64) -> Result<Self, JsValue> {
        rmapi::files::DocumentContent::parse(
            bytes,
            millis_of(read_at),
            rmapi::files::PageIdSeed::random(),
        )
        .map(Self::new)
        .map_err(|error| error.to_js())
    }

    /// the `.content` of an empty document of `kind`, `"pdf"`, `"epub"` or `"notebook"`
    ///
    /// # Errors
    /// A `TypeError` for another kind.
    pub fn create(kind: &str) -> Result<Self, JsValue> {
        Ok(Self::new(rmapi::files::DocumentContent::new(
            document_kind_of(kind)?,
            rmapi::files::PageIdSeed::random(),
        )))
    }

    /// `"pdf"`, `"epub"` or `"notebook"`
    #[wasm_bindgen(getter, js_name = fileType)]
    #[must_use]
    pub fn file_type(&self) -> String {
        document_kind(self.inner.file_type()).to_owned()
    }

    /// the page the thumbnail comes from, `"lastVisited"`, or `undefined` for a number that
    /// names no page
    #[wasm_bindgen(getter)]
    #[must_use]
    pub fn cover(&self) -> JsValue {
        match self.inner.cover() {
            Some(rmapi::files::CoverPage::Page(page)) => JsValue::from(page),
            Some(rmapi::files::CoverPage::LastVisited) => JsValue::from_str("lastVisited"),
            None => JsValue::UNDEFINED,
        }
    }

    /// the font, empty for the device's own
    #[wasm_bindgen(getter, js_name = fontName)]
    #[must_use]
    pub fn font_name(&self) -> String {
        self.inner.font_name().to_owned()
    }

    /// the line height, or `undefined` for the device's own
    #[wasm_bindgen(getter, js_name = lineHeight)]
    #[must_use]
    pub fn line_height(&self) -> Option<u32> {
        self.inner.line_height()
    }

    /// the margins, in pixels
    #[wasm_bindgen(getter)]
    #[must_use]
    pub fn margins(&self) -> Option<u32> {
        self.inner.margins()
    }

    /// how the page is laid out, as the file spells it
    #[wasm_bindgen(getter)]
    #[must_use]
    pub fn orientation(&self) -> String {
        self.inner.orientation().as_str().to_owned()
    }

    /// how text is aligned, as the file spells it
    #[wasm_bindgen(getter, js_name = textAlignment)]
    #[must_use]
    pub fn text_alignment(&self) -> String {
        self.inner.text_alignment().as_str().to_owned()
    }

    /// the font size
    #[wasm_bindgen(getter, js_name = textScale)]
    #[must_use]
    pub fn text_scale(&self) -> f64 {
        self.inner.text_scale()
    }

    /// how the document is scaled to the screen: a mode as the file spells it, the view
    /// placed by hand, or `undefined` if the file does not say in a way the core reads
    ///
    /// # Errors
    /// Never, in practice.
    pub fn zoom(&self) -> Result<JsValue, JsValue> {
        match self.inner.zoom() {
            Some(rmapi::files::Zoom::Custom(custom)) => to_js(&serde_json::json!({
                "scale": custom.scale,
                "centerX": custom.center_x,
                "centerY": custom.center_y,
                "pageWidth": custom.page_width,
                "pageHeight": custom.page_height,
                "orientation": custom.orientation.as_str(),
            })),
            Some(zoom) => Ok(JsValue::from_str(zoom.mode().as_str())),
            None => Ok(JsValue::UNDEFINED),
        }
    }

    /// the adaptive contrast filter, as the file spells it
    #[wasm_bindgen(getter, js_name = backgroundFilter)]
    #[must_use]
    pub fn background_filter(&self) -> Option<String> {
        self.inner
            .background_filter()
            .map(|filter| filter.as_str().to_owned())
    }

    /// the number of pages the file says it has
    #[wasm_bindgen(getter, js_name = pageCount)]
    #[must_use]
    #[expect(clippy::cast_precision_loss, reason = "a page count stays below 2^53")]
    pub fn page_count(&self) -> f64 {
        self.inner.page_count() as f64
    }

    /// the number of pages of the original pdf or epub
    #[wasm_bindgen(getter, js_name = originalPageCount)]
    #[must_use]
    #[expect(clippy::cast_precision_loss, reason = "a page count stays below 2^53")]
    pub fn original_page_count(&self) -> Option<f64> {
        self.inner.original_page_count().map(|count| count as f64)
    }

    /// the format version of the file
    #[wasm_bindgen(getter, js_name = formatVersion)]
    #[must_use]
    #[expect(clippy::cast_precision_loss, reason = "a version stays below 2^53")]
    pub fn format_version(&self) -> Option<f64> {
        self.inner.format_version().map(|version| version as f64)
    }

    /// the place in the page order of the page last open
    #[wasm_bindgen(getter, js_name = lastOpenedPage)]
    #[must_use]
    pub fn last_opened_page(&self) -> Option<u32> {
        self.inner.last_opened_page()
    }

    /// the size the file says the document has, as text
    #[wasm_bindgen(getter, js_name = sizeInBytes)]
    #[must_use]
    pub fn size_in_bytes(&self) -> Option<String> {
        self.inner.size_in_bytes().map(str::to_owned)
    }

    /// whether it is an EPUB the tablet never laid out, with no PDF among `bodies`, each
    /// `"pdf"` or `"epub"`
    ///
    /// # Errors
    /// A `TypeError` for a body that is neither.
    #[wasm_bindgen(js_name = needsPageIds)]
    pub fn needs_page_ids(&self, bodies: Vec<String>) -> Result<bool, JsValue> {
        let bodies = bodies
            .into_iter()
            .map(|kind| crate::convert::body_kind(&kind))
            .collect::<Result<Vec<_>, _>>()?;
        Ok(self.inner.needs_page_ids(&bodies))
    }

    /// the ids of the pages, in page order
    #[wasm_bindgen(js_name = pageOrder)]
    #[must_use]
    pub fn page_order(&self) -> Array {
        self.inner
            .page_order()
            .map(|page| JsValue::from_str(&page.to_string()))
            .collect()
    }

    /// the `cPages` page list, as the file holds it
    ///
    /// # Errors
    /// Never, in practice.
    #[wasm_bindgen(js_name = pageList)]
    pub fn page_list(&self) -> Result<JsValue, JsValue> {
        to_js(&self.inner.page_list())
    }

    /// the `pages` list, or `undefined` when absent or null; the page edits edit it when the
    /// document has no `cPages`
    #[must_use]
    pub fn pages(&self) -> Option<Vec<String>> {
        self.inner
            .pages()?
            .value()
            .map(|pages| pages.iter().map(ToString::to_string).collect())
    }

    /// for each page of `pages`, the page of the PDF or EPUB it shows, or `undefined` for a
    /// page added
    #[wasm_bindgen(js_name = redirectionPageMap)]
    #[must_use]
    pub fn redirection_page_map(&self) -> Option<Array> {
        self.inner.redirection_page_map().map(|pages| {
            pages
                .map(|page| page.map_or(JsValue::UNDEFINED, JsValue::from))
                .collect()
        })
    }

    /// the `dummyDocument` flag
    #[wasm_bindgen(getter, js_name = dummyDocument)]
    #[must_use]
    pub fn dummy_document(&self) -> Option<bool> {
        self.inner.dummy_document()
    }

    /// the view's transform matrix, as the file holds it
    ///
    /// # Errors
    /// Never, in practice.
    pub fn transform(&self) -> Result<JsValue, JsValue> {
        to_js(&self.inner.transform())
    }

    /// the record of keyboard use, as the file holds it
    ///
    /// # Errors
    /// Never, in practice.
    #[wasm_bindgen(js_name = keyboardMetadata)]
    pub fn keyboard_metadata(&self) -> Result<JsValue, JsValue> {
        to_js(&self.inner.keyboard_metadata())
    }

    /// the tag names
    #[must_use]
    pub fn tags(&self) -> Array {
        names(self.inner.tags())
    }

    /// the tags as the file holds them: `{ name, timestamp }`, or bare names from older
    /// firmware
    ///
    /// # Errors
    /// Never, in practice.
    #[wasm_bindgen(js_name = tagList)]
    pub fn tag_list(&self) -> Result<JsValue, JsValue> {
        to_js(&self.inner.tags())
    }

    /// the tags of pages, as `{ name, pageId, timestamp }`
    ///
    /// # Errors
    /// Never, in practice.
    #[wasm_bindgen(js_name = pageTags)]
    pub fn page_tags(&self) -> Result<JsValue, JsValue> {
        to_js(self.inner.page_tags().unwrap_or_default())
    }

    /// the book's details: authors, title, publisher and the like
    ///
    /// # Errors
    /// Never, in practice.
    #[wasm_bindgen(js_name = bookInfo)]
    pub fn book_info(&self) -> Result<JsValue, JsValue> {
        to_js(self.inner.book_info())
    }

    /// the extra metadata, mostly the pens used and their settings
    ///
    /// # Errors
    /// Never, in practice.
    #[wasm_bindgen(js_name = extraMetadata)]
    pub fn extra_metadata(&self) -> Result<JsValue, JsValue> {
        to_js(self.inner.extra_metadata())
    }

    /// set a field, by its key in the file, as `rmapi::views::content` reads it
    ///
    /// # Errors
    /// A `TypeError` if the key or the value is not one a field takes.
    #[wasm_bindgen(js_name = setField)]
    pub fn set_field(&mut self, key: &str, value: JsValue) -> Result<(), JsValue> {
        let value: Value = from_js(value)?;
        let field = rmapi::views::content::content_field(key, &value)
            .ok_or_else(|| type_error(&format!("not a value of the field {key}")))?;
        self.inner.set_field(&field);
        Ok(())
    }

    /// set the kind of document, `"pdf"`, `"epub"` or `"notebook"`
    ///
    /// # Warning
    /// The kind must match the document's PDF or EPUB, or its lack of one; another leaves
    /// the device reading the document as what it is not.
    ///
    /// # Errors
    /// A `TypeError` for another kind.
    #[wasm_bindgen(js_name = setFileType)]
    pub fn set_file_type(&mut self, kind: &str) -> Result<(), JsValue> {
        self.inner.set_file_type(document_kind_of(kind)?);
        Ok(())
    }

    /// set the book's details, as `bookInfo` returns them
    ///
    /// # Errors
    /// A `TypeError` if `info` is not of their shape.
    #[wasm_bindgen(js_name = setBookInfo)]
    pub fn set_book_info(&mut self, info: JsValue) -> Result<(), JsValue> {
        self.inner.set_book_info(from_js(info)?);
        Ok(())
    }

    /// set the extra metadata, mostly the pens used and their settings
    ///
    /// # Errors
    /// A `TypeError` if `metadata` is not a JSON object.
    #[wasm_bindgen(js_name = setExtraMetadata)]
    pub fn set_extra_metadata(&mut self, metadata: JsValue) -> Result<(), JsValue> {
        self.inner.set_extra_metadata(from_js(metadata)?);
        Ok(())
    }

    /// set the tags as the file holds them, stamps and all, or remove them for `undefined`
    ///
    /// # Warning
    /// A merge orders tags by their stamps, so a tag stamped earlier than a copy elsewhere
    /// removed it stays removed. Prefer `addTag` and `removeTag`, which stamp the edit now.
    ///
    /// # Errors
    /// A `TypeError` if `tags` is not of the shape `tagList` returns.
    #[wasm_bindgen(js_name = setTags)]
    pub fn set_tags(&mut self, tags: JsValue) -> Result<(), JsValue> {
        self.inner.set_tags(from_js(tags)?);
        Ok(())
    }

    /// set the tags of pages as `{ name, pageId, timestamp }`, or remove them for `undefined`
    ///
    /// # Warning
    /// A tag of a page the document does not list is kept but shows nowhere, and stamps
    /// order a merge as for `setTags`. Prefer `addPageTag` and `removePageTag`, which check
    /// the page.
    ///
    /// # Errors
    /// A `TypeError` if `tags` is not of that shape.
    #[wasm_bindgen(js_name = setPageTags)]
    pub fn set_page_tags(&mut self, tags: JsValue) -> Result<(), JsValue> {
        self.inner.set_page_tags(from_js(tags)?);
        Ok(())
    }

    /// set the format version of the file, or remove it for `undefined`
    ///
    /// # Errors
    /// A `TypeError` if `version` is not an integer.
    #[wasm_bindgen(js_name = setFormatVersion)]
    pub fn set_format_version(&mut self, version: JsValue) -> Result<(), JsValue> {
        self.inner.set_format_version(from_js(version)?);
        Ok(())
    }

    /// set the place in the page order of the page last open, or remove it
    ///
    /// # Warning
    /// A page past the last one listed is kept, and the device opens the document at its
    /// end.
    #[wasm_bindgen(js_name = setLastOpenedPage)]
    pub fn set_last_opened_page(&mut self, page: Option<u32>) {
        self.inner.set_last_opened_page(page);
    }

    /// set `pageCount`, the number of pages, alone
    ///
    /// # Warning
    /// A count that does not count the pages `cPages` or `pages` lists leaves the file at
    /// odds with itself. A page edit such as `addPage` keeps the count matching, and
    /// `setPages` sets it with the ids.
    ///
    /// # Errors
    /// A `TypeError` if `count` is not an integer.
    #[wasm_bindgen(js_name = setRawPageCount)]
    pub fn set_raw_page_count(&mut self, count: JsValue) -> Result<(), JsValue> {
        self.inner.set_raw_page_count(from_js(count)?);
        Ok(())
    }

    /// set `originalPageCount`, the number of pages of the file the document was made from,
    /// or remove it for `undefined`
    ///
    /// # Warning
    /// A count the PDF or EPUB does not have leaves the file at odds with itself. Prefer
    /// `setPages`, which sets it with the ids.
    ///
    /// # Errors
    /// A `TypeError` if `count` is not an integer.
    #[wasm_bindgen(js_name = setOriginalPageCount)]
    pub fn set_original_page_count(&mut self, count: JsValue) -> Result<(), JsValue> {
        self.inner.set_original_page_count(from_js(count)?);
        Ok(())
    }

    /// set the `pages` list alone: removed for `undefined`, written as `null` for `null`
    ///
    /// # Warning
    /// This writes no `redirectionPageMap`, `pageCount` or `originalPageCount`, so it can
    /// leave counts that do not match the ids, a map that points past them, the same id
    /// twice, or ids beside a `cPages` that the device reads instead. Prefer `setPages`,
    /// which writes them together and refuses those.
    ///
    /// # Errors
    /// A `TypeError` if `pages` is not a list of page ids.
    #[wasm_bindgen(js_name = setRawPages)]
    pub fn set_raw_pages(&mut self, pages: JsValue) -> Result<(), JsValue> {
        let pages: Option<Nullable<Vec<PageId>>> = if pages.is_undefined() {
            None
        } else {
            Some(from_js(pages)?)
        };
        self.inner.set_raw_pages(pages);
        Ok(())
    }

    /// set `redirectionPageMap` alone: for each page of `pages`, the page of the PDF or EPUB
    /// it shows, or -1 for a page added; removed for `undefined`
    ///
    /// # Warning
    /// A map of another length than `pages`, or one that points past the file's pages,
    /// leaves the file at odds with itself. Prefer `setPages` and the page edits, which keep
    /// it matching.
    ///
    /// # Errors
    /// A `TypeError` if `map` is not a list of integers.
    #[wasm_bindgen(js_name = setRedirectionPageMap)]
    pub fn set_redirection_page_map(&mut self, map: JsValue) -> Result<(), JsValue> {
        self.inner.set_redirection_page_map(from_js(map)?);
        Ok(())
    }

    /// set the size the file says the document has, as text, or remove it
    #[wasm_bindgen(js_name = setSizeInBytes)]
    #[expect(
        clippy::needless_pass_by_value,
        reason = "wasm-bindgen passes an optional string as an owned one"
    )]
    pub fn set_size_in_bytes(&mut self, size: Option<String>) {
        self.inner.set_size_in_bytes(size.as_deref());
    }

    /// set the `dummyDocument` flag, or remove it
    #[wasm_bindgen(js_name = setDummyDocument)]
    pub fn set_dummy_document(&mut self, dummy: Option<bool>) {
        self.inner.set_dummy_document(dummy);
    }

    /// set the view's transform matrix as the file holds it, or remove it for `undefined`
    ///
    /// # Errors
    /// A `TypeError` if `transform` is not of its shape.
    #[wasm_bindgen(js_name = setTransform)]
    pub fn set_transform(&mut self, transform: JsValue) -> Result<(), JsValue> {
        self.inner.set_transform(from_js(transform)?);
        Ok(())
    }

    /// set the record of keyboard use as the file holds it, or remove it for `undefined`
    ///
    /// # Errors
    /// A `TypeError` if `metadata` is not of its shape.
    #[wasm_bindgen(js_name = setKeyboardMetadata)]
    pub fn set_keyboard_metadata(&mut self, metadata: JsValue) -> Result<(), JsValue> {
        self.inner.set_keyboard_metadata(from_js(metadata)?);
        Ok(())
    }

    /// set the whole `cPages` page list as the file holds it, or remove it for `undefined`
    ///
    /// # Warning
    /// The list is written as given, unsigned: stamps that do not order after the ones
    /// another copy holds lose a merge to them, an author table that lacks an author of a
    /// stamp cannot be merged, and a list beside `pages` hides it from the device. A
    /// `pageCount` that no longer counts the pages leaves the file at odds with itself.
    /// Prefer the page edits, such as `addPage`, which stamp each change.
    ///
    /// # Errors
    /// A `TypeError` if `list` is not of its shape.
    #[wasm_bindgen(js_name = setPageList)]
    pub fn set_page_list(&mut self, list: JsValue) -> Result<(), JsValue> {
        self.inner.set_page_list(from_js(list)?);
        Ok(())
    }

    /// set the page ids of a document without `cPages`, as the reMarkable Mac app does: the
    /// `pages` list, `redirectionPageMap` as `0..n`, and `pageCount` and `originalPageCount`
    /// as `n`
    ///
    /// # Errors
    /// A `TypeError` for an id that is not a page id, and a `ContentEditError` if the
    /// document has `cPages` or `pages` lists an id twice.
    #[wasm_bindgen(js_name = setPages)]
    #[expect(
        clippy::needless_pass_by_value,
        reason = "wasm-bindgen passes an array of strings as a Vec"
    )]
    pub fn set_pages(&mut self, pages: Vec<String>) -> Result<(), JsValue> {
        let pages = pages
            .iter()
            .map(|page| page_id(page))
            .collect::<Result<Vec<_>, _>>()?;
        self.inner
            .set_pages(&pages)
            .map(drop)
            .map_err(|error| error.to_js())
    }

    /// tag the document
    #[wasm_bindgen(js_name = addTag)]
    pub fn add_tag(&mut self, name: &str) {
        self.inner.add_tag(name);
    }

    /// untag the document
    #[wasm_bindgen(js_name = removeTag)]
    pub fn remove_tag(&mut self, name: &str) {
        self.inner.remove_tag(name);
    }

    /// tag a page
    ///
    /// # Errors
    /// A `PageNotFoundError` if the document has no such page.
    #[wasm_bindgen(js_name = addPageTag)]
    pub fn add_page_tag(&mut self, page: &str, name: &str) -> Result<(), JsValue> {
        let page = page_id(page)?;
        self.inner
            .add_page_tag(page, name)
            .map(|_| ())
            .map_err(|error| error.to_js())
    }

    /// untag a page
    ///
    /// # Errors
    /// A `PageNotFoundError` if the document has no such page.
    #[wasm_bindgen(js_name = removePageTag)]
    pub fn remove_page_tag(&mut self, page: &str, name: &str) -> Result<(), JsValue> {
        let page = page_id(page)?;
        self.inner
            .remove_page_tag(page, name)
            .map(|_| ())
            .map_err(|error| error.to_js())
    }

    /// add a blank page at `"start"` or `"end"`, returning its id
    ///
    /// It edits `cPages` when the document has it, and else the `pages` list, where the page
    /// added maps to -1 in `redirectionPageMap`.
    ///
    /// # Errors
    /// A `ContentEditError` if the document lists no page ids or its page list cannot take
    /// it.
    #[wasm_bindgen(js_name = addPage)]
    pub fn add_page(&mut self, at: &str) -> Result<String, JsValue> {
        let at = position(at)?;
        self.inner
            .add_page(at)
            .map(|page| page.to_string())
            .map_err(|error| error.to_js())
    }

    /// add a blank page right after `after`, returning its id
    ///
    /// # Errors
    /// A `PageNotFoundError` or `ContentEditError`.
    #[wasm_bindgen(js_name = addPageAfter)]
    pub fn add_page_after(&mut self, after: &str) -> Result<String, JsValue> {
        let after = page_id(after)?;
        self.inner
            .add_page_after(after)
            .map(|page| page.to_string())
            .map_err(|error| error.to_js())
    }

    /// move a page to `"start"` or `"end"`
    ///
    /// # Errors
    /// A `PageNotFoundError` or `ContentEditError`.
    #[wasm_bindgen(js_name = movePage)]
    pub fn move_page(&mut self, page: &str, to: &str) -> Result<(), JsValue> {
        let (page, to) = (page_id(page)?, position(to)?);
        self.inner
            .move_page(page, to)
            .map(|_| ())
            .map_err(|error| error.to_js())
    }

    /// move a page to right after `after`
    ///
    /// # Errors
    /// A `PageNotFoundError` or `ContentEditError`.
    #[wasm_bindgen(js_name = movePageAfter)]
    pub fn move_page_after(&mut self, page: &str, after: &str) -> Result<(), JsValue> {
        let (page, after) = (page_id(page)?, page_id(after)?);
        self.inner
            .move_page_after(page, after)
            .map(|_| ())
            .map_err(|error| error.to_js())
    }

    /// delete a page
    ///
    /// # Errors
    /// A `PageNotFoundError` or `ContentEditError`.
    #[wasm_bindgen(js_name = deletePage)]
    pub fn delete_page(&mut self, page: &str) -> Result<(), JsValue> {
        let page = page_id(page)?;
        self.inner
            .delete_page(page)
            .map(|_| ())
            .map_err(|error| error.to_js())
    }

    /// put this file's edits on `newer`, a newer copy, and hold that, returning the fields
    /// both changed
    ///
    /// # Errors
    /// A `ContentMergeError` if the two cannot be merged; the file is then left as it was.
    pub fn merge(&mut self, newer: &Self) -> Result<Array, JsValue> {
        self.inner
            .merge(&newer.inner)
            .map(|fields| overwritten(&fields))
            .map_err(|error| error.to_js())
    }
}

/// a document kind spelled as `rmapi-js` spells it
fn document_kind_of(kind: &str) -> Result<DocumentKind, JsValue> {
    match kind {
        "pdf" => Ok(DocumentKind::Pdf),
        "epub" => Ok(DocumentKind::Epub),
        "notebook" => Ok(DocumentKind::Notebook),
        _ => Err(type_error(
            "a document is a \"pdf\", \"epub\" or \"notebook\"",
        )),
    }
}

/// a document kind as `rmapi-js` spells it
pub(crate) const fn document_kind(kind: DocumentKind) -> &'static str {
    match kind {
        DocumentKind::Pdf => "pdf",
        DocumentKind::Epub => "epub",
        _ => "notebook",
    }
}

/// a folder's `.content` as its class
pub(crate) fn folder_content(content: rmapi::files::FolderContent) -> JsValue {
    FolderContent::new(content).into()
}

/// a folder's `.content`
#[wasm_bindgen]
#[derive(Debug)]
pub struct FolderContent {
    inner: Holding<rmapi::ClientFile<Shared, rmapi::files::FolderContent, rmapi::kind::Folder>>,
}

recorded!(FolderContent, rmapi::files::FolderContent, rmapi::ClientFile<Shared, rmapi::files::FolderContent, rmapi::kind::Folder>);
put_file!(FolderContent, rmapi::files::FolderContent);
json_file!(FolderContent);

#[wasm_bindgen]
impl FolderContent {
    /// a folder's `.content` read from `bytes` as of `read_at`, in epoch milliseconds
    ///
    /// # Errors
    /// A `ValidationError` if the bytes are not a folder's `.content`.
    pub fn parse(bytes: &[u8], read_at: f64) -> Result<Self, JsValue> {
        rmapi::files::FolderContent::parse(bytes, millis_of(read_at))
            .map(Self::new)
            .map_err(|error| error.to_js())
    }

    /// the tag names
    #[must_use]
    pub fn tags(&self) -> Array {
        names(self.inner.tags())
    }

    /// the tags as the file holds them: `{ name, timestamp }`, or bare names from older
    /// firmware
    ///
    /// # Errors
    /// Never, in practice.
    #[wasm_bindgen(js_name = tagList)]
    pub fn tag_list(&self) -> Result<JsValue, JsValue> {
        to_js(&self.inner.tags())
    }

    /// tag the folder
    #[wasm_bindgen(js_name = addTag)]
    pub fn add_tag(&mut self, name: &str) {
        self.inner.add_tag(name);
    }

    /// untag the folder
    #[wasm_bindgen(js_name = removeTag)]
    pub fn remove_tag(&mut self, name: &str) {
        self.inner.remove_tag(name);
    }

    /// set the tags as the file holds them, stamps and all, or remove them for `undefined`
    ///
    /// # Warning
    /// A merge orders tags by their stamps, so a tag stamped earlier than a copy elsewhere
    /// removed it stays removed. Prefer `addTag` and `removeTag`, which stamp the edit now.
    ///
    /// # Errors
    /// A `TypeError` if `tags` is not of the shape `tagList` returns.
    #[wasm_bindgen(js_name = setTags)]
    pub fn set_tags(&mut self, tags: JsValue) -> Result<(), JsValue> {
        self.inner.set_tags(from_js(tags)?);
        Ok(())
    }

    /// put this file's edits on `newer`, a newer copy, and hold that, returning the fields
    /// both changed
    ///
    /// # Errors
    /// A `ContentMergeError` if the two cannot be merged; the file is then left as it was.
    pub fn merge(&mut self, newer: &Self) -> Result<Array, JsValue> {
        self.inner
            .merge(&newer.inner)
            .map(|fields| overwritten(&fields))
            .map_err(|error| error.to_js())
    }
}

/// a template's `.content` as its class
pub(crate) fn template_content(content: rmapi::files::TemplateContent) -> JsValue {
    TemplateContent::new(content).into()
}

/// a template's `.content`, which holds nothing but keys the core does not read
#[wasm_bindgen]
#[derive(Debug)]
pub struct TemplateContent {
    inner: Holding<rmapi::ClientFile<Shared, rmapi::files::TemplateContent, rmapi::kind::Template>>,
}

recorded!(TemplateContent, rmapi::files::TemplateContent, rmapi::ClientFile<Shared, rmapi::files::TemplateContent, rmapi::kind::Template>);
put_file!(TemplateContent, rmapi::files::TemplateContent);
json_file!(TemplateContent);

#[wasm_bindgen]
impl TemplateContent {
    /// a template's `.content` read from `bytes` as of `read_at`, in epoch milliseconds
    ///
    /// # Errors
    /// A `ValidationError` if the bytes are not a template's `.content`.
    pub fn parse(bytes: &[u8], read_at: f64) -> Result<Self, JsValue> {
        rmapi::files::TemplateContent::parse(bytes, millis_of(read_at))
            .map(Self::new)
            .map_err(|error| error.to_js())
    }

    /// put this file's edits on `newer`, a newer copy, and hold that, returning the fields
    /// both changed
    ///
    /// # Errors
    /// A `ContentMergeError` if the two cannot be merged; the file is then left as it was.
    pub fn merge(&mut self, newer: &Self) -> Result<Array, JsValue> {
        self.inner
            .merge(&newer.inner)
            .map(|fields| overwritten(&fields))
            .map_err(|error| error.to_js())
    }
}

/// a template's `.template`, its definition
#[wasm_bindgen]
#[derive(Debug)]
pub struct Template {
    inner: Holding<rmapi::ClientTemplate<Shared>>,
}

recorded!(
    Template,
    rmapi::files::Template,
    rmapi::ClientTemplate<Shared>
);
put_file!(Template, rmapi::files::Template);
json_file!(Template);

fn strings(value: JsValue) -> Result<Vec<String>, JsValue> {
    from_js(value)
}

#[wasm_bindgen]
impl Template {
    /// a template's `.template` read from `bytes` as of `read_at`, in epoch milliseconds
    ///
    /// # Errors
    /// A `ValidationError` if the bytes are not a `.template`.
    pub fn parse(bytes: &[u8], read_at: f64) -> Result<Self, JsValue> {
        rmapi::files::Template::parse(bytes, millis_of(read_at))
            .map(Self::new)
            .map_err(|error| error.to_js())
    }

    /// a new template's definition, with nothing drawn
    ///
    /// # Errors
    /// A `TypeError` if `orientation` is not `"portrait"` or `"landscape"`.
    pub fn create(name: String, orientation_wire: &str) -> Result<Self, JsValue> {
        let orientation = orientation(orientation_wire)?;
        Ok(Self::new(rmapi::files::Template::new(name, orientation)))
    }

    /// the name shown
    #[wasm_bindgen(getter)]
    #[must_use]
    pub fn name(&self) -> String {
        self.inner.name().to_owned()
    }

    /// who made it
    #[wasm_bindgen(getter)]
    #[must_use]
    pub fn author(&self) -> String {
        self.inner.author().to_owned()
    }

    /// the icon, as the file holds it
    #[wasm_bindgen(getter, js_name = iconData)]
    #[must_use]
    pub fn icon_data(&self) -> String {
        self.inner.icon_data().to_owned()
    }

    /// the categories it is listed under
    #[must_use]
    pub fn categories(&self) -> Vec<String> {
        self.inner.categories().to_vec()
    }

    /// its labels
    #[must_use]
    pub fn labels(&self) -> Option<Vec<String>> {
        self.inner.labels().map(<[String]>::to_vec)
    }

    /// how it is laid out, as the file spells it
    #[wasm_bindgen(getter)]
    #[must_use]
    pub fn orientation(&self) -> String {
        self.inner.orientation().as_str().to_owned()
    }

    /// its version, as the file holds it
    #[wasm_bindgen(getter, js_name = templateVersion)]
    #[must_use]
    pub fn template_version(&self) -> String {
        self.inner.template_version().to_owned()
    }

    /// the screens it is made for, as the file holds them
    ///
    /// # Errors
    /// Never, in practice.
    #[wasm_bindgen(js_name = supportedScreens)]
    pub fn supported_screens(&self) -> Result<JsValue, JsValue> {
        to_js(&self.inner.supported_screens())
    }

    /// what it draws, as the file holds it
    ///
    /// # Errors
    /// Never, in practice.
    pub fn items(&self) -> Result<JsValue, JsValue> {
        to_js(self.inner.items())
    }

    /// the constants its items use, as the file holds them
    ///
    /// # Errors
    /// Never, in practice.
    pub fn constants(&self) -> Result<JsValue, JsValue> {
        to_js(&self.inner.constants())
    }

    /// the format version of the file
    #[wasm_bindgen(getter, js_name = formatVersion)]
    #[must_use]
    #[expect(clippy::cast_precision_loss, reason = "a version stays below 2^53")]
    pub fn format_version(&self) -> Option<f64> {
        self.inner.format_version().map(|version| version as f64)
    }

    /// rename it
    #[wasm_bindgen(js_name = setName)]
    pub fn set_name(&mut self, name: String) {
        self.inner.set_name(name);
    }

    /// set who made it
    #[wasm_bindgen(js_name = setAuthor)]
    pub fn set_author(&mut self, author: String) {
        self.inner.set_author(author);
    }

    /// set the icon
    #[wasm_bindgen(js_name = setIconData)]
    pub fn set_icon_data(&mut self, icon: String) {
        self.inner.set_icon_data(icon);
    }

    /// set how it is laid out
    ///
    /// # Errors
    /// A `TypeError` for a value that is not an orientation.
    #[wasm_bindgen(js_name = setOrientation)]
    pub fn set_orientation(&mut self, wire: &str) -> Result<(), JsValue> {
        self.inner.set_orientation(orientation(wire)?);
        Ok(())
    }

    /// set its version
    #[wasm_bindgen(js_name = setTemplateVersion)]
    pub fn set_template_version(&mut self, version: String) {
        self.inner.set_template_version(version);
    }

    /// set the format version of the file, or remove it for `undefined`
    ///
    /// # Errors
    /// A `TypeError` if `version` is not an integer.
    #[wasm_bindgen(js_name = setFormatVersion)]
    pub fn set_format_version(&mut self, version: JsValue) -> Result<(), JsValue> {
        self.inner.set_format_version(from_js(version)?);
        Ok(())
    }

    /// set the categories it is listed under
    ///
    /// # Errors
    /// A `TypeError` if they are not strings.
    #[wasm_bindgen(js_name = setCategories)]
    pub fn set_categories(&mut self, categories: JsValue) -> Result<(), JsValue> {
        self.inner.set_categories(strings(categories)?);
        Ok(())
    }

    /// set its labels, or none
    ///
    /// # Errors
    /// A `TypeError` if they are not strings.
    #[wasm_bindgen(js_name = setLabels)]
    pub fn set_labels(&mut self, labels: JsValue) -> Result<(), JsValue> {
        let labels = if labels.is_undefined() || labels.is_null() {
            None
        } else {
            Some(strings(labels)?)
        };
        self.inner.set_labels(labels);
        Ok(())
    }

    /// set the screens it is made for, or none
    ///
    /// # Errors
    /// A `TypeError` if they are not screens as the file holds them.
    #[wasm_bindgen(js_name = setSupportedScreens)]
    pub fn set_supported_screens(&mut self, screens: JsValue) -> Result<(), JsValue> {
        let screens: Option<Vec<SupportedScreen>> = from_js(screens)?;
        self.inner.set_supported_screens(screens);
        Ok(())
    }

    /// set what it draws
    ///
    /// # Errors
    /// A `TypeError` if `items` is not a list of JSON values.
    #[wasm_bindgen(js_name = setItems)]
    pub fn set_items(&mut self, items: JsValue) -> Result<(), JsValue> {
        let items: Vec<Value> = from_js(items)?;
        self.inner.set_items(items);
        Ok(())
    }

    /// set the constants its items use, or none
    ///
    /// # Errors
    /// A `TypeError` if `constants` is not a list of JSON objects.
    #[wasm_bindgen(js_name = setConstants)]
    pub fn set_constants(&mut self, constants: JsValue) -> Result<(), JsValue> {
        let constants: Option<Vec<Map<String, Value>>> = from_js(constants)?;
        self.inner.set_constants(constants);
        Ok(())
    }

    /// what it draws on a screen `width` by `height` pixels, on a page `page_height` tall, as a
    /// template buffer
    ///
    /// # Errors
    /// A `RangeError` for a size `PageSize` refuses, and a `LayoutError` if the template cannot
    /// be worked out.
    pub fn layout(&self, width: f32, height: f32, page_height: f32) -> Result<Uint8Array, JsValue> {
        let size = PageSize::new(width, height)
            .and_then(|size| size.scrolled(page_height))
            .map_err(|error| named("RangeError", &error))?;
        self.inner
            .layout(size)
            .map(|drawing| bytes(&rmapi::views::template::encode(&drawing)))
            .map_err(crate::template::layout_error)
    }

    /// rmapi's version of the tablet's paper `paper`
    ///
    /// # Errors
    /// A `TypeError` if `paper` is not a paper rmapi has a version of.
    #[wasm_bindgen(js_name = builtIn)]
    pub fn built_in(paper: &str) -> Result<Self, JsValue> {
        Ok(Self::new(crate::template::paper(paper)?.template()))
    }

    /// put this file's edits on `newer`, a newer copy, and hold that, returning the fields
    /// both changed
    pub fn merge(&mut self, newer: &Self) -> Array {
        overwritten(&self.inner.merge(&newer.inner))
    }
}

/// the method of a page's sidecar class `$wrapper` that names the page it is of
macro_rules! page_file {
    ($wrapper:ident) => {
        #[wasm_bindgen(js_class = $wrapper)]
        impl $wrapper {
            /// the page the file is of, for one read through a client
            #[must_use]
            pub fn page(&self) -> Option<String> {
                match &self.inner {
                    Holding::Held(held) => Some(held.id().to_string()),
                    _ => None,
                }
            }
        }
    };
}

/// a document's `.pagedata`: the template name of each page
#[wasm_bindgen]
#[derive(Debug)]
pub struct PageData {
    inner: Holding<rmapi::ClientPageData<Shared>>,
}

recorded!(
    PageData,
    rmapi::files::PageData,
    rmapi::ClientPageData<Shared>
);
put_file!(PageData, rmapi::files::PageData);

/// `error`, a name that holds a newline, as a `TypeError`
fn newline(error: rmapi::files::NewlineInName) -> JsValue {
    named("TypeError", &error)
}

#[wasm_bindgen]
impl PageData {
    /// a `.pagedata` naming `templates`
    ///
    /// # Errors
    /// A `TypeError` if a name holds a newline.
    #[expect(
        clippy::needless_pass_by_value,
        reason = "wasm-bindgen passes an array of strings as a Vec"
    )]
    pub fn create(templates: Vec<String>) -> Result<Self, JsValue> {
        rmapi::files::PageData::new(templates.iter().map(String::as_str))
            .map(Self::new)
            .map_err(newline)
    }

    /// a `.pagedata` read from `bytes`, with no edits
    ///
    /// # Errors
    /// A `ValidationError` if the bytes are not UTF-8.
    pub fn parse(bytes: &[u8]) -> Result<Self, JsValue> {
        rmapi::files::PageData::read(bytes)
            .map(Self::new)
            .map_err(|error| {
                with_field(
                    named("ValidationError", &error),
                    "kind",
                    &JsValue::from_str("notUtf8"),
                )
            })
    }

    /// the template name of each page, in page order
    #[must_use]
    pub fn templates(&self) -> Vec<String> {
        self.inner.templates().map(str::to_owned).collect()
    }

    /// set the template of the page at `index`, where one past the last page adds a page
    ///
    /// # Errors
    /// A `TypeError` if `name` holds a newline, and a `RangeError` if `index` is more than one
    /// past the last page; the file is then left as it was.
    #[wasm_bindgen(js_name = setTemplate)]
    pub fn set_template(&mut self, index: usize, name: String) -> Result<(), JsValue> {
        self.inner
            .set_template(index, name)
            .map(drop)
            .map_err(|error| match error {
                rmapi::files::SetTemplateError::NewlineInName(error) => newline(error),
                rmapi::files::SetTemplateError::PastEnd { .. } => named("RangeError", &error),
            })
    }

    /// set the template of every page, in page order
    ///
    /// # Errors
    /// As for `setTemplate`.
    #[wasm_bindgen(js_name = setTemplates)]
    pub fn set_templates(&mut self, templates: Vec<String>) -> Result<(), JsValue> {
        self.inner
            .set_templates(templates)
            .map(drop)
            .map_err(newline)
    }

    /// put this file's edits on `newer`, a newer copy, and hold that, returning the pages both
    /// changed, each by its place
    pub fn merge(&mut self, newer: &Self) -> Array {
        overwritten(&self.inner.merge(&newer.inner))
    }
}

/// a page's `-metadata.json`: its layer names
#[wasm_bindgen]
#[derive(Debug)]
pub struct PageMetadata {
    inner: Holding<rmapi::ClientPageMetadata<Shared>>,
}

recorded!(
    PageMetadata,
    rmapi::files::PageMetadata,
    rmapi::ClientPageMetadata<Shared>
);
put_file!(PageMetadata, rmapi::files::PageMetadata);
json_file!(PageMetadata);
page_file!(PageMetadata);

#[wasm_bindgen]
impl PageMetadata {
    /// the metadata of a page with `layers`
    ///
    /// # Errors
    /// A `TypeError` if `layers` are not layers.
    pub fn create(layers: JsValue) -> Result<Self, JsValue> {
        Ok(Self::new(rmapi::files::PageMetadata::new(from_js(layers)?)))
    }

    /// a page's metadata read from `bytes`, with no edits
    ///
    /// # Errors
    /// A `ValidationError` if the bytes are not one.
    pub fn parse(bytes: &[u8]) -> Result<Self, JsValue> {
        rmapi::files::PageMetadata::parse(bytes)
            .map(Self::new)
            .map_err(|error| error.to_js())
    }

    /// the page's layers, in the order its strokes list them
    ///
    /// # Errors
    /// Never, in practice: the layers are JSON.
    pub fn layers(&self) -> Result<JsValue, JsValue> {
        to_js(self.inner.layers())
    }

    /// set the layer at `index`, where one past the last adds it at the end
    ///
    /// # Errors
    /// A `TypeError` if `layer` is not a layer.
    #[wasm_bindgen(js_name = setLayer)]
    pub fn set_layer(&mut self, index: usize, layer: JsValue) -> Result<(), JsValue> {
        self.inner.set_layer(index, from_js(layer)?);
        Ok(())
    }

    /// set every layer
    ///
    /// # Errors
    /// A `TypeError` if `layers` are not layers.
    #[wasm_bindgen(js_name = setLayers)]
    pub fn set_layers(&mut self, layers: JsValue) -> Result<(), JsValue> {
        self.inner.set_layers(from_js(layers)?);
        Ok(())
    }

    /// put this file's edits on `newer`, a newer copy, and hold that, returning the fields
    /// both changed
    pub fn merge(&mut self, newer: &Self) -> Array {
        overwritten(&self.inner.merge(&newer.inner))
    }
}

/// a page's highlights
#[wasm_bindgen]
#[derive(Debug)]
pub struct PageHighlights {
    inner: Holding<rmapi::ClientHighlights<Shared>>,
}

recorded!(
    PageHighlights,
    rmapi::files::PageHighlights,
    rmapi::ClientHighlights<Shared>
);
put_file!(PageHighlights, rmapi::files::PageHighlights);
json_file!(PageHighlights);
page_file!(PageHighlights);

#[wasm_bindgen]
impl PageHighlights {
    /// a page's highlights with none
    #[must_use]
    pub fn create() -> Self {
        Self::new(rmapi::files::PageHighlights::default())
    }

    /// a page's highlights read from `bytes`, with no edits
    ///
    /// # Errors
    /// A `ValidationError` if the bytes are not one.
    pub fn parse(bytes: &[u8]) -> Result<Self, JsValue> {
        rmapi::files::PageHighlights::parse(bytes)
            .map(Self::new)
            .map_err(|error| error.to_js())
    }

    /// the passages highlighted, each as one fragment per line
    ///
    /// # Errors
    /// Never, in practice: the highlights are JSON.
    pub fn highlights(&self) -> Result<JsValue, JsValue> {
        to_js(self.inner.highlights())
    }

    /// add a highlight, given as its fragments
    ///
    /// # Errors
    /// A `TypeError` if `highlight` is not fragments.
    #[wasm_bindgen(js_name = addHighlight)]
    pub fn add_highlight(&mut self, highlight: JsValue) -> Result<(), JsValue> {
        self.inner.add_highlight(from_js(highlight)?);
        Ok(())
    }

    /// remove a highlight, given as its fragments
    ///
    /// # Errors
    /// A `TypeError` if `highlight` is not fragments.
    #[wasm_bindgen(js_name = removeHighlight)]
    pub fn remove_highlight(&mut self, highlight: JsValue) -> Result<(), JsValue> {
        let highlight: Vec<rmapi::files::HighlightFragment> = from_js(highlight)?;
        self.inner.remove_highlight(&highlight);
        Ok(())
    }

    /// set every highlight
    ///
    /// # Errors
    /// A `TypeError` if `highlights` are not highlights.
    #[wasm_bindgen(js_name = setHighlights)]
    pub fn set_highlights(&mut self, highlights: JsValue) -> Result<(), JsValue> {
        self.inner.set_highlights(from_js(highlights)?);
        Ok(())
    }

    /// put this file's edits on `newer`, a newer copy, and hold that, returning the fields
    /// both changed
    pub fn merge(&mut self, newer: &Self) -> Array {
        overwritten(&self.inner.merge(&newer.inner))
    }
}

/// `file` of `item` as `{ type, page }` or `{ type: "other", name }`
pub(crate) fn file_name_object(item: rmapi::ItemId, file: &rmapi::files::FileName) -> JsValue {
    use rmapi::files::{FileName, FileRole};
    let object = js_sys::Object::new();
    let set = |key: &str, value: &str| {
        let _ = js_sys::Reflect::set(&object, &key.into(), &value.into());
    };
    let (kind, page) = match file {
        FileName::Role(FileRole::Content) => ("content", None),
        FileName::Role(FileRole::Metadata) => ("metadata", None),
        FileName::Role(FileRole::PageData) => ("pagedata", None),
        FileName::Role(FileRole::Body(rmapi::BodyKind::Pdf)) => ("pdf", None),
        FileName::Role(FileRole::Body(rmapi::BodyKind::Epub)) => ("epub", None),
        FileName::Role(FileRole::Template) => ("template", None),
        FileName::Page(page) => ("page", Some(page)),
        FileName::PageMetadata(page) => ("pageMetadata", Some(page)),
        FileName::Highlights(page) => ("highlights", Some(page)),
        _ => ("other", None),
    };
    set("type", kind);
    if let Some(page) = page {
        set("page", &page.to_string());
    }
    if kind == "other" {
        set("name", &file.display(item).to_string());
    }
    object.into()
}

/// the file of `item` that `{ type, page, name }` names, where `page` is a page's and `name`
/// is the whole name of a file of type `"other"`
pub(crate) fn file_name_of(
    item: rmapi::ItemId,
    kind: &str,
    page: Option<&str>,
    name: Option<&str>,
) -> Result<rmapi::files::FileName, JsValue> {
    use rmapi::files::{FileName, FileRole};
    let page = || {
        page.ok_or_else(|| type_error("a page's file names its page"))
            .and_then(page_id)
    };
    Ok(match kind {
        "content" => FileName::Role(FileRole::Content),
        "metadata" => FileName::Role(FileRole::Metadata),
        "pagedata" => FileName::Role(FileRole::PageData),
        "pdf" => FileName::Role(FileRole::Body(rmapi::BodyKind::Pdf)),
        "epub" => FileName::Role(FileRole::Body(rmapi::BodyKind::Epub)),
        "template" => FileName::Role(FileRole::Template),
        "page" => FileName::Page(page()?),
        "pageMetadata" => FileName::PageMetadata(page()?),
        "highlights" => FileName::Highlights(page()?),
        "other" => FileName::parse(
            item,
            name.ok_or_else(|| type_error("a file of type \"other\" names itself"))?,
        ),
        _ => return Err(type_error(&format!("{kind} names no file"))),
    })
}

/// which of `item`'s files its index lists under `name`, as
/// `{ type, page }` or `{ type: "other", name }`
///
/// # Errors
/// A `TypeError` if `item` is not an item id.
#[wasm_bindgen(js_name = parseFileName)]
pub fn parse_file_name(item: &str, name: &str) -> Result<JsValue, JsValue> {
    let item = crate::convert::item_id(item)?;
    Ok(file_name_object(
        item,
        &rmapi::files::FileName::parse(item, name),
    ))
}

/// the name `item`'s index lists the file of `kind` under, for a page's file that of `page`
///
/// # Errors
/// A `TypeError` for an id that is not one, or a kind that names no file.
#[wasm_bindgen(js_name = fileNameText)]
#[expect(
    clippy::needless_pass_by_value,
    reason = "wasm-bindgen passes an optional string as an owned one"
)]
pub fn file_name_text(item: &str, kind: &str, page: Option<String>) -> Result<String, JsValue> {
    let item = crate::convert::item_id(item)?;
    let file = file_name_of(item, kind, page.as_deref(), None)?;
    Ok(file.display(item).to_string())
}
