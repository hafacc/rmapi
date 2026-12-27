//! hashes, ids, item references and the kinds of item

use crate::error::{ValidationError, ValidationErrorKind};
use crate::hash::{HASH_LEN, decode_hex, sha256, sha256_parts};
use crate::kind::{self, Kind};
use serde::{Deserialize, Deserializer, Serialize, Serializer};
use std::fmt::{self, Display, Formatter};
use std::marker::PhantomData;
use std::str::FromStr;

/// the wire value of [`Parent::Root`]
const ROOT_PARENT: &str = "";

/// the wire value of [`Parent::Trash`]
const TRASH_PARENT: &str = "trash";

/// text that is not an id
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct ParseIdError(&'static str);

impl ParseIdError {
    /// text that is not a lower-case hyphenated uuid
    const LOWER: Self = Self("a lower-case hyphenated uuid");
    /// text that is not a hyphenated uuid of either case
    const HYPHENATED: Self = Self("a hyphenated uuid");
    /// text that is not a parent
    const PARENT: Self = Self("empty, `trash` or a lower-case hyphenated uuid");
}

impl Display for ParseIdError {
    fn fmt(&self, formatter: &mut Formatter<'_>) -> fmt::Result {
        write!(formatter, "the text is not {}", self.0)
    }
}

impl std::error::Error for ParseIdError {}

/// text that is not a file hash, which [`FileHash::parse`] returns
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct ParseHashError(());

impl Display for ParseHashError {
    fn fmt(&self, formatter: &mut Formatter<'_>) -> fmt::Result {
        write!(
            formatter,
            "the text is not a {HASH_LEN}-character lower-case hex hash"
        )
    }
}

impl std::error::Error for ParseHashError {}

/// the SHA-256 of a blob's contents, which is also its address in the cloud
#[derive(Clone, Copy, PartialEq, Eq, Hash, PartialOrd, Ord)]
pub struct FileHash([u8; 32]);

/// the hash as the hex it is known by, as `FileHash("2d71...")`
impl fmt::Debug for FileHash {
    fn fmt(&self, formatter: &mut Formatter<'_>) -> fmt::Result {
        formatter
            .debug_tuple("FileHash")
            .field(&const_hex::Buffer::<32>::new().format(&self.0))
            .finish()
    }
}

impl FileHash {
    /// parse a 64-character lower-case hex digest
    ///
    /// # Errors
    /// [`ParseHashError`] if `hex` is not one.
    pub fn parse(hex: &str) -> Result<Self, ParseHashError> {
        Self::from_hex(hex).ok_or(ParseHashError(()))
    }

    /// the hash the account sent as `hex`
    pub(crate) fn sent(hex: &str) -> Result<Self, ValidationError> {
        Self::from_hex(hex).ok_or_else(|| {
            ValidationError::new(ValidationErrorKind::NotAHash {
                text: hex.to_owned(),
            })
        })
    }

    /// the hash `hex` spells, if it is a 64-character lower-case hex digest
    pub(crate) fn from_hex(hex: &str) -> Option<Self> {
        let mut digest = [0u8; 32];
        (hex.len() == HASH_LEN && decode_hex(hex.as_bytes(), &mut digest)).then_some(Self(digest))
    }

    /// append the digest to `out` as lower-case hex
    pub(crate) fn push_hex(self, out: &mut Vec<u8>) {
        out.extend_from_slice(const_hex::Buffer::<32>::new().format(&self.0).as_bytes());
    }

    /// the raw digest
    #[must_use]
    pub const fn as_bytes(&self) -> &[u8; 32] {
        &self.0
    }

    /// the hash of a SHA-256 digest computed elsewhere
    #[must_use]
    pub const fn from_bytes(digest: [u8; 32]) -> Self {
        Self(digest)
    }

    /// the hash of `bytes`
    #[must_use]
    pub fn of(bytes: &[u8]) -> Self {
        Self(sha256(bytes))
    }

    /// the address of a schema 3 index of `children`, the digest of their digests end to end
    pub(crate) fn of_child_hashes<'hash>(children: impl IntoIterator<Item = &'hash Self>) -> Self {
        Self(sha256_parts(children.into_iter().map(|hash| &hash.0[..])))
    }
}

impl Display for FileHash {
    fn fmt(&self, formatter: &mut Formatter<'_>) -> fmt::Result {
        formatter.write_str(const_hex::Buffer::<32>::new().format(&self.0))
    }
}

impl FromStr for FileHash {
    type Err = ParseHashError;

    fn from_str(text: &str) -> Result<Self, Self::Err> {
        Self::parse(text)
    }
}

impl Serialize for FileHash {
    fn serialize<S: Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        serializer.serialize_str(const_hex::Buffer::<32>::new().format(&self.0))
    }
}

impl<'de> Deserialize<'de> for FileHash {
    fn deserialize<D: Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
        deserializer.deserialize_str(IdVisitor(
            "a 64-character lower-case hex digest",
            Self::from_hex,
        ))
    }
}

/// write what every uuid id has, which is its bytes and its text through the standard traits
macro_rules! uuid_id {
    ($name:ident) => {
        impl $name {
            /// the uuid's sixteen bytes
            #[must_use]
            pub const fn as_bytes(&self) -> &[u8; 16] {
                self.0.as_bytes()
            }

            /// the id of the sixteen bytes of a uuid
            #[must_use]
            pub const fn from_bytes(bytes: [u8; 16]) -> Self {
                Self(uuid::Uuid::from_bytes(bytes))
            }
        }

        impl fmt::Debug for $name {
            fn fmt(&self, formatter: &mut Formatter<'_>) -> fmt::Result {
                let mut buffer = uuid::Uuid::encode_buffer();
                let text: &str = self.0.hyphenated().encode_lower(&mut buffer);
                formatter
                    .debug_tuple(stringify!($name))
                    .field(&text)
                    .finish()
            }
        }

        impl Display for $name {
            fn fmt(&self, formatter: &mut Formatter<'_>) -> fmt::Result {
                Display::fmt(&self.0.hyphenated(), formatter)
            }
        }

        impl FromStr for $name {
            type Err = ParseIdError;

            fn from_str(text: &str) -> Result<Self, Self::Err> {
                Self::parse(text)
            }
        }
    };
}

uuid_id!(ItemId);
uuid_id!(PageId);
uuid_id!(InstallId);

/// the stable id of an item, a uuid
#[derive(Clone, Copy, PartialEq, Eq, Hash, PartialOrd, Ord)]
pub struct ItemId(uuid::Uuid);

/// the length of a uuid's text
const UUID_LEN: usize = uuid::fmt::Hyphenated::LENGTH;

impl ItemId {
    /// parse a lower-case hyphenated uuid
    ///
    /// # Errors
    /// [`ParseIdError`] if `text` is not one.
    pub fn parse(text: &str) -> Result<Self, ParseIdError> {
        Self::from_text(text).ok_or(ParseIdError::LOWER)
    }

    /// the nil uuid, which a file read back from saved state holds until the item it is
    /// listed under gives it that item's id
    #[cfg(feature = "library")]
    pub(crate) const fn unlisted() -> Self {
        Self(uuid::Uuid::nil())
    }

    /// the id the account sent as `text`
    pub(crate) fn sent(text: &str) -> Result<Self, ValidationError> {
        Self::from_text(text).ok_or_else(|| {
            ValidationError::new(ValidationErrorKind::NotAUuid {
                text: text.to_owned(),
            })
        })
    }

    /// the id `text` spells, if it is a lower-case hyphenated uuid
    pub(crate) fn from_text(text: &str) -> Option<Self> {
        let uuid = uuid::Uuid::try_parse(text).ok()?;
        let id = Self(uuid);
        (id.text().as_str() == text).then_some(id)
    }

    /// the uuid as text
    #[must_use]
    pub(crate) fn text(&self) -> IdText {
        let mut bytes = [0u8; UUID_LEN];
        self.0.hyphenated().encode_lower(&mut bytes);
        IdText {
            bytes,
            len: UUID_LEN,
        }
    }

    /// create an id from [`fill_random`](crate::fill_random)
    #[must_use]
    pub fn mint() -> Self {
        let mut bytes = [0u8; 16];
        crate::fill_random(&mut bytes);
        Self(uuid::Builder::from_random_bytes(bytes).into_uuid())
    }
}

/// the id a program edits pages as; a page lists each one that edited it in its author table
#[derive(Clone, Copy, PartialEq, Eq, Hash, PartialOrd, Ord)]
#[repr(transparent)]
pub struct InstallId(uuid::Uuid);

/// the namespace install ids are hashed in, which spells `rmapi install id`
const INSTALL_NAMESPACE: uuid::Uuid = uuid::Uuid::from_bytes(*b"rmapi install id");
/// the namespace the install ids of the libraries earlier versions saved are hashed in
#[cfg(feature = "library")]
const LIBRARY_NAMESPACE: uuid::Uuid = uuid::Uuid::from_bytes(*b"rmapi library id");

impl InstallId {
    /// parse a uuid in its hyphenated form
    ///
    /// # Errors
    /// [`ParseIdError`] if `text` is not one.
    pub fn parse(text: &str) -> Result<Self, ParseIdError> {
        Self::from_text(text).ok_or(ParseIdError::HYPHENATED)
    }

    /// create an id from [`fill_random`](crate::fill_random)
    #[must_use]
    pub fn mint() -> Self {
        Self(ItemId::mint().0)
    }

    /// the id `text` spells, if it is a lower-case hyphenated uuid
    pub(crate) fn from_lower_text(text: &str) -> Option<Self> {
        ItemId::from_text(text).map(|id| Self(id.0))
    }

    /// the id `text` spells, if it is a hyphenated uuid
    fn from_text(text: &str) -> Option<Self> {
        // of the forms the uuid crate reads, only the hyphenated one is this long
        let hyphenated = (text.len() == UUID_LEN).then_some(text)?;
        uuid::Uuid::try_parse(hyphenated).ok().map(Self)
    }

    /// the id of the client named by the hash `name` on the device `device`
    pub(crate) fn derive(device: &crate::auth::DeviceId, name: &[u8; 32]) -> Self {
        Self::derive_in(INSTALL_NAMESPACE, device, name)
    }

    /// the id an earlier version's library of the client named by the hash `name` on `device`
    /// made its edits as
    #[cfg(feature = "library")]
    pub(crate) fn derive_library(device: &crate::auth::DeviceId, name: &[u8; 32]) -> Self {
        Self::derive_in(LIBRARY_NAMESPACE, device, name)
    }

    /// the id hashed in `namespace` from `device` and the hash `name`
    fn derive_in(namespace: uuid::Uuid, device: &crate::auth::DeviceId, name: &[u8; 32]) -> Self {
        let device = device.as_str().as_bytes();
        // the length keeps a device id from running into the name
        let length = u64::try_from(device.len())
            .unwrap_or(u64::MAX)
            .to_le_bytes();
        let digest = sha256_parts([
            namespace.as_bytes().as_slice(),
            length.as_slice(),
            device,
            name.as_slice(),
        ]);
        let mut bytes = [0u8; 16];
        bytes.copy_from_slice(digest.first_chunk::<16>().unwrap_or(&[0; 16]));
        Self(uuid::Builder::from_custom_bytes(bytes).into_uuid())
    }

    /// an install named for a test, the same for the same name
    #[cfg(all(test, feature = "page"))]
    pub(crate) fn named(name: &str) -> Self {
        let digest = sha256(name.as_bytes());
        let mut bytes = [0u8; 16];
        bytes.copy_from_slice(&digest[..16]);
        Self(uuid::Builder::from_random_bytes(bytes).into_uuid())
    }
}

// as text in json and as its sixteen bytes in a binary format, as every uuid id is
impl Serialize for InstallId {
    fn serialize<S: Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        if serializer.is_human_readable() {
            serializer.collect_str(self)
        } else {
            self.as_bytes().serialize(serializer)
        }
    }
}

impl<'de> Deserialize<'de> for InstallId {
    fn deserialize<D: Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
        if deserializer.is_human_readable() {
            deserializer.deserialize_str(IdVisitor("a hyphenated uuid", Self::from_text))
        } else {
            <[u8; 16]>::deserialize(deserializer).map(Self::from_bytes)
        }
    }
}

/// a page's id within its document, a uuid, as its `.content` lists it
#[derive(Clone, Copy, PartialEq, Eq, Hash, PartialOrd, Ord)]
pub struct PageId(uuid::Uuid);

impl PageId {
    /// parse a lower-case hyphenated uuid
    ///
    /// # Errors
    /// [`ParseIdError`] if `text` is not one.
    pub fn parse(text: &str) -> Result<Self, ParseIdError> {
        Self::from_text(text).ok_or(ParseIdError::LOWER)
    }

    /// the id `text` spells, if it is a lower-case hyphenated uuid
    pub(crate) fn from_text(text: &str) -> Option<Self> {
        ItemId::from_text(text).map(|id| Self(id.0))
    }

    /// create an id from [`fill_random`](crate::fill_random)
    #[must_use]
    pub fn mint() -> Self {
        Self(ItemId::mint().0)
    }

    /// a random id made of `bytes`
    #[cfg(feature = "client")]
    pub(crate) const fn from_random_bytes(bytes: [u8; 16]) -> Self {
        Self(uuid::Builder::from_random_bytes(bytes).into_uuid())
    }

    /// the uuid as text
    #[must_use]
    pub(crate) fn text(&self) -> IdText {
        ItemId(self.0).text()
    }

    /// a page named for a test, the same for the same name and ordered as short names are
    #[cfg(test)]
    pub(crate) fn named(name: &str) -> Self {
        let mut bytes = [0u8; 16];
        if name.len() <= bytes.len() {
            for (slot, byte) in bytes.iter_mut().zip(name.as_bytes()) {
                *slot = *byte;
            }
        } else {
            bytes.copy_from_slice(&sha256(name.as_bytes())[..16]);
        }
        Self(uuid::Uuid::from_bytes(bytes))
    }
}

// as text in json and as its sixteen bytes in a binary format, as every uuid id is
impl Serialize for PageId {
    fn serialize<S: Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        if serializer.is_human_readable() {
            serializer.serialize_str(&self.text())
        } else {
            self.as_bytes().serialize(serializer)
        }
    }
}

impl<'de> Deserialize<'de> for PageId {
    fn deserialize<D: Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
        if deserializer.is_human_readable() {
            deserializer.deserialize_str(IdVisitor(
                "a page id that is a lower-case uuid",
                Self::from_text,
            ))
        } else {
            <[u8; 16]>::deserialize(deserializer).map(Self::from_bytes)
        }
    }
}

/// a test's name for a page stands for [`PageId::named`]
#[cfg(test)]
impl PartialEq<&str> for PageId {
    fn eq(&self, other: &&str) -> bool {
        *self == Self::named(other)
    }
}

/// a visitor that reads an id from borrowed text
struct IdVisitor<T>(&'static str, fn(&str) -> Option<T>);

impl<T> serde::de::Visitor<'_> for IdVisitor<T> {
    type Value = T;

    fn expecting(&self, formatter: &mut Formatter<'_>) -> fmt::Result {
        formatter.write_str(self.0)
    }

    fn visit_str<E: serde::de::Error>(self, text: &str) -> Result<T, E> {
        (self.1)(text).ok_or_else(|| E::invalid_value(serde::de::Unexpected::Str(text), &self))
    }
}

/// an item id as text, held inline
#[derive(Clone, Copy)]
pub(crate) struct IdText {
    bytes: [u8; UUID_LEN],
    len: usize,
}

impl IdText {
    fn of(text: &str) -> Self {
        let mut bytes = [0u8; UUID_LEN];
        let len = text.len().min(UUID_LEN);
        for (slot, byte) in bytes.iter_mut().zip(text.as_bytes()) {
            *slot = *byte;
        }
        Self { bytes, len }
    }

    /// the text
    #[must_use]
    pub(crate) fn as_str(&self) -> &str {
        // only ever ascii, so the fallback is never taken
        let text = self.bytes.get(..self.len).unwrap_or_default();
        std::str::from_utf8(text).unwrap_or_default()
    }
}

impl std::ops::Deref for IdText {
    type Target = str;

    fn deref(&self) -> &str {
        self.as_str()
    }
}

impl AsRef<str> for IdText {
    fn as_ref(&self) -> &str {
        self.as_str()
    }
}

impl Display for IdText {
    fn fmt(&self, formatter: &mut Formatter<'_>) -> fmt::Result {
        formatter.write_str(self.as_str())
    }
}

impl fmt::Debug for IdText {
    fn fmt(&self, formatter: &mut Formatter<'_>) -> fmt::Result {
        fmt::Debug::fmt(self.as_str(), formatter)
    }
}

impl PartialEq<str> for IdText {
    fn eq(&self, other: &str) -> bool {
        self.as_str() == other
    }
}

impl PartialEq<&str> for IdText {
    fn eq(&self, other: &&str) -> bool {
        self.as_str() == *other
    }
}

// as text in json and as its sixteen bytes in a binary format, as every uuid id is
impl Serialize for ItemId {
    fn serialize<S: Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        if serializer.is_human_readable() {
            serializer.serialize_str(&self.text())
        } else {
            self.as_bytes().serialize(serializer)
        }
    }
}

impl<'de> Deserialize<'de> for ItemId {
    fn deserialize<D: Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
        if deserializer.is_human_readable() {
            deserializer.deserialize_str(IdVisitor("a lower-case uuid", Self::from_text))
        } else {
            <[u8; 16]>::deserialize(deserializer).map(Self::from_bytes)
        }
    }
}

/// a reference to an item at one state, `{"id": ..., "hash": ...}` with serde
///
/// `K` is the [`kind`](crate::kind) the item is known to be, which the calls for one kind
/// take: a document's reference is an `ItemRef<kind::Document>`, which [`DocumentRef`] is
/// the short name for, as [`FolderRef`] and [`TemplateRef`] are for folders and templates.
/// A reference of a known kind comes from a listing, a create or `Client::check_kind`,
/// and turns into one of [`kind::Any`] with [`untyped`](Self::untyped). Only a reference of
/// [`kind::Any`] is read back with serde.
#[derive(Clone, Copy)]
pub struct ItemRef<K: Kind = kind::Any> {
    id: ItemId,
    hash: FileHash,
    kind: PhantomData<fn() -> K>,
}

/// a reference to a document, an [`ItemRef`] of [`kind::Document`]
pub type DocumentRef = ItemRef<kind::Document>;

/// a reference to a folder, an [`ItemRef`] of [`kind::Folder`]
pub type FolderRef = ItemRef<kind::Folder>;

/// a reference to a template, an [`ItemRef`] of [`kind::Template`]
pub type TemplateRef = ItemRef<kind::Template>;

impl ItemRef {
    /// create a reference from an id and a hash
    #[must_use]
    pub const fn new(id: ItemId, hash: FileHash) -> Self {
        Self::assume(id, hash)
    }
}

impl<K: Kind> ItemRef<K> {
    /// a reference of kind `K`, for an item known to be of it
    pub(crate) const fn assume(id: ItemId, hash: FileHash) -> Self {
        Self {
            id,
            hash,
            kind: PhantomData,
        }
    }

    /// `item`, known to be of kind `K`
    #[cfg(feature = "client")]
    pub(crate) const fn assume_of(item: ItemRef) -> Self {
        Self::assume(item.id, item.hash)
    }

    /// a reference of kind `K` from the id and hash of one that a listing, a create or
    /// `Client::check_kind` gave, for a language binding to carry it as text
    #[cfg(feature = "bindings")]
    #[must_use]
    pub const fn from_raw(id: ItemId, hash: FileHash) -> Self {
        Self::assume(id, hash)
    }

    /// the item's stable id
    #[must_use]
    pub const fn id(&self) -> ItemId {
        self.id
    }

    /// the hash of the item's state
    #[must_use]
    #[expect(
        clippy::same_name_method,
        reason = "the reference's hash is what callers name it, and `Hash::hash` takes a hasher"
    )]
    pub const fn hash(&self) -> FileHash {
        self.hash
    }

    /// the reference, with its kind no longer known
    #[must_use]
    pub const fn untyped(self) -> ItemRef {
        ItemRef::assume(self.id, self.hash)
    }
}

impl<K: Kind> PartialEq for ItemRef<K> {
    fn eq(&self, other: &Self) -> bool {
        (self.id, self.hash) == (other.id, other.hash)
    }
}

impl<K: Kind> Eq for ItemRef<K> {}

impl<K: Kind> std::hash::Hash for ItemRef<K> {
    fn hash<H: std::hash::Hasher>(&self, state: &mut H) {
        (self.id, self.hash).hash(state);
    }
}

impl<K: Kind> fmt::Debug for ItemRef<K> {
    fn fmt(&self, formatter: &mut Formatter<'_>) -> fmt::Result {
        formatter
            .debug_struct("ItemRef")
            .field("id", &self.id)
            .field("hash", &self.hash)
            .finish()
    }
}

impl From<DocumentRef> for ItemRef {
    fn from(item: DocumentRef) -> Self {
        item.untyped()
    }
}

impl From<FolderRef> for ItemRef {
    fn from(item: FolderRef) -> Self {
        item.untyped()
    }
}

impl From<TemplateRef> for ItemRef {
    fn from(item: TemplateRef) -> Self {
        item.untyped()
    }
}

/// an item reference as serde writes it
#[derive(Serialize, Deserialize)]
struct WireRef {
    id: ItemId,
    hash: FileHash,
}

impl<K: Kind> Serialize for ItemRef<K> {
    fn serialize<S: Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        WireRef {
            id: self.id,
            hash: self.hash,
        }
        .serialize(serializer)
    }
}

impl<'de> Deserialize<'de> for ItemRef {
    fn deserialize<D: Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
        let WireRef { id, hash } = WireRef::deserialize(deserializer)?;
        Ok(Self::new(id, hash))
    }
}

/// a reference to an item of a known kind
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
#[non_exhaustive]
pub enum TypedRef {
    /// a document
    Document(DocumentRef),
    /// a folder
    Folder(FolderRef),
    /// a template
    Template(TemplateRef),
}

impl TypedRef {
    /// the reference, with its kind no longer known
    #[must_use]
    pub const fn untyped(self) -> ItemRef {
        match self {
            Self::Document(item) => item.untyped(),
            Self::Folder(item) => item.untyped(),
            Self::Template(item) => item.untyped(),
        }
    }

    /// the item's stable id
    #[must_use]
    pub const fn id(&self) -> ItemId {
        self.untyped().id()
    }

    /// the hash of the item's state
    #[must_use]
    #[expect(
        clippy::same_name_method,
        reason = "the reference's hash is what callers name it, and `Hash::hash` takes a hasher"
    )]
    pub const fn hash(&self) -> FileHash {
        self.untyped().hash()
    }

    /// the item's kind
    #[must_use]
    pub const fn kind(&self) -> ItemKind {
        match self {
            Self::Document(_) => ItemKind::Document,
            Self::Folder(_) => ItemKind::Folder,
            Self::Template(_) => ItemKind::Template,
        }
    }
}

impl From<TypedRef> for ItemRef {
    fn from(item: TypedRef) -> Self {
        item.untyped()
    }
}

/// where an item lives
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, PartialOrd, Ord, Default)]
pub enum Parent {
    /// the top level of the account
    #[default]
    Root,
    /// the trash
    Trash,
    /// a user-created folder
    Folder(ItemId),
}

impl Parent {
    /// parse a parent, which the cloud stores as the empty string, `trash` or a folder's id
    ///
    /// # Errors
    /// [`ParseIdError`] if `text` is none of them.
    pub fn parse(text: &str) -> Result<Self, ParseIdError> {
        Self::from_wire(text).ok_or(ParseIdError::PARENT)
    }

    /// the value the cloud stores for this parent
    #[must_use]
    pub(crate) fn as_wire(&self) -> IdText {
        match self {
            Self::Root => IdText::of(ROOT_PARENT),
            Self::Trash => IdText::of(TRASH_PARENT),
            Self::Folder(id) => id.text(),
        }
    }

    /// parse the cloud's value for a parent
    fn from_wire(wire: &str) -> Option<Self> {
        match wire {
            ROOT_PARENT => Some(Self::Root),
            TRASH_PARENT => Some(Self::Trash),
            id => ItemId::from_text(id).map(Parent::Folder),
        }
    }
}

impl From<ItemId> for Parent {
    fn from(folder: ItemId) -> Self {
        Self::Folder(folder)
    }
}

impl FromStr for Parent {
    type Err = ParseIdError;

    fn from_str(text: &str) -> Result<Self, Self::Err> {
        Self::parse(text)
    }
}

impl Display for Parent {
    fn fmt(&self, formatter: &mut Formatter<'_>) -> fmt::Result {
        formatter.write_str(&self.as_wire())
    }
}

impl Serialize for Parent {
    fn serialize<S: Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        serializer.serialize_str(&self.as_wire())
    }
}

impl<'de> Deserialize<'de> for Parent {
    fn deserialize<D: Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
        deserializer.deserialize_str(IdVisitor(
            "an empty text, `trash` or a lower-case uuid",
            Self::from_wire,
        ))
    }
}

/// the kind of item a `.metadata` describes
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[non_exhaustive]
pub enum ItemKind {
    /// a folder
    #[serde(rename = "CollectionType")]
    Folder,
    /// a document, which is an epub, a pdf or a notebook
    #[serde(rename = "DocumentType")]
    Document,
    /// a template
    #[serde(rename = "TemplateType")]
    Template,
}

/// the kind of a document
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
#[non_exhaustive]
pub enum DocumentKind {
    /// an epub
    Epub,
    /// a pdf
    Pdf,
    /// a notebook drawn on the device, which has no source document
    Notebook,
}

impl DocumentKind {
    /// the extension a document of this kind is stored under
    #[must_use]
    pub const fn extension(self) -> &'static str {
        match self {
            Self::Epub => "epub",
            Self::Pdf => "pdf",
            Self::Notebook => "notebook",
        }
    }
}

/// the body of a new document, which says what kind of file it is
#[derive(Debug)]
pub enum DocumentBody<'body, B> {
    /// a body a `store_body` call put in the platform's store, of the kind it found
    Stored(StoredBody),
    /// a body the caller hands in
    Given {
        /// the body
        body: &'body B,
        /// what kind of file it is
        kind: BodyKind,
    },
}

impl<B> Clone for DocumentBody<'_, B> {
    fn clone(&self) -> Self {
        *self
    }
}

impl<B> Copy for DocumentBody<'_, B> {}

impl<B> DocumentBody<'_, B> {
    /// what kind of file the body is
    #[must_use]
    pub const fn kind(&self) -> BodyKind {
        match self {
            Self::Stored(stored) => stored.kind,
            Self::Given { kind, .. } => *kind,
        }
    }
}

#[cfg(feature = "client")]
impl<'body, B> DocumentBody<'body, B> {
    /// the body as the platform is handed it
    pub(crate) const fn to_body(self) -> crate::platform::Body<'body, B> {
        match self {
            Self::Stored(stored) => crate::platform::Body::Stored(stored.hash),
            Self::Given { body, .. } => crate::platform::Body::Given(body),
        }
    }
}

/// a pdf or epub a `store_body` call put in the platform's store, with the kind it is
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub struct StoredBody {
    hash: FileHash,
    kind: BodyKind,
    size: u64,
}

impl StoredBody {
    /// a body of `kind` and `size` bytes the store holds under `hash`
    #[cfg(feature = "client")]
    pub(crate) const fn new(kind: BodyKind, hash: FileHash, size: u64) -> Self {
        Self { hash, kind, size }
    }

    /// its SHA-256, which the store holds it under
    #[must_use]
    pub const fn sha256(&self) -> FileHash {
        self.hash
    }

    /// what kind of file it is
    #[must_use]
    pub const fn kind(&self) -> BodyKind {
        self.kind
    }

    /// its size in bytes
    #[must_use]
    pub const fn size(&self) -> u64 {
        self.size
    }
}

/// where an item is created or moved to: the root, the trash or a folder
///
/// A folder's [`ItemRef`] converts into one, so `create_folder`, `create_document`, `move_to`
/// and `move_many` take `folder` as well as `Destination::Root`.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Default)]
pub enum Destination {
    /// the top level of the account
    #[default]
    Root,
    /// the trash
    Trash,
    /// a folder
    Folder(FolderRef),
}

impl From<FolderRef> for Destination {
    fn from(folder: FolderRef) -> Self {
        Self::Folder(folder)
    }
}

impl From<Destination> for Parent {
    fn from(destination: Destination) -> Self {
        match destination {
            Destination::Root => Self::Root,
            Destination::Trash => Self::Trash,
            Destination::Folder(folder) => Self::Folder(folder.id()),
        }
    }
}

/// one of a document's bodies
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
#[non_exhaustive]
pub enum BodyKind {
    /// its pdf, either the source or what the tablet rendered an epub into
    Pdf,
    /// its epub
    Epub,
}

impl BodyKind {
    /// the extension the body is stored under
    #[must_use]
    pub const fn extension(self) -> &'static str {
        match self {
            Self::Pdf => "pdf",
            Self::Epub => "epub",
        }
    }

    /// the content type the ingestion endpoint expects for it
    #[must_use]
    pub const fn mime(self) -> &'static str {
        match self {
            Self::Pdf => "application/pdf",
            Self::Epub => "application/epub+zip",
        }
    }
}

impl From<BodyKind> for DocumentKind {
    fn from(kind: BodyKind) -> Self {
        match kind {
            BodyKind::Pdf => Self::Pdf,
            BodyKind::Epub => Self::Epub,
        }
    }
}

/// one of the files the account lists for an item
#[derive(Debug, Clone, PartialEq, Eq, Hash)]
#[non_exhaustive]
pub struct ItemFile {
    /// the item it is a file of
    pub id: ItemId,
    /// which of the item's files it is
    pub name: crate::files::FileName,
    /// its hash
    pub hash: FileHash,
    /// its size in bytes
    pub size: u64,
}

impl ItemFile {
    /// file `name` of the item `id`, at `hash`, `size` bytes long
    #[must_use]
    pub const fn new(id: ItemId, name: crate::files::FileName, hash: FileHash, size: u64) -> Self {
        Self {
            id,
            name,
            hash,
            size,
        }
    }
}

#[cfg(test)]
mod tests {
    use super::{FileHash, ItemId, Parent};
    use crate::error::ValidationErrorKind;

    #[test]
    fn an_install_id_is_a_hyphenated_uuid_and_nothing_else() {
        use super::InstallId;
        let text = "0f1e2d3c-4b5a-4968-8778-695a4b3c2d1e";
        let install = InstallId::parse(text).unwrap();
        assert_eq!(install.to_string(), text);
        assert_eq!(InstallId::parse(&text.to_uppercase()).unwrap(), install);
        assert_eq!(
            serde_json::from_str::<InstallId>(&format!("\"{text}\"")).unwrap(),
            install
        );
        for other in [
            "",
            "this one",
            "0f1e2d3c4b5a49688778695a4b3c2d1e",
            "{0f1e2d3c-4b5a-4968-8778-695a4b3c2d1e}",
            "urn:uuid:0f1e2d3c-4b5a-4968-8778-695a4b3c2d1e",
            " 0f1e2d3c-4b5a-4968-8778-695a4b3c2d1e",
            "0f1e2d3c-4b5a-4968-8778-695a4b3c2d1g",
        ] {
            assert!(InstallId::parse(other).is_err(), "{other:?}");
            assert!(serde_json::from_str::<InstallId>(&format!("\"{other}\"")).is_err());
        }
    }

    #[cfg(feature = "page")]
    #[test]
    fn every_uuid_id_is_its_sixteen_bytes_in_a_binary_format() {
        use super::{InstallId, PageId};
        let text = "3f2504e0-4f89-41d3-9a0c-0305e82c3301";
        let item = ItemId::parse(text).unwrap();
        let page = PageId::parse(text).unwrap();
        let install = InstallId::parse(text).unwrap();
        let written = [
            postcard::to_allocvec(&item).unwrap(),
            postcard::to_allocvec(&page).unwrap(),
            postcard::to_allocvec(&install).unwrap(),
        ];
        assert!(written.iter().all(|bytes| bytes.len() == 16), "{written:?}");
        assert_eq!(postcard::from_bytes::<ItemId>(&written[0]).unwrap(), item);
        assert_eq!(
            postcard::from_bytes::<InstallId>(&written[2]).unwrap(),
            install
        );
    }

    #[test]
    fn rejects_bad_hashes_and_ids() {
        assert_eq!(
            FileHash::parse("nope").unwrap_err().to_string(),
            "the text is not a 64-character lower-case hex hash"
        );
        assert!(matches!(
            FileHash::sent("nope").unwrap_err().kind(),
            ValidationErrorKind::NotAHash { text } if text == "nope"
        ));
        assert!(FileHash::parse(&"A".repeat(64)).is_err());
        for (position, bad) in [(0, 'g'), (31, 'G'), (63, ':'), (63, 'é')] {
            let mut text = "0".repeat(64);
            text.replace_range(position..=position, &bad.to_string());
            assert!(FileHash::parse(&text).is_err(), "{text}");
        }
        let hex = "0123456789abcdef".repeat(4);
        assert_eq!(FileHash::parse(&hex).unwrap().to_string(), hex);
        assert_eq!(
            ItemId::parse("nope").unwrap_err().to_string(),
            "the text is not a lower-case hyphenated uuid"
        );
        assert_eq!(
            "nope".parse::<Parent>().unwrap_err().to_string(),
            "the text is not empty, `trash` or a lower-case hyphenated uuid"
        );
        let upper = "3F2504E0-4F89-41D3-9A0C-0305E82C3301";
        assert_eq!(
            ItemId::parse(upper).unwrap_err().to_string(),
            "the text is not a lower-case hyphenated uuid"
        );
        assert!(super::InstallId::parse(upper).is_ok());
        assert_eq!(
            super::InstallId::parse("nope").unwrap_err().to_string(),
            "the text is not a hyphenated uuid"
        );
        let hash = FileHash::parse(&"0123456789abcdef".repeat(4)).unwrap();
        assert_eq!(
            format!("{hash:?}"),
            format!("FileHash(\"{}\")", "0123456789abcdef".repeat(4))
        );
        assert!(matches!(
            ItemId::sent("nope").unwrap_err().kind(),
            ValidationErrorKind::NotAUuid { text } if text == "nope"
        ));
        assert!(ItemId::parse("3f2504e0-4f89-41d3-9a0c-0305e82c3301").is_ok());
    }

    #[test]
    fn an_item_id_reads_writes_and_orders_as_its_text() {
        let texts = [
            "00000000-0000-4000-8000-000000000000",
            "3f2504e0-4f89-41d3-9a0c-0305e82c3301",
            "3f2504e0-4f89-41d3-9a0c-0305e82c33ff",
            "a0000000-0000-4000-8000-000000000000",
            "ffffffff-ffff-4fff-bfff-ffffffffffff",
        ];
        let ids: Vec<ItemId> = texts.iter().map(|text| text.parse().unwrap()).collect();
        for (id, text) in ids.iter().zip(texts) {
            assert_eq!(id.to_string(), text);
            assert_eq!(id.text(), text);
            assert_eq!(serde_json::to_string(id).unwrap(), format!("\"{text}\""));
            assert_eq!(
                serde_json::from_str::<ItemId>(&format!("\"{text}\"")).unwrap(),
                *id
            );
            assert_eq!(format!("{id:?}"), format!("ItemId(\"{text}\")"));
        }
        assert!(ids.is_sorted(), "ordered as the text is");
        for bad in [
            "3F2504E0-4f89-41d3-9a0c-0305e82c3301",
            "3f2504e0-4f89-41d3-9a0c-0305e82c330",
            "3f2504e0-4f89-41d3-9a0c-0305e82c33011",
            "3f2504e04f8941d39a0c0305e82c3301",
            "{3f2504e0-4f89-41d3-9a0c-0305e82c3301}",
            "3f2504e0-4f89-41d3-9a0c-0305e82c330g",
        ] {
            assert!(bad.parse::<ItemId>().is_err(), "{bad}");
            assert!(serde_json::from_str::<ItemId>(&format!("\"{bad}\"")).is_err());
        }
    }

    #[test]
    fn ids_convert_from_and_to_text() {
        use super::{InstallId, PageId};
        let text = "0f1e2d3c-4b5a-4968-8778-695a4b3c2d1e";
        let install: InstallId = text.parse().unwrap();
        assert_eq!(install.to_string(), text);
        assert_eq!(install.as_bytes()[0], 0x0f);
        assert_eq!(InstallId::from_bytes(*install.as_bytes()), install);
        assert!("nope".parse::<InstallId>().is_err());
        let page: PageId = text.parse().unwrap();
        assert_eq!(page.to_string(), text);
        assert_eq!(PageId::from_bytes(*page.as_bytes()), page);
        assert_eq!(serde_json::to_string(&page).unwrap(), format!("\"{text}\""));
        for bad in ["p0", "", &text.to_uppercase(), &text.replace('-', "")] {
            assert!(PageId::parse(bad).is_err(), "{bad}");
            let read = serde_json::from_str::<PageId>(&format!("\"{bad}\""));
            assert!(
                read.unwrap_err()
                    .to_string()
                    .contains("a page id that is a lower-case uuid"),
                "{bad}"
            );
        }
        assert!(PageId::named("p0") < PageId::named("p1"));
        assert_eq!(PageId::named("p0"), "p0");
        let folder = ItemId::parse("3f2504e0-4f89-41d3-9a0c-0305e82c3301").unwrap();
        assert_eq!(Parent::from(folder), Parent::Folder(folder));
        assert_eq!(Parent::parse("").unwrap(), Parent::Root);
        assert_eq!(Parent::parse("trash").unwrap(), Parent::Trash);
        assert_eq!(
            Parent::parse(&folder.to_string()).unwrap(),
            Parent::Folder(folder)
        );
        assert!(Parent::parse("bogus").is_err());
    }

    #[test]
    fn round_trips_parents() {
        for parent in [
            Parent::Root,
            Parent::Trash,
            Parent::Folder(ItemId::parse("3f2504e0-4f89-41d3-9a0c-0305e82c3301").unwrap()),
        ] {
            assert_eq!(Parent::from_wire(&parent.as_wire()).unwrap(), parent);
        }
        assert!(Parent::from_wire("bogus").is_none());
    }
}
