//! the `.metadata` file of an item

use super::recorded::{Overwritten, Recorded, changes, parse_file, recorded_file};
use crate::entities::{ItemKind, Parent};
use crate::error::ValidationError;
use serde::de::value::{MapAccessDeserializer, SeqAccessDeserializer};
use serde::de::{MapAccess, SeqAccess, Visitor};
use serde::{Deserialize, Deserializer, Serialize, Serializer};
use serde_json::{Map, Value};
use std::fmt::{self, Formatter};

/// the fields of an item's `.metadata`, which keeps a key it does not name in `extra`
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(from = "Wire", into = "Wire")]
pub(crate) struct MetadataFields {
    /// the name shown on the device
    pub(crate) name: String,
    /// where the item lives
    pub(crate) parent: Parent,
    /// whether the item is starred
    pub(crate) starred: bool,
    /// the kind of item
    pub(crate) kind: ItemKind,
    /// when the item last changed, in epoch milliseconds, or 0 if the file's value is not one
    pub(crate) last_modified: u64,
    /// when the item was created, in epoch milliseconds
    pub(crate) created_time: Option<u64>,
    /// when the item was last opened, in epoch milliseconds, which folders lack
    pub(crate) last_opened: Option<u64>,
    /// the page the item was last left on, counting from zero
    pub(crate) last_opened_page: Option<u32>,
    /// whether the item has been deleted, as far as is known
    pub(crate) deleted: Option<bool>,
    /// whether the metadata has been modified, as far as is known
    pub(crate) metadata_modified: Option<bool>,
    /// whether the item has been modified, as far as is known
    pub(crate) modified: Option<bool>,
    /// a flag whose meaning is unconfirmed against the tablet
    pub(crate) synced: Option<bool>,
    /// whether this is a newly installed template
    pub(crate) new: Option<bool>,
    /// where a template was installed from, such as `com.remarkable.methods`
    pub(crate) source: Option<String>,
    /// the `.metadata` version, which each write raises by one, if the file has one
    pub(crate) version: Option<i64>,
    /// every other key
    pub(crate) extra: Map<String, Value>,
    /// the value of each key this crate reads that is not of the type it reads, written back
    /// until the field is set
    pub(crate) unread: Map<String, Value>,
}

changes! {
    /// one edit of a `.metadata`
    pub(crate) enum MetadataChange of MetadataFields {
        Name(name: String) = "visibleName",
        Parent(parent: Parent) = "parent",
        Starred(starred: bool) = "pinned",
    }
    custom {
        LastModified(u64) {
            apply(millis, file) => {
                file.last_modified = *millis;
                file.unread.shift_remove(LAST_MODIFIED);
            },
            same_field(_first, _second) => true,
            same_in(_millis, one, other) => one.last_modified == other.last_modified,
            key(_millis) => LAST_MODIFIED,
        }
        LastOpened(Option<u64>) {
            apply(millis, file) => {
                file.last_opened = *millis;
                file.unread.shift_remove(LAST_OPENED);
            },
            same_field(_first, _second) => true,
            same_in(_millis, one, other) => one.last_opened == other.last_opened,
            key(_millis) => LAST_OPENED,
        }
        LastOpenedPage(Option<u32>) {
            apply(page, file) => {
                file.last_opened_page = *page;
                file.unread.shift_remove(LAST_OPENED_PAGE);
            },
            same_field(_first, _second) => true,
            same_in(_page, one, other) => one.last_opened_page == other.last_opened_page,
            key(_page) => LAST_OPENED_PAGE,
        }
    }
}

/// an item's `.metadata` as read, with the edits made to it since
///
/// The getters give the file with the edits made. Each setter records an edit, timed by
/// [`now_millis`](crate::now_millis), and leaves the version as read alone.
/// [`ClientFiles::metadata`] reads one held to push back, and [`Client::put_metadata`] writes a
/// plain one. When the item
/// changed in between, [`merge`](Self::merge) puts the edits on the newer version.
/// A key it does not name is kept in [`extra`](Self::extra).
///
/// [`parse`](Self::parse) reads the file as the account holds it and
/// [`to_bytes`](Self::to_bytes) writes it. Serde saves the whole value, the version as read
/// and the edits, to read back as it was.
///
/// # Examples
///
/// ```
/// use rmapi::files::Metadata;
/// use rmapi::{ItemKind, Parent};
///
/// let mut metadata = Metadata::new_item("notes", Parent::Root, ItemKind::Document);
/// metadata.set_name("journal").set_starred(true);
/// assert_eq!(metadata.name(), "journal");
/// assert!(metadata.has_edits());
/// ```
#[cfg_attr(
    feature = "client",
    doc = "[`ClientFiles::metadata`]: crate::ClientFiles::metadata"
)]
#[cfg_attr(
    feature = "client",
    doc = "[`Client::put_metadata`]: crate::Client::put_metadata"
)]
#[cfg_attr(
    not(feature = "client"),
    doc = "[`ClientFiles::metadata`]: crate#features"
)]
#[cfg_attr(
    not(feature = "client"),
    doc = "[`Client::put_metadata`]: crate#features"
)]
#[derive(Clone, PartialEq, Serialize, Deserialize)]
#[serde(transparent)]
pub struct Metadata {
    file: Recorded<MetadataFields, MetadataChange>,
}

recorded_file!(Metadata, MetadataFields, MetadataChange);

impl Metadata {
    /// a `.metadata` read from `bytes`, made at its own [`last_modified`](Self::last_modified),
    /// with no edits
    ///
    /// # Errors
    /// [`ValidationError`] if `bytes` are not a `.metadata`.
    pub fn parse(bytes: &[u8]) -> Result<Self, ValidationError> {
        let fields: MetadataFields = parse_file(bytes, None)?;
        let read_at = fields.last_modified;
        let hash = crate::entities::FileHash::of(bytes);
        Ok(Self {
            file: Recorded::new(fields, read_at, Some(hash)),
        })
    }

    /// `fields`, made at their own last change, with no edits
    pub(crate) fn from_fields(fields: MetadataFields) -> Self {
        let read_at = fields.last_modified;
        Self {
            file: Recorded::made(fields, read_at),
        }
    }

    /// the fields as they are now, changed without recording an edit, for the crate's own
    /// writes
    #[cfg(any(feature = "client", test))]
    pub(crate) fn fields_mut(&mut self) -> &mut MetadataFields {
        self.file.current_mut()
    }

    /// the fields with the edits made, taken out
    #[cfg(feature = "library")]
    pub(crate) fn into_fields(self) -> MetadataFields {
        self.file.into_current()
    }

    /// the hash of the bytes the version as read was read from
    #[cfg(feature = "client")]
    pub(crate) const fn read_hash(&self) -> Option<crate::entities::FileHash> {
        self.file.read_hash()
    }

    /// take `written`, written at its own last change as bytes with the hash `hash`, as the
    /// version as read, with no edits
    #[cfg(feature = "client")]
    pub(crate) fn moved_on(&mut self, written: MetadataFields, hash: crate::entities::FileHash) {
        let written_at = written.last_modified;
        self.file.moved_on(written, written_at, hash);
    }

    /// whether an edit set when the item last changed
    #[cfg(feature = "client")]
    pub(crate) fn dated_by_edit(&self) -> bool {
        self.file
            .edits()
            .iter()
            .any(|edit| matches!(edit.change, MetadataChange::LastModified(_)))
    }

    /// the name shown on the device
    #[must_use]
    pub fn name(&self) -> &str {
        &self.fields().name
    }

    /// where the item lives
    #[must_use]
    pub fn parent(&self) -> Parent {
        self.fields().parent
    }

    /// whether the item is starred
    #[must_use]
    pub fn starred(&self) -> bool {
        self.fields().starred
    }

    /// the kind of item
    #[must_use]
    pub fn kind(&self) -> ItemKind {
        self.fields().kind
    }

    /// when the item last changed, in epoch milliseconds, or 0 if the file's value is not one
    #[must_use]
    pub fn last_modified(&self) -> u64 {
        self.fields().last_modified
    }

    /// when the item was created, in epoch milliseconds
    #[must_use]
    pub fn created_time(&self) -> Option<u64> {
        self.fields().created_time
    }

    /// when the item was last opened, in epoch milliseconds, which folders lack
    #[must_use]
    pub fn last_opened(&self) -> Option<u64> {
        self.fields().last_opened
    }

    /// the page the item was last left on, counting from zero
    ///
    /// The tablet finds the page by its place in the `.content`'s
    /// [`pages`](crate::files::DocumentContent::pages), so it cannot place a page while that
    /// list is empty, as it is in a document uploaded without the tablet opening it.
    #[must_use]
    pub fn last_opened_page(&self) -> Option<u32> {
        self.fields().last_opened_page
    }

    /// whether the item has been deleted, as far as is known
    #[must_use]
    pub fn deleted(&self) -> Option<bool> {
        self.fields().deleted
    }

    /// whether the metadata has been modified, as far as is known
    #[must_use]
    pub fn metadata_modified(&self) -> Option<bool> {
        self.fields().metadata_modified
    }

    /// whether the item has been modified, as far as is known
    #[must_use]
    pub fn modified(&self) -> Option<bool> {
        self.fields().modified
    }

    /// a flag whose meaning is unconfirmed against the tablet
    #[must_use]
    pub fn synced(&self) -> Option<bool> {
        self.fields().synced
    }

    /// whether this is a newly installed template
    #[must_use]
    pub fn is_new(&self) -> Option<bool> {
        self.fields().new
    }

    /// where a template was installed from, such as `com.remarkable.methods`
    #[must_use]
    pub fn source(&self) -> Option<&str> {
        self.fields().source.as_deref()
    }

    /// the `.metadata` version, which each write raises by one, if the file has one
    #[must_use]
    pub fn version(&self) -> Option<i64> {
        self.fields().version
    }

    /// set the name shown on the device
    pub fn set_name(&mut self, name: impl Into<String>) -> &mut Self {
        self.file.record(MetadataChange::Name(name.into()));
        self
    }

    /// set where the item lives, which a move checks first
    #[cfg(feature = "client")]
    pub(crate) fn set_parent(&mut self, parent: Parent) -> &mut Self {
        self.file.record(MetadataChange::Parent(parent));
        self
    }

    /// set whether the item is starred
    pub fn set_starred(&mut self, starred: bool) -> &mut Self {
        self.file.record(MetadataChange::Starred(starred));
        self
    }

    /// set when the item last changed, in epoch milliseconds, which a put then keeps
    pub fn set_last_modified(&mut self, millis: u64) -> &mut Self {
        self.file.record(MetadataChange::LastModified(millis));
        self
    }

    /// set when the item was last opened, in epoch milliseconds
    pub fn set_last_opened(&mut self, millis: Option<u64>) -> &mut Self {
        self.file.record(MetadataChange::LastOpened(millis));
        self
    }

    /// set the page the item was last left on, counting from zero
    pub fn set_last_opened_page(&mut self, page: Option<u32>) -> &mut Self {
        self.file.record(MetadataChange::LastOpenedPage(page));
        self
    }

    /// put this file's edits on `newer`, a later version of the same file, and hold that
    ///
    /// An edit of a field `newer` left as this file read it is kept. Of a field both
    /// changed, an edit made after `newer` changed it, by its
    /// [`last_modified`](Self::last_modified) or its own edit, is kept and wins, and an
    /// earlier one is dropped, so `newer`'s value stays. The file then holds `newer` as read,
    /// its own edits and the edits kept, to put, and the fields both changed are returned.
    pub fn merge(&mut self, newer: &Self) -> Overwritten {
        self.file.merge_onto(&newer.file, |_| false)
    }
}

/// the key of [`Metadata::last_opened_page`]
const LAST_OPENED_PAGE: &str = "lastOpenedPage";

/// the key of [`Metadata::last_modified`]
const LAST_MODIFIED: &str = "lastModified";

/// the key of [`Metadata::created_time`]
const CREATED_TIME: &str = "createdTime";

/// the key of [`Metadata::last_opened`]
const LAST_OPENED: &str = "lastOpened";

/// a time as a `.metadata` holds it, which is epoch milliseconds in a string
enum Time {
    Millis(u64),
    /// any other value, kept to write back
    Other(Value),
}

impl Time {
    /// the milliseconds `text` spells, if it is how a number is written
    fn millis(text: &str) -> Option<u64> {
        let millis: u64 = text.parse().ok()?;
        (itoa::Buffer::new().format(millis) == text).then_some(millis)
    }

    /// the time, with any other value put in `unread` under `key`
    fn read(self, key: &str, unread: &mut Map<String, Value>) -> Option<u64> {
        match self {
            Self::Millis(millis) => Some(millis),
            Self::Other(Value::Null) => None,
            Self::Other(written) => {
                unread.insert(key.to_owned(), written);
                None
            }
        }
    }

    /// the time to write, which is the value kept in `unread` when none is set
    fn written(millis: Option<u64>, key: &str, unread: &mut Map<String, Value>) -> Option<Self> {
        let kept = unread.shift_remove(key);
        millis.map(Time::Millis).or_else(|| kept.map(Time::Other))
    }
}

impl Serialize for Time {
    fn serialize<S: Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        match self {
            Self::Millis(millis) => serializer.serialize_str(itoa::Buffer::new().format(*millis)),
            Self::Other(written) => written.serialize(serializer),
        }
    }
}

impl<'de> Deserialize<'de> for Time {
    fn deserialize<D: Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
        struct Written;

        impl<'de> Visitor<'de> for Written {
            type Value = Time;

            fn expecting(&self, formatter: &mut Formatter<'_>) -> fmt::Result {
                formatter.write_str("epoch milliseconds in a string")
            }

            fn visit_str<E>(self, text: &str) -> Result<Time, E> {
                Ok(Time::millis(text).map_or_else(|| Time::Other(Value::from(text)), Time::Millis))
            }

            fn visit_bool<E>(self, value: bool) -> Result<Time, E> {
                Ok(Time::Other(Value::from(value)))
            }

            fn visit_i64<E>(self, value: i64) -> Result<Time, E> {
                Ok(Time::Other(Value::from(value)))
            }

            fn visit_u64<E>(self, value: u64) -> Result<Time, E> {
                Ok(Time::Other(Value::from(value)))
            }

            fn visit_f64<E>(self, value: f64) -> Result<Time, E> {
                Ok(Time::Other(Value::from(value)))
            }

            fn visit_unit<E>(self) -> Result<Time, E> {
                Ok(Time::Other(Value::Null))
            }

            fn visit_seq<A: SeqAccess<'de>>(self, seq: A) -> Result<Time, A::Error> {
                Value::deserialize(SeqAccessDeserializer::new(seq)).map(Time::Other)
            }

            fn visit_map<A: MapAccess<'de>>(self, map: A) -> Result<Time, A::Error> {
                Value::deserialize(MapAccessDeserializer::new(map)).map(Time::Other)
            }
        }

        deserializer.deserialize_any(Written)
    }
}

/// the keys of times and the page number, whose values this crate reads and keeps in
/// `unread` when they are not of the type it reads
const TIMES: [&str; 4] = [LAST_MODIFIED, CREATED_TIME, LAST_OPENED, LAST_OPENED_PAGE];

/// the keys [`Wire`] names, other than those it reads with `extra`
const NAMED: [&str; 11] = [
    "visibleName",
    "parent",
    "pinned",
    "type",
    "deleted",
    "metadatamodified",
    "modified",
    "synced",
    "new",
    "source",
    "version",
];

/// a `.metadata` as the account writes it
#[derive(Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
struct Wire {
    visible_name: String,
    parent: Parent,
    pinned: bool,
    #[serde(rename = "type")]
    kind: ItemKind,
    last_modified: Time,
    #[serde(skip_serializing_if = "Option::is_none")]
    created_time: Option<Time>,
    #[serde(skip_serializing_if = "Option::is_none")]
    last_opened: Option<Time>,
    #[serde(skip_serializing_if = "Option::is_none")]
    last_opened_page: Option<Value>,
    #[serde(skip_serializing_if = "Option::is_none")]
    deleted: Option<bool>,
    #[serde(rename = "metadatamodified", skip_serializing_if = "Option::is_none")]
    metadata_modified: Option<bool>,
    #[serde(skip_serializing_if = "Option::is_none")]
    modified: Option<bool>,
    #[serde(skip_serializing_if = "Option::is_none")]
    synced: Option<bool>,
    #[serde(skip_serializing_if = "Option::is_none")]
    new: Option<bool>,
    #[serde(skip_serializing_if = "Option::is_none")]
    source: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    version: Option<i64>,
    #[serde(flatten)]
    extra: Map<String, Value>,
}

impl From<Wire> for MetadataFields {
    fn from(wire: Wire) -> Self {
        let mut unread = Map::new();
        let last_opened_page = match wire.last_opened_page {
            None | Some(Value::Null) => None,
            Some(written) => {
                let page = written.as_u64().and_then(|page| u32::try_from(page).ok());
                if page.is_none() {
                    unread.insert(LAST_OPENED_PAGE.to_owned(), written);
                }
                page
            }
        };
        let mut time = |written: Option<Time>, key: &str| written?.read(key, &mut unread);
        let last_modified = time(Some(wire.last_modified), LAST_MODIFIED).unwrap_or(0);
        let created_time = time(wire.created_time, CREATED_TIME);
        let last_opened = time(wire.last_opened, LAST_OPENED);
        Self {
            name: wire.visible_name,
            parent: wire.parent,
            starred: wire.pinned,
            kind: wire.kind,
            last_modified,
            created_time,
            last_opened,
            last_opened_page,
            deleted: wire.deleted,
            metadata_modified: wire.metadata_modified,
            modified: wire.modified,
            synced: wire.synced,
            new: wire.new,
            source: wire.source,
            version: wire.version,
            extra: wire.extra,
            unread,
        }
    }
}

impl From<MetadataFields> for Wire {
    fn from(metadata: MetadataFields) -> Self {
        let mut extra = metadata.extra;
        // a key written twice makes a `.metadata` that does not read back
        extra.retain(|key, _| !NAMED.contains(&key.as_str()) && !TIMES.contains(&key.as_str()));
        let mut unread = metadata.unread;
        let kept = unread.shift_remove(LAST_OPENED_PAGE);
        // zero is how a time that could not be read is held
        let modified = Some(metadata.last_modified).filter(|millis| *millis != 0);
        let last_modified =
            Time::written(modified, LAST_MODIFIED, &mut unread).unwrap_or(Time::Millis(0));
        let created_time = Time::written(metadata.created_time, CREATED_TIME, &mut unread);
        let last_opened = Time::written(metadata.last_opened, LAST_OPENED, &mut unread);
        Self {
            visible_name: metadata.name,
            parent: metadata.parent,
            pinned: metadata.starred,
            kind: metadata.kind,
            last_modified,
            created_time,
            last_opened,
            last_opened_page: metadata.last_opened_page.map(Value::from).or(kept),
            deleted: metadata.deleted,
            metadata_modified: metadata.metadata_modified,
            modified: metadata.modified,
            synced: metadata.synced,
            new: metadata.new,
            source: metadata.source,
            version: metadata.version,
            extra,
        }
    }
}

impl Metadata {
    /// create the `.metadata` of a new item, made now
    #[must_use]
    pub fn new_item(name: impl Into<String>, parent: Parent, kind: ItemKind) -> Self {
        Self::new_item_at(name, parent, kind, crate::now_millis())
    }

    /// create the `.metadata` of a new item, made at `now_millis`
    pub(crate) fn new_item_at(
        name: impl Into<String>,
        parent: Parent,
        kind: ItemKind,
        now_millis: u64,
    ) -> Self {
        let fields = MetadataFields {
            name: name.into(),
            parent,
            starred: false,
            kind,
            last_modified: now_millis,
            created_time: Some(now_millis),
            last_opened: (kind == ItemKind::Document).then_some(0),
            last_opened_page: (kind == ItemKind::Document).then_some(0),
            deleted: None,
            metadata_modified: None,
            modified: None,
            synced: None,
            new: None,
            source: None,
            version: None,
            extra: Map::new(),
            unread: Map::new(),
        };
        Self::from_fields(fields)
    }
}

#[cfg(test)]
mod tests {
    use super::{ItemKind, Metadata};
    use crate::entities::{ItemId, Parent};
    use crate::link::test_platform;
    use serde_json::json;

    #[test]
    fn reads_a_document() {
        let raw = r#"{
            "createdTime": "1700000000000",
            "lastModified": "1700000001000",
            "lastOpened": "1700000002000",
            "lastOpenedPage": 3,
            "parent": "",
            "pinned": false,
            "type": "DocumentType",
            "visibleName": "a book"
        }"#;
        let metadata = Metadata::parse(raw.as_bytes()).unwrap();
        assert_eq!(metadata.name(), "a book");
        assert_eq!(metadata.parent(), Parent::Root);
        assert_eq!(metadata.kind(), ItemKind::Document);
        assert_eq!(metadata.last_modified(), 1_700_000_001_000);
        assert_eq!(metadata.created_time(), Some(1_700_000_000_000));
        assert_eq!(metadata.last_opened(), Some(1_700_000_002_000));
        assert!(metadata.extra().is_empty());
    }

    #[test]
    fn a_time_that_is_not_milliseconds_is_written_back_until_it_is_set() {
        for written in [
            r#""""#,
            r#""soon""#,
            r#""007""#,
            r#""+5""#,
            r#""18446744073709551616""#,
            "17",
            "1.5",
            "true",
            "[1]",
            r#"{"at":1}"#,
        ] {
            let raw = format!(
                r#"{{"visibleName":"one","parent":"","pinned":false,"type":"DocumentType","lastModified":{written},"createdTime":{written},"lastOpened":{written}}}"#
            );
            let mut metadata = Metadata::parse(raw.as_bytes()).unwrap();
            assert_eq!(
                (
                    metadata.last_modified(),
                    metadata.created_time(),
                    metadata.last_opened()
                ),
                (0, None, None),
                "{written}"
            );
            assert_eq!(String::from_utf8(metadata.to_bytes()).unwrap(), raw);
            let again = Metadata::parse(raw.as_bytes()).unwrap();
            assert_eq!(again, metadata);

            metadata.fields_mut().last_modified = 9;
            metadata.fields_mut().created_time = Some(8);
            metadata.fields_mut().last_opened = Some(7);
            let set = String::from_utf8(metadata.to_bytes()).unwrap();
            assert_eq!(
                set,
                raw.replace(
                    &format!(r#""lastModified":{written}"#),
                    r#""lastModified":"9""#
                )
                .replace(
                    &format!(r#""createdTime":{written}"#),
                    r#""createdTime":"8""#
                )
                .replace(&format!(r#""lastOpened":{written}"#), r#""lastOpened":"7""#)
            );
        }
        let raw = r#"{"visibleName":"one","parent":"","pinned":false,"type":"CollectionType","lastModified":"0","createdTime":null}"#;
        let metadata = Metadata::parse(raw.as_bytes()).unwrap();
        assert_eq!(
            (metadata.last_modified(), metadata.created_time()),
            (0, None)
        );
        assert!(metadata.extra().is_empty());
    }

    #[test]
    fn an_extra_key_the_crate_names_is_not_written_twice() {
        let raw = r#"{"visibleName":"one","parent":"","pinned":false,"type":"DocumentType","lastModified":"1"}"#;
        let mut metadata = Metadata::parse(raw.as_bytes()).unwrap();
        metadata
            .fields_mut()
            .extra
            .insert("pinned".into(), true.into());
        metadata
            .fields_mut()
            .extra
            .insert("visibleName".into(), "two".into());
        let written = String::from_utf8(metadata.to_bytes()).unwrap();
        assert_eq!(written, raw);
        let again = Metadata::parse(written.as_bytes()).unwrap();
        assert!(!again.starred());
    }

    #[test]
    fn reads_a_folder_in_the_trash() {
        let raw = r#"{
            "lastModified": "1",
            "parent": "trash",
            "pinned": true,
            "type": "CollectionType",
            "visibleName": "gone"
        }"#;
        let metadata = Metadata::parse(raw.as_bytes()).unwrap();
        assert_eq!(metadata.parent(), Parent::Trash);
        assert!(metadata.starred());
    }

    #[test]
    fn reads_a_nested_parent() {
        let raw = r#"{
            "lastModified": "1",
            "parent": "3f2504e0-4f89-41d3-9a0c-0305e82c3301",
            "pinned": false,
            "type": "DocumentType",
            "visibleName": "nested"
        }"#;
        let metadata = Metadata::parse(raw.as_bytes()).unwrap();
        assert_eq!(
            metadata.parent(),
            Parent::Folder(ItemId::parse("3f2504e0-4f89-41d3-9a0c-0305e82c3301").unwrap()),
        );
    }

    #[test]
    fn carries_unknown_keys_through_a_round_trip() {
        let raw = r#"{
            "lastModified": "1",
            "parent": "",
            "pinned": false,
            "type": "DocumentType",
            "visibleName": "one",
            "firmwareWroteThis": {"nested": [1, 2]}
        }"#;
        let mut metadata = Metadata::parse(raw.as_bytes()).unwrap();
        assert!(metadata.extra().contains_key("firmwareWroteThis"));

        metadata.fields_mut().name = "two".to_owned();
        let round_tripped = Metadata::parse(&metadata.to_bytes()).unwrap();
        assert_eq!(round_tripped.name(), "two");
        assert_eq!(round_tripped.extra(), metadata.extra());
    }

    #[test]
    fn a_metadata_is_written_back_with_each_number_in_the_form_it_had() {
        for page in ["7", "7.0", "0"] {
            let raw = format!(
                r#"{{"visibleName":"one","parent":"","pinned":false,"type":"DocumentType","lastModified":"1700000000000","createdTime":"0","lastOpened":"1700000000001","lastOpenedPage":{page},"version":0,"later":1,"fraction":1.0}}"#
            );
            let metadata = Metadata::parse(raw.as_bytes()).unwrap();
            assert_eq!(String::from_utf8(metadata.to_bytes()).unwrap(), raw);
        }
    }

    #[test]
    fn a_last_opened_page_that_is_not_a_page_number_is_written_back() {
        for written in ["-1", "4294967296", "1.5", "\"three\""] {
            let raw = format!(
                r#"{{"lastModified":"1","lastOpenedPage":{written},"parent":"","pinned":false,"type":"DocumentType","visibleName":"one"}}"#
            );
            let mut metadata = Metadata::parse(raw.as_bytes()).unwrap();
            assert_eq!(metadata.last_opened_page(), None);
            metadata.fields_mut().name = "two".to_owned();
            let rewritten = String::from_utf8(metadata.to_bytes()).unwrap();
            assert!(
                rewritten.contains(&format!(r#""lastOpenedPage":{written}"#)),
                "{rewritten}"
            );
            let again = Metadata::parse(rewritten.as_bytes()).unwrap();
            assert_eq!(again, metadata);

            metadata.fields_mut().last_opened_page = Some(4);
            let set = String::from_utf8(metadata.to_bytes()).unwrap();
            assert_eq!(set.matches("lastOpenedPage").count(), 1);
            assert!(set.contains(r#""lastOpenedPage":4"#), "{set}");
        }
        let raw = r#"{"visibleName":"one","parent":"","pinned":false,"type":"DocumentType","lastModified":"1","lastOpenedPage":7}"#;
        let metadata = Metadata::parse(raw.as_bytes()).unwrap();
        assert_eq!(metadata.last_opened_page(), Some(7));
        assert!(metadata.extra().is_empty());
        assert_eq!(String::from_utf8(metadata.to_bytes()).unwrap(), raw);
    }

    #[test]
    fn omits_absent_optional_fields() {
        let metadata = Metadata::new_item_at("folder", Parent::Root, ItemKind::Folder, 5);
        let json = String::from_utf8(metadata.to_bytes()).unwrap();
        assert!(!json.contains("lastOpened"));
        assert!(!json.contains("deleted"));
        assert!(json.contains(r#""createdTime":"5""#));
    }

    #[test]
    fn an_extra_key_the_crate_reads_sets_its_field() {
        let mut metadata = Metadata::new_item_at("folder", Parent::Root, ItemKind::Folder, 5);
        metadata
            .set_extra("createdTime", "7".into())
            .unwrap()
            .set_extra("mine", 3.into())
            .unwrap();
        let written = String::from_utf8(metadata.to_bytes()).unwrap();
        assert!(written.contains(r#""createdTime":"7""#), "{written}");
        assert_eq!(metadata.extra()["mine"], 3, "{written}");
        assert!(
            metadata.set_extra("pinned", "yes".into()).is_err(),
            "a value of another type is refused"
        );
        assert!(
            metadata.remove_extra("visibleName").is_err(),
            "a field the file must have is not removed"
        );
        assert_eq!(
            metadata.to_bytes(),
            written.as_bytes(),
            "a refused edit changes nothing"
        );
    }

    #[test]
    fn a_time_that_is_not_milliseconds_is_dropped_once_cleared() {
        let raw = r#"{"visibleName":"one","parent":"","pinned":false,"type":"DocumentType","lastModified":"1","lastOpened":"soon"}"#;
        let mut metadata = Metadata::parse(raw.as_bytes()).unwrap();
        assert!(metadata.extra().is_empty());
        metadata.set_last_opened(None);
        let written = String::from_utf8(metadata.to_bytes()).unwrap();
        assert!(!written.contains("lastOpened"), "{written}");
    }

    #[test]
    fn a_merge_keeps_the_edits_of_the_newer_version() {
        let mut ours = Metadata::new_item_at("a", Parent::Root, ItemKind::Folder, 5);
        let mut newer = ours.clone();
        ours.set_starred(true);
        newer.set_name("b");
        ours.merge(&newer);
        let merged = ours;
        assert_eq!(merged.name(), "b");
        assert!(merged.starred());
    }

    #[test]
    fn serde_saves_the_edits_and_reads_them_back() {
        let mut metadata = Metadata::new_item_at("a", Parent::Root, ItemKind::Document, 5);
        metadata.set_name("b").set_starred(true);
        let saved = serde_json::to_string(&metadata).unwrap();
        let read: Metadata = serde_json::from_str(&saved).unwrap();
        assert_eq!(read, metadata);
        assert!(read.has_edits());
        assert_eq!(read.to_bytes(), metadata.to_bytes());
    }

    #[test]
    fn a_raw_write_of_a_named_key_and_its_setter_are_one_field_in_a_merge() {
        test_platform::set_now(100);
        let base = Metadata::new_item("base", Parent::Root, ItemKind::Document);
        let (mut ours, mut newer) = (base.clone(), base.clone());
        test_platform::set_now(150);
        ours.set_name("ours");
        test_platform::set_now(200);
        newer.set_extra("visibleName", json!("theirs")).unwrap();
        ours.merge(&newer);
        assert_eq!(ours.name(), "theirs", "the later raw write wins");

        let (mut ours, mut newer) = (base.clone(), base);
        test_platform::set_now(150);
        newer.set_name("theirs");
        test_platform::set_now(200);
        ours.set_extra("visibleName", json!("ours")).unwrap();
        ours.merge(&newer);
        assert_eq!(ours.name(), "ours", "the later raw write wins");
        assert_eq!(ours.file.edits().len(), 1, "{:?}", ours.file.edits());
    }

    #[test]
    fn a_raw_key_holding_a_slash_is_one_key_in_a_merge() {
        test_platform::set_now(100);
        let base = Metadata::new_item("base", Parent::Root, ItemKind::Document);
        let (mut ours, mut newer) = (base.clone(), base);
        test_platform::set_now(150);
        ours.set_extra("a/b", json!("ours")).unwrap();
        test_platform::set_now(200);
        newer.set_extra("a/b", json!("theirs")).unwrap();
        let overwritten = ours.merge(&newer);
        assert_eq!(ours.extra()["a/b"], "theirs");
        assert_eq!(overwritten.iter().collect::<Vec<_>>(), ["a/b"]);
    }
}
