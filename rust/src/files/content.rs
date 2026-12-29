//! the `.content` of a document, a folder and a template, and a template's `.template`, as
//! read with the edits made since

use super::field::FieldValue;
#[cfg(feature = "client")]
use super::recorded::file_bytes;
use super::recorded::{Overwritten, Recorded, changes, parse_file, recorded_file};
use super::{
    BackgroundFilter, BookInfo, ContentField, CoverPage, CustomZoom, DocumentFields, FolderFields,
    KeyboardMetadata, LegacyChange, Nullable, Orientation, PageIds, PageList, PageTag,
    SupportedScreen, Tags, TemplateFields, TemplateStubFields, TextAlignment, Transform, Zoom,
    ZoomMode,
};
#[cfg(feature = "client")]
use super::{ContentEditError, DocumentEditError, PageNotFound, PagePosition, edit};
use crate::entities::{BodyKind, DocumentKind, FileHash, PageId};
use crate::error::ValidationError;
use serde::{Deserialize, Serialize};
use serde_json::{Map, Value};

changes! {
    /// one edit of a document's `.content`
    pub(crate) enum DocumentChange of DocumentFields {
        Tags(tags: Option<Tags>) = "tags",
        PageTags(page_tags: Option<Vec<PageTag>>) = "pageTags",
        FileType(file_type: DocumentKind) = "fileType",
        BookInfo(book_info: BookInfo) = "documentMetadata",
        ExtraMetadata(extra_metadata: Map<String, Value>) = "extraMetadata",
        PageCount(page_count: i64) = "pageCount",
        FormatVersion(format_version: Option<i64>) = "formatVersion",
        LastOpenedPage(last_opened_page: Option<i64>) = "lastOpenedPage",
        OriginalPageCount(original_page_count: Option<i64>) = "originalPageCount",
        PageIds(pages: Option<Nullable<Vec<PageId>>>) = "pages",
        RedirectionPageMap(redirection_page_map: Option<Vec<i64>>) = "redirectionPageMap",
        SizeInBytes(size_in_bytes: Option<String>) = "sizeInBytes",
        DummyDocument(dummy_document: Option<bool>) = "dummyDocument",
        Transform(transform: Option<Transform>) = "transform",
        KeyboardMetadata(keyboard_metadata: Option<KeyboardMetadata>) = "keyboardMetadata",
        PageList(page_list: Option<PageList>) = "cPages",
    }
    custom {
        Field(FieldValue) {
            apply(field, file) => field.as_field().apply(file),
            same_field(first, second) => {
                std::mem::discriminant(first) == std::mem::discriminant(second)
            },
            same_in(field, one, other) => field.same_in(one, other),
            key(field) => field.key(),
        }
        /// the page list and page count after a page edit, with the stamps it wrote
        Pages(Box<(Option<PageList>, i64)>) {
            apply(pages, file) => {
                let (page_list, page_count) = &**pages;
                file.page_list.clone_from(page_list);
                file.page_count = *page_count;
            },
            same_field(_first, _second) => true,
            same_in(_pages, one, other) => {
                one.page_list == other.page_list && one.page_count == other.page_count
            },
            key(_pages) => "cPages",
            also => &["pageCount"],
        }
        /// the `pages` list and the keys beside it after edits of it, with the edits
        LegacyPages(Box<LegacyChange>) {
            apply(change, file) => change.write_to(file),
            same_field(_first, _second) => true,
            same_in(_change, one, other) => LegacyChange::same_in(one, other),
            key(_change) => "pages",
            also => &["redirectionPageMap", "pageCount", "originalPageCount"],
        }
    }
}

impl DocumentChange {
    /// whether a merge keeps the edit whenever it was made, since its values carry stamps of
    /// their own that the merge orders by
    #[cfg(feature = "page")]
    fn stamped(&self) -> bool {
        use super::recorded::Change as _;
        matches!(&*self.key(), "tags" | "pageTags" | "cPages")
    }

    /// the same edit with the value `file` holds, for an edit a merge combined
    #[cfg(feature = "page")]
    fn refreshed_from(&self, file: &DocumentFields) -> Self {
        match self {
            Self::Tags(_) => Self::Tags(file.tags.clone()),
            Self::PageTags(_) => Self::PageTags(file.page_tags.clone()),
            Self::PageList(_) => Self::PageList(file.page_list.clone()),
            Self::Pages(_) => Self::Pages(Box::new((file.page_list.clone(), file.page_count))),
            Self::LegacyPages(change) => Self::LegacyPages(Box::new(change.refreshed(file))),
            Self::Extra(key, _) => match key.as_str() {
                "tags" => Self::Tags(file.tags.clone()),
                "pageTags" => Self::PageTags(file.page_tags.clone()),
                "cPages" => Self::PageList(file.page_list.clone()),
                _ => self.clone(),
            },
            _ => self.clone(),
        }
    }
}

changes! {
    /// one edit of a folder's `.content`
    pub(crate) enum FolderChange of FolderFields {
        Tags(tags: Option<Tags>) = "tags",
    }
}

impl FolderChange {
    /// whether a merge keeps the edit whenever it was made, as it does a document's
    #[cfg(feature = "page")]
    fn stamped(&self) -> bool {
        use super::recorded::Change as _;
        self.key() == "tags"
    }

    /// the same edit with the value `file` holds, for an edit a merge combined
    #[cfg(feature = "page")]
    fn refreshed_from(&self, file: &FolderFields) -> Self {
        match self {
            Self::Extra(key, _) if key != "tags" => self.clone(),
            Self::Tags(_) | Self::Extra(..) => Self::Tags(file.tags.clone()),
        }
    }
}

/// one edit of a template's `.content`, which has only keys it does not name: a key set, or
/// removed for `None`
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub(crate) struct TemplateStubChange(String, Option<Value>);

impl TemplateStubChange {
    /// the edit that sets the key `key`, or removes it for `None`
    pub(crate) const fn extra(key: String, value: Option<Value>) -> Self {
        Self(key, value)
    }
}

impl super::recorded::Change<TemplateStubFields> for TemplateStubChange {
    fn apply(&self, file: &mut TemplateStubFields) {
        super::recorded::set_extra(&mut file.extra, &self.0, self.1.as_ref());
    }

    fn same_field(&self, other: &Self) -> bool {
        self.0 == other.0
    }

    fn same_in(&self, one: &TemplateStubFields, other: &TemplateStubFields) -> bool {
        one.extra.get(&self.0) == other.extra.get(&self.0)
    }

    fn key(&self) -> std::borrow::Cow<'_, str> {
        std::borrow::Cow::Borrowed(&self.0)
    }

    fn text_in(&self, file: &TemplateStubFields) -> String {
        file.extra.get(&self.0).map_or_default(Value::to_string)
    }
}

changes! {
    /// one edit of a template's `.template`
    pub(crate) enum TemplateChange of TemplateFields {
        Name(name: String) = "name",
        Author(author: String) = "author",
        IconData(icon_data: String) = "iconData",
        Orientation(orientation: Orientation) = "orientation",
        TemplateVersion(template_version: String) = "templateVersion",
        Categories(categories: Vec<String>) = "categories",
        Labels(labels: Option<Vec<String>>) = "labels",
        SupportedScreens(supported_screens: Option<Vec<SupportedScreen>>) = "supportedScreens",
        Items(items: Vec<Value>) = "items",
        Constants(constants: Option<Vec<Map<String, Value>>>) = "constants",
        FormatVersion(format_version: Option<i64>) = "formatVersion",
    }
}

/// the random bytes a [`DocumentContent`] draws the ids of the pages it adds from
#[derive(Debug)]
#[expect(
    missing_copy_implementations,
    reason = "two copies of one seed would mint the same page ids"
)]
pub struct PageIdSeed(pub(crate) [u8; 16]);

impl PageIdSeed {
    /// a seed of bytes from [`fill_random`](crate::fill_random)
    #[must_use]
    pub fn random() -> Self {
        let mut bytes = [0; 16];
        crate::fill_random(&mut bytes);
        Self(bytes)
    }
}

/// a document's `.content` as read, with the edits made to it since
///
/// It reads, edits and merges as a [`Metadata`](super::Metadata) does, through
/// [`ClientFiles::content`] and [`Client::put_content`], and [`parse`](Self::parse) reads it as
/// the account holds it.
///
/// A page edit places pages as a [`Library`] does. Its new page ids come from the seed the
/// file was made or read with, and a copy draws its own; the put signs the edits as the
/// client's install. A refused call, such as one naming a page the document does not list,
/// leaves the file as it was and returns why.
///
#[cfg_attr(feature = "library", doc = "[`Library`]: crate::library::Library")]
#[cfg_attr(not(feature = "library"), doc = "[`Library`]: crate#features")]
#[cfg_attr(
    feature = "client",
    doc = "[`ClientFiles::content`]: crate::ClientFiles::content"
)]
#[cfg_attr(
    feature = "client",
    doc = "[`Client::put_content`]: crate::Client::put_content"
)]
#[cfg_attr(
    not(feature = "client"),
    doc = "[`ClientFiles::content`]: crate#features"
)]
#[cfg_attr(
    not(feature = "client"),
    doc = "[`Client::put_content`]: crate#features"
)]
#[derive(Clone, Serialize, Deserialize)]
pub struct DocumentContent {
    file: Recorded<DocumentFields, DocumentChange>,
    // a saved seed loaded twice would mint the same ids in both copies
    #[serde(skip, default = "PageIds::fresh")]
    #[cfg_attr(
        not(feature = "client"),
        expect(dead_code, reason = "only the client's page edits mint ids")
    )]
    page_ids: PageIds,
}

recorded_file!(DocumentContent, DocumentFields, DocumentChange);

// leaves out the page ids, which are how edits are made, not what the file holds
impl PartialEq for DocumentContent {
    fn eq(&self, other: &Self) -> bool {
        self.file == other.file
    }
}

impl DocumentContent {
    /// the `.content` of an empty document of this kind, with the device's defaults and an
    /// empty page list, its new page ids drawn from `seed`
    #[must_use]
    pub fn new(file_type: DocumentKind, seed: PageIdSeed) -> Self {
        Self {
            file: Recorded::made(DocumentFields::new(file_type), 0),
            page_ids: PageIds::new(seed),
        }
    }

    /// a document's `.content` read from `bytes`, as of `read_at`, the date of the item's
    /// `.metadata`, with no edits, and its new page ids
    /// drawn from `seed`
    ///
    /// A field the file leaves out or writes as null reads as in [`new`](Self::new), and a
    /// whole number written with a fraction, such as `1.0`, reads as that number. A file
    /// without `fileType` reads as a notebook.
    ///
    /// # Errors
    /// [`ValidationError`] if `bytes` are not a document's `.content`.
    pub fn parse(bytes: &[u8], read_at: u64, seed: PageIdSeed) -> Result<Self, ValidationError> {
        let fields = parse_file(bytes, None)?;
        Ok(Self::from_parsed(fields, bytes, read_at, seed))
    }

    /// as [`parse`](Self::parse), where a file without `fileType` is of kind `listed`
    pub(crate) fn parse_listed(
        bytes: &[u8],
        read_at: u64,
        seed: PageIdSeed,
        listed: DocumentKind,
    ) -> Result<Self, ValidationError> {
        if super::kind_keys(bytes)?.file {
            Self::parse(bytes, read_at, seed)
        } else {
            Self::parse_of_kind(bytes, read_at, seed, listed)
        }
    }

    /// as [`parse`](Self::parse) a file without `fileType`, which is then of kind `kind`
    pub(crate) fn parse_of_kind(
        bytes: &[u8],
        read_at: u64,
        seed: PageIdSeed,
        kind: DocumentKind,
    ) -> Result<Self, ValidationError> {
        let mut fields: DocumentFields = parse_file(bytes, None)?;
        fields.file_type = kind;
        Ok(Self::from_parsed(fields, bytes, read_at, seed))
    }

    /// `fields`, read from `bytes` as of `read_at`
    pub(crate) fn from_parsed(
        fields: DocumentFields,
        bytes: &[u8],
        read_at: u64,
        seed: PageIdSeed,
    ) -> Self {
        Self {
            file: Recorded::new(fields, read_at, Some(FileHash::of(bytes))),
            page_ids: PageIds::new(seed),
        }
    }

    /// `fields`, as written, with no edits
    #[cfg(any(feature = "page", test))]
    pub(crate) fn from_fields(fields: DocumentFields) -> Self {
        Self {
            file: Recorded::made(fields, 0),
            page_ids: PageIds::fresh(),
        }
    }

    /// the fields as they are now, changed without recording an edit, for the crate's own
    /// writes
    #[cfg(any(feature = "page", test))]
    pub(crate) fn fields_mut(&mut self) -> &mut DocumentFields {
        self.file.current_mut()
    }

    /// the hash of the bytes the version as read was read from, or `None` if it was read as
    /// absent
    #[cfg(feature = "client")]
    pub(crate) const fn read_hash(&self) -> Option<FileHash> {
        self.file.read_hash()
    }

    /// the fields with the edits made, the page edits signed as the install `uuid`
    #[cfg(feature = "client")]
    fn signed(&self, uuid: &str) -> DocumentFields {
        let mut fields = self.fields().clone();
        edit::sign_pages(&mut fields, uuid);
        fields
    }

    /// the bytes a put writes, the page edits signed as the install `uuid`
    #[cfg(feature = "client")]
    pub(crate) fn put_bytes(&self, uuid: &str) -> Vec<u8> {
        file_bytes(&self.signed(uuid))
    }

    /// take what a put as the install `uuid` wrote, as of `written_at` as bytes with the hash
    /// `hash`, as the version as read, with no edits
    #[cfg(feature = "client")]
    pub(crate) fn put_done(&mut self, uuid: &str, written_at: u64, hash: FileHash) {
        self.file
            .moved_on_current(written_at, hash, |fields| edit::sign_pages(fields, uuid));
    }

    /// the underlying file type
    #[must_use]
    pub fn file_type(&self) -> DocumentKind {
        self.fields().file_type
    }

    /// the page the thumbnail comes from, or `None` for a number that names no page
    #[must_use]
    pub fn cover(&self) -> Option<CoverPage> {
        match self.fields().cover_page_number {
            -1 => Some(CoverPage::LastVisited),
            page => u32::try_from(page).ok().map(CoverPage::Page),
        }
    }

    /// bibliographic metadata
    #[must_use]
    pub fn book_info(&self) -> &BookInfo {
        &self.fields().book_info
    }

    /// the pens used and their settings
    #[must_use]
    pub fn extra_metadata(&self) -> &Map<String, Value> {
        &self.fields().extra_metadata
    }

    /// the font to render text in, or an empty string for the default
    #[must_use]
    pub fn font_name(&self) -> &str {
        &self.fields().font_name
    }

    /// the line height, or `None` for the device's own or a number that is not one
    #[must_use]
    pub fn line_height(&self) -> Option<u32> {
        u32::try_from(self.fields().line_height).ok()
    }

    /// the layout of the page
    #[must_use]
    pub fn orientation(&self) -> &Orientation {
        &self.fields().orientation
    }

    /// the number of pages
    #[must_use]
    pub fn page_count(&self) -> i64 {
        self.fields().page_count
    }

    /// the alignment of text
    #[must_use]
    pub fn text_alignment(&self) -> &TextAlignment {
        &self.fields().text_alignment
    }

    /// the font size
    #[must_use]
    pub fn text_scale(&self) -> f64 {
        self.fields().text_scale.as_f64()
    }

    /// the margin in pixels, or `None` if the file has none or a number that is not one
    #[must_use]
    pub fn margins(&self) -> Option<u32> {
        u32::try_from(self.fields().margins?).ok()
    }

    /// the document's tags
    #[must_use]
    pub fn tags(&self) -> Option<&Tags> {
        self.fields().tags.as_ref()
    }

    /// per-page tags
    #[must_use]
    pub fn page_tags(&self) -> Option<&[PageTag]> {
        self.fields().page_tags.as_deref()
    }

    /// the format version
    #[must_use]
    pub fn format_version(&self) -> Option<i64> {
        self.fields().format_version
    }

    /// the page the document was last left on, counting from zero
    #[must_use]
    pub fn last_opened_page(&self) -> Option<u32> {
        u32::try_from(self.fields().last_opened_page?).ok()
    }

    /// the number of pages in the file the document was made from
    #[must_use]
    pub fn original_page_count(&self) -> Option<i64> {
        self.fields().original_page_count
    }

    /// the id of every page, which is null or empty for a document the tablet never opened
    #[must_use]
    pub fn pages(&self) -> Option<&Nullable<Vec<PageId>>> {
        self.fields().pages.as_ref()
    }

    /// for each page of [`pages`](Self::pages), the page of the PDF or EPUB it shows, or
    /// `None` for a page added, as `redirectionPageMap` lists them
    pub fn redirection_page_map(
        &self,
    ) -> Option<impl ExactSizeIterator<Item = Option<u32>> + Clone + '_> {
        let map = self.fields().redirection_page_map.as_deref()?;
        Some(map.iter().map(|page| u32::try_from(*page).ok()))
    }

    /// the size in bytes
    #[must_use]
    pub fn size_in_bytes(&self) -> Option<&str> {
        self.fields().size_in_bytes.as_deref()
    }

    /// a flag the device writes on some documents
    #[must_use]
    pub fn dummy_document(&self) -> Option<bool> {
        self.fields().dummy_document
    }

    /// how the document is scaled to the screen, or `None` if the file does not say or says
    /// it in a way this crate does not read, such as a custom zoom missing a value
    #[must_use]
    pub fn zoom(&self) -> Option<Zoom> {
        let fields = self.fields();
        match fields.zoom_mode.as_ref()? {
            ZoomMode::BestFit => Some(Zoom::BestFit),
            ZoomMode::FitToHeight => Some(Zoom::FitToHeight),
            ZoomMode::FitToWidth => Some(Zoom::FitToWidth),
            ZoomMode::CustomFit => Some(Zoom::Custom(CustomZoom {
                scale: fields.custom_zoom_scale?.as_f64(),
                center_x: fields.custom_zoom_center_x?.as_f64(),
                center_y: fields.custom_zoom_center_y?.as_f64(),
                page_width: fields.custom_zoom_page_width?.as_f64(),
                page_height: fields.custom_zoom_page_height?.as_f64(),
                orientation: fields.custom_zoom_orientation.clone()?,
            })),
            ZoomMode::Other(_) => None,
        }
    }

    /// the adaptive contrast filter
    #[must_use]
    pub fn background_filter(&self) -> Option<&BackgroundFilter> {
        self.fields().view_background_filter.as_ref()
    }

    /// the document's transform matrix
    #[must_use]
    pub fn transform(&self) -> Option<&Transform> {
        self.fields().transform.as_ref()
    }

    /// a record of keyboard use
    #[must_use]
    pub fn keyboard_metadata(&self) -> Option<&KeyboardMetadata> {
        self.fields().keyboard_metadata.as_ref()
    }

    /// the page list of current firmware, `cPages`
    #[must_use]
    pub fn page_list(&self) -> Option<&PageList> {
        self.fields().page_list.as_ref()
    }

    /// whether it lists no page ids, in `cPages` or in `pages`
    #[must_use]
    pub fn lists_no_page_ids(&self) -> bool {
        self.page_list().is_none()
            && self
                .pages()
                .and_then(Nullable::value)
                .is_none_or(Vec::is_empty)
    }

    /// whether it is an EPUB the tablet never laid out, which lists no page ids and has
    /// no PDF among `bodies`, so a reader gives it page ids as the reMarkable Mac app does
    #[must_use]
    pub fn needs_page_ids(&self, bodies: &[BodyKind]) -> bool {
        self.file_type() == DocumentKind::Epub
            && !bodies.contains(&BodyKind::Pdf)
            && self.lists_no_page_ids()
    }

    /// the ids of the pages that are not deleted, in the order the tablet shows them
    pub fn page_order(&self) -> impl Iterator<Item = PageId> + '_ {
        self.fields().page_order()
    }

    /// the page of the PDF or EPUB that the page at `index` of the page order shows, the page
    /// `id` if it has one, or `None` for a page of its own
    #[cfg(feature = "library")]
    pub(crate) fn source_page(&self, id: Option<PageId>, index: u32) -> Option<u32> {
        let fields = self.fields();
        let Some(id) = id else {
            return Some(index);
        };
        if let Some(page_list) = &fields.page_list {
            let entry = page_list.pages.iter().find(|entry| entry.id == id)?;
            let redirect = entry.redir.as_ref()?.value.as_i64()?;
            return u32::try_from(redirect).ok();
        }
        match self.redirection_page_map() {
            Some(mut map) => map.nth(usize::try_from(index).ok()?).flatten(),
            None => (fields.file_type != DocumentKind::Notebook).then_some(index),
        }
    }

    /// the template name `cPages` gives the page `id`, if any
    #[cfg(all(feature = "library", feature = "template"))]
    pub(crate) fn page_template(&self, id: PageId) -> Option<&str> {
        let page_list = self.fields().page_list.as_ref()?;
        let entry = page_list.pages.iter().find(|entry| entry.id == id)?;
        entry
            .template
            .as_ref()
            .map(|template| template.value.as_str())
    }

    /// set one field
    pub fn set_field(&mut self, field: &ContentField<'_>) -> &mut Self {
        self.file
            .record(DocumentChange::Field(field.to_owned_field()));
        self
    }

    /// set the underlying file type
    ///
    /// # Warning
    /// The type must match the document's PDF or EPUB, or its lack of one; another leaves
    /// the device reading the document as what it is not.
    pub fn set_file_type(&mut self, file_type: DocumentKind) -> &mut Self {
        self.file.record(DocumentChange::FileType(file_type));
        self
    }

    /// set the bibliographic metadata
    pub fn set_book_info(&mut self, book_info: BookInfo) -> &mut Self {
        self.file.record(DocumentChange::BookInfo(book_info));
        self
    }

    /// set the pens used and their settings
    pub fn set_extra_metadata(&mut self, extra_metadata: Map<String, Value>) -> &mut Self {
        self.file
            .record(DocumentChange::ExtraMetadata(extra_metadata));
        self
    }

    /// set the document's tags, stamps and all
    ///
    /// # Warning
    /// A merge orders tags by their stamps, so a tag stamped earlier than a copy elsewhere
    /// removed it stays removed. Prefer [`add_tag`](Self::add_tag) and
    /// [`remove_tag`](Self::remove_tag), which stamp the edit now.
    pub fn set_tags(&mut self, tags: Option<Tags>) -> &mut Self {
        self.file.record(DocumentChange::Tags(tags));
        self
    }

    /// set the per-page tags, stamps and all
    ///
    /// # Warning
    /// A tag of a page the document does not list is kept but shows nowhere, and stamps
    /// order a merge as for [`set_tags`](Self::set_tags). Prefer [`add_page_tag`] and
    /// [`remove_page_tag`], which check the page.
    #[cfg_attr(
        feature = "client",
        doc = "",
        doc = "[`add_page_tag`]: Self::add_page_tag"
    )]
    #[cfg_attr(
        not(feature = "client"),
        doc = "",
        doc = "[`add_page_tag`]: crate#features"
    )]
    #[cfg_attr(
        feature = "client",
        doc = "",
        doc = "[`remove_page_tag`]: Self::remove_page_tag"
    )]
    #[cfg_attr(
        not(feature = "client"),
        doc = "",
        doc = "[`remove_page_tag`]: crate#features"
    )]
    pub fn set_page_tags(&mut self, page_tags: Option<Vec<PageTag>>) -> &mut Self {
        self.file.record(DocumentChange::PageTags(page_tags));
        self
    }

    /// set the format version
    pub fn set_format_version(&mut self, format_version: Option<i64>) -> &mut Self {
        self.file
            .record(DocumentChange::FormatVersion(format_version));
        self
    }

    /// set the page the document was last left on, counting from zero
    ///
    /// # Warning
    /// A page past the last one listed is kept, and the device opens the document at its
    /// end.
    pub fn set_last_opened_page(&mut self, page: Option<u32>) -> &mut Self {
        self.file
            .record(DocumentChange::LastOpenedPage(page.map(i64::from)));
        self
    }

    /// set `pageCount`, the number of pages, alone
    ///
    /// # Warning
    /// A count that does not count the pages `cPages` or `pages` lists leaves the file at
    /// odds with itself. A page edit such as [`add_page`] keeps the count
    /// matching, and [`set_pages`] sets it with the ids.
    #[cfg_attr(feature = "client", doc = "", doc = "[`add_page`]: Self::add_page")]
    #[cfg_attr(
        not(feature = "client"),
        doc = "",
        doc = "[`add_page`]: crate#features"
    )]
    #[cfg_attr(feature = "client", doc = "", doc = "[`set_pages`]: Self::set_pages")]
    #[cfg_attr(
        not(feature = "client"),
        doc = "",
        doc = "[`set_pages`]: crate#features"
    )]
    pub fn set_raw_page_count(&mut self, count: i64) -> &mut Self {
        self.file.record(DocumentChange::PageCount(count));
        self
    }

    /// set `originalPageCount`, the number of pages of the file the document was made from
    ///
    /// # Warning
    /// A count the PDF or EPUB does not have leaves the file at odds with itself. Prefer
    /// [`set_pages`], which sets it with the ids.
    #[cfg_attr(feature = "client", doc = "", doc = "[`set_pages`]: Self::set_pages")]
    #[cfg_attr(
        not(feature = "client"),
        doc = "",
        doc = "[`set_pages`]: crate#features"
    )]
    pub fn set_original_page_count(&mut self, count: Option<i64>) -> &mut Self {
        self.file.record(DocumentChange::OriginalPageCount(count));
        self
    }

    /// set the `pages` list alone, `null` included
    ///
    /// # Warning
    /// This writes no `redirectionPageMap`, `pageCount` or `originalPageCount`, so it can
    /// leave counts that do not match the ids, a map that points past them, the same id
    /// twice, or ids beside a `cPages` that the device reads instead. Prefer
    /// [`set_pages`], which writes them together and refuses those.
    #[cfg_attr(feature = "client", doc = "", doc = "[`set_pages`]: Self::set_pages")]
    #[cfg_attr(
        not(feature = "client"),
        doc = "",
        doc = "[`set_pages`]: crate#features"
    )]
    pub fn set_raw_pages(&mut self, pages: Option<Nullable<Vec<PageId>>>) -> &mut Self {
        self.file.record(DocumentChange::PageIds(pages));
        self
    }

    /// set `redirectionPageMap` alone: for each page of [`pages`](Self::pages), the page of
    /// the PDF or EPUB it shows, or -1 for a page added
    ///
    /// # Warning
    /// A map of another length than `pages`, or one that points past the file's pages,
    /// leaves the file at odds with itself. Prefer [`set_pages`] and the page
    /// edits, which keep it matching.
    #[cfg_attr(feature = "client", doc = "", doc = "[`set_pages`]: Self::set_pages")]
    #[cfg_attr(
        not(feature = "client"),
        doc = "",
        doc = "[`set_pages`]: crate#features"
    )]
    pub fn set_redirection_page_map(&mut self, map: Option<Vec<i64>>) -> &mut Self {
        self.file.record(DocumentChange::RedirectionPageMap(map));
        self
    }

    /// set the size in bytes
    pub fn set_size_in_bytes(&mut self, size: Option<&str>) -> &mut Self {
        self.file
            .record(DocumentChange::SizeInBytes(size.map(str::to_owned)));
        self
    }

    /// set the flag the device writes on some documents
    pub fn set_dummy_document(&mut self, dummy: Option<bool>) -> &mut Self {
        self.file.record(DocumentChange::DummyDocument(dummy));
        self
    }

    /// set the document's transform matrix
    pub fn set_transform(&mut self, transform: Option<Transform>) -> &mut Self {
        self.file.record(DocumentChange::Transform(transform));
        self
    }

    /// set the record of keyboard use
    pub fn set_keyboard_metadata(&mut self, keyboard: Option<KeyboardMetadata>) -> &mut Self {
        self.file.record(DocumentChange::KeyboardMetadata(keyboard));
        self
    }

    /// set the whole `cPages` page list, its entries and author table as given
    ///
    /// # Warning
    /// The list is written as given, unsigned: stamps that do not order after the ones
    /// another copy holds lose a merge to them, an author table that lacks an author of a
    /// stamp cannot be merged, and a list beside `pages` hides it from the device. A
    /// `pageCount` that no longer counts the pages leaves the file at odds with itself.
    /// Prefer the page edits, such as [`add_page`], which stamp each change.
    #[cfg_attr(feature = "client", doc = "", doc = "[`add_page`]: Self::add_page")]
    #[cfg_attr(
        not(feature = "client"),
        doc = "",
        doc = "[`add_page`]: crate#features"
    )]
    pub fn set_page_list(&mut self, page_list: Option<PageList>) -> &mut Self {
        self.file.record(DocumentChange::PageList(page_list));
        self
    }

    /// set the page ids of a document without `cPages`, as the reMarkable Mac app does on
    /// opening a document the tablet never laid out
    ///
    /// A document uploaded without the tablet opening it, such as an EPUB uploaded through
    /// rmapi, has an empty [`pages`](Self::pages) list and a `.metadata`
    /// [`last_opened_page`](crate::files::Metadata::last_opened_page) of 0. The reMarkable Mac
    /// app, on moving to a page of such a document, writes a new id for each page of its own
    /// layout, sets the counts and the redirection map as this does, and writes the
    /// `.metadata`'s `lastOpenedPage` and `lastOpened`, but no `cPages` and no PDF. The tablet,
    /// opening it later, goes to that saved page, lays the document out again, which can change
    /// the count, keeps these ids in order and appends new ones.
    ///
    /// It sets [`pages`](Self::pages) to `pages`, [`redirection_page_map`](Self::redirection_page_map)
    /// to `0..n`, and [`page_count`](Self::page_count) and
    /// [`original_page_count`](Self::original_page_count) to `n`, the number of ids, so that
    /// each page shows the page of the file at its place. The page edits, such as
    /// [`add_page`](Self::add_page), edit `cPages` when the document has it, and else this
    /// list, when it lists ids; a document with neither refuses them until ids are set.
    ///
    /// # Errors
    /// [`ContentEditError::HasPageList`] if the document has `cPages`, and
    /// [`ContentEditError::DuplicatePage`] if `pages` lists an id twice.
    #[cfg(feature = "client")]
    pub fn set_pages(&mut self, pages: &[PageId]) -> Result<&mut Self, ContentEditError> {
        self.edit_pages(
            |_| edit::LegacyOp::Set(pages.to_vec()),
            |file, _| edit::set_pages(file, pages).map(|()| ((), false)),
        )?;
        Ok(self)
    }

    /// set an EPUB's page ids to `count`, keeping the ids it lists in order, dropping those
    /// past `count`, and adding new ones after, as [`set_pages`](Self::set_pages) sets them
    ///
    /// [`Client::set_page_count`](crate::Client::set_page_count) is the call, which first
    /// checks the document has no PDF.
    #[cfg(feature = "client")]
    pub(crate) fn set_page_count(&mut self, count: u32) -> Result<&mut Self, ContentEditError> {
        let minted: Vec<PageId> =
            std::iter::repeat_with(|| self.page_ids.next(self.file.current()))
                .take(usize::try_from(count).unwrap_or(usize::MAX))
                .collect();
        self.edit_pages(
            |_| edit::LegacyOp::Count {
                count,
                minted: minted.clone(),
            },
            |file, _| edit::set_page_count(file, count, &minted).map(|()| ((), false)),
        )?;
        Ok(self)
    }

    /// add the tag `name`, unless the document has it
    pub fn add_tag(&mut self, name: &str) -> &mut Self {
        let now = crate::now_millis();
        let mut tags = self.fields().tags.clone();
        super::add_tag(&mut tags, name, now);
        self.file.record(DocumentChange::Tags(tags));
        self
    }

    /// remove the tag `name`
    pub fn remove_tag(&mut self, name: &str) -> &mut Self {
        let mut tags = self.fields().tags.clone();
        super::remove_tag(&mut tags, name);
        self.file.record(DocumentChange::Tags(tags));
        self
    }

    /// add the tag `name` to page `page`, unless the page has it
    ///
    /// # Errors
    /// [`PageNotFound`] if the document does not list `page`.
    #[cfg(feature = "client")]
    pub fn add_page_tag(&mut self, page: PageId, name: &str) -> Result<&mut Self, PageNotFound> {
        let now = crate::now_millis();
        self.edit_page_tags(page, |tags| super::add_page_tag(tags, page, name, now))
    }

    /// remove the tag `name` from page `page`
    ///
    /// # Errors
    /// [`PageNotFound`] if the document does not list `page`.
    #[cfg(feature = "client")]
    pub fn remove_page_tag(&mut self, page: PageId, name: &str) -> Result<&mut Self, PageNotFound> {
        self.edit_page_tags(page, |tags| super::remove_page_tag(tags, page, name))
    }

    /// edit the page tags, if the document lists `page`
    #[cfg(feature = "client")]
    fn edit_page_tags(
        &mut self,
        page: PageId,
        edit: impl FnOnce(&mut Option<Vec<PageTag>>),
    ) -> Result<&mut Self, PageNotFound> {
        if self.page_order().any(|listed| listed == page) {
            let mut tags = self.fields().page_tags.clone();
            edit(&mut tags);
            self.file.record(DocumentChange::PageTags(tags));
            Ok(self)
        } else {
            Err(PageNotFound(page))
        }
    }

    /// add a blank page at an end of the document, and return its new id
    ///
    /// It edits `cPages` when the document has it, and else the `pages` list, where the page
    /// added maps to -1 in `redirectionPageMap`; see [`pages`](Self::pages).
    ///
    /// # Errors
    /// [`ContentEditError::NoPageList`] if the document lists no page ids, and another
    /// [`ContentEditError`] if its page list cannot be edited.
    #[cfg(feature = "client")]
    pub fn add_page(&mut self, position: PagePosition) -> Result<PageId, ContentEditError> {
        self.edit_pages(
            |page| edit::LegacyOp::Edit(edit::PagesEdit::Add(page, position.into())),
            |file, page| {
                let stamped = edit::add_document_page(file, edit::UNSIGNED_AUTHOR, page, position)?;
                Ok((page, stamped))
            },
        )
    }

    /// add a blank page right after the page `after`, and return its new id
    ///
    /// A later page with the same `idx` as `after` moves too, so it comes after the new place.
    /// It edits the lists [`add_page`](Self::add_page) does.
    ///
    /// # Errors
    /// [`DocumentEditError::PageNotFound`] if the document does not list `after`, and
    /// [`DocumentEditError::PageList`] if its page list cannot be edited.
    #[cfg(feature = "client")]
    pub fn add_page_after(&mut self, after: PageId) -> Result<PageId, DocumentEditError> {
        let edit = |page| edit::PagesEdit::Add(page, edit::PageSlot::After(after));
        self.edit_pages(
            |page| edit::LegacyOp::Edit(edit(page)),
            |file, page| {
                let stamped = edit::edit_document_pages(file, edit::UNSIGNED_AUTHOR, edit(page))?;
                Ok((page, stamped))
            },
        )
    }

    /// move the page `page` to an end of the document
    ///
    /// It edits `cPages` when the document has it, and else the `pages` list, where the
    /// page's `redirectionPageMap` entry moves with it.
    ///
    /// # Errors
    /// [`DocumentEditError::PageNotFound`] if the document does not list `page`, and
    /// [`DocumentEditError::PageList`] if its page list cannot be edited.
    #[cfg(feature = "client")]
    pub fn move_page(
        &mut self,
        page: PageId,
        position: PagePosition,
    ) -> Result<&mut Self, DocumentEditError> {
        self.page_edit(edit::PagesEdit::Reorder(page, position.into()))
    }

    /// move the page `page` right after the page `after`
    ///
    /// A later page with the same `idx` as `after` moves too, so it comes after the new place.
    ///
    /// # Errors
    /// As for [`move_page`](Self::move_page), and [`DocumentEditError::PageNotFound`] if the
    /// document does not list `after`.
    #[cfg(feature = "client")]
    pub fn move_page_after(
        &mut self,
        page: PageId,
        after: PageId,
    ) -> Result<&mut Self, DocumentEditError> {
        self.page_edit(edit::PagesEdit::Reorder(page, edit::PageSlot::After(after)))
    }

    /// delete the page `page`
    ///
    /// It marks the page deleted in `cPages` when the document has it, and else drops it
    /// and its `redirectionPageMap` entry from the `pages` list.
    ///
    /// # Errors
    /// As for [`move_page`](Self::move_page).
    #[cfg(feature = "client")]
    pub fn delete_page(&mut self, page: PageId) -> Result<&mut Self, DocumentEditError> {
        self.page_edit(edit::PagesEdit::Delete(page))
    }

    /// add `copies`, the first at `at` and each other right after the one before it, with
    /// their sources' fields and tags, as [`edit::copy_document_pages`] adds them
    #[cfg(feature = "client")]
    pub(crate) fn copy_pages(
        &mut self,
        copies: &[edit::PageCopy],
        at: edit::PageSlot,
    ) -> Result<(), DocumentEditError> {
        self.edit_pages(
            |_| edit::LegacyOp::Copy {
                copies: copies.to_vec(),
                at,
            },
            |file, _| {
                edit::copy_document_pages(file, edit::UNSIGNED_AUTHOR, copies, at)
                    .map(|stamped| ((), stamped))
            },
        )?;
        if copies.iter().any(|copy| !copy.tags.is_empty()) {
            let mut tags = self.fields().page_tags.clone();
            edit::copy_page_tags(&mut tags, copies, crate::now_millis());
            self.file.record(DocumentChange::PageTags(tags));
        }
        Ok(())
    }

    #[cfg(feature = "client")]
    fn page_edit(&mut self, pages: edit::PagesEdit) -> Result<&mut Self, DocumentEditError> {
        self.edit_pages(
            |_| edit::LegacyOp::Edit(pages),
            |file, _| {
                edit::edit_document_pages(file, edit::UNSIGNED_AUTHOR, pages)
                    .map(|stamped| ((), stamped))
            },
        )?;
        Ok(self)
    }

    /// make a page edit, giving it a new page id it may use, and record the `cPages` or
    /// `pages` list it leaves, with `op`, the edit as made on `pages`; `edit` also returns
    /// whether it stamped a write in `cPages`
    #[cfg(feature = "client")]
    fn edit_pages<T, E: From<ContentEditError>>(
        &mut self,
        op: impl FnOnce(PageId) -> edit::LegacyOp,
        edit: impl FnOnce(&mut DocumentFields, PageId) -> Result<(T, bool), E>,
    ) -> Result<T, E> {
        let page = self.page_ids.next(self.file.current());
        let file = self.file.edited_mut();
        let legacy_before = file
            .page_list
            .is_none()
            .then(|| super::LegacyPages::of(file));
        let (made, stamped) = edit(file, page)?;
        let legacy_after = legacy_before.as_ref().map(|_| super::LegacyPages::of(file));
        if let Some(legacy_after) =
            legacy_after.filter(|after| Some(after) != legacy_before.as_ref())
        {
            let op = op(page);
            // a set leaves nothing of the edits before it to make again
            let mut ops = match (&op, self.legacy_change()) {
                (edit::LegacyOp::Set(_), _) | (_, None) => Vec::new(),
                (_, Some(earlier)) => earlier.ops.clone(),
            };
            ops.push(op);
            let change = LegacyChange {
                ops,
                after: legacy_after,
            };
            self.file
                .push(DocumentChange::LegacyPages(Box::new(change)));
        } else if stamped {
            // an edit that stamps nothing leaves the page list as it was
            let after = (file.page_list.clone(), file.page_count);
            self.file.push(DocumentChange::Pages(Box::new(after)));
        }
        Ok(made)
    }

    /// the edits of the `pages` list made since the file was read
    #[cfg(feature = "client")]
    fn legacy_change(&self) -> Option<&LegacyChange> {
        self.file
            .edits()
            .iter()
            .find_map(|edit| match &edit.change {
                DocumentChange::LegacyPages(change) => Some(&**change),
                _ => None,
            })
    }

    /// put this file's edits on `newer`, a later version of the same file, and hold that
    ///
    /// It merges as [`Metadata::merge`](crate::files::Metadata::merge) does, with the version
    /// as read the base of [`Content::merge`](super::Content::merge); tags and pages carry
    /// stamps of their own, so their edits are always kept. A failed merge leaves the file as
    /// it was.
    ///
    /// # Errors
    /// [`ContentMergeError::Authors`](super::ContentMergeError::Authors) if the page lists'
    /// author tables cannot be combined, and
    /// [`ContentMergeError::Unreadable`](super::ContentMergeError::Unreadable) if the merge is
    /// not a `.content` this crate reads.
    #[cfg(feature = "page")]
    pub fn merge(&mut self, newer: &Self) -> Result<Overwritten, super::ContentMergeError> {
        let (file, overwritten) = merge_recorded(
            &self.file,
            &newer.file,
            DocumentChange::stamped,
            |fields| super::Content::Document(Self::from_fields(fields)),
            |content| match content {
                super::Content::Document(document) => Some(document.file.into_current()),
                super::Content::Folder(_) | super::Content::Template(_) => None,
            },
        )?;
        #[cfg(feature = "client")]
        let (file, in_page_list) = {
            let mut file = file;
            let kept = self.file.edits().iter().find(|edit| {
                matches!(edit.change, DocumentChange::LegacyPages(_)) && file.edits().contains(edit)
            });
            let in_page_list = match kept.map(|edit| &edit.change) {
                Some(DocumentChange::LegacyPages(change)) => edit::rebase_legacy(
                    Some(self.file.read()),
                    (self.fields(), newer.fields()),
                    file.current_mut(),
                    &change.ops,
                    edit::UNSIGNED_AUTHOR,
                ),
                _ => false,
            };
            (file, in_page_list)
        };
        #[cfg(not(feature = "client"))]
        let in_page_list = false;
        self.file = refreshed(&file, |change, fields| match change {
            // the `pages` edits were made again in the `cPages` the newer copy gained
            DocumentChange::LegacyPages(_) if in_page_list => {
                DocumentChange::Pages(Box::new((fields.page_list.clone(), fields.page_count)))
            }
            _ => change.refreshed_from(fields),
        });
        Ok(Overwritten::new(overwritten))
    }
}

/// `file` with each edit refreshed from the merged value
#[cfg(feature = "page")]
fn refreshed<F: Clone + PartialEq + Serialize, C: super::recorded::Change<F>>(
    file: &Recorded<F, C>,
    refresh: impl Fn(&C, &F) -> C,
) -> Recorded<F, C> {
    let kept = file
        .edits()
        .iter()
        .map(|edit| super::recorded::Timed {
            at: edit.at,
            change: refresh(&edit.change, file.current()),
        })
        .collect();
    Recorded::rebased(
        file.read().clone(),
        file.read_from(),
        file.current().clone(),
        kept,
    )
}

/// `ours`, a file with edits, merged with `newer`, a later version, as the `merge` of each
/// `.content` type does it: the file merged and its edits that still apply, and the fields
/// both changed
#[cfg(feature = "page")]
fn merge_recorded<F: Clone + PartialEq + Serialize, C: super::recorded::Change<F>>(
    ours: &Recorded<F, C>,
    newer: &Recorded<F, C>,
    always: impl Fn(&C) -> bool,
    wrap: impl Fn(F) -> super::Content,
    unwrap: impl Fn(super::Content) -> Option<F>,
) -> Result<(Recorded<F, C>, Vec<String>), super::ContentMergeError> {
    let (kept, mut overwritten) = ours.still_applying(newer, &always);
    let base = wrap(ours.read().clone());
    let mine = wrap(Recorded::applied(ours.read().clone(), &kept));
    let theirs = wrap(newer.current().clone());
    let changed_at = kept.iter().map(|edit| edit.at).max().unwrap_or(0);
    let merged = super::merge::merge_three_of_a_kind(
        Some(&base),
        super::Edited::new(&mine, changed_at),
        super::Edited::new(&theirs, newer.last_changed_at()),
    )?;
    for path in merged.overwritten {
        if !overwritten.contains(&path) {
            overwritten.push(path);
        }
    }
    let mut content = unwrap(merged.content).ok_or_else(super::ContentMergeError::kind_changed)?;
    // the merge weighs whole sides by their latest edits, so an unstamped edit kept by its
    // own field's time is made again to win, unless a later stamped edit set its key
    for (index, edit) in kept.iter().enumerate() {
        let stamped_after = kept
            .iter()
            .skip(index.saturating_add(1))
            .any(|later| always(&later.change) && later.change.overlaps(&edit.change));
        if !always(&edit.change) && !stamped_after {
            edit.change.apply(&mut content);
        }
    }
    let file = Recorded::rebased(
        newer.read().clone(),
        newer.read_from(),
        content,
        newer.with_kept(kept),
    );
    Ok((file, overwritten))
}

/// a folder's `.content` as read, with the edits made to it since
///
/// It reads, edits and merges as a [`DocumentContent`] does, with tags and no other field to
/// set but the keys of [`extra`](Self::extra).
#[derive(Clone, PartialEq, Serialize, Deserialize)]
#[serde(transparent)]
pub struct FolderContent {
    file: Recorded<FolderFields, FolderChange>,
}

recorded_file!(FolderContent, FolderFields, FolderChange);

impl Default for FolderContent {
    fn default() -> Self {
        Self::from_fields(FolderFields::default())
    }
}

impl FolderContent {
    /// a folder's `.content` read from `bytes`, as [`DocumentContent::parse`] reads one
    ///
    /// # Errors
    /// [`ValidationError`] if `bytes` are not a folder's `.content`.
    pub fn parse(bytes: &[u8], read_at: u64) -> Result<Self, ValidationError> {
        let fields = parse_file(bytes, None)?;
        Ok(Self::from_parsed(fields, bytes, read_at))
    }

    /// `fields`, read from `bytes` as of `read_at`
    pub(crate) fn from_parsed(fields: FolderFields, bytes: &[u8], read_at: u64) -> Self {
        Self {
            file: Recorded::new(fields, read_at, Some(FileHash::of(bytes))),
        }
    }

    /// `fields`, as written, with no edits
    pub(crate) fn from_fields(fields: FolderFields) -> Self {
        Self {
            file: Recorded::made(fields, 0),
        }
    }

    /// the `.content` of a folder that has none, as of `read_at`
    #[cfg(feature = "client")]
    pub(crate) fn missing(read_at: u64) -> Self {
        Self {
            file: Recorded::new(FolderFields::default(), read_at, None),
        }
    }

    /// the fields as they are now, changed without recording an edit, for the crate's own
    /// writes
    #[cfg(any(feature = "client", test))]
    pub(crate) fn fields_mut(&mut self) -> &mut FolderFields {
        self.file.current_mut()
    }

    /// the hash of the bytes the version as read was read from, or `None` if the folder had
    /// none
    #[cfg(feature = "client")]
    pub(crate) const fn read_hash(&self) -> Option<FileHash> {
        self.file.read_hash()
    }

    /// the bytes a put writes
    #[cfg(feature = "client")]
    pub(crate) fn put_bytes(&self) -> Vec<u8> {
        self.to_bytes()
    }

    /// take what a put wrote, as of `written_at` as bytes with the hash `hash`, as the
    /// version as read, with no edits
    #[cfg(feature = "client")]
    pub(crate) fn put_done(&mut self, written_at: u64, hash: FileHash) {
        self.file.moved_on_current(written_at, hash, |_| {});
    }

    /// the folder's tags
    #[must_use]
    pub fn tags(&self) -> Option<&Tags> {
        self.fields().tags.as_ref()
    }

    /// add the tag `name`, unless the folder has it
    pub fn add_tag(&mut self, name: &str) -> &mut Self {
        let now = crate::now_millis();
        let mut tags = self.fields().tags.clone();
        super::add_tag(&mut tags, name, now);
        self.file.record(FolderChange::Tags(tags));
        self
    }

    /// remove the tag `name`
    pub fn remove_tag(&mut self, name: &str) -> &mut Self {
        let mut tags = self.fields().tags.clone();
        super::remove_tag(&mut tags, name);
        self.file.record(FolderChange::Tags(tags));
        self
    }

    /// set the folder's tags, stamps and all
    ///
    /// # Warning
    /// As for [`DocumentContent::set_tags`]: prefer [`add_tag`](Self::add_tag) and
    /// [`remove_tag`](Self::remove_tag).
    pub fn set_tags(&mut self, tags: Option<Tags>) -> &mut Self {
        self.file.record(FolderChange::Tags(tags));
        self
    }

    /// put this file's edits on `newer`, a later version of the same file, and hold that, as
    /// [`DocumentContent::merge`] does it
    ///
    /// # Errors
    /// [`ContentMergeError::Unreadable`](super::ContentMergeError::Unreadable) if the merge is
    /// not a `.content` this crate reads.
    #[cfg(feature = "page")]
    pub fn merge(&mut self, newer: &Self) -> Result<Overwritten, super::ContentMergeError> {
        let (file, overwritten) = merge_recorded(
            &self.file,
            &newer.file,
            FolderChange::stamped,
            |fields| super::Content::Folder(Self::from_fields(fields)),
            |content| match content {
                super::Content::Folder(folder) => Some(folder.file.into_current()),
                super::Content::Document(_) | super::Content::Template(_) => None,
            },
        )?;
        self.file = refreshed(&file, FolderChange::refreshed_from);
        Ok(Overwritten::new(overwritten))
    }
}

/// a template's `.content` as read, with the edits made to it since
///
/// The account keeps a template's definition in its `.template`, a [`Template`], and its
/// `.content` holds no fields: every key it has is kept in [`extra`](Self::extra), and an
/// empty file or `null` reads as one with none. It reads, edits and merges as a
/// [`DocumentContent`] does.
#[derive(Clone, PartialEq, Serialize, Deserialize)]
#[serde(transparent)]
pub struct TemplateContent {
    file: Recorded<TemplateStubFields, TemplateStubChange>,
}

recorded_file!(TemplateContent, TemplateStubFields, TemplateStubChange);

impl Default for TemplateContent {
    fn default() -> Self {
        Self::from_fields(TemplateStubFields::default())
    }
}

impl TemplateContent {
    /// a template's `.content` read from `bytes`, as [`DocumentContent::parse`] reads one
    ///
    /// # Errors
    /// [`ValidationError`] if `bytes` are neither empty, `null`, nor a json object.
    pub fn parse(bytes: &[u8], read_at: u64) -> Result<Self, ValidationError> {
        let fields = parse_file(bytes, Some(TemplateStubFields::default))?;
        Ok(Self::from_parsed(fields, bytes, read_at))
    }

    /// `fields`, read from `bytes` as of `read_at`
    pub(crate) fn from_parsed(fields: TemplateStubFields, bytes: &[u8], read_at: u64) -> Self {
        Self {
            file: Recorded::new(fields, read_at, Some(FileHash::of(bytes))),
        }
    }

    /// `fields`, as written, with no edits
    pub(crate) fn from_fields(fields: TemplateStubFields) -> Self {
        Self {
            file: Recorded::made(fields, 0),
        }
    }

    /// the hash of the bytes the version as read was read from
    #[cfg(feature = "client")]
    pub(crate) const fn read_hash(&self) -> Option<FileHash> {
        self.file.read_hash()
    }

    /// the bytes a put writes
    #[cfg(feature = "client")]
    pub(crate) fn put_bytes(&self) -> Vec<u8> {
        self.to_bytes()
    }

    /// take what a put wrote, as of `written_at` as bytes with the hash `hash`, as the
    /// version as read, with no edits
    #[cfg(feature = "client")]
    pub(crate) fn put_done(&mut self, written_at: u64, hash: FileHash) {
        self.file.moved_on_current(written_at, hash, |_| {});
    }

    /// put this file's edits on `newer`, a later version of the same file, and hold that, as
    /// [`DocumentContent::merge`] does it
    ///
    /// # Errors
    /// [`ContentMergeError::Unreadable`](super::ContentMergeError::Unreadable) if the merge is
    /// not a `.content` this crate reads.
    #[cfg(feature = "page")]
    pub fn merge(&mut self, newer: &Self) -> Result<Overwritten, super::ContentMergeError> {
        let (file, overwritten) = merge_recorded(
            &self.file,
            &newer.file,
            |_| false,
            |fields| super::Content::Template(Self::from_fields(fields)),
            |content| match content {
                super::Content::Template(template) => Some(template.file.into_current()),
                super::Content::Document(_) | super::Content::Folder(_) => None,
            },
        )?;
        self.file = file;
        Ok(Overwritten::new(overwritten))
    }
}

/// a template's definition, its `.template`, as read, with the edits made to it since
///
/// It reads, edits and merges as a [`Metadata`](super::Metadata) does, through
/// [`ClientFiles::template`] and [`Client::put_template`].
///
#[cfg_attr(
    feature = "client",
    doc = "[`ClientFiles::template`]: crate::ClientFiles::template"
)]
#[cfg_attr(
    feature = "client",
    doc = "[`Client::put_template`]: crate::Client::put_template"
)]
#[cfg_attr(
    not(feature = "client"),
    doc = "[`ClientFiles::template`]: crate#features"
)]
#[cfg_attr(
    not(feature = "client"),
    doc = "[`Client::put_template`]: crate#features"
)]
#[derive(Clone, PartialEq, Serialize, Deserialize)]
#[serde(transparent)]
pub struct Template {
    file: Recorded<TemplateFields, TemplateChange>,
}

recorded_file!(Template, TemplateFields, TemplateChange);

impl Template {
    /// a template with no author, icon, categories or items, at version `1.0.0`
    #[must_use]
    pub fn new(name: impl Into<String>, orientation: Orientation) -> Self {
        Self {
            file: Recorded::made(TemplateFields::new(name.into(), orientation), 0),
        }
    }

    /// a `.template` read from `bytes`, as [`DocumentContent::parse`] reads a `.content`
    ///
    /// # Errors
    /// [`ValidationError`] if `bytes` are not a template definition.
    pub fn parse(bytes: &[u8], read_at: u64) -> Result<Self, ValidationError> {
        let fields: TemplateFields = parse_file(bytes, None)?;
        Ok(Self {
            file: Recorded::new(fields, read_at, Some(FileHash::of(bytes))),
        })
    }

    /// `fields`, as written, with no edits
    #[cfg(any(test, feature = "library"))]
    pub(crate) fn from_fields(fields: TemplateFields) -> Self {
        Self {
            file: Recorded::made(fields, 0),
        }
    }

    /// make `change` without recording it as an edit
    #[cfg(feature = "library")]
    pub(crate) fn apply_change(&mut self, change: &TemplateChange) {
        super::recorded::Change::apply(change, self.file.current_mut());
    }

    /// these fields as they are now, as changed at `at`, but for the fields `changed` gives a
    /// later time of, for [`still_applying`](Self::still_applying) to weigh edits against
    #[cfg(feature = "library")]
    pub(crate) fn dated(
        self,
        at: u64,
        changed: impl IntoIterator<Item = (u64, TemplateChange)>,
    ) -> Self {
        use super::recorded::{Change as _, Timed};
        let mut edits: Vec<Timed<TemplateChange>> = Vec::new();
        for (time, change) in changed {
            match edits
                .iter_mut()
                .find(|edit| edit.change.same_field(&change))
            {
                Some(edit) => edit.at = edit.at.max(time),
                None => edits.push(Timed {
                    at: time.max(at),
                    change,
                }),
            }
        }
        let current = self.file.into_current();
        Self {
            file: Recorded::rebased(current.clone(), (at, None), current, edits),
        }
    }

    /// the edits that still apply on `newer`, each with when its setter made it but no later
    /// than `now`, and the fields both changed, as [`merge`](Self::merge) weighs them
    #[cfg(feature = "library")]
    pub(crate) fn still_applying(
        &self,
        newer: &Self,
        now: u64,
    ) -> (Vec<(u64, TemplateChange)>, Vec<String>) {
        let capped = self.file.capped_at(now);
        let (kept, overwritten) = capped.still_applying(&newer.file, |_| false);
        let kept = kept
            .into_iter()
            .map(|edit| (edit.at, edit.change))
            .collect();
        (kept, overwritten)
    }

    /// take `put` as what a put wrote at `written_at`, as the version as read, with no edits
    #[cfg(feature = "library")]
    pub(crate) fn put_as(&mut self, put: &Self, written_at: u64) {
        let written = put.fields().clone();
        let hash = FileHash::of(&file_bytes(&written));
        self.file.moved_on(written, written_at, hash);
    }

    /// show the name `name`, which the item's `.metadata` gives, without recording an edit
    #[cfg(feature = "client")]
    pub(crate) fn named_as_read(&mut self, name: &str) {
        if self.name() != name {
            name.clone_into(&mut self.file.current_mut().name);
        }
    }

    /// our copy merged with the account's `theirs`, against `base`, the copy both started
    /// from, field by field, where of a field both changed the side changed later wins; each
    /// side comes with when it last changed, and the fields both changed are listed
    ///
    /// # Errors
    /// A json error if the merge is not a template definition.
    #[cfg(feature = "library")]
    pub(crate) fn merge_three(
        base: Option<&Self>,
        (ours, ours_at): (&Self, u64),
        (theirs, theirs_at): (&Self, u64),
    ) -> serde_json::Result<(Self, Vec<String>)> {
        let object = |template: &Self| match serde_json::to_value(template.fields()) {
            Ok(Value::Object(object)) => object,
            Ok(_) | Err(_) => Map::new(),
        };
        let base = base.map(object);
        let (merged, overwritten) = super::merge::merge_unstamped_three(
            base.as_ref(),
            &object(ours),
            &object(theirs),
            (ours_at, theirs_at),
        );
        let fields = serde_json::from_value(Value::Object(merged))?;
        Ok((Self::from_fields(fields), overwritten))
    }

    /// the fields as they are now, changed without recording an edit
    #[cfg(test)]
    pub(crate) fn fields_mut(&mut self) -> &mut TemplateFields {
        self.file.current_mut()
    }

    /// the hash of the bytes the version as read was read from
    #[cfg(feature = "client")]
    pub(crate) const fn read_hash(&self) -> Option<FileHash> {
        self.file.read_hash()
    }

    /// the bytes a put writes
    #[cfg(feature = "client")]
    pub(crate) fn put_bytes(&self) -> Vec<u8> {
        self.to_bytes()
    }

    /// take what a put wrote, as of `written_at` as bytes with the hash `hash`, as the
    /// version as read, with no edits
    #[cfg(feature = "client")]
    pub(crate) fn put_done(&mut self, written_at: u64, hash: FileHash) {
        self.file.moved_on_current(written_at, hash, |_| {});
    }

    /// whether its name differs from the one it was read with, so a put renames the item
    #[cfg(feature = "client")]
    pub(crate) fn renames(&self) -> bool {
        self.name() != self.file.read().name
    }

    /// the template name
    #[must_use]
    pub fn name(&self) -> &str {
        &self.fields().name
    }

    /// the template's author
    #[must_use]
    pub fn author(&self) -> &str {
        &self.fields().author
    }

    /// a base64-encoded svg icon
    #[must_use]
    pub fn icon_data(&self) -> &str {
        &self.fields().icon_data
    }

    /// the categories of the template, such as "Planning"
    #[must_use]
    pub fn categories(&self) -> &[String] {
        &self.fields().categories
    }

    /// the labels of the template, such as "Project management"
    #[must_use]
    pub fn labels(&self) -> Option<&[String]> {
        self.fields().labels.as_deref()
    }

    /// how the template is laid out
    #[must_use]
    pub fn orientation(&self) -> &Orientation {
        &self.fields().orientation
    }

    /// the template's semantic version
    #[must_use]
    pub fn template_version(&self) -> &str {
        &self.fields().template_version
    }

    /// the screens the template supports
    #[must_use]
    pub fn supported_screens(&self) -> Option<&[SupportedScreen]> {
        self.fields().supported_screens.as_deref()
    }

    /// the template definition, as json
    #[must_use]
    pub fn items(&self) -> &[Value] {
        &self.fields().items
    }

    /// constants the commands in [`items`](Self::items) refer to
    #[must_use]
    pub fn constants(&self) -> Option<&[Map<String, Value>]> {
        self.fields().constants.as_deref()
    }

    /// the configuration format version
    #[must_use]
    pub fn format_version(&self) -> Option<i64> {
        self.fields().format_version
    }

    /// set the template name
    pub fn set_name(&mut self, name: impl Into<String>) -> &mut Self {
        self.file.record(TemplateChange::Name(name.into()));
        self
    }

    /// set the template's author
    pub fn set_author(&mut self, author: impl Into<String>) -> &mut Self {
        self.file.record(TemplateChange::Author(author.into()));
        self
    }

    /// set the base64-encoded svg icon
    pub fn set_icon_data(&mut self, icon_data: impl Into<String>) -> &mut Self {
        self.file.record(TemplateChange::IconData(icon_data.into()));
        self
    }

    /// set how the template is laid out
    pub fn set_orientation(&mut self, orientation: Orientation) -> &mut Self {
        self.file.record(TemplateChange::Orientation(orientation));
        self
    }

    /// set the template's semantic version
    pub fn set_template_version(&mut self, version: impl Into<String>) -> &mut Self {
        self.file
            .record(TemplateChange::TemplateVersion(version.into()));
        self
    }

    /// set the categories
    pub fn set_categories(&mut self, categories: Vec<String>) -> &mut Self {
        self.file.record(TemplateChange::Categories(categories));
        self
    }

    /// set the labels
    pub fn set_labels(&mut self, labels: Option<Vec<String>>) -> &mut Self {
        self.file.record(TemplateChange::Labels(labels));
        self
    }

    /// set the screens the template supports
    pub fn set_supported_screens(&mut self, screens: Option<Vec<SupportedScreen>>) -> &mut Self {
        self.file.record(TemplateChange::SupportedScreens(screens));
        self
    }

    /// set the template definition
    pub fn set_items(&mut self, items: Vec<Value>) -> &mut Self {
        self.file.record(TemplateChange::Items(items));
        self
    }

    /// set the constants the commands of the definition refer to
    pub fn set_constants(&mut self, constants: Option<Vec<Map<String, Value>>>) -> &mut Self {
        self.file.record(TemplateChange::Constants(constants));
        self
    }

    /// set the configuration format version
    pub fn set_format_version(&mut self, format_version: Option<i64>) -> &mut Self {
        self.file
            .record(TemplateChange::FormatVersion(format_version));
        self
    }

    /// put this file's edits on `newer`, a later version of the same file, and hold that, as
    /// [`Metadata::merge`](super::Metadata::merge) does it
    pub fn merge(&mut self, newer: &Self) -> Overwritten {
        self.file.merge_onto(&newer.file, |_| false)
    }
}

#[cfg(test)]
#[cfg(feature = "client")]
mod tests;
