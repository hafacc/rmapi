//! the error a library call returns

use super::files::CopyFailure;
use super::{CopyError, StoreFailure};
use crate::entities::{BodyKind, FileHash, ItemId, ItemKind, PageId};
#[cfg(feature = "archive")]
use crate::error::Cause;
use crate::error::{
    AlreadyOpen, Error, account_error, kind_name, write_no_pages, write_not_in_trash,
    write_parent_in_trash, write_parent_inside_item, write_purge_not_in_trash,
};
#[cfg(feature = "template")]
use crate::files::template::LayoutError;
use crate::files::{ContentEditError, CopyRefused, DocumentEditError};
use std::error::Error as StdError;
use std::fmt::{self, Display, Formatter};

/// convert a store failure into the `Store` of each error that has one
macro_rules! store_error {
    ($($name:ident),+) => {
        $(
            impl<T> From<StoreFailure<T>> for $name<T> {
                fn from(StoreFailure(error): StoreFailure<T>) -> Self {
                    Self::Store(error)
                }
            }

            impl<T> $name<T> {
                /// the platform's error, if the store is what failed
                #[must_use]
                pub const fn store_error(&self) -> Option<&T> {
                    match self {
                        Self::Store(error) => Some(error),
                        _ => None,
                    }
                }
            }
        )+
    };
}

store_error!(
    ContentError,
    CopyPagesError,
    PageError,
    OpenPageError,
    DefinitionError,
    ConflictError,
    SyncError,
    FetchError,
    FileError,
    BodyError,
    StoreBodyError,
    CreateError
);

#[cfg(feature = "template")]
store_error!(DrawingError);

#[cfg(feature = "archive")]
store_error!(ExportError);

/// the library does not hold the item, which was purged after it was handed out
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct NotHeld(pub ItemId);

impl Display for NotHeld {
    fn fmt(&self, formatter: &mut Formatter<'_>) -> fmt::Result {
        write!(formatter, "the library has no item {}", self.0)
    }
}

impl StdError for NotHeld {}

/// why a library item's [`move_to`](super::Document::move_to) failed
#[derive(Debug, Clone, PartialEq, Eq)]
#[non_exhaustive]
pub enum MoveError {
    /// the library does not hold the item
    NotHeld(ItemId),
    /// the parent is the item or is inside it
    ParentInsideItem {
        /// the item that would have been moved
        id: ItemId,
        /// the folder asked for
        parent: ItemId,
    },
    /// the parent is a folder of another library
    ParentInOtherLibrary {
        /// the item that would have been moved
        id: ItemId,
        /// the folder asked for
        parent: ItemId,
    },
}

impl Display for MoveError {
    fn fmt(&self, formatter: &mut Formatter<'_>) -> fmt::Result {
        match self {
            Self::NotHeld(id) => Display::fmt(&NotHeld(*id), formatter),
            Self::ParentInsideItem { id, parent } => {
                write_parent_inside_item(formatter, *id, *parent)
            }
            Self::ParentInOtherLibrary { id, parent } => {
                write_other_library(formatter, *id, *parent)
            }
        }
    }
}

impl StdError for MoveError {}

impl From<NotHeld> for MoveError {
    fn from(NotHeld(id): NotHeld) -> Self {
        Self::NotHeld(id)
    }
}

impl From<Misplaced> for MoveError {
    fn from(Misplaced { id, parent }: Misplaced) -> Self {
        Self::ParentInsideItem { id, parent }
    }
}

/// why a library item's [`restore`](super::Document::restore) or
/// [`restore_into`](super::Document::restore_into) failed
#[derive(Debug, Clone, PartialEq, Eq)]
#[non_exhaustive]
pub enum RestoreError {
    /// the library does not hold the item
    NotHeld(ItemId),
    /// neither the item nor a folder it is in is in the trash
    NotInTrash(ItemId),
    /// the parent is the item or is inside it
    ParentInsideItem {
        /// the item that would have been restored
        id: ItemId,
        /// the folder asked for
        parent: ItemId,
    },
    /// the parent is in the trash
    ParentInTrash {
        /// the item that would have been restored
        id: ItemId,
        /// the folder asked for
        parent: ItemId,
    },
    /// the parent is a folder of another library
    ParentInOtherLibrary {
        /// the item that would have been restored
        id: ItemId,
        /// the folder asked for
        parent: ItemId,
    },
}

impl Display for RestoreError {
    fn fmt(&self, formatter: &mut Formatter<'_>) -> fmt::Result {
        match self {
            Self::NotHeld(id) => Display::fmt(&NotHeld(*id), formatter),
            Self::NotInTrash(id) => write_not_in_trash(formatter, *id),
            Self::ParentInsideItem { id, parent } => {
                write_parent_inside_item(formatter, *id, *parent)
            }
            Self::ParentInTrash { id, parent } => write_parent_in_trash(formatter, *id, *parent),
            Self::ParentInOtherLibrary { id, parent } => {
                write_other_library(formatter, *id, *parent)
            }
        }
    }
}

impl StdError for RestoreError {}

impl From<NotHeld> for RestoreError {
    fn from(NotHeld(id): NotHeld) -> Self {
        Self::NotHeld(id)
    }
}

impl From<Misplaced> for RestoreError {
    fn from(Misplaced { id, parent }: Misplaced) -> Self {
        Self::ParentInsideItem { id, parent }
    }
}

/// why a [`Trash::purge_items`](super::Trash::purge_items) failed, which then purged
/// nothing
#[derive(Debug, Clone, PartialEq, Eq)]
#[non_exhaustive]
pub enum PurgeError {
    /// the library does not hold the item
    NotHeld(ItemId),
    /// neither the item nor a folder it is in is in the trash
    NotInTrash(ItemId),
}

impl Display for PurgeError {
    fn fmt(&self, formatter: &mut Formatter<'_>) -> fmt::Result {
        match self {
            Self::NotHeld(id) => Display::fmt(&NotHeld(*id), formatter),
            Self::NotInTrash(id) => write_purge_not_in_trash(formatter, *id),
        }
    }
}

impl StdError for PurgeError {}

/// a parent that is the item or is inside it
#[derive(Debug, Clone, Copy)]
pub(crate) struct Misplaced {
    /// the item
    pub(super) id: ItemId,
    /// the folder asked for
    pub(super) parent: ItemId,
}

fn write_other_library(formatter: &mut Formatter<'_>, id: ItemId, parent: ItemId) -> fmt::Result {
    write!(
        formatter,
        "cannot put {id} in {parent}, which is a folder of another library"
    )
}

/// why a library's [`create_document`](super::Place::create_document) failed
#[derive(Debug)]
#[non_exhaustive]
pub enum CreateError<T> {
    /// the platform could not read the body
    Body(T),
    /// the platform's store could not be read or written
    Store(T),
    /// the store does not hold the body named
    Unavailable(FileHash),
}

impl<T: Display> Display for CreateError<T> {
    fn fmt(&self, formatter: &mut Formatter<'_>) -> fmt::Result {
        match self {
            Self::Body(_) => formatter.write_str("the platform could not read the body"),
            Self::Store(_) => write_store(formatter),
            Self::Unavailable(hash) => write_unavailable(formatter, *hash),
        }
    }
}

impl<T: StdError + 'static> StdError for CreateError<T> {
    fn source(&self) -> Option<&(dyn StdError + 'static)> {
        match self {
            Self::Body(error) | Self::Store(error) => Some(error),
            Self::Unavailable(_) => None,
        }
    }
}

/// why a library document's [`body`](super::Document::body) failed
#[derive(Debug)]
#[non_exhaustive]
pub enum BodyError<T> {
    /// a call of the library's client failed
    Account(Error<T>),
    /// the platform's store could not be read or written
    Store(T),
    /// the library does not hold the document
    NotHeld(ItemId),
    /// the document has no body of the kind asked for
    NoBody {
        /// the document
        id: ItemId,
        /// the kind asked for, where `None` is the body of the document's own type, and the
        /// other if it has none
        kind: Option<BodyKind>,
    },
    /// the store dropped the body before it was read
    Unavailable(FileHash),
}

account_error!(library BodyError);

impl<T> BodyError<T> {
    /// the error of a body that could not be stored
    pub(crate) fn of_stored(error: StoreBodyError<T>) -> Self {
        match error {
            StoreBodyError::Account(error) => Self::Account(error),
            StoreBodyError::Store(error) => Self::Store(error),
            StoreBodyError::NotHeld(id) => Self::NotHeld(id),
            StoreBodyError::NoBody { id, kind } => Self::NoBody { id, kind },
        }
    }
}

impl<T: Display> Display for BodyError<T> {
    fn fmt(&self, formatter: &mut Formatter<'_>) -> fmt::Result {
        match self {
            Self::Account(error) => Display::fmt(error, formatter),
            Self::Store(_) => write_store(formatter),
            Self::NotHeld(id) => Display::fmt(&NotHeld(*id), formatter),
            Self::NoBody { id, kind } => crate::error::write_no_body(formatter, *id, *kind),
            Self::Unavailable(hash) => write_unavailable(formatter, *hash),
        }
    }
}

impl<T: StdError + 'static> StdError for BodyError<T> {
    fn source(&self) -> Option<&(dyn StdError + 'static)> {
        match self {
            Self::Account(error) => error.source(),
            Self::Store(error) => Some(error),
            Self::NotHeld(_) | Self::NoBody { .. } | Self::Unavailable(_) => None,
        }
    }
}

/// why a library document's [`store_body`](super::Document::store_body) failed
#[derive(Debug)]
#[non_exhaustive]
pub enum StoreBodyError<T> {
    /// a call of the library's client failed
    Account(Error<T>),
    /// the platform's store could not be read or written
    Store(T),
    /// the library does not hold the document
    NotHeld(ItemId),
    /// the document has no body of the kind asked for
    NoBody {
        /// the document
        id: ItemId,
        /// the kind asked for, where `None` is the body of the document's own type, and the
        /// other if it has none
        kind: Option<BodyKind>,
    },
}

account_error!(library StoreBodyError);

impl<T: Display> Display for StoreBodyError<T> {
    fn fmt(&self, formatter: &mut Formatter<'_>) -> fmt::Result {
        match self {
            Self::Account(error) => Display::fmt(error, formatter),
            Self::Store(_) => write_store(formatter),
            Self::NotHeld(id) => Display::fmt(&NotHeld(*id), formatter),
            Self::NoBody { id, kind } => crate::error::write_no_body(formatter, *id, *kind),
        }
    }
}

impl<T: StdError + 'static> StdError for StoreBodyError<T> {
    fn source(&self) -> Option<&(dyn StdError + 'static)> {
        match self {
            Self::Account(error) => error.source(),
            Self::Store(error) => Some(error),
            Self::NotHeld(_) | Self::NoBody { .. } => None,
        }
    }
}

fn write_store(formatter: &mut Formatter<'_>) -> fmt::Result {
    formatter.write_str("the platform's store could not be read or written")
}

fn write_unavailable(formatter: &mut Formatter<'_>, hash: FileHash) -> fmt::Result {
    write!(formatter, "the store does not hold blob {hash}")
}

/// write that the `.content` of item `id` is not one of a `kind`
fn write_wrong_content(formatter: &mut Formatter<'_>, id: ItemId, kind: ItemKind) -> fmt::Result {
    let kind = kind_name(kind);
    write!(formatter, "the .content of {kind} {id} is not a {kind}'s")
}

/// the parts of a read of an item's `.content` that can fail, which every call that reads
/// one can fail with
#[derive(Debug)]
pub(crate) enum ReadFailure<T> {
    /// the platform's store failed
    Store(T),
    /// the library does not hold the item
    NotHeld(ItemId),
    /// the item's `.content` is missing or not of its kind
    WrongContent { id: ItemId, kind: ItemKind },
    /// the local copy could not be read
    Copy(CopyError),
}

impl<T> From<StoreFailure<T>> for ReadFailure<T> {
    fn from(StoreFailure(error): StoreFailure<T>) -> Self {
        Self::Store(error)
    }
}

impl<T> From<CopyFailure<T>> for ReadFailure<T> {
    fn from(error: CopyFailure<T>) -> Self {
        match error {
            CopyFailure::Store(error) => Self::Store(error),
            CopyFailure::Copy(error) => Self::Copy(error),
        }
    }
}

/// a fetch of the account's copy of a file that failed
#[derive(Debug)]
pub(crate) enum FetchFailure<T> {
    /// the account could not be read
    Account(Error<T>),
    /// the platform's store failed
    Store(T),
}

impl<T> From<Error<T>> for FetchFailure<T> {
    fn from(error: Error<T>) -> Self {
        Self::Account(error)
    }
}

impl<T> From<StoreFailure<T>> for FetchFailure<T> {
    fn from(StoreFailure(error): StoreFailure<T>) -> Self {
        Self::Store(error)
    }
}

/// convert the failures a call shares with others into its own error
macro_rules! failures {
    (fetch $($name:ident),+) => {
        $(
            impl<T> From<FetchFailure<T>> for $name<T> {
                fn from(error: FetchFailure<T>) -> Self {
                    match error {
                        FetchFailure::Account(error) => Self::Account(error),
                        FetchFailure::Store(error) => Self::Store(error),
                    }
                }
            }
        )+
    };
    (read $($name:ident),+) => {
        $(
            impl<T> From<ReadFailure<T>> for $name<T> {
                fn from(error: ReadFailure<T>) -> Self {
                    match error {
                        ReadFailure::Store(error) => Self::Store(error),
                        ReadFailure::NotHeld(id) => Self::NotHeld(id),
                        ReadFailure::WrongContent { id, kind } => Self::WrongContent { id, kind },
                        ReadFailure::Copy(error) => Self::Copy(error),
                    }
                }
            }
        )+
    };
    (copy $($name:ident),+) => {
        $(
            impl<T> From<CopyFailure<T>> for $name<T> {
                fn from(error: CopyFailure<T>) -> Self {
                    match error {
                        CopyFailure::Store(error) => Self::Store(error),
                        CopyFailure::Copy(error) => Self::Copy(error),
                    }
                }
            }
        )+
    };
    (not_held $($name:ident),+) => {
        $(
            impl<T> From<NotHeld> for $name<T> {
                fn from(NotHeld(id): NotHeld) -> Self {
                    Self::NotHeld(id)
                }
            }
        )+
    };
}

failures!(fetch SyncError, FetchError, FileError, BodyError, StoreBodyError, PageError, OpenPageError, DefinitionError);
failures!(read ContentError, PageError, OpenPageError);
failures!(copy ContentError, PageError, OpenPageError, DefinitionError, ConflictError);
failures!(not_held ContentError, CopyPagesError, PageError, OpenPageError, DefinitionError);

/// why a library call on a document's or folder's `.content` failed
///
/// The library holds every item's `.content`, so these calls fetch nothing and work offline.
#[derive(Debug)]
#[non_exhaustive]
pub enum ContentError<T> {
    /// the platform's store could not be read or written
    Store(T),
    /// the library does not hold the item
    NotHeld(ItemId),
    /// the `.content` the account holds for the item is missing or not of the item's kind
    WrongContent {
        /// the item
        id: ItemId,
        /// the item's kind
        kind: ItemKind,
    },
    /// the document no longer lists the page
    PageNotFound {
        /// the document
        id: ItemId,
        /// the page
        page: PageId,
    },
    /// the page is of another document
    OtherDocument(PageId),
    /// the local copy the edit builds on could not be read
    Copy(CopyError),
    /// the page list could not be edited
    Edit(ContentEditError),
}

impl<T> Display for ContentError<T> {
    fn fmt(&self, formatter: &mut Formatter<'_>) -> fmt::Result {
        match self {
            Self::Store(_) => write_store(formatter),
            Self::NotHeld(id) => Display::fmt(&NotHeld(*id), formatter),
            Self::WrongContent { id, kind } => write_wrong_content(formatter, *id, *kind),
            Self::PageNotFound { id, page } => write_no_pages(formatter, *id, &[*page]),
            Self::OtherDocument(page) => write!(formatter, "page {page} is of another document"),
            Self::Copy(error) => Display::fmt(error, formatter),
            Self::Edit(_) => formatter.write_str("the page list could not be edited"),
        }
    }
}

impl<T: StdError + 'static> StdError for ContentError<T> {
    fn source(&self) -> Option<&(dyn StdError + 'static)> {
        match self {
            Self::Store(error) => Some(error),
            Self::Copy(error) => error.source(),
            Self::Edit(error) => Some(error),
            Self::NotHeld(_)
            | Self::WrongContent { .. }
            | Self::PageNotFound { .. }
            | Self::OtherDocument(_) => None,
        }
    }
}

/// why a page's [`read`](super::DocumentPage::read) failed
#[derive(Debug)]
#[non_exhaustive]
pub enum PageError<T> {
    /// a call of the library's client failed
    Account(Error<T>),
    /// the platform's store could not be read or written
    Store(T),
    /// the library does not hold the document
    NotHeld(ItemId),
    /// the `.content` the account holds for the document is missing or not a document's
    WrongContent {
        /// the item
        id: ItemId,
        /// the item's kind
        kind: ItemKind,
    },
    /// the document no longer lists the page
    PageNotFound {
        /// the document
        id: ItemId,
        /// the page
        page: PageId,
    },
    /// the page, or the edits to it or to the `.content`, could not be read
    Copy(CopyError),
}

account_error!(library PageError);

impl<T> PageError<T> {
    /// the error of a file of the page that could not be read
    pub(crate) fn of_file(error: FileError<T>) -> Self {
        match error {
            FileError::Account(error) => Self::Account(error),
            FileError::Store(error) => Self::Store(error),
            FileError::NotHeld(id) => Self::NotHeld(id),
        }
    }
}

impl<T: Display> Display for PageError<T> {
    fn fmt(&self, formatter: &mut Formatter<'_>) -> fmt::Result {
        match self {
            Self::Account(error) => Display::fmt(error, formatter),
            Self::Store(_) => write_store(formatter),
            Self::NotHeld(id) => Display::fmt(&NotHeld(*id), formatter),
            Self::WrongContent { id, kind } => write_wrong_content(formatter, *id, *kind),
            Self::PageNotFound { id, page } => write_no_pages(formatter, *id, &[*page]),
            Self::Copy(error) => Display::fmt(error, formatter),
        }
    }
}

impl<T: StdError + 'static> StdError for PageError<T> {
    fn source(&self) -> Option<&(dyn StdError + 'static)> {
        match self {
            Self::Account(error) => error.source(),
            Self::Store(error) => Some(error),
            Self::Copy(error) => error.source(),
            Self::NotHeld(_) | Self::WrongContent { .. } | Self::PageNotFound { .. } => None,
        }
    }
}

/// why a page's [`open`](super::DocumentPage::open) failed
#[derive(Debug)]
#[non_exhaustive]
pub enum OpenPageError<T> {
    /// a call of the library's client failed
    Account(Error<T>),
    /// the platform's store could not be read or written
    Store(T),
    /// the library does not hold the document
    NotHeld(ItemId),
    /// the `.content` the account holds for the document is missing or not a document's
    WrongContent {
        /// the item
        id: ItemId,
        /// the item's kind
        kind: ItemKind,
    },
    /// the document no longer lists the page
    PageNotFound {
        /// the document
        id: ItemId,
        /// the page
        page: PageId,
    },
    /// the document lists no page ids, which
    /// [`set_pages`](super::Document::set_pages) or
    /// [`set_page_count`](super::Document::set_page_count) gives it
    NoPageIds(ItemId),
    /// the page is not a version 6 page, or it or the edits to it could not be read
    Copy(CopyError),
    /// the page is already open, here or as a [`ClientPage`](crate::ClientPage) of the
    /// library's client
    AlreadyOpen(AlreadyOpen),
}

account_error!(library OpenPageError);

impl<T: Display> Display for OpenPageError<T> {
    fn fmt(&self, formatter: &mut Formatter<'_>) -> fmt::Result {
        match self {
            Self::Account(error) => Display::fmt(error, formatter),
            Self::Store(_) => write_store(formatter),
            Self::NotHeld(id) => Display::fmt(&NotHeld(*id), formatter),
            Self::WrongContent { id, kind } => write_wrong_content(formatter, *id, *kind),
            Self::PageNotFound { id, page } => write_no_pages(formatter, *id, &[*page]),
            Self::NoPageIds(id) => write!(formatter, "document {id} lists no page ids"),
            Self::Copy(error) => Display::fmt(error, formatter),
            Self::AlreadyOpen(error) => Display::fmt(error, formatter),
        }
    }
}

impl<T: StdError + 'static> StdError for OpenPageError<T> {
    fn source(&self) -> Option<&(dyn StdError + 'static)> {
        match self {
            Self::Account(error) => error.source(),
            Self::Store(error) => Some(error),
            Self::Copy(error) => error.source(),
            Self::NotHeld(_)
            | Self::WrongContent { .. }
            | Self::PageNotFound { .. }
            | Self::NoPageIds(_)
            | Self::AlreadyOpen(_) => None,
        }
    }
}

/// why a [`Document::copy_pages`](super::Document::copy_pages) or
/// [`DocumentPage::copy_pages_after`](super::DocumentPage::copy_pages_after) failed
#[derive(Debug)]
#[non_exhaustive]
pub enum CopyPagesError<T> {
    /// a call of the library's client failed, fetching a page to copy
    Account(Error<T>),
    /// the platform's store could not be read or written
    Store(T),
    /// the library does not hold a document
    NotHeld(ItemId),
    /// the `.content` the account holds for a document is missing or not a document's
    WrongContent {
        /// the item
        id: ItemId,
        /// the item's kind
        kind: ItemKind,
    },
    /// a page to copy is not a version 6 page, the only version a library writes
    NotVersion6 {
        /// the page's document
        id: ItemId,
        /// the page
        page: PageId,
    },
    /// the library's own copy of a document's `.content` or page, or the edits to it, could
    /// not be read
    LocalCopy {
        /// the document
        id: ItemId,
        /// what is wrong with it
        error: CopyError,
    },
    /// the pages could not be copied
    Refused(CopyRefused),
}

account_error!(library CopyPagesError);

impl<T: Display> Display for CopyPagesError<T> {
    fn fmt(&self, formatter: &mut Formatter<'_>) -> fmt::Result {
        match self {
            Self::Account(error) => Display::fmt(error, formatter),
            Self::Store(_) => write_store(formatter),
            Self::NotHeld(id) => Display::fmt(&NotHeld(*id), formatter),
            Self::WrongContent { id, kind } => write_wrong_content(formatter, *id, *kind),
            Self::NotVersion6 { id, page } => write!(
                formatter,
                "page {page} of document {id} is not a version 6 page, so it cannot be copied"
            ),
            Self::LocalCopy { id, error } => write!(formatter, "document {id}: {error}"),
            Self::Refused(error) => Display::fmt(error, formatter),
        }
    }
}

impl<T: StdError + 'static> StdError for CopyPagesError<T> {
    fn source(&self) -> Option<&(dyn StdError + 'static)> {
        match self {
            Self::Account(error) => error.source(),
            Self::Store(error) => Some(error),
            Self::LocalCopy { error, .. } => error.source(),
            Self::Refused(error) => Some(error),
            Self::NotHeld(_) | Self::WrongContent { .. } | Self::NotVersion6 { .. } => None,
        }
    }
}

impl<T> From<CopyRefused> for CopyPagesError<T> {
    fn from(error: CopyRefused) -> Self {
        Self::Refused(error)
    }
}

impl<T> CopyPagesError<T> {
    /// `error`, met on the `.content` of the document `id`
    pub(crate) fn of_content(id: ItemId, error: ContentError<T>) -> Self {
        let refused = |error| Self::Refused(CopyRefused::Target { id, error });
        match error {
            ContentError::Store(error) => Self::Store(error),
            ContentError::NotHeld(id) => Self::NotHeld(id),
            ContentError::WrongContent { id, kind } => Self::WrongContent { id, kind },
            ContentError::PageNotFound { page, .. } | ContentError::OtherDocument(page) => {
                refused(DocumentEditError::PageNotFound(page))
            }
            ContentError::Copy(error) => Self::LocalCopy { id, error },
            ContentError::Edit(error) => refused(DocumentEditError::PageList(error)),
        }
    }

    /// `error`, met reading a page of the document `id`
    pub(crate) fn of_page(id: ItemId, error: PageError<T>) -> Self {
        match error {
            PageError::Account(error) => Self::Account(error),
            PageError::Store(error) => Self::Store(error),
            PageError::NotHeld(id) => Self::NotHeld(id),
            PageError::WrongContent { id, kind } => Self::WrongContent { id, kind },
            PageError::PageNotFound { id, page } => {
                Self::Refused(CopyRefused::PageNotFound { id, page })
            }
            PageError::Copy(error) => Self::LocalCopy { id, error },
        }
    }
}

/// why a template's [`definition`](super::Template::definition) or
/// [`put_definition`](super::Template::put_definition) failed
#[derive(Debug)]
#[non_exhaustive]
pub enum DefinitionError<T> {
    /// a call of the library's client failed
    Account(Error<T>),
    /// the platform's store could not be read or written
    Store(T),
    /// the library does not hold the template
    NotHeld(ItemId),
    /// the account lists no `.template`, the definition, for the template
    NoDefinition(ItemId),
    /// the definition, or the edits to it, could not be read
    Copy(CopyError),
}

account_error!(library DefinitionError);

impl<T: Display> Display for DefinitionError<T> {
    fn fmt(&self, formatter: &mut Formatter<'_>) -> fmt::Result {
        match self {
            Self::Account(error) => Display::fmt(error, formatter),
            Self::Store(_) => write_store(formatter),
            Self::NotHeld(id) => Display::fmt(&NotHeld(*id), formatter),
            Self::NoDefinition(id) => write!(formatter, "template {id} has no .template"),
            Self::Copy(error) => Display::fmt(error, formatter),
        }
    }
}

impl<T: StdError + 'static> StdError for DefinitionError<T> {
    fn source(&self) -> Option<&(dyn StdError + 'static)> {
        match self {
            Self::Account(error) => error.source(),
            Self::Store(error) => Some(error),
            Self::Copy(error) => error.source(),
            Self::NotHeld(_) | Self::NoDefinition(_) => None,
        }
    }
}

/// why a [`template_drawing`](super::Library::template_drawing) failed
#[cfg(feature = "template")]
#[derive(Debug)]
#[non_exhaustive]
pub enum DrawingError<T> {
    /// a call of the library's client failed
    Account(Error<T>),
    /// the platform's store could not be read or written
    Store(T),
    /// the library does not hold the template item
    NotHeld(ItemId),
    /// the account lists no `.template`, the definition, for the template
    NoDefinition(ItemId),
    /// the template is one the tablet holds that rmapi has no version of
    OnTablet,
    /// the definition, or the edits to it, could not be read
    Copy(CopyError),
    /// the definition could not be laid out
    Layout(LayoutError),
}

#[cfg(feature = "template")]
account_error!(library DrawingError);

#[cfg(feature = "template")]
impl<T> DrawingError<T> {
    /// the error of a definition that could not be read
    pub(crate) fn of_definition(error: DefinitionError<T>) -> Self {
        match error {
            DefinitionError::Account(error) => Self::Account(error),
            DefinitionError::Store(error) => Self::Store(error),
            DefinitionError::NotHeld(id) => Self::NotHeld(id),
            DefinitionError::NoDefinition(id) => Self::NoDefinition(id),
            DefinitionError::Copy(error) => Self::Copy(error),
        }
    }
}

#[cfg(feature = "template")]
impl<T: Display> Display for DrawingError<T> {
    fn fmt(&self, formatter: &mut Formatter<'_>) -> fmt::Result {
        match self {
            Self::Account(error) => Display::fmt(error, formatter),
            Self::Store(_) => write_store(formatter),
            Self::NotHeld(id) => Display::fmt(&NotHeld(*id), formatter),
            Self::NoDefinition(id) => write!(formatter, "template {id} has no .template"),
            Self::OnTablet => formatter
                .write_str("the template is one the tablet holds, which rmapi has no version of"),
            Self::Copy(error) => Display::fmt(error, formatter),
            Self::Layout(error) => Display::fmt(error, formatter),
        }
    }
}

#[cfg(feature = "template")]
impl<T: StdError + 'static> StdError for DrawingError<T> {
    fn source(&self) -> Option<&(dyn StdError + 'static)> {
        match self {
            Self::Account(error) => error.source(),
            Self::Store(error) => Some(error),
            Self::Copy(error) => error.source(),
            Self::Layout(error) => Some(error),
            Self::NotHeld(_) | Self::NoDefinition(_) | Self::OnTablet => None,
        }
    }
}

/// why a document's [`archive`](super::Document::archive) failed
#[cfg(feature = "archive")]
#[derive(Debug)]
#[non_exhaustive]
pub enum ExportError<T> {
    /// a call of the library's client failed
    Account(Error<T>),
    /// the platform's store could not be read or written
    Store(T),
    /// the library does not hold the document
    NotHeld(ItemId),
    /// a page, or the edits to it or to the `.content`, could not be read
    Copy(CopyError),
    /// the archive could not be written
    Unwritable(Cause),
}

#[cfg(feature = "archive")]
account_error!(library ExportError);

#[cfg(feature = "archive")]
impl<T> From<FetchFailure<T>> for ExportError<T> {
    fn from(error: FetchFailure<T>) -> Self {
        match error {
            FetchFailure::Account(error) => Self::Account(error),
            FetchFailure::Store(error) => Self::Store(error),
        }
    }
}

#[cfg(feature = "archive")]
impl<T: Display> Display for ExportError<T> {
    fn fmt(&self, formatter: &mut Formatter<'_>) -> fmt::Result {
        match self {
            Self::Account(error) => Display::fmt(error, formatter),
            Self::Store(_) => write_store(formatter),
            Self::NotHeld(id) => Display::fmt(&NotHeld(*id), formatter),
            Self::Copy(error) => Display::fmt(error, formatter),
            Self::Unwritable(_) => formatter.write_str("the archive could not be written"),
        }
    }
}

#[cfg(feature = "archive")]
impl<T: StdError + 'static> StdError for ExportError<T> {
    fn source(&self) -> Option<&(dyn StdError + 'static)> {
        match self {
            Self::Account(error) => error.source(),
            Self::Store(error) => Some(error),
            Self::Copy(error) => error.source(),
            Self::Unwritable(cause) => Some(cause.error()),
            Self::NotHeld(_) => None,
        }
    }
}

/// why a conflict's [`bytes`](super::Conflict::bytes) failed
#[derive(Debug)]
#[non_exhaustive]
pub enum ConflictError<T> {
    /// the platform's store could not be read or written
    Store(T),
    /// the local copy could not be read
    Copy(CopyError),
    /// the conflict was discarded, and its local copy with it
    Discarded,
}

impl<T> Display for ConflictError<T> {
    fn fmt(&self, formatter: &mut Formatter<'_>) -> fmt::Result {
        match self {
            Self::Store(_) => write_store(formatter),
            Self::Copy(error) => Display::fmt(error, formatter),
            Self::Discarded => formatter.write_str("the conflict was discarded"),
        }
    }
}

impl<T> StdError for ConflictError<T>
where
    T: StdError + 'static,
{
    fn source(&self) -> Option<&(dyn StdError + 'static)> {
        match self {
            Self::Store(error) => Some(error),
            Self::Copy(error) => error.source(),
            Self::Discarded => None,
        }
    }
}

/// why a [`sync`](super::Library::sync) failed
#[derive(Debug)]
#[non_exhaustive]
pub enum SyncError<T> {
    /// a call of the library's client failed, or the platform answered a batch of store
    /// questions with the wrong number of answers
    Account(Error<T>),
    /// the platform's store could not be read or written
    Store(T),
    /// the library could not be saved through the platform's state store
    Save(T),
}

account_error!(library SyncError);

impl<T: Display> Display for SyncError<T> {
    fn fmt(&self, formatter: &mut Formatter<'_>) -> fmt::Result {
        match self {
            Self::Account(error) => Display::fmt(error, formatter),
            Self::Store(_) => write_store(formatter),
            Self::Save(_) => formatter.write_str("the library could not be saved"),
        }
    }
}

impl<T> StdError for SyncError<T>
where
    T: StdError + 'static,
{
    fn source(&self) -> Option<&(dyn StdError + 'static)> {
        match self {
            Self::Account(error) => error.source(),
            Self::Store(error) | Self::Save(error) => Some(error),
        }
    }
}

/// why a library call that may fetch the account's copy of a file failed: an
/// [`OpenPage::close`](super::OpenPage::close) or
/// [`prune_store`](super::Library::prune_store)
#[derive(Debug)]
#[non_exhaustive]
pub enum FetchError<T> {
    /// a call of the library's client failed
    Account(Error<T>),
    /// the platform's store could not be read or written
    Store(T),
}

account_error!(library FetchError);

impl<T: Display> Display for FetchError<T> {
    fn fmt(&self, formatter: &mut Formatter<'_>) -> fmt::Result {
        match self {
            Self::Account(error) => Display::fmt(error, formatter),
            Self::Store(_) => write_store(formatter),
        }
    }
}

impl<T> StdError for FetchError<T>
where
    T: StdError + 'static,
{
    fn source(&self) -> Option<&(dyn StdError + 'static)> {
        match self {
            Self::Account(error) => error.source(),
            Self::Store(error) => Some(error),
        }
    }
}

/// why reading an item's files failed: an [`EntryFile::bytes`](super::EntryFile::bytes) or
/// a [`local_size_bytes`](super::Document::local_size_bytes)
#[derive(Debug)]
#[non_exhaustive]
pub enum FileError<T> {
    /// a call of the library's client failed
    Account(Error<T>),
    /// the platform's store could not be read or written
    Store(T),
    /// the library does not hold the item
    NotHeld(ItemId),
}

account_error!(library FileError);

impl<T: Display> Display for FileError<T> {
    fn fmt(&self, formatter: &mut Formatter<'_>) -> fmt::Result {
        match self {
            Self::Account(error) => Display::fmt(error, formatter),
            Self::Store(_) => write_store(formatter),
            Self::NotHeld(id) => Display::fmt(&NotHeld(*id), formatter),
        }
    }
}

impl<T> StdError for FileError<T>
where
    T: StdError + 'static,
{
    fn source(&self) -> Option<&(dyn StdError + 'static)> {
        match self {
            Self::Account(error) => error.source(),
            Self::Store(error) => Some(error),
            Self::NotHeld(_) => None,
        }
    }
}

/// why [`sync_until_sent`](super::Library::sync_until_sent) stopped with edits still queued
#[derive(Debug)]
#[non_exhaustive]
pub enum UntilSentError<T> {
    /// a sync failed in a way an immediate retry would not get past, such as being offline
    Sync(SyncError<T>),
    /// the timeout passed, or what was given to stop the call ended, with edits left to send;
    /// with the last pass's failure if it failed
    TimedOut(Option<Error<T>>),
    /// edits made before the call are of these items, which the account holds in a form the
    /// library cannot read, so a sync does not send them
    Withheld(Box<[ItemId]>),
}

impl<T> UntilSentError<T> {
    /// whether the root moved on past the generation sent, through every retry
    #[must_use]
    pub fn is_generation_conflict(&self) -> bool {
        self.account().is_some_and(Error::is_generation_conflict)
    }

    /// whether the account could not be reached
    #[must_use]
    pub fn is_offline(&self) -> bool {
        self.account().is_some_and(Error::is_offline)
    }

    /// whether the account refused the session
    #[must_use]
    pub fn is_unauthorized(&self) -> bool {
        self.account().is_some_and(Error::is_unauthorized)
    }

    /// the http status of a refusal
    #[must_use]
    pub fn status(&self) -> Option<u16> {
        self.account().and_then(Error::status)
    }

    /// whether the same call may succeed later
    #[must_use]
    pub fn is_transient(&self) -> bool {
        match self {
            Self::Sync(error) => error.is_transient(),
            Self::TimedOut(_) => true,
            Self::Withheld(_) => false,
        }
    }

    /// the account's error, if that is what failed
    const fn account(&self) -> Option<&Error<T>> {
        match self {
            Self::Sync(error) => error.account(),
            Self::TimedOut(last) => last.as_ref(),
            Self::Withheld(_) => None,
        }
    }
}

impl<T: Display> Display for UntilSentError<T> {
    fn fmt(&self, formatter: &mut Formatter<'_>) -> fmt::Result {
        match self {
            Self::Sync(error) => Display::fmt(error, formatter),
            Self::TimedOut(Some(_)) => {
                formatter.write_str("the sync ran out of time with edits still queued")
            }
            Self::TimedOut(None) => formatter.write_str(
                "the sync ran out of time with edits still queued, as other clients kept writing first",
            ),
            Self::Withheld(_) => formatter.write_str(
                "edits made before this sync are of items the library cannot read in the account, and are not sent",
            ),
        }
    }
}

impl<T> StdError for UntilSentError<T>
where
    T: StdError + 'static,
{
    fn source(&self) -> Option<&(dyn StdError + 'static)> {
        match self {
            Self::Sync(error) => error.source(),
            Self::TimedOut(Some(error)) => Some(error),
            Self::TimedOut(None) | Self::Withheld(_) => None,
        }
    }
}
