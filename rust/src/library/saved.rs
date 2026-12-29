//! how a snapshot or log entry holds the library's public values

use super::change::ItemEdit;
use super::document::{ConflictReason, ContentConflict, CopyError, EditableFile};
use super::ledger::RootBackup;
use super::report::{FileConflict, Lost, LostEdit, OverwrittenFields};
use crate::auth::AccountId;
use crate::crdt::AuthorError;
use crate::entities::{BodyKind, FileHash, ItemFile, ItemId, PageId};
use crate::files::page::blocks::{CrdtId, HEADER_LENGTH, Sequence};
use crate::files::page::{MergeError, MergePart, MergeSide, ReadError, ResolveError};
use crate::files::{FileName, FileRole, OtherName, Overwritten};
use crate::raw::Generation;
use serde::de::Error as _;
use serde::{Deserialize, Deserializer, Serialize, Serializer};
use std::borrow::Cow;
use std::sync::Arc;

/// a value a snapshot or log entry holds
pub(crate) trait Saved: Sized {
    /// write the value as it is saved
    fn save<S: Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error>;

    /// read a saved value
    fn load<'de, D: Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error>;
}

pub(crate) fn serialize<T: Saved, S: Serializer>(
    value: &T,
    serializer: S,
) -> Result<S::Ok, S::Error> {
    value.save(serializer)
}

pub(crate) fn deserialize<'de, T: Saved, D: Deserializer<'de>>(
    deserializer: D,
) -> Result<T, D::Error> {
    T::load(deserializer)
}

struct Out<'value, T>(&'value T);

impl<T: Saved> Serialize for Out<'_, T> {
    fn serialize<S: Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        self.0.save(serializer)
    }
}

struct In<T>(T);

impl<'de, T: Saved> Deserialize<'de> for In<T> {
    fn deserialize<D: Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
        T::load(deserializer).map(In)
    }
}

impl<T: Saved> Saved for Vec<T> {
    fn save<S: Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        serializer.collect_seq(self.iter().map(Out))
    }

    fn load<'de, D: Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
        let read = Vec::<In<T>>::deserialize(deserializer)?;
        Ok(read.into_iter().map(|In(value)| value).collect())
    }
}

impl<T: Saved> Saved for Arc<[T]> {
    fn save<S: Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        serializer.collect_seq(self.iter().map(Out))
    }

    fn load<'de, D: Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
        let read = Vec::<In<T>>::deserialize(deserializer)?;
        Ok(read.into_iter().map(|In(value)| value).collect())
    }
}

impl<T: Saved> Saved for Option<T> {
    fn save<S: Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        self.as_ref().map(Out).serialize(serializer)
    }

    fn load<'de, D: Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
        let read = Option::<In<T>>::deserialize(deserializer)?;
        Ok(read.map(|In(value)| value))
    }
}

impl Saved for AccountId {
    fn save<S: Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        serializer.serialize_str(self.as_str())
    }

    fn load<'de, D: Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
        Cow::<'de, str>::deserialize(deserializer).map(|text| Self::new(&text))
    }
}

/// give a public type the saved form of its mirror
macro_rules! saved_as {
    ($public:ty, $mirror:ident) => {
        impl Saved for $public {
            fn save<S: Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
                $mirror::serialize(self, serializer)
            }

            fn load<'de, D: Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
                $mirror::deserialize(deserializer)
            }
        }
    };
}

#[derive(Serialize, Deserialize)]
#[serde(remote = "EditableFile", rename = "EditableFile")]
enum EditableFileSaved {
    Content,
    Page(PageId),
    Template,
}

#[derive(Serialize, Deserialize)]
#[serde(remote = "OverwrittenFields", rename = "OverwrittenFields")]
struct OverwrittenFieldsSaved {
    id: ItemId,
    #[serde(
        serialize_with = "save_overwritten",
        deserialize_with = "load_overwritten"
    )]
    fields: Overwritten,
}

/// write the fields of an [`Overwritten`] as their paths
fn save_overwritten<S: Serializer>(fields: &Overwritten, serializer: S) -> Result<S::Ok, S::Error> {
    serializer.collect_seq(fields)
}

/// read the fields of an [`Overwritten`] from their paths
fn load_overwritten<'de, D: Deserializer<'de>>(deserializer: D) -> Result<Overwritten, D::Error> {
    Vec::<String>::deserialize(deserializer).map(Overwritten::new)
}

#[derive(Serialize, Deserialize)]
#[serde(remote = "Generation", rename = "Generation")]
struct GenerationSaved(u64);

#[derive(Serialize, Deserialize)]
#[serde(remote = "RootBackup", rename = "RootBackup")]
struct RootBackupSaved {
    hash: FileHash,
    #[serde(with = "GenerationSaved")]
    generation: Generation,
    replaced_at: u64,
}

#[derive(Serialize, Deserialize)]
#[serde(remote = "AuthorError", rename = "AuthorError")]
enum AuthorErrorSaved {
    Damaged { author: u16 },
    Moved { uuid: crate::files::AuthorUuid },
    Full,
    Unmovable { author: u16 },
}

#[derive(Serialize, Deserialize)]
#[serde(remote = "CrdtId", rename = "CrdtId")]
struct CrdtIdSaved {
    author: u8,
    counter: u64,
}

#[derive(Serialize, Deserialize)]
#[serde(remote = "Sequence", rename = "Sequence")]
enum SequenceSaved {
    Node(#[serde(with = "CrdtIdSaved")] CrdtId),
    Text,
}

#[derive(Serialize, Deserialize)]
#[serde(remote = "MergeSide", rename = "MergeSide")]
enum MergeSideSaved {
    Ours,
    Theirs,
}

#[derive(Serialize, Deserialize)]
#[serde(remote = "MergePart", rename = "MergePart")]
enum MergePartSaved {
    Header,
    Trailing,
    AuthorIds,
    MigrationInfo,
    PageInfo,
    SceneInfo,
    SceneTree(#[serde(with = "CrdtIdSaved")] CrdtId),
    TreeNode(#[serde(with = "CrdtIdSaved")] CrdtId),
    Text,
    Item {
        #[serde(with = "SequenceSaved")]
        sequence: Sequence,
        #[serde(with = "CrdtIdSaved")]
        item: CrdtId,
    },
    Unknown,
}

/// write a page header as its bytes
fn save_header<S: Serializer>(
    header: &[u8; HEADER_LENGTH],
    serializer: S,
) -> Result<S::Ok, S::Error> {
    serializer.serialize_bytes(header)
}

/// read a page header written by [`save_header`]
fn load_header<'de, D: Deserializer<'de>>(
    deserializer: D,
) -> Result<[u8; HEADER_LENGTH], D::Error> {
    let bytes = Vec::<u8>::deserialize(deserializer)?;
    bytes
        .try_into()
        .map_err(|_| D::Error::custom("a page header of another length"))
}

#[derive(Serialize, Deserialize)]
#[serde(remote = "ReadError", rename = "ReadError")]
enum ReadErrorSaved {
    TooShort,
    NotRm {
        #[serde(serialize_with = "save_header", deserialize_with = "load_header")]
        header: [u8; HEADER_LENGTH],
    },
    NotVersion6,
    TooManyBlocks,
    UnsupportedVersion {
        version: char,
    },
    CountTooLarge {
        count: u32,
        remaining: usize,
    },
}

#[derive(Serialize, Deserialize)]
#[serde(remote = "ResolveError", rename = "ResolveError")]
enum ResolveErrorSaved {
    MissingNeighbor {
        #[serde(with = "SequenceSaved")]
        sequence: Sequence,
        #[serde(with = "CrdtIdSaved")]
        item: CrdtId,
        #[serde(with = "CrdtIdSaved")]
        neighbor: CrdtId,
    },
    DuplicateItem {
        #[serde(with = "SequenceSaved")]
        sequence: Sequence,
        #[serde(with = "CrdtIdSaved")]
        item: CrdtId,
    },
    Cycle {
        #[serde(with = "SequenceSaved")]
        sequence: Sequence,
    },
    NestedCycle {
        #[serde(with = "CrdtIdSaved")]
        node: CrdtId,
    },
    NodePlacedTwice {
        #[serde(with = "CrdtIdSaved")]
        node: CrdtId,
    },
    NestedTooDeep {
        #[serde(with = "CrdtIdSaved")]
        node: CrdtId,
    },
    TextTooLong,
}

#[derive(Serialize, Deserialize)]
#[serde(remote = "MergeError", rename = "MergeError")]
enum MergeErrorSaved {
    Unreadable {
        #[serde(with = "MergeSideSaved")]
        side: MergeSide,
        #[serde(with = "ReadErrorSaved")]
        error: ReadError,
    },
    Unrepresentable(#[serde(with = "MergeSideSaved")] MergeSide),
    Authors(#[serde(with = "AuthorErrorSaved")] AuthorError),
    Values {
        #[serde(with = "SequenceSaved")]
        sequence: Sequence,
        #[serde(with = "CrdtIdSaved")]
        item: CrdtId,
    },
    Neighbors {
        #[serde(with = "SequenceSaved")]
        sequence: Sequence,
        #[serde(with = "CrdtIdSaved")]
        item: CrdtId,
    },
    Differs(#[serde(with = "MergePartSaved")] MergePart),
    Unresolved(#[serde(with = "ResolveErrorSaved")] ResolveError),
}

#[derive(Serialize, Deserialize)]
#[serde(remote = "ContentConflict", rename = "ContentConflict")]
enum ContentConflictSaved {
    Authors(#[serde(with = "AuthorErrorSaved")] AuthorError),
    Kinds,
    Unreadable,
}

#[derive(Serialize, Deserialize)]
#[serde(remote = "CopyError", rename = "CopyError")]
enum CopyErrorSaved {
    NotEditable(#[serde(with = "ReadErrorSaved")] ReadError),
    Unavailable(FileHash),
    Damaged(FileHash),
}

#[derive(Serialize, Deserialize)]
#[serde(remote = "ConflictReason", rename = "ConflictReason")]
enum ConflictReasonSaved {
    Page(#[serde(with = "MergeErrorSaved")] MergeError),
    Unresolved(#[serde(with = "ResolveErrorSaved")] ResolveError),
    Content(#[serde(with = "ContentConflictSaved")] ContentConflict),
    Purged,
    PageDeleted,
    Unreadable(#[serde(with = "CopyErrorSaved")] CopyError),
    Unrecoverable,
    AccountUnreadable,
}

#[derive(Serialize, Deserialize)]
#[serde(remote = "FileConflict", rename = "FileConflict")]
struct FileConflictSaved {
    id: ItemId,
    #[serde(with = "EditableFileSaved")]
    file: EditableFile,
    #[serde(with = "ConflictReasonSaved")]
    reason: ConflictReason,
    hash: FileHash,
}

#[derive(Serialize, Deserialize)]
#[serde(remote = "LostEdit", rename = "LostEdit")]
struct LostEditSaved {
    edit: ItemEdit,
    lost: Lost,
}

#[derive(Serialize, Deserialize)]
#[serde(remote = "BodyKind", rename = "BodyKind", rename_all = "lowercase")]
enum BodyKindSaved {
    Pdf,
    Epub,
}

#[derive(Serialize, Deserialize)]
#[serde(remote = "FileRole", rename = "FileRole")]
enum FileRoleSaved {
    Content,
    Metadata,
    PageData,
    Body(#[serde(with = "BodyKindSaved")] BodyKind),
    Template,
}

/// write a name of no known shape as its text
fn save_other_name<S: Serializer>(name: &OtherName, serializer: S) -> Result<S::Ok, S::Error> {
    serializer.serialize_str(name.as_str())
}

/// read a name written by [`save_other_name`]
fn load_other_name<'de, D: Deserializer<'de>>(deserializer: D) -> Result<OtherName, D::Error> {
    Cow::<'de, str>::deserialize(deserializer).map(|name| OtherName::new(&name))
}

#[derive(Serialize, Deserialize)]
#[serde(remote = "FileName", rename = "FileName")]
enum FileNameSaved {
    Role(#[serde(with = "FileRoleSaved")] FileRole),
    Page(PageId),
    PageMetadata(PageId),
    Highlights(PageId),
    Other(
        #[serde(
            serialize_with = "save_other_name",
            deserialize_with = "load_other_name"
        )]
        OtherName,
    ),
}

// the item a file is listed under is saved once, beside its files, and gives them its id as
// they are read back
#[derive(Serialize, Deserialize)]
#[serde(remote = "ItemFile", rename = "ItemFile")]
struct ItemFileSaved {
    #[serde(skip, default = "ItemId::unlisted")]
    id: ItemId,
    #[serde(with = "FileNameSaved")]
    name: FileName,
    hash: FileHash,
    size: u64,
}

saved_as!(ItemFile, ItemFileSaved);
saved_as!(ConflictReason, ConflictReasonSaved);
saved_as!(OverwrittenFields, OverwrittenFieldsSaved);
saved_as!(FileConflict, FileConflictSaved);
saved_as!(LostEdit, LostEditSaved);
saved_as!(EditableFile, EditableFileSaved);
saved_as!(RootBackup, RootBackupSaved);
saved_as!(Generation, GenerationSaved);
