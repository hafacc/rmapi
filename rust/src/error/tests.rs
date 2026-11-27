use super::{Cause, Error, ValidationError, ValidationErrorKind};
#[cfg(feature = "client")]
use crate::entities::PageId;
use crate::entities::{BodyKind, FileHash, ItemId};
use crate::files::FileRole;
use crate::raw::BlobName;
use bytes::Bytes;
use std::error::Error as StdError;
use std::io::{Error as IoError, ErrorKind};

fn transport() -> IoError {
    IoError::new(ErrorKind::ConnectionRefused, "no route")
}

fn json_error() -> serde_json::Error {
    serde_json::from_str::<serde_json::Value>("{").unwrap_err()
}

fn item() -> ItemId {
    ItemId::parse("aaaaaaaa-bbbb-4ccc-8ddd-eeeeeeeeeeee").unwrap()
}

#[test]
fn a_validation_error_keeps_the_text_that_failed() {
    let error = ValidationError::new(ValidationErrorKind::NotAUuid {
        text: "zzz".to_owned(),
    })
    .with_text("zzz");
    assert!(matches!(error.kind(), ValidationErrorKind::NotAUuid { text } if text == "zzz"));
    assert_eq!(error.text(), Some("zzz"));
    assert_eq!(
        ValidationError::new(ValidationErrorKind::EmptyIndex).text(),
        None
    );
}

#[test]
fn a_lost_race_is_recognizable_without_matching_the_transport() {
    let error: Error<IoError> = Error::GenerationConflict {
        sent: crate::raw::Generation(7),
    };
    assert!(error.is_generation_conflict());
    assert!(!Error::Transport(transport()).is_generation_conflict());
}

#[test]
fn an_unreachable_account_and_a_refused_session_are_recognizable() {
    let offline: Error<IoError> = Error::Transport(transport());
    assert!(offline.is_offline());
    assert!(!offline.is_unauthorized());
    assert_eq!(offline.status(), None);
    for (status, refused) in [(401, true), (403, true), (404, false), (503, false)] {
        let answered: Error<IoError> = Error::Status {
            status,
            body: Bytes::new(),
        };
        assert_eq!(answered.status(), Some(status));
        assert_eq!(answered.is_unauthorized(), refused, "{status}");
        assert!(!answered.is_offline());
    }
}

#[test]
fn every_variant_says_what_happened() {
    let errors: Vec<(Error<IoError>, String)> = vec![
        (
            Error::Transport(transport()),
            "the request got no answer".to_owned(),
        ),
        (
            Error::GenerationConflict {
                sent: crate::raw::Generation(7),
            },
            "root generation 7 is out of date, read the root and try again".to_owned(),
        ),
        (
            Error::Status {
                status: 400,
                body: Bytes::from_static(b"refused"),
            },
            "reMarkable answered 400: refused".to_owned(),
        ),
        (
            ValidationErrorKind::EmptyIndex.into(),
            "the account sent something this crate cannot read".to_owned(),
        ),
        (
            Error::Unanswered {
                asked: 3,
                answered: 2,
            },
            "the platform gave 2 answers to 3 requests".to_owned(),
        ),
    ];
    for (error, text) in &errors {
        assert_eq!(&error.to_string(), text);
        assert_ne!(format!("{error:?}"), "");
    }
}

#[cfg(feature = "client")]
#[test]
fn every_refusal_of_a_call_says_what_was_refused() {
    use super::{
        BodyError, CreateError, ItemError, KindError, MoveError, MoveManyError, PutPageError,
        RestoreError,
    };
    use crate::entities::ItemKind;
    let hash = FileHash::of(b"one");
    let gone = item();
    let refusals: Vec<(Box<dyn StdError>, String)> = vec![
        (
            Box::new(ItemError::<IoError>::NotFound(gone)),
            format!("the account lists no item {gone}"),
        ),
        (
            Box::new(ItemError::<IoError>::HashChanged {
                current: crate::ItemRef::new(gone, hash),
            }),
            format!("item {gone} changed and is now at {hash}"),
        ),
        (
            Box::new(BodyError::<IoError>::NoBody {
                id: gone,
                kind: Some(BodyKind::Epub),
            }),
            format!("item {gone} has no epub"),
        ),
        (
            Box::new(CreateError::<IoError>::ParentNotFound { parent: gone }),
            format!("folder {gone} does not exist"),
        ),
        (
            Box::new(MoveManyError::<IoError>::ParentNotFound {
                id: gone,
                parent: gone,
            }),
            format!("cannot put {gone} in {gone}, which does not exist"),
        ),
        (
            Box::new(MoveError::<IoError>::ParentInsideItem {
                id: gone,
                parent: gone,
            }),
            format!("cannot put {gone} in {gone}, which is inside it"),
        ),
        (
            Box::new(RestoreError::<IoError>::NotInTrash(gone)),
            format!("cannot restore {gone}, which is not in the trash"),
        ),
        (
            Box::new(KindError::<IoError>::WrongKind {
                id: gone,
                expected: ItemKind::Folder,
                actual: ItemKind::Document,
            }),
            format!("item {gone} is a document, not a folder"),
        ),
        (
            Box::new(PutPageError::<IoError>::PagesNotFound {
                id: gone,
                pages: vec![PageId::named("one"), PageId::named("two")],
            }),
            format!(
                "document {gone} has no page {}, {}",
                PageId::named("one"),
                PageId::named("two")
            ),
        ),
        (
            Box::new(PutPageError::<IoError>::PageTwice {
                id: gone,
                page: PageId::named("one"),
            }),
            format!(
                "page {} of document {gone} is listed twice",
                PageId::named("one")
            ),
        ),
    ];
    for (error, text) in &refusals {
        assert_eq!(&error.to_string(), text);
        assert!(error.source().is_none());
    }
}

#[cfg(feature = "client")]
#[test]
fn a_family_error_holding_the_account_s_is_that_error() {
    use super::{CreateDocumentError, CreateError, ItemError};
    let offline: ItemError<IoError> = Error::Transport(transport()).into();
    assert!(offline.is_offline());
    assert!(offline.is_transient());
    assert_eq!(
        chain(&offline),
        chain(&Error::<IoError>::Transport(transport()))
    );
    let refused: CreateError<IoError> = Error::Status {
        status: 401,
        body: Bytes::new(),
    }
    .into();
    assert!(refused.is_unauthorized());
    assert_eq!(refused.status(), Some(401));
    let moved = CreateError::<IoError>::ParentNotFound { parent: item() };
    assert!(!moved.is_transient());
    assert_eq!(moved.status(), None);
    let unread = CreateDocumentError::<IoError>::Body(transport());
    assert!(!unread.is_transient() && !unread.is_offline());
    assert_eq!(unread.to_string(), "the platform could not read the body");
    assert!(unread.source().is_some());
}

#[test]
#[expect(clippy::too_many_lines, reason = "one case per kind")]
fn every_validation_kind_renders_its_message() {
    let text = |value: &str| value.to_owned();
    let kinds: Vec<(ValidationErrorKind, String)> = vec![
        (
            ValidationErrorKind::Json(Cause::of(json_error())),
            text("json from the account does not decode"),
        ),
        (
            ValidationErrorKind::NotUtf8 {
                file: BlobName::RootIndex,
            },
            text("blob 'root.docSchema' is not utf-8"),
        ),
        (
            ValidationErrorKind::HashMismatch {
                file: BlobName::ItemIndex(item()),
                hash: FileHash::of(b""),
            },
            format!(
                "blob '{}.docSchema' does not match its hash {}",
                item(),
                FileHash::of(b"")
            ),
        ),
        (
            ValidationErrorKind::NotAHash { text: text("zz") },
            text("'zz' is not a 64-character lower-case hex hash"),
        ),
        (
            ValidationErrorKind::NotAUuid { text: text("zz") },
            text("'zz' is not a lower-case hyphenated uuid"),
        ),
        (
            ValidationErrorKind::UnsupportedSchema { version: 9 },
            text("account schema version 9 is not supported"),
        ),
        (
            ValidationErrorKind::UnsupportedIndexSchema { version: text("9") },
            text("index schema version '9' is not supported"),
        ),
        (
            ValidationErrorKind::UnsupportedEntryType { kind: 7 },
            text("entry type 7 is not supported"),
        ),
        (
            ValidationErrorKind::EmptyIndex,
            text("an entry index is empty"),
        ),
        (
            ValidationErrorKind::NoInfoLine,
            text("a schema 4 index has no info line"),
        ),
        (
            ValidationErrorKind::MalformedInfoLine { line: text("0:x") },
            text("schema 4 info line '0:x' cannot be read"),
        ),
        (
            ValidationErrorKind::NotACount { text: text("x") },
            text("'x' is not an entry count"),
        ),
        (
            ValidationErrorKind::NotASize { text: text("x") },
            text("'x' is not a size"),
        ),
        (
            ValidationErrorKind::EntryCount {
                declared: 2,
                listed: 1,
            },
            text("a schema 4 index declares 2 entries and lists 1"),
        ),
        (
            ValidationErrorKind::MalformedEntryLine { line: text("x") },
            text("entry line 'x' cannot be read"),
        ),
        (
            ValidationErrorKind::DeviceToken(crate::TokenError::NotAJwt),
            text("the account's answer is not a device token"),
        ),
        (
            ValidationErrorKind::SessionToken(crate::TokenError::NotAJwt),
            text("the account's answer is not a session token"),
        ),
        (
            ValidationErrorKind::MissingFile {
                id: item(),
                file: FileRole::Metadata,
            },
            format!("item {} has no .metadata file", item()),
        ),
        (
            ValidationErrorKind::MissingFile {
                id: item(),
                file: FileRole::Body(BodyKind::Epub),
            },
            format!("item {} has no .epub file", item()),
        ),
        (
            ValidationErrorKind::Notification(Cause::of(json_error())),
            text("a notification is not the json expected"),
        ),
        (
            ValidationErrorKind::BinaryNotification { length: 3 },
            text("a notification arrived as 3 binary bytes"),
        ),
        (
            ValidationErrorKind::NoNotificationMessage,
            text("a notification carried no message"),
        ),
        (
            ValidationErrorKind::NoNotificationEvent,
            text("a notification carried no event"),
        ),
    ];
    for (kind, rendered) in kinds {
        assert_eq!(kind.to_string(), rendered);
        assert_eq!(ValidationError::new(kind).to_string(), rendered);
    }
}

#[test]
fn only_a_failure_that_may_pass_on_its_own_is_transient() {
    let status = |status| Error::<IoError>::Status {
        status,
        body: Bytes::new(),
    };
    let mismatch: Error<IoError> = ValidationErrorKind::HashMismatch {
        file: BlobName::RootIndex,
        hash: FileHash::of(b""),
    }
    .into();
    let transient = [
        Error::Transport(transport()),
        Error::GenerationConflict {
            sent: crate::raw::Generation(1),
        },
        status(500),
        status(503),
        status(429),
        status(408),
        mismatch,
    ];
    for error in &transient {
        assert!(error.is_transient(), "{error:?}");
    }
    let lasting = [
        status(400),
        status(401),
        status(404),
        ValidationErrorKind::EmptyIndex.into(),
        Error::Unanswered {
            asked: 2,
            answered: 1,
        },
    ];
    for error in &lasting {
        assert!(!error.is_transient(), "{error:?}");
    }
}

#[test]
fn the_transport_and_the_payload_are_reachable_as_sources() {
    let error: Error<IoError> = Error::Transport(transport());
    assert!(error.source().is_some());
    let error: Error<IoError> = ValidationErrorKind::EmptyIndex.into();
    assert!(error.source().is_some());
    let error: Error<IoError> = Error::GenerationConflict {
        sent: crate::raw::Generation(1),
    };
    assert!(error.source().is_none());
}

#[test]
fn a_wrapped_json_error_is_the_source_rather_than_text() {
    let error = ValidationError::new(ValidationErrorKind::Notification(Cause::of(json_error())));
    let source = error.source().unwrap();
    assert!(source.downcast_ref::<crate::JsonError>().is_some());
    assert!(
        ValidationError::new(ValidationErrorKind::EmptyIndex)
            .source()
            .is_none()
    );
}

#[test]
fn a_validation_failure_converts_into_the_outer_error() {
    let error: Error<IoError> = ValidationError::new(ValidationErrorKind::EmptyIndex).into();
    assert!(matches!(
        error,
        Error::Validation(inner) if matches!(inner.kind(), ValidationErrorKind::EmptyIndex)
    ));
}

/// the error's message, then the message of each source
fn chain(error: &(dyn StdError + 'static)) -> Vec<String> {
    std::iter::successors(Some(error), |&error| error.source())
        .map(ToString::to_string)
        .collect()
}

/// assert that `error`'s chain has `depth` links and none repeats a later one's text
fn assert_chains_once(error: &(dyn StdError + 'static), depth: usize) {
    let messages = chain(error);
    assert_eq!(messages.len(), depth, "{messages:?}");
    for (index, message) in messages.iter().enumerate() {
        for later in messages.iter().skip(index + 1) {
            assert!(!message.contains(later.as_str()), "{messages:?}");
        }
    }
}

#[test]
fn a_wrapping_error_names_its_source_once() {
    let transport_failed: Error<IoError> = Error::Transport(transport());
    assert_chains_once(&transport_failed, 2);
    let invalid: Error<IoError> = ValidationErrorKind::Json(Cause::of(json_error())).into();
    assert_chains_once(&invalid, 3);
    assert_chains_once(
        &ValidationError::new(ValidationErrorKind::Notification(Cause::of(json_error()))),
        2,
    );
}

#[cfg(feature = "client")]
#[test]
fn a_variant_that_names_its_kind_shows_the_held_error_as_its_own() {
    use super::OpenPageError;
    let other = super::AlreadyOpen {
        id: crate::fake::id("document"),
        page: PageId::named("page"),
    };
    let wrapped: OpenPageError<IoError> = other.into();
    assert_eq!(chain(&wrapped), chain(&other));
}

#[cfg(feature = "client")]
#[test]
fn a_refused_document_edit_says_what_was_refused() {
    use crate::files::{ContentEditError, DocumentEditError};
    let page = PageId::named("page");
    let refusals = [
        (
            DocumentEditError::PageNotFound(page),
            format!("the document lists no page {page}"),
        ),
        (
            DocumentEditError::PageList(ContentEditError::NoPageList),
            "the page list cannot be edited".to_owned(),
        ),
    ];
    for (error, text) in refusals {
        assert_eq!(error.to_string(), text);
    }
}

#[cfg(feature = "client")]
#[test]
fn a_page_already_open_is_the_same_error_from_every_call() {
    use super::OpenPageError;
    let open = super::AlreadyOpen {
        id: item(),
        page: PageId::named("page"),
    };
    let wrapped: OpenPageError<IoError> = open.into();
    assert!(matches!(wrapped, OpenPageError::AlreadyOpen(held) if held == open));
    assert_eq!(chain(&wrapped), chain(&open));
}

#[cfg(feature = "library")]
#[test]
fn a_wrapping_sync_error_names_its_source_once() {
    use crate::crdt::AuthorError;
    use crate::files::ContentMergeError;
    use crate::files::edit::ContentEditError;
    use crate::files::page::blocks::Sequence;
    use crate::files::page::{MergeError, MergeSide, ReadError, ResolveError};
    use crate::library::{ConflictError, ContentError, CopyError, LoadError, PageError, SyncError};

    let cycle = || ResolveError::Cycle {
        sequence: Sequence::Text,
    };
    let offline = || PageError::Account(Error::Transport(transport()));
    assert_chains_once(&offline(), 2);
    assert_eq!(offline().to_string(), "the request got no answer");
    assert_chains_once(&PageError::<IoError>::Store(transport()), 2);
    assert_chains_once(
        &SyncError::Account(Error::<IoError>::Transport(transport())),
        2,
    );
    assert_chains_once(&SyncError::<IoError>::Store(transport()), 2);

    assert_chains_once(
        &crate::library::UntilSentError::<IoError>::TimedOut(Some(Error::Transport(transport()))),
        3,
    );
    assert_chains_once(
        &ConflictError::<IoError>::Copy(CopyError::NotEditable(ReadError::NotVersion6)),
        2,
    );
    assert_chains_once(&ConflictError::<IoError>::Store(transport()), 2);
    assert_chains_once(
        &ContentError::<IoError>::Edit(ContentEditError::AuthorsFull),
        2,
    );
    assert_chains_once(
        &ContentError::<IoError>::Copy(CopyError::NotEditable(ReadError::NotVersion6)),
        2,
    );
    assert_chains_once(&MergeError::Unresolved(cycle()), 2);
    assert_chains_once(&MergeError::Authors(AuthorError::Full), 2);
    assert_chains_once(
        &MergeError::Unreadable {
            side: MergeSide::Ours,
            error: ReadError::NotVersion6,
        },
        2,
    );
    assert_chains_once(&ContentMergeError::Authors(AuthorError::Full), 2);
    assert_chains_once(&ContentMergeError::Unreadable(Cause::of(json_error())), 2);
    assert_chains_once(
        &LoadError::<std::convert::Infallible>::malformed(json_error()),
        2,
    );
}

#[cfg(feature = "native")]
#[test]
fn a_wrapping_native_error_names_its_source_once() {
    use crate::platform::native::NativeError;
    use tokio_tungstenite::tungstenite;

    let file = NativeError::from(transport());
    assert_chains_once(&file, 2);
    assert!(
        file.source()
            .is_some_and(|source| source.downcast_ref::<IoError>().is_some())
    );

    let request = crate::platform::native::NativeOptions::client_builder()
        .build()
        .unwrap()
        .get("no scheme")
        .build()
        .unwrap_err();
    let http = NativeError::http(request);
    assert!(chain(&http).len() >= 2);
    assert!(
        http.source()
            .is_some_and(|source| source.downcast_ref::<crate::HttpError>().is_some())
    );

    let socket = NativeError::socket(tungstenite::Error::ConnectionClosed);
    assert_chains_once(&socket, 2);
    assert!(
        socket
            .source()
            .is_some_and(|source| source.downcast_ref::<crate::SocketError>().is_some())
    );
}

#[cfg(feature = "archive")]
#[test]
fn every_archive_error_renders_its_message() {
    use crate::client::{ArchiveError, ExportError, ImportError};
    use crate::entities::ItemKind;
    use zip::result::ZipError;
    let text = |value: &str| value.to_owned();
    let cases = [
        (
            ArchiveError::TooLarge { limit: 9 },
            "the archive's files unpack to more than 9 bytes",
        ),
        (
            ArchiveError::NoMetadata,
            "the archive holds no .metadata file",
        ),
        (
            ArchiveError::NestedMetadata {
                path: text("a/b.metadata"),
            },
            "the archive's .metadata is nested at 'a/b.metadata'",
        ),
        (
            ArchiveError::MisnamedFile {
                path: text("b.pdf"),
                id: text("a"),
            },
            "the archived file 'b.pdf' is not named for 'a'",
        ),
        (
            ArchiveError::UnusableName {
                path: text("a.b:c\n"),
            },
            "the archived file 'a.b:c\\n' has a colon or a control character in its name",
        ),
        (
            ArchiveError::Metadata(ValidationError::new(ValidationErrorKind::Json(Cause::of(
                json_error(),
            )))),
            "the archive's .metadata is not metadata",
        ),
        (
            ArchiveError::NotADocument {
                kind: ItemKind::Folder,
            },
            "the archive holds a folder, not a document",
        ),
        (
            ArchiveError::Unreadable(Cause::of(ZipError::FileNotFound)),
            "the archive could not be read",
        ),
    ];
    for (error, rendered) in cases {
        assert_eq!(error.to_string(), rendered);
        let chained = matches!(
            error,
            ArchiveError::Metadata(_) | ArchiveError::Unreadable(_)
        );
        assert_eq!(error.source().is_some(), chained);
        if matches!(error, ArchiveError::Unreadable(_)) {
            assert!(
                error
                    .source()
                    .is_some_and(|source| source.downcast_ref::<crate::ZipError>().is_some())
            );
        }
        let wrapped: ImportError<IoError> = error.into();
        assert_eq!(wrapped.to_string(), rendered);
        assert_eq!(wrapped.source().is_some(), chained);
    }
    let unwritable = ExportError::<IoError>::Unwritable(Cause::of(ZipError::FileNotFound));
    assert_eq!(unwritable.to_string(), "the archive could not be written");
    assert!(
        unwritable
            .source()
            .is_some_and(|source| source.downcast_ref::<crate::ZipError>().is_some())
    );
}
