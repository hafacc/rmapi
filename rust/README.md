# rmapi-rs

[![build](https://github.com/hafacc/rmapi/actions/workflows/build.yml/badge.svg)](https://github.com/hafacc/rmapi/actions/workflows/build.yml)
[![crates.io](https://img.shields.io/crates/v/rmapi-rs)](https://crates.io/crates/rmapi-rs)
[![docs.rs](https://img.shields.io/docsrs/rmapi-rs)](https://docs.rs/rmapi-rs)
[![license](https://img.shields.io/github/license/hafacc/rmapi)](LICENSE)

Rust client for the reMarkable cloud.
`rmapi-rs` lists, reads, uploads and edits documents and folders, keeps a library that
works offline and syncs, and reads, edits and merges `.rm` pages.
The host supplies http, hashing, a blob store, a store for a library's saved state, a
websocket and a timer through one trait, `Platform`; the time and random bytes come from
the system, or from `define_platform!` (see Platforms).

## Installing

```sh
cargo add rmapi-rs
```

The library is imported as `rmapi`.
To supply your own platform, turn the default features off and pick the features you need.

```sh
cargo add rmapi-rs --no-default-features --features library
```

The `native` platform sends through reqwest 0.13 over rustls, with ring as its crypto
provider.
To change the http client, such as its timeouts, start from
`NativeOptions::client_builder()`, which sets up that provider and the Mozilla roots.
**A plain `HttpClient::builder().build()` panics** unless the program has installed a
rustls crypto provider first.

```rust
let client = NativeOptions::client_builder()
    .connect_timeout(Duration::from_secs(10))
    .build()?;
let options = NativeOptions { client, ..NativeOptions::default() };
```

## Signing in

Register a device once with a code from
<https://my.remarkable.com/device/desktop/connect> and save the `DeviceToken`, which does
not expire, and read it back with `DeviceToken::parse`.
`Client::new` makes a client of it without going online; the first call that needs a
session fetches one, so a refused device token fails that call.
A session is short-lived: when the account refuses one, the client fetches a new session
and sends the request again, up to `ClientOptions::max_session_renewals` times a request
(default: 1, and 0 turns it off).
A client made with `Client::from_session` has no device token, so a refused call fails with
an error whose `is_unauthorized` is true; fetch a new session with `SessionToken::fetch` and
the device token, and give it to `set_session`.

```rust
// the name makes a later sign-in on this machine register as the same device
let options = ClientOptions { name: "my-app".into(), ..ClientOptions::default() };
let code = ConnectCode::parse("abcdefgh")?;
let registration = RegisterOptions::default();
let device = DeviceToken::register(&NativePlatform::default(), code, &options, &registration).await?;
let platform = NativePlatform::in_directory("rmapi", device.account(), NativeOptions::default());
let api = Client::new(platform, &device, &options);
```

The crate has three parts above the raw protocol: the offline `library::Library`, the
`Client` it is built on, and `files::page::Page`, a page read, edited and merged on its
own. The sections below run from the library down to the protocol.

## Library

`library::Library` holds every item of the account locally.
An edit shows at once and waits in a queue until a sync sends it.
The `Handles` trait, on a `&Library` or an `&Arc<Library>`, hands out the items: `root`,
`trash` and `stray`, `document`, `folder` and `template` by id, and `entries` for every item.
The `Place` trait, on the root, the trash and a folder, lists the `children` and makes new
items there offline with `create_folder`, `create_document` and `create_template`.
Each item is renamed, moved, starred, trashed, restored and purged through its own
methods, a document or folder is tagged too, and its `parent` is a `Location`: the root,
the trash, a folder, or an id the library holds no folder of.
An item whose folder is missing, or whose parents lead back to it, is under neither the
root nor the trash: its `top()` is `Top::Stray`, and `stray()` lists the topmost such
items.
An app should show it with a warning.
A document hands out its pages.
A page's `open` returns a copy to draw and type on, and `close` merges the copy into the
library.
A template's `definition` reads its `.template` as a `files::Template`, which a sync stores
so it reads offline, and `put_definition` queues the edits made with its setters.
`store_files` on an item fetches every file of it the store lacks, and
`Library::unstored_files` lists what is left to fetch for the whole account.

The library saves itself through the platform's state store, but only when asked: a sync
saves before it sends and after it lands, and now and then replaces the saved records with a
snapshot, and `save` saves the edits made since the last save without a sync.
An edit made since the last sync or save is lost when the program quits, so call `save` after
edits that must survive a quit.
`Library::load` rebuilds the library from what was saved.
`NativePlatform::in_directory(dir, account, options)` keeps blobs in `dir/<account>/blobs` and
the saved state in `dir/<account>/state`, where `<account>` is
`DeviceToken::account().storage_name()`, the hex SHA-256 of the account's id, so another
account signed in on the same directory sees none of it; `NativePlatform::default()` keeps
both in memory.
What a library saves belongs to its client's device and account: `Library::load` with a client
of another device, or of the same device signed in to another account, clears it and starts
empty, since its unsent edits cannot be sent from the new sign-in, and keeps the blobs.
Signing in again on the same machine with the same `ClientOptions::name` registers the same
device, as `DeviceToken::register` derives its default device id from the platform's machine id
and that name, so the saved edits carry over; with an empty name, the default, or on a platform
with no machine id, such as one in a browser, it registers a new device each time.
`NativePlatform` hashes the machine id with the user running it, so two users of one machine
get different devices.
The derived id leaves out the account, so every account signed in from one program on one
machine registers as the same device, and so do two copies of the program running at once under
one name, which then take each other's syncs for their own; `RegisterOptions::device_id` sets an
id of your own.
`Library::sign_out` removes what was saved and empties the blob store, and with
`in_directory` removes the account's directory, so nothing of the account is left.
Its client forgets the session and device token, so a later request through it, or through a
file read through it, fails as unauthorized and sends nothing, and an open notification stream
ends with that error.

```rust
use rmapi::library::{Entry, Handles as _, Library, LibraryOptions, Place as _, SyncOptions};

let library = Library::load(api, &LibraryOptions::default()).await?;
library.sync(&SyncOptions::default()).await?;

for entry in library.root().children() {
    match entry {
        Entry::Folder(folder) => println!("{}/", folder.name()),
        Entry::Document(document) => {
            let Some(first) = document.pages().await?.next() else {
                continue;
            };
            let mut page = first.open(DeviceModel::Rm110).await?;
            page.edit()?.drawing_layer()?.add_stroke(At::End, &stroke)?;
            page.close().await?;
        }
        _ => {}
    }
}

library.sync(&SyncOptions::default()).await?;
```

A sync reads the account, merges it with the queued edits one field at a time, and sends
the queue in one write.
Its report lists the edits that did not go as asked.
`sync_until_sent` syncs until every edit made before the call is in the account or a time
runs out, and doesn't contact the account if they all are there already, so read what other
devices changed with `sync`. `sync_with_progress` and `sync_until_sent_with_progress` report
how far each has come.
[crdt.md](https://github.com/hafacc/rmapi/blob/main/docs/crdt.md) has the merge rules.

## Client

`Client` has one call for each thing done to the account.
An item is named by an `ItemRef`: its id and the state it was read at.
An edit takes the reference and fails if the item changed since, and an edit that keeps the
item returns its new reference.
A reference also names the item's kind, as a `DocumentRef`, `FolderRef` or `TemplateRef`,
so a page call takes only a document's reference.
A listing gives each item's reference already of its kind, and `Client::check_kind` reads
the kind of any other.
An edit that loses a race to another client is retried.
A new item and a move go to a `Destination`, the root, the trash or a folder, and a
folder's reference converts into one.

With the `ClientFiles` trait in scope, a client reads an item's files, each held with the
client and the item's reference: `metadata`, `content`, a template's `template`, a page to
draw on with `page` (or a new one with `blank_page`), and a document's `page_data`,
`page_metadata` and `highlights`.
Called on `&Arc<Client>` rather than `&Client`, each holds the `Arc`, to move to another
task.
Each file reads as the file it holds, such as the `files::page::Page` the library also
edits, and edits with its setters; `ClientPage::edit` gives the calls that draw and type on
a page, as the client.
`push` writes the edits in one root write and moves the reference on, and the file then
holds what was written, so it can be edited and pushed again.
When the account's file changed since the read, `push(OnConflict::Fail)` fails with
`PushError::HashChanged`, holding the item's new reference, and `push(OnConflict::Merge)`
reads the newer file, merges the edits onto it with the file's `merge`, and pushes that.
A failed push leaves the file and its reference as they were.
`pull` makes that merge alone, and `into_inner` gives back the reference and the file, with
the page's id between them for a page, its layer names or its highlights, for the `put_*`
calls to write.
The client holds one copy of a page at a time, and asking for a second fails with
`AlreadyOpen` until the first is dropped.

```rust
let mut page = match api.page(item, page_id).await? {
    Some(read) => read,
    None => api.blank_page(item, page_id, DeviceModel::Rm110)?,
};
page.edit()?.drawing_layer()?.add_stroke(At::End, &stroke)?;
let item = page.push(OnConflict::Merge).await?;
```

`Client::push_all` pushes a tuple of files of any items in one root write, all of them or
none, so a new page goes up with the `.content` that lists it, and `Client::pull_all` pulls
them from one read.
For a number of files known only at run time, `Client::batch` gathers them with `add` and
`extend` before `push` or `pull`.
Adding a file read through another client, or a second copy of a file, fails with
`AddError` and leaves the batch as it was.

```rust
let mut content = api.content(item).await?;
let page_id = content.add_page(PagePosition::End)?;
content.add_tag("work");
let mut page = api.blank_page(item, page_id, DeviceModel::Rm110)?;
page.edit()?.drawing_layer()?.add_stroke(At::End, &stroke)?;
api.push_all((&mut content, &mut page), OnConflict::Merge).await?;
```

`ClientContent::copy_pages` copies pages from one document into another, each with a new id
and its source's ink, layer names, tags and template.
Push the copies it returns with the `.content`, in one root write; the `.content` alone is
refused, as the copies would show blank.
A page that shows a page of a PDF or EPUB is not copied, as on the tablet.
In a library, `Document::copy_pages` does the same offline, and the next sync sends the
copies.

```rust
let source = api.content(from).await?;
let mut target = api.content(to).await?;
let mut copies = target.copy_pages(&source, [page_id], PagePosition::End).await?;
api.push_all((&mut target, &mut copies), OnConflict::Merge).await?;
```

`create_template` makes a template from a definition.
With the `template` feature, `Template::layout` works a template out for a screen and a
page of given sizes into the lines, shapes and text to draw (the template's sizes are the
upright screen's, its repeats fill a page scrolled taller), and `files::template::PageTemplate::parse`
reads the template name a page's `.content` holds, giving rmapi's own version of each of
the tablet's papers, upright and landscape.
For a page of a landscape notebook, whose `.content` orientation is
landscape, pass `Page::paper_size` swapped, as the page stands: the tablet lays the template
out on its upright screen and moves it to the middle of the wider page.
rmapi does not draw the marks; to draw them as the tablet does, set text in
[IBM Plex Sans](https://github.com/IBM/plex), bold where `bold` is set (free under the Open
Font License, and near reMarkable Sans, whose widths place the text), stroke with square
(projecting) caps and bevel joins, dashed by `dash`, and take a stroke width of 0 as the
thinnest line the screen can draw. Hairlines come out 0.5 pixels wide in gray `#c0c0c0`.

A client edits pages as an install id of its own, made from the device it registered as and
the name in `ClientOptions::name`.
Its library edits pages as another install id, a random one it saves, so a library and
direct calls of its client combine like two devices.
Two programs that share one device token give different names.
`adopt` takes a `Page` from elsewhere to edit as the client, as a page of a document,
and gives it back in its error when the client already holds that page.
A version 3 or 5 page is read only, and shows its layers and strokes through
`Page::layers` as a version 6 page does.

`ClientFiles::notifications` waits for the event the account sends after every sync,
on a `&Client` or an `&Arc<Client>` as the file reads are.
It reconnects on its own, and gives `Notification::MaybeMissed` each time a socket opens, the
first included, and for a frame it cannot read, since a sync may have been missed.
A caller that reads the account at each notification, and at no other time, misses none.

## Raw

`Client::raw` returns the `raw::RawClient`, which has one method for each protocol
operation.
It reads and writes the root pointer, the indexes and the blobs.
`root_index` and `item_index` return the indexes parsed, and `blob` returns any file's
bytes, from an item's reference for its index or from an `ItemFile` of that index.
`RootIndex::parse` and `ItemIndex::parse` read an index from bytes.
A root index that omits an item deletes it, so a caller of `put_root` writes complete
states.

```rust
let raw = api.raw();
let root = raw.root().await?;
let index = raw.root_index(root.hash).await?;
for entry in index.items() {
    let files = raw.item_index(entry.item()).await?;
    if let Some(file) = files.get(&FileName::Page(page_id)) {
        let bytes = raw.blob(file).await?;
        println!("{} holds {} bytes of the page", file.id, bytes.len());
    }
}
```

## Features

| feature | adds |
|---|---|
| `client` (default) | `Client`, its page and `.content` edits, and the notification stream; implies `page` |
| `library` (default) | `library::Library`; implies `client` |
| `page` (default) | `files::page`, a `.rm` page read, edited and merged with no client, and the `.content` merge `files::Content::merge` |
| `template` (default) | `files::template`, a template laid out for a page of a given size, with rmapi's own versions of the tablet's papers |
| `default-platform` (default) | `now_millis` and `fill_random` read the system's wall clock and randomness; without it, see [Platforms](#platforms) |
| `native` (default) | `platform::native::NativePlatform`, a platform for tokio built on reqwest, and `StateDir`, a directory it keeps a library's saved state in |
| `archive` | a document as one zip, with `document_archive`, `create_document_from_archive` and `library::Document::archive`; implies `client` |
| `cli` | the `rmapi` command line; implies `default-platform`, `native`, `client` and `template` |
| `testing` | `testing::FakeCloud`, an in-memory reMarkable cloud a platform hands its requests to in place of the network, for an app's tests: seeding, a request log, failure switches and notification sockets, and an option that turns its checks off for benchmarks |
| `bindings` | `from_raw`/`to_raw` and `Default` on the ids and versions a binding carries as numbers or bytes, `library::ConflictKind`, and `views`, the flat buffers it hands pages and listings over in; implies `client`, `library`, `page` and `template` |

The `Platform` trait, the `files` types and the raw protocol in `raw` are always built.
`native` re-exports the client of reqwest 0.13 as `rmapi::platform::native::HttpClient`,
the type of `NativeOptions::client`, and its builder as `HttpClientBuilder`, which
`NativeOptions::client_builder` returns.

## Platforms

`NativePlatform` runs on tokio.
It keeps blobs and a library's saved state in memory, or in a directory of the account's with
`NativePlatform::in_directory`.

With the default features off the crate has no http client, files or runtime, and
builds for `wasm32-unknown-unknown`.
Implement `platform::Platform` to supply them.
Its documentation lists the rules an implementation follows and has an example.
Without `default-platform`, the program also supplies the time and random bytes, once, with
`rmapi::define_platform!`; a program that leaves it out fails to link, and one whose build
turns `default-platform` on anywhere fails to compile the call.
The bindings in [rmapi-js](https://github.com/hafacc/rmapi/tree/main/js) and
[rmapi-kt](https://github.com/hafacc/rmapi/tree/main/kotlin) are platforms of this kind.

## Command line

The `cli` feature builds `rmapi`, which lists items and pages, reads and writes a page's
`.rm` file, draws a page as an svg, and adds a test stroke to a page.

```sh
cargo install rmapi-rs --features cli
mkdir -p ~/.config/rmapi
rmapi register abcdefgh > ~/.config/rmapi/device-token
rmapi ls
rmapi --help
```

The device token is read from `RMAPI_DEVICE_TOKEN`, or from
`$XDG_CONFIG_HOME/rmapi/device-token` (`~/.config/rmapi/device-token` when
`XDG_CONFIG_HOME` is unset).
Set `RMAPI_TRACE` to print each request and its status.

## Testing

`cargo test --all-features`, from the repository root, runs the unit tests, the tests
against an in-memory copy of the cloud, and the property tests.
CI also runs clippy and rustdoc with warnings denied.
The long runs are opt-in.

```sh
# property tests with more cases, and the stress tests
PROPTEST_CASES=2000 cargo test --release --all-features --lib -- --include-ignored --skip perf::
# timings
cargo test --release --all-features --lib perf:: -- --ignored --nocapture --test-threads=1
# one fuzz target, or all of them, for a number of seconds (nightly and cargo-fuzz)
fuzz/run.sh rm-read 600
fuzz/run.sh all 120
```

The benchmarks in `benches/` need nightly Rust and run by hand, not in CI; `compare.ts`
fails when a figure grows past the tolerance in `bench/baseline.json`.

```sh
cargo +nightly bench --features bindings,testing | tee core.txt
bun bench/compare.ts core core.txt            # add --write to refresh the baseline
cargo bench --features bindings,testing --bench network
```

## More detail

- [API documentation](https://docs.rs/rmapi-rs)
- [ARCHITECTURE.md](ARCHITECTURE.md), a map of the code
- [crdt.md](https://github.com/hafacc/rmapi/blob/main/docs/crdt.md), the merge rules
- [CHANGELOG.md](CHANGELOG.md)

## License

MIT
