# Architecture

A map of the `rmapi-rs` code for someone about to read it.
Paths are relative to `rust/`.
The [README](README.md) covers what the crate does for a user.

## Overview

The crate is a client for the reMarkable cloud.
The host supplies http, hashing, a blob store, a store for a library's saved state, a
websocket and a timer through the `Platform` trait.
The time and random bytes come from `now_millis` and `fill_random`: the system's with the
`default-platform` feature, or the functions a program gives `define_platform!`, found at
link time under the symbols `__rmapi_v0_2_now_millis` and `__rmapi_v0_2_fill_random`. The
`v0_2` names the releases Cargo takes as compatible, `v0_3` for 0.3 and `v1` for 1, and
changes with each breaking release so two of them in one program cannot take each other's.
The rest is async Rust with no runtime of its own.
It has three parts above the protocol.

- `Client`, commands that each make a complete read or write
- `library::Library`, a local copy of the account that works offline and merges with it on a sync
- `files::page::Page`, a `.rm` page that is read, edited and merged

The account is a set of files named by the SHA-256 of their contents, and one root that
names the index of every item.
A write uploads new files and then swaps the root, giving the generation number it read.
The swap fails if another client wrote the root first, and the writer reads again and
retries.
[crdt.md](https://github.com/hafacc/rmapi/blob/main/docs/crdt.md) gives the merge rules
the code follows.

## Layers

Listed bottom to top.
A layer mostly calls the layers above it in the table.

| layer | job | files |
|---|---|---|
| platform | the trait a host implements, the `StateStore` a library saves itself through, and the stores held in memory | `src/platform.rs` |
| native platform | the platform for tokio, and the http client it builds | `src/platform/native.rs`, `src/platform/native/store.rs` (blobs in files), `src/platform/native/state.rs` (`NativeState` and `StateDir`, a library's saved state in files), `src/platform/native/socket.rs` (websocket), `src/platform/native/error.rs` |
| ids and kinds | ids, hashes, item references and their `DocumentRef`, `FolderRef` and `TemplateRef` names, `Destination`, a body to send, the kinds of item and the markers a reference names its kind by, and the macro for a counter a caller passes back | `src/entities.rs`, `src/kind.rs`, `src/hash.rs`, `src/counter.rs` |
| time and randomness | `now_millis`, `fill_random` and `define_platform!`, the two things a host supplies outside the `Platform`, and the clock and randomness each test thread owns | `src/link.rs` |
| json files | `.metadata` and the `.content` of each kind, each as read with the timed edits made since and their `merge` onto a newer version, the fields of a `.content` a caller sets, per-page files, the order of a document's pages, which file is which, a number kept as the file has it | `src/files.rs`, `src/files/metadata.rs`, `src/files/content.rs`, `src/files/recorded.rs` (a file as read, its timed edits, and which still apply on a newer version), `src/files/field.rs`, `src/files/sidecar.rs`, `src/files/order.rs`, `src/files/role.rs`, `src/files/number.rs` |
| requests | batching requests into one platform call, one fetch per blob, a blob cache, retry waits, locking | `src/coalesce.rs`, `src/flight.rs`, `src/cache.rs`, `src/backoff.rs`, `src/poison.rs` |
| raw protocol | one method per protocol operation, a file read as bytes, indexes and the root, renewing a refused session, the hosts, cache, retries, session renewals and name a client is made with | `src/raw.rs` (`RawClient`, `BlobOf`), `src/raw/index.rs`, `src/raw/options.rs` (`ClientOptions`) |
| tokens | the device and session tokens, registering a device, fetching a session token | `src/auth.rs` |
| client | the commands | `src/client/` (below) |
| notifications | the websocket that announces each sync, exported as `notifications` | `src/notifications.rs` |
| pages | reading, editing and merging `.rm` pages | `src/files/page/` (below) |
| `.content` | merging two copies of a `.content`, editing its page list, `PagePosition`, an end of the document, and `DocumentEditError` | `src/files/merge.rs`, `src/files/edit.rs`, `src/crdt.rs`, `src/crdt/authors.rs` |
| templates | laying out a template's `.template` for a page, the widths of its text, and rmapi's versions of the tablet's papers, with the `template` feature | `src/files/template.rs`, `src/files/template/` (below) |
| library | the offline library | `src/library/` (below) |
| views | the flat buffers a language binding hands pages and listings over in, with the `bindings` feature; `src/views.rs` documents the layout every buffer shares | `src/views.rs`, `src/views/` |
| testing | `testing::FakeCloud`, an in-memory cloud that answers a platform's requests and opens its notification sockets, with the `testing` feature; the crate's own tests, the language bindings' testing packages and every benchmark run against it | `src/testing.rs` |
| command line | the `rmapi` binary | `src/bin/rmapi/` |

### Where a type is exported

A type is exported from the module of its family, and only there.
The one exception is `InstallId`, in `files` and again in `files::page`, since
`files::page` needs the `page` feature.
A root type naming it in a signature does not move it to the root.

- `files` has what an item's files hold and what names them: `files::Metadata`,
  `files::Content` and the `.content` of each kind, `files::FileRole`, `files::FileName`,
  and with `page` the merge of a `.content`'s edits onto a newer version
  (`Content::merge` in `src/files.rs` and each kind's `merge` in `src/files/content.rs`, over
  `src/files/merge.rs`).
- `files::page` has a `.rm` page and its parts: `files::page::Page`, the layers and text it
  hands out, a stroke to add, and the errors, among them `files::page::AuthorError`.
  `files::page::blocks` has the blocks the file stores, with the `CrdtId` that names an
  item in every copy of a page, `HEADER_LENGTH` and `FloatPoint`.
- `raw` has the protocol and its values: `raw::RawClient`, `raw::RootIndex`,
  `raw::ItemIndex`, `raw::RootInfo`, `raw::SchemaVersion`.
- `library` has the offline library, `platform` what a host implements, with its
  `StateStore`, and `platform::native` the tokio platform with `StateDir`.
- The root has the ids and kinds (`ItemId`, `ItemKind`, `Parent`, `Destination`, and
  `DocumentRef`, `FolderRef` and `TemplateRef` for `ItemRef` of each kind), the tokens,
  `now_millis`, `fill_random`, `define_platform!`, `Client` with its options, results and errors, and `Error`, which more than one
  module returns.

The file a type is defined in follows the same families, and `src/lib.rs` lists what each
feature adds.

Each module has its own errors.

| error | from | file |
|---|---|---|
| `Error`, `ValidationError` | `RawClient` and the `Client` calls that fail only at the account; `ValidationError` is what the account sent | `src/error.rs` |
| `ItemError`, `MoveError`, `RestoreError`, `MoveManyError`, `CreateDocumentError`, `CreateError` | a `Client` edit of one item, and `put_metadata` and `put_content`, whose `HashChanged` says the item changed since it was read and the caller reads again and `merge`s; `move_to`, `restore` and `restore_into`, `move_many`, `create_document`, and `create_folder` and `create_template`; each holds `Error` as its `Account`, and lists only what its call can return | `src/error.rs` |
| `PageError`, `OpenPageError`, `AllPagesError`, `PutPageError`, `BodyError` | a `Client` read of a page's files, a read of a page to edit, a read of all of a document's pages to edit, a write of pages' files, and a read of a body | `src/error.rs` |
| `PushError`, `PullError`, `FileMergeError`, `AddError`, `PushAllError`, `PullAllError`, `PageCountError`, `CopyPagesError` | a `ClientFile` push and a `Batch`'s, whose `CopyNotPushed` is a copied page's ink left out, a pull, whose `Merge` holds the `.content`'s or page's merge error, a file a `Batch` refuses, `push_all`, `pull_all`, `ClientContent::set_page_count`, and `ClientContent::copy_pages` | `src/error.rs` |
| `KindError` | `Client::check_kind` | `src/error.rs` |
| `ParseIdError`, `ParseHashError` | reading an id or a hash from text | `src/entities.rs` |
| `TokenError`, `NotAJwt` | reading a session token, and a device token, from text | `src/auth.rs` |
| `ConnectCodeError` | `ConnectCode::parse` given text of the wrong length | `src/auth.rs` |
| `OtherDevice` | `set_session` given a token of another device, and the auth host answering with one (`ValidationErrorKind::SessionDevice`) | `src/auth.rs` |
| `ArchiveError`, `ExportError`, `ImportError` | a zip read as a document, inside `ImportError::Archive`; writing and reading a document as one zip | `src/client/archive.rs` |
| `AlreadyOpen` | `ClientFiles::adopt` and `blank_page`, inside `OpenPageError::AlreadyOpen` from `page`, `AllPagesError::AlreadyOpen` from `all_pages`, and `library::OpenPageError::AlreadyOpen` from the library | `src/error.rs` |
| `Cause`, `JsonError`, `PostcardError`, `ZipError`, `HttpError`, `SocketError` | an error from outside the crate, one case per dependency, each behind a type of this crate that hides the dependency's, inside `NativeError`, `ArchiveError`, `ExportError`, `ValidationErrorKind`, `ContentMergeError` and `LoadError::Malformed` | `src/error.rs` |
| `NotHeld`, `library::MoveError`, `library::RestoreError`, `library::CreateError`, `library::BodyError`, `library::StoreBodyError` | a library item's edits, its `move_to`, its `restore` and `restore_into`, `create_document`, `body`, and `store_body`; each has the name of the client's error for the same call (`MoveError`, `RestoreError`, `CreateError`, `BodyError`), and a case with the same name has the same fields | `src/library/error.rs` |
| `NativeError` | the native platform, its `StateDir` among it (`StateInUse`, `RecordTooLong`, `Io`) | `src/platform/native/error.rs` |
| `PageError`, `library::OpenPageError` | `DocumentPage::read` and `highlights`, and `open`, which may fetch the page; `open` adds `NoPageIds` and `AlreadyOpen` | `src/library/error.rs` |
| `DefinitionError`, `DrawingError` | a template's `definition` and `put_definition`, and `Library::template_drawing` | `src/library/error.rs` |
| `library::ExportError` | `library::Document::archive` | `src/library/error.rs` |
| `ConflictError` | `Conflict::bytes`, which reads only the library's own copy | `src/library/error.rs` |
| `ContentError` | the library's reads and edits of `.content`, tags and pages on an item, which fetch nothing | `src/library/error.rs` |
| `library::CopyPagesError` | `Document::copy_pages` and `DocumentPage::copy_pages_after`, which may fetch a page to copy; its `LocalCopy` holds the `CopyError` other library errors hold as `Copy`, with the document | `src/library/error.rs` |
| `SyncError` | `Library::sync` and `sync_with_progress`, and inside `UntilSentError::Sync`; `Save` when the state store fails | `src/library/error.rs` |
| `FetchError` | `OpenPage::close` and `prune_store`, which may fetch the account's copy of a file | `src/library/error.rs` |
| `FileError` | `EntryFile::bytes`, `store` and `is_stored`, and an item's `store_files`, `unstored_files` and `local_size_bytes` | `src/library/error.rs` |
| `UntilSentError` | `Library::sync_until_sent`, `sync_until_sent_with_progress` and `sync_until` | `src/library/error.rs` |
| `LoadError` | `Library::load`, inside `LoadFailed`, which gives the client back; `State` when the state store fails | `src/library/journal.rs`, `src/library/loading.rs` |
| `CopyError` | a local copy a read, an edit or a kept conflict could not read, in the `Copy` case of a library error and `ConflictReason::Unreadable`; an account copy that cannot be read is `ConflictReason::AccountUnreadable` | `src/library/document.rs` |
| `ReadError` | reading a page | `src/files/page/error.rs` |
| `ResolveError` | `BlocksPage::resolve` | `src/files/page/scene.rs` |
| `EditError`, `LayerError`, `TextError` | starting an edit of a `Page`, editing a layer, editing typed text | `src/files/page/error.rs` |
| `MergeError` | `Page::merge` | `src/files/page/merge.rs` |
| `ContentMergeError`, `ContentEditError`, `DocumentEditError`, `PageNotFound`, `CopyRefused` | merging and editing a `.content`: `ContentEditError` alone from adding a page at an end, `PageNotFound` alone from the page-tag calls, `CopyRefused` inside the client's and the library's `CopyPagesError` | `src/files/merge.rs`, `src/files/edit.rs` |
| `AuthorError` | an author table, inside `EditError`, `MergeError` and `ContentMergeError`; exported in `files::page` | `src/crdt/authors.rs` |

### `client`

| file | job |
|---|---|
| `src/client.rs` | `Client`, its session, the root, and reading `.metadata` and `.content` |
| `src/client/listing.rs` | listing items |
| `src/client/edit.rs` | rename, move, star, trash, restore and purge, and `put_metadata` and `put_content`, which write a file with its edits if the account still lists it as read |
| `src/client/create.rs` | new folders and documents, and `DocumentOptions` |
| `src/client/bodies.rs` | reading pdfs and epubs, with the kind read, and `store_body` |
| `src/client/files.rs` | writing page files, and a template's `.template` with `put_template` |
| `src/client/held.rs` | `ClientFiles`, which reads each file as a `ClientFile` held with the client (`&Client` or `Arc<Client>`) and the item's reference, with `push`, `pull` and `OnConflict`, and `ClientContent::copy_pages`, which returns the `PageCopies` to push with the `.content` |
| `src/client/held/tracked.rs` | `HeldFile`, what each kind of file does to be pushed: its staging, merge and what it takes on once written; and the enums of every kind of held file a batch walks, with no trait objects |
| `src/client/held/push.rs` | `Batch`, and `push_all` and `pull_all` over a tuple, every file of a batch in one root write or read |
| `src/client/page.rs` | the client's hold on each page it has handed out, so it hands out one copy at a time |
| `src/client/commit.rs` | many edits in one root write |
| `src/client/archive.rs` | a document as one zip, with the `archive` feature |

### `files::template`

| file | job |
|---|---|
| `src/files/template.rs` | `Template::layout`, and the `Drawing` it returns with its marks, steps and colors |
| `src/files/template/expression.rs` | the arithmetic a template's numbers are written in |
| `src/files/template/layout.rs` | the constants, groups, repeats, paths and text of a template placed on a page |
| `src/files/template/font.rs`, `src/files/template/font/widths.rs` | how wide the tablet sets text, from reMarkable Sans's advances and kerning |
| `src/files/template/builtin.rs`, `src/files/template/builtin/` | `PageTemplate`, a page's template name read, and rmapi's own `.template` for each built-in paper |

### `files::page`

| file | job |
|---|---|
| `src/files/page.rs` | the `files::page` module and what it exports |
| `src/files/page/legacy.rs` | version 3 and 5 pages, and the version a header names |
| `src/files/page/wire.rs` | the tagged encoding of version 6 blocks, and `BlockError`, why a block is kept as bytes, private to the crate |
| `src/files/page/v6.rs` | reading version 6 blocks into a `BlocksPage` |
| `src/files/page/v6_write.rs` | writing a `BlocksPage` back byte for byte |
| `src/files/page/scene.rs` | `BlocksPage::resolve`, which returns layers, strokes, highlights and text in order |
| `src/files/page/ids.rs` | the order blocks are written in |
| `src/files/page/blocks.rs` | the `files::page::blocks` module, which re-exports the block types and `CrdtId` of `src/files/page/v6.rs` and what `src/files/page/scene.rs` resolves them to |
| `src/files/page/codes.rs` | pen, color, inline format and device codes |
| `src/files/page/editable.rs` | `Page`, an editable version 6 page |
| `src/files/page/layer.rs` | `Layer` and `LayerMut`, the layers a `Page` hands out, the `LayerId` that names one, `StrokeRef` and `HighlightRef`, and the `DrawnId` that names one of those |
| `src/files/page/text.rs` | `Text`, `TextEntry` and `TextMut`, the typed text a `Page` hands out, and the box a tablet gives new text |
| `src/files/page/layout.rs` | the baseline and height of each line of typed text, with every number they depend on |
| `src/files/page/edit.rs` | `PageMut`, which `Page::edit_as` returns and the layers and text to edit come from |
| `src/files/page/error.rs` | `ReadError`, `EditError`, `LayerError` and `TextError`, and `OpError`, the crate's own error of an edit or an op |
| `src/files/page/model/` | `PageModel`, the state a `Page` holds |
| `src/files/page/model/read.rs`, `src/files/page/model/write.rs` | a `PageModel` from and to bytes |
| `src/files/page/model/edit.rs` | applying an `EditOp` |
| `src/files/page/model/order.rs`, `src/files/page/model/tree.rs` | the order of each sequence |
| `src/files/page/model/text.rs` | typed text |
| `src/files/page/model/placement.rs` | where the groups anchored to the typed text are placed. The model and every `EditOp` hold stored coordinates; `Page` adds a group's shift to what it hands out and takes it off what it is given |
| `src/files/page/model/render.rs` | the whole page as a list of changes |
| `src/files/page/op.rs` | `EditOp`, the edit a `LayerMut` or `TextMut` call makes, private to the crate |
| `src/files/page/op/saved.rs` | an `EditOp` as the bytes the library logs |
| `src/files/page/merge.rs` | `merge_read`, which `Page::merge` calls to merge two copies of a page |

### `library`

The library holds three values.
The base is the account as last read.
The queue is the local changes not yet sent, each with a stamp from the clock.
The derived tree is the base with the queue applied.
A caller reads it through the objects `Handles` hands out, on a `&Library` or an
`&Arc<Library>`.
An item of a parent cycle, and an item whose folder is missing, is under neither the root
nor the trash: its `top` is `Top::Stray`, and `Handles::stray` lists it.
Nothing is written to fix such a parent.

The library saves itself through the platform's `StateStore`: each change adds a record,
and now and then the records are replaced with one snapshot.
What a sync has to report and a later one would not find again (`Unreported`) is part of
that state: every loss, conflict and overwritten field is recorded in the ledger with the
change that caused it, and leaves it only through `Library::reported`, as a sync returns.
`Library::load` reads the state back, and gives the client the root's hash and generation
(`Client::resume_from`), so a stale first read of the root does not take the base back to
before an edit the library sent. State an earlier version saved has no generation, so the
client writes the first root it reads back unchanged, unless it is the one saved, which the
account refuses if it has moved on. A library that signs in with nothing saved has nothing to
check its first read against, so it takes a stale one as the account: an edit to the value it
shows does nothing, and a name or definition given then can lose to a later-timed one it has
not seen (`docs/crdt.md` §8).

The order of the last `mod` lines in `src/library.rs` is the order rustdoc lists the
methods of `Library` in: loading, reading, editing, bodies, open pages, document files,
saving, syncing, syncing until sent, status, upkeep, tags.

A library stamps its edits with an install id of its own, which is also its author on a
page and in a page list.
It is random and new with each library (`Authors`, `src/library/journal.rs`), and saved
before the first edit made as it, so a library that signs in again as the same device, or on
a clone of the machine, never gives an id that another gave.
The client hashes its own id from the device id its device token, or the session token it
was made from, names and the client's name (`InstallId::derive`, `src/entities.rs`), so the
library and direct calls of its client edit pages as two installs. The client's is not saved.
A library an earlier version saved gets a new id for pages, and keeps the one it derived
(`InstallId::derive_library`) for page lists, as its saved edits to one are made again.
Once either edits a page, `Page::authors` lists it.

A client's device never changes: `RawClient` holds it outside the session, and
`set_session` refuses a token of another device. Its account is the one its device token
names, or else the first a session token given to it names (the `UserID` of its
`auth0-profile` claim), and `set_session` refuses a token that names another; a session
fetched with the device token is not compared, as it can be of no other account.

The snapshot holds the device and account a library was saved under, and the first records of
a log with no snapshot name them (`Entry::Device`, then `Entry::Account` where the account is
known). State an earlier build saved names no account, so the first record added to it does.
`Library::load` checks both against its client's (`is_clients`,
`src/library/journal.rs`), the accounts only where both sides know one, since every account
signed in from one program on one machine has the same device id. State saved under another
device or account, as by an earlier sign-in, is cleared from the state store and
the library starts empty, since its unsent edits cannot be sent from the new sign-in. The
platform's store, named by hash, stays.

A device token names its account too (`AccountId`, the `auth0-userid` claim, which
`DeviceToken::parse` requires). `NativePlatform::in_directory` keeps blobs and state in a
directory named for it (`AccountId::storage_name`, the hex SHA-256 of the id), so two accounts
signed in on one directory never see each other's copy. A cleared `FileStore`
and `StateDir` remove their directories, and the account's directory once it is empty,
so `sign_out` leaves nothing of the account.

| file | job |
|---|---|
| `src/library.rs` | `Library`, its state, and the helpers its methods share |
| `src/library/loading.rs` | `Library::load`, which reads the state store, `LoadFailed` and `LibraryOptions` |
| `src/library/reading.rs` | `Handles`: the root, the trash, the stray items and items by id, every item, versions, and waiting for a change (`wait_for_change`) |
| `src/library/editing.rs` | renaming, moving, trashing, restoring, starring, purging and new folders |
| `src/library/saving.rs` | `Library::save`, which appends the new records to the state store, and the snapshot that replaces them |
| `src/library/upkeep.rs` | store upkeep, and `sign_out`, which takes the library by value |
| `src/library/ledger.rs` | `Ledger`, which holds the base, the queue and the derived tree |
| `src/library/ledger/judge.rs` | deciding each queued change against what the account did |
| `src/library/ledger/changes.rs` | the library's version and what each version changed |
| `src/library/entry.rs` | `Document`, `Folder` and `Entry`, which read an item of one tree and edit it |
| `src/library/entry/place.rs` | `Root`, `Trash` and `Stray`, `Place`, which lists and creates in the root, the trash and a folder, `Location` and `Top`, where an item sits, and `Destination`, which a move takes |
| `src/library/entry/listing.rs` | `Entries`, every item at one version, and `Changes` |
| `src/library/entry/page.rs` | `DocumentPage`, a page of a document, by id or, for a PDF or EPUB that lists none, by index, and copying pages into a document |
| `src/library/entry/highlight.rs` | `PageHighlight`, a highlight of a page, from its `.rm` or its `.highlights` file |
| `src/library/archive.rs` | `library::Document::archive`, a document as one zip as this device shows it |
| `src/library/entry/file.rs` | `EntryFile`, a file the account lists for an item, read through the item it came from |
| `src/library/entry/field.rs` | `Document::set_field` |
| `src/library/tree.rs`, `src/library/tree/item.rs` | `Tree` and `Item`, which the objects read and which are private to the crate |
| `src/library/change.rs` | one stamped field write |
| `src/library/stamp.rs` | `Stamp`, which orders writes, and the source of new stamps |
| `src/library/journal.rs` | the records and snapshot the state store holds, as values and as bytes, and `LoadError` |
| `src/library/saved.rs` | how a snapshot or log entry holds the crate's values that have no `serde` impls of their own: queued edits, stamps, conflict reasons, file names and generations |
| `src/library/pass.rs` | one sync |
| `src/library/diff.rs` | the difference between two trees, as changes to send |
| `src/library/document.rs`, `src/library/files.rs` | document files and a folder's `.content` edited offline and merged at sync, and `Conflict`, a kept file whose edits were not sent |
| `src/library/tags.rs` | `Library::tags` and `TagNames`, the tag names in use |
| `src/library/open.rs`, `src/library/open/copies.rs` | `OpenPage`, and opening and closing its copy of a page |
| `src/library/open/single_edits.rs` | page edits that open, edit and close in one call, for the tests |
| `src/library/bodies.rs` | pdfs and epubs created offline, and reading a document's body with its kind |
| `src/library/units.rs` | `Unit`, the files of an item that a sync sends together or not at all |
| `src/library/until_sent.rs` | `sync_until_sent` and `sync_until` |
| `src/library/report.rs` | `SyncReport` |
| `src/library/status.rs` | progress of a running sync, and what the library says of its syncs |

## Main types

| type | what it is |
|---|---|
| `platform::Platform` | the trait a host implements |
| `platform::Request`, `platform::Response` | one http request and its answer |
| `platform::HashedResponse` | an answer from `send_many`, with the SHA-256 of its body |
| `platform::Body` | a body handed in, or the hash of one in the store, as the platform sends it |
| `DocumentBody`, `StoredBody` | the body of a new document with its kind, and one `store_body` put in the store |
| `Destination` | where a client create, `ArchiveOptions::parent`, `move_to` and `move_many` put an item: the root (the default), the trash or a folder's `FolderRef`, which converts into one |
| `platform::Store` | blobs by hash |
| `platform::StateStore`, `platform::SavedState`, `platform::MemoryState` | where a library saves itself, what it holds (a snapshot and the records after it), and one held in memory |
| `platform::native::NativeState`, `platform::native::StateDir` | the native platform's state store, in memory or in a directory |
| `ItemId`, `FileHash` | an item's id, and the hash of a file |
| `ItemRef`, `DocumentRef`, `FolderRef`, `TemplateRef` | an id with the hash of the item's index, and the kind of item it names; the other three name `ItemRef` of each kind |
| `TypedRef` | an `ItemRef` of each kind, as a listing gives it |
| `ListedItem`, `ListedItemWithContent` | one item of `Client::list_items`, with its `.metadata`, and of `list_items_with_content`, with its `.content` too |
| `Parent` | the root, the trash or a folder |
| `raw::RootIndex`, `raw::RootEntry` | the root index, which lists every item, and one item of it |
| `raw::ItemIndex`, `ItemFile` | the index of an item, and one file of it, with its item's id |
| `raw::BlobOf` | the trait of what `RawClient::blob` reads the bytes of: an item's reference, for its index, or an `&ItemFile` |
| `files::FileName` | which of an item's files, with a case that keeps a name of no known shape |
| `raw::IndexEntry` | a line of an index that names no item and no plain file |
| `raw::RootInfo` | the root's hash and generation |
| `raw::RawClient` | the protocol |
| `Client` | the commands; owns a `RawClient` |
| `files::Metadata`, `files::Content` | an item's `.metadata` and `.content`, each as read with the timed edits made since: getters give the file with its edits, setters record an edit |
| `files::DocumentContent`, `files::FolderContent`, `files::TemplateContent` | the `.content` of each kind, which `ClientFiles::content` holds in a `ClientContent` for a reference of that kind; a template's holds no definition |
| `files::Template` | a template's definition, its `.template`, which `ClientFiles::template` reads and `put_template` writes |
| `files::Overwritten` | the fields both a file's edits and a newer version changed, which an in-place `merge` returns |
| `files::PageData`, `files::PageMetadata`, `files::PageHighlights` | a document's `.pagedata` and a page's metadata and highlights, each as read with the timed edits made since, as `.metadata` is |
| `Batch`, `BatchFile`, `BatchFiles` | files to push or pull in one root write or read; what `add` takes, a `&mut` to any `ClientFile` or to the `PageCopies` of a copy; and the tuples `push_all` and `pull_all` take |
| `library::Library` | the offline library |
| `library::Document`, `library::Folder`, `library::Entry` | a document, a folder, and either of them, with the tree it was read from |
| `library::Handles` | the trait on `&Library` and `&Arc<Library>` that hands out the root, the trash, the stray items, items by id, every item, changes and conflicts |
| `library::Root`, `library::Trash`, `library::Stray` | the top level, the trash, and the items under neither, which have children and no name |
| `library::Place` | the trait on the root, the trash and a folder that lists their children and makes folders and documents in them |
| `library::Location`, `library::Top`, `library::Destination` | where an item sits (the root, the trash, a folder, or the id of a folder that is missing or not a folder); where its parents lead (the root, the trash, or stray); and where an item can be moved, the same three cases as the client's `Destination` with a library `Folder` in place of the folder's reference |
| `library::Entries`, `library::Changes` | every item at one version, and the items a version changed |
| `library::DocumentPage`, `files::PagePosition` | a page of a document, and an end of it a page goes at |
| `library::TagNames` | the tag names a library uses |
| `library::EntryFile` | a file of an item, read through that item |
| `files::ContentField` | a `.content` field and the value to give it |
| `files::Zoom`, `files::CustomZoom` | how a new document is scaled to the screen |
| `library::Conflict` | a kept document file whose local edits were not sent, to read and discard |
| `library::LostEdit`, `library::LostChange` | a queued edit a sync gave up, and what it was to change |
| `library::OpenPage` | a page open for writing, which reads as its `Page` |
| `library::SyncReport` | what a sync did |
| `library::FileConflict` | a document file a sync could not send, as its `SyncReport` lists it; `Handles::conflicts` hands out the kept file as a `Conflict` |
| `files::page::Page` | a page of version 3, 5 or 6, as `OpenPage` holds it |
| `ClientFile`, `ClientFiles`, `OnConflict` | a file read through the client, held with it and the item's reference, to `push`, `pull` and `merge`; the trait that reads each; fail or merge on a changed file |
| `ClientPage` | a `Page` as `ClientFiles::page` fetches it, edited as the client's install id, which it does not show |
| `files::page::InstallId` | the id a program edits pages as, one row of a page's author table |
| `files::page::LegacyPage` | the layers of strokes of a version 3 or 5 page as the file has them; `Page::layers` shows them read only, as a version 6 page's |
| `files::page::blocks::BlocksPage`, `files::page::blocks::Scene` | a version 6 page's blocks, and what they resolve to |
| `files::page::PageMut` | a `Page` being edited as an install id |
| `library::PageEdit` | the `PageMut` of an open page, which logs its edits on `flush` and when dropped |
| `files::page::Layer`, `files::page::LayerMut` | a layer of a `Page`, to read and to edit |
| `files::page::LayerId` | the id of a layer in every copy of a page, by the install that added it, which a merge that moves author numbers leaves alone |
| `files::page::InlineFormat` | a mark in typed text that starts or ends bold or italic |
| `files::page::Text`, `files::page::TextMut` | the typed text of a `Page`, to read and to edit |
| `files::page::TextWidth` | the typed text's width setting |
| `files::page::TextEntry`, `files::page::VacantText` | a `Page`'s typed text or the place for it, and that place |
| `files::page::DeviceModel` | a tablet model, which a new page and new typed text are made for |
| `files::page::EncodedStroke`, `files::page::PointBytes`, `files::page::blocks::Stroke` | a stroke with its points as bytes, those bytes as whole points, and a stroke with its points read |
| `files::page::blocks::CrdtId`, `files::page::Slot` | the id of a node or item in every copy of a page, and the handle a `Page` gives a stroke or highlight while it is held |
| `files::page::DrawnId` | the id of a stroke or highlight in every copy of a page, by the install that drew it, which a merge that moves author numbers leaves alone |
| `files::PageList` | a document's `cPages` |

## Walk-throughs

### List the items

1. `src/client/listing.rs` `Client::list_items` and `list_items_with_content` call `list`,
   which takes every item reference and reads a bounded number of items at once, starting
   the next as each ends.
2. `src/client.rs` `Client::root_index` reads the root each call (`Client::refresh`) and
   then its index, as `list_refs` does. `entries_at` holds the last index parsed by its
   hash, so an unchanged account costs the one small read. A push of held files reads the
   root at its start (`Client::with_fresh_retry`), since it checks each file against it
   before sending anything. Other edits start from the root the client last read or wrote
   (`Client::with_generation_retry`), and read it only when they hold none, lose a race,
   fail a check that a newer root could pass, or would write nothing.
   `refresh` keeps the newest root seen over an older answer. Only the account's own check of
   a root write tells a late answer from an account that went back, so it writes the older
   root back as it is (`confirm`), and takes it only if the account does.
3. `src/raw.rs` `RawClient::root` and `RawClient::root_index` read the root index, and
   `RootIndex::parse` (`src/raw/index.rs`) reads its text.
   `read` answers from the blob cache (`src/cache.rs`) when it can.
   `fetch` makes one read per hash (`src/flight.rs`), and `fetch_once` checks the SHA-256
   the platform gave with the bytes against the hash.
4. `src/raw.rs` `RawClient::send` adds a retryable request to the open batch
   (`src/coalesce.rs` `Coalescer::call`), which goes out through `Platform::send_many`.
   A request that is not retryable goes alone (`platform::send_one`).
5. `src/platform/native.rs` `impl Platform for NativePlatform` sends the batch with reqwest
   and hashes each body (`HashedResponse::of`).
6. `list_one` reads each item's index (`RawClient::item_index`) and its `.metadata`
   (`Client::metadata_in` in `src/client.rs`, which reads the file's bytes with
   `RawClient::blob`), which parses into `Metadata` (`src/files/metadata.rs`) and gives
   the item's kind. For `list_items_with_content`,
   `list_one_with_content` then reads its `.content` (`Client::content_in`, through
   `ContentOf::parse_for` in `src/kind.rs`) as the `DocumentContent`, `FolderContent` or
   `TemplateContent` of that kind (`src/files/content.rs`).

The offline library lists without a request.
`Handles::root` (`src/library/reading.rs`) takes the derived tree as an `Arc` of a `Tree`.
`Place::children` on a `Root` (`src/library/entry/place.rs`) hands out each item in it as
an `Entry` (`src/library/entry.rs`) that holds the same `Arc`, `Handles::stray` the items
under neither the root nor the trash, and `Handles::entries` lists them all.

### Read a file's bytes

1. `src/raw.rs` `RawClient::item_index` reads an item's index with `RawClient::blob`,
   given the item's reference, and parses it (`ItemIndex::parse`, `src/raw/index.rs`).
   `RawClient::root_index` reads the root index by its hash (`read`) and parses it
   (`RootIndex::parse`).
2. `RawClient::blob` takes a `BlobOf`: an `ItemRef`, for the index, or an `&ItemFile` of
   that index, for one of its files. `read` answers from the blob cache, or `fetch` makes
   one read per hash (`src/flight.rs`) and `fetch_once` checks the SHA-256 the platform
   gave with the bytes against the hash. A schema 3 index is stored under a hash of the
   hashes it lists, so on a mismatch `addressed_by` works that out from its text.

### Upload a pdf

1. `src/client/create.rs` `Client::create_document` mints the id and hashes the body with
   `RawClient::hash_body` (`src/raw.rs`), which calls `Platform::hash`.
2. `src/client/create.rs` `Client::stage_document` stages `.metadata`, `.content`
   (`document_content`) and `.pagedata` as blobs (`RawClient::stage_text`).
3. `src/raw.rs` `RawClient::send_body` uploads the pdf with `Platform::upload`.
   `Platform::hash` and `upload` fail with `BodyFailure::Unavailable` when the store does
   not hold a stored body, which the client reports as `CreateDocumentError::Unavailable` rather
   than as a failure of the platform.
4. `src/client/create.rs` `Client::commit_new_item_beside` uploads the small files and the
   item's index (`stage_files_index` in `src/raw.rs`, `RawClient::upload_many`).
5. `src/client.rs` `Client::with_generation_retry` starts from the root the client last
   read or wrote, checks that the root index still lists the parent folder, adds the item
   and writes the root (`Client::write_root`, `RawClient::put_root`).
   After a lost race, or a check failed against a held root, it reads the root again and
   adds the same entries.

### Create a document offline

1. `src/library/entry/place.rs` `Place::create_document`, on a `Root`, a `Trash` or a
   `Folder`, takes the same `DocumentBody` as the client, and is called on the place the
   client names with a `Destination`, and calls `Library::create_document_shown`
   (`src/library/bodies.rs`).
   For a body handed in it calls `Platform::keep`, which stores the body under its SHA-256
   and returns its hashes. `keep` fails with one error for the body and the store, so only
   then does it read the body alone with `Platform::hash`, to tell a body that cannot be
   read from a store that failed.
   `NativePlatform` copies a file into its `FileStore` a piece at a time
   (`FileStore::keep_file`, `src/platform/native/store.rs`).
   For the hash of a stored body it checks the store holds it (`Store::has`) and hashes it
   (`RawClient::hash_body`).
   All of this runs before it takes the edit lock, so other edits go on meanwhile. Under
   the lock it checks the store still holds the body, since a `prune_store` in between
   deletes a body nothing queued names yet, and keeps a body handed in again if not.
2. `create_held` queues the create with the body's hash and size (`Ledger::create_document`).
3. The next sync sends the body from the store by its hash (`Library::send_body`,
   `RawClient::hash_body` and `send_body`), then the document's files and the root.
   A body the store no longer holds, whether `Store::has` says so or the platform finds it
   gone (`BodyFailure::Unavailable`), gives the document up (`Ledger::abandon`) rather
   than failing the sync.
4. `Library::prune_store` keeps the body of a queued create.
   The body of a create that left the queue unsent is deleted by the next `prune_store`.

### Open a page, draw, close, save, sync

1. `src/library/entry/page.rs` `DocumentPage::open` calls `OpenPage::open`, which calls
   `open_copy` (`src/library/open/copies.rs`).
   It fails if the page is already open, here or as a `ClientPage` (`Client::claim_one`).
   It returns an `OpenPage` (`src/library/open.rs`) that owns a `Page`.
2. `src/library/open.rs` `OpenPage::edit` returns a `PageEdit`, which derefs to the
   page's `PageMut` (`src/files/page/edit.rs`).
   `PageMut::drawing_layer` returns a `LayerMut` (`src/files/page/layer.rs`), and its `add_stroke`
   calls `Page::draw`.
   The page was told to keep its ops when it was opened (`Page::keep_ops`), so the
   edit's `EditOp` stays in the page.
   Dropping the `PageEdit` takes the kept ops (`Page::take_ops`) and logs each under
   the state lock (`EditOp::to_bytes`, `src/files/page/op/saved.rs`) with `Ledger::open_copy` and
   `Ledger::copy_edit` (`src/library/ledger.rs`).
3. `src/files/page/editable.rs` `Page::draw`, which takes the layer's id and is private to the
   crate, finds the neighbors and mints an id
   (`PageModel::neighbors`, `PageModel::mint`).
   `PageModel::draw` (`src/files/page/model/edit.rs`) inserts the stroke into the layer's order
   (`src/files/page/model/order.rs`).
4. `src/library/open.rs` `OpenPage::close` calls `Library::close_copy`
   (`src/library/open/copies.rs`).
   If the library's page is still the one the copy was opened from, the copy is the result.
   Otherwise it reads the library's page (`shown_file`, `src/library/files.rs`) and merges
   the copy into it (`merged_copy`, over `merge_page_bytes` and `merge_bytes_into`, which
   calls `merge_into_blocks`, `ReadSide::yield_to` and `merge_read`).
   It stores the result (`Library::keep_new`, `Ledger::anchor`) and releases the document
   (`Ledger::close_copy`).
   A copy that does not merge is kept (`keep_copy`) and handed out by `Handles::conflicts`.
5. `src/library/saving.rs` `Library::save` writes the records added since the last save
   (`Journal`, `src/library/journal.rs`) through the platform's `StateStore::append`.
   Records it fails to write are kept and written first by the next save.
   `NativePlatform` appends them to the log file of its `StateDir`
   (`src/platform/native/state.rs`).
6. `src/library/pass.rs` `Library::sync` calls `gated_pass`, which closes any copy whose
   handle was dropped (`close_any_dropped`) and saves, so a page edit is sent only once it
   is saved, then calls `fetch_and_push`.
   `fetch` reads the account and `fold_in` takes it into the library.
   `Library::settle_files` (`src/library/files.rs`) merges each edited file with the
   account's copy.
   `mutations_for` (over `derive`, `src/library/diff.rs`) works out the library edits.
   `Client::commit_reporting` (`src/client/commit.rs`) uploads everything and swaps the
   root once.
   `land` records what was written as the new base, and `Ledger::settle_landed` drops the
   edits it sent, leaving the ones made meanwhile on what was sent.
   Each point a file may have been sent at is kept (`SentAt`, `src/library/document.rs`)
   until then, and `Library::merged_onto` merges the edits between two points on their own
   (`docs/crdt.md`, "Whether a write landed").
7. `gated_pass` saves again (`save_and_compact`), and once the records outgrow the last
   snapshot, `compact` replaces them with a new one through `StateStore::replace`.

### Edit a `.content` through the client, and merge after a lost race

1. `src/client/held.rs` `ClientFiles::content` reads the item's `.metadata` and `.content`, and
   `parse_for` (`src/kind.rs`) reads the `.content` of the item's kind with the
   `.metadata`'s date as when it was made, the hash of its bytes, and a `PageIdSeed` for its
   new page ids.
   `ClientFiles::metadata` reads a `.metadata` the same way.
2. A setter, such as `DocumentContent::add_tag` (`src/files/content.rs`), makes the edit
   and records it, timed by `now_millis` (`src/link.rs`), in the file's `Recorded` (`src/files/recorded.rs`),
   which keeps the file as read, the file with its edits, and one timed edit per field.
3. `ClientFile::push` calls `push_tracked` (`src/client/held/push.rs`), which inside
   `with_generation_retry` checks each file against the current index: a file conflicts
   when its item's hash changed and the index lists another hash for the file than the one
   it was read from. `stage_group` stages each item's files with their edits, page edits
   signed as the client's install (`sign_pages`, `src/files/edit.rs`), and the
   `.metadata` dated now (`stage_written_edit`), and one root write sends them all. Once
   written, each file takes what was written as read (`HeldFile::written`).
4. With `OnConflict::Merge`, or on `pull`, a conflicting file is copied (`draft`), the
   newer file read and merged onto the copy (`HeldFile::merge_newer`), and the write tried
   again; the copies replace the files only once it goes through. A caller of the plain
   file's put reads the newer file and calls `merge` itself.
   `Recorded::still_applying` keeps each edit of a field the newer file left as read, and
   of a field both changed, the edit made after the newer file's date.
   A `.content` then merges three-way (`merge_recorded` over `merge_content`,
   `src/files/merge.rs`): the file as read is the base, the kept edits one side and the
   newer file the other.
   Tags and pages carry stamps, so their edits are always kept and ordered by stamp.
   The result holds the newer file as read with the kept edits, ready to put.

### A change from another device

1. `ClientFiles::notifications` returns a `Notifications`, and `Notifications::next`
   (`src/notifications.rs`) yields an event when a device finishes a sync, or
   `Notification::MaybeMissed` when a socket opened, the first included, or a frame could
   not be read, either of which may hide a sync.
   The host then calls `Library::sync`.
2. `src/library/pass.rs` `Library::fetch` calls `Client::refresh` and reads the root
   index with `Client::entries_at`, which holds the last one parsed by its hash.
   `unread` keeps the items whose hash differs from the base, that the base holds
   unreadable, or that a write of ours rewrote.
   `read_item` reads each one's index, `.metadata` and pages.
   An item it cannot read keeps the base's copy and is listed in `SyncReport::skipped`.
   `Staged::withholding` (`src/library/ledger.rs`) leaves its queued edits out of the pass.
   `Ledger::merged` (`src/library/ledger.rs`) shows each batch as it arrives.
3. `src/library/pass.rs` `fold_in` calls `Ledger::fetched_holding` (`src/library/ledger.rs`),
   which makes the account's tree the new base.
   `judge` (`src/library/ledger/judge.rs`) compares each queued change with what the account
   did to that field.
   If the account left the field alone, the change stays queued.
   If the account changed it, the later stamp wins, and a queued change that loses is
   listed in `SyncReport::lost_edits`.
   `restorable` puts back an item another device purged and this one edited.
   `drop_not_inside` (called from `settle`) drops each purge a `purge_all` or a trash purge
   noted for an item that has since left the folder or the trash (`LostReason::MovedOut`),
   or whose walk up meets a folder another device purged (`LostReason::FolderPurged`).
   `reproject` rebuilds the derived tree.
4. `src/library/files.rs` `Library::settle_files` calls `settle_file` for each document file
   with local edits.
   `Library::ours` replays the logged edits on the local copy.
   `PageFile::merge` merges a page (`merge_page`, over `merge_read` in
   `src/files/page/merge.rs`).
   `ContentFile::merge` merges a `.content` (over `merge_content` in
   `src/files/merge.rs`).
   A file that does not merge is kept and reported (`ConflictReason`,
   `src/library/document.rs`).

   Some files of an item cannot stand without each other, and go as one unit (`Unit`,
   `src/library/units.rs`): a template made here and its `.template`, and a document's
   `.content` and the pages with ink that the account's `.content` does not list.
   Apart from units, `Settled::left_out` finds every page with ink that the `.content` the
   account is to hold does not list, and none of those is sent.
   `Ledger::stage` leaves out the files that go together if an edit to one is not saved, and
   the save that begins the next pass releases them.
   A unit with a file that is kept as a conflict is given up whole:
   `Settled::keep_lists_of_lost_pages` keeps the `.content` that lists the page, `hold_back`
   the pages no list then has, and `Ledger::abandon_templates` drops the create of the
   template.
   Every other edit of the item still goes.
5. `src/library/ledger/changes.rs` moves the library's version.
   A caller follows it with `Library::wait_for_change` and `Handles::changes_since`
   (`src/library/reading.rs`).
   A sync does not change an open page.

## Tests

| kind | where |
|---|---|
| unit tests | a `mod tests` at the bottom of a file, or beside it: `src/client/tests.rs`, `src/client/tests/`, `src/library/tests.rs`, `src/library/tests/`, `src/library/files/tests.rs`, `src/library/files/tests/`, `src/library/ledger/tests.rs`, `src/files/page/tests.rs`, `src/files/page/tests/`, `src/files/merge/tests.rs`, `src/files/merge/tests/`, `src/files/edit/tests.rs`, `src/notifications/tests.rs`, `src/platform/native/tests.rs`, `src/error/tests.rs`, `src/views/tests.rs`, `src/files/template/tests.rs`, `src/files/template/tests/` |
| in-memory cloud | `src/testing.rs` (`FakeCloud`, shipped with the `testing` feature, and `src/testing/tests.rs`, its answers); `src/fake.rs` adds what only this crate's tests use: the test platform `TestEnv`, switches that cut blobs short, stall reads, pace batches or drop root writes, and helpers that seed one item per root write |
| scripted notification sockets | `src/fake_socket.rs` |
| helpers more than one test module uses | `src/test_support.rs`, `src/test_support/accounts.rs` (a stroke, notebooks in the fake account, stores that fail or wait) |
| property tests | `src/files/merge/convergence.rs`, `src/library/convergence.rs`, `src/files/page/tests/convergence.rs`, `src/library/stress.rs`; `PROPTEST_CASES` sets the case count |
| real pages | `../testdata/rm/`, and `../testdata/private/` when present; `../testdata/views/` holds what `src/views/fixtures.rs` reads each of `../testdata/rm/` as; what a file under `../testdata/next/` holds goes before either |
| timings | `src/perf.rs`, ignored by default |
| integration tests | `tests/allocations.rs` (memory used by a large body), `tests/allocation_counts.rs` (blocks and bytes allocated by a listing, a sync, a snapshot and its load, opening, drawing on, closing and merging a page, and a run of page list edits), `tests/keep_allocations.rs` (memory used by a document made offline from a file), `tests/readme.rs` (compiles the README examples), `tests/support/account.rs` (the platform they and the benchmarks share, over `FakeCloud` with its checks off) |
| fuzzing | `../fuzz/fuzz_targets/`, run with `../fuzz/run.sh`; `src/fuzzing.rs` exposes private parsers and `src/fuzz_seeds.rs` writes the seed corpus |
| benchmarks | `benches/`, nightly only, checked against `../bench/baseline.json`; `benches/network.rs` runs the operations of `../bench/network.json`, which the other languages' network benchmarks share, and fails when one sends a number of requests other than the file's |

## Lints

The lint table is `[lints]` in `Cargo.toml`.
It turns on clippy's `pedantic`, `nursery` and `cargo` groups, the restriction lints the
code holds to, and rustc's and rustdoc's optional lints.
A lint left off has a comment above it in the table that gives the reason.
`../clippy.toml` lets tests unwrap, panic, index and print, and allows `x` and `y` as the
only one-letter names.

Code outside tests returns an error where it could panic.
`unwrap_used`, `expect_used`, `panic`, `indexing_slicing`, `string_slice` and
`arithmetic_side_effects` are on for it.

A lint that must stay off at one spot is silenced with
`#[expect(lint, reason = "...")]` on the smallest item that needs it.
`#[allow]` is itself a lint error, and so is an `#[expect]` with no reason.
An `#[expect]` whose lint no longer fires fails the build, so each one is removed with
the code it covered.

CI runs clippy for every feature alone and for `wasm32-unknown-unknown`, and rustdoc, all
with warnings denied (`../.github/workflows/rust-build.yml`).
`../fuzz/` is outside the workspace and has a shorter table of its own.

## Reading order

1. `src/lib.rs`, then `src/platform.rs` up to the `Platform` trait.
2. `src/entities.rs`, `src/raw/index.rs` and `src/raw.rs`, with `RawClient::send` and
   `src/coalesce.rs`.
3. `src/client.rs`, `src/client/edit.rs` and `src/client/create.rs`, with
   `with_generation_retry`.
4. Sections 1 to 5 of
   [crdt.md](https://github.com/hafacc/rmapi/blob/main/docs/crdt.md), then
   `src/library/ledger.rs`, `src/library/ledger/judge.rs` and `src/library/pass.rs`.
5. `src/library/document.rs` and `src/library/files.rs`, then `src/library/open.rs`.
6. `src/files/page.rs`, `src/files/page/v6.rs` and `src/files/page/scene.rs`, then
   `src/files/page/editable.rs`, `src/files/page/layer.rs`, `src/files/page/text.rs`,
   `src/files/page/model.rs` and `src/files/page/merge.rs`.
7. The tests for the code under review, starting from `src/library/tests.rs`,
   `src/testing.rs` and `src/fake.rs`.
