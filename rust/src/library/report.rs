//! what a sync found besides its outcome

use super::change::ItemEdit;
use super::document::{ConflictReason, EditableFile};
use super::files::Settled;
use super::ledger::{FileResult, RootBackup};
use crate::entities::{FileHash, ItemId, Parent};
use crate::files::Overwritten;

/// what a sync found besides its outcome
///
/// Every [`SyncOutcome`](super::SyncOutcome) carries one.
///
/// # Examples
///
/// ```no_run
/// # #[cfg(feature = "native")]
/// # async fn example(library: rmapi::library::Library<rmapi::platform::native::NativePlatform>)
/// # -> Result<(), Box<dyn std::error::Error>> {
/// use rmapi::library::SyncOptions;
///
/// let outcome = library.sync(&SyncOptions::default()).await?;
/// for conflict in outcome.report().conflicts() {
///     println!("{} was not sent: {}", conflict.id(), conflict.reason());
/// }
/// # Ok(())
/// # }
/// ```
#[derive(Debug, Clone, PartialEq, Default)]
#[non_exhaustive]
pub struct SyncReport {
    pub(crate) discovered: usize,
    pub(crate) lost_edits: Vec<LostEdit>,
    pub(crate) not_found: Vec<ItemId>,
    pub(crate) replaced_root: Option<RootBackup>,
    pub(crate) skipped: Vec<ItemId>,
    pub(crate) merged: Vec<DocumentFile>,
    pub(crate) conflicts: Vec<FileConflict>,
    pub(crate) overwritten: Vec<OverwrittenFields>,
    pub(crate) recovered: Vec<ItemId>,
}

impl SyncReport {
    /// the number of items found at a state this device had not seen
    #[must_use]
    pub const fn discovered(&self) -> usize {
        self.discovered
    }

    /// queued edits that were given up
    #[must_use]
    pub fn lost_edits(&self) -> &[LostEdit] {
        &self.lost_edits
    }

    /// items the account no longer has, whose edits were dropped
    #[must_use]
    pub fn not_found(&self) -> &[ItemId] {
        &self.not_found
    }

    /// the root a purge in this sync replaced, if any
    #[must_use]
    pub const fn replaced_root(&self) -> Option<RootBackup> {
        self.replaced_root
    }

    /// items with a file that is missing or cannot be read, which keep their edits queued
    #[must_use]
    pub fn skipped(&self) -> &[ItemId] {
        &self.skipped
    }

    /// document files whose local edits this sync sent
    #[must_use]
    pub fn merged(&self) -> &[DocumentFile] {
        &self.merged
    }

    /// document files whose local edits were not sent
    #[must_use]
    pub fn conflicts(&self) -> &[FileConflict] {
        &self.conflicts
    }

    /// `.content` or `.template` fields that this device and the account changed to different
    /// values, with the `.template` fields whose edits a
    /// [`put_definition`](super::Template::put_definition) since the last report found
    /// overwritten
    #[must_use]
    pub fn overwritten(&self) -> &[OverwrittenFields] {
        &self.overwritten
    }

    /// items another device purged that this sync put back because they had local edits;
    /// one whose folder is gone too is [stray](super::Top::Stray)
    #[must_use]
    pub fn recovered(&self) -> &[ItemId] {
        &self.recovered
    }

    /// add what a later sync found
    pub(crate) fn absorb(&mut self, later: Self) {
        self.discovered = self.discovered.saturating_add(later.discovered);
        self.lost_edits.extend(later.lost_edits);
        self.not_found.extend(later.not_found);
        self.replaced_root = later.replaced_root.or_else(|| self.replaced_root.take());
        self.skipped = later.skipped;
        self.merged.extend(later.merged);
        self.conflicts.extend(later.conflicts);
        self.overwritten.extend(later.overwritten);
        self.recovered.extend(later.recovered);
    }

    /// the part of this report no later sync would find again
    pub(crate) fn losses(self) -> Self {
        Self {
            lost_edits: self.lost_edits,
            conflicts: self.conflicts,
            overwritten: self.overwritten,
            recovered: self.recovered,
            ..Self::default()
        }
    }

    /// add what a sync that landed did with the document files
    pub(crate) fn add_files(&mut self, files: Settled) {
        self.merged = files.merged;
        // after the fields a put found overwritten
        self.overwritten.extend(files.overwritten);
        self.conflicts.extend(files.outcomes.into_iter().filter_map(
            |outcome| match outcome.result {
                FileResult::Kept(reason) => Some(FileConflict {
                    id: outcome.id,
                    file: outcome.file,
                    reason,
                    hash: outcome.anchor,
                }),
                FileResult::Landed | FileResult::Dropped => None,
            },
        ));
    }
}

/// one of a document's files
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
#[non_exhaustive]
pub struct DocumentFile {
    pub(crate) id: ItemId,
    pub(crate) file: EditableFile,
}

impl DocumentFile {
    /// the document
    #[must_use]
    pub const fn id(&self) -> ItemId {
        self.id
    }

    /// the file
    #[must_use]
    pub const fn file(&self) -> EditableFile {
        self.file
    }
}

/// a document file whose local edits could not be sent
#[derive(Debug, Clone, PartialEq)]
#[non_exhaustive]
pub struct FileConflict {
    pub(crate) id: ItemId,
    pub(crate) file: EditableFile,
    pub(crate) reason: ConflictReason,
    pub(crate) hash: FileHash,
}

impl FileConflict {
    /// the document
    #[must_use]
    pub const fn id(&self) -> ItemId {
        self.id
    }

    /// the file
    #[must_use]
    pub const fn file(&self) -> EditableFile {
        self.file
    }

    /// why it was not sent
    #[must_use]
    pub const fn reason(&self) -> &ConflictReason {
        &self.reason
    }

    /// the hash of the local copy the edits apply to
    #[must_use]
    pub const fn hash(&self) -> FileHash {
        self.hash
    }
}

/// the `.content` or `.template` fields both sides changed differently, of which the later
/// change was kept
#[derive(Debug, Clone, PartialEq, Eq)]
#[non_exhaustive]
pub struct OverwrittenFields {
    pub(crate) id: ItemId,
    pub(crate) fields: Overwritten,
}

impl OverwrittenFields {
    /// the document or template
    #[must_use]
    pub const fn id(&self) -> ItemId {
        self.id
    }

    /// the fields
    #[must_use]
    pub const fn fields(&self) -> &Overwritten {
        &self.fields
    }
}

/// a queued edit that was given up
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct LostEdit {
    pub(crate) edit: ItemEdit,
    pub(crate) lost: Lost,
}

impl LostEdit {
    /// the item the edit was to
    #[must_use]
    pub const fn id(&self) -> ItemId {
        self.edit.id()
    }

    /// what the edit was to change
    #[must_use]
    pub fn change(&self) -> LostChange<'_> {
        LostChange::of(&self.edit)
    }

    /// why it was given up
    #[must_use]
    pub const fn reason(&self) -> LostReason {
        match self.lost {
            Lost::Overruled(_) => LostReason::Overruled,
            Lost::Purged => LostReason::Purged,
            Lost::Restored => LostReason::Restored,
            Lost::MovedOut => LostReason::MovedOut,
            Lost::FolderPurged => LostReason::FolderPurged,
            Lost::NoBody => LostReason::NoBody,
            Lost::Unrecoverable => LostReason::Unrecoverable,
        }
    }

    /// the change the account made later to the same field, if that is why it was given up
    #[must_use]
    pub fn overruled_by(&self) -> Option<LostChange<'_>> {
        match &self.lost {
            Lost::Overruled(edit) => Some(LostChange::of(edit)),
            _ => None,
        }
    }
}

/// why a queued edit was given up, with the edit that overruled it
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) enum Lost {
    Overruled(ItemEdit),
    Purged,
    Restored,
    MovedOut,
    FolderPurged,
    NoBody,
    Unrecoverable,
}

/// what a lost edit was to change
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
#[non_exhaustive]
pub enum LostChange<'edit> {
    /// make the item
    Created,
    /// rename it
    Renamed(&'edit str),
    /// move it, including into and out of the trash
    Moved(Parent),
    /// star or unstar it
    Starred(bool),
    /// set the page the reader was last on, counting from zero
    LastOpened(u32),
    /// purge it
    Purged,
}

impl<'edit> LostChange<'edit> {
    fn of(edit: &'edit ItemEdit) -> Self {
        match edit {
            ItemEdit::Create { .. } => Self::Created,
            ItemEdit::SetName { name, .. } => Self::Renamed(name),
            ItemEdit::SetParent { parent, .. } => Self::Moved(*parent),
            ItemEdit::SetStarred { starred, .. } => Self::Starred(*starred),
            ItemEdit::SetLastOpenedPage { page, .. } => Self::LastOpened(*page),
            ItemEdit::Purge { .. } => Self::Purged,
        }
    }
}

/// why a queued edit was given up
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
#[non_exhaustive]
pub enum LostReason {
    /// the account changed the same field later, as [`LostEdit::overruled_by`] gives
    Overruled,
    /// the account no longer has the item
    Purged,
    /// the edit was a purge, and the account has since restored the item
    Restored,
    /// the edit was a purge of what was inside a folder or the trash, and another device
    /// has since moved the item out
    MovedOut,
    /// the edit was a purge of what was inside a folder or the trash, and a folder between
    /// the item and the one purged was purged by another device, so it is no longer inside
    FolderPurged,
    /// the store no longer holds the body of a document made here, or the definition of a
    /// template made here
    NoBody,
    /// another device purged the item, and one of its files could not be found to put it back
    Unrecoverable,
}
