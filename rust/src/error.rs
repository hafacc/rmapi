//! the errors of this crate

use crate::entities::ItemId;
#[cfg(feature = "page")]
use crate::entities::PageId;
#[cfg(feature = "client")]
use crate::entities::{BodyKind, DocumentRef, ItemKind, ItemRef};
#[cfg(feature = "client")]
use crate::kind::{self, Kind};

use crate::files::FileRole;

use crate::hash::HASH_LEN;
use crate::platform::Platform;
use crate::raw::BlobName;
use bytes::Bytes;
use std::error::Error as StdError;
use std::fmt::{self, Debug, Display, Formatter};

/// the causes another error can hold, each a dependency's error behind a type of this crate
macro_rules! causes {
    ($(
        $(#[cfg($cfg:meta)])*
        $variant:ident($wrapper:ident, $inner:ty) = $doc:literal;
    )*) => {
        /// the error of a dependency that another error holds, which its `source` returns
        ///
        /// Each case shows the dependency's message and its `source` chain, without naming
        /// the dependency's type.
        #[derive(Debug)]
        #[non_exhaustive]
        pub enum Cause {
            $(
                $(#[cfg($cfg)])*
                #[doc = $doc]
                $variant($wrapper),
            )*
        }

        impl Cause {
            /// `error` as a cause
            pub(crate) fn of(error: impl IntoCause) -> Self {
                error.into_cause()
            }

            /// the error held, for the holder's `source` to return
            pub(crate) fn error(&self) -> &(dyn StdError + 'static) {
                match self {
                    $(
                        $(#[cfg($cfg)])*
                        Self::$variant(error) => error,
                    )*
                }
            }
        }

        $(
            $(#[cfg($cfg)])*
            #[doc = $doc]
            pub struct $wrapper($inner);

            $(#[cfg($cfg)])*
            impl Debug for $wrapper {
                fn fmt(&self, formatter: &mut Formatter<'_>) -> fmt::Result {
                    Debug::fmt(&self.0, formatter)
                }
            }

            $(#[cfg($cfg)])*
            impl Display for $wrapper {
                fn fmt(&self, formatter: &mut Formatter<'_>) -> fmt::Result {
                    Display::fmt(&self.0, formatter)
                }
            }

            $(#[cfg($cfg)])*
            impl StdError for $wrapper {
                fn source(&self) -> Option<&(dyn StdError + 'static)> {
                    self.0.source()
                }
            }

            $(#[cfg($cfg)])*
            impl IntoCause for $inner {
                fn into_cause(self) -> Cause {
                    Cause::$variant($wrapper(self))
                }
            }
        )*
    };
}

#[cfg(all(test, feature = "native"))]
impl HttpError {
    /// reqwest's error, for a test to look into
    pub(crate) const fn inner(&self) -> &reqwest::Error {
        &self.0
    }
}

/// a dependency's error that a [`Cause`] holds
pub(crate) trait IntoCause {
    /// the cause holding this error
    fn into_cause(self) -> Cause;
}

causes! {
    Json(JsonError, serde_json::Error) = "json that did not parse as expected";
    #[cfg(feature = "page")]
    Postcard(PostcardError, postcard::Error) = "a saved library state that did not decode";
    #[cfg(feature = "archive")]
    Zip(ZipError, zip::result::ZipError) = "a zip archive that could not be read or written";
    #[cfg(feature = "native")]
    Http(HttpError, reqwest::Error) = "an http request that failed";
    #[cfg(feature = "native")]
    Socket(SocketError, tokio_tungstenite::tungstenite::Error) = "a notification socket that failed";
}

/// something the account sent did not match what this crate expects
#[derive(Debug)]
pub struct ValidationError {
    kind: ValidationErrorKind,
    text: Option<String>,
}

impl ValidationError {
    pub(crate) const fn new(kind: ValidationErrorKind) -> Self {
        Self { kind, text: None }
    }

    pub(crate) fn with_text(mut self, text: impl Into<String>) -> Self {
        self.text = Some(text.into());
        self
    }

    /// why validation failed
    #[must_use]
    #[expect(
        clippy::missing_const_for_fn,
        reason = "const would promise how the error holds its cause"
    )]
    pub fn kind(&self) -> &ValidationErrorKind {
        &self.kind
    }

    /// the text that failed, if it came from the server
    #[must_use]
    pub fn text(&self) -> Option<&str> {
        self.text.as_deref()
    }
}

impl From<ValidationErrorKind> for ValidationError {
    fn from(kind: ValidationErrorKind) -> Self {
        Self::new(kind)
    }
}

impl Display for ValidationError {
    fn fmt(&self, formatter: &mut Formatter<'_>) -> fmt::Result {
        Display::fmt(&self.kind, formatter)
    }
}

impl StdError for ValidationError {
    fn source(&self) -> Option<&(dyn StdError + 'static)> {
        self.kind.source()
    }
}

/// why a [`ValidationError`] was raised
#[derive(Debug)]
#[non_exhaustive]
pub enum ValidationErrorKind {
    /// a json payload did not decode into the type it should be
    Json(Cause),
    /// a blob's bytes do not match its hash
    HashMismatch {
        /// the file
        file: BlobName,
        /// the hash it was asked for by
        hash: FileHash,
    },
    /// a blob that should be text is not utf-8
    NotUtf8 {
        /// the file
        file: BlobName,
    },
    /// not a file hash
    NotAHash {
        /// the text
        text: String,
    },
    /// not a lower-case uuid
    NotAUuid {
        /// the text
        text: String,
    },
    /// an account reports a schema version this crate does not implement
    UnsupportedSchema {
        /// the version
        version: u32,
    },
    /// an index names a schema version this crate does not implement
    UnsupportedIndexSchema {
        /// the index's version line
        version: String,
    },
    /// an entry line has a type this crate does not implement
    UnsupportedEntryType {
        /// the type
        kind: u32,
    },
    /// an entry index has no lines at all
    EmptyIndex,
    /// a schema 4 index has no info line
    NoInfoLine,
    /// a schema 4 info line does not have its four fields
    MalformedInfoLine {
        /// the line
        line: String,
    },
    /// a schema 4 info line's entry count is not a number
    NotACount {
        /// the text
        text: String,
    },
    /// a schema 4 info line's size is not a number
    NotASize {
        /// the text
        text: String,
    },
    /// a schema 4 index lists a different number of entries than it declares
    EntryCount {
        /// the count the info line declares
        declared: usize,
        /// the entries it lists
        listed: usize,
    },
    /// an entry line does not have its five fields, or one is not a number
    MalformedEntryLine {
        /// the line
        line: String,
    },
    /// the account answered a registration with something that is not a device token
    DeviceToken(crate::auth::TokenError),
    /// the account answered with something that is not a session token
    SessionToken(crate::auth::TokenError),
    /// the account answered with a session token of another device than the client's
    SessionDevice(crate::auth::OtherDevice),
    /// an item's index lacks a file every item of its kind has
    MissingFile {
        /// the item
        id: ItemId,
        /// the file
        file: FileRole,
    },
    /// a page's file is not a `.rm` page
    #[cfg(feature = "page")]
    Page {
        /// the document
        id: ItemId,
        /// the page
        page: PageId,
        /// why it could not be read
        error: crate::files::page::ReadError,
    },
    /// a notification frame is not json of the shape expected
    Notification(Cause),
    /// a notification frame is binary
    BinaryNotification {
        /// the number of bytes it held
        length: usize,
    },
    /// a notification has no `message` object
    NoNotificationMessage,
    /// a notification's message names no event
    NoNotificationEvent,
}

use crate::entities::FileHash;

impl Display for ValidationErrorKind {
    fn fmt(&self, formatter: &mut Formatter<'_>) -> fmt::Result {
        match self {
            Self::Json(_) => formatter.write_str("json from the account does not decode"),
            Self::HashMismatch { file, hash } => {
                write!(formatter, "blob '{file}' does not match its hash {hash}")
            }
            Self::NotUtf8 { file } => {
                write!(formatter, "blob '{file}' is not utf-8")
            }
            Self::NotAHash { text } => write!(
                formatter,
                "'{text}' is not a {HASH_LEN}-character lower-case hex hash"
            ),
            Self::NotAUuid { text } => {
                write!(formatter, "'{text}' is not a lower-case hyphenated uuid")
            }
            Self::UnsupportedSchema { version } => {
                write!(
                    formatter,
                    "account schema version {version} is not supported"
                )
            }
            Self::UnsupportedIndexSchema { version } => {
                write!(
                    formatter,
                    "index schema version '{version}' is not supported"
                )
            }
            Self::UnsupportedEntryType { kind } => {
                write!(formatter, "entry type {kind} is not supported")
            }
            Self::EmptyIndex => formatter.write_str("an entry index is empty"),
            Self::NoInfoLine => formatter.write_str("a schema 4 index has no info line"),
            Self::MalformedInfoLine { line } => {
                write!(formatter, "schema 4 info line '{line}' cannot be read")
            }
            Self::NotACount { text } => {
                write!(formatter, "'{text}' is not an entry count")
            }
            Self::NotASize { text } => write!(formatter, "'{text}' is not a size"),
            Self::EntryCount { declared, listed } => write!(
                formatter,
                "a schema 4 index declares {declared} entries and lists {listed}"
            ),
            Self::MalformedEntryLine { line } => {
                write!(formatter, "entry line '{line}' cannot be read")
            }
            Self::DeviceToken(_) => {
                formatter.write_str("the account's answer is not a device token")
            }
            Self::SessionToken(_) => {
                formatter.write_str("the account's answer is not a session token")
            }
            Self::SessionDevice(_) => {
                formatter.write_str("the account's session token is another device's")
            }
            Self::MissingFile { id, file } => {
                write!(formatter, "item {id} has no {file} file")
            }
            #[cfg(feature = "page")]
            Self::Page { id, page, .. } => {
                write!(formatter, "page {page} of document {id} could not be read")
            }
            Self::Notification(_) => formatter.write_str("a notification is not the json expected"),
            Self::BinaryNotification { length } => {
                write!(formatter, "a notification arrived as {length} binary bytes")
            }
            Self::NoNotificationMessage => formatter.write_str("a notification carried no message"),
            Self::NoNotificationEvent => formatter.write_str("a notification carried no event"),
        }
    }
}

impl StdError for ValidationErrorKind {
    fn source(&self) -> Option<&(dyn StdError + 'static)> {
        match self {
            Self::Json(cause) | Self::Notification(cause) => Some(cause.error()),
            Self::DeviceToken(error) => Some(error),
            Self::SessionToken(error) => Some(error),
            Self::SessionDevice(error) => Some(error),
            #[cfg(feature = "page")]
            Self::Page { error, .. } => Some(error),
            _ => None,
        }
    }
}

/// the client already holds a copy of the page
#[cfg(feature = "page")]
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[non_exhaustive]
pub struct AlreadyOpen {
    /// the document
    pub id: ItemId,
    /// the page
    pub page: PageId,
}

#[cfg(feature = "page")]
impl Display for AlreadyOpen {
    fn fmt(&self, formatter: &mut Formatter<'_>) -> fmt::Result {
        let Self { id, page } = self;
        write!(formatter, "page {page} of document {id} is already open")
    }
}

#[cfg(feature = "page")]
impl StdError for AlreadyOpen {}

/// a refused [`adopt`](crate::ClientFiles::adopt): the client already holds a copy of the
/// page, and the page given back
#[cfg(feature = "client")]
#[derive(Debug, Clone)]
#[non_exhaustive]
pub struct AdoptError {
    /// the page already open
    pub open: AlreadyOpen,
    /// the page given to adopt
    pub value: Box<crate::files::page::Page>,
}

#[cfg(feature = "client")]
impl Display for AdoptError {
    fn fmt(&self, formatter: &mut Formatter<'_>) -> fmt::Result {
        Display::fmt(&self.open, formatter)
    }
}

#[cfg(feature = "client")]
impl StdError for AdoptError {}

/// an error any request to the cloud can end in
///
/// `T` is the platform's own error, which [`Transport`](Error::Transport) holds. A call that
/// can also fail in a way of its own returns an error that holds this one as its `Account`,
/// such as `ItemError`. [`is_transient`](Error::is_transient),
/// [`is_offline`](Error::is_offline), [`is_unauthorized`](Error::is_unauthorized) and
/// [`is_generation_conflict`](Error::is_generation_conflict) classify an error, and each
/// error holding one has all four too.
///
/// # Examples
///
/// ```
/// use rmapi::{Bytes, Error};
///
/// let error: Error<std::io::Error> = Error::Status {
///     status: 503,
///     body: Bytes::new(),
/// };
/// assert!(error.is_transient());
/// assert!(!error.is_unauthorized());
/// ```
#[derive(Debug)]
#[non_exhaustive]
#[expect(
    clippy::error_impl_error,
    reason = "the crate's one error, which callers write as `rmapi::Error`"
)]
pub enum Error<T> {
    /// the request got no answer
    Transport(T),
    /// another client wrote the root first
    GenerationConflict {
        /// the stale generation this client sent
        sent: crate::raw::Generation,
    },
    /// the server answered outside 2xx
    Status {
        /// the http status
        status: u16,
        /// the body, which [`Display`] shows as text
        body: Bytes,
    },
    /// something the account sent did not match what this crate expects
    Validation(ValidationError),
    /// the platform gave a different number of answers than it was asked for
    Unanswered {
        /// the number asked
        asked: usize,
        /// the number answered
        answered: usize,
    },
}

impl<T> Error<T> {
    /// whether another client wrote the root first
    #[must_use]
    #[expect(
        clippy::missing_const_for_fn,
        reason = "const would promise how the error holds its cause"
    )]
    pub fn is_generation_conflict(&self) -> bool {
        matches!(self, Self::GenerationConflict { .. })
    }

    /// whether the request got no answer
    #[must_use]
    #[expect(
        clippy::missing_const_for_fn,
        reason = "const would promise how the error holds its cause"
    )]
    pub fn is_offline(&self) -> bool {
        matches!(self, Self::Transport(_))
    }

    /// whether the account refused the session with a 401 or 403
    #[must_use]
    pub fn is_unauthorized(&self) -> bool {
        self.status().is_some_and(refuses_session)
    }

    /// whether the same call may succeed later, after no answer, a 408, 429 or 5xx, a lost
    /// race, or a blob that did not match its hash
    #[must_use]
    pub fn is_transient(&self) -> bool {
        match self {
            Self::Transport(_) | Self::GenerationConflict { .. } => true,
            Self::Status { status, .. } => matches!(status, 408 | 429 | 500..=599),
            Self::Validation(invalid) => {
                matches!(invalid.kind(), ValidationErrorKind::HashMismatch { .. })
            }
            Self::Unanswered { .. } => false,
        }
    }

    /// whether one file is lost or malformed, which no later call would change
    #[cfg(feature = "client")]
    pub(crate) fn is_unreadable(&self) -> bool {
        match self {
            Self::Status { status, .. } => *status == 404,
            Self::Validation(_) => !self.is_transient(),
            _ => false,
        }
    }

    /// the http status of a refusal
    #[must_use]
    #[expect(
        clippy::missing_const_for_fn,
        reason = "const would promise how the error holds its cause"
    )]
    pub fn status(&self) -> Option<u16> {
        match self {
            Self::Status { status, .. } => Some(*status),
            _ => None,
        }
    }
}

impl<T> From<ValidationError> for Error<T> {
    fn from(error: ValidationError) -> Self {
        Self::Validation(error)
    }
}

impl<T> From<ValidationErrorKind> for Error<T> {
    fn from(kind: ValidationErrorKind) -> Self {
        Self::Validation(ValidationError::new(kind))
    }
}

impl<T: Display> Display for Error<T> {
    fn fmt(&self, formatter: &mut Formatter<'_>) -> fmt::Result {
        match self {
            Self::Transport(_) => formatter.write_str("the request got no answer"),
            Self::GenerationConflict { sent } => {
                write!(
                    formatter,
                    "root generation {sent} is out of date, read the root and try again"
                )
            }
            Self::Status { status, body } => {
                let body = String::from_utf8_lossy(body);
                write!(formatter, "reMarkable answered {status}: {body}")
            }
            Self::Validation(_) => {
                formatter.write_str("the account sent something this crate cannot read")
            }
            Self::Unanswered { asked, answered } => write!(
                formatter,
                "the platform gave {answered} answers to {asked} requests"
            ),
        }
    }
}

impl<T: StdError + 'static> StdError for Error<T> {
    fn source(&self) -> Option<&(dyn StdError + 'static)> {
        match self {
            Self::Transport(error) => Some(error),
            Self::Validation(error) => Some(error),
            Self::GenerationConflict { .. } | Self::Status { .. } | Self::Unanswered { .. } => None,
        }
    }
}

/// an error a call's retry after a lost race looks into
#[cfg(feature = "client")]
pub(crate) trait Conflicted {
    /// whether another client wrote the root first
    fn lost_race(&self) -> bool;

    /// whether a root another client has since moved on from could explain it: a lost race,
    /// or a check that its index refused
    fn may_be_stale(&self) -> bool;
}

#[cfg(feature = "client")]
impl<T> Conflicted for Error<T> {
    fn lost_race(&self) -> bool {
        Self::is_generation_conflict(self)
    }

    fn may_be_stale(&self) -> bool {
        Self::is_generation_conflict(self)
    }
}

/// the classifying calls of an error with an `Account` variant, and its conversions
#[cfg(feature = "client")]
#[cfg_attr(
    not(feature = "library"),
    expect(
        unused_macro_rules,
        reason = "the library's errors use the `library` rule"
    )
)]
macro_rules! account_error {
    ($name:ident) => {
        $crate::error::account_error!(@impl [T] $name<T>);
        $crate::error::account_error!(@write [T] $name<T>);
    };
    ($name:ident<K>) => {
        $crate::error::account_error!(@impl [T, K: $crate::kind::Kind] $name<T, K>);
        $crate::error::account_error!(@write [T, K: $crate::kind::Kind] $name<T, K>);
    };
    // an error of a call that never writes the root, so never of a generation conflict
    (read $name:ident) => {
        $crate::error::account_error!(@impl [T] $name<T>);
    };
    // a library error, which no account check of the caller's turns into
    (library $name:ident) => {
        $crate::error::account_error!(@calls [T] $name<T>);
        $crate::error::account_error!(@account [T] $name<T>);
        $crate::error::account_error!(@write [T] $name<T>);
    };
    (@write [$($param:tt)+] $error:ty) => {
        impl<$($param)+> $error {
            /// whether the root moved on past the generation sent, through every retry
            #[must_use]
            pub fn is_generation_conflict(&self) -> bool {
                self.account()
                    .is_some_and($crate::error::Error::is_generation_conflict)
            }
        }

        impl<$($param)+> $crate::error::Conflicted for $error {
            fn lost_race(&self) -> bool {
                Self::is_generation_conflict(self)
            }

            fn may_be_stale(&self) -> bool {
                self.account()
                    .is_none_or($crate::error::Error::is_generation_conflict)
            }
        }
    };
    (@impl [$($param:tt)+] $error:ty) => {
        $crate::error::account_error!(@calls [$($param)+] $error);
        $crate::error::account_error!(@account [$($param)+] $error);

        impl<$($param)+> From<$crate::error::ValidationErrorKind> for $error {
            fn from(kind: $crate::error::ValidationErrorKind) -> Self {
                Self::Account(kind.into())
            }
        }
    };
    (@account [$($param:tt)+] $error:ty) => {
        impl<$($param)+> From<$crate::error::Error<T>> for $error {
            fn from(error: $crate::error::Error<T>) -> Self {
                Self::Account(error)
            }
        }
    };
    (@calls [$($param:tt)+] $error:ty) => {
        impl<$($param)+> $error {
            /// whether the request got no answer
            #[must_use]
            pub fn is_offline(&self) -> bool {
                self.account().is_some_and($crate::error::Error::is_offline)
            }

            /// whether the account refused the session with a 401 or 403
            #[must_use]
            pub fn is_unauthorized(&self) -> bool {
                self.account()
                    .is_some_and($crate::error::Error::is_unauthorized)
            }

            /// whether the same call may succeed later
            #[must_use]
            pub fn is_transient(&self) -> bool {
                self.account()
                    .is_some_and($crate::error::Error::is_transient)
            }

            /// the http status of a refusal
            #[must_use]
            pub fn status(&self) -> Option<u16> {
                self.account().and_then($crate::error::Error::status)
            }

            /// the account's error, if that is what failed
            pub(crate) const fn account(&self) -> Option<&$crate::error::Error<T>> {
                match self {
                    Self::Account(error) => Some(error),
                    _ => None,
                }
            }
        }
    };
}

#[cfg(feature = "client")]
pub(crate) use account_error;

/// why [`Client::check_kind`](crate::Client::check_kind) failed
#[cfg(feature = "client")]
#[derive(Debug)]
#[non_exhaustive]
pub enum KindError<T> {
    /// the item's `.metadata` could not be read
    Account(Error<T>),
    /// the item is of another kind than the one asked for
    WrongKind {
        /// the item
        id: ItemId,
        /// the kind asked for
        expected: ItemKind,
        /// the kind the item is
        actual: ItemKind,
    },
}

#[cfg(feature = "client")]
account_error!(KindError);

#[cfg(feature = "client")]
impl<T: Display> Display for KindError<T> {
    fn fmt(&self, formatter: &mut Formatter<'_>) -> fmt::Result {
        match self {
            Self::Account(error) => Display::fmt(error, formatter),
            Self::WrongKind {
                id,
                expected,
                actual,
            } => write!(
                formatter,
                "item {id} is a {}, not a {}",
                kind_name(*actual),
                kind_name(*expected)
            ),
        }
    }
}

#[cfg(feature = "client")]
impl<T: StdError + 'static> StdError for KindError<T> {
    fn source(&self) -> Option<&(dyn StdError + 'static)> {
        match self {
            Self::Account(error) => error.source(),
            Self::WrongKind { .. } => None,
        }
    }
}

/// why [`ClientContent::set_page_count`](crate::ClientFile::set_page_count) failed
#[cfg(feature = "client")]
#[derive(Debug)]
#[non_exhaustive]
pub enum PageCountError<T> {
    /// the document's files could not be listed
    Account(Error<T>),
    /// the document's page ids cannot be set to a count
    Edit(crate::files::ContentEditError),
}

#[cfg(feature = "client")]
account_error!(PageCountError);

#[cfg(feature = "client")]
impl<T: Display> Display for PageCountError<T> {
    fn fmt(&self, formatter: &mut Formatter<'_>) -> fmt::Result {
        match self {
            Self::Account(error) => Display::fmt(error, formatter),
            Self::Edit(error) => Display::fmt(error, formatter),
        }
    }
}

#[cfg(feature = "client")]
impl<T: StdError + 'static> StdError for PageCountError<T> {
    fn source(&self) -> Option<&(dyn StdError + 'static)> {
        match self {
            Self::Account(error) => error.source(),
            Self::Edit(error) => Some(error),
        }
    }
}

#[cfg(feature = "client")]
impl<T> From<crate::files::ContentEditError> for PageCountError<T> {
    fn from(error: crate::files::ContentEditError) -> Self {
        Self::Edit(error)
    }
}

/// why [`ClientContent::copy_pages`](crate::ClientFile::copy_pages) or
/// [`copy_pages_after`](crate::ClientFile::copy_pages_after) failed
#[cfg(feature = "client")]
#[derive(Debug)]
#[non_exhaustive]
pub enum CopyPagesError<T> {
    /// the source's file list, or a page's `.rm` file or layer names, could not be read
    Account(Error<T>),
    /// the pages could not be copied
    Refused(crate::files::CopyRefused),
}

#[cfg(feature = "client")]
account_error!(read CopyPagesError);

#[cfg(feature = "client")]
impl<T: Display> Display for CopyPagesError<T> {
    fn fmt(&self, formatter: &mut Formatter<'_>) -> fmt::Result {
        match self {
            Self::Account(error) => Display::fmt(error, formatter),
            Self::Refused(error) => Display::fmt(error, formatter),
        }
    }
}

#[cfg(feature = "client")]
impl<T: StdError + 'static> StdError for CopyPagesError<T> {
    fn source(&self) -> Option<&(dyn StdError + 'static)> {
        match self {
            Self::Account(error) => error.source(),
            Self::Refused(error) => Some(error),
        }
    }
}

#[cfg(feature = "client")]
impl<T> From<crate::files::CopyRefused> for CopyPagesError<T> {
    fn from(error: crate::files::CopyRefused) -> Self {
        Self::Refused(error)
    }
}

/// why a push of files read through a client failed, for a reference of kind `K`
#[cfg(feature = "client")]
#[derive(Debug)]
#[non_exhaustive]
pub enum PushError<T, K: Kind = kind::Any> {
    /// a request failed
    Account(Error<T>),
    /// the account no longer lists the item
    NotFound(ItemId),
    /// the account's copy of the file changed since the read
    HashChanged {
        /// the item as the account lists it now
        current: ItemRef<K>,
    },
    /// the document does not list a page whose file was to be written
    PageNotFound {
        /// the document
        id: ItemId,
        /// the page
        page: PageId,
    },
    /// a `.content` lists a page copied into it whose `.rm` file is not in the same push, so
    /// the copy would show blank
    CopyNotPushed {
        /// the document
        id: ItemId,
        /// the copy
        page: PageId,
    },
    /// the edits could not be merged onto the account's newer copy
    Merge(FileMergeError),
    /// a template's `.metadata` and its definition in one push each give it a different new
    /// name
    TwoNames {
        /// the template
        id: ItemId,
    },
}

#[cfg(feature = "client")]
account_error!(PushError<K>);

#[cfg(feature = "client")]
impl<T, K: Kind> PushError<T, K> {
    /// the same error, for a reference of kind `L`
    pub(crate) fn retyped<L: Kind>(self) -> PushError<T, L> {
        match self {
            Self::Account(error) => PushError::Account(error),
            Self::NotFound(id) => PushError::NotFound(id),
            Self::HashChanged { current } => PushError::HashChanged {
                current: ItemRef::assume_of(current.untyped()),
            },
            Self::PageNotFound { id, page } => PushError::PageNotFound { id, page },
            Self::CopyNotPushed { id, page } => PushError::CopyNotPushed { id, page },
            Self::Merge(error) => PushError::Merge(error),
            Self::TwoNames { id } => PushError::TwoNames { id },
        }
    }
}

#[cfg(feature = "client")]
impl<T: Display, K: Kind> Display for PushError<T, K> {
    fn fmt(&self, formatter: &mut Formatter<'_>) -> fmt::Result {
        match self {
            Self::Account(error) => Display::fmt(error, formatter),
            Self::NotFound(id) => write_not_found(formatter, *id),
            Self::HashChanged { current } => write_hash_changed(formatter, current.untyped()),
            Self::PageNotFound { id, page } => write_no_pages(formatter, *id, &[*page]),
            Self::CopyNotPushed { id, page } => write!(
                formatter,
                "document {id} lists the copy {page}, whose .rm file is not in the push"
            ),
            Self::Merge(error) => Display::fmt(error, formatter),
            Self::TwoNames { id } => write!(
                formatter,
                "template {id} is given one new name by its .metadata and another by its definition"
            ),
        }
    }
}

#[cfg(feature = "client")]
impl<T: StdError + 'static, K: Debug + Kind> StdError for PushError<T, K> {
    fn source(&self) -> Option<&(dyn StdError + 'static)> {
        match self {
            Self::Account(error) => error.source(),
            Self::NotFound(_)
            | Self::HashChanged { .. }
            | Self::PageNotFound { .. }
            | Self::CopyNotPushed { .. }
            | Self::TwoNames { .. } => None,
            Self::Merge(error) => error.source(),
        }
    }
}

#[cfg(feature = "client")]
impl<T, K: Kind> From<PullError<T>> for PushError<T, K> {
    fn from(error: PullError<T>) -> Self {
        match error {
            PullError::Account(error) => Self::Account(error),
            PullError::NotFound(id) => Self::NotFound(id),
            PullError::Merge(error) => Self::Merge(error),
        }
    }
}

/// why a pull of files read through a client failed
#[cfg(feature = "client")]
#[derive(Debug)]
#[non_exhaustive]
pub enum PullError<T> {
    /// a request failed
    Account(Error<T>),
    /// the account no longer lists the item
    NotFound(ItemId),
    /// the edits could not be merged onto the account's newer copy
    Merge(FileMergeError),
}

#[cfg(feature = "client")]
account_error!(read PullError);

#[cfg(feature = "client")]
impl<T: Display> Display for PullError<T> {
    fn fmt(&self, formatter: &mut Formatter<'_>) -> fmt::Result {
        match self {
            Self::Account(error) => Display::fmt(error, formatter),
            Self::NotFound(id) => write_not_found(formatter, *id),
            Self::Merge(error) => Display::fmt(error, formatter),
        }
    }
}

#[cfg(feature = "client")]
impl<T: StdError + 'static> StdError for PullError<T> {
    fn source(&self) -> Option<&(dyn StdError + 'static)> {
        match self {
            Self::Account(error) => error.source(),
            Self::NotFound(_) => None,
            Self::Merge(error) => error.source(),
        }
    }
}

/// why a [`Batch`](crate::Batch) refused a file
#[cfg(feature = "client")]
#[derive(Debug, Clone, PartialEq, Eq)]
#[non_exhaustive]
pub enum AddError {
    /// the file was read through another client
    OtherClient,
    /// the batch already holds a copy of the file
    FileTwice {
        /// the item
        id: ItemId,
        /// the file
        file: crate::files::FileName,
    },
}

#[cfg(feature = "client")]
impl Display for AddError {
    fn fmt(&self, formatter: &mut Formatter<'_>) -> fmt::Result {
        match self {
            Self::OtherClient => formatter.write_str("the file was read through another client"),
            Self::FileTwice { id, file } => {
                write!(formatter, "the file {} is listed twice", file.display(*id))
            }
        }
    }
}

#[cfg(feature = "client")]
impl StdError for AddError {}

/// why a [`Client::push_all`](crate::Client::push_all) failed, for the platform error `T`
#[cfg(feature = "client")]
#[derive(Debug)]
#[non_exhaustive]
pub enum PushAllError<T> {
    /// the batch refused a file, before anything was read
    Refused(AddError),
    /// the push failed
    Push(PushError<T>),
}

#[cfg(feature = "client")]
impl<T> PushAllError<T> {
    /// whether the root moved on past the generation sent, through every retry
    #[must_use]
    pub fn is_generation_conflict(&self) -> bool {
        self.push().is_some_and(PushError::is_generation_conflict)
    }

    /// whether the request got no answer
    #[must_use]
    pub fn is_offline(&self) -> bool {
        self.push().is_some_and(PushError::is_offline)
    }

    /// whether the account refused the session with a 401 or 403
    #[must_use]
    pub fn is_unauthorized(&self) -> bool {
        self.push().is_some_and(PushError::is_unauthorized)
    }

    /// whether the same call may succeed later
    #[must_use]
    pub fn is_transient(&self) -> bool {
        self.push().is_some_and(PushError::is_transient)
    }

    /// the http status of a refusal
    #[must_use]
    pub fn status(&self) -> Option<u16> {
        self.push().and_then(PushError::status)
    }

    /// the push's error, if that is what failed
    const fn push(&self) -> Option<&PushError<T>> {
        match self {
            Self::Push(error) => Some(error),
            Self::Refused(_) => None,
        }
    }
}

#[cfg(feature = "client")]
impl<T> From<AddError> for PushAllError<T> {
    fn from(error: AddError) -> Self {
        Self::Refused(error)
    }
}

#[cfg(feature = "client")]
impl<T> From<PushError<T>> for PushAllError<T> {
    fn from(error: PushError<T>) -> Self {
        Self::Push(error)
    }
}

#[cfg(feature = "client")]
impl<T: Display> Display for PushAllError<T> {
    fn fmt(&self, formatter: &mut Formatter<'_>) -> fmt::Result {
        match self {
            Self::Refused(error) => Display::fmt(error, formatter),
            Self::Push(error) => Display::fmt(error, formatter),
        }
    }
}

#[cfg(feature = "client")]
impl<T: StdError + 'static> StdError for PushAllError<T> {
    fn source(&self) -> Option<&(dyn StdError + 'static)> {
        match self {
            Self::Refused(_) => None,
            Self::Push(error) => error.source(),
        }
    }
}

/// why a [`Client::pull_all`](crate::Client::pull_all) failed, for the platform error `T`
#[cfg(feature = "client")]
#[derive(Debug)]
#[non_exhaustive]
pub enum PullAllError<T> {
    /// the batch refused a file, before anything was read
    Refused(AddError),
    /// the pull failed
    Pull(PullError<T>),
}

#[cfg(feature = "client")]
impl<T> PullAllError<T> {
    /// whether the request got no answer
    #[must_use]
    pub fn is_offline(&self) -> bool {
        self.pull().is_some_and(PullError::is_offline)
    }

    /// whether the account refused the session with a 401 or 403
    #[must_use]
    pub fn is_unauthorized(&self) -> bool {
        self.pull().is_some_and(PullError::is_unauthorized)
    }

    /// whether the same call may succeed later
    #[must_use]
    pub fn is_transient(&self) -> bool {
        self.pull().is_some_and(PullError::is_transient)
    }

    /// the http status of a refusal
    #[must_use]
    pub fn status(&self) -> Option<u16> {
        self.pull().and_then(PullError::status)
    }

    /// the pull's error, if that is what failed
    const fn pull(&self) -> Option<&PullError<T>> {
        match self {
            Self::Pull(error) => Some(error),
            Self::Refused(_) => None,
        }
    }
}

#[cfg(feature = "client")]
impl<T> From<AddError> for PullAllError<T> {
    fn from(error: AddError) -> Self {
        Self::Refused(error)
    }
}

#[cfg(feature = "client")]
impl<T> From<PullError<T>> for PullAllError<T> {
    fn from(error: PullError<T>) -> Self {
        Self::Pull(error)
    }
}

#[cfg(feature = "client")]
impl<T: Display> Display for PullAllError<T> {
    fn fmt(&self, formatter: &mut Formatter<'_>) -> fmt::Result {
        match self {
            Self::Refused(error) => Display::fmt(error, formatter),
            Self::Pull(error) => Display::fmt(error, formatter),
        }
    }
}

#[cfg(feature = "client")]
impl<T: StdError + 'static> StdError for PullAllError<T> {
    fn source(&self) -> Option<&(dyn StdError + 'static)> {
        match self {
            Self::Refused(_) => None,
            Self::Pull(error) => error.source(),
        }
    }
}

/// why a file's edits could not be merged onto the account's newer copy
#[cfg(feature = "client")]
#[derive(Debug)]
#[non_exhaustive]
pub enum FileMergeError {
    /// a `.content` merge failed
    Content(crate::files::ContentMergeError),
    /// a page merge failed
    Page(crate::files::page::MergeError),
}

#[cfg(feature = "client")]
impl Display for FileMergeError {
    fn fmt(&self, formatter: &mut Formatter<'_>) -> fmt::Result {
        match self {
            Self::Content(error) => Display::fmt(error, formatter),
            Self::Page(error) => Display::fmt(error, formatter),
        }
    }
}

#[cfg(feature = "client")]
impl StdError for FileMergeError {
    fn source(&self) -> Option<&(dyn StdError + 'static)> {
        match self {
            Self::Content(error) => Some(error),
            Self::Page(error) => Some(error),
        }
    }
}

/// why an edit of one item failed, for a reference of kind `K`
#[cfg(feature = "client")]
#[derive(Debug)]
#[non_exhaustive]
pub enum ItemError<T, K: Kind = kind::Any> {
    /// a request failed
    Account(Error<T>),
    /// the account no longer lists the item
    NotFound(ItemId),
    /// the account lists the item at another hash than the one given
    HashChanged {
        /// the item as the account lists it now
        current: ItemRef<K>,
    },
}

#[cfg(feature = "client")]
account_error!(ItemError<K>);

#[cfg(feature = "client")]
impl<T: Display, K: Kind> Display for ItemError<T, K> {
    fn fmt(&self, formatter: &mut Formatter<'_>) -> fmt::Result {
        match self {
            Self::Account(error) => Display::fmt(error, formatter),
            Self::NotFound(id) => write_not_found(formatter, *id),
            Self::HashChanged { current } => write_hash_changed(formatter, current.untyped()),
        }
    }
}

#[cfg(feature = "client")]
impl<T: StdError + 'static, K: Debug + Kind> StdError for ItemError<T, K> {
    fn source(&self) -> Option<&(dyn StdError + 'static)> {
        match self {
            Self::Account(error) => error.source(),
            Self::NotFound(_) | Self::HashChanged { .. } => None,
        }
    }
}

/// why [`Client::move_to`](crate::Client::move_to) failed, for a reference of kind `K`
#[cfg(feature = "client")]
#[derive(Debug)]
#[non_exhaustive]
pub enum MoveError<T, K: Kind = kind::Any> {
    /// a request failed
    Account(Error<T>),
    /// the account no longer lists the item
    NotFound(ItemId),
    /// the account lists the item at another hash than the one given
    HashChanged {
        /// the item as the account lists it now
        current: ItemRef<K>,
    },
    /// the folder asked for no longer exists
    ParentNotFound {
        /// the item that would have been moved
        id: ItemId,
        /// the folder asked for
        parent: ItemId,
    },
    /// the folder asked for is the item or is inside it
    ParentInsideItem {
        /// the item that would have been moved
        id: ItemId,
        /// the folder asked for
        parent: ItemId,
    },
}

#[cfg(feature = "client")]
account_error!(MoveError<K>);

#[cfg(feature = "client")]
impl<T, K: Kind> From<ItemError<T, K>> for MoveError<T, K> {
    fn from(error: ItemError<T, K>) -> Self {
        match error {
            ItemError::Account(error) => Self::Account(error),
            ItemError::NotFound(id) => Self::NotFound(id),
            ItemError::HashChanged { current } => Self::HashChanged { current },
        }
    }
}

#[cfg(feature = "client")]
impl<T: Display, K: Kind> Display for MoveError<T, K> {
    fn fmt(&self, formatter: &mut Formatter<'_>) -> fmt::Result {
        match self {
            Self::Account(error) => Display::fmt(error, formatter),
            Self::NotFound(id) => write_not_found(formatter, *id),
            Self::HashChanged { current } => write_hash_changed(formatter, current.untyped()),
            Self::ParentNotFound { id, parent } => write_parent_not_found(formatter, *id, *parent),
            Self::ParentInsideItem { id, parent } => {
                write_parent_inside_item(formatter, *id, *parent)
            }
        }
    }
}

#[cfg(feature = "client")]
impl<T: StdError + 'static, K: Debug + Kind> StdError for MoveError<T, K> {
    fn source(&self) -> Option<&(dyn StdError + 'static)> {
        match self {
            Self::Account(error) => error.source(),
            Self::NotFound(_)
            | Self::HashChanged { .. }
            | Self::ParentNotFound { .. }
            | Self::ParentInsideItem { .. } => None,
        }
    }
}

/// why [`Client::move_many`](crate::Client::move_many) failed
#[cfg(feature = "client")]
#[derive(Debug)]
#[non_exhaustive]
pub enum MoveManyError<T> {
    /// a request failed
    Account(Error<T>),
    /// the folder asked for no longer exists
    ParentNotFound {
        /// the first item that would have been moved
        id: ItemId,
        /// the folder asked for
        parent: ItemId,
    },
    /// the folder asked for is one of the items or is inside one
    ParentInsideItem {
        /// the item the folder is or is inside
        id: ItemId,
        /// the folder asked for
        parent: ItemId,
    },
}

#[cfg(feature = "client")]
account_error!(MoveManyError);

#[cfg(feature = "client")]
impl<T: Display> Display for MoveManyError<T> {
    fn fmt(&self, formatter: &mut Formatter<'_>) -> fmt::Result {
        match self {
            Self::Account(error) => Display::fmt(error, formatter),
            Self::ParentNotFound { id, parent } => write_parent_not_found(formatter, *id, *parent),
            Self::ParentInsideItem { id, parent } => {
                write_parent_inside_item(formatter, *id, *parent)
            }
        }
    }
}

#[cfg(feature = "client")]
impl<T: StdError + 'static> StdError for MoveManyError<T> {
    fn source(&self) -> Option<&(dyn StdError + 'static)> {
        match self {
            Self::Account(error) => error.source(),
            Self::ParentNotFound { .. } | Self::ParentInsideItem { .. } => None,
        }
    }
}

/// why [`Client::purge_trash_items`](crate::Client::purge_trash_items) failed, which then
/// purged nothing
#[cfg(feature = "client")]
#[derive(Debug)]
#[non_exhaustive]
pub enum PurgeItemsError<T> {
    /// a request failed
    Account(Error<T>),
    /// the account no longer lists the item
    NotFound(ItemId),
    /// neither the item nor a folder it is in is in the trash
    NotInTrash(ItemId),
}

#[cfg(feature = "client")]
account_error!(PurgeItemsError);

#[cfg(feature = "client")]
impl<T: Display> Display for PurgeItemsError<T> {
    fn fmt(&self, formatter: &mut Formatter<'_>) -> fmt::Result {
        match self {
            Self::Account(error) => Display::fmt(error, formatter),
            Self::NotFound(id) => write_not_found(formatter, *id),
            Self::NotInTrash(id) => write_purge_not_in_trash(formatter, *id),
        }
    }
}

#[cfg(feature = "client")]
impl<T: StdError + 'static> StdError for PurgeItemsError<T> {
    fn source(&self) -> Option<&(dyn StdError + 'static)> {
        match self {
            Self::Account(error) => error.source(),
            Self::NotFound(_) | Self::NotInTrash(_) => None,
        }
    }
}

/// why [`Client::restore`](crate::Client::restore) or
/// [`Client::restore_into`](crate::Client::restore_into) failed, for a reference of kind `K`
#[cfg(feature = "client")]
#[derive(Debug)]
#[non_exhaustive]
pub enum RestoreError<T, K: Kind = kind::Any> {
    /// a request failed
    Account(Error<T>),
    /// the account no longer lists the item
    NotFound(ItemId),
    /// the account lists the item at another hash than the one given
    HashChanged {
        /// the item as the account lists it now
        current: ItemRef<K>,
    },
    /// neither the item nor a folder it is in is in the trash
    NotInTrash(ItemId),
    /// the folder asked for no longer exists
    ParentNotFound {
        /// the item that would have been restored
        id: ItemId,
        /// the folder asked for
        parent: ItemId,
    },
    /// the folder asked for is the item or is inside it
    ParentInsideItem {
        /// the item that would have been restored
        id: ItemId,
        /// the folder asked for
        parent: ItemId,
    },
    /// the folder asked for is in the trash
    ParentInTrash {
        /// the item that would have been restored
        id: ItemId,
        /// the folder asked for
        parent: ItemId,
    },
}

#[cfg(feature = "client")]
account_error!(RestoreError<K>);

#[cfg(feature = "client")]
impl<T, K: Kind> From<ItemError<T, K>> for RestoreError<T, K> {
    fn from(error: ItemError<T, K>) -> Self {
        match error {
            ItemError::Account(error) => Self::Account(error),
            ItemError::NotFound(id) => Self::NotFound(id),
            ItemError::HashChanged { current } => Self::HashChanged { current },
        }
    }
}

#[cfg(feature = "client")]
impl<T: Display, K: Kind> Display for RestoreError<T, K> {
    fn fmt(&self, formatter: &mut Formatter<'_>) -> fmt::Result {
        match self {
            Self::Account(error) => Display::fmt(error, formatter),
            Self::NotFound(id) => write_not_found(formatter, *id),
            Self::HashChanged { current } => write_hash_changed(formatter, current.untyped()),
            Self::NotInTrash(id) => write_not_in_trash(formatter, *id),
            Self::ParentNotFound { id, parent } => write_parent_not_found(formatter, *id, *parent),
            Self::ParentInsideItem { id, parent } => {
                write_parent_inside_item(formatter, *id, *parent)
            }
            Self::ParentInTrash { id, parent } => write_parent_in_trash(formatter, *id, *parent),
        }
    }
}

#[cfg(feature = "client")]
impl<T: StdError + 'static, K: Debug + Kind> StdError for RestoreError<T, K> {
    fn source(&self) -> Option<&(dyn StdError + 'static)> {
        match self {
            Self::Account(error) => error.source(),
            Self::NotFound(_)
            | Self::HashChanged { .. }
            | Self::NotInTrash(_)
            | Self::ParentNotFound { .. }
            | Self::ParentInsideItem { .. }
            | Self::ParentInTrash { .. } => None,
        }
    }
}

/// why [`Client::create_folder`](crate::Client::create_folder) or
/// [`Client::create_template`](crate::Client::create_template) failed
#[cfg(feature = "client")]
#[derive(Debug)]
#[non_exhaustive]
pub enum CreateError<T> {
    /// a request failed
    Account(Error<T>),
    /// the folder asked for no longer exists
    ParentNotFound {
        /// the folder asked for
        parent: ItemId,
    },
}

#[cfg(feature = "client")]
account_error!(CreateError);

#[cfg(feature = "client")]
impl<T: Display> Display for CreateError<T> {
    fn fmt(&self, formatter: &mut Formatter<'_>) -> fmt::Result {
        match self {
            Self::Account(error) => Display::fmt(error, formatter),
            Self::ParentNotFound { parent } => write_folder_gone(formatter, *parent),
        }
    }
}

#[cfg(feature = "client")]
impl<T: StdError + 'static> StdError for CreateError<T> {
    fn source(&self) -> Option<&(dyn StdError + 'static)> {
        match self {
            Self::Account(error) => error.source(),
            Self::ParentNotFound { .. } => None,
        }
    }
}

/// why [`Client::create_document`](crate::Client::create_document) failed
#[cfg(feature = "client")]
#[derive(Debug)]
#[non_exhaustive]
pub enum CreateDocumentError<T> {
    /// a request failed
    Account(Error<T>),
    /// the folder asked for no longer exists
    ParentNotFound {
        /// the folder asked for
        parent: ItemId,
    },
    /// the platform could not read the body
    Body(T),
    /// the store does not hold the [stored](crate::DocumentBody::Stored) body named
    Unavailable(FileHash),
}

#[cfg(feature = "client")]
account_error!(CreateDocumentError);

#[cfg(feature = "client")]
impl<T: Display> Display for CreateDocumentError<T> {
    fn fmt(&self, formatter: &mut Formatter<'_>) -> fmt::Result {
        match self {
            Self::Account(error) => Display::fmt(error, formatter),
            Self::ParentNotFound { parent } => write_folder_gone(formatter, *parent),
            Self::Body(_) => formatter.write_str("the platform could not read the body"),
            Self::Unavailable(hash) => write!(formatter, "the store does not hold blob {hash}"),
        }
    }
}

#[cfg(feature = "client")]
impl<T: StdError + 'static> StdError for CreateDocumentError<T> {
    fn source(&self) -> Option<&(dyn StdError + 'static)> {
        match self {
            Self::Account(error) => error.source(),
            Self::Body(error) => Some(error),
            Self::ParentNotFound { .. } | Self::Unavailable(_) => None,
        }
    }
}

/// write that folder `parent`, where a new item was to go, does not exist
#[cfg(feature = "client")]
fn write_folder_gone(formatter: &mut Formatter<'_>, parent: ItemId) -> fmt::Result {
    write!(formatter, "folder {parent} does not exist")
}

/// why a read of one page's files failed
#[cfg(feature = "client")]
#[derive(Debug)]
#[non_exhaustive]
pub enum PageError<T> {
    /// a request failed
    Account(Error<T>),
    /// the document does not list the page
    PageNotFound {
        /// the document
        id: ItemId,
        /// the page
        page: PageId,
    },
}

#[cfg(feature = "client")]
account_error!(PageError);

#[cfg(feature = "client")]
impl<T: Display> Display for PageError<T> {
    fn fmt(&self, formatter: &mut Formatter<'_>) -> fmt::Result {
        match self {
            Self::Account(error) => Display::fmt(error, formatter),
            Self::PageNotFound { id, page } => write_no_pages(formatter, *id, &[*page]),
        }
    }
}

#[cfg(feature = "client")]
impl<T: StdError + 'static> StdError for PageError<T> {
    fn source(&self) -> Option<&(dyn StdError + 'static)> {
        match self {
            Self::Account(error) => error.source(),
            Self::PageNotFound { .. } => None,
        }
    }
}

/// why a page to edit could not be read
#[cfg(feature = "client")]
#[derive(Debug)]
#[non_exhaustive]
pub enum OpenPageError<T> {
    /// a request failed
    Account(Error<T>),
    /// the document does not list the page
    PageNotFound {
        /// the document
        id: ItemId,
        /// the page
        page: PageId,
    },
    /// the client already holds a copy of the page
    AlreadyOpen(AlreadyOpen),
}

#[cfg(feature = "client")]
account_error!(OpenPageError);

#[cfg(feature = "client")]
impl<T> From<AlreadyOpen> for OpenPageError<T> {
    fn from(error: AlreadyOpen) -> Self {
        Self::AlreadyOpen(error)
    }
}

#[cfg(feature = "client")]
impl<T> From<PageError<T>> for OpenPageError<T> {
    fn from(error: PageError<T>) -> Self {
        match error {
            PageError::Account(error) => Self::Account(error),
            PageError::PageNotFound { id, page } => Self::PageNotFound { id, page },
        }
    }
}

#[cfg(feature = "client")]
impl<T: Display> Display for OpenPageError<T> {
    fn fmt(&self, formatter: &mut Formatter<'_>) -> fmt::Result {
        match self {
            Self::Account(error) => Display::fmt(error, formatter),
            Self::PageNotFound { id, page } => write_no_pages(formatter, *id, &[*page]),
            Self::AlreadyOpen(error) => Display::fmt(error, formatter),
        }
    }
}

#[cfg(feature = "client")]
impl<T: StdError + 'static> StdError for OpenPageError<T> {
    fn source(&self) -> Option<&(dyn StdError + 'static)> {
        match self {
            Self::Account(error) => error.source(),
            Self::AlreadyOpen(error) => error.source(),
            Self::PageNotFound { .. } => None,
        }
    }
}

/// why the pages of a document to edit could not be read
#[cfg(feature = "client")]
#[derive(Debug)]
#[non_exhaustive]
pub enum AllPagesError<T> {
    /// a request failed
    Account(Error<T>),
    /// the client already holds a copy of a page
    AlreadyOpen(AlreadyOpen),
}

#[cfg(feature = "client")]
account_error!(AllPagesError);

#[cfg(feature = "client")]
impl<T> From<AlreadyOpen> for AllPagesError<T> {
    fn from(error: AlreadyOpen) -> Self {
        Self::AlreadyOpen(error)
    }
}

#[cfg(feature = "client")]
impl<T: Display> Display for AllPagesError<T> {
    fn fmt(&self, formatter: &mut Formatter<'_>) -> fmt::Result {
        match self {
            Self::Account(error) => Display::fmt(error, formatter),
            Self::AlreadyOpen(error) => Display::fmt(error, formatter),
        }
    }
}

#[cfg(feature = "client")]
impl<T: StdError + 'static> StdError for AllPagesError<T> {
    fn source(&self) -> Option<&(dyn StdError + 'static)> {
        match self {
            Self::Account(error) => error.source(),
            Self::AlreadyOpen(error) => error.source(),
        }
    }
}

/// why a write of pages' files failed
#[cfg(feature = "client")]
#[derive(Debug)]
#[non_exhaustive]
pub enum PutPageError<T> {
    /// a request failed
    Account(Error<T>),
    /// the account no longer lists the document
    NotFound(ItemId),
    /// the document changed since it was read, or for layer names or highlights, that file did
    HashChanged {
        /// the document as the account lists it now
        current: DocumentRef,
    },
    /// the document does not list these pages
    PagesNotFound {
        /// the document
        id: ItemId,
        /// the pages it does not list
        pages: Vec<PageId>,
    },
    /// a page was given twice, before anything was read
    PageTwice {
        /// the document
        id: ItemId,
        /// the page
        page: PageId,
    },
}

#[cfg(feature = "client")]
account_error!(PutPageError);

#[cfg(feature = "client")]
impl<T> From<ItemError<T, kind::Document>> for PutPageError<T> {
    fn from(error: ItemError<T, kind::Document>) -> Self {
        match error {
            ItemError::Account(error) => Self::Account(error),
            ItemError::NotFound(id) => Self::NotFound(id),
            ItemError::HashChanged { current } => Self::HashChanged { current },
        }
    }
}

#[cfg(feature = "client")]
impl<T: Display> Display for PutPageError<T> {
    fn fmt(&self, formatter: &mut Formatter<'_>) -> fmt::Result {
        match self {
            Self::Account(error) => Display::fmt(error, formatter),
            Self::NotFound(id) => write_not_found(formatter, *id),
            Self::HashChanged { current } => write_hash_changed(formatter, current.untyped()),
            Self::PagesNotFound { id, pages } => write_no_pages(formatter, *id, pages),
            Self::PageTwice { id, page } => {
                write!(formatter, "page {page} of document {id} is listed twice")
            }
        }
    }
}

#[cfg(feature = "client")]
impl<T: StdError + 'static> StdError for PutPageError<T> {
    fn source(&self) -> Option<&(dyn StdError + 'static)> {
        match self {
            Self::Account(error) => error.source(),
            Self::NotFound(_)
            | Self::HashChanged { .. }
            | Self::PagesNotFound { .. }
            | Self::PageTwice { .. } => None,
        }
    }
}

/// why a document's pdf or epub could not be read
#[cfg(feature = "client")]
#[derive(Debug)]
#[non_exhaustive]
pub enum BodyError<T> {
    /// a request failed
    Account(Error<T>),
    /// the document has no body of the kind asked for
    NoBody {
        /// the document
        id: ItemId,
        /// the kind asked for, where `None` is the body of the document's own type, and the
        /// other if it has none
        kind: Option<BodyKind>,
    },
}

#[cfg(feature = "client")]
account_error!(BodyError);

#[cfg(feature = "client")]
impl<T: Display> Display for BodyError<T> {
    fn fmt(&self, formatter: &mut Formatter<'_>) -> fmt::Result {
        match self {
            Self::Account(error) => Display::fmt(error, formatter),
            Self::NoBody { id, kind } => write_no_body(formatter, *id, *kind),
        }
    }
}

#[cfg(feature = "client")]
impl<T: StdError + 'static> StdError for BodyError<T> {
    fn source(&self) -> Option<&(dyn StdError + 'static)> {
        match self {
            Self::Account(error) => error.source(),
            Self::NoBody { .. } => None,
        }
    }
}

/// write that the account lists no item `id`
#[cfg(feature = "client")]
fn write_not_found(formatter: &mut Formatter<'_>, id: ItemId) -> fmt::Result {
    write!(formatter, "the account lists no item {id}")
}

/// write that an item changed and is now at `current`
#[cfg(feature = "client")]
fn write_hash_changed(formatter: &mut Formatter<'_>, current: ItemRef) -> fmt::Result {
    write!(
        formatter,
        "item {} changed and is now at {}",
        current.id(),
        current.hash()
    )
}

/// write that item `id` cannot go in folder `parent`, which does not exist
#[cfg(feature = "client")]
pub(crate) fn write_parent_not_found(
    formatter: &mut Formatter<'_>,
    id: ItemId,
    parent: ItemId,
) -> fmt::Result {
    write!(
        formatter,
        "cannot put {id} in {parent}, which does not exist"
    )
}

/// write that item `id` cannot go in `parent`, which is not a folder
#[cfg(feature = "archive")]
pub(crate) fn write_parent_not_a_folder(
    formatter: &mut Formatter<'_>,
    id: ItemId,
    parent: ItemId,
) -> fmt::Result {
    write!(
        formatter,
        "cannot put {id} in {parent}, which is not a folder"
    )
}

/// write that item `id` cannot go in folder `parent`, which is it or is inside it
#[cfg(feature = "client")]
pub(crate) fn write_parent_inside_item(
    formatter: &mut Formatter<'_>,
    id: ItemId,
    parent: ItemId,
) -> fmt::Result {
    write!(formatter, "cannot put {id} in {parent}, which is inside it")
}

/// whether an answer of `status` refused the session
pub(crate) const fn refuses_session(status: u16) -> bool {
    matches!(status, 401 | 403)
}

/// the name of an item kind in a message
#[cfg(feature = "client")]
pub(crate) const fn kind_name(kind: ItemKind) -> &'static str {
    match kind {
        ItemKind::Folder => "folder",
        ItemKind::Document => "document",
        ItemKind::Template => "template",
    }
}

/// write that document `id` lists none of `pages`
#[cfg(feature = "client")]
pub(crate) fn write_no_pages(
    formatter: &mut Formatter<'_>,
    id: ItemId,
    pages: &[PageId],
) -> fmt::Result {
    write!(formatter, "document {id} has no page ")?;
    for (index, page) in pages.iter().enumerate() {
        let separator = if index == 0 { "" } else { ", " };
        write!(formatter, "{separator}{page}")?;
    }
    Ok(())
}

/// write that item `id` cannot be restored, as it is not in the trash
#[cfg(feature = "client")]
pub(crate) fn write_not_in_trash(formatter: &mut Formatter<'_>, id: ItemId) -> fmt::Result {
    write!(formatter, "cannot restore {id}, which is not in the trash")
}

/// write that item `id` cannot be purged from the trash, as it is not in it
#[cfg(feature = "client")]
pub(crate) fn write_purge_not_in_trash(formatter: &mut Formatter<'_>, id: ItemId) -> fmt::Result {
    write!(
        formatter,
        "cannot purge {id} from the trash, which it is not in"
    )
}

/// write that item `id` cannot be restored into `parent`, as it is in the trash
#[cfg(feature = "client")]
pub(crate) fn write_parent_in_trash(
    formatter: &mut Formatter<'_>,
    id: ItemId,
    parent: ItemId,
) -> fmt::Result {
    write!(
        formatter,
        "cannot restore {id} into {parent}, which is in the trash"
    )
}

/// write that item `id` has no body of kind `kind`, or of either kind for `None`
#[cfg(feature = "client")]
pub(crate) fn write_no_body(
    formatter: &mut Formatter<'_>,
    id: ItemId,
    kind: Option<BodyKind>,
) -> fmt::Result {
    let kind = kind.map_or("pdf or epub", BodyKind::extension);
    write!(formatter, "item {id} has no {kind}")
}

/// `error`'s message followed by the message of each of its sources
#[cfg(feature = "library")]
pub(crate) fn report(error: &dyn StdError) -> String {
    let causes = std::iter::successors(Some(error), |&error| error.source());
    let messages: Vec<String> = causes.map(ToString::to_string).collect();
    messages.join(": ")
}

/// the result of a call through the platform `P`
pub(crate) type Result<T, P> = std::result::Result<T, Error<<P as Platform>::Error>>;

#[cfg(test)]
mod tests;
