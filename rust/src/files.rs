//! the files of an item
//!
//! A [`Metadata`] is an item's `.metadata`, which holds its name, parent and timestamps.
//! A [`Content`] is an item's `.content`, which holds how it is rendered and its tags, and a
//! [`Template`] is a template's `.template`, which holds its definition.
//! [`PageList`] is a document's list of pages and [`PageData`] the template of each.
//! [`PageMetadata`] and [`PageHighlights`] are the files beside a page.
//!
//! Each reads from the account's bytes with `parse` and writes back with `to_bytes`. Its serde
//! keeps all of it, the version as read and the edits made since, so it can be saved and
//! loaded again as it was.
//!
//! With the `page` feature, a [`page::Page`] is a page's `.rm` file, and [`page`] has its
//! layers, strokes and typed text.
#![cfg_attr(
    not(feature = "page"),
    doc = "",
    doc = "[`page::Page`]: crate#features"
)]
#![cfg_attr(not(feature = "page"), doc = "", doc = "[`page`]: crate#features")]
//!
//! # Examples
//!
//! ```
//! use rmapi::ItemKind;
//! use rmapi::files::{Content, PageIdSeed};
//!
//! let bytes = br#"{"tags":[{"name":"work","timestamp":1}]}"#;
//! let content = Content::parse(bytes, ItemKind::Folder, 0, PageIdSeed::random())?;
//! assert!(content.as_folder().is_some());
//! assert!(content.tags().unwrap().names().eq(["work"]));
//! assert_eq!(content.to_bytes(), bytes);
//! # Ok::<(), rmapi::ValidationError>(())
//! ```

mod codes;
mod content;
#[cfg(feature = "client")]
pub(crate) mod edit;
pub(crate) mod field;
mod lenient;
#[cfg(feature = "page")]
pub(crate) mod merge;
mod metadata;
mod number;
mod order;
#[cfg(feature = "page")]
pub mod page;
mod recorded;
mod role;
mod sidecar;
#[cfg(feature = "template")]
pub mod template;

pub use crate::entities::InstallId;
pub use codes::{Color, UnknownCode};
#[cfg(feature = "library")]
pub(crate) use content::TemplateChange;
pub use content::{DocumentContent, FolderContent, PageIdSeed, Template, TemplateContent};
#[cfg(feature = "client")]
pub use edit::{ContentEditError, CopyRefused, DocumentEditError, PageNotFound, PagePosition};
pub use field::{ContentField, CoverPage, CustomZoom, Zoom};
#[cfg(feature = "page")]
pub(crate) use merge::Edited;
#[cfg(feature = "page")]
pub use merge::{AnyContentMergeError, ContentMergeError};
pub use metadata::Metadata;
#[cfg(any(feature = "client", feature = "testing", test))]
pub(crate) use metadata::MetadataFields;
pub use number::Number;
pub use recorded::{Overwritten, OverwrittenIter};
pub use role::{FileName, FileRole, OtherName};
pub use sidecar::{
    HighlightFragment, HighlightRect, NewlineInName, PageData, PageHighlights, PageLayer,
    PageMetadata, SetTemplateError,
};

use crate::entities::{DocumentKind, PageId};
use serde::de::Error as DeError;
use serde::de::IgnoredAny;
use serde::{Deserialize, Deserializer, Serialize, Serializer};
use serde_json::{Map, Value};

/// write the keys of `extra` that are not `named`, since a key written twice does not read back
pub(crate) fn unnamed_extra<S: Serializer>(
    extra: &Map<String, Value>,
    named: &[&str],
    serializer: S,
) -> Result<S::Ok, S::Error> {
    serializer.collect_map(
        extra
            .iter()
            .filter(|(key, _)| !named.contains(&key.as_str())),
    )
}

/// a `serialize_with` for an `extra` map that leaves out the keys `$named` lists
macro_rules! extra_without {
    ($writer:ident, $named:ident) => {
        fn $writer<S: serde::Serializer>(
            extra: &serde_json::Map<String, serde_json::Value>,
            serializer: S,
        ) -> Result<S::Ok, S::Error> {
            $crate::files::unnamed_extra(extra, $named, serializer)
        }
    };
}
pub(crate) use extra_without;

/// the keys a `.content` names its kind by
const KIND_KEYS: [&str; 2] = ["fileType", "templateVersion"];

/// the keys a [`BookInfo`] names
const BOOK_INFO_KEYS: &[&str] = &["authors", "title", "publicationDate", "publisher"];
extra_without!(book_info_extra, BOOK_INFO_KEYS);

/// the keys a [`PageEntry`] names
const PAGE_ENTRY_KEYS: &[&str] = &[
    "id",
    "idx",
    "redir",
    "template",
    "scrollTime",
    "verticalScroll",
    "deleted",
    "modifed",
];
extra_without!(page_entry_extra, PAGE_ENTRY_KEYS);

/// the keys a [`PageList`] names
const PAGE_LIST_KEYS: &[&str] = &["lastOpened", "original", "pages", "uuids"];
extra_without!(page_list_extra, PAGE_LIST_KEYS);

/// the keys a [`FolderContent`] names, and those that would make it another kind
const FOLDER_KEYS: &[&str] = &["tags", KIND_KEYS[0], KIND_KEYS[1]];
extra_without!(folder_extra, FOLDER_KEYS);

/// the keys a [`DocumentContent`] names, and the one that would make it a template
const DOCUMENT_KEYS: &[&str] = &[
    "fileType",
    "coverPageNumber",
    "documentMetadata",
    "extraMetadata",
    "fontName",
    "lineHeight",
    "orientation",
    "pageCount",
    "textAlignment",
    "textScale",
    "margins",
    "tags",
    "pageTags",
    "formatVersion",
    "lastOpenedPage",
    "originalPageCount",
    "pages",
    "redirectionPageMap",
    "sizeInBytes",
    "dummyDocument",
    "zoomMode",
    "customZoomCenterX",
    "customZoomCenterY",
    "customZoomOrientation",
    "customZoomPageHeight",
    "customZoomPageWidth",
    "customZoomScale",
    "viewBackgroundFilter",
    "transform",
    "keyboardMetadata",
    "cPages",
    KIND_KEYS[1],
];
extra_without!(document_extra, DOCUMENT_KEYS);

/// the keys a [`Tag`] names
const TAG_KEYS: &[&str] = &["name", "timestamp"];
extra_without!(tag_extra, TAG_KEYS);

/// the keys a [`PageTag`] names
const PAGE_TAG_KEYS: &[&str] = &["name", "pageId", "timestamp"];
extra_without!(page_tag_extra, PAGE_TAG_KEYS);

/// the keys a [`KeyboardMetadata`] names
const KEYBOARD_KEYS: &[&str] = &["count", "timestamp"];
extra_without!(keyboard_extra, KEYBOARD_KEYS);

/// the keys a [`Timestamped`] names
const REGISTER_KEYS: &[&str] = &["timestamp", "value"];

/// the keys an [`AuthorEntry`] names
const AUTHOR_KEYS: &[&str] = &["first", "second"];
extra_without!(author_extra, AUTHOR_KEYS);

/// the keys a [`Transform`] names
const TRANSFORM_KEYS: &[&str] = &[
    "m11", "m12", "m13", "m21", "m22", "m23", "m31", "m32", "m33",
];
extra_without!(transform_extra, TRANSFORM_KEYS);

/// the keys a [`Template`] names
const TEMPLATE_KEYS: &[&str] = &[
    "name",
    "author",
    "iconData",
    "categories",
    "labels",
    "orientation",
    "templateVersion",
    "supportedScreens",
    "items",
    "constants",
    "formatVersion",
];
extra_without!(template_extra, TEMPLATE_KEYS);

/// a `.content` value this crate has no name for, as the file has it
#[derive(Debug, Clone, PartialEq, Eq, Hash)]
pub struct UnknownValue(Box<str>);

impl UnknownValue {
    /// the value as the file has it
    #[must_use]
    pub fn as_str(&self) -> &str {
        &self.0
    }
}

impl std::fmt::Display for UnknownValue {
    fn fmt(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        formatter.write_str(&self.0)
    }
}

/// an enum of the text a `.content` field holds, which keeps text it has no name for
macro_rules! wire_values {
    (
        $(#[$meta:meta])*
        $name:ident { $($(#[$variant_meta:meta])* $variant:ident = $text:literal,)* }
    ) => {
        $(#[$meta])*
        #[derive(Debug, Clone, PartialEq, Eq, Hash)]
        #[non_exhaustive]
        pub enum $name {
            $($(#[$variant_meta])* $variant,)*
            /// a value this crate has no name for, which only reading a file gives
            Other(UnknownValue),
        }

        impl $name {
            /// the value as the file spells it
            #[must_use]
            pub fn as_str(&self) -> &str {
                match self {
                    $(Self::$variant => $text,)*
                    Self::Other(other) => other.as_str(),
                }
            }

            /// the value `text` spells
            fn from_text(text: &str) -> Self {
                match text {
                    $($text => Self::$variant,)*
                    other => Self::Other(UnknownValue(other.into())),
                }
            }
        }

        impl Serialize for $name {
            fn serialize<S: Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
                serializer.serialize_str(self.as_str())
            }
        }

        impl<'de> Deserialize<'de> for $name {
            fn deserialize<D: Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
                struct Written;

                impl serde::de::Visitor<'_> for Written {
                    type Value = $name;

                    fn expecting(
                        &self,
                        formatter: &mut std::fmt::Formatter<'_>,
                    ) -> std::fmt::Result {
                        formatter.write_str("text")
                    }

                    fn visit_str<E: DeError>(self, text: &str) -> Result<$name, E> {
                        Ok($name::from_text(text))
                    }
                }

                deserializer.deserialize_str(Written)
            }
        }
    };
}

wire_values! {
    /// the layout of a document or template on the page
    Orientation {
        /// taller than wide
        Portrait = "portrait",
        /// wider than tall
        Landscape = "landscape",
    }
}

wire_values! {
    /// the alignment of text within the margins
    TextAlignment {
        /// the device's default
        Unspecified = "",
        /// flush against both margins
        Justify = "justify",
        /// flush against the left margin
        Left = "left",
    }
}

wire_values! {
    /// how a document is scaled to the screen
    ZoomMode {
        /// fit the whole page on screen
        BestFit = "bestFit",
        /// a view placed by hand, a [`Zoom::Custom`]
        CustomFit = "customFit",
        /// scale so the page height fills the screen
        FitToHeight = "fitToHeight",
        /// scale so the page width fills the screen
        FitToWidth = "fitToWidth",
    }
}

wire_values! {
    /// the adaptive contrast filter applied when rendering
    BackgroundFilter {
        /// no filter
        Off = "off",
        /// high contrast across the whole page
        FullPage = "fullpage",
    }
}

wire_values! {
    /// a device screen a template supports
    SupportedScreen {
        /// reMarkable 2
        Rm2 = "rm2",
        /// reMarkable Paper Pro
        RmPaperPro = "rmPP",
    }
}

/// an item-level tag
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[non_exhaustive]
pub struct Tag {
    /// the tag text
    pub name: String,
    /// when the tag was added, in epoch milliseconds
    pub timestamp: Number,
    /// every other key, where one a field names is not written
    #[serde(flatten, serialize_with = "tag_extra")]
    pub extra: Map<String, Value>,
}

impl Tag {
    /// a tag added at `timestamp`, in epoch milliseconds
    pub fn new(name: impl Into<String>, timestamp: impl Into<Number>) -> Self {
        Self {
            name: name.into(),
            timestamp: timestamp.into(),
            extra: Map::new(),
        }
    }
}

/// a tag on a single page
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[non_exhaustive]
pub struct PageTag {
    /// the tag text
    pub name: String,
    /// the page the tag is on
    #[serde(rename = "pageId")]
    pub page_id: PageId,
    /// when the tag was added, in epoch milliseconds
    pub timestamp: Number,
    /// every other key, where one a field names is not written
    #[serde(flatten, serialize_with = "page_tag_extra")]
    pub extra: Map<String, Value>,
}

impl PageTag {
    /// a tag added to a page at `timestamp`, in epoch milliseconds
    pub fn new(name: impl Into<String>, page_id: PageId, timestamp: impl Into<Number>) -> Self {
        Self {
            name: name.into(),
            page_id,
            timestamp: timestamp.into(),
            extra: Map::new(),
        }
    }
}

/// an item's tags, in either shape the cloud stores
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(untagged)]
#[non_exhaustive]
pub enum Tags {
    /// tags with timestamps, from current firmware
    Structured(Vec<Tag>),
    /// bare tag names, from older firmware
    Legacy(Vec<String>),
}

impl Tags {
    /// the tag names
    pub fn names(&self) -> impl Iterator<Item = &str> {
        let (structured, legacy): (&[Tag], &[String]) = match self {
            Self::Structured(tags) => (tags, &[]),
            Self::Legacy(names) => (&[], names),
        };
        structured
            .iter()
            .map(|tag| tag.name.as_str())
            .chain(legacy.iter().map(String::as_str))
    }
}

impl Default for Tags {
    fn default() -> Self {
        Self::Structured(Vec::new())
    }
}

/// add the tag `name` added at `millis`, unless it is there
// a list of bare names becomes a structured one, its names stamped zero, as a merge writes it
pub(crate) fn add_tag(tags: &mut Option<Tags>, name: &str, millis: u64) {
    let listed = tags.get_or_insert_with(Tags::default);
    if listed.names().any(|listed| listed == name) {
        return;
    }
    if let Tags::Legacy(names) = listed {
        let stamped = names.drain(..).map(|name| Tag::new(name, 0));
        *listed = Tags::Structured(stamped.collect());
    }
    if let Tags::Structured(structured) = listed {
        structured.push(Tag::new(name, millis));
    }
}

/// remove the tag `name`
pub(crate) fn remove_tag(tags: &mut Option<Tags>, name: &str) {
    match tags {
        Some(Tags::Structured(structured)) => structured.retain(|tag| tag.name != name),
        Some(Tags::Legacy(names)) => names.retain(|listed| listed != name),
        None => {}
    }
}

/// add the tag `name` added at `millis` to page `page`, unless the page has it
#[cfg(feature = "client")]
pub(crate) fn add_page_tag(tags: &mut Option<Vec<PageTag>>, page: PageId, name: &str, millis: u64) {
    let listed = tags.get_or_insert_with(Vec::new);
    if !listed
        .iter()
        .any(|tag| tag.page_id == page && tag.name == name)
    {
        listed.push(PageTag::new(name, page, millis));
    }
}

/// remove the tag `name` from page `page`
#[cfg(feature = "client")]
pub(crate) fn remove_page_tag(tags: &mut Option<Vec<PageTag>>, page: PageId, name: &str) {
    if let Some(listed) = tags {
        listed.retain(|tag| tag.page_id != page || tag.name != name);
    }
}

/// a document's title, authors, publisher and publication date
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
#[non_exhaustive]
pub struct BookInfo {
    /// the authors
    #[serde(skip_serializing_if = "Option::is_none")]
    pub authors: Option<Vec<String>>,
    /// the title
    #[serde(skip_serializing_if = "Option::is_none")]
    pub title: Option<String>,
    /// the publication date, as an ISO date or a timestamp
    #[serde(skip_serializing_if = "Option::is_none")]
    pub publication_date: Option<String>,
    /// the publisher
    #[serde(skip_serializing_if = "Option::is_none")]
    pub publisher: Option<String>,
    /// every other key, where one a field names is not written
    #[serde(flatten, serialize_with = "book_info_extra")]
    pub extra: Map<String, Value>,
}

/// a record of keyboard use
// unconfirmed against the tablet
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[non_exhaustive]
pub struct KeyboardMetadata {
    /// the count the device recorded
    #[serde(deserialize_with = "lenient::whole")]
    pub count: i64,
    /// the time the device recorded
    pub timestamp: Number,
    /// every other key, where one a field names is not written
    #[serde(flatten, serialize_with = "keyboard_extra")]
    pub extra: Map<String, Value>,
}

impl KeyboardMetadata {
    /// a record with the given count and timestamp
    #[must_use]
    pub fn new(count: i64, timestamp: Number) -> Self {
        Self {
            count,
            timestamp,
            extra: Map::new(),
        }
    }
}

/// a value a file may hold as null
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
#[serde(untagged)]
pub enum Nullable<T> {
    /// null
    Null,
    /// a value
    Value(T),
}

impl<'de, T: Deserialize<'de>> Deserialize<'de> for Nullable<T> {
    fn deserialize<D: Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
        let value = Option::<T>::deserialize(deserializer)?;
        Ok(value.map_or(Self::Null, Nullable::Value))
    }
}

impl<T> Nullable<T> {
    /// the value, if it is not null
    #[must_use]
    pub const fn value(&self) -> Option<&T> {
        match self {
            Self::Null => None,
            Self::Value(value) => Some(value),
        }
    }
}

/// when a `cPages` value was written, which a file holds as `author:counter`
///
/// Ordered as writes are: by counter, then by author, so of two writes the greater stamp is
/// the one that wins.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub struct CrdtStamp {
    /// the number the document's author table gives the writer
    pub author: u64,
    /// the writer's count of its writes to the document
    pub counter: u64,
}

impl CrdtStamp {
    /// a stamp of `author`'s write number `counter`
    #[must_use]
    pub const fn new(author: u64, counter: u64) -> Self {
        Self { author, counter }
    }

    /// the stamp `text` spells, if it is two numbers with a colon between, and whether it is
    /// spelled as it is written back
    pub(crate) fn from_text(text: &str) -> Option<(Self, bool)> {
        let (author, counter) = text.split_once(':')?;
        let stamp = Self::new(author.parse().ok()?, counter.parse().ok()?);
        let (mut author_text, mut counter_text) = (itoa::Buffer::new(), itoa::Buffer::new());
        let same = author_text.format(stamp.author) == author
            && counter_text.format(stamp.counter) == counter;
        Some((stamp, same))
    }
}

impl PartialOrd for CrdtStamp {
    fn partial_cmp(&self, other: &Self) -> Option<std::cmp::Ordering> {
        Some(self.cmp(other))
    }
}

impl Ord for CrdtStamp {
    fn cmp(&self, other: &Self) -> std::cmp::Ordering {
        // `crate::crdt::register_rank`, which a build without `page` lacks
        (self.counter, self.author).cmp(&(other.counter, other.author))
    }
}

impl std::fmt::Display for CrdtStamp {
    fn fmt(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(formatter, "{}:{}", self.author, self.counter)
    }
}

impl Serialize for CrdtStamp {
    fn serialize<S: Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        serializer.collect_str(self)
    }
}

impl<'de> Deserialize<'de> for CrdtStamp {
    fn deserialize<D: Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
        struct Written;

        impl serde::de::Visitor<'_> for Written {
            type Value = CrdtStamp;

            fn expecting(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
                formatter.write_str("a timestamp of two numbers, as `1:2`")
            }

            fn visit_str<E: DeError>(self, text: &str) -> Result<CrdtStamp, E> {
                CrdtStamp::from_text(text)
                    .and_then(|(stamp, same)| same.then_some(stamp))
                    .ok_or_else(|| E::invalid_value(serde::de::Unexpected::Str(text), &self))
            }
        }

        deserializer.deserialize_str(Written)
    }
}

/// a register's timestamp as read, with its text when that is not how it is written back
struct ReadStamp(CrdtStamp, Option<String>);

impl<'de> Deserialize<'de> for ReadStamp {
    fn deserialize<D: Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
        struct Written;

        impl serde::de::Visitor<'_> for Written {
            type Value = ReadStamp;

            fn expecting(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
                formatter.write_str("a timestamp of two numbers, as `1:2`")
            }

            fn visit_str<E: DeError>(self, text: &str) -> Result<ReadStamp, E> {
                let (stamp, same) = CrdtStamp::from_text(text)
                    .ok_or_else(|| E::invalid_value(serde::de::Unexpected::Str(text), &self))?;
                Ok(ReadStamp(stamp, (!same).then(|| text.to_owned())))
            }
        }

        deserializer.deserialize_str(Written)
    }
}

/// a key of a register
enum RegisterKey {
    /// `timestamp`
    Timestamp,
    /// `value`
    Value,
    /// any other key
    Other(String),
}

impl<'de> Deserialize<'de> for RegisterKey {
    fn deserialize<D: Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
        struct Key;

        impl serde::de::Visitor<'_> for Key {
            type Value = RegisterKey;

            fn expecting(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
                formatter.write_str("a key")
            }

            fn visit_str<E: DeError>(self, key: &str) -> Result<RegisterKey, E> {
                Ok(match key {
                    "timestamp" => RegisterKey::Timestamp,
                    "value" => RegisterKey::Value,
                    other => RegisterKey::Other(other.to_owned()),
                })
            }
        }

        deserializer.deserialize_identifier(Key)
    }
}

/// a `cPages` value with the timestamp of its write
#[derive(Debug, Clone)]
#[expect(
    clippy::partial_pub_fields,
    reason = "the other keys are boxed, which `extra` and `extra_mut` hide"
)]
pub struct Timestamped<T> {
    /// when the value was written
    pub timestamp: CrdtStamp,
    /// the stored value
    pub value: T,
    // boxed, since a write rarely has other keys and a page has six writes
    kept: Option<Box<RegisterKept>>,
}

/// what a [`Timestamped`] keeps beside its fields
#[derive(Debug, Clone, Default)]
struct RegisterKept {
    /// the keys the crate does not name
    extra: Map<String, Value>,
    /// the text the timestamp was read as, when that is not how it is written, such as `1:02`,
    /// written back while it still spells the timestamp
    spelled: Option<Box<str>>,
}

impl<T> Timestamped<T> {
    /// a value written at `timestamp`
    pub const fn new(timestamp: CrdtStamp, value: T) -> Self {
        Self {
            timestamp,
            value,
            kept: None,
        }
    }

    /// every other key, where one a field names is not written
    pub fn extra(&self) -> impl Iterator<Item = (&String, &Value)> {
        self.other_keys().into_iter().flatten()
    }

    /// the map of other keys, if the write has any
    pub(crate) fn other_keys(&self) -> Option<&Map<String, Value>> {
        self.kept.as_deref().map(|kept| &kept.extra)
    }

    /// the text the timestamp was read as, while it still spells the timestamp and is not how
    /// the timestamp is written
    fn spelled(&self) -> Option<&str> {
        let text = self.kept.as_deref()?.spelled.as_deref()?;
        CrdtStamp::from_text(text)
            .is_some_and(|(stamp, _)| stamp == self.timestamp)
            .then_some(text)
    }

    /// every other key, to edit
    pub fn extra_mut(&mut self) -> &mut Map<String, Value> {
        &mut self.kept.get_or_insert_default().extra
    }
}

impl<T: PartialEq> PartialEq for Timestamped<T> {
    fn eq(&self, other: &Self) -> bool {
        self.timestamp == other.timestamp
            && self.value == other.value
            && self.extra().eq(other.extra())
    }
}

impl<T: Eq> Eq for Timestamped<T> {}

impl<T: Serialize> Serialize for Timestamped<T> {
    fn serialize<S: Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        use serde::ser::SerializeMap as _;
        let mut map = serializer.serialize_map(None)?;
        if let Some(text) = self.spelled() {
            map.serialize_entry("timestamp", text)?;
        } else {
            map.serialize_entry("timestamp", &self.timestamp)?;
        }
        map.serialize_entry("value", &self.value)?;
        for (key, value) in self.extra() {
            if !REGISTER_KEYS.contains(&key.as_str()) {
                map.serialize_entry(key, value)?;
            }
        }
        map.end()
    }
}

impl<'de, T: Deserialize<'de>> Deserialize<'de> for Timestamped<T> {
    fn deserialize<D: Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
        struct Register<T>(std::marker::PhantomData<T>);

        impl<'de, T: Deserialize<'de>> serde::de::Visitor<'de> for Register<T> {
            type Value = Timestamped<T>;

            fn expecting(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
                formatter.write_str("a timestamped value")
            }

            fn visit_map<A: serde::de::MapAccess<'de>>(
                self,
                mut map: A,
            ) -> Result<Timestamped<T>, A::Error> {
                let (mut timestamp, mut value, mut spelled) = (None, None, None);
                let mut extra = Map::new();
                while let Some(key) = map.next_key()? {
                    match key {
                        RegisterKey::Timestamp if timestamp.is_some() => {
                            return Err(A::Error::duplicate_field("timestamp"));
                        }
                        RegisterKey::Timestamp => {
                            let ReadStamp(stamp, text) = map.next_value()?;
                            spelled = text.map(String::into_boxed_str);
                            timestamp = Some(stamp);
                        }
                        RegisterKey::Value if value.is_some() => {
                            return Err(A::Error::duplicate_field("value"));
                        }
                        RegisterKey::Value => value = Some(map.next_value()?),
                        RegisterKey::Other(key) => {
                            extra.insert(key, map.next_value()?);
                        }
                    }
                }
                Ok(Timestamped {
                    timestamp: timestamp.ok_or_else(|| A::Error::missing_field("timestamp"))?,
                    value: value.ok_or_else(|| A::Error::missing_field("value"))?,
                    kept: (!extra.is_empty() || spelled.is_some())
                        .then(|| Box::new(RegisterKept { extra, spelled })),
                })
            }
        }

        deserializer.deserialize_map(Register(std::marker::PhantomData))
    }
}

/// one page of a [`PageList`]
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
#[non_exhaustive]
pub struct PageEntry {
    /// the page id
    pub id: PageId,
    /// the key pages are ordered by, such as `"ba"`
    pub idx: Timestamped<String>,
    /// the page of the document's file this page shows, counted from zero
    // unconfirmed against the tablet
    #[serde(skip_serializing_if = "Option::is_none")]
    pub redir: Option<Timestamped<Number>>,
    /// the page's template name
    #[serde(skip_serializing_if = "Option::is_none")]
    pub template: Option<Timestamped<String>>,
    /// when the page was last scrolled, as an ISO timestamp
    // unconfirmed against the tablet
    #[serde(skip_serializing_if = "Option::is_none")]
    pub scroll_time: Option<Timestamped<String>>,
    /// the bottom of the view when the page was last left, the screen's height if never
    /// scrolled; not the page's height, which `page::Page::content_bounds` gives
    #[serde(skip_serializing_if = "Option::is_none")]
    pub vertical_scroll: Option<Timestamped<Number>>,
    /// set on a page the device treats as deleted
    #[serde(skip_serializing_if = "Option::is_none")]
    pub deleted: Option<Timestamped<Number>>,
    /// when the page last changed, as the text of a number of epoch milliseconds
    #[serde(rename = "modifed", skip_serializing_if = "Option::is_none")]
    pub modified: Option<String>,
    /// every other key, where one a field names is not written
    #[serde(flatten, serialize_with = "page_entry_extra")]
    pub extra: Map<String, Value>,
}

impl PageEntry {
    /// a page with an ordering key and no other field set
    #[must_use]
    pub fn new(id: PageId, idx: Timestamped<String>) -> Self {
        Self {
            id,
            idx,
            redir: None,
            template: None,
            scroll_time: None,
            vertical_scroll: None,
            deleted: None,
            modified: None,
            extra: Map::new(),
        }
    }
}

/// the uuid of an author of a document's pages
#[derive(Debug, Clone, PartialEq, Eq, Hash)]
pub enum AuthorUuid {
    /// a lower-case uuid
    Id(InstallId),
    /// any other text, as the file has it
    Other(Box<str>),
}

impl AuthorUuid {
    /// read an author's uuid as a file has it
    #[must_use]
    pub fn parse(text: &str) -> Self {
        InstallId::from_lower_text(text).map_or_else(|| Self::Other(text.into()), AuthorUuid::Id)
    }

    /// whether this is the author `text` names, whatever its case
    #[cfg(feature = "client")]
    pub(crate) fn names(&self, text: &str) -> bool {
        match self {
            Self::Id(id) => InstallId::parse(text).is_ok_and(|other| other == *id),
            Self::Other(own) => own.eq_ignore_ascii_case(text),
        }
    }

    /// the uuid in lower case, as the author tables compare it
    pub(crate) fn lowered(&self) -> String {
        match self {
            Self::Id(id) => id.to_string(),
            Self::Other(text) => text.to_ascii_lowercase(),
        }
    }
}

impl From<InstallId> for AuthorUuid {
    fn from(id: InstallId) -> Self {
        Self::Id(id)
    }
}

impl std::fmt::Display for AuthorUuid {
    fn fmt(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::Id(id) => std::fmt::Display::fmt(id, formatter),
            Self::Other(text) => formatter.write_str(text),
        }
    }
}

impl Serialize for AuthorUuid {
    fn serialize<S: Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        serializer.collect_str(self)
    }
}

impl<'de> Deserialize<'de> for AuthorUuid {
    fn deserialize<D: Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
        struct Written;

        impl serde::de::Visitor<'_> for Written {
            type Value = AuthorUuid;

            fn expecting(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
                formatter.write_str("an author's uuid")
            }

            fn visit_str<E: DeError>(self, text: &str) -> Result<AuthorUuid, E> {
                Ok(AuthorUuid::parse(text))
            }
        }

        deserializer.deserialize_str(Written)
    }
}

/// a row of a [`PageList`]'s author table
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[non_exhaustive]
pub struct AuthorEntry {
    /// the author's uuid
    #[serde(rename = "first")]
    pub uuid: AuthorUuid,
    /// the author's number on the document's pages
    #[serde(rename = "second", deserialize_with = "lenient::whole")]
    pub author: i64,
    /// every other key, where one a field names is not written
    #[serde(flatten, serialize_with = "author_extra")]
    pub extra: Map<String, Value>,
}

impl AuthorEntry {
    /// a row giving `uuid` the author number `author`
    #[must_use]
    pub fn new(uuid: AuthorUuid, author: i64) -> Self {
        Self {
            uuid,
            author,
            extra: Map::new(),
        }
    }
}

/// a document's `cPages`, the page list current firmware writes
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
#[non_exhaustive]
pub struct PageList {
    /// the id of the page last opened
    pub last_opened: Timestamped<String>,
    /// a number the device writes, which is -1 in every file seen
    pub original: Timestamped<Number>,
    /// the pages, in order
    pub pages: Vec<PageEntry>,
    /// the uuid and number of each author
    #[serde(default, rename = "uuids", skip_serializing_if = "Option::is_none")]
    pub authors: Option<Vec<AuthorEntry>>,
    /// every other key, where one a field names is not written
    #[serde(flatten, serialize_with = "page_list_extra")]
    pub extra: Map<String, Value>,
}

impl PageList {
    /// a page list with no author table
    #[must_use]
    pub fn new(
        last_opened: Timestamped<String>,
        original: Timestamped<Number>,
        pages: Vec<PageEntry>,
    ) -> Self {
        Self {
            last_opened,
            original,
            pages,
            authors: None,
            extra: Map::new(),
        }
    }
}

/// a 3x3 transform matrix
// unconfirmed against the tablet
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
#[expect(missing_docs, reason = "each field is one cell of a 3x3 matrix")]
#[non_exhaustive]
pub struct Transform {
    #[serde(skip_serializing_if = "Option::is_none")]
    pub m11: Option<Number>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub m12: Option<Number>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub m13: Option<Number>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub m21: Option<Number>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub m22: Option<Number>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub m23: Option<Number>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub m31: Option<Number>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub m32: Option<Number>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub m33: Option<Number>,
    #[doc = "every other key, where one a field names is not written"]
    #[serde(flatten, serialize_with = "transform_extra")]
    pub extra: Map<String, Value>,
}

/// the fields of a folder's `.content`
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
pub(crate) struct FolderFields {
    /// the folder's tags
    #[serde(skip_serializing_if = "Option::is_none")]
    pub(crate) tags: Option<Tags>,
    /// every other key, where one a field names is not written
    #[serde(flatten, serialize_with = "folder_extra")]
    pub(crate) extra: Map<String, Value>,
}

/// the fields of a document's `.content`, where a field left out or null reads as in
/// [`DocumentFields::missing`]
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", default = "DocumentFields::missing")]
pub(crate) struct DocumentFields {
    /// the underlying file type
    #[serde(deserialize_with = "file_type_or_missing")]
    pub(crate) file_type: DocumentKind,
    /// the page the thumbnail comes from, where -1 is the last visited page
    #[serde(deserialize_with = "cover_page_or_missing")]
    pub(crate) cover_page_number: i64,
    /// bibliographic metadata
    #[serde(rename = "documentMetadata", deserialize_with = "book_info_or_missing")]
    pub(crate) book_info: BookInfo,
    /// the pens used and their settings
    #[serde(deserialize_with = "extra_metadata_or_missing")]
    pub(crate) extra_metadata: Map<String, Value>,
    /// the font to render text in, or an empty string for the default
    #[serde(deserialize_with = "font_name_or_missing")]
    pub(crate) font_name: String,
    /// the line height, or -1 for the default
    #[serde(deserialize_with = "line_height_or_missing")]
    pub(crate) line_height: i64,
    /// the layout of the page
    #[serde(deserialize_with = "orientation_or_missing")]
    pub(crate) orientation: Orientation,
    /// the number of pages
    #[serde(deserialize_with = "page_count_or_missing")]
    pub(crate) page_count: i64,
    /// the alignment of text
    #[serde(deserialize_with = "text_alignment_or_missing")]
    pub(crate) text_alignment: TextAlignment,
    /// the font size
    #[serde(deserialize_with = "text_scale_or_missing")]
    pub(crate) text_scale: Number,
    /// the margin in pixels
    #[serde(
        deserialize_with = "lenient::whole_or_none",
        skip_serializing_if = "Option::is_none"
    )]
    pub(crate) margins: Option<i64>,
    /// the document's tags
    #[serde(skip_serializing_if = "Option::is_none")]
    pub(crate) tags: Option<Tags>,
    /// per-page tags
    #[serde(skip_serializing_if = "Option::is_none")]
    pub(crate) page_tags: Option<Vec<PageTag>>,
    /// the format version
    #[serde(
        deserialize_with = "lenient::whole_or_none",
        skip_serializing_if = "Option::is_none"
    )]
    pub(crate) format_version: Option<i64>,
    /// the page the document was last left on, counting from zero
    #[serde(
        deserialize_with = "lenient::whole_or_none",
        skip_serializing_if = "Option::is_none"
    )]
    pub(crate) last_opened_page: Option<i64>,
    /// the number of pages in the file the document was made from
    // unconfirmed against the tablet
    #[serde(
        deserialize_with = "lenient::whole_or_none",
        skip_serializing_if = "Option::is_none"
    )]
    pub(crate) original_page_count: Option<i64>,
    /// the id of every page, which is null or empty for a document the tablet never opened
    #[serde(
        default,
        deserialize_with = "present",
        skip_serializing_if = "Option::is_none"
    )]
    pub(crate) pages: Option<Nullable<Vec<PageId>>>,
    /// for each page of `pages`, the page of the PDF or EPUB it shows, or -1 for a page added
    #[serde(
        deserialize_with = "lenient::wholes_or_none",
        skip_serializing_if = "Option::is_none"
    )]
    pub(crate) redirection_page_map: Option<Vec<i64>>,
    /// the size in bytes
    #[serde(skip_serializing_if = "Option::is_none")]
    pub(crate) size_in_bytes: Option<String>,
    /// a flag the device writes on some documents
    // unconfirmed against the tablet
    #[serde(skip_serializing_if = "Option::is_none")]
    pub(crate) dummy_document: Option<bool>,
    /// how the document is scaled to the screen
    #[serde(skip_serializing_if = "Option::is_none")]
    pub(crate) zoom_mode: Option<ZoomMode>,
    /// the horizontal offset of a custom-fit view from the page center, in device pixels
    #[serde(skip_serializing_if = "Option::is_none")]
    pub(crate) custom_zoom_center_x: Option<Number>,
    /// how far down the page the center of a custom-fit view sits, in device pixels
    #[serde(skip_serializing_if = "Option::is_none")]
    pub(crate) custom_zoom_center_y: Option<Number>,
    /// the orientation a custom-fit view was set in
    #[serde(skip_serializing_if = "Option::is_none")]
    pub(crate) custom_zoom_orientation: Option<Orientation>,
    /// the rendered page height in device pixels
    #[serde(skip_serializing_if = "Option::is_none")]
    pub(crate) custom_zoom_page_height: Option<Number>,
    /// the rendered page width in device pixels
    #[serde(skip_serializing_if = "Option::is_none")]
    pub(crate) custom_zoom_page_width: Option<Number>,
    /// the scale of a custom-fit view
    #[serde(skip_serializing_if = "Option::is_none")]
    pub(crate) custom_zoom_scale: Option<Number>,
    /// the adaptive contrast filter
    #[serde(skip_serializing_if = "Option::is_none")]
    pub(crate) view_background_filter: Option<BackgroundFilter>,
    /// the document's transform matrix
    #[serde(skip_serializing_if = "Option::is_none")]
    pub(crate) transform: Option<Transform>,
    /// a record of keyboard use
    #[serde(skip_serializing_if = "Option::is_none")]
    pub(crate) keyboard_metadata: Option<KeyboardMetadata>,
    /// the page list of current firmware, `cPages`
    #[serde(rename = "cPages", default, skip_serializing_if = "Option::is_none")]
    pub(crate) page_list: Option<PageList>,
    /// every other key, where one a field names is not written
    #[serde(flatten, serialize_with = "document_extra")]
    pub(crate) extra: Map<String, Value>,
}

lenient::null_as_missing! {
    DocumentFields::missing;
    file_type_or_missing: file_type as DocumentKind => DocumentKind,
    cover_page_or_missing: cover_page_number as lenient::Whole => i64,
    book_info_or_missing: book_info as BookInfo => BookInfo,
    extra_metadata_or_missing: extra_metadata as Map<String, Value> => Map<String, Value>,
    font_name_or_missing: font_name as String => String,
    line_height_or_missing: line_height as lenient::Whole => i64,
    orientation_or_missing: orientation as Orientation => Orientation,
    page_count_or_missing: page_count as lenient::Whole => i64,
    text_alignment_or_missing: text_alignment as TextAlignment => TextAlignment,
    text_scale_or_missing: text_scale as Number => Number,
}

impl DocumentFields {
    /// what a `.content` that leaves a field out reads it as: the device's defaults of
    /// [`new`](Self::new), of a notebook, and no page list
    pub(crate) fn missing() -> Self {
        Self {
            page_list: None,
            ..Self::new(DocumentKind::Notebook)
        }
    }

    /// the `.content` of an empty document of this kind, with the device's defaults and an
    /// empty page list
    pub(crate) fn new(file_type: DocumentKind) -> Self {
        Self {
            file_type,
            cover_page_number: -1,
            book_info: BookInfo::default(),
            extra_metadata: Map::new(),
            font_name: String::new(),
            line_height: -1,
            orientation: Orientation::Portrait,
            page_count: 0,
            text_alignment: TextAlignment::Justify,
            text_scale: Number::from(1.0),
            margins: None,
            tags: None,
            page_tags: None,
            format_version: None,
            last_opened_page: None,
            original_page_count: None,
            pages: None,
            redirection_page_map: None,
            size_in_bytes: None,
            dummy_document: None,
            zoom_mode: None,
            custom_zoom_center_x: None,
            custom_zoom_center_y: None,
            custom_zoom_orientation: None,
            custom_zoom_page_height: None,
            custom_zoom_page_width: None,
            custom_zoom_scale: None,
            view_background_filter: None,
            transform: None,
            keyboard_metadata: None,
            page_list: Some(PageList {
                authors: Some(Vec::new()),
                ..PageList::new(
                    Timestamped::new(CrdtStamp::new(0, 0), String::new()),
                    Timestamped::new(CrdtStamp::new(0, 0), Number::from(-1)),
                    Vec::new(),
                )
            }),
            extra: Map::new(),
        }
    }

    /// the ids of the pages that are not deleted, in the order the tablet shows them
    pub(crate) fn page_order(&self) -> impl Iterator<Item = PageId> + '_ {
        let listed = self.page_list.as_ref().map(PageList::ordered);
        let older: &[PageId] = match (&listed, &self.pages) {
            (None, Some(Nullable::Value(pages))) => pages,
            _ => &[],
        };
        listed
            .into_iter()
            .flatten()
            .map(|page| page.id)
            .chain(older.iter().copied())
    }
}

/// the keys a document without `cPages` keeps its pages in: `pages`, `redirectionPageMap`,
/// `pageCount` and `originalPageCount`, which an edit of them writes together
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub(crate) struct LegacyPages {
    pub(crate) pages: Option<Nullable<Vec<PageId>>>,
    pub(crate) redirection_page_map: Option<Vec<i64>>,
    pub(crate) page_count: i64,
    pub(crate) original_page_count: Option<i64>,
}

impl LegacyPages {
    /// the keys as `document` holds them
    pub(crate) fn of(document: &DocumentFields) -> Self {
        Self {
            pages: document.pages.clone(),
            redirection_page_map: document.redirection_page_map.clone(),
            page_count: document.page_count,
            original_page_count: document.original_page_count,
        }
    }

    /// write the keys into `document`
    pub(crate) fn write_to(&self, document: &mut DocumentFields) {
        document.pages.clone_from(&self.pages);
        document
            .redirection_page_map
            .clone_from(&self.redirection_page_map);
        document.page_count = self.page_count;
        document.original_page_count = self.original_page_count;
    }
}

/// the edits of a document's `pages` list a `.content` records, and the keys they left
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub(crate) struct LegacyChange {
    #[cfg(feature = "client")]
    pub(crate) ops: Vec<edit::LegacyOp>,
    pub(crate) after: LegacyPages,
}

impl LegacyChange {
    /// write the keys the edits left into `file`
    pub(crate) fn write_to(&self, file: &mut DocumentFields) {
        self.after.write_to(file);
    }

    /// whether `one` and `other` hold the same `pages` list and keys beside it
    pub(crate) fn same_in(one: &DocumentFields, other: &DocumentFields) -> bool {
        LegacyPages::of(one) == LegacyPages::of(other)
    }

    /// the same edits, leaving the keys `file` holds
    #[cfg(feature = "page")]
    #[cfg_attr(
        not(feature = "client"),
        expect(
            clippy::unused_self,
            reason = "the edits are kept only with the client"
        )
    )]
    pub(crate) fn refreshed(&self, file: &DocumentFields) -> Self {
        Self {
            #[cfg(feature = "client")]
            ops: self.ops.clone(),
            after: LegacyPages::of(file),
        }
    }
}

/// the fields of a template definition, as a `.template` file holds it, where a field left
/// out or null reads as in [`TemplateFields::missing`]
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", default = "TemplateFields::missing")]
pub(crate) struct TemplateFields {
    /// the template name
    #[serde(deserialize_with = "name_or_missing")]
    pub(crate) name: String,
    /// the template's author
    #[serde(deserialize_with = "author_or_missing")]
    pub(crate) author: String,
    /// a base64-encoded svg icon
    #[serde(deserialize_with = "icon_or_missing")]
    pub(crate) icon_data: String,
    /// the categories of the template, such as "Planning"
    #[serde(deserialize_with = "categories_or_missing")]
    pub(crate) categories: Vec<String>,
    /// the labels of the template, such as "Project management"
    #[serde(skip_serializing_if = "Option::is_none")]
    pub(crate) labels: Option<Vec<String>>,
    /// how the template is laid out
    #[serde(deserialize_with = "template_orientation_or_missing")]
    pub(crate) orientation: Orientation,
    /// the template's semantic version
    #[serde(deserialize_with = "version_or_missing")]
    pub(crate) template_version: String,
    /// the screens the template supports
    #[serde(skip_serializing_if = "Option::is_none")]
    pub(crate) supported_screens: Option<Vec<SupportedScreen>>,
    /// the template definition, as json
    #[serde(deserialize_with = "items_or_missing")]
    pub(crate) items: Vec<Value>,
    /// constants the commands in `items` refer to
    #[serde(skip_serializing_if = "Option::is_none")]
    pub(crate) constants: Option<Vec<Map<String, Value>>>,
    /// the configuration format version
    #[serde(
        deserialize_with = "lenient::whole_or_none",
        skip_serializing_if = "Option::is_none"
    )]
    pub(crate) format_version: Option<i64>,
    /// every other key, where one a field names is not written
    #[serde(flatten, serialize_with = "template_extra")]
    pub(crate) extra: Map<String, Value>,
}

/// the ids a [`DocumentContent`] gives the pages it adds: draws of a hash of a random seed
/// and a count
#[derive(Debug)]
pub(crate) struct PageIds {
    seed: PageIdSeed,
    drawn: std::sync::atomic::AtomicU64,
}

impl PageIds {
    /// ids drawn from the random bytes `seed`
    pub(crate) const fn new(seed: PageIdSeed) -> Self {
        Self {
            seed,
            drawn: std::sync::atomic::AtomicU64::new(0),
        }
    }

    /// ids drawn from new random bytes
    pub(crate) fn fresh() -> Self {
        Self::new(PageIdSeed::random())
    }

    /// the next 16 bytes drawn: the start of the SHA-256 of the seed and the count of draws
    fn draw(&self) -> [u8; 16] {
        use sha2::Digest as _;
        let count = self
            .drawn
            .fetch_add(1, std::sync::atomic::Ordering::Relaxed);
        let mut hasher = sha2::Sha256::new();
        hasher.update(self.seed.0);
        hasher.update(count.to_le_bytes());
        let digest = hasher.finalize();
        let mut bytes = [0; 16];
        for (byte, drawn) in bytes.iter_mut().zip(digest) {
            *byte = drawn;
        }
        bytes
    }

    /// a new id that `content` does not list
    #[cfg(feature = "client")]
    pub(crate) fn next(&self, content: &DocumentFields) -> PageId {
        loop {
            let page = PageId::from_random_bytes(self.draw());
            if !edit::lists_page(content, page) {
                return page;
            }
        }
    }
}

// a copy draws apart from the original, which two copies of one seed would not
impl Clone for PageIds {
    fn clone(&self) -> Self {
        Self::new(PageIdSeed(self.draw()))
    }
}

/// the fields of a template's `.content`, which holds no definition: every key is kept
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
#[serde(from = "Option<Map<String, Value>>")]
pub(crate) struct TemplateStubFields {
    /// every key
    #[serde(flatten)]
    pub(crate) extra: Map<String, Value>,
}

impl From<Option<Map<String, Value>>> for TemplateStubFields {
    fn from(extra: Option<Map<String, Value>>) -> Self {
        Self {
            extra: extra.unwrap_or_default(),
        }
    }
}

lenient::null_as_missing! {
    TemplateFields::missing;
    name_or_missing: name as String => String,
    author_or_missing: author as String => String,
    icon_or_missing: icon_data as String => String,
    categories_or_missing: categories as Vec<String> => Vec<String>,
    template_orientation_or_missing: orientation as Orientation => Orientation,
    version_or_missing: template_version as String => String,
    items_or_missing: items as Vec<Value> => Vec<Value>,
}

impl TemplateFields {
    /// what a `.template` that leaves a field out reads it as: [`new`](Self::new) with no
    /// name, in portrait
    pub(crate) fn missing() -> Self {
        Self::new(String::new(), Orientation::Portrait)
    }

    /// a template with no author, icon, categories or items, at version `1.0.0`
    pub(crate) fn new(name: String, orientation: Orientation) -> Self {
        Self {
            name,
            author: String::new(),
            icon_data: String::new(),
            categories: Vec::new(),
            labels: None,
            orientation,
            template_version: "1.0.0".to_owned(),
            supported_screens: None,
            items: Vec::new(),
            constants: None,
            format_version: None,
            extra: Map::new(),
        }
    }
}

/// the `.content` of any item
///
/// The kind of the item decides its kind, as its `.metadata` names it.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[expect(
    clippy::large_enum_variant,
    reason = "a document payload is wide, and boxing it would put a deref in front of \
              every field access to save a few hundred bytes on a value read once per item"
)]
#[non_exhaustive]
pub enum Content {
    /// a folder
    Folder(FolderContent),
    /// a document
    Document(DocumentContent),
    /// a template, whose definition its `.template` holds
    Template(TemplateContent),
}

impl Content {
    /// the `.content` of an item of `kind` read from `bytes`, as
    /// [`DocumentContent::parse`] reads one
    ///
    /// # Errors
    /// [`ValidationError`](crate::ValidationError) if `bytes` are not a `.content` of `kind`.
    pub fn parse(
        bytes: &[u8],
        kind: crate::entities::ItemKind,
        read_at: u64,
        seed: PageIdSeed,
    ) -> Result<Self, crate::error::ValidationError> {
        match kind {
            crate::entities::ItemKind::Folder => {
                FolderContent::parse(bytes, read_at).map(Self::Folder)
            }
            crate::entities::ItemKind::Document => {
                DocumentContent::parse(bytes, read_at, seed).map(Self::Document)
            }
            crate::entities::ItemKind::Template => {
                TemplateContent::parse(bytes, read_at).map(Self::Template)
            }
        }
    }

    /// as [`parse`](Self::parse), where a document's file without `fileType` is of kind
    /// `listed`
    pub(crate) fn parse_listed(
        bytes: &[u8],
        kind: crate::entities::ItemKind,
        listed: DocumentKind,
        read_at: u64,
        seed: PageIdSeed,
    ) -> Result<Self, crate::error::ValidationError> {
        match kind {
            crate::entities::ItemKind::Document => {
                DocumentContent::parse_listed(bytes, read_at, seed, listed).map(Self::Document)
            }
            crate::entities::ItemKind::Folder | crate::entities::ItemKind::Template => {
                Self::parse(bytes, kind, read_at, seed)
            }
        }
    }

    /// the file with its edits made, as the account holds it
    #[must_use]
    pub fn to_bytes(&self) -> Vec<u8> {
        match self {
            Self::Folder(content) => content.to_bytes(),
            Self::Document(content) => content.to_bytes(),
            Self::Template(content) => content.to_bytes(),
        }
    }

    /// the document payload, if this is a document
    #[must_use]
    pub const fn as_document(&self) -> Option<&DocumentContent> {
        match self {
            Self::Document(content) => Some(content),
            _ => None,
        }
    }

    /// the folder payload, if this is a folder
    #[must_use]
    pub const fn as_folder(&self) -> Option<&FolderContent> {
        match self {
            Self::Folder(content) => Some(content),
            _ => None,
        }
    }

    /// the template payload, if this is a template
    #[must_use]
    pub const fn as_template(&self) -> Option<&TemplateContent> {
        match self {
            Self::Template(content) => Some(content),
            _ => None,
        }
    }

    /// the tags of a document or folder
    #[must_use]
    pub fn tags(&self) -> Option<&Tags> {
        match self {
            Self::Folder(content) => content.tags(),
            Self::Document(content) => content.tags(),
            Self::Template(_) => None,
        }
    }

    /// whether an edit changes the file from the version as read
    #[must_use]
    pub fn has_edits(&self) -> bool {
        match self {
            Self::Folder(content) => content.has_edits(),
            Self::Document(content) => content.has_edits(),
            Self::Template(content) => content.has_edits(),
        }
    }

    /// put this file's edits on `newer`, a later version of the same file, and hold that, as
    /// [`DocumentContent::merge`] does it
    ///
    /// # Errors
    /// [`AnyContentMergeError::Kinds`] if the two are different kinds of item, and the error
    /// of the kind's own merge; the file is left as it was.
    #[cfg(feature = "page")]
    pub fn merge(&mut self, newer: &Self) -> Result<Overwritten, AnyContentMergeError> {
        match (self, newer) {
            (Self::Folder(ours), Self::Folder(theirs)) => Ok(ours.merge(theirs)?),
            (Self::Document(ours), Self::Document(theirs)) => Ok(ours.merge(theirs)?),
            (Self::Template(ours), Self::Template(theirs)) => Ok(ours.merge(theirs)?),
            _ => Err(AnyContentMergeError::Kinds),
        }
    }

    /// the file with its edits made, as a json object
    #[cfg(any(feature = "page", feature = "library"))]
    pub(crate) fn to_object(&self) -> Map<String, Value> {
        let value = match self {
            Self::Folder(content) => serde_json::to_value(content.fields()),
            Self::Document(content) => serde_json::to_value(content.fields()),
            Self::Template(content) => serde_json::to_value(content.fields()),
        };
        match value {
            Ok(Value::Object(object)) => object,
            Ok(_) | Err(_) => Map::new(),
        }
    }

    /// `object` read as a `.content` of this one's kind, with no edits, or `None` if it names
    /// another kind
    ///
    /// # Errors
    /// A json error if `object` is not a `.content` of this one's kind.
    #[cfg(feature = "page")]
    pub(crate) fn of_same_kind(
        &self,
        object: Map<String, Value>,
    ) -> serde_json::Result<Option<Self>> {
        let names_another_kind = match self {
            Self::Folder(_) => KIND_KEYS.iter().any(|key| object.contains_key(*key)),
            Self::Document(_) => object.contains_key(KIND_KEYS[1]),
            Self::Template(_) => false,
        };
        if names_another_kind {
            return Ok(None);
        }
        let value = Value::Object(object);
        Ok(Some(match self {
            Self::Folder(_) => {
                Self::Folder(FolderContent::from_fields(serde_json::from_value(value)?))
            }
            Self::Document(_) => {
                Self::Document(DocumentContent::from_fields(serde_json::from_value(value)?))
            }
            Self::Template(_) => {
                Self::Template(TemplateContent::from_fields(serde_json::from_value(value)?))
            }
        }))
    }

    /// a `.content` read from `bytes` by the keys it has, with no edits: a file with
    /// `templateVersion` is a template's, one with `fileType` a document's, and any other a
    /// folder's
    ///
    /// The library stores its files so, each with its kind's key, and reads them back without
    /// the item's kind at hand.
    #[cfg(any(feature = "library", test))]
    pub(crate) fn from_file(bytes: &[u8]) -> Result<Self, crate::error::ValidationError> {
        Self::from_listed(bytes, None)
    }

    /// as [`from_file`](Self::from_file), where a file with neither key is a document of
    /// kind `document` when that is given, as for an item whose `.metadata` names a document
    #[cfg(any(feature = "library", test))]
    pub(crate) fn from_listed(
        bytes: &[u8],
        document: Option<DocumentKind>,
    ) -> Result<Self, crate::error::ValidationError> {
        let probe = kind_keys(bytes)?;
        if probe.template {
            TemplateContent::parse(bytes, 0).map(Self::Template)
        } else if probe.file {
            DocumentContent::parse(bytes, 0, PageIdSeed::random()).map(Self::Document)
        } else if let Some(kind) = document {
            DocumentContent::parse_of_kind(bytes, 0, PageIdSeed::random(), kind).map(Self::Document)
        } else {
            FolderContent::parse(bytes, 0).map(Self::Folder)
        }
    }
}

#[cfg(test)]
#[cfg(feature = "page")]
impl Content {
    /// `value` read as a `.content` by the keys it has, with no edits
    pub(crate) fn from_json(value: &Value) -> Self {
        Self::from_file(value.to_string().as_bytes()).unwrap()
    }

    /// the json the file is written as, with its edits made
    pub(crate) fn to_json(&self) -> Value {
        serde_json::from_slice(&self.to_bytes()).unwrap()
    }
}

/// write `content` as its file, with its edits made, as the library's saved state holds it
#[cfg(feature = "library")]
pub(crate) fn serialize_content_file<S: Serializer>(
    content: &Content,
    serializer: S,
) -> Result<S::Ok, S::Error> {
    match content {
        Content::Folder(folder) => folder.fields().serialize(serializer),
        Content::Document(document) => document.fields().serialize(serializer),
        Content::Template(template) => template.fields().serialize(serializer),
    }
}

/// read a `.content` file from the library's saved state, as [`Content::from_file`] does
#[cfg(feature = "library")]
pub(crate) fn deserialize_content_file<'de, D: Deserializer<'de>>(
    deserializer: D,
) -> Result<Content, D::Error> {
    let raw = Box::<serde_json::value::RawValue>::deserialize(deserializer)?;
    Content::from_file(raw.get().as_bytes()).map_err(D::Error::custom)
}

/// which of the keys that name a `.content`'s kind `bytes` have
fn kind_keys(bytes: &[u8]) -> Result<Probe, crate::error::ValidationError> {
    recorded::parse_file(bytes, None)
}

/// the keys that say which kind a `.content` is
#[derive(Deserialize)]
struct Probe {
    #[cfg(any(feature = "library", test))]
    #[serde(default, rename = "templateVersion", deserialize_with = "seen")]
    template: bool,
    #[serde(default, rename = "fileType", deserialize_with = "seen")]
    file: bool,
}

/// read past a value and say that its key was there with a value other than null
fn seen<'de, D: Deserializer<'de>>(deserializer: D) -> Result<bool, D::Error> {
    Option::<IgnoredAny>::deserialize(deserializer).map(|value| value.is_some())
}

/// read a field with null as `Some` and absent as `None`
fn present<'de, D: Deserializer<'de>, T: Deserialize<'de>>(
    deserializer: D,
) -> Result<Option<T>, D::Error> {
    T::deserialize(deserializer).map(Some)
}

#[cfg(test)]
mod tests {
    use super::{
        BackgroundFilter, BookInfo, Content, DocumentContent, DocumentFields, FolderContent,
        FolderFields, Nullable, Orientation, PageIdSeed, PageList, SupportedScreen, Tags, Template,
        TemplateContent, TemplateFields, TextAlignment, ZoomMode,
    };
    use crate::entities::PageId;
    use crate::entities::{DocumentKind, ItemKind};
    use proptest::prelude::*;
    use serde_json::{Map, Value, json};

    /// `text` read as a `.content` by the keys it has, as the library reads one
    fn read(text: &str) -> Content {
        Content::from_file(text.as_bytes()).unwrap()
    }

    /// the text a `.content` is written as
    fn write(content: &Content) -> String {
        String::from_utf8(content.to_bytes()).unwrap()
    }

    /// the json a `.content` is written as
    fn written(content: &Content) -> Value {
        serde_json::from_slice(&content.to_bytes()).unwrap()
    }

    fn document() -> DocumentFields {
        DocumentFields {
            file_type: DocumentKind::Epub,
            cover_page_number: -1,
            book_info: BookInfo::default(),
            extra_metadata: Map::new(),
            font_name: String::new(),
            line_height: -1,
            orientation: Orientation::Portrait,
            page_count: 1,
            text_alignment: TextAlignment::Justify,
            text_scale: 1.0.into(),
            margins: Some(125),
            tags: None,
            page_tags: None,
            format_version: Some(1),
            last_opened_page: None,
            original_page_count: Some(1),
            pages: None,
            redirection_page_map: None,
            size_in_bytes: None,
            dummy_document: None,
            zoom_mode: Some(ZoomMode::BestFit),
            custom_zoom_center_x: None,
            custom_zoom_center_y: None,
            custom_zoom_orientation: None,
            custom_zoom_page_height: None,
            custom_zoom_page_width: None,
            custom_zoom_scale: None,
            view_background_filter: None,
            transform: None,
            keyboard_metadata: None,
            page_list: None,
            extra: Map::new(),
        }
    }

    #[test]
    fn a_folder_content_is_nearly_empty() {
        let content = read("{}");
        std::assert_matches!(content, Content::Folder(_));
        assert_eq!(write(&content), "{}");
    }

    #[test]
    fn numbers_survive_being_written_back() {
        let text = r#"{"tags":[{"name":"kept","timestamp":1.0222222222222222222222222}]}"#;
        let content = read(text);
        let written = write(&content);
        let again = read(&written);
        assert_eq!(again, content, "{written}");
    }

    #[test]
    fn file_type_marks_a_document() {
        let raw = json!({
            "coverPageNumber": -1,
            "documentMetadata": {},
            "extraMetadata": {},
            "fileType": "pdf",
            "fontName": "",
            "lineHeight": -1,
            "orientation": "portrait",
            "pageCount": 4,
            "textAlignment": "justify",
            "textScale": 1.0
        });
        let content = read(&raw.to_string());
        let document = content.as_document().unwrap();
        assert_eq!(document.file_type(), DocumentKind::Pdf);
        assert_eq!(document.page_count(), 4);
    }

    #[test]
    fn a_template_definition_is_read_from_a_template_file() {
        let raw = json!({
            "name": "grid",
            "author": "reMarkable",
            "iconData": "",
            "categories": ["Planning"],
            "labels": [],
            "orientation": "portrait",
            "templateVersion": "1.0.0",
            "supportedScreens": ["rm2", "rmPP"],
            "items": []
        });
        let template = Template::parse(raw.to_string().as_bytes(), 0).unwrap();
        assert_eq!(template.name(), "grid");
        let content = Content::parse(
            raw.to_string().as_bytes(),
            ItemKind::Template,
            0,
            PageIdSeed::random(),
        );
        assert_eq!(
            content.unwrap().as_template().unwrap().extra()["name"],
            "grid",
            "a template's `.content` keeps every key it has"
        );
    }

    #[test]
    fn a_template_without_labels_or_screens_round_trips() {
        // a constant that is an expression, as in some real `.template` files
        let raw = json!({
            "name": "lines",
            "author": "reMarkable",
            "iconData": "",
            "categories": ["Lines"],
            "orientation": "portrait",
            "templateVersion": "1.0.0",
            "formatVersion": 1,
            "constants": [{"offsetX": 10}, {"width": "templateWidth - (offsetX * 2)"}],
            "items": [],
            "id": "lines-small"
        });
        let template = Template::parse(raw.to_string().as_bytes(), 0).unwrap();
        assert_eq!(template.labels(), None);
        assert_eq!(template.supported_screens(), None);
        assert_eq!(template.extra()["id"], "lines-small");
        assert_eq!(
            serde_json::from_slice::<Value>(&template.to_bytes()).unwrap(),
            raw
        );
    }

    #[test]
    fn a_template_s_content_stub_may_be_empty_null_or_an_object() {
        for stub in [&b""[..], b"null", b"  \n", b"{}"] {
            let content = TemplateContent::parse(stub, 0).unwrap();
            assert!(content.extra().is_empty(), "{stub:?}");
        }
        let kept = TemplateContent::parse(br#"{"x":1}"#, 0).unwrap();
        assert_eq!(kept.to_bytes(), br#"{"x":1}"#);
        assert!(TemplateContent::parse(b"7", 0).is_err());
    }

    #[test]
    fn reads_both_tag_shapes() {
        let legacy = FolderContent::parse(br#"{"tags": ["one", "two"]}"#, 0).unwrap();
        std::assert_matches!(legacy.tags(), Some(Tags::Legacy(_)));
        assert_eq!(
            legacy.tags().as_ref().unwrap().names().collect::<Vec<_>>(),
            ["one", "two"]
        );

        let structured =
            FolderContent::parse(br#"{"tags": [{"name": "one", "timestamp": 5.0}]}"#, 0).unwrap();
        std::assert_matches!(structured.tags(), Some(Tags::Structured(_)));
        assert_eq!(
            structured
                .tags()
                .as_ref()
                .unwrap()
                .names()
                .collect::<Vec<_>>(),
            ["one"]
        );
    }

    #[test]
    fn a_document_s_content_reads_a_left_out_or_null_field_as_a_new_document_has_it() {
        let made = DocumentFields::new(DocumentKind::Notebook);
        let sparse = json!({
            "extraMetadata": null,
            "fileType": "pdf",
            "lastOpenedPage": 2.0,
            "lineHeight": null,
            "margins": 125.0,
            "pageCount": 3.0,
            "textScale": 1,
            "redirectionPageMap": [0.0, 1, -1.0],
            "keyboardMetadata": {"count": 4.0, "timestamp": 1},
            "theirs": null,
        });
        let content =
            DocumentContent::parse(sparse.to_string().as_bytes(), 0, PageIdSeed::random()).unwrap();
        let fields = content.fields();
        assert_eq!(fields.file_type, DocumentKind::Pdf);
        assert_eq!(fields.cover_page_number, made.cover_page_number);
        assert_eq!(fields.book_info, made.book_info);
        assert_eq!(fields.extra_metadata, made.extra_metadata);
        assert_eq!(fields.font_name, made.font_name);
        assert_eq!(fields.line_height, made.line_height);
        assert_eq!(fields.orientation, made.orientation);
        assert_eq!(fields.text_alignment, made.text_alignment);
        assert_eq!(fields.page_count, 3);
        assert_eq!(fields.margins, Some(125));
        assert_eq!(fields.last_opened_page, Some(2));
        assert_eq!(fields.redirection_page_map, Some(vec![0, 1, -1]));
        assert_eq!(
            fields.keyboard_metadata.as_ref().map(|keys| keys.count),
            Some(4)
        );
        assert_eq!(fields.page_list, None, "a page list left out stays out");
        let written: Value = serde_json::from_slice(&content.to_bytes()).unwrap();
        assert_eq!(
            written["theirs"],
            Value::Null,
            "an unknown key is kept as it is"
        );
        assert_eq!(written["pageCount"], 3);
        assert_eq!(
            written["lineHeight"],
            json!(made.line_height),
            "a null field is written as a new document has it"
        );
        assert_eq!(written["extraMetadata"], json!(made.extra_metadata));

        assert!(DocumentContent::parse(br#"{"pageCount": 1.5}"#, 0, PageIdSeed::random()).is_err());
        assert!(
            DocumentContent::parse(br#"{"redirectionPageMap": [1.5]}"#, 0, PageIdSeed::random())
                .is_err()
        );
        let untyped =
            DocumentContent::parse(br#"{"fileType": null}"#, 0, PageIdSeed::random()).unwrap();
        assert_eq!(untyped.file_type(), DocumentKind::Notebook);
    }

    #[test]
    fn a_content_without_its_kind_s_key_is_a_document_when_the_item_is_one() {
        let bare = br#"{"pageCount": 2, "tags": []}"#;
        std::assert_matches!(Content::from_file(bare), Ok(Content::Folder(_)));
        let Ok(Content::Document(read)) = Content::from_listed(bare, Some(DocumentKind::Epub))
        else {
            panic!("a document's content");
        };
        assert_eq!(read.file_type(), DocumentKind::Epub);
        let Ok(Content::Document(named)) =
            Content::from_listed(br#"{"fileType": "pdf"}"#, Some(DocumentKind::Epub))
        else {
            panic!("a document's content");
        };
        assert_eq!(
            named.file_type(),
            DocumentKind::Pdf,
            "the file's own kind wins"
        );
        std::assert_matches!(
            Content::from_listed(br#"{"templateVersion": "1"}"#, Some(DocumentKind::Pdf)),
            Ok(Content::Template(_))
        );
    }

    #[test]
    fn a_template_definition_reads_a_left_out_or_null_field_as_a_new_one_has_it() {
        let template = Template::parse(
            br#"{"name": "dots", "items": null, "formatVersion": 1.0}"#,
            0,
        )
        .unwrap();
        assert_eq!(template.name(), "dots");
        assert_eq!(template.template_version(), "1.0.0");
        assert_eq!(template.format_version(), Some(1));
    }

    #[test]
    fn keeps_a_null_page_list_distinct_from_an_absent_one() {
        let mut content = document();
        assert!(!serde_json::to_string(&content).unwrap().contains("pages"));

        content.pages = Some(Nullable::Null);
        let written = serde_json::to_value(&content).unwrap();
        assert_eq!(written["pages"], Value::Null);
        let read = DocumentContent::parse(written.to_string().as_bytes(), 0, PageIdSeed::random())
            .unwrap();
        assert_eq!(read.pages(), Some(&Nullable::Null));
        assert_eq!(
            serde_json::from_slice::<Value>(&read.to_bytes()).unwrap(),
            written
        );
    }

    #[test]
    fn page_bookkeeping_without_an_author_table_is_written_back_without_one() {
        let raw = json!({
            "lastOpened": {"timestamp": "1:1", "value": "p1"},
            "original": {"timestamp": "0:0", "value": -1},
            "pages": [],
        });
        let pages: PageList = serde_json::from_value(raw.clone()).unwrap();
        assert_eq!(pages.authors, None);
        assert_eq!(serde_json::to_value(&pages).unwrap(), raw);
    }

    /// the text of `file` read as a `.content` and written back
    fn rewritten(file: &str) -> String {
        write(&read(file))
    }

    #[test]
    fn a_document_content_is_written_back_with_each_number_in_the_form_it_had() {
        let file = concat!(
            r#"{"fileType":"pdf","coverPageNumber":-1,"documentMetadata":{},"#,
            r#""extraMetadata":{"LastPen":"Finelinerv2","size":2,"scale":2.0},"fontName":"","#,
            r#""lineHeight":-1,"orientation":"portrait","pageCount":2,"textAlignment":"justify","#,
            r#""textScale":1,"margins":125,"tags":[{"name":"kept","timestamp":1700000000000}],"#,
            r#""pageTags":[{"name":"page","pageId":"11111111-1111-4111-8111-111111111111","#,
            r#""timestamp":1700000000001.0}],"formatVersion":2,"customZoomCenterX":0,"#,
            r#""customZoomCenterY":936,"customZoomPageHeight":1872.0,"customZoomPageWidth":1404,"#,
            r#""customZoomScale":1,"transform":{"m11":1,"m12":0,"m13":0.0,"m21":0,"m22":1,"#,
            r#""m23":0,"m31":0,"m32":0,"m33":1.0},"keyboardMetadata":{"count":3,"timestamp":17},"#,
            r#""cPages":{"lastOpened":{"timestamp":"1:1","value":"p"},"#,
            r#""original":{"timestamp":"0:0","value":-1},"pages":["#,
            r#"{"id":"11111111-1111-4111-8111-111111111111","idx":{"timestamp":"1:2","value":"ba"},"#,
            r#""redir":{"timestamp":"1:2","value":0},"verticalScroll":{"timestamp":"1:3","value":12.5},"#,
            r#""deleted":{"timestamp":"1:4","value":1}}]},"later":[1,1.0,-0.0]}"#,
        );
        assert_eq!(rewritten(file), file);
        let document = DocumentContent::parse(file.as_bytes(), 0, PageIdSeed::random()).unwrap();
        assert_eq!(document.to_bytes(), file.as_bytes());
    }

    #[test]
    fn a_folder_content_and_a_template_are_written_back_with_each_number_in_the_form_it_had() {
        let folder = r#"{"tags":[{"name":"kept","timestamp":1700000000000}],"later":2.0}"#;
        assert_eq!(rewritten(folder), folder);
        let template = concat!(
            r#"{"name":"lines","author":"","iconData":"","categories":[],"orientation":"portrait","#,
            r#""templateVersion":"1.0.0","items":[{"x":1,"y":1.0,"width":1404}],"#,
            r#""constants":[{"offset":10},{"gap":2.5}],"formatVersion":1,"later":3}"#,
        );
        let definition = Template::parse(template.as_bytes(), 0).unwrap();
        assert_eq!(definition.to_bytes(), template.as_bytes());
    }

    #[test]
    fn carries_unknown_keys_through_a_round_trip() {
        let raw = json!({
            "coverPageNumber": -1,
            "documentMetadata": {"unknownAuthorField": 1},
            "extraMetadata": {},
            "fileType": "epub",
            "fontName": "",
            "lineHeight": -1,
            "orientation": "portrait",
            "pageCount": 1,
            "textAlignment": "",
            "textScale": 1.0,
            "somethingNew": [1, 2, 3]
        });
        let content = read(&raw.to_string());
        let document = content.as_document().unwrap();
        assert_eq!(document.extra()["somethingNew"], json!([1, 2, 3]));
        assert_eq!(document.book_info().extra["unknownAuthorField"], 1);
        assert_eq!(written(&content), raw);
    }

    /// any json value, nested at most two deep
    fn any_json() -> impl Strategy<Value = Value> {
        let leaf = prop_oneof![
            Just(Value::Null),
            any::<bool>().prop_map(Value::from),
            any::<i64>().prop_map(Value::from),
            "[a-z \\\\\"]{0,6}".prop_map(Value::from),
        ];
        leaf.prop_recursive(2, 12, 4, |inner| {
            prop_oneof![
                prop::collection::vec(inner.clone(), 0..4).prop_map(Value::from),
                prop::collection::vec(("[a-z]{1,4}", inner), 0..4)
                    .prop_map(|fields| Value::Object(fields.into_iter().collect())),
            ]
        })
    }

    proptest! {
        #[test]
        fn keys_this_crate_does_not_know_are_written_back_unchanged(
            kind in 0..3usize,
            unknown in prop::collection::vec(("x[A-Za-z]{1,6}", any_json()), 0..6),
        ) {
            let mut raw = [
                json!({"tags": []}),
                json!({
                    "coverPageNumber": -1,
                    "documentMetadata": {},
                    "extraMetadata": {},
                    "fileType": "notebook",
                    "fontName": "",
                    "lineHeight": -1,
                    "orientation": "portrait",
                    "pageCount": 1,
                    "textAlignment": "justify",
                    "textScale": 1.0
                }),
                json!({
                    "name": "lines",
                    "author": "",
                    "iconData": "",
                    "categories": [],
                    "orientation": "portrait",
                    "templateVersion": "1.0.0",
                    "items": []
                }),
            ][kind]
                .clone();
            let object = raw.as_object_mut().unwrap();
            for (key, value) in unknown {
                object.insert(key, value);
            }
            let content = read(&raw.to_string());
            prop_assert_eq!(
                matches!(content, Content::Folder(_)),
                kind == 0,
                "the kind is read from the known keys"
            );
            prop_assert_eq!(&written(&content), &raw);
        }
    }

    #[test]
    fn page_order_prefers_cpages_and_drops_deleted_pages() {
        let mut content = document();
        content.pages = Some(Nullable::Value(vec![PageId::named("legacy")]));
        assert_eq!(content.page_order().collect::<Vec<_>>(), ["legacy"]);

        content.page_list = Some(
            serde_json::from_value(json!({
                "lastOpened": {"timestamp": "1:1", "value": "one"},
                "original": {"timestamp": "1:1", "value": -1.0},
                "pages": [
                    {"id": PageId::named("one"), "idx": {"timestamp": "1:1", "value": "aa"}},
                    {"id": PageId::named("two"), "idx": {"timestamp": "1:1", "value": "ab"},
                     "deleted": {"timestamp": "1:2", "value": 1.0}}
                ],
                "uuids": null
            }))
            .unwrap(),
        );
        assert_eq!(content.page_order().collect::<Vec<_>>(), ["one"]);
    }

    #[test]
    fn page_order_follows_each_page_idx_and_not_the_order_stored() {
        let mut content = document();
        content.page_list = Some(
            serde_json::from_value(json!({
                "lastOpened": {"timestamp": "1:1", "value": "one"},
                "original": {"timestamp": "1:1", "value": -1.0},
                "pages": [
                    {"id": PageId::named("last"), "idx": {"timestamp": "1:3", "value": "bc"}},
                    {"id": PageId::named("first"), "idx": {"timestamp": "1:1", "value": "ba"}},
                    {"id": PageId::named("gone"), "idx": {"timestamp": "1:1", "value": "aa"},
                     "deleted": {"timestamp": "1:2", "value": 1.0}},
                    {"id": PageId::named("middle"), "idx": {"timestamp": "1:2", "value": "bb"}}
                ],
                "uuids": null
            }))
            .unwrap(),
        );
        assert_eq!(
            content.page_order().collect::<Vec<_>>(),
            ["first", "middle", "last"]
        );
        let listed: Vec<PageId> = content
            .page_list
            .as_ref()
            .unwrap()
            .ordered()
            .map(|page| page.id)
            .collect();
        assert_eq!(listed, ["first", "middle", "last"]);
    }

    fn stamped<T>(value: T) -> super::Timestamped<T> {
        super::Timestamped::new(super::CrdtStamp::new(1, 1), value)
    }

    /// a document with every field set
    fn full_document() -> DocumentFields {
        let page = PageId::named("p0");
        let mut entry = super::PageEntry::new(page, stamped("ba".to_owned()));
        entry.redir = Some(stamped(0.into()));
        entry.template = Some(stamped("Blank".to_owned()));
        entry.scroll_time = Some(stamped("2024".to_owned()));
        entry.vertical_scroll = Some(stamped(0.into()));
        entry.deleted = Some(stamped(1.into()));
        entry.modified = Some("1".to_owned());
        let mut page_list =
            PageList::new(stamped(String::new()), stamped((-1).into()), vec![entry]);
        page_list.authors = Some(Vec::new());
        let book_info = BookInfo {
            authors: Some(Vec::new()),
            title: Some(String::new()),
            publication_date: Some(String::new()),
            publisher: Some(String::new()),
            extra: Map::new(),
        };
        DocumentFields {
            book_info,
            tags: Some(Tags::default()),
            page_tags: Some(vec![super::PageTag::new("tag", page, 1)]),
            last_opened_page: Some(0),
            pages: Some(Nullable::Value(vec![page])),
            redirection_page_map: Some(vec![0]),
            size_in_bytes: Some("0".to_owned()),
            dummy_document: Some(false),
            custom_zoom_center_x: Some(0.into()),
            custom_zoom_center_y: Some(0.into()),
            custom_zoom_orientation: Some(Orientation::Portrait),
            custom_zoom_page_height: Some(0.into()),
            custom_zoom_page_width: Some(0.into()),
            custom_zoom_scale: Some(1.into()),
            view_background_filter: Some(BackgroundFilter::Off),
            transform: Some(super::Transform::default()),
            keyboard_metadata: Some(super::KeyboardMetadata::new(0, 0.into())),
            page_list: Some(page_list),
            ..document()
        }
    }

    /// a template with every field set
    fn full_template() -> TemplateFields {
        let mut template = TemplateFields::new("grid".to_owned(), Orientation::Portrait);
        template.labels = Some(Vec::new());
        template.supported_screens = Some(Vec::new());
        template.constants = Some(Vec::new());
        template.format_version = Some(1);
        template
    }

    fn keys(value: &impl serde::Serialize) -> Vec<String> {
        let mut keys: Vec<String> = match serde_json::to_value(value).unwrap() {
            Value::Object(object) => object.keys().cloned().collect(),
            other => panic!("not an object: {other}"),
        };
        keys.sort_unstable();
        keys
    }

    fn sorted(named: &[&str], left_out: &[&str]) -> Vec<String> {
        let mut named: Vec<String> = named
            .iter()
            .filter(|key| !left_out.contains(key))
            .map(|key| (*key).to_owned())
            .collect();
        named.sort_unstable();
        named
    }

    #[test]
    fn each_list_of_named_keys_is_what_its_struct_writes() {
        use super::{
            AUTHOR_KEYS, BOOK_INFO_KEYS, DOCUMENT_KEYS, FOLDER_KEYS, KEYBOARD_KEYS, KIND_KEYS,
            PAGE_ENTRY_KEYS, PAGE_LIST_KEYS, PAGE_TAG_KEYS, REGISTER_KEYS, TAG_KEYS, TEMPLATE_KEYS,
            TRANSFORM_KEYS,
        };
        let document = full_document();
        let page_list = document.page_list.clone().unwrap();
        let folder = FolderFields {
            tags: Some(Tags::default()),
            extra: Map::new(),
        };
        let template = full_template();
        assert_eq!(keys(&document), sorted(DOCUMENT_KEYS, &KIND_KEYS[1..]));
        assert_eq!(keys(&document.book_info), sorted(BOOK_INFO_KEYS, &[]));
        assert_eq!(keys(&page_list), sorted(PAGE_LIST_KEYS, &[]));
        assert_eq!(keys(&page_list.pages[0]), sorted(PAGE_ENTRY_KEYS, &[]));
        assert_eq!(keys(&folder), sorted(FOLDER_KEYS, &KIND_KEYS));
        assert_eq!(keys(&template), sorted(TEMPLATE_KEYS, &[]));
        let tag = super::Tag::new("tag", 1);
        assert_eq!(keys(&tag), sorted(TAG_KEYS, &[]));
        let page_tag = &document.page_tags.as_ref().unwrap()[0];
        assert_eq!(keys(page_tag), sorted(PAGE_TAG_KEYS, &[]));
        let keyboard = document.keyboard_metadata.as_ref().unwrap();
        assert_eq!(keys(keyboard), sorted(KEYBOARD_KEYS, &[]));
        assert_eq!(keys(&page_list.last_opened), sorted(REGISTER_KEYS, &[]));
        let row = super::AuthorEntry::new(super::AuthorUuid::parse("x"), 1);
        assert_eq!(keys(&row), sorted(AUTHOR_KEYS, &[]));
        let one = Some(super::Number::from(1));
        let transform = super::Transform {
            m11: one,
            m12: one,
            m13: one,
            m21: one,
            m22: one,
            m23: one,
            m31: one,
            m32: one,
            m33: one,
            extra: Map::new(),
        };
        assert_eq!(keys(&transform), sorted(TRANSFORM_KEYS, &[]));
    }

    #[test]
    fn a_named_key_in_extra_is_not_written_twice() {
        let folder_tags = Content::Folder(FolderContent::from_fields(FolderFields {
            tags: Some(Tags::Legacy(vec!["kept".to_owned()])),
            extra: Map::from_iter([("tags".to_owned(), json!(["other"]))]),
        }));
        let mut document = full_document();
        for key in ["fontName", "cPages"] {
            document.extra.insert(key.to_owned(), json!(7));
        }
        let mut page_list = document.page_list.take().unwrap();
        page_list.extra.insert("pages".to_owned(), json!(7));
        page_list.pages[0].extra.insert("idx".to_owned(), json!(7));
        document.page_list = Some(page_list);
        document
            .book_info
            .extra
            .insert("title".to_owned(), json!(7));
        let mut template = full_template();
        template.extra.insert("name".to_owned(), json!(7));
        for content in [
            folder_tags,
            Content::Document(DocumentContent::from_fields(document)),
        ] {
            let written = write(&content);
            let back = read(&written);
            let mut expected = content;
            strip_named(&mut expected);
            assert_eq!(back.to_bytes(), expected.to_bytes(), "{written}");
        }
        let mut definition = Template::from_fields(template);
        let written = definition.to_bytes();
        definition.fields_mut().extra.clear();
        assert_eq!(written, definition.to_bytes());
    }

    /// drop the extra keys a write leaves out
    fn strip_named(content: &mut Content) {
        match content {
            Content::Folder(folder) => folder.fields_mut().extra.clear(),
            Content::Document(document) => {
                let document = document.fields_mut();
                document.extra.clear();
                document.book_info.extra.clear();
                if let Some(page_list) = &mut document.page_list {
                    page_list.extra.clear();
                    for page in &mut page_list.pages {
                        page.extra.clear();
                    }
                }
            }
            Content::Template(_) => {}
        }
    }

    #[test]
    fn a_kind_key_in_extra_keeps_the_kind() {
        let mut folder = FolderFields::default();
        folder
            .extra
            .insert("templateVersion".to_owned(), json!("1.0.0"));
        folder.extra.insert("fileType".to_owned(), json!("pdf"));
        let written = write(&Content::Folder(FolderContent::from_fields(folder)));
        let back = read(&written);
        assert!(back.as_folder().is_some(), "{written}");

        let mut document = document();
        document
            .extra
            .insert("templateVersion".to_owned(), json!("1.0.0"));
        let written = write(&Content::Document(DocumentContent::from_fields(document)));
        let back = read(&written);
        assert!(back.as_document().is_some(), "{written}");
    }

    #[test]
    fn a_value_this_crate_has_no_name_for_is_written_back_as_it_was_read() {
        let document = concat!(
            r#"{"fileType":"notebook","coverPageNumber":-1,"documentMetadata":{},"#,
            r#""extraMetadata":{},"fontName":"","lineHeight":-1,"orientation":"square","#,
            r#""pageCount":0,"textAlignment":"right","textScale":1,"zoomMode":"fitToPage","#,
            r#""customZoomOrientation":"tilted","viewBackgroundFilter":"sepia"}"#,
        );
        let content = read(document);
        let read = content.as_document().unwrap();
        std::assert_matches!(&read.orientation(), Orientation::Other(other) if other.as_str() == "square");
        assert_eq!(read.text_alignment().as_str(), "right");
        assert_eq!(read.zoom(), None);
        std::assert_matches!(read.fields().zoom_mode, Some(ZoomMode::Other(_)));
        std::assert_matches!(
            read.fields().custom_zoom_orientation,
            Some(Orientation::Other(_))
        );
        std::assert_matches!(read.background_filter(), Some(BackgroundFilter::Other(_)));
        assert_eq!(write(&content), document);

        let template = concat!(
            r#"{"name":"grid","author":"","iconData":"","categories":[],"orientation":"round","#,
            r#""templateVersion":"1.0.0","supportedScreens":["rm2","rmPPM"],"items":[]}"#,
        );
        let definition = Template::parse(template.as_bytes(), 0).unwrap();
        let screens = definition.supported_screens().unwrap();
        let [rm2, other] = screens else {
            panic!("two screens: {screens:?}");
        };
        assert_eq!(*rm2, SupportedScreen::Rm2);
        assert_eq!(other.as_str(), "rmPPM");
        assert_eq!(definition.to_bytes(), template.as_bytes());
    }

    #[test]
    fn a_known_value_reads_as_its_named_case() {
        for (text, known) in [
            ("portrait", Orientation::Portrait),
            ("landscape", Orientation::Landscape),
        ] {
            let read: Orientation = serde_json::from_value(json!(text)).unwrap();
            assert_eq!(read, known);
            assert_eq!(known.as_str(), text);
        }
        let read: TextAlignment = serde_json::from_value(json!("")).unwrap();
        assert_eq!(read, TextAlignment::Unspecified);
    }

    #[test]
    fn keys_nested_in_a_content_that_this_crate_does_not_name_are_written_back() {
        let document = concat!(
            r#"{"fileType":"notebook","coverPageNumber":-1,"documentMetadata":{},"#,
            r#""extraMetadata":{},"fontName":"","lineHeight":-1,"orientation":"portrait","#,
            r#""pageCount":1,"textAlignment":"justify","textScale":1,"#,
            r#""tags":[{"name":"a","timestamp":1,"color":"red"}],"#,
            r#""pageTags":[{"name":"b","pageId":"11111111-1111-4111-8111-111111111111","#,
            r#""timestamp":2,"pinned":true}],"#,
            r#""transform":{"m11":1,"m44":0},"keyboardMetadata":{"count":1,"timestamp":2,"layout":"us"},"#,
            r#""cPages":{"lastOpened":{"timestamp":"1:1","value":"x","by":"tablet"},"#,
            r#""original":{"timestamp":"0:0","value":-1},"#,
            r#""pages":[{"id":"11111111-1111-4111-8111-111111111111","#,
            r#""idx":{"timestamp":"1:2","value":"ba","note":{"timestamp":"1:9"}},"#,
            r#""template":{"timestamp":"1:2","value":"Blank"}}],"#,
            r#""uuids":[{"first":"22222222-2222-4222-8222-222222222222","second":1,"since":5}]}}"#,
        );
        assert_eq!(rewritten(document), document);
        let folder = r#"{"tags":[{"name":"a","timestamp":1,"x":[1]}]}"#;
        assert_eq!(rewritten(folder), folder);
    }

    #[test]
    fn extra_mut_hands_out_the_keys_extra_lists() {
        let read: super::Timestamped<String> =
            serde_json::from_str(r#"{"timestamp":"1:02","value":"x"}"#).unwrap();
        let mut read = read;
        let listed: Vec<String> = read.extra().map(|(key, _)| key.clone()).collect();
        let handed: Vec<String> = read.extra_mut().keys().cloned().collect();
        assert_eq!(handed, listed, "extra_mut hands out the keys extra lists");
    }

    #[test]
    fn a_timestamp_key_added_through_extra_mut_is_not_written() {
        let mut write = super::Timestamped::new(super::CrdtStamp::new(1, 2), "x".to_owned());
        write
            .extra_mut()
            .insert("timestamp".to_owned(), Value::from("0001:2"));
        assert_eq!(
            serde_json::to_string(&write).unwrap(),
            r#"{"timestamp":"1:2","value":"x"}"#
        );
    }

    #[test]
    fn a_timestamp_spelled_other_than_it_is_written_is_read_and_kept() {
        let document = concat!(
            r#"{"fileType":"notebook","coverPageNumber":-1,"documentMetadata":{},"#,
            r#""extraMetadata":{},"fontName":"","lineHeight":-1,"orientation":"portrait","#,
            r#""pageCount":1,"textAlignment":"justify","textScale":1,"#,
            r#""cPages":{"lastOpened":{"timestamp":"1:02","value":"x"},"#,
            r#""original":{"timestamp":"+0:0","value":-1},"#,
            r#""pages":[{"id":"11111111-1111-4111-8111-111111111111","#,
            r#""idx":{"timestamp":"01:2","value":"ba"}}],"#,
            r#""uuids":[{"first":"22222222-2222-4222-8222-222222222222","second":1}]}}"#,
        );
        assert_eq!(rewritten(document), document);
        let content = read(document);
        let page_list = content.as_document().unwrap().page_list().unwrap();
        assert_eq!(page_list.last_opened.timestamp, super::CrdtStamp::new(1, 2));
        assert_eq!(page_list.last_opened.extra().count(), 0);
        let mut moved = page_list.last_opened.clone();
        moved.timestamp = super::CrdtStamp::new(1, 3);
        assert_eq!(
            serde_json::to_string(&moved).unwrap(),
            r#"{"timestamp":"1:3","value":"x"}"#,
            "a changed timestamp is written as this crate writes one"
        );
        assert!(
            serde_json::from_str::<super::Timestamped<String>>(
                r#"{"timestamp":"1:x","value":"x"}"#
            )
            .is_err()
        );
    }

    #[test]
    fn a_write_with_an_emptied_extra_equals_one_without() {
        let mut edited = stamped("ba".to_owned());
        edited.extra_mut().insert("note".to_owned(), json!(1));
        assert_ne!(edited, stamped("ba".to_owned()));
        edited.extra_mut().clear();
        assert_eq!(edited, stamped("ba".to_owned()));
        assert_eq!(
            serde_json::to_string(&edited).unwrap(),
            r#"{"timestamp":"1:1","value":"ba"}"#
        );
    }

    #[test]
    fn renders_enums_the_way_the_wire_spells_them() {
        assert_eq!(
            serde_json::to_value(TextAlignment::Unspecified).unwrap(),
            Value::String(String::new()),
        );
        assert_eq!(
            serde_json::to_value(ZoomMode::BestFit).unwrap(),
            json!("bestFit"),
        );
        assert_eq!(
            serde_json::to_value(BackgroundFilter::FullPage).unwrap(),
            json!("fullpage"),
        );
    }
}
