# rmapi

[![build](https://github.com/hafacc/rmapi/actions/workflows/build.yml/badge.svg)](https://github.com/hafacc/rmapi/actions/workflows/build.yml)
[![crates.io](https://img.shields.io/crates/v/rmapi-rs)](https://crates.io/crates/rmapi-rs)
[![docs.rs](https://img.shields.io/docsrs/rmapi-rs)](https://docs.rs/rmapi-rs)
[![npm](https://img.shields.io/npm/v/rmapi-js)](https://www.npmjs.com/package/rmapi-js)
[![jitpack](https://jitpack.io/v/hafacc/rmapi-kt.svg)](https://jitpack.io/#hafacc/rmapi-kt)
[![license](https://img.shields.io/github/license/hafacc/rmapi)](LICENSE)

A client for the reMarkable cloud, in Rust, with bindings for other languages: list, read,
upload and edit documents and folders, keep an offline copy of the account that syncs, and
read, edit and merge `.rm` pages.

| Package | Language | Install |
|---|---|---|
| [rmapi-rs](rust/) | Rust | `cargo add rmapi-rs`, imported as `rmapi` |
| [rmapi-js](js/) | JavaScript, compiled to WebAssembly | `npm install rmapi-js` |
| [rmapi-kt](kotlin/) | Kotlin, for Android | from JitPack, see [kotlin/README.md](kotlin/README.md) |

The `rmapi` command line installs with `cargo install rmapi-rs --features cli`.

## Usage

Register a device once with the eight-letter code from
<https://my.remarkable.com/device/desktop/connect>, and save the `DeviceToken`, which does not
expire.

```rust
// the name makes a later sign-in on this machine register as the same device
let options = ClientOptions { name: "my-app".into(), ..ClientOptions::default() };
let code = ConnectCode::parse("abcdefgh")?;
let registration = RegisterOptions::default();
let device = DeviceToken::register(&NativePlatform::default(), code, &options, &registration).await?;
let platform = NativePlatform::in_directory("rmapi", device.account(), NativeOptions::default());
let api = Client::new(platform, &device, &options);
```

Then load the library, the offline copy, sync it, and edit it.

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

[rust/README.md](rust/README.md) covers the client, the page format, supplying your own
platform, the features and the command line; each other package's README shows the same in
its language.

## How offline edits merge

reMarkable's cloud stores files and a pointer to the current set of them. It never merges:
whoever writes second has to merge first. rmapi keeps a full copy of the account, lets you
edit it offline, and merges when it syncs.

reMarkable's page format and its per-document page list are already CRDTs, data types any two
copies of which merge into the same result in any order. rmapi uses those as they are and adds
the rest.

```mermaid
flowchart TB
    subgraph ours["rmapi: one model, three shapes: register · sequence · tombstone"]
        direction TB
        lib["<b>library</b><br/>name, folder, starred, trash<br/><i>ours: three-way merge + hybrid clock</i>"]
        struct["<b>pages of a document</b> · .content<br/><i>reMarkable's registers and fractional order</i>"]
        ink["<b>ink on a page</b> · .rm v6<br/><i>reMarkable's sequences, tombstones, registers</i>"]
        body["<b>pdf / epub</b><br/><i>whole file, never merged</i>"]
    end
    lib --> struct --> ink
    struct --> body
```

- A register is one value, and the newer write wins: a name, a layer's visibility, a page's
  template.
- A sequence is items that remember their neighbors and store no position: strokes on a
  layer, pages in a document, characters of typed text.
- A tombstone is a removal that is remembered: an erased stroke, a deleted page.

Every edit is written in reMarkable's own encoding wherever one exists: a stroke you add is an
ordinary `.rm` block under an author id of your own, as the tablet writes it. reMarkable keeps
no history for the library, so rmapi merges it against the last copy both sides agreed on.
[docs/crdt.md](docs/crdt.md) has the full design, with a real page worked through.

## Layout

```
rust/       rmapi-rs
fuzz/       its fuzz targets
bench/      the baseline its benchmarks are checked against
js/         rmapi-js
kotlin/     rmapi-kt, a submodule: hafacc/rmapi-kt, where JitPack builds it
docs/       design notes, and how to release
testdata/   pages shared by every package
```

## License

[MIT](LICENSE)
