//! how many blocks the everyday operations allocate, counted by the allocator

// one test per binary, since the counting allocator is the whole process's
#![cfg(all(
    feature = "library",
    feature = "page",
    feature = "native",
    feature = "testing"
))]
#![expect(
    clippy::unwrap_used,
    clippy::arithmetic_side_effects,
    clippy::unused_async_trait_impl,
    clippy::too_many_lines,
    unreachable_pub,
    dead_code,
    reason = "one test for the whole binary, over an account shared with the benchmarks"
)]

#[path = "support/account.rs"]
mod account;

use account::{Account, AccountEnv, Unreachable, block_on, session, session_keeping};
use rmapi::files::Content;
use rmapi::files::PagePosition;
use rmapi::files::page::InstallId;
use rmapi::files::page::blocks::{BlockBody, CrdtId};
use rmapi::files::page::{At, Color, DeviceModel, EncodedStroke, Page, Pen, PointBytes};
use rmapi::library::Handles as _;
use rmapi::library::Place as _;
use rmapi::library::{Library, LibraryOptions};
use rmapi::platform::native::FileStore;
use rmapi::platform::{MemoryState, MemoryStore, Platform as _, Store as _};
use rmapi::{FileHash, ItemId, PageId};
use std::collections::HashSet;
use std::sync::Arc;

#[global_allocator]
static ALLOCATOR: dhat::Alloc = dhat::Alloc;

const ITEMS: usize = 5_000;
const STROKES: usize = 5_000;
const ADDS: usize = 100;
const PAGES: usize = 500;
const TABLET: &str = "495ba59f-c943-2b5c-b455-3682f6948906";
const OURS: &str = "0f1e2d3c-4b5a-4968-8778-695a4b3c2d1e";
const THEIRS: &str = "1a2b3c4d-5e6f-4a7b-8c9d-0e1f2a3b4c5d";
const PAGE: &str = "0d2f1c3a-5b6e-4f70-8a91-b2c3d4e5f607";

/// the blocks `run` allocated
fn blocks<T>(run: impl FnOnce() -> T) -> (T, u64) {
    let before = dhat::HeapStats::get().total_blocks;
    let value = run();
    (value, dhat::HeapStats::get().total_blocks - before)
}

/// the blocks and bytes `run` allocated
fn cost<T>(run: impl FnOnce() -> T) -> (T, u64, u64) {
    let before = dhat::HeapStats::get();
    let value = run();
    let after = dhat::HeapStats::get();
    (
        value,
        after.total_blocks - before.total_blocks,
        after.total_bytes - before.total_bytes,
    )
}

/// a hundred packed points
fn points() -> Vec<u8> {
    let mut out = Vec::with_capacity(100 * 14);
    for step in 0..100u16 {
        let along = f32::from(step);
        out.extend_from_slice(&(100.0 + along).to_le_bytes());
        out.extend_from_slice(&(200.0 + along / 10.0).to_le_bytes());
        out.extend_from_slice(&40u16.to_le_bytes());
        out.extend_from_slice(&16u16.to_le_bytes());
        out.extend_from_slice(&[128, 204]);
    }
    out
}

const fn stroke(points: &[u8]) -> EncodedStroke<'_> {
    EncodedStroke::new(
        Pen::Fineliner2,
        Color::Black,
        PointBytes::packed(points).unwrap(),
    )
}

/// the bytes of a page of one layer and `strokes` strokes
fn drawn_page(strokes: usize) -> Vec<u8> {
    let mut page = Page::blank(DeviceModel::Rm110);
    let mut edit = page.edit_as(InstallId::parse(TABLET).unwrap()).unwrap();
    let mut layer = edit.drawing_layer().unwrap();
    let points = points();
    for _ in 0..strokes {
        layer.add_stroke(At::End, &stroke(&points)).unwrap();
    }
    page.to_bytes()
}

/// a library after its first sync with `account`, with the sync's blocks
fn synced(account: &Account) -> (Library<AccountEnv>, u64) {
    let library = block_on(Library::load(session(account), &LibraryOptions::default())).unwrap();
    let (_, first) = blocks(|| {
        block_on(library.sync(&rmapi::library::SyncOptions { join_running: true })).unwrap()
    });
    (library, first)
}

/// a synced library over an account with one notebook whose page has `strokes` strokes
fn device(strokes: usize) -> (Library<AccountEnv>, ItemId) {
    let (account, id) = Account::with_notebook(10, &[(PAGE, drawn_page(strokes))]);
    let held: Arc<MemoryStore<Unreachable>> = Arc::new(MemoryStore::new());
    let state: Arc<MemoryState<Unreachable>> = Arc::new(MemoryState::new());
    let library = block_on(Library::load(
        session_keeping(&account, &held, &state),
        &LibraryOptions::default(),
    ))
    .unwrap();
    block_on(library.sync(&rmapi::library::SyncOptions::default())).unwrap();
    (library, ItemId::parse(&id).unwrap())
}

#[test]
fn everyday_operations_allocate_no_more_blocks_than_they_did() {
    let _profiler = dhat::Profiler::builder().testing().build();

    let account = Account::seeded(ITEMS);
    let client = session(&account);
    let (listed, list) = blocks(|| block_on(client.list_items()).unwrap());
    assert_eq!(listed.items().len(), ITEMS);
    drop(listed);
    drop(client);

    let (library, first) = synced(&account);
    block_on(library.sync(&rmapi::library::SyncOptions::default())).unwrap();
    let (_, idle) =
        blocks(|| block_on(library.sync(&rmapi::library::SyncOptions::default())).unwrap());
    let state = library.client().platform().state().saved_now();
    let snapshot_len = state.snapshot().map_or(0, rmapi::Bytes::len);
    assert!(
        state.records().is_empty(),
        "the first sync's log is long enough to be replaced with a snapshot"
    );
    let state = Arc::new(MemoryState::holding(state));
    let held: Arc<MemoryStore<Unreachable>> = Arc::new(MemoryStore::new());
    let (loaded, load, load_bytes) = cost(|| {
        block_on(Library::load(
            session_keeping(&account, &held, &state),
            &LibraryOptions::default(),
        ))
        .unwrap()
    });
    assert_eq!(loaded.entries().len(), ITEMS);
    drop((state, loaded));
    let directory = std::env::temp_dir().join(format!("rmapi-counts-{}", std::process::id()));
    std::fs::create_dir_all(&directory).unwrap();
    let ((), prune, prune_bytes) = cost(|| block_on(library.prune_store()).unwrap());
    let kept: HashSet<FileHash> = (0..30_000u32)
        .map(|number| FileHash::of(&number.to_le_bytes()))
        .collect();
    let swept = FileStore::new(directory.join("blobs"));
    let ((), sweep, sweep_bytes) = cost(|| block_on(swept.retain(&kept)).unwrap());
    let (walked, walk) = blocks(|| {
        let every = library.entries();
        let named: usize = every.iter().map(|entry| entry.name().len()).sum();
        let reached = library.root().children().count();
        (every.len(), named, reached)
    });
    assert_eq!(walked.0, ITEMS);
    drop(library);
    std::fs::remove_dir_all(&directory).unwrap();

    let page = PageId::parse(PAGE).unwrap();
    let (library, document) = device(STROKES);
    let tablet = DeviceModel::Rm110;
    let document = library.document(document).unwrap();
    let page = block_on(document.page(page)).unwrap().unwrap();
    let (opened, open) = blocks(|| block_on(page.open(tablet)).unwrap());
    block_on(opened.close()).unwrap();

    let mut opened = block_on(page.open(tablet)).unwrap();
    let points = points();
    let draw = |opened: &mut rmapi::library::OpenPage<&Library<AccountEnv>>| {
        opened
            .edit()
            .unwrap()
            .drawing_layer()
            .unwrap()
            .add_stroke(At::End, &stroke(&points))
            .unwrap();
    };
    draw(&mut opened);
    block_on(library.save()).unwrap();
    let ((), drawn) = blocks(|| draw(&mut opened));
    let ((), saved) = blocks(|| block_on(library.save()).unwrap());
    let ((), close, close_bytes) = cost(|| block_on(opened.close()).unwrap());

    let (_, first_add, _) = cost(|| block_on(document.add_page(PagePosition::End)).unwrap());
    let ((), adds, adds_bytes) = cost(|| {
        for _ in 1..ADDS {
            block_on(document.add_page(PagePosition::End)).unwrap();
        }
    });
    assert_eq!(block_on(document.pages()).unwrap().len(), ADDS + 1);

    let listed: Vec<String> = (0..PAGES)
        .map(|number| {
            format!(
                r#"{{"id":"0d2f1c3a-5b6e-4f70-8a91-{number:012x}","idx":{{"timestamp":"1:{number}","value":"b{number:04}"}},"template":{{"timestamp":"1:{number}","value":"Blank"}}}}"#
            )
        })
        .collect();
    let long = format!(
        r#"{{"coverPageNumber":-1,"documentMetadata":{{}},"extraMetadata":{{}},"fileType":"notebook","fontName":"","lineHeight":-1,"orientation":"portrait","pageCount":{PAGES},"textAlignment":"justify","textScale":1,"cPages":{{"lastOpened":{{"timestamp":"1:1","value":""}},"original":{{"timestamp":"0:0","value":-1}},"pages":[{}],"uuids":[{{"first":"{TABLET}","second":1}}]}}}}"#,
        listed.join(",")
    );
    let (content, parse, _) = cost(|| {
        Content::parse(
            long.as_bytes(),
            rmapi::ItemKind::Document,
            0,
            rmapi::files::PageIdSeed::random(),
        )
        .unwrap()
    });
    let pages = content.as_document().unwrap().page_order().count();
    assert_eq!(pages, PAGES);
    drop((content, listed, long));

    let base = drawn_page(STROKES);
    let diverged = |install: &str| {
        let mut copy = Page::read(&base).unwrap();
        let mut edit = copy.edit_as(InstallId::parse(install).unwrap()).unwrap();
        let mut layer = edit.drawing_layer().unwrap();
        layer.add_stroke(At::End, &stroke(&points)).unwrap();
        copy
    };
    let (ours, theirs) = (diverged(OURS), diverged(THEIRS));
    let (merged, merge, merge_bytes) = cost(|| {
        let mut merged = ours.clone();
        merged.merge(&theirs).unwrap();
        merged
    });
    assert_eq!(
        merged.layers().next().unwrap().strokes().count(),
        STROKES + 2
    );
    drop((ours, theirs, merged));

    // a tablet gives each stroke an id for its time, which the strokes drawn here lack
    let mut timed = Page::read(&base).unwrap().to_blocks();
    for (block, counter) in timed.blocks.iter_mut().zip(1_000_000..) {
        if let BlockBody::Stroke(item) = &mut block.body
            && let Some(stroke) = &mut item.item.value
        {
            stroke.timestamp_id = Some(CrdtId::new(1, counter));
        }
    }
    let timed = timed.to_bytes();
    let (read, timed_read, _) = cost(|| Page::read(&timed).unwrap());
    assert!(!read.is_read_only());
    drop(read);

    let mut drawing = Page::read(&base).unwrap();
    let first_stroke = drawing
        .layers()
        .next()
        .unwrap()
        .strokes()
        .next()
        .unwrap()
        .slot();
    let mut edit = drawing.edit_as(InstallId::parse(TABLET).unwrap()).unwrap();
    let mut layer = edit.drawing_layer().unwrap();
    let ((), erase, erase_bytes) = cost(|| layer.erase([first_stroke]).unwrap());

    eprintln!(
        "blocks: list {list}, first sync {first}, idle sync {idle}, walk {walk}, open page {open}, one stroke {drawn}, saving it {saved}"
    );
    eprintln!(
        "merge {merge} blocks {merge_bytes} bytes; close {close} blocks {close_bytes} bytes; first added page {first_add} blocks, the next {} pages {adds} blocks {adds_bytes} bytes; erase {erase} blocks {erase_bytes} bytes; a snapshot {snapshot_len} long",
        ADDS - 1
    );
    eprintln!(
        "prune {prune} blocks {prune_bytes} bytes; sweep {sweep} blocks {sweep_bytes} bytes; read a page with stroke time ids {timed_read} blocks"
    );
    eprintln!("parse a .content of {PAGES} pages {parse} blocks");
    eprintln!("load {load} blocks {load_bytes} bytes");
    // measured: 145,619 to list, 192,737 for a first sync, 48 for an idle sync, 2 to walk
    // the library, 3,246 to open the page, 7 a stroke, 23 to save it, 52 and 7.3 MB to
    // close the page, 37,400 and 93 MB to merge two copies of it, 57,242 and 10 MB to add
    // 99 pages to a notebook one at a time, 5 and 600 bytes to erase a stroke, 77,482 and
    // 30 MB to load a snapshot, 36 to prune the store, 32 to sweep a store keeping 30,000
    // blobs, 4,048 to read the page when a tablet stamped its strokes, and 1,012 to parse a
    // `.content` of 500 pages, two a page
    assert!(
        list < 155_000,
        "listing {ITEMS} items allocated {list} blocks"
    );
    assert!(
        first < 200_000,
        "a first sync of {ITEMS} items allocated {first} blocks"
    );
    assert!(idle < 100, "an idle sync allocated {idle} blocks");
    assert!(
        walk < 10,
        "reading every item of a library of {ITEMS} allocated {walk} blocks"
    );
    assert!(
        open < 5_000,
        "opening a page of {STROKES} strokes allocated {open} blocks"
    );
    assert!(drawn < 10, "one stroke allocated {drawn} blocks");
    assert!(saved < 30, "saving one stroke allocated {saved} blocks");
    assert!(
        close < 200 && close_bytes < 10_000_000,
        "closing an edited page of {STROKES} strokes allocated {close} blocks and {close_bytes} bytes"
    );
    assert!(
        erase < 10 && erase_bytes < 2_000,
        "erasing one stroke of {STROKES} allocated {erase} blocks and {erase_bytes} bytes"
    );
    assert!(
        prune < 200 && sweep < 200,
        "pruning the store allocated {prune} blocks, and sweeping one {sweep}"
    );
    assert!(
        timed_read < 5_000,
        "reading a page of {STROKES} strokes with time ids allocated {timed_read} blocks"
    );
    assert!(
        parse < 1_500,
        "parsing a .content of {PAGES} pages allocated {parse} blocks"
    );
    assert!(
        load < 90_000 && load_bytes < 36_000_000,
        "loading a snapshot of {ITEMS} items allocated {load} blocks and {load_bytes} bytes"
    );
    assert!(
        adds < 80_000 && adds_bytes < 16_000_000,
        "adding {} pages one at a time allocated {adds} blocks and {adds_bytes} bytes",
        ADDS - 1
    );
    assert!(
        merge < 45_000 && merge_bytes < 110_000_000,
        "merging two pages of {STROKES} strokes allocated {merge} blocks and {merge_bytes} bytes"
    );
}
