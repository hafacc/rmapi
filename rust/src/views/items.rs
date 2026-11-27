//! the account's items with their `.metadata`, and their `.content` when it was read,
//! buffer kind 4
//!
//! The buffer holds what [`Client::list_items`](crate::Client::list_items) or
//! [`Client::list_items_with_content`](crate::Client::list_items_with_content) returns.
//!
//! ```text
//! header   0  preamble, kind 4
//!          8  u32  how many items
//!         12  u32  zero
//! items   16  152 bytes each, in listing order
//! ```
//!
//! An item:
//!
//! ```text
//!   0  item id  the item
//!  16  hash     the hash of the item at the state listed
//!  48  item id  the folder it is in, when its parent kind is 2
//!  64  text     visibleName
//!  72  u64      lastModified, in epoch milliseconds
//!  80  u64      createdTime, when flag 1 is set
//!  88  u64      lastOpened, when flag 2 is set
//!  96  text     source, or no text
//! 104  text     the metadata keys the core does not model, as a JSON object, or no text
//!               when there are none
//! 112  text     its .content, as JSON, or no text when the listing did not read it
//! 120  f64      lastOpenedPage, NaN for none
//! 128  f64      version, NaN for none
//! 136  u8       type: 0 folder, 1 document, 2 template
//! 137  u8       parent kind: 0 the root, 1 the trash, 2 a folder
//! 138  u8       pinned
//! 139  optional bool  deleted
//! 140  optional bool  metadatamodified
//! 141  optional bool  modified
//! 142  optional bool  synced
//! 143  optional bool  new
//! 144  u8       flags: 1 has a createdTime; 2 has a lastOpened
//! 145           seven zero bytes
//! ```

use crate::files::{DocumentContent, FolderContent, Metadata, TemplateContent};
use crate::views::read::{Malformed, Reader, offset_by};
use crate::views::writer::{Writer, optional_bool};
use crate::views::{Kind, PREAMBLE};
use crate::{FileHash, ItemId, ItemKind, ListedItem, ListedItemWithContent, Parent};

const HEADER: usize = 16;
const ITEM: usize = 152;

/// the `.content` of a listed item, of its kind
#[derive(Debug, Clone, Copy)]
pub(crate) enum ListedContent<'item> {
    Document(&'item DocumentContent),
    Folder(&'item FolderContent),
    Template(&'item TemplateContent),
}

/// one listed item, as the encoder reads it
#[derive(Debug, Clone, Copy)]
pub(crate) struct Listed<'item> {
    pub(crate) id: ItemId,
    pub(crate) hash: FileHash,
    pub(crate) kind: ItemKind,
    pub(crate) metadata: &'item Metadata,
    pub(crate) content: Option<ListedContent<'item>>,
}

impl<'item> Listed<'item> {
    const fn of(listed: &'item ListedItem) -> Self {
        let item = listed.item();
        Self {
            id: item.id(),
            hash: item.hash(),
            kind: item.kind(),
            metadata: listed.metadata(),
            content: None,
        }
    }

    const fn with_content(listed: &'item ListedItemWithContent) -> Self {
        let content = match listed {
            ListedItemWithContent::Document { content, .. } => {
                Some(ListedContent::Document(content))
            }
            ListedItemWithContent::Folder { content, .. } => Some(ListedContent::Folder(content)),
            ListedItemWithContent::Template { content, .. } => {
                Some(ListedContent::Template(content))
            }
        };
        let item = listed.item();
        Self {
            id: item.id(),
            hash: item.hash(),
            kind: item.kind(),
            metadata: listed.metadata(),
            content,
        }
    }
}

#[expect(
    clippy::cast_precision_loss,
    reason = "a page number or a version is far below 2^53"
)]
fn number(value: Option<i64>) -> f64 {
    value.map_or(f64::NAN, |value| value as f64)
}

fn put_item(writer: &mut Writer, listed: &Listed<'_>) {
    let metadata = listed.metadata;
    let name = writer.text(Some(metadata.name()));
    let source = writer.text(metadata.source());
    let extra = if metadata.extra().is_empty() {
        writer.text(None)
    } else {
        writer.json(metadata.extra())
    };
    let content = match listed.content {
        Some(ListedContent::Document(content)) => writer.json(content),
        Some(ListedContent::Folder(content)) => writer.json(content),
        Some(ListedContent::Template(content)) => writer.json(content),
        None => writer.text(None),
    };
    let created = metadata.created_time();
    let opened = metadata.last_opened();

    let out = &mut writer.fixed;
    out.raw(listed.id.as_bytes());
    out.raw(listed.hash.as_bytes());
    let parent_kind = match metadata.parent() {
        Parent::Folder(folder) => {
            out.raw(folder.as_bytes());
            2
        }
        Parent::Trash => {
            out.zeros(16);
            1
        }
        Parent::Root => {
            out.zeros(16);
            0
        }
    };
    out.text(name);
    out.u64(metadata.last_modified());
    out.u64(created.unwrap_or(0));
    out.u64(opened.unwrap_or(0));
    out.text(source);
    out.text(extra);
    out.text(content);
    out.f64(number(metadata.last_opened_page().map(i64::from)));
    out.f64(number(metadata.version()));
    out.u8(match listed.kind {
        ItemKind::Folder => 0,
        ItemKind::Template => 2,
        // a document, or a kind this version does not know, which reads as one
        _ => 1,
    });
    out.u8(parent_kind);
    out.u8(u8::from(metadata.starred()));
    for flag in [
        metadata.deleted(),
        metadata.metadata_modified(),
        metadata.modified(),
        metadata.synced(),
        metadata.is_new(),
    ] {
        out.u8(optional_bool(flag));
    }
    out.u8(u8::from(created.is_some()) | (u8::from(opened.is_some()) << 1));
    out.zeros(7);
}

/// encode the items, as the encoder reads them
pub(crate) fn encode_listed(items: &[Listed<'_>]) -> Vec<u8> {
    let mut writer = Writer::new(
        Kind::Items,
        HEADER.saturating_add(ITEM.saturating_mul(items.len())),
    );
    writer.fixed.index(items.len());
    writer.fixed.u32(0);
    for item in items {
        put_item(&mut writer, item);
    }
    writer.finish()
}

/// encode a listing
#[must_use]
pub fn encode(items: &[ListedItem]) -> Vec<u8> {
    let listed: Vec<Listed<'_>> = items.iter().map(Listed::of).collect();
    encode_listed(&listed)
}

/// encode a listing with each item's `.content`
#[must_use]
pub fn encode_with_content(items: &[ListedItemWithContent]) -> Vec<u8> {
    let listed: Vec<Listed<'_>> = items.iter().map(Listed::with_content).collect();
    encode_listed(&listed)
}

/// an item's metadata, as a buffer holds it
#[derive(Debug, Clone, PartialEq)]
pub struct MetadataView {
    /// `visibleName`
    pub visible_name: String,
    /// the parent kind, 0 the root, 1 the trash, 2 a folder, and the folder's id's bytes
    pub parent: (u8, [u8; 16]),
    /// `lastModified`
    pub last_modified: u64,
    /// `createdTime`
    pub created_time: Option<u64>,
    /// `lastOpened`
    pub last_opened: Option<u64>,
    /// `source`
    pub source: Option<String>,
    /// the keys the core does not model, as a JSON object
    pub extra: Option<String>,
    /// `lastOpenedPage`, NaN for none
    pub last_opened_page: f64,
    /// `version`, NaN for none
    pub version: f64,
    /// `pinned`
    pub pinned: bool,
    /// `deleted`, `metadatamodified`, `modified`, `synced` and `new`
    pub flags: [Option<bool>; 5],
}

/// an item, as a buffer holds it
#[derive(Debug, Clone, PartialEq)]
pub struct ItemView {
    /// the item's id
    pub id: [u8; 16],
    /// the hash of the item at the state listed
    pub hash: [u8; 32],
    /// the type: 0 folder, 1 document, 2 template
    pub kind: u8,
    /// its metadata
    pub metadata: MetadataView,
    /// its `.content` as JSON, when the listing read it
    pub content: Option<String>,
}

fn owned(reader: &Reader<'_>, at: usize) -> Result<Option<String>, Malformed> {
    Ok(reader.text(at)?.map(str::to_owned))
}

fn item(reader: &Reader<'_>, at: usize) -> Result<ItemView, Malformed> {
    let bad = Malformed::Value { at };
    let kind = reader.u8(offset_by(at, 136)?)?;
    let parent_kind = reader.u8(offset_by(at, 137)?)?;
    if kind > 2 || parent_kind > 2 {
        return Err(bad);
    }
    let mut flags = [None; 5];
    for (index, flag) in flags.iter_mut().enumerate() {
        *flag = reader.flag(offset_by(at, 139usize.saturating_add(index))?)?;
    }
    let times = reader.u8(offset_by(at, 144)?)?;
    if times > 3 {
        return Err(bad);
    }
    let time = |flag: u8, field: usize| {
        Ok::<_, Malformed>((times & flag != 0).then_some(reader.u64(offset_by(at, field)?)?))
    };
    Ok(ItemView {
        id: reader.item_id(at)?,
        hash: reader.hash(offset_by(at, 16)?)?,
        kind,
        metadata: MetadataView {
            visible_name: owned(reader, offset_by(at, 64)?)?.ok_or(bad)?,
            parent: (parent_kind, reader.item_id(offset_by(at, 48)?)?),
            last_modified: reader.u64(offset_by(at, 72)?)?,
            created_time: time(1, 80)?,
            last_opened: time(2, 88)?,
            source: owned(reader, offset_by(at, 96)?)?,
            extra: owned(reader, offset_by(at, 104)?)?,
            last_opened_page: reader.f64(offset_by(at, 120)?)?,
            version: reader.f64(offset_by(at, 128)?)?,
            pinned: reader.u8(offset_by(at, 138)?)? == 1,
            flags,
        },
        content: owned(reader, offset_by(at, 112)?)?,
    })
}

/// decode a buffer [`encode`] or [`encode_with_content`] wrote
///
/// # Errors
/// [`Malformed`] if the bytes are not one.
pub fn decode(bytes: &[u8]) -> Result<Vec<ItemView>, Malformed> {
    let reader = Reader::open(bytes, Kind::Items)?;
    reader
        .table(HEADER, reader.index(PREAMBLE)?, ITEM)?
        .into_iter()
        .map(|at| item(&reader, at))
        .collect()
}
