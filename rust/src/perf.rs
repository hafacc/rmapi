//! timed runs, ignored by default, that fail when doubling the input much more than doubles
//! the time

#![cfg(feature = "library")]

use crate::entities::InstallId;
use crate::entities::{ItemId, PageId, Parent};
use crate::fake::{FakeCloud, TestEnv, id, options};
use crate::files::page::At;
use crate::files::page::blocks::CrdtId;
use crate::files::page::blocks::{Block, BlockBody, SceneItem, SequenceItem};
use crate::files::page::blocks::{BlocksPage, Stroke};
use crate::files::page::blocks::{PackedPoint, Points};
use crate::files::page::tests::{drawn as drawn_on, edited as edited_as};
use crate::files::page::{Color, Pen, merge_pages};
use crate::library::Handles as _;
use crate::library::Library;
use crate::test_support::block_on;
use std::path::Path;
use std::time::{Duration, Instant};

const TABLET: &str = "495ba59f-c943-2b5c-b455-3682f6948906";
const INSTALL: &str = "5c3d2e1f-0a9b-4c8d-9e7f-6a5b4c3d2e1f";

fn timed<T>(label: &str, run: impl FnOnce() -> T) -> (T, Duration) {
    let start = Instant::now();
    let value = run();
    let took = start.elapsed();
    eprintln!("{label}: {took:?}");
    (value, took)
}

/// fail when `large`, at four times the input, took more than `bound` times `small`
fn scales(label: &str, small: Duration, large: Duration, bound: f64) {
    let ratio = large.as_secs_f64() / small.as_secs_f64().max(1e-9);
    eprintln!("{label}: four times the input took {ratio:.1} times as long");
    assert!(ratio < bound, "{label} grows too fast: {ratio:.1}");
}

fn stroke(start_x: f32) -> Stroke {
    Stroke {
        pen: Pen::from_code(17),
        color: Color::from_code(0),
        thickness_scale: 2.0,
        starting_length: 0.0,
        points: Points::Packed(
            (0..20u8)
                .map(|step| PackedPoint {
                    x: start_x + f32::from(step),
                    y: 1.0,
                    speed: 40,
                    width: 16,
                    direction: 128,
                    pressure: 204,
                })
                .collect(),
        ),
        timestamp_id: Some(CrdtId::new(0, 1)),
        move_id: None,
        color_rgba: None,
    }
}

/// a page with one layer
fn layered() -> (BlocksPage, CrdtId) {
    let mut page =
        BlocksPage::read(format!("{:43}", "reMarkable .lines file, version=6").as_bytes())
            .expect("blank");
    let layer = edited_as(&mut page, TABLET, |edit| {
        edit.add_layer("Layer 1").expect("a layer").node()
    });
    (page, layer)
}

/// a page of `count` strokes built as blocks, with every third erased
fn drawn(count: u64) -> BlocksPage {
    let (mut page, layer) = layered();
    let mut left = CrdtId::END;
    for counter in 0..count {
        let item_id = CrdtId::new(1, 1_000 + counter);
        let erased = counter % 3 == 2;
        let start_x = f32::from(u16::try_from(counter % 1_000).expect("small"));
        page.blocks.push(Block {
            reserved: 0,
            min_version: 2,
            current_version: 2,
            body: BlockBody::Stroke(SceneItem {
                parent_id: layer,
                item: SequenceItem {
                    item_id,
                    left_id: left,
                    right_id: CrdtId::END,
                    deleted_length: u32::from(erased),
                    value: (!erased).then(|| stroke(start_x)),
                },
            }),
            tail: Vec::new(),
        });
        left = item_id;
    }
    page
}

fn private_pages() -> Vec<(u64, std::path::PathBuf)> {
    let root = Path::new(concat!(
        env!("CARGO_MANIFEST_DIR"),
        "/../testdata/private/pages"
    ));
    let mut pages: Vec<(u64, std::path::PathBuf)> = std::fs::read_dir(root)
        .into_iter()
        .flatten()
        .flatten()
        .flat_map(|document| std::fs::read_dir(document.path()).into_iter().flatten())
        .flatten()
        .map(|page| page.path())
        .filter(|path| path.extension().is_some_and(|extension| extension == "rm"))
        .filter_map(|path| Some((std::fs::metadata(&path).ok()?.len(), path)))
        .collect();
    pages.sort();
    pages
}

#[test]
#[ignore = "timing; run in release"]
fn the_largest_real_pages() {
    let pages = private_pages();
    if pages.is_empty() {
        eprintln!("note: no private pages; timing the largest real pages is skipped");
        return;
    }
    let ((), all) = timed("read and resolve all real pages", || {
        for (_, path) in &pages {
            let bytes = std::fs::read(path).expect("a page");
            if let Ok(page) = BlocksPage::read(&bytes) {
                page.resolve().expect("resolves");
            }
        }
    });
    eprintln!(
        "{} pages, {:?} each",
        pages.len(),
        all / u32::try_from(pages.len()).expect("few")
    );
    for (size, path) in pages.iter().rev().take(3) {
        let bytes = std::fs::read(path).expect("a page");
        eprintln!("page of {size} bytes");
        let (page, read) = timed("  read", || BlocksPage::read(&bytes).expect("reads"));
        let (_, resolved) = timed("  resolve", || {
            page.resolve().expect("resolves").strokes().count()
        });
        timed("  write", || page.to_bytes());
        let (_, merged) = timed("  merge with itself", || {
            merge_pages(&bytes, &bytes).expect("merges")
        });
        let mut changed = page;
        timed("  add a stroke as a new install", || {
            let layer = changed
                .resolve()
                .ok()
                .and_then(|scene| scene.layers().next().map(|layer| layer.id));
            if let Some(layer) = layer {
                edited_as(&mut changed, INSTALL, |edit| {
                    drawn_on(edit, layer, At::End, &stroke(1.0))
                });
            }
        });
        for took in [read, resolved, merged] {
            assert!(
                took < Duration::from_millis(250),
                "a real page took {took:?}"
            );
        }
    }
}

#[test]
#[ignore = "timing; run in release"]
fn resolving_and_merging_grow_no_faster_than_n_log_n() {
    let small = drawn(5_000);
    let large = drawn(20_000);
    let (_, resolve_small) = timed("resolve 5k strokes", || {
        small.resolve().expect("resolves").strokes().count()
    });
    let (_, resolve_large) = timed("resolve 20k strokes", || {
        large.resolve().expect("resolves").strokes().count()
    });
    scales("resolving", resolve_small, resolve_large, 8.0);
    let (small_bytes, large_bytes) = (small.to_bytes(), large.to_bytes());
    let (_, read_small) = timed("read 5k strokes", || {
        BlocksPage::read(&small_bytes).expect("reads")
    });
    let (_, read_large) = timed("read 20k strokes", || {
        BlocksPage::read(&large_bytes).expect("reads")
    });
    scales("reading", read_small, read_large, 8.0);
    let (_, merge_small) = timed("merge 5k strokes", || {
        merge_pages(&small_bytes, &small_bytes).expect("merges")
    });
    let (_, merge_large) = timed("merge 20k strokes", || {
        merge_pages(&large_bytes, &large_bytes).expect("merges")
    });
    scales("merging", merge_small, merge_large, 8.0);
}

/// one stroke on a full page must stay quick
#[test]
#[ignore = "timing; run in release"]
fn one_stroke_on_a_full_page_stays_quick() {
    for count in [5_000, 20_000] {
        let mut page = drawn(count);
        let layer = page
            .resolve()
            .expect("resolves")
            .layers()
            .next()
            .expect("a layer")
            .id;
        let ((), took) = timed(&format!("one stroke on {count}"), || {
            edited_as(&mut page, INSTALL, |edit| {
                drawn_on(edit, layer, At::End, &stroke(1.0))
            });
        });
        assert!(
            took < Duration::from_millis(500),
            "one stroke took {took:?}"
        );
    }
}

fn load_library(cloud: &FakeCloud, snapshot: Option<&[u8]>, log: &[Vec<u8>]) -> Library<TestEnv> {
    let client = crate::fake::from_session(
        TestEnv::wide(cloud.clone(), 7),
        crate::fake::given_session(),
        &options(),
    );
    client.raw().set_install(InstallId::named("perf"));
    let saved = crate::platform::SavedState::new(
        snapshot.map(bytes::Bytes::copy_from_slice),
        log.iter()
            .map(|entry| bytes::Bytes::copy_from_slice(entry))
            .collect(),
    );
    Library::load_saved(client, &saved, &crate::library::LibraryOptions::default()).expect("opens")
}

/// an account of `count` items, a tenth of them folders
fn seeded(count: usize) -> (FakeCloud, Vec<ItemId>) {
    let cloud = FakeCloud::default();
    let mut ids = Vec::with_capacity(count);
    for number in 0..count {
        let item = id(&format!("item {number}"));
        if number % 10 == 0 {
            cloud.insert_item(
                item.text().as_str(),
                &format!("folder {number}"),
                Parent::Root,
            );
        } else {
            cloud.insert_document(item.text().as_str(), &format!("document {number}"), b"pdf");
        }
        ids.push(item);
    }
    (cloud, ids)
}

#[test]
#[ignore = "timing; run in release"]
fn a_library_of_1400_items() {
    let (small_cloud, _) = seeded(350);
    let (cloud, ids) = seeded(1_400);
    let api = crate::fake::from_session(
        TestEnv::new(cloud.clone()),
        crate::fake::given_session(),
        &options(),
    );
    timed("list 1400 items", || {
        block_on(api.list_refs()).expect("lists")
    });
    let (_, small) = timed("first sync of 350 items", || {
        block_on(
            load_library(&small_cloud, None, &[]).sync(&crate::library::SyncOptions::default()),
        )
        .expect("syncs")
    });
    let fresh = load_library(&cloud, None, &[]);
    let (_, large) = timed("first sync of 1400 items", || {
        block_on(fresh.sync(&crate::library::SyncOptions::default())).expect("syncs")
    });
    // items are shown in batches that grow with the library, so a first sync is linear
    let ratio = large.as_secs_f64() / small.as_secs_f64().max(1e-9);
    eprintln!("a first sync: four times the input took {ratio:.1} times as long");
    assert!(ratio < 8.0, "a first sync grows too fast: {ratio:.1}");
    assert!(
        large < Duration::from_secs(3),
        "a first sync took {large:?}"
    );
    let (_, idle) = timed("an idle sync of 1400 items", || {
        block_on(fresh.sync(&crate::library::SyncOptions::default())).expect("syncs")
    });
    assert!(
        idle < Duration::from_millis(100),
        "an idle sync took {idle:?}"
    );
    for item in ids.iter().take(100) {
        fresh.rename(*item, "renamed").unwrap();
    }
    timed("send 100 renames among 1400 items", || {
        block_on(fresh.sync(&crate::library::SyncOptions::default())).expect("syncs")
    });
    let (snapshot, _) = timed("snapshot 1400 items", || fresh.snapshot().bytes);
    eprintln!("the snapshot is {} bytes", snapshot.len());
    timed("open 1400 items from a snapshot", || {
        load_library(&cloud, Some(&snapshot), &[])
    });
}

/// the log of `count` edits to a synced library of `items` items, and its snapshot
fn edited(items: usize, count: usize) -> (FakeCloud, Vec<u8>, Vec<Vec<u8>>) {
    let (cloud, ids) = seeded(items);
    let library = load_library(&cloud, None, &[]);
    block_on(library.sync(&crate::library::SyncOptions::default())).expect("syncs");
    crate::library::tests::save_now(&library);
    let snapshot = library.snapshot().bytes;
    let folders: Vec<&ItemId> = ids.iter().step_by(10).collect();
    for number in 0..count {
        let item = &ids[number % ids.len()];
        match number % 4 {
            0 => {
                library.rename(*item, &format!("name {number}")).unwrap();
            }
            1 => {
                library.star(*item, number % 8 == 1).unwrap();
            }
            2 => {
                library
                    .move_to(*item, Parent::Folder(*folders[number % folders.len()]))
                    .unwrap();
            }
            _ => {
                library
                    .set_last_opened_page(*item, u32::try_from(number % 50).expect("small"))
                    .unwrap();
            }
        }
    }
    let log = crate::library::tests::save_new(&library)
        .iter()
        .map(|entry| entry.to_vec())
        .collect();
    (cloud, snapshot, log)
}

#[test]
#[ignore = "timing; run in release"]
fn replaying_a_log_of_10k_edits() {
    let (small_cloud, small_snapshot, small_log) = edited(100, 2_500);
    let (cloud, snapshot, log) = edited(100, 10_000);
    eprintln!(
        "10k entries, {} bytes",
        log.iter().map(Vec::len).sum::<usize>()
    );
    let (_, small) = timed("replay 2.5k edits", || {
        load_library(&small_cloud, Some(&small_snapshot), &small_log)
    });
    let (reopened, large) = timed("replay 10k edits", || {
        load_library(&cloud, Some(&snapshot), &log)
    });
    scales("replaying", small, large, 8.0);
    assert_eq!(reopened.unsent(), 10_000);
    timed("sync 10k queued edits", || {
        block_on(reopened.sync(&crate::library::SyncOptions::default())).expect("syncs")
    });
    assert_eq!(reopened.unsent(), 0);

    // every replayed edit re-derives the library, so a long log over a big one costs both
    let (cloud, snapshot, log) = edited(1_400, 10_000);
    let (_, over_many) = timed("replay 10k edits over 1400 items", || {
        load_library(&cloud, Some(&snapshot), &log)
    });
    assert!(
        over_many < Duration::from_secs(2),
        "replaying took {over_many:?}"
    );
}

/// drawing n strokes offline may cost n², and no more
#[test]
#[ignore = "timing; run in release"]
fn drawing_offline_through_the_library() {
    fn draw(count: usize) -> Duration {
        let cloud = FakeCloud::default();
        let (page, layer) = layered();
        let doc = id("notebook");
        let metadata = crate::files::Metadata::new_item_at(
            "notebook",
            Parent::Root,
            crate::entities::ItemKind::Document,
            1_000,
        );
        let content = serde_json::json!({
            "coverPageNumber": -1,
            "documentMetadata": {},
            "extraMetadata": {},
            "fontName": "",
            "lineHeight": -1,
            "orientation": "portrait",
            "pageCount": 1,
            "textAlignment": "justify",
            "textScale": 1,
            "fileType": "notebook",
            "cPages": {
                "lastOpened": {"timestamp": "1:1", "value": "p0"},
                "original": {"timestamp": "0:0", "value": -1},
                "pages": [{"id": PageId::named("p0"), "idx": {"timestamp": "1:2", "value": "ba"}}],
                "uuids": [{"first": TABLET, "second": 1}],
            },
        });
        cloud.insert_files(
            doc.text().as_str(),
            &[
                (format!("{doc}.metadata"), metadata.to_bytes()),
                (
                    format!("{doc}.content"),
                    serde_json::to_vec(&content).expect("content"),
                ),
                (format!("{doc}/{}.rm", PageId::named("p0")), page.to_bytes()),
            ],
        );
        let library = load_library(&cloud, None, &[]);
        block_on(library.sync(&crate::library::SyncOptions::default())).expect("syncs");
        let ((), took) = timed(&format!("draw {count} strokes offline"), || {
            for number in 0..count {
                let start_x = f32::from(u16::try_from(number).expect("small"));
                block_on(library.add_stroke(
                    &doc,
                    PageId::named("p0"),
                    layer,
                    None,
                    stroke(start_x),
                ))
                .expect("draws");
            }
        });
        timed(&format!("send {count} strokes"), || {
            block_on(library.sync(&crate::library::SyncOptions::default())).expect("syncs")
        });
        took
    }
    let small = draw(100);
    let large = draw(400);
    scales("drawing offline", small, large, 24.0);
}

/// an offline edit must cost about the same in a library fifty times the size
#[test]
#[ignore = "timing; run in release"]
fn an_offline_edit_costs_the_same_in_a_small_library_and_a_large_one() {
    fn renames(items: usize) -> Duration {
        let (cloud, ids) = seeded(items);
        let library = load_library(&cloud, None, &[]);
        block_on(library.sync(&crate::library::SyncOptions::default())).expect("syncs");
        crate::library::tests::save_now(&library);
        let ((), took) = timed(&format!("1000 renames among {items} items"), || {
            for number in 0..1_000 {
                library
                    .rename(ids[number % ids.len()], &format!("name {number}"))
                    .unwrap();
                crate::library::tests::save_now(&library);
            }
        });
        took
    }
    let small = renames(100);
    let large = renames(5_000);
    let ratio = large.as_secs_f64() / small.as_secs_f64().max(1e-9);
    eprintln!("an edit: fifty times the library took {ratio:.1} times as long");
    assert!(
        ratio < 4.0,
        "an offline edit grows with the library: {ratio:.1}"
    );
}

/// an edit a screen follows must cost about the same in a larger library
#[test]
#[ignore = "timing; run in release"]
fn an_edit_a_screen_follows_costs_the_same_in_a_small_library_and_a_large_one() {
    fn renames(items: usize) -> Duration {
        let (cloud, ids) = seeded(items);
        let library = load_library(&cloud, None, &[]);
        block_on(library.sync(&crate::library::SyncOptions::default())).expect("syncs");
        crate::library::tests::save_now(&library);
        let mut held = std::collections::VecDeque::new();
        let label = format!("1000 renames among {items} items, followed by a screen");
        let ((), took) = timed(&label, || {
            for (number, item) in ids.iter().cycle().take(1_000).enumerate() {
                let seen = library.version();
                library.rename(*item, &format!("name {number}")).unwrap();
                crate::library::tests::save_now(&library);
                let delta = library.changes_since(seen).expect("one version on");
                assert_eq!(delta.changed().count(), 1);
                held.push_back(library.tree());
                if held.len() > 10 {
                    held.pop_front();
                }
            }
        });
        took
    }
    let small = renames(100);
    let large = renames(5_000);
    let ratio = large.as_secs_f64() / small.as_secs_f64().max(1e-9);
    eprintln!("a followed edit: fifty times the library took {ratio:.1} times as long");
    assert!(
        ratio < 4.0,
        "a followed edit grows with the library: {ratio:.1}"
    );
}
