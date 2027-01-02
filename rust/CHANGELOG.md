# Changelog

All notable changes to `rmapi-rs` are documented here. The format is based on
[Keep a Changelog](https://keepachangelog.com/en/1.1.0/), and this crate adheres to
[Semantic Versioning](https://semver.org/spec/v2.0.0.html).

## [Unreleased]

## [0.2.0] - 2027-01-02

### Changed

- **Breaking:** `DeviceToken::register` with no `RegisterOptions::device_id` and a non-empty
  `ClientOptions::name` registers under an id derived from the machine and that name, so
  signing in again on the same machine with the same name gives the same device id and a
  library keeps the unsent edits it saved. The id is a hash, so the machine id is never sent,
  and two programs with different names get different ids. It leaves out the account, so every
  account signed in from one program on one machine registers under the same id, and so do two
  copies of the program under one name, which then take each other's syncs for their own; give
  a `device_id` or another name to tell them apart. It is a new random id, as before, with an
  empty name, the default, or on a platform with no machine id, such as one in a browser. To
  keep a new id for each sign-in under a name, make a random uuid and pass it as
  `device_id: Some(DeviceId::new(uuid))`.
- **Breaking:** `set_session`, on `Client` and `RawClient`, also refuses a session that names
  another account than the client's device token, an earlier session or the library loaded
  did, and fails with a `SetSessionError`, either `OtherDevice`, which holds the `OtherDevice`
  it failed with before, or `OtherAccount`. A session that names no account is taken.
- The state a library saves names its account as well as its device, and `Library::load` clears
  state saved for another account as it does state saved under another device, so one account's
  unsent edits never go to another. State an earlier version saved names no account and still
  loads, but an earlier version cannot load state this one saved.
- The `rmapi` command line names itself `rmapi-cli`, which also changes the id its page
  edits are signed with.
- A platform that does not set `max_batch`, `NativePlatform` among them, sends at most 32
  requests in one batch rather than 1024. A batch is answered only when all of it is, so a
  library sync shows its first items sooner. A library sync reads at most 80 items at once
  rather than 256, so a call made during a first sync gets its turn in about a third of the
  time. `NativePlatform` caps the requests in flight at its `concurrency` across all the
  batches it sends at once, not within each one alone, so a call left unpolled part way can
  keep another waiting, as `NativeOptions::concurrency` says.
- `Client::list_items` and `list_items_with_content` start the next item's reads as each item
  ends, rather than 256 items at a time, so one slow answer no longer holds up the rest.
  They and a library sync hold only the reads under way rather than one for every item, so
  listing 5,000 items takes about 6 MB at most rather than 18.
- `store_files`, on a library's `Document`, `Folder`, `Template` and `Entry`, fetches the files
  the store lacks together rather than one after another, with at most 4 PDF or EPUB bodies
  and 64 other files at once. It and `local_size_bytes` ask the store which files it holds in
  batches rather than one at a time.
- `local_size_bytes`, on a library's `Document`, `Folder`, `Template` and `Entry`, counts the
  files of the item as it was handed out, as `unstored_files` does, and not as a later sync
  left them.
- **Breaking:** a library sync's `FetchProgress` counts only the items it has to read: `total`
  is how many are new or changed, or could not be read before, and no longer how many the
  account has, and `loaded` no longer counts the ones held already. So a small change in a big
  account goes from 0 to 100% rather than starting near 99%, and a fetch with nothing to read
  reports no `SyncProgress::Fetching`. Take the size of the account from `Library::entries`.
- **Breaking:** a `platform::Store` must have `clear`, which deletes every blob and whatever
  the store made to hold them. `Library::sign_out` and `erase` call it, where they called
  `retain` with nothing to keep. A store that already deleted everything for an empty `keep`
  can do in `clear` what it did then. `NativePlatform`'s also deletes what a canceled or
  cut-off write left, however recent, so a sign-out never leaves the account's directory
  behind.
- **Breaking:** `platform::Store::retain` with an empty `keep` is no longer a sign-out, only
  `Library::prune_store` on an account with nothing in it. A store you wrote keeps itself and
  any blob still being written then, as it does for any other `keep`.
- **Breaking:** `Notification::Reconnected` is now `Notification::MaybeMissed`, and
  `Notifications::next` gives it after every socket it opens, the first included, where it
  gave none for the first. An app that read the account before its first `next` can drop that
  read and read at each notification alone, which also catches a sync made between the two.
- **Breaking:** `PointBytes` is a struct of private fields rather than an enum, and
  `HighlightRef` gives a highlight's parts rather than a `Highlight`, so that both can say where
  the tablet shows ink that moves with the typed text. Make points with `PointBytes::packed` or
  `float`, and read them with `points`, `encoding` and `write_to`, which appends their bytes to
  a buffer:

  ```rust
  // before
  let points = PointBytes::Packed(&points); // points: [[u8; 14]; N]
  let bytes = stroke.points.as_bytes().to_vec();
  let highlight = page.highlight(slot).unwrap().highlight().clone();
  let text = &page.highlight(slot).unwrap().highlight().text;

  // now
  let points = PointBytes::packed(points.as_flattened()).unwrap();
  let mut bytes = Vec::new();
  stroke.points.write_to(&mut bytes);
  let highlight = page.highlight(slot).unwrap().to_highlight();
  let text = page.highlight(slot).unwrap().text();
  ```
- **Breaking:** a notification frame that cannot be read no longer ends the stream with
  `Error::Validation`. It may be of a sync, so `Notifications::next` gives
  `Notification::MaybeMissed` for it and keeps the socket open. `ValidationErrorKind` loses
  `Notification`, `BinaryNotification`, `NoNotificationMessage` and `NoNotificationEvent`;
  drop any arm that matched them.

### Added

- Pages can be copied from one document into another, or within one, at either end or right
  after a page. Each copy gets a new id and takes its source's `.rm` file, tags and, where
  both documents have `cPages`, its settings there, among them its template; the source is
  left as it is, so a cut is a copy and then a delete. A copy that fails or is dropped changes
  nothing.
  - Through a client, `ClientContent::copy_pages` and `copy_pages_after` edit the target's
    `.content` and return the copies as `PageCopies`, which `Client::push_all` and `Batch::add`
    take whole beside the `.content`, so the list, the ink and the layer names
    (`<page>-metadata.json`) land in one root write: `api.push_all((&mut target, &mut copies),
    OnConflict::Merge)`. Its public fields hold the files one by one, to draw on a copy before
    the push. A `.content` pushed without the `.rm` file of a copy it lists is refused with
    `PushError::CopyNotPushed`, as that copy would show blank. A client copies version 3 and 5
    pages too.
  - In a library, `Document::copy_pages` and `DocumentPage::copy_pages_after` show the copies
    at once, and the next sync sends their `.rm` files with the `.content` that lists them in
    one root write. The pages may come from several documents, and from another library. A
    library copies only version 6 pages and refuses a version 3 or 5 page with
    `library::CopyPagesError::NotVersion6`. A copy the account does not get to list, as when
    another device deleted the page it follows from a `pages` list, is not sent and its `.rm`
    file is kept as a conflict.
  - A page that shows a page of its document's PDF or EPUB is refused with
    `CopyRefused::FileBacked`, as the tablet refuses to copy it too, and a target whose page
    list does not take the copies with `CopyRefused::Target`, before a page is fetched. Each
    error names the document as well as the page.
- `Platform::machine_id` gives the SHA-256 of an id that stays with the machine and its user,
  `None` by default. `NativePlatform` gives the hardware uuid on macOS,
  `/var/lib/dbus/machine-id` or else `/etc/machine-id` on Linux and `MachineGuid` on Windows,
  hashed with the user id on macOS and Linux and the user name on Windows, so two users of one
  machine get different ids.
- `store_files_with_progress`, on a library's `Document`, `Folder`, `Template` and `Entry`,
  reports each `DownloadProgress` in bytes over all the files the store did not hold.
- `Library::unstored_files` lists each file of every item whose bytes the platform's store
  does not hold, and `unstored_files` on one item its own, so an app can show how much there is
  to fetch for reading offline. They include the `.metadata` and `.content` a sync read but did
  not store, which the library shows without the store; leave those out to tell which items
  still miss pages or a body.
- **Breaking:** with `bindings`, a library buffer of `views::library` gives each document's
  page count and whether it needs page ids, as `ItemView::page_count` and `needs_page_ids`.
  Match an `ItemView` with `..`; one can no longer be built outside the crate.
- `Library::sync_until` syncs until every edit is sent, as `sync_until_sent` does, and starts
  no other pass once a future you give ends, as when the app signs out. A pass that is running
  then goes on to its end.

### Fixed

- Ink moved or pasted on a page with typed text is read where the tablet shows it. A tablet
  stores it in a group from the start of a line of the text, and every reading of a page gave
  the stored places, so it was drawn elsewhere: `StrokeRef`, `HighlightRef`, `PageHighlight`,
  `Page::content_bounds` and `geometry`, the `views` buffers and the `rmapi` command line's
  render. Editing the text above it moves it, and `Page::changes_since` gives its group again
  with `PageChange::NodeReset`. The files themselves are read and written as before.
- `At::After` an item of a group in the layer puts the new item in the group, where it failed
  with `LayerError::SlotNotFound`.
- `Page::content_bounds` counts typed text as the tablet breaks it into lines and at the heights
  it gives them, where it took it to need more and taller ones, and counts a text box whose
  place is not finite as one at 0.
- A new stroke, highlight, layer or character on a page with ink anchored to the first or last
  line of its typed text takes the id after the page's highest. It took one past 2^48, as the
  mark an anchor names such a line by was counted as an id.
- A program that calls `define_platform!` links when it holds this release and 0.1 together.
  Both versions' macros defined functions of the same names.
- A library never gives a new stroke the id of one it already sent, which lost one of the two.
  It could when the account's first answer after a restart, or after signing out and in again,
  was out of date, or when the account went back to an older copy of the page: the new stroke
  was then kept as a conflict instead of sent, or, if it was erased before the sync, the sent
  stroke disappeared from the account with no report. The saved state now holds the root's
  generation, and a loaded library refuses an older one. Each new library draws under a random
  author id that it saves with its first edit, where it used one derived from the device and
  the client's name. State an earlier version saved still loads, and is covered too: its first
  answer from the account is checked, unless it is the state saved.
- An edit made to a document, folder or template while a sync is writing is no longer lost, as
  when a tag added just before is removed or a font is set back. An edit that undoes one the
  sync carries looked like the account's copy being newer, so the library and the account both
  kept what was undone and nothing was left to send. One was also dropped when another device's
  change and an edit set back had made the library's copy the same as one it sent before. It
  holds too when the write lands and its answer is lost, or when the app is killed before the
  answer is saved, however often it is restarted before the next sync. Page drawings were never
  affected, and renames, moves and stars only when the next answer from the account was from
  before the write that landed.
- A client or library follows an account that really went back to an older state, as a server
  restored from a backup does, instead of showing the newer state and failing every write
  until it restarts. When an answer is older than one it has seen, `Client::refresh` writes
  that older root back unchanged, which the account refuses unless it is still there.
- A library sends files that need each other only together: a template made in it with its
  definition, and a page added and drawn on with the `.content` that lists it. One made or
  edited while a sync was reading the account could be sent alone, so no device could read the
  template, whose definition was never sent after it, and until the next sync no document
  listed the page. A library that still holds the definition of a template left so sends it on
  its next sync. A template whose definition the store lost before its first sync is not sent
  either, and is reported as a lost edit with `LostReason::NoBody`. If a page or its `.content`
  is kept as a conflict, both are.
- What is drawn in a library on a page that another device deletes before it is sent, or that
  a list another device wrote leaves out, is kept as a conflict with
  `ConflictReason::PageDeleted` and reported. It was sent to a page no device shows, and
  nothing said so.
- `Library::sync_until_sent` starts no pass once its timeout has passed, but for the first one.
  A timeout that ended the wait between two passes let one more run.
- A PDF or EPUB still downloading through a client when the library loaded into it signs out is
  dropped, and no longer stored after the sign-out emptied the store. A `FileStore` waits, before
  it empties itself, for any write still on its way to the disk after its caller was dropped.
- `Client::put_many_pages` refuses a page given twice with `PutPageError::PageTwice`, before it
  reads anything, instead of writing only the last of the two.
- `testing::Seeding::notebook` with no pages adds a notebook that reads, where its `.content`
  was refused for lacking `lastOpened`.
- `Library::prune_store` no longer gets in the way of another call that is writing a file. With
  `NativePlatform` it failed when that call finished while it ran, and on an account with
  nothing in it, it removed the directory the file was about to go in. Another store could
  delete the blob then, as it was told to keep nothing, just as by a sign-out.
- An item purged in a library stays purged when the library had put it back after another
  device purged it, the answer to that write was lost, and the account's next answer was from
  before it. The purge was dropped as already done, so the item came back.
- A lost edit, conflict, overwritten field or recovered item is no longer missing from every
  report when the sync that found it fails, is dropped or is cut off by the program quitting,
  when the answer to its write is lost, or, for an overwritten field, when another edit is
  made to the file before the next sync. Each is saved with the library until a sync that
  succeeds returns it, and can be reported twice if the program quits after that and before
  the next save.
- Two conflicts of one page that started from the same copy, as of its unsent edits and of an
  open page closed later, each give their own bytes from `Conflict::bytes`, and
  `Conflict::discard` discards only that one. Both gave the first one's, and discarding it
  discarded both. `FileConflict::hash` now names the edits kept, where it was the hash of the
  copy they started from, and `Conflict::bytes` of a discarded conflict fails with
  `ConflictError::Discarded`, where it failed with `CopyError::Unavailable`.

## [0.1.3] - 2026-11-29

### Fixed

- A library's first sync no longer downloads a page twice when two notebooks hold the same
  page and the store is slow to write it: the second notebook waits for the page to be
  stored instead of reading it from the account again.

## [0.1.2] - 2026-11-28

### Added

- The `testing` feature adds `testing::FakeCloud`, an in-memory reMarkable cloud for an
  app's tests. A platform hands each request to `FakeCloud::answer` and each notification
  socket to `FakeCloud::connect` in place of the network, with `testing::client_options`
  pointing a client at its hosts. It refuses what the account refuses, as answers: a token
  that proves nothing, a blob whose name, checksum or hash is wrong, a root write at another
  generation or naming a blob never sent. `FakeCloud::seeding` adds folders, pdfs, epubs,
  notebooks, templates and items of raw files in one root write, as another device's sync
  would; `items`, `file`, `metadata` and `is_whole` read back what a client left, and
  `metadata_edit` edits an item as the tablet would. It logs every request and counts each
  kind, and its switches steal root writes, drop requests or their answers, go offline,
  answer 503s, expire sessions, revoke the device, serve stale roots and cut reads short.
  A root write that asks to tell other devices sends a sync event to every open socket.
  With `CloudOptions::checks` off it keeps no log and checks nothing, for benchmarks.

## [0.1.1] - 2026-11-27

## [0.1.0] - 2026-11-27

- A host supplies http, hashing, a blob store, a store for a library's saved state, a
  websocket and a timer through one trait, `platform::Platform`. The crate has no runtime
  of its own.
- Every edit is timed by `rmapi::now_millis`, and every new id, page id seed and retry
  wait drawn from `rmapi::fill_random`. With the `default-platform` feature, on by default,
  they read the system's wall clock and randomness (`crypto.getRandomValues` on wasm).
  Without it, the program calls `rmapi::define_platform! { clock => ..., rand => ... }`
  once, with a `fn() -> u64` and a `fn(&mut [u8])` or closures that capture nothing, and
  a program that does not fails to link. Features merge across a build, so a call to
  `define_platform!` while any crate of the build turns `default-platform` on fails to
  compile, saying so, rather than go unused.
- Requests made at the same moment reach the platform as one batch of at most
  `Platform::max_batch` (default: 1024), and each is answered with a result of its own: a
  `platform::HashedResponse`, the response with the SHA-256 of its body, which the client
  checks a blob it reads against. A platform hashes with its own SHA-256, or with the
  crate's through `HashedResponse::of`.
- A pdf or epub, a `platform::Body`, is sent by the platform with `upload`, read into its
  `Store` with `download` and put there with `keep`. `upload` and `hash` fail with a
  `platform::BodyFailure`: `Platform` for the platform's own error, or `Unavailable` when
  the store does not hold the stored body named, so a missing body is never taken for a
  failed store.
- `download` reports the bytes that have arrived to a `platform::Received` as they do.
  `RawClient::download_with_progress`, `Client::store_body_with_progress`,
  `library::Document::store_body_with_progress` and `library::EntryFile::store_with_progress`
  give each `DownloadProgress`, the bytes received of the file's size, and dropping one stops
  its download where it is, storing nothing. A library reports a file the store holds once,
  at its whole size, as it does a file that is not a pdf or epub once it is stored.
- `platform::MemoryStore` is a `Store` held in memory.
- `platform::StateStore` holds a library's saved state, a snapshot and the records added
  after it, with `append`, `replace`, `load` and `clear`, each of which writes all or
  nothing. `load` returns a `platform::SavedState`. `platform::MemoryState` is a
  `StateStore` held in memory, which `holding` starts from a `SavedState` and `saved_now`
  reads back.
- The crate builds for `wasm32-unknown-unknown` with the default features off.
- The `client` feature turns on `page`, so every client edits pages and a document's page
  list and page tags.
- `ItemId`, `PageId`, `files::page::InstallId` and `FileHash` are `Copy`, made from their
  bytes with `from_bytes`, read from text with `parse` and written with `Display`, and
  their `Debug` shows that text. A `ParseIdError` names the form the text must have. With
  serde, an id is its text in json and its sixteen bytes in a binary format. `Parent` is
  the root, the trash or a folder.
- `ItemRef` is an item at one state, read with `id` and `hash`, and names its kind:
  `ItemRef<kind::Document>`, `ItemRef<kind::Folder>`, `ItemRef<kind::Template>`, or plain
  `ItemRef` for an item of any kind, with `DocumentRef`, `FolderRef` and `TemplateRef`
  as short names of the first three, which the crate's signatures use. `untyped` or `into`
  makes a plain one, and a `TypedRef` holds a reference of whichever kind the item is,
  with the same `id` and `hash`.
- `ConnectCode::parse` refuses a connect code of the wrong length with a
  `ConnectCodeError` as it is read, `DeviceToken::register` exchanges the code for a device
  token, and `SessionToken::fetch` a device token for a session token. Both ask the auth
  host of the `ClientOptions` they are given, so a client registers and renews its session
  at one host. Neither token shows in its `Debug` form, nor in that of a
  `platform::Request` or `Response`, which hide the `authorization` header and show a body
  as its length.
- `DeviceToken::parse` reads a saved device token and refuses text that is not a jwt
  naming a device and an account with a `TokenError`; `device_id` gives the device it
  names, and `account` the `AccountId` of its `auth0-userid` claim, whose `storage_name`,
  the hex SHA-256 of the id, names files and databases for it. A `DeviceToken` is saved
  and read with serde as a plain string.
- `Error`, the error any request can end in, is generic over the platform's error.
  `is_offline`, `is_unauthorized`, `is_transient` and `is_generation_conflict` classify it,
  and `status` gives the http status of a refusal. Every error of the crate that holds one
  has the same five, but a pull's, which writes nothing, has no `is_generation_conflict`.
- Each `Client` call returns an error that lists only what that call can run into, holds
  `Error` as its `Account` case, and classifies it as `Error` does: `ItemError` for an edit
  of one item, `MoveError` for `move_to`, `RestoreError` for `restore` and `restore_into`,
  `MoveManyError` for `move_many`, `CreateDocumentError` for `create_document`,
  `CreateError` for `create_folder` and `create_template`,
  `PageError`, `OpenPageError`, `AllPagesError` and `PutPageError` for pages, `BodyError`
  for a pdf or epub, `KindError` for `check_kind`, and `ExportError` and `ImportError` for
  archives. None holds another call's error.
- An error that wraps another returns it from `source()` and leaves it out of its own
  message. A variant that only says which kind of error it holds, such as `Account` or
  `OpenPageError::AlreadyOpen`, shows that error's message
  and sources as its own.
- Damaged input is returned as an error. `ValidationError` says what the account sent
  that the crate does not read, such as an item missing a file every item of its kind has,
  which `ValidationErrorKind::MissingFile` names.
- `raw::RawClient`, made with `RawClient::new` or `RawClient::from_session`, has one
  method for each protocol operation: the root pointer and its compare-and-swap, entry
  indexes of schema 3 and 4, blobs, and the ingestion endpoint. `device_id` names the
  device its session tokens name. `hash_body`, which makes no request, fails with the
  platform's `BodyFailure`, and `send_body` sends a body with the hashes `hash_body` gave
  for it. `send_body` and `ingest` fail with a `raw::SendBodyError`: `Account` for the
  request, or `Unavailable` when the store does not hold the stored body named.
- `RawClient::root_index` and `item_index` return the index parsed, as a `raw::RootIndex`
  and a `raw::ItemIndex`, and `RootIndex::parse` and `ItemIndex::parse` read one from
  bytes. A line the crate has no name for is kept and written back as it was read. Every
  other file is read as bytes with `RawClient::blob`, given an item's reference for its
  index or an `ItemFile` of that index, which names its item's `id`.
- A blob whose bytes do not match its hash is refused, and overlapping reads of one blob
  share a request.
- The cache of blobs read and sent is saved with `RawClient::dump_cache` and put back
  with `load_cache`, which says whether the dump could be read. A text in a dump that is
  not the blob of its hash is left out, so a damaged dump never stands in for the
  account's bytes. `Client::prune_cache` drops every cached blob the account no longer
  refers to, skipping an item whose index cannot be read.
- `files` has an item's `.metadata`, `.content`, `.pagedata`, `.template`, page metadata
  and highlights as values. `Metadata::parse`, each `.content` type's `parse` and
  `Template::parse` read a file from the account's bytes, and `to_bytes` writes it back.
  `Content::parse` takes the item's kind, since a template's `.content` reads like a
  folder's. Keys the crate does not model are kept when a file is
  rewritten, in every object of the file, such as a tag or a `cPages` write. A text value
  it has no name for, such as an orientation, a zoom mode or a template's screen, reads as
  that enum's `Other` case and is written back as it was read, and a `cPages` timestamp
  spelled with a leading zero or sign, such as `1:02`, is written back that way until its
  write changes. A key it models that is added to a file's other keys is left out when the
  file is written, as is a key that would make a `.content` read as another kind.
- `files::Number` writes a number back as the whole number or fraction the file had, and
  holds a NaN or an infinity as zero. It is made from any integer an `i64` or a `u64`
  holds and from either float, so `Tag::new(name, 1700000000000)` compiles, is shown in
  its file's form by `Display`, and reads back with `as_f64`, `as_i64` and `as_u64`.
- `files::FileName` says which of an item's files a name is, and keeps a name of any other
  shape whole.
- Serde is implemented for ids, hashes, the device token, `ItemRef` and the sync event, each
  in the form the account or the crate defines. The serde of a `Metadata`, a `.content` or a
  `Template` saves all of it, the file as read, when that was, and the timed edits made
  since, so it reads back as it was, but for the seed a `.content`'s new page ids are drawn
  from, which each load draws anew so two loads of one save never mint the same id; the
  account's form is read with `parse` and written with `to_bytes`. `FileName`, `FileRole`,
  `BodyKind`, `ItemFile`, `ConflictKind` and `raw::Generation` have no serde.
- `Client` lists, reads, creates, renames, moves, stars, trashes, restores and purges
  items. An edit takes an `ItemRef` and fails if the item changed since, returns its new
  reference, and is retried after a lost race.
- Page, body, page data and archive calls take only a document's reference, and template
  calls only a template's. `create_document` returns a document's reference and
  `create_folder` a folder's, and `Client::check_kind` reads an item's kind and returns its
  reference of that kind, or fails with `KindError::WrongKind`, which names the kind asked
  for and the kind the item is.
- The `ClientFiles` trait, on a `&Client` or an `&Arc<Client>`, reads an item's files, each
  as a `ClientFile` that holds the file, the item's reference and the client: the
  `&Client`, or the `Arc` to move to another task. `metadata` returns a `ClientMetadata`
  holding an item's `files::Metadata`, `content` a `ClientContent` holding the `.content`
  of the reference's kind, such as a `DocumentContent` for a document's or a `Content` for
  a plain `ItemRef`, `template` a `ClientTemplate` holding a template's `files::Template`,
  `page`, `all_pages`, `adopt` and `blank_page` a `ClientPage` holding a
  `files::page::Page`, `page_data` a `ClientPageData`, `page_metadata` and
  `all_page_metadata` a `ClientPageMetadata`, and `highlights` and `all_highlights` a
  `ClientHighlights`. A folder without a `.content` reads as one with no tags, and a
  document without a `.pagedata`, or a page without metadata or highlights, as an empty
  one.
- `list_items` reads each item's `.metadata` and returns a `Listing` whose `items` are each
  a `ListedItem` of the item's kind, a document, a folder or a template, holding the
  reference of that kind and the `.metadata`. `list_items_with_content` reads each
  `.content` too, and its items are each a `ListedItemWithContent` that also holds the
  `.content` of that kind. In both, `unreadable` lists the items whose files are missing
  or malformed, with why. A `Listing` is not iterated directly, so the unreadable items
  cannot be skipped unseen; `into_parts` gives both lists by value. `list_items`,
  `list_items_with_content`, `list_refs` and `root_index` read the root at each call, so
  they show the account as it is then.
- `move_many`, `trash_many` and `purge_many` edit several items in one root write. Their
  result lists the items done, the current reference of each item that changed since it
  was read, and the items no longer listed. An item asked for more than once is listed
  once, and one asked for both as it was and as it is now is done, not also listed as
  changed. They take any cloneable iterable of items or of references to them, such as an
  array, a `&Vec` or an iterator.
- `purge` purges only the item asked for; what was inside a purged folder stays in the
  account, naming the purged folder as its parent. `purge_all` purges a folder and
  everything below it, and `purge_trash` everything in the trash, each in one root write
  that reads what to purge from the account at the moment of the write, and each returns
  the ids of the items it purged. An item whose `.metadata` cannot be read is left,
  and with it anything below it. `purge_trash_items` purges exactly the ids given, each in
  the trash or in a folder there, and not what is inside them, in one root write; it fails
  with `PurgeItemsError::NotFound` or `NotInTrash`, purging nothing, for an id that is not.
- A `ClientFile` reads and edits as the file it holds. The fields of a file are read with
  getters, which give the file with its edits made, and each setter records an edit timed by
  `rmapi::now_millis` and returns the file. `push` writes the edits in one root write, holds
  the item's new reference, and returns it. A push goes through as long as that file is
  still the one the account lists for the item, whatever else of the item changed. Once
  written, the file holds what was written as read, with no edits, so it can be edited and
  pushed again. Nothing is written until the push, so a file dropped is never written, and a
  push of a file with no edits writes nothing and succeeds, whatever the account holds,
  leaving the file as it was, alone or in a `Batch`. A push of a `.metadata` dates it now,
  unless an edit set its date or it has a later one, and counts its version up from the
  account's. `into_inner` gives back the item's reference and the plain file, with the
  page's id between them for a page, its layer names or its highlights, which
  `put_metadata`, `put_content`, `put_template`, `put_page_data`, `put_page_metadata` and
  `put_highlights` write the same way from a `&mut`: each checks only that file against the
  account, and once written, the file holds what was written as read. `HeldFile` names the
  files a `ClientFile` holds, and its `Merged` what their `merge` returns.
- A push of a file that changed on the account since it was read takes an `OnConflict`:
  `Fail`, the default, fails with `HashChanged`, holding the item's current reference, and
  leaves the file as it was; `Merge` reads the newer file, merges the edits onto it as
  `merge` does, and pushes that, up to `ClientOptions::max_generation_retries` times. `pull`
  reads the account's file and merges the edits onto it, without a write, and `merge` merges
  a newer file in and takes it as the file read, so a push with `Fail` then checks the
  account's file against it, for a page as for any other file. A push fails with a
  `PushError`, and a pull with a `PullError`, which has only a pull's cases: `Account`,
  `NotFound` and `Merge`. Each `Merge` holds a `FileMergeError` for a merge that failed, and
  a failed push or pull leaves the file and its reference as they were. A put refused with
  `ItemError::HashChanged` leaves the file as it was; read the newer file through the
  error's `current`, and `merge(&newer)` puts the edits on it: an edit of a field the newer
  file left alone is kept, and of a field both changed, the edit wins if it was made after
  the newer file changed that field, by an edit of its own or the date it was read as of,
  and is dropped otherwise, whatever else the newer file changed later. A key written with
  `set_extra` and the setter of the field it names count as one field, and a key holding a
  `/` is one key. Tag and page edits carry stamps of their own and are always kept,
  whichever setter wrote `tags`, `pageTags` or `cPages`, and merge by those stamps. `merge`
  changes the file in place, as a setter does, on the plain file and on the `ClientFile`
  alike, and returns a `files::Overwritten` listing the fields both changed.
  `files::Content::merge` does the same for a `.content` of any kind, and `PageList::merge`
  merges another page list in, as a sync does. `files::Content::merge` fails with
  `AnyContentMergeError::Kinds` for two kinds of item, and the merge of one kind with a
  `ContentMergeError`, `Authors` or `Unreadable`; a merge that fails leaves the file as it
  was. A merge keeps the newer file's own edits.
- A template keeps its definition in its `.template`, which `ClientFiles::template` reads
  and pushes as a `.content` is. `Client::create_template` makes a template from a
  definition, named as the definition names itself, with a `.content` of `null`, and fails
  as `create_folder` does. The definition reads with the item's name, and every write keeps
  the two names the same: renaming a template names its definition too, putting a definition
  with a new name renames the item, and putting one whose name is as it was read takes the
  item's name, so a rename made elsewhere since the read stays. Its `.content` holds no
  definition: `content` reads it as a `TemplateContent` that keeps every key it has, and an
  empty or `null` one reads as one with none.
- `Client::rename` and `Client::star` are shortcuts for reading the `.metadata`, setting
  the name or the star, and pushing it.
- Writing a `.content`, a template, a page or a `.pagedata` through the client dates the
  item's `.metadata` now and counts its version up, as an edit on the tablet does, so the
  edit wins over an older one from another device.
- A `DocumentContent` sets a `ContentField` with `set_field`, adds and removes the
  document's tags with `add_tag` and `remove_tag` and a page's with `add_page_tag` and
  `remove_page_tag`, and adds, moves and deletes pages with `add_page`, `add_page_after`,
  `move_page`, `move_page_after` and `delete_page`, placing them as the library does. A page
  goes at an end of the document as a `files::PagePosition` says, or after another page, and
  `add_page` and `add_page_after` return the new page's id. A refused call leaves the file
  as it was and returns only what it can run into: `add_page` a `files::ContentEditError`
  when the page list cannot be edited, `add_page_tag` and `remove_page_tag` a
  `files::PageNotFound` naming a page the document does not list, and the other page calls a
  `files::DocumentEditError`, which is either. A `FolderContent` adds and removes the
  folder's tags with `add_tag` and `remove_tag`, and a `Template` sets each field of the
  definition. `Metadata` sets the name, the star, the reading place and the date. All set
  and remove any key with `set_extra` and `remove_extra`: a key the crate reads sets its
  field, and one whose value is not of the field's type, or a field the file must have
  removed, fails with a `ValidationError` and changes nothing. Every setter returns the
  file, so setters chain.
- A document's `.content` and a `.template` read a field left out or null as a new one has
  it (`DocumentContent::new`, `Template::new`), so removing such a key with `remove_extra`
  sets it back to that, and read a whole number written with a fraction, such as `1.0`,
  where the field is an integer. A `.content` without `fileType` reads as a notebook on
  its own, and, read through a client or a library, as the kind of the body the item
  lists. Keys the crate does not read still round-trip.
- Every key of a `.content` can be written. A `DocumentContent` sets each field the crate
  reads with a setter of its own: `set_file_type`, `set_book_info`, `set_extra_metadata`,
  `set_tags`, `set_page_tags`, `set_format_version`, `set_last_opened_page`,
  `set_raw_page_count`, `set_original_page_count`, `set_raw_pages`,
  `set_redirection_page_map`, `set_size_in_bytes`, `set_dummy_document`, `set_transform`,
  `set_keyboard_metadata` and `set_page_list` (the whole `cPages`). A `FolderContent` sets
  its tags with `set_tags`, and a `Template` its format version with `set_format_version`.
  Each setter that can leave the file at odds with itself, such as a count that does not
  count the ids or a map that points past them, warns so in its docs and names the call that
  keeps the file whole. Each key is its own edit, so a merge onto a newer version keeps an
  edit of one key beside another's.
- A `DocumentContent` reads each field a `ContentField` sets as the type that sets it:
  `cover` a `CoverPage`, `line_height` a number or `None` for the device's own,
  `text_scale` a float, `margins`, `zoom` a `Zoom` with any custom view, and
  `background_filter`. `redirection_page_map` gives `None` for a page that shows none of
  the file. A value the type cannot hold reads as `None`; `to_bytes` keeps it as written.
- A document the tablet never opened, such as a PDF or EPUB uploaded through rmapi, can be
  given page ids as the reMarkable Mac app gives them: `DocumentContent::set_pages` and
  `Document::set_pages` set the `pages` list, `redirectionPageMap` to `0..n`, and
  `pageCount` and `originalPageCount` to `n`. `ClientContent::set_page_count` and
  `Document::set_page_count` set an EPUB's ids to a count, keeping the ids it lists in
  order, adding new ones after and dropping those past the count; a document with a PDF,
  which fixes its count, is refused. `files::ContentEditError` names each refusal:
  `HasPageList` for a document with `cPages`, `DuplicatePage` for an id given twice,
  `NotEpub` and `HasPdf`, and `ClientContent::set_page_count` fails with a `PageCountError`.
- Adding, moving and deleting pages works on every PDF, EPUB and notebook that lists page
  ids: on `cPages`, or on the `pages` list of a document without it, where a page added
  maps to -1 in `redirectionPageMap`, a page moved or deleted takes its entry with it, and
  `pageCount` keeps counting the pages. A document that lists no ids still refuses with
  `NoPageList` until it is given some.
- When both sides of a merge changed the `pages` list of a document without `cPages`, the
  list, `redirectionPageMap`, `pageCount` and `originalPageCount` come together from the
  side changed later. When that side is ours, its page edits and counts are made again on
  the other side's list, so the ids another device wrote stay, in a sync and in
  `DocumentContent::merge`. When the other side has since gained `cPages`, which the tablet
  reads instead, the pages ours added, moved or deleted on the `pages` list are added, moved
  or deleted again in `cPages`, so they show on the tablet.
- `Metadata::new_item` makes the `.metadata` of a new item, dated now.
- `DocumentContent::new` and `parse` take a `files::PageIdSeed` its new page ids are drawn
  from, which `PageIdSeed::random` makes from `fill_random` and which neither copies nor
  clones, and an empty document it makes has an empty page list, so pages can be added to
  it. A copy of a `DocumentContent` draws ids of its own. A page edit needs no install until
  the put, which signs the pages it added as the client's install.
- A tag is named by its text. Adding one the item has, or removing one it lacks, changes
  nothing. A tag added is stamped with the time it was added, and adding to a list of bare
  tag names writes stamped tags, the bare ones stamped zero, as a `.content` merge writes
  them.
- `all_page_metadata`, `all_highlights` and `all_pages` return a file for each page that
  has one, in page order, each saying its page with `id`. `put_many_page_metadata` and
  `put_many_highlights` take any iterable of `(PageId, &mut file)` pairs, and refuse a page
  given twice with `PutPageError::PageTwice` before anything is read, and
  `put_many_pages` any iterable of `(PageId, page)` pairs or of references to them, with
  the page owned or borrowed.
- `Client::batch` starts a `Batch` of files of any items, and `add` and `extend` take a
  `&mut` to any `ClientFile`, one at a time or from an iterator such as
  `pages.iter_mut()`. `Batch::push` writes them in one root write, all or none, so a new
  page goes up with the `.content` that lists it. It reads the root at its start, so a
  write from another device since the client's last is seen before anything is sent, and
  reads the files of many items at once. With `OnConflict::Fail` a file that changed on
  the account fails the whole push and nothing is sent; with `OnConflict::Merge`
  each such file is merged and the whole write tried again. `Batch::pull` pulls every file
  from one read of the root. Either, when it fails, leaves every file and reference as it
  was. `add` refuses a second copy of a file with `AddError::FileTwice`, and a file read
  through another client with `AddError::OtherClient`, leaving the batch as it was; a
  refused `extend` leaves it as it was before the call. A push that gives a template one
  new name in its `.metadata` and another in its definition fails with
  `PushError::TwoNames` and sends nothing. `Client::push_all` and `pull_all` do
  the same for a tuple of 1 to 12 files,
  `api.push_all((&mut content, &mut page), OnConflict::Merge)`, failing with
  `PushAllError::Refused` for a refused file, before anything is read, or
  `PushAllError::Push` for a failed push, and `pull_all` with `PullAllError::Refused` or
  `PullAllError::Pull`. Each reads `is_offline`, `is_transient`, `is_unauthorized` and
  `status` through as on the push's or pull's error, and a push's error
  `is_generation_conflict` too.
- A page records no edits, and a push of one that conflicts merges it as `Page::merge`
  does. A `.pagedata`, a page's metadata and its highlights record timed edits as a
  `.metadata` does, and merge by the same rules: `PageData::set_template` sets one page's
  template name, `PageMetadata::set_layer` one layer, and `PageHighlights::add_highlight`
  and `remove_highlight` add and remove a highlight, an edit that is always kept;
  `set_templates`, `set_layers` and `set_highlights` replace the whole list. `to_bytes`
  gives each file as it would be written.
- `PageData::new` makes a `.pagedata` from template names, and refuses a name holding a
  newline with `NewlineInName`, as `set_templates` does. `set_template` sets a page's name
  or adds the page after the last, and fails with `SetTemplateError`: `NewlineInName`, or
  `PastEnd` for an index further on. A merge onto a newer copy with fewer pages drops a
  page's name set past its end and returns that page as overwritten. `PageData::new`,
  `PageMetadata::new` and `PageHighlights::default` make files whose contents are edits of a
  document or page that has none, so a put writes them onto one that lacks the file, and
  fails with `HashChanged` only when the account has it. `PageData::read` reads a
  `.pagedata`'s bytes, such as those of a library document's file, and refuses bytes that
  are not text with a `std::str::Utf8Error`. `PageMetadata::parse` and
  `PageHighlights::parse` read the other two.
- `create_document` uploads a pdf or epub with `DocumentOptions`, from a `DocumentBody`:
  one handed in with its `BodyKind`, or a `StoredBody` that `store_body` put in the
  platform's store, which keeps the kind it was found as, so a body cannot be sent as the
  other kind. `create_folder`, `create_document`, `move_to` and `move_many` take a
  `Destination`: `Root`, the default, `Trash`, or `Folder`
  with a folder's `FolderRef`, so a new item can be made straight into the trash and never
  under a document. A `FolderRef` converts into one, so `move_to(item, folder)` and
  `create_folder("name", folder)` need no wrapping. A body the platform cannot read, such
  as a missing file, fails with `CreateDocumentError::Body`, which is neither offline nor
  transient, and a stored body the store does not hold with
  `CreateDocumentError::Unavailable`, which names its hash. `create_folder`'s and
  `create_template`'s `CreateError` holds neither.
- `Client::body` returns a document's pdf or epub as its `BodyKind` and its bytes, and
  `store_body` puts it in the platform's store. Given `None`, both read the body of the
  document's own type, and the other if it has none. Both fail with `BodyError::NoBody`
  for a document without the body asked for, which holds the `Option<BodyKind>` it was
  asked with. It and
  `library::BodyError::NoBody` show the same message.
- A `ClientPage` says which page it is with `id`, and its `edit` gives the calls that draw
  and type on it as the client. `put_page` replaces a page's file from any `Page`, and
  fails with `PutPageError::HashChanged` when the document changed since it was read: a
  `Page` keeps no record of the bytes it was read from, so any write to the document
  refuses it, while a pushed `ClientPage` checks only its own file.
  `Client::account_page` fetches the account's copy as a plain `Page`, and `merge` merges
  it in place, where the authors of the fetched page keep their places in its author
  table.
- A client holds one `ClientPage` of a page at a time. Asking for another while it lives,
  through `page`, `all_pages`, `adopt` or `blank_page`, fails with `AlreadyOpen`, which
  `OpenPageError::AlreadyOpen` and `AllPagesError::AlreadyOpen` hold for `page` and
  `all_pages`, and `AdoptError` holds for `adopt` with the page it was given, and opening a
  page the library or its client holds fails with `library::OpenPageError::AlreadyOpen`,
  which holds the same `AlreadyOpen`. Dropping the holder, or
  taking the page out with `into_inner`, lets the page go.
- A client edits pages as an install id derived from its device id and
  `ClientOptions::name`, which it does not save. Its library edits pages as another id
  derived from the same two, so pages edited through the library and through the client
  directly keep both sides' edits. Once either edits a page, `Page::authors` lists its id.
  `adopt` takes a `Page` to edit as the client as a page of a document, and `blank_page`
  makes a new one.
- `ClientOptions`, `RegisterOptions`, `DocumentOptions`, `ArchiveOptions`,
  `library::LibraryOptions` and `library::SyncOptions` are structs of public fields, each
  documented with its default. Set the fields to change and take the rest from `Default`:
  `DocumentOptions { starred: true, ..DocumentOptions::default() }`.
- A client edit refused because the item changed since it was read, `HashChanged` of
  `ItemError`, `MoveError`, `RestoreError` or `PutPageError`, holds the item's current
  reference of the same kind as the one given, ready to retry with.
- A client edit starts from the root the client last read or wrote, saving a request, and
  reads the root again when the write or a check against that root fails, or when it would
  write nothing, so it still finds an item or a folder another client of the account just
  wrote, and checks what is above an item, such as whether it is in the trash, as the
  account has it then.
- `Client::restore` moves an item out of the trash to the root, and `restore_into` into a
  folder's `ItemRef<kind::Folder>`, as a library item's `restore` and `restore_into` do.
  Both refuse an item that is not in the trash, nor in a folder that is, with
  `RestoreError::NotInTrash`, and `restore_into` refuses a folder that no longer exists
  with `RestoreError::ParentNotFound`, the item or a folder inside it with
  `ParentInsideItem`, and a folder in the trash with `ParentInTrash`.
- A client move into a folder that no longer exists is refused with `ParentNotFound`, and
  one into the item or a folder inside it with `ParentInsideItem`, of `MoveError` or
  `MoveManyError`. A create into a folder that no longer exists is refused with
  `ParentNotFound` of `CreateError` or `CreateDocumentError`. An archive that names a folder the account lacks, or a
  parent that is not a folder, is refused with `ImportError::ParentNotFound` or
  `ImportError::ParentNotAFolder`.
- `ClientFiles::notifications` waits for the event the account sends after every sync, and
  borrows the client on a `&Client` and holds a clone of the `Arc` on an `&Arc<Client>`.
  `Notifications::next` gives a `Notification`: `Synced` with the event, or `Reconnected`
  when a socket opened after an earlier one ended, since a sync in between may have been
  missed and the account should be read again. It reconnects on its own for as long as
  the account may still answer, waiting longer after each failure in a row, up to 30
  seconds: after no answer, a 5xx or a 429, or an auth host that gives no session or is
  too busy to. A refused session is renewed as a request's is, and ends the stream when
  the device token is refused, as does any other refusal of the socket. A
  `SyncEvent` is written back with serde as the account sent it, as is the `DeviceId` in it,
  its kind is a `SyncEventKind`, and `SyncEvent::is_from` says whether a device sent it, and
  an `ItemRef` is `{"id": ..., "hash": ...}`.
- `Client::new` and `RawClient::new` make a client of a device token without going online,
  so `Library::load` opens a saved library offline. The first request that needs a session
  fetches one, and fails with that fetch's error, unauthorized for a revoked device token;
  requests made together share one fetch, and when it is refused each fails with the same
  error without being sent. An answer that is not a session token of the client's device
  fails as `ValidationErrorKind::SessionToken` or `ValidationErrorKind::SessionDevice`. When
  the account refuses a request's session the client fetches a new one and sends the request
  again, up to `ClientOptions::max_session_renewals` times a request (default: 1, and 0
  turns it off). Requests refused with the same session share one renewal, and the
  notification stream renews the same way. A client made with `from_session` has no device
  token, and a refused request fails with an error whose `is_unauthorized` is true. A
  renewal the auth host is too busy to answer fails only the request that asked for it; the
  requests waiting on it try again rather than fail as unauthorized. Requests for one blob
  that wait on a renewal that fails all fail with it.
- `Client::set_session` and `RawClient::set_session` replace the session, such as one
  `SessionToken::fetch` fetched with the device token. A client keeps the device its device
  token or first session named: `set_session` refuses a token of another device with an
  `OtherDevice` error and keeps the session it had.
- `files::page::Page` reads and writes a `.rm` page of version 3, 5 or 6 byte for byte,
  with no client. An edited or merged version 6 page is written as a tablet writes it: its
  blocks in the order their ids were made, whichever install made them, and its typed text
  in reading order, split as a tablet splits it, so text typed here as on a tablet gives the
  same file.
- A `Page` and a `platform::SavedState` show a short summary in their `Debug` form, not
  their bytes, and a `Page`'s leaves out the id it is edited as.
- A version 6 page is edited through `Page::edit_as`, which takes a
  `files::page::InstallId` and returns a `files::page::PageMut`. `Page::authors` lists the
  install ids in the page's author table, and an `InstallId` converts to and from its
  sixteen bytes and its text. `InstallId::mint` makes a new one from `fill_random`,
  as `ItemId::mint` and `PageId::mint` do. A `PageMut` hands out a layer by id
  with `layer` and the typed text with `text`, to edit, and `Page::layer` reads a layer by
  id. Strokes and highlights are added and erased, layers added, renamed, hidden and
  selected, and text inserted, erased, formatted and given paragraph styles.
  `LayerMut::add_strokes` and `erase` act on all they are given or on none.
  `Page::authors` and `Points::xy` know their length and walk backward too.
- A place in typed text is a `files::page::TextOffset`, which only a `Text` gives, with
  `offset_of_byte`, `offset_of_char` and `end`, or `TextOffset::START`, so a byte or `char`
  count cannot be passed where the text counts UTF-16 units. `Text::formats`,
  `TextSnapshot`, `PageChange::TextSplice` and `TextError` give their offsets the same
  way, each into the page's text, and `Text` has `end` and `is_empty` but no `len`.
- `TextMut::set_paragraph_style` styles the paragraph that holds a `TextOffset`, and
  `Text::paragraph_styles` gives each paragraph's start with its style.
- `drawing_layer` gives the layer to draw on and makes the tablet's first layer on a page
  with none. `PageMut::text` gives the typed text or the place for it, and `or_create`
  adds the text in the box a tablet gives it.
- `TextMut::insert_formatted` inserts text in a `files::page::TextFormat`, bold or italic,
  and writes the same items a tablet writes for a word typed in that format.
  `TextMut::insert_format` inserts one format code.
- Each kind of page edit fails with its own error: `files::page::EditError` when an
  edit cannot start (a read-only page, a full author table, or a page with no room for
  another author), `LayerError` for a
  layer edit, and `TextError` for a typed text edit. Each lists only what that edit can
  run into.
- `Page::merge` merges another copy of a page, edited apart, into this one in place, or
  returns a `MergeError` saying why it cannot and leaves the page as it was.
  `AuthorError::Moved` names the author both copies place apart as a `files::AuthorUuid`,
  which compares with an `InstallId` without parsing text. Typed text that another writer
  lists as two items going on from each other merges as the one run they make, and copies
  that disagree on where a run of typed text ends are refused whichever order they are
  merged in. An empty run of typed text is kept as written, so a page holding one merges.
- `Page::blank` is a new page as a tablet of a `files::page::DeviceModel` writes it.
- `Page::content_bounds` gives the smallest rectangle holding a page's strokes, eraser
  strokes left out, each grown by half its greatest width, its highlights and its typed
  text, whose height is estimated from its characters and may be taller than the tablet
  draws it. A stroke's point or width that is not finite, NaN or infinite, is left out,
  and the rest of the stroke still counts, as in `StrokeRef::bounds`; a highlight or text
  that reaches such a coordinate is left out. Its `max_y` is the height to give
  `PageSize::scrolled` for a page scrolled past its screen.
- `Page::changes_since` gives what a page shows differently since a version, as a
  `files::page::PageChanges`: a `PageDelta` that walks the changes the page keeps without
  copying them, or a reset with the whole page. A version of another page, or of a clone,
  gets a reset. A `PageVersion`, like a
  `LibraryVersion`, is compared for equality only, since versions of two pages have no
  order.
- A version 3 or 5 page is read only. `Page::layers` shows its layers and strokes as it
  does a version 6 page's, with ids from their place in the file, and `Page::legacy` gives
  them as the file has them.
- `files::page::blocks` has a version 6 page as the file stores it, and
  `BlocksPage::resolve` gives its layers, strokes, highlights and text in order. The raw
  ids of a page's items are read there only, and a `Page` names its strokes and highlights
  by `Slot`.
- `StrokeRef::id` and `HighlightRef::id` give a `files::page::DrawnId`, which names the same
  stroke or highlight, with the same points, in every copy of a page: after a fresh read, a
  merge, a sync or a reopen, where a `Slot` is new each time. A stroke drawn here has its id
  at once, the one it keeps once it is sent.
- A `DrawnId` and a `LayerId` are made from the install that made the item, so they hold
  when a merge moves that install to another author number: a `LayerId` kept across the
  merge still finds and edits its own layer, never another install's. On a page whose
  author table does not list that install, it finds nothing.
- `files::page::blocks::Stroke`, `files::page::Highlight` and `files::page::EncodedStroke`
  are made with `new`, and their other fields are set directly. The version 6 blocks
  `Anchor`, `MigrationInfo`, `RootText`, `SceneInfo`, `SceneTree`, `TreeNode` and
  `WireHighlight` are made with `new` too, and so are a version 3 or 5 page's
  `LegacyPage`, `LegacyLayer` and `LegacyStroke`, which `LegacyPage::to_bytes` writes.
- The crate's errors, its results and progress reports, its listings and index rows, a
  version 6 page's block bodies, `TypedRef`, `ListedItem`, `files::page::Shown`,
  `files::page::blocks::Points` and `files::page::TextWidth`, among others, are
  `#[non_exhaustive]`, so a later version can add a case or a field: a match on one needs
  a `_` arm, and a struct of them is made with its `new` where it has one.
- `platform::Blob` gives its `hash` and `bytes` through methods, so the two always agree.
- A `files::page::blocks::CrdtId` and a `files::CrdtStamp` compare in write order, counter
  first and then author, as a merge picks the later of two writes.
- A `files::page::Highlight` holds its text as a plain `String`, and a page writes the
  byte that flags it as ascii the way a tablet does. The file's form, with that byte as
  read, is `files::page::blocks::WireHighlight`.
- A `Pen`, `Color`, `InlineFormat`, `ParagraphStyle` or `TextWidth` of a code the crate does
  not know is `Other` with a `files::page::UnknownCode`, which only a value made from a code
  (`from_code` or `From`) has, so a known code is always its named variant and two values of
  one code are equal. A page's unknown text width setting reads back and writes its own
  code, and lays the text out as `TextWidth::Wide` does.
- `Pen::tool` gives the `files::page::Tool` a pen code names, the same for a tool's
  earlier and later codes, or `None` for a code it has no name for. `Tool::is_eraser` and
  `Tool::is_highlighter` say which tools are drawn differently, and `Color::display_rgb`
  gives the color to draw a code in on a white page.
- `StrokeRef::points` and `PointBytes::points` read a stroke's points as
  `files::page::StrokePoint`s in the same units whichever way the file encodes them, the
  strokes of a version 3 or 5 page too, and `Page::format_version` says which version a
  page is.
- `Page::screen` gives the screen a page was drawn on, the reMarkable 2's for a page that
  records none, and `Page::size` the `template::PageSize` of a page as its document stands,
  scrolled down to what is on a version 6 page. `Page::frame` gives the `Transform` that
  places a page's points, widths and highlight rectangles, and the rectangles of a
  `.highlights` file, on a notebook page or over a page of a PDF, for either orientation
  and every version. `Transform::highlight_rect` takes the same `Rectangle` a
  `PageHighlight`'s `rectangles` are, and `From<&HighlightRect>` makes one from a fragment's.
  `Page::geometry` gives these as a `PageGeometry`, and `PageGeometry::blank(model)` gives
  them for a page with no `.rm` file, such as one with only highlights.
- A `HighlightFragment`'s color is a `files::Color`, the same type a page's strokes use,
  and its `start` and `length` are `u32`. `files::Color` and `files::UnknownCode` are also
  at `files::page`. A fragment that leaves out a key, or writes it as null, reads as empty
  text, yellow, zero or no rectangles instead of failing the page's whole `.highlights`
  file, and a whole number written with a fraction, such as `4.0`, reads as that number.
- A page past `files::page::MAX_BLOCKS` blocks, `files::page::MAX_TEXT_CHARS` characters
  of typed text or `files::page::MAX_NESTING` nested nodes is refused.
- `library::Library` holds the whole account locally. An edit shows at once, works
  offline, and waits in a queue until a sync sends it.
- The `library::Handles` trait, on a `&Library` or an `&Arc<Library>`, hands out the
  items: `root`, `trash` and `stray` hand out the `Root`, `Trash` and `Stray`, whose
  `children` are each `Folder`, `Document` and `Template` there, `document`, `folder`,
  `template` and `entry` find one by an id kept from earlier, and `entries`,
  `changes_since` and `conflicts` are as below. On an `&Arc<Library>` the items hold the
  `Arc`, so they outlive the borrow. An item is
  renamed, moved, starred, trashed, restored and purged through its own methods, and each
  of these edits but a purge, like a tag or field edit, returns the item as it is after the
  edit. These edits fail only with
  `NotHeld` for an item purged after it was handed out, with a `library::MoveError` for a
  move, or with a `library::RestoreError` for a restore, named as the client's errors of
  the same calls, whose cases of the same name have the same fields. A move or restore into
  a folder of another library is refused with `ParentInOtherLibrary`. One into a folder
  purged since it was handed out is queued and sent as asked.
- A library item's `move_to` takes a `library::Destination`, the same three cases as the
  client's: `Root`, `Trash` or `Folder` with a library `Folder`. A `Folder`, `Root` or
  `Trash` converts into one, so `move_to(&folder)` and `move_to(library.trash())` work as
  written. Only a `Folder` can be a destination folder, so a move never names a
  document as the new parent.
- A library item's `restore_into` takes a `&Folder` and refuses it with
  `RestoreError::ParentInTrash` only when the folder is in the trash, so a stray folder
  takes the item.
- An item whose folder is missing, because it was purged, is gone from the account or is
  not a folder, and an item of a parent cycle, is under neither the root nor the trash:
  its `top()` is `Top::Stray`, and `Handles::stray` lists it. An app should show it with a
  warning. Nothing is written to fix its parent. What is inside
  it stays inside it, and `prune_store` keeps its files. A move, restore or purge of the
  library or of the client takes an item stored under a document as such a stray item, not
  as inside the document or the folders above it.
- A library item's `purge` purges only that item, and what was inside a purged folder
  becomes stray. `Folder::purge_all` and `Entry::purge_all` purge a folder and everything
  inside it, which `descendants` lists first, `Trash::purge` everything in the trash,
  which `Trash::all` lists, and `Trash::purge_items` exactly the ids given, all at once or,
  with `PurgeError::NotHeld` or `NotInTrash` for an id not in the trash, none, each noted
  when called from where
  the library has each item, and returned as ids; a sync purges only those still inside it
  then, so an item another device moves out, or under a document, or that sits in a folder
  another device moves out, is kept, its purge reported as a lost edit with
  `LostReason::MovedOut`, and one it moves in is not purged. When another device purges a
  folder between an item and the one purged, the item is no longer inside: it is kept, shown
  stray, and its purge reported with `LostReason::FolderPurged`.
- A library checks a move or a new folder and queues it in one step, so two moves made at
  once on different threads cannot put two folders inside each other.
- A document purged here hands out no pages: `pages`, `page` and a page's moves fail with
  `ContentError::NotHeld`, as `content` does.
- An item's `parent` is a `Location`: `Root`, `Trash`, `Folder` with the library's
  `Folder`, or `Missing` with the id of a parent the library has no folder of. Its
  `children` lists the items in that place. An item's `top` is a `Top`, `Root`, `Trash` or
  `Stray`, the place its parents lead up to. An item cannot be moved into itself.
- The `library::Place` trait, on `Root`, `Trash` and `Folder`, lists `children` and makes
  items offline with `create_folder` and `create_document`, which return the new `Folder`
  or `Document`, so an item can be made straight into the trash.
  `create_folder` cannot fail. `create_document` fails only with a `library::CreateError`:
  `Body` when the platform cannot read the body, with the same message as the client's
  `CreateDocumentError::Body`, `Unavailable` when the store does not hold the body named, or
  `Store` when the store fails. A document's body waits in the platform's store until a
  sync sends it. Other edits go on while a large body is being stored.
- A library holds the account's templates as `library::Template` items, listed, moved,
  renamed, starred, trashed, restored and purged like documents and folders, and
  `Entry::Template` among the entries; the root, the trash and the stray list them as they
  list documents. `Template::definition` reads its `.template` as a `files::Template` with
  the edits not yet sent, from the store, where a sync puts each template's definition when
  it changed, so it reads offline. `put_definition` queues the edits made with the
  definition's setters, each dated when its setter ran but no later than the put, and
  weighed by that date. Of a field changed since the definition was read, the later change
  wins, and of two made at the same moment the one whose value is the greater json text,
  both at the put and when a sync merges the queued edits with the account's copy field by
  field; the put leaves the definition as the library then has it, and the report of the
  next sync lists the fields both changed to different values in `overwritten`, each an
  `OverwrittenFields` whose `fields` is the `files::Overwritten` a merge returns, even when
  the library was saved and loaded in between. A template's name and its definition's name
  are kept the same: the definition reads with the item's name, a rename names the
  definition too, even when its edits are kept as a conflict, and a definition put with a
  new name renames the item, where of two renames the later wins. `Place::create_template`
  makes a template from a definition, named as the definition names itself, and fails only
  with the platform's error when the store cannot keep it. A template has no tags, so only
  `Document` and `Folder` have `add_tag` and `remove_tag`; tag an `Entry` by matching it to
  one. `tags` and `account_tags` read on any `Entry`, and a template's are empty. A template
  whose `.template` is missing or does not read is listed in the report's `skipped` and
  shown as `unreadable`, as an unreadable document is, and `definition` and `put_definition`
  fail with `DefinitionError::NoDefinition` when the account lists none for a template the
  library holds. `EditableFile::Template` names a definition's edits in a `FileConflict`.
- An item's `files` are `EntryFile` objects, each with its name, size and hash, whose
  `bytes` reads that file of that item. `Document::body` returns the body's `BodyKind` and
  bytes, and `Document::body_file` the file, each taking an `Option<BodyKind>` where
  `None` picks the body of the document's own type, and the other if it has none. `body`
  fails with a `library::BodyError` and `store_body` with a `library::StoreBodyError`,
  each listing only what that call can return: a document without that body fails with
  `NoBody`, which names the kind asked for, and only `body` fails with `Unavailable`, when
  the store drops the body before it is read. A file read once is held in the store, and
  `prune_store` keeps every file a listed item lists, so it is read from the account again
  only once it changes. `Entry::file` finds a file by its `FileName`, `EntryFile::store`
  fetches any file into the store, a body, a page, a `.pagedata`, a page's `-metadata.json`
  or `.highlights` file alike, and `is_stored` says whether the store holds it;
  `Entry::store_files` stores them all. `EntryFile::body_kind` says whether a file is a
  body, and of which kind. `local_size_bytes` counts every file the account lists for the
  item, its body among them, that the store holds.
- A document hands out its pages as `DocumentPage` objects. `Document::page` finds one by
  id, or `None` when the page list, with its unsent edits, does not have it. A PDF or EPUB
  that lists no page ids hands out one page per page of its file, each with no `id`; it
  reads as no page, and an edit of it fails as the page list cannot be edited.
  `Document::page_count` counts the pages it hands out without a call, and
  `Document::needs_page_ids` says whether it is an EPUB that lists no page ids, which
  `give_page_ids` gives it, as `set_page_count` does, only then;
  `DocumentContent::needs_page_ids(bodies)` says the same of a `.content` with the bodies
  given. `Document::bodies` gives the kinds of body a document has, the EPUB first and then
  the PDF, whatever order its files are in. A page gives its `index`
  in the page order, the `source_page` of the file it shows, its `.rm` as `ink_file`, its
  `highlights`, from its `.rm` and its `.highlights` file in one `PageHighlight` type, and
  its `template`, from `cPages` or else the `.pagedata`. `Library::template_drawing` draws
  a page's template at a page size, an account template from its definition, and fails
  with `DrawingError::NotHeld` for a template item the library does not hold and
  `DrawingError::OnTablet` for a template only the tablet has. Pages are
  added at an end with `Document::add_page` and after a page with
  `DocumentPage::add_page_after`, moved with `move_to` and `move_after`, and deleted
  offline. A page put right after another lands right after it even when the next page
  has the same `idx`: that next page moves too, so it comes after the new place. Deleting
  a page already deleted succeeds and changes nothing.
  `DocumentPage::set_last_opened` makes a page the one the reader was last on,
  `Document::last_opened_index` gives that page's place in the page order, and
  `Document::set_field` sets one field of the `.content`, given as a `ContentField`. A
  page's moves, tag edits and `set_last_opened` return the page with its document as it is
  after the edit, `delete` returns the document, and a new page holds its document as it
  is with the page added.
- `Document::set_last_opened_index` sets the page the reader was last on by its index, even
  past the pages a document lists so far, such as a PDF the tablet has not opened yet. It
  is async: an EPUB without a PDF or `cPages` that lists too few page ids first gets ids up
  to that page, keeping those it lists, as the reMarkable Mac app does, since the tablet
  ignores a last-opened page past the ids an EPUB lists.
- `Document` and `Folder` add and remove tags offline with `add_tag` and
  `remove_tag`, and `DocumentPage` a page's tags. A sync merges them as a set, so a tag
  added on one device and removed on another at the same time is kept, and a tag removed
  and added again is kept over the copy it was removed from. An edit that changes
  nothing, such as adding a tag the item has, is not queued. A deleted page keeps its tags,
  and a tag is added to or removed from a page only while the document lists it.
- `Library::tags` lists the tag names in use as `library::TagNames`, sorted by bytes and
  each once: those of every document, folder and page not deleted outside the trash, with
  the edits not yet sent. `TagNames` has `len`, `is_empty` and `contains`, and
  `for name in names` walks it, by value or by reference. `tags` on a document, a folder
  or a `DocumentPage` lists its tags with the edits not yet sent, at once after each edit,
  as the bindings' listings do, and `account_tags` on a document or a folder lists them as
  the account last listed them.
- An item a sync cannot read, for a file that is missing, lost or does not parse, is listed
  in the report's `skipped` and still shown, with `unreadable` set on its entry: as it was
  last read, or, if it was never read, with the name, folder, star and files its
  `.metadata` and index give at the latest sync. Its edits wait, and each sync reads it
  again until it reads.
- `Document::content` and `Folder::content` read the `.content` with the edits not yet
  sent as a `library::SharedContent` of a `DocumentContent` or a `FolderContent`, which
  reads as that content and shares it with the library rather than copying it, and
  `into_owned` takes it out. A folder without a `.content` reads as one with no tags.
  `account_content` reads the `.content` as the account last listed it, a document's as a
  `DocumentContent` and a folder's as a `FolderContent`.
- A `ContentField` takes only values a `.content` means: `Cover` names a page or the last
  visited one with `CoverPage`, `LineHeight` takes `None` for the device's own,
  `Margins` takes no negative number, and `Zoom` takes a `Zoom`, whose custom zoom carries
  its view. `DocumentOptions` takes the same values, as `cover`, `line_height` and
  `margins`, and borrows its text and tags, as `ArchiveOptions` borrows its name.
- `DocumentPage::open` returns an `OpenPage`, a copy of the page to draw and type on, which
  reads as the `Page` it holds. `OpenPage::edit` returns a `PageEdit`, whose edits go into
  the library when it is dropped and on `flush`, for the next save or sync. `close` merges
  the copy into the library. A page is open once at a time, through the library or as a
  `ClientPage` of its client. `OpenPage::document` and `OpenPage::document_page` hand back
  the `Document` and `DocumentPage` as the library has them now, or `None` once the document
  is purged.
- `sync` reads the account, merges it with the queue one field at a time, and sends the
  queue in one write. When both sides changed a field, the later edit wins.
  `sync_until_sent` syncs until every edit made before the call is in the account or a time
  runs out, timed by the platform's `sleep` rather than `now_millis`, so a change of the
  clock neither shortens nor stretches it. `sync_with_progress` and
  `sync_until_sent_with_progress` do the same and give a callback the progress. `sync` takes
  `SyncOptions`, whose `join_running` says whether a call may share a sync another caller
  ran meanwhile. An edit of an item the account holds in a form the library cannot read ends
  `sync_until_sent` with `UntilSentError::Withheld`, which names those items.
- `sync` fails with a `SyncError`, the account's error, the store's, or `Save` with the
  state store's, which `UntilSentError::Sync` holds. `OpenPage::close` and `prune_store`,
  which may fetch the account's copy of a file, fail with a `library::FetchError` of the
  same two cases. `Library::tags` fetches nothing and fails only with the store's own
  error. `EntryFile::bytes` and `local_size_bytes` fail with a `library::FileError`, which
  adds `NotHeld`; `local_size_bytes` fetches nothing. The `.content` and tag calls of a
  library item, and every `DocumentPage` call but `read`, `highlights`, `template` and
  `open`, read only what the library holds, so they work offline and fail with a
  `library::ContentError`. `read` and `highlights` fail with a `library::PageError` and
  `open` with a `library::OpenPageError`, whose `Account` case is the account's error when
  the page could not be fetched, such as offline; `open` of a page with no id fails with
  `NoPageIds`. A template's `definition` and `put_definition` fail with a
  `library::DefinitionError`. Each error holds only the cases its calls can return, and
  `store_error` gives the store's own error, typed, when the store failed.
  `sync_until_sent` never returns `SyncOutcome::Contended`: contention that outlasts its
  time ends in `UntilSentError::TimedOut`. `PageError`, `OpenPageError`,
  `DefinitionError`, `library::BodyError`,
  `StoreBodyError`, `SyncError`, `FetchError`, `FileError` and `UntilSentError` show the
  account's own message for its error, as a client's errors do, and classify it as `Error`
  does. A stored body the store cannot read while a sync sends it fails the sync with
  `SyncError::Store`, which is neither offline nor transient. A stored body the store no
  longer holds, whether its `has` says so or the platform finds it gone while sending it,
  gives its document up as a `LostReason::NoBody` edit, and the sync goes on. A store whose `has` gives a
  different number of answers than it was asked for fails a sync that would otherwise give
  up a document or file it lacks with `SyncError::Account(Error::Unanswered)`, and the
  next sync asks again.
- `PageNotFound` of a library error names the document and the page, as the client's
  `PageError::PageNotFound` does. A `.content` that is missing or not of its item's kind
  fails with `WrongContent`, which names the item and its kind, so a folder's says folder.
- A `SyncReport` lists what did not go as asked: edits that lost to a later one, items
  brought back after another device purged them, and document files that did not merge. An
  item brought back comes back alone; if its folder is gone too, it is stray. A `LostEdit`
  gives its item's `id`, the `LostChange` it was to make, its `LostReason`, and the
  account's change that overruled it, if one did. `Handles::conflicts` hands out each kept
  file to read and discard, with the reason it was kept. `Conflict::bytes` reads only the
  library's own copy and fails with a `library::ConflictError`, the store's error or the
  `CopyError` of a copy that is gone or cannot be read. A kept conflict gives the same typed
  `ConflictReason` as the report did, including after the library is loaded again. A
  `ConflictReason` is an error whose `source()` is the merge or read error behind it.
  `ConflictReason::Unreadable` holds a `CopyError`, which says whether the local copy is not
  a version 6 page, is gone from the store, or is damaged, and a read or edit that cannot
  read the local copy fails with `Copy`, which holds the same `CopyError`. A sync that
  cannot read the local copy of a file keeps its edits as a conflict, sends nothing of that
  file, and goes on. One that cannot read the account's copy, such as a page that is not
  version 6, does the same with `ConflictReason::AccountUnreadable`, as does closing an
  `OpenPage` over such a copy. The unsent file edits of a document purged here are dropped
  with it: they are neither reported as sent nor kept as a conflict.
- A sync that purges something keeps the root it replaced: `SyncReport::replaced_root`
  gives it, and `Library::root_history` the last 32, oldest first, as a `RootBackup` with
  its hash, its generation and when it was replaced.
- The library saves itself through the platform's `StateStore`. Each change adds a
  record, a sync saves before it sends, so no edit is sent that a crash could lose, and
  again after it lands, and now and then the records are replaced with one snapshot.
  `Library::save` saves the edits made since the last save without a sync. A save that
  fails keeps what it took, and the next save writes it first.
- `Library::load(client, &options)` takes a `Client` or an `Arc<Client>`, which
  `Library::client` shares, and rebuilds the library from what its platform saved,
  offline, or makes a new one when nothing is saved. A state store that fails is
  `LoadError::State`, a log with records missing `LoadError::Gap`, state written in a format
  this build cannot read `LoadError::Version`, and saved bytes that do not read
  `LoadError::Malformed`, which holds a `Cause` like `NativeError::Http`, and whose
  `source()` says why.
- A failed `Library::load` returns a `LoadFailed`, which holds the `LoadError` and gives the
  client's `Arc` back, so the host can load fresh state with it without connecting again.
  `LoadFailed::start_fresh` clears the saved state and starts an empty library of the
  client, and `Library::erase` empties a platform's store and saved state with no library
  loaded, as `sign_out` does.
- A library's saved state names the device of the client it was made with. `Library::load`
  with a client of another device, as after signing in again, clears that state and starts
  empty, since its queued edits cannot be sent from the new sign-in, and keeps the blobs in
  the store.
- `Handles::entries` lists every item at one version, and `for entry in entries` walks
  them, by value or by reference, forward or backward. `Entries::version` and
  `Changes::version` give the version a reader has read up to, to pass to the next
  `changes_since`.
- `version`, `changes_since` and `wait_for_change` report changes to the library:
  `wait_for_change(seen)` waits for the next version after the one last seen, and
  `changes_since(seen)` reads what changed. `status` reports how far a running sync has
  come, and `FetchProgress::last` names the item it read last. `SendProgress::sent_bytes`
  and `total_bytes` count a write's files in bytes. A version of another library is not remembered.
- `sign_out` takes the library by value, removes what it saved through the state store and
  empties the blob store, and returns the platform's error if it cannot. With
  `NativePlatform::in_directory` it removes the account's directory too. Its client
  forgets the session, the device token and the account's root it held, so every later
  request through the client, a `ClientFile` read through it or a `Batch`, fails unsent
  as unauthorized (`is_unauthorized`), an open notification stream ends with that error,
  even while waiting for an event, and
  `set_session` on it is ignored. A push of files with no edits sends no request, so it
  still succeeds.
- `platform::native::NativePlatform` is the platform for tokio, built on reqwest. A
  request that may be sent again is retried with backoff after a network failure, a 5xx or
  a 429.
- Blobs and a library's saved state are kept in memory, or with
  `NativePlatform::in_directory(dir, device.account(), options)` in `dir/<account>/blobs`
  and `dir/<account>/state`, a directory for each account named by its `storage_name`, so
  another account signed in on the same directory sees none of it.
  `NativePlatform::new` takes a `NativeStore` and a `NativeState`, each in memory or in
  files.
- `NativePlatform::new` and `in_directory` take a `NativeOptions`, a struct of public
  fields: the reqwest client, which sets the timeouts, the retries, the concurrency, the
  batch size, the ping interval and a callback given each answer, retried or not.
  `NativeOptions::with_on_answer` sets the callback, any `Fn(&Request, u16)` or type that
  implements `OnAnswer`, which becomes a type parameter of the options and the platform;
  without one it is `IgnoreAnswers`, and plain `NativePlatform` is the platform with
  `IgnoreAnswers`. The
  client is reqwest 0.13's, re-exported as `HttpClient`, over rustls with ring.
  `NativeOptions::client_builder` returns an `HttpClientBuilder` set up with that
  provider and the Mozilla roots; a plain `HttpClient::builder()` panics on `build`
  unless the program installed a rustls provider first.
- `NativeError::Http` and `NativeError::Socket`, like `ArchiveError::Unreadable`,
  `ExportError::Unwritable`, `ContentMergeError::Unreadable` and
  `ValidationErrorKind::Json`, hold a `Cause`, an enum with a case for each dependency whose
  error it can hold: `Json`, `Postcard`, `Zip`, `Http` and `Socket`. Each holds a type of
  this crate, `JsonError`, `PostcardError`, `ZipError`, `HttpError` and `SocketError`, that
  shows the dependency's message and passes on its `source()` chain, so the dependencies'
  types are not part of the crate's API. `ArchiveError::Metadata`
  holds the `ValidationError` of the `.metadata` that did not read.
- A notification socket that does not open within the ping interval fails with
  `NativeError::OpenTimeout`, and the client opens another.
- `platform::native::StateDir` keeps a library's saved state in a directory, as a snapshot
  file and a log file. The directory is made and locked on first use, so a second
  `StateDir` on it fails with `NativeError::StateInUse` while the first lives. Each append
  is one checksummed write to the end of the log, on disk before it returns. A load keeps
  everything before the first damaged or unfinished write and drops the rest, so a crash
  loses at most the write it interrupted; it logs a warning through the `log` crate. An
  append that finds damage before the end of the log fails, and a snapshot writes past it.
  A filesystem error is a `NativeError::Io` holding the `std::io::Error`, whose kind
  `NativeError::io_kind` gives.
- `Client::document_archive` returns a document as one zip, and
  `Client::create_document_from_archive` creates a document from one, and
  `library::Document::archive` zips a document as this device shows it, with the edits not
  yet sent, into any `Write`, a file at a time, failing with a `library::ExportError`;
  `Document::archive_chunks` hands the same zip out as `ArchiveChunks`, whose `next_chunk`
  fetches and zips the next file, so no more than about one file is held at once. A document
  archived from the trash is created in the root, and an archive of a folder or a template
  is refused with `ArchiveError::NotADocument`. `ArchiveOptions::parent` is a `Destination`,
  or `None` for the archived parent.
- With `cli`, the `rmapi` command line lists items and pages, reads and writes a page's
  `.rm` file, draws a page as an svg, as tall as what is on it, and adds a test stroke to a
  page.
- With `bindings`, which turns on `client`, `library`, `page` and `template`,
  `raw::Generation`, `TextOffset` and `Slot` convert to and from a number, and
  `PageVersion` and `LibraryVersion` to and from a `(u32, u64)` pair, with `from_raw` and
  `to_raw`; `LayerId` and `DrawnId` to and from 25 bytes; and `ItemRef::from_raw` makes a
  reference of any kind from an id and a hash. `Generation`, `PageVersion` and
  `LibraryVersion` have a `Default`. `ConflictReason::kind` gives a `ConflictKind`. `views`
  holds the flat buffers the language bindings hand pages and listings over in. A library
  item's flags mark a template with 64 and an item the last sync could not read with 128.
- `Template::layout(size)`, with the default `template` feature, works a `.template` out for
  a page of a `PageSize`: `PageSize::new(width, height)` for the screen as the page stands,
  and `.scrolled(page_height)` for a page grown taller, each refusing a size no page could
  have with a `PageSizeError`. It works out its constants, groups, repeats, paths and text,
  as a `Drawing` of shapes (path steps, dash pattern, stroke width and color, fill) and text
  (baseline, size, bold, color) in the page's pixels. Text widths are the tablet's own: the
  width of the text's ink in whole pixels, set with reMarkable Sans's advances and kerning;
  IBM Plex Sans is a free font near it to draw the text in. The template's sizes are the
  upright screen's and its repeats fill the whole page, so a template on a page scrolled
  taller than the screen lines up as on the tablet. For a page of a landscape notebook pass
  the screen as the page stands, `Page::paper_size` swapped: the drawing is the upright one
  moved to the middle of the wider page, as the tablet draws it, whatever orientation the
  template gives itself. A path's `strokeDash` dashes it, its lengths adding up to at least
  half a pixel (`MIN_DASH_PATTERN`), and `pageLeft` names the page's left edge, both rmapi's
  own names. A repeat count below 1 lays its box once. A width or font size too small to
  hold in single precision is 0 as drawn: a path stroked only when it names a color, and
  text refused. A template that cannot be worked out, holds a value too large to draw, or
  takes more work than any paper does fails with a `LayoutError` rather than drawing half a
  page. The work allowed grows with the page's height, so every paper lays out on a page
  scrolled as far as it can tile, and the dashes its strokes lay count toward it, so a
  drawing never asks for more dashes than that allows.
- `files::template::PageTemplate::parse` reads the template name a page's `.content`
  holds: one of the tablet's papers, `<id>:p` / `<id>:l` for an account template, or
  `PageTemplate::OnTablet` for any other name, a template only the tablet has, such as
  `P Grid`; `Display` writes it back.
  `Paper::template` gives rmapi's own version of every one of the tablet's papers, upright
  and landscape (`LS ...`), from Blank, Lines, Grid and Dots to Hexagon, Isometric,
  Perspective, the music sheets, the storyboards and the Week and Day planners, drawn as the
  tablet draws them; `Paper::ALL` lists them.
