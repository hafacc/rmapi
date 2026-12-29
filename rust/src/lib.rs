//! a client for the reMarkable cloud
//!
//! Start with a platform, which supplies http, hashing, a blob store, a store for a
//! library's saved state, a websocket and a timer. On tokio that is [`NativePlatform`]. For
//! another host, implement [`platform::Platform`]. The time and random bytes come from
//! [`now_millis`] and [`fill_random`].
//!
//! Sign in once with [`DeviceToken::register`], then make a [`Client`]. A client lists,
//! reads, creates, renames, moves, stars, trashes, restores and purges items.
//!
//! An item is named by an [`ItemRef`]: its id and the state it was read at. An edit takes
//! the reference and fails if the item changed since, and an edit that keeps the item
//! returns its new reference. A reference also names the item's kind ([`kind`]), so a page
//! call takes only a document's reference. [`Client::raw`] gives the protocol operations
//! underneath, and [`ClientFiles::notifications`] says when another device has synced.
//!
//! A [`library::Library`] is built on a client. It keeps the whole account as documents and
//! folders that work offline, queues the edits made on them, and merges them with the
//! account on [`sync`][library::Library::sync]. It saves its own state through the
//! platform's [`platform::StateStore`], which a [`NativePlatform`] keeps in memory or in a
//! directory.
//!
//! A [`files::page::Page`] is a page of a document, which is read, edited and merged with no
//! client; an edit is made as a [`files::page::InstallId`] the caller keeps. A client
//! fetches a page as a [`ClientPage`], which it edits as an id of its own. [`files`] has the
//! other files of an item too, and [`raw`] the protocol and its values. The root has the ids
//! ([`ItemId`] and [`PageId`]), the tokens, the client and the errors of more than one module.
//!
//! Use a [`library::Library`] for a program that shows and edits the account and works
//! offline, a [`Client`] for single commands and scripts, and a [`files::page::Page`] for a
//! `.rm` file on its own.
//!
//! # Examples
//!
//! Register with the code from <https://my.remarkable.com/device/desktop/connect> and list
//! every item. The client renews its session from the device token when the session runs
//! out.
//!
//! ```no_run
//! # #[cfg(all(feature = "client", feature = "native"))]
//! # async fn example() -> Result<(), Box<dyn std::error::Error>> {
//! use rmapi::platform::native::NativePlatform;
//! use rmapi::{Client, ClientOptions, ConnectCode, DeviceToken, RegisterOptions};
//!
//! let platform = NativePlatform::default();
//! // the name makes a later sign-in on this machine register as the same device
//! let options = ClientOptions {
//!     name: "my-app".into(),
//!     ..ClientOptions::default()
//! };
//! let code = ConnectCode::parse("abcdefgh")?;
//! let device = DeviceToken::register(&platform, code, &options, &RegisterOptions::default()).await?;
//! // save `device`, which does not expire
//!
//! let api = Client::new(platform, &device, &options);
//! let listing = api.list_items().await?;
//! for listed in listing.items() {
//!     println!("{} ({:?})", listed.metadata().name(), listed.item().kind());
//! }
//! for (item, error) in listing.unreadable() {
//!     println!("{} could not be read: {error}", item.id());
//! }
//! # Ok(())
//! # }
//! ```
//!
//! Make a folder and upload a pdf from a file into it, starred.
//!
//! ```no_run
//! # #[cfg(all(feature = "client", feature = "native"))]
//! # async fn example(api: rmapi::Client<rmapi::platform::native::NativePlatform>)
//! # -> Result<(), Box<dyn std::error::Error>> {
//! use rmapi::platform::native::NativeBody;
//! use rmapi::{BodyKind, Destination, DocumentBody, DocumentOptions};
//!
//! let folder = api.create_folder("reading", Destination::Root).await?;
//! let pdf = NativeBody::from_file("a paper.pdf");
//! let options = DocumentOptions {
//!     starred: true,
//!     ..DocumentOptions::default()
//! };
//! let body = DocumentBody::Given { body: &pdf, kind: BodyKind::Pdf };
//! let paper = api
//!     .create_document("a paper", body, folder, &options)
//!     .await?;
//! println!("uploaded {}", paper.id());
//! # Ok(())
//! # }
//! ```
//!
//! Open the offline library from what its platform saved, draw a stroke on a page and sync.
//!
//! ```no_run
//! # #[cfg(all(feature = "library", feature = "native"))]
//! # async fn example(api: rmapi::Client<rmapi::platform::native::NativePlatform>, points: &[u8])
//! # -> Result<(), Box<dyn std::error::Error>> {
//! use rmapi::library::{Entry, Handles, Library, LibraryOptions, SyncOptions};
//! use rmapi::files::page::{At, Color, DeviceModel, EncodedStroke, Pen, PointBytes};
//!
//! let library = Library::load(api, &LibraryOptions::default()).await?;
//! library.sync(&SyncOptions::default()).await?;
//!
//! let named = |entry: &Entry<_>| entry.name() == "notes";
//! let Some(Entry::Document(notes)) = library.entries().into_iter().find(named) else {
//!     return Err("no document named notes".into());
//! };
//! let first = notes.pages().await?.next().ok_or("notes has no page")?;
//!
//! let mut page = first.open(DeviceModel::Rm110).await?;
//! let points = PointBytes::packed(points).ok_or("not whole points")?;
//! let stroke = EncodedStroke::new(Pen::Fineliner2, Color::Black, points);
//! page.edit()?.drawing_layer()?.add_stroke(At::End, &stroke)?;
//! page.close().await?;
//!
//! library.sync(&SyncOptions::default()).await?;
//! # Ok(())
//! # }
//! ```
//!
//! # Features
//!
//! With no features the crate has [`platform`], [`files`], [`raw`], the ids, the tokens,
//! [`ClientOptions`] and [`Error`], which is enough to register and to make protocol calls
//! through a [`raw::RawClient`], and the program supplies the time and random bytes with
//! [`define_platform!`].
//!
//! - `client` (default) adds [`Client`] with its options and results, [`ClientPage`] and
//!   [`notifications::Notifications`], and implies `page`.
//! - `page` (default) adds [`files::page`] and [`files::Content::merge`], and needs no
//!   client.
//! - `library` (default) adds [`library`], and implies `client`.
//! - `template` (default) adds [`files::template`], a template laid out for a page, and
//!   needs no client.
//! - `default-platform` (default): [`now_millis`] and [`fill_random`] read the system's
//!   clock and randomness; without it, the program calls [`define_platform!`] once. While
//!   any crate of the build turns it on, a call to [`define_platform!`] fails to compile.
//! - `native` (default) adds [`platform::native`], [`NativePlatform`] and [`NativeBody`].
//! - `archive` adds [`Client::document_archive`],
//!   [`Client::create_document_from_archive`] and [`ArchiveOptions`], and implies `client`.
//! - `bindings` adds `from_raw` and `to_raw` to [`raw::Generation`], `PageVersion`,
//!   `LibraryVersion`, `TextOffset`, `Slot`, `LayerId` and `DrawnId`, and `Default` to
//!   `Generation`, `PageVersion` and `LibraryVersion`, for a language binding to carry them as
//!   numbers or bytes; and [`views`], the flat buffers a binding hands pages and listings
//!   over in. It implies `client`, `library`, `page` and `template`.
//! - `testing` adds `testing::FakeCloud`, an in-memory reMarkable cloud that a platform hands
//!   its requests to in an app's tests.
//! - `cli` builds the `rmapi` command line, and implies `default-platform`, `native`, `client`
//!   and `template`.
#![cfg_attr(
    not(feature = "native"),
    doc = "",
    doc = "[`NativePlatform`]: #features"
)]
#![cfg_attr(not(feature = "client"), doc = "", doc = "[`Client`]: #features")]
#![cfg_attr(not(feature = "client"), doc = "", doc = "[`Client::raw`]: #features")]
#![cfg_attr(
    not(feature = "client"),
    doc = "",
    doc = "[`ClientFiles::notifications`]: #features"
)]
#![cfg_attr(
    not(feature = "library"),
    doc = "",
    doc = "[`library::Library`]: #features"
)]
#![cfg_attr(
    not(feature = "library"),
    doc = "",
    doc = "[library::Library::sync]: #features"
)]
#![cfg_attr(
    not(feature = "page"),
    doc = "",
    doc = "[`files::page::Page`]: #features"
)]
#![cfg_attr(
    not(feature = "page"),
    doc = "",
    doc = "[`files::page::InstallId`]: #features"
)]
#![cfg_attr(not(feature = "client"), doc = "", doc = "[`ClientPage`]: #features")]
#![cfg_attr(
    not(feature = "client"),
    doc = "",
    doc = "[`notifications::Notifications`]: #features"
)]
#![cfg_attr(not(feature = "page"), doc = "", doc = "[`files::page`]: #features")]
#![cfg_attr(not(feature = "library"), doc = "", doc = "[`library`]: #features")]
#![cfg_attr(
    not(feature = "template"),
    doc = "",
    doc = "[`files::template`]: #features"
)]
#![cfg_attr(not(feature = "bindings"), doc = "", doc = "[`views`]: #features")]
#![cfg_attr(
    not(feature = "page"),
    doc = "",
    doc = "[`files::Content::merge`]: #features"
)]
#![cfg_attr(
    not(feature = "native"),
    doc = "",
    doc = "[`platform::native`]: #features"
)]
#![cfg_attr(not(feature = "native"), doc = "", doc = "[`NativeBody`]: #features")]
#![cfg_attr(
    feature = "native",
    doc = "",
    doc = "[`NativePlatform`]: platform::native::NativePlatform",
    doc = "[`NativeBody`]: platform::native::NativeBody"
)]
#![cfg_attr(
    not(feature = "archive"),
    doc = "",
    doc = "[`Client::document_archive`]: #features"
)]
#![cfg_attr(
    not(feature = "archive"),
    doc = "",
    doc = "[`Client::create_document_from_archive`]: #features"
)]
#![cfg_attr(
    not(feature = "archive"),
    doc = "",
    doc = "[`ArchiveOptions`]: #features"
)]
#![cfg_attr(docsrs, feature(doc_cfg))]
#![cfg_attr(
    test,
    expect(
        clippy::arithmetic_side_effects,
        clippy::string_slice,
        reason = "a test panicking on overflow is a test failing, which is what it is for"
    )
)]

mod auth;
#[cfg(any(feature = "client", feature = "native"))]
mod backoff;
mod cache;
#[cfg(feature = "client")]
mod client;
mod coalesce;
mod counter;
#[cfg(feature = "page")]
mod crdt;
mod entities;
mod error;
#[cfg(test)]
#[cfg_attr(
    not(feature = "library"),
    expect(
        dead_code,
        reason = "much of the fake cloud serves only the client's or the library's tests"
    )
)]
mod fake;
#[cfg(test)]
#[cfg_attr(
    not(feature = "client"),
    expect(
        dead_code,
        reason = "the scripted sockets serve only the notification stream's tests"
    )
)]
mod fake_socket;
pub mod files;
mod flight;
#[cfg(test)]
mod fuzz_seeds;
#[cfg(fuzzing)]
#[doc(hidden)]
pub mod fuzzing;
mod hash;
pub mod kind;
#[cfg(feature = "library")]
pub mod library;
mod link;
#[cfg(feature = "client")]
pub mod notifications;
#[cfg(test)]
mod perf;
pub mod platform;
mod poison;
pub mod raw;
#[cfg(test)]
mod test_support;
#[cfg(any(test, feature = "testing"))]
pub mod testing;
#[cfg(feature = "bindings")]
pub mod views;

pub use auth::{
    AccountId, ConnectCode, ConnectCodeError, DeviceDescription, DeviceId, DeviceToken,
    OtherAccount, OtherDevice, RegisterOptions, SessionToken, SetSessionError, TokenError,
};
pub use bytes::Bytes;
#[cfg(feature = "archive")]
pub use client::{ArchiveError, ArchiveOptions, ExportError, ImportError};
#[cfg(feature = "client")]
pub use client::{
    Batch, BatchFile, BatchFiles, Client, ClientContent, ClientFile, ClientFiles, ClientHighlights,
    ClientMetadata, ClientPage, ClientPageData, ClientPageMetadata, ClientRef, ClientTemplate,
    DocumentOptions, HeldFile, ItemRefs, ListedItem, ListedItemWithContent, Listing, ManyResult,
    OnConflict, PageCopies,
};
pub use entities::{
    BodyKind, Destination, DocumentBody, DocumentKind, DocumentRef, FileHash, FolderRef, ItemFile,
    ItemId, ItemKind, ItemRef, PageId, Parent, ParseHashError, ParseIdError, StoredBody,
    TemplateRef, TypedRef,
};
#[cfg(feature = "page")]
pub use error::AlreadyOpen;
#[cfg(feature = "page")]
pub use error::PostcardError;
#[cfg(feature = "archive")]
pub use error::ZipError;
#[cfg(feature = "client")]
pub use error::{
    AddError, AdoptError, AllPagesError, BodyError, CopyPagesError, CreateDocumentError,
    CreateError, FileMergeError, ItemError, KindError, MoveError, MoveManyError, OpenPageError,
    PageCountError, PageError, PullAllError, PullError, PurgeItemsError, PushAllError, PushError,
    PutPageError, RestoreError,
};
pub use error::{Cause, Error, JsonError, ValidationError, ValidationErrorKind};
#[cfg(feature = "native")]
pub use error::{HttpError, SocketError};
pub use link::{fill_random, now_millis};
pub use raw::DownloadProgress;
pub use raw::options::ClientOptions;

/// the proptest config, with `default` cases unless `PROPTEST_CASES` is set
#[cfg(all(test, any(feature = "page", feature = "native")))]
fn proptest_config(default: u32) -> proptest::test_runner::Config {
    if std::env::var_os("PROPTEST_CASES").is_some() {
        proptest::test_runner::Config::default()
    } else {
        proptest::test_runner::Config::with_cases(default)
    }
}
