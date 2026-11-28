//! writes the seed corpus of the fuzz targets in `fuzz/` when `RMAPI_WRITE_FUZZ_SEEDS=1` is set

#![cfg(feature = "library")]

use crate::entities::InstallId;
use crate::entities::ItemKind;
use crate::entities::{FileHash, PageId, Parent};
use crate::fake::{FakeCloud, TestEnv, id, options};
use crate::files::Metadata;
use crate::files::page::TextOffset;
use crate::files::page::blocks::BlocksPage;
use crate::files::page::blocks::CrdtId;
use crate::files::page::merge_pages;
use crate::files::page::tests::{drawn, install};
use crate::files::page::{Color, Pen};
use crate::library::Handles as _;
use crate::library::Library;
use crate::library::Place as _;
use crate::raw::{IndexEntry, IndexEntryKind, SchemaVersion};
use crate::test_support::{register, stroke};
use serde_json::{Value, json};
use std::path::{Path, PathBuf};

/// the separator between the files of one input
const SEPARATOR: &[u8] = b"\xffRMFUZZ\xff";

const TABLET: &str = "495ba59f-c943-2b5c-b455-3682f6948906";
const INSTALL: &str = "5c3d2e1f-0a9b-4c8d-9e7f-6a5b4c3d2e1f";

fn root() -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR")).join("..")
}

fn write(target: &str, name: &str, bytes: &[u8]) {
    let directory = root().join("fuzz/seeds").join(target);
    std::fs::create_dir_all(&directory).unwrap();
    std::fs::write(directory.join(name), bytes).unwrap();
}

fn joined(parts: &[&[u8]]) -> Vec<u8> {
    parts.join(SEPARATOR)
}

fn committed_pages() -> Vec<(String, Vec<u8>)> {
    let mut pages: Vec<(String, Vec<u8>)> = std::fs::read_dir(root().join("testdata/rm"))
        .unwrap()
        .flatten()
        .map(|entry| entry.path())
        .filter(|path| path.extension().is_some_and(|extension| extension == "rm"))
        .map(|path| {
            let name = path.file_name().unwrap().to_str().unwrap().to_owned();
            (name, std::fs::read(&path).unwrap())
        })
        .collect();
    pages.sort();
    pages
}

/// a committed page with a layer, which the sync scenario draws on
fn drawable() -> Vec<u8> {
    committed_pages()
        .into_iter()
        .map(|(_, bytes)| bytes)
        .find(|bytes| {
            BlocksPage::read(bytes).is_ok_and(|page| {
                page.resolve().is_ok_and(|scene| scene.layers().count() > 0)
                    && merge_pages(bytes, bytes).is_ok()
            })
        })
        .unwrap()
}

fn layer_of(bytes: &[u8]) -> CrdtId {
    BlocksPage::read(bytes)
        .unwrap()
        .resolve()
        .unwrap()
        .layers()
        .next()
        .unwrap()
        .id
}

fn notebook(pages: &[&str]) -> Value {
    let listed: Vec<Value> = pages
        .iter()
        .zip(b'a'..)
        .zip(2..)
        .map(|((page, letter), counter)| {
            let stamp = format!("1:{counter}");
            json!({
                "id": PageId::named(page),
                "idx": register(&stamp, &json!(format!("b{}", char::from(letter)))),
                "template": register(&stamp, &json!("Blank")),
            })
        })
        .collect();
    json!({
        "coverPageNumber": -1,
        "documentMetadata": {},
        "extraMetadata": {},
        "fileType": "notebook",
        "fontName": "",
        "lineHeight": -1,
        "orientation": "portrait",
        "pageCount": pages.len(),
        "textAlignment": "justify",
        "textScale": 1,
        "tags": [{"name": "kept", "timestamp": 1}],
        "cPages": {
            "lastOpened": register("1:1", &json!(pages.first())),
            "original": register("0:0", &json!(-1)),
            "pages": listed,
            "uuids": [{"first": TABLET, "second": 1}],
        },
    })
}

fn replica(cloud: &FakeCloud, seed: u64) -> Library<TestEnv> {
    let client = crate::fake::from_session(
        TestEnv::seeded(cloud.clone(), seed),
        crate::fake::given_session(),
        &options(),
    );
    crate::library::tests::empty_as(client, InstallId::named("seeds")).unwrap()
}

/// save the library, and return every record its store holds, which no snapshot has cut
fn saved(library: &Library<TestEnv>) -> Vec<Vec<u8>> {
    let saved = crate::library::tests::saved_now(library);
    assert!(saved.snapshot().is_none(), "the seeds' log is whole");
    saved
        .records()
        .iter()
        .map(|record| record.to_vec())
        .collect()
}

/// a page and the ops of a session on it, from a new author to typed text
fn op_seeds() {
    use crate::files::page::{
        At, DeviceModel, EditOp, EncodedStroke, Page, ParagraphStyle, PointBytes,
    };
    let start = Page::blank(DeviceModel::Rm110);
    let mut page = start.clone();
    page.keep_ops();
    let mut edit = page.edit_as(InstallId::named("ops")).unwrap();
    let mut layer = edit.add_layer("drawn").unwrap();
    let points = [0; 28];
    let line = EncodedStroke::new(
        Pen::from_code(17),
        Color::from_code(0),
        PointBytes::packed(&points).unwrap(),
    );
    let first = layer.add_stroke(At::End, &line).unwrap();
    layer.add_stroke(At::After(first), &line).unwrap();
    layer.erase([first]).unwrap();
    layer.rename("renamed").unwrap();
    layer.set_visible(false).unwrap();
    layer.make_current().unwrap();
    let mut text = edit.text().or_create(DeviceModel::Rm110).unwrap();
    text.insert(TextOffset::from_units(0), "one\ntwo").unwrap();
    text.erase(TextOffset::from_units(1)..TextOffset::from_units(2))
        .unwrap();
    text.insert_format(
        TextOffset::from_units(2),
        crate::files::page::InlineFormat::BoldOn,
    )
    .unwrap();
    text.set_paragraph_style(TextOffset::from_units(3), ParagraphStyle::Bullet)
        .unwrap();
    let ops: Vec<EditOp> = page.take_ops().collect();
    let mut replayed = start.clone();
    for op in &ops {
        replayed.apply(op).unwrap();
    }
    assert_eq!(replayed.to_bytes(), page.to_bytes());
    let encoded: Vec<Vec<u8>> = ops.iter().map(EditOp::to_bytes).collect();
    let mut parts = vec![start.to_bytes()];
    parts.extend(encoded);
    let parts: Vec<&[u8]> = parts.iter().map(Vec::as_slice).collect();
    write("rm-ops", "session", &joined(&parts));
}

/// the pages `rm-text` can start from, in its order, then a blank page
const TEXT_STARTS: [&str; 8] = [
    "typed-styles",
    "tablet-formats",
    "typed-width",
    "merge-text-ours",
    "merge-text-theirs",
    "quirk-text-runs",
    "every-block",
    "blank",
];

/// for each page `rm-text` starts from, a first byte that picks it and a few edits
fn text_seeds() {
    // insert "a" at the start, type "hello world" at 1, erase two at 2, a bold code at 3
    let edits = [0, 0, 0, 0, 1, 1, 0, 4, 2, 2, 2, 0, 4, 3, 0, 1];
    for (start, name) in (0u8..).zip(TEXT_STARTS) {
        let mut input = vec![start];
        input.extend(edits);
        write("rm-text", name, &input);
    }
}

fn rm_seeds() {
    op_seeds();
    text_seeds();
    for (name, bytes) in crate::files::page::tests::seed_pages() {
        write("rm-read", name, &bytes);
    }
    for (name, bytes) in committed_pages() {
        write("rm-read", &name, &bytes);
        if let Ok(page) = BlocksPage::read(&bytes) {
            let layer = page
                .resolve()
                .ok()
                .and_then(|scene| scene.layers().next().map(|layer| layer.id));
            if let (Some(layer), Ok(mut held)) = (layer, crate::files::page::Page::read(&bytes))
                && let Ok(mut edit) = held.edit_as(install(INSTALL))
            {
                drawn(&mut edit, layer, crate::files::page::At::End, &stroke(3.0));
                write(
                    "rm-merge",
                    &format!("edited-{name}"),
                    &joined(&[&bytes, &held.to_bytes()]),
                );
            }
        }
        if let Some(pair) = name.strip_suffix("-ours.rm") {
            let theirs =
                std::fs::read(root().join(format!("testdata/rm/{pair}-theirs.rm"))).unwrap();
            write(
                "rm-merge",
                &format!("{pair}.rm"),
                &joined(&[&bytes, &theirs]),
            );
        }
    }
}

fn index_seeds() {
    let entry = |id: &str, bytes: &[u8]| IndexEntry {
        kind: IndexEntryKind::File,
        hash: FileHash::of(bytes),
        name: id.to_owned(),
        subfiles: 0,
        size: u64::try_from(bytes.len()).unwrap(),
    };
    let doc = id("doc");
    let files = [
        entry(&format!("{doc}.metadata"), b"{}"),
        entry(&format!("{doc}.content"), b"{}"),
        entry(&format!("{doc}/{}.rm", PageId::named("page")), b"page"),
    ];
    for (name, schema) in [
        ("item-v3", SchemaVersion::V3),
        ("item-v4", SchemaVersion::V4),
    ] {
        let (_, bytes) = crate::raw::index::serialize_index(doc.text().as_str(), &files, schema);
        write("index", name, &bytes);
    }
    let (item, _) =
        crate::raw::index::serialize_index(doc.text().as_str(), &files, SchemaVersion::V4);
    let folder = IndexEntry {
        kind: IndexEntryKind::Index,
        subfiles: 2,
        ..entry(id("folder").text().as_str(), b"folder")
    };
    let (_, root) = crate::raw::index::serialize_index(
        crate::raw::index::ROOT_LIST,
        &[item, folder],
        SchemaVersion::V4,
    );
    write("index", "root-v4", &root);
}

fn notification_seeds() {
    let frames = [
        r#"{"message":{"attributes":{"auth0UserID":"auth0|1","event":"SyncComplete","eventType":"SyncEventNotification","eventVersion":"1","orgID":"","sourceDeviceID":"RM02","userID":"auth0|1"},"data":null,"messageid":"1"}}"#,
        r#"{"message":{"attributes":{"event":"SyncComplete","sourceDeviceID":"RM01","auth0UserID":"auth0|1"}}}"#,
        r#"{"message":{"attributes":{"event":"ScreenshareMessage"}}}"#,
    ];
    for (number, frame) in frames.iter().enumerate() {
        write("notification", &format!("frame-{number}"), frame.as_bytes());
    }
}

#[expect(clippy::too_many_lines, reason = "one scenario, start to end")]
async fn sync_seeds() {
    let cloud = FakeCloud::default();
    let page = drawable();
    let layer = layer_of(&page);
    cloud.insert_item(id("folder").text().as_str(), "folder", Parent::Root);
    cloud.insert_document(id("book").text().as_str(), "book", b"pdf bytes");
    let doc = id("notes");
    let metadata = Metadata::new_item_at("notes", Parent::Root, ItemKind::Document, 1_000);
    let base_content = notebook(&["p0", "p1"]);
    cloud.insert_files(
        doc.text().as_str(),
        &[
            (format!("{doc}.metadata"), metadata.to_bytes()),
            (
                format!("{doc}.content"),
                serde_json::to_vec(&base_content).unwrap(),
            ),
            (format!("{doc}/{}.rm", PageId::named("p0")), page.clone()),
        ],
    );

    let library = replica(&cloud, 0);
    library
        .sync(&crate::library::SyncOptions::default())
        .await
        .unwrap();
    let covered = saved(&library).len();
    let snapshot = library.snapshot().bytes;
    write(
        "cache",
        "after-a-sync",
        library.client().raw().dump_cache().as_bytes(),
    );

    library.rename(id("book"), "renamed").unwrap();
    let made = library
        .folder(id("folder"))
        .unwrap()
        .create_folder("made")
        .id();
    library.move_to(id("book"), Parent::Folder(made)).unwrap();
    library.star(id("folder"), true).unwrap();
    library.set_last_opened_page(id("book"), 3).unwrap();
    library.trash_item(id("folder")).unwrap();
    library
        .add_stroke(&doc, PageId::named("p0"), layer, None, stroke(5.0))
        .await
        .unwrap();
    let added = library
        .document(doc)
        .unwrap()
        .add_page(crate::files::PagePosition::End)
        .await
        .unwrap()
        .id()
        .expect("a notebook's page has an id");
    let new_layer = library.add_layer(&doc, added, "Layer 1").await.unwrap();
    library
        .add_stroke(&doc, added, new_layer, None, stroke(6.0))
        .await
        .unwrap();
    library
        .set_content_field(doc, &crate::files::ContentField::TextScale(1.5))
        .await
        .unwrap();
    library.delete_page(doc, PageId::named("p1")).await.unwrap();
    library.add_tag(doc, "work").await.unwrap();
    library.add_tag(doc, "later").await.unwrap();
    library.remove_tag(doc, "later").await.unwrap();
    library
        .add_page_tag(doc, PageId::named("p0"), "figure")
        .await
        .unwrap();
    library
        .add_page_tag(doc, PageId::named("p0"), "draft")
        .await
        .unwrap();
    library
        .remove_page_tag(doc, PageId::named("p0"), "draft")
        .await
        .unwrap();
    let ours = library.content(doc).await.unwrap().unwrap();

    cloud.edit_content(doc.text().as_str(), |content| {
        content["textScale"] = json!(2);
        content["cPages"]["pages"][1]["template"] = register("1:9", &json!("Lined"));
    });
    let theirs: Value = serde_json::from_slice(
        &cloud
            .file(doc.text().as_str(), &format!("{doc}.content"))
            .unwrap(),
    )
    .unwrap();
    library
        .sync(&crate::library::SyncOptions::default())
        .await
        .unwrap();
    library.purge(id("folder")).unwrap();
    library
        .sync(&crate::library::SyncOptions::default())
        .await
        .unwrap();
    let log = saved(&library);

    let entries: Vec<&[u8]> = log.iter().map(Vec::as_slice).collect();
    let mut from_nothing = vec![&b""[..]];
    from_nothing.extend(&entries);
    write("restore", "log-only", &joined(&from_nothing));
    let mut from_snapshot = vec![snapshot.as_slice()];
    from_snapshot.extend(&entries[covered..]);
    write("restore", "snapshot-and-log", &joined(&from_snapshot));
    write("restore", "snapshot-only", &library.snapshot().bytes);

    let base = serde_json::to_vec(&base_content).unwrap();
    let ours = ours.to_bytes();
    let theirs = serde_json::to_vec(&theirs).unwrap();
    write("content", "notebook", &joined(&[&base, &ours, &theirs]));
    write("content", "no-base", &joined(&[b"", &ours, &theirs]));
    let folder = json!({"tags": []}).to_string();
    write(
        "content",
        "metadata-and-folder",
        &joined(&[&metadata.to_bytes(), folder.as_bytes(), folder.as_bytes()]),
    );
    // as other writers leave a document's `.content`: fields left out, null, or `1.0`
    let sparse = json!({
        "extraMetadata": null,
        "lastOpenedPage": 0.0,
        "lineHeight": -1.0,
        "margins": 125,
        "pageCount": 1.0,
        "textScale": 1,
        "transform": {"m11": 1},
    })
    .to_string();
    write(
        "content",
        "sparse-document",
        &joined(&[sparse.as_bytes(), sparse.as_bytes(), sparse.as_bytes()]),
    );

    #[cfg(feature = "archive")]
    {
        let api = crate::fake::from_session(
            TestEnv::new(cloud.clone()),
            crate::fake::given_session(),
            &options(),
        );
        let item = api
            .list_refs()
            .await
            .unwrap()
            .collect::<Vec<_>>()
            .into_iter()
            .find(|item| item.id() == doc)
            .unwrap();
        let item = crate::ItemRef::assume_of(item);
        write(
            "archive",
            "notebook.zip",
            &api.document_archive(item).await.unwrap(),
        );
    }
}

/// archives the restore refuses or reads another way than the one the client writes
#[cfg(feature = "archive")]
fn archive_seeds() {
    use std::io::Write as _;
    use zip::write::SimpleFileOptions;
    use zip::{CompressionMethod, ZipWriter};

    let zipped = |files: &[(&str, &[u8])], method: CompressionMethod| {
        let mut zip = ZipWriter::new(std::io::Cursor::new(Vec::new()));
        let options = SimpleFileOptions::default().compression_method(method);
        for (name, bytes) in files {
            zip.start_file(*name, options).unwrap();
            zip.write_all(bytes).unwrap();
        }
        zip.finish().unwrap().into_inner()
    };
    let metadata =
        Metadata::new_item_at("seed", Parent::Root, ItemKind::Document, 1_000).to_bytes();
    let content = serde_json::to_vec(&notebook(&["p0"])).unwrap();
    let page = format!("old/{}.rm", PageId::named("p0"));
    let whole: [(&str, &[u8]); 3] = [
        ("old.metadata", &metadata),
        ("old.content", &content),
        (&page, b"strokes"),
    ];
    write(
        "archive",
        "deflated.zip",
        &zipped(&whole, CompressionMethod::Deflated),
    );
    write(
        "archive",
        "nested-entry.zip",
        &zipped(
            &[whole[0], whole[1], ("old/deep/er/file.bin", b"nested")],
            CompressionMethod::Stored,
        ),
    );
    write(
        "archive",
        "two-metadata.zip",
        &zipped(
            &[whole[0], ("other.metadata", &metadata), whole[1]],
            CompressionMethod::Stored,
        ),
    );
    write(
        "archive",
        "colon-name.zip",
        &zipped(
            &[("old.a:0:0\nx:0:old.pdf:0:5", b"{}"), whole[0], whole[1]],
            CompressionMethod::Stored,
        ),
    );
}

#[tokio::test]
async fn writes_the_fuzz_seeds() {
    if std::env::var_os("RMAPI_WRITE_FUZZ_SEEDS").is_none() {
        return;
    }
    #[cfg(feature = "archive")]
    archive_seeds();
    rm_seeds();
    index_seeds();
    notification_seeds();
    sync_seeds().await;
}
