//! drawing and typing on a page opened for writing in the library, with nightly Rust's built-in
//! benchmarks: each edit goes through the handle, is logged, and is saved, and should cost
//! about the same on a page of 100 strokes as on one of 5,000
//!
//! ```sh
//! cargo +nightly bench --features bindings,testing --bench open
//! ```
//!
//! An edit is never undone, so a page a benchmark keeps drawing on grows. Each benchmark
//! goes back to the page as it started every thousand edits, by opening the library again
//! from what its first sync saved, so its figure carries a thousandth of `open_page_*` for
//! its size.

#![feature(test)]
#![expect(
    clippy::arithmetic_side_effects,
    clippy::indexing_slicing,
    clippy::missing_assert_message,
    unstable_features,
    clippy::unwrap_used,
    clippy::unused_async_trait_impl,
    reason = "a benchmark"
)]

extern crate test;

#[expect(
    dead_code,
    unreachable_pub,
    reason = "an account shared with the allocation test"
)]
#[path = "../tests/support/account.rs"]
mod account;
#[expect(
    dead_code,
    unreachable_pub,
    reason = "each benchmark uses some of the shared helpers"
)]
#[path = "support.rs"]
mod support;

use account::{Account, AccountEnv, Unreachable, block_on, session_keeping};
use rmapi::ItemId;
use rmapi::files::page::{At, Page, PageChanges, Slot};
use rmapi::library::Handles as _;
use rmapi::library::{Library, OpenPage};
use rmapi::platform::{MemoryState, MemoryStore, SavedState};
use std::hint::black_box;
use std::sync::Arc;
use support::{FirstLayer as _, Rng, points, stroke};
use test::Bencher;

const TABLET: &str = "495ba59f-c943-2b5c-b455-3682f6948906";
const PAGE: &str = "0d2f1c3a-5b6e-4f70-8a91-b2c3d4e5f607";
/// how many edits a benchmark makes before it goes back to the page as it started
const EDITS: usize = 1_000;

type Held = OpenPage<Arc<Library<AccountEnv>>>;

/// a synced library holding a notebook with one page of so many strokes and a line of
/// typed text, as a device has it between launches: its saved state, and a store with the
/// page
struct Device {
    account: Account,
    held: Arc<MemoryStore<Unreachable>>,
    saved: SavedState,
    doc: ItemId,
}

impl Device {
    fn new(strokes: usize) -> Self {
        let mut page = Page::blank(rmapi::files::page::DeviceModel::Rm110);
        let mut editing = page
            .edit_as(rmapi::files::page::InstallId::parse(TABLET).unwrap())
            .unwrap();
        let mut layer = editing.drawing_layer().unwrap();
        let points = points();
        for _ in 0..strokes {
            layer.add_stroke(At::End, &stroke(&points)).unwrap();
        }
        editing
            .text()
            .or_create(rmapi::files::page::DeviceModel::Rm110)
            .unwrap()
            .insert(rmapi::files::page::TextOffset::START, "typed on the tablet")
            .unwrap();
        let (account, id) = Account::with_notebook(10, &[(PAGE, page.to_bytes())]);
        let held = Arc::new(MemoryStore::new());
        let state = Arc::new(MemoryState::new());
        let library = block_on(Library::load(
            session_keeping(&account, &held, &state),
            &rmapi::library::LibraryOptions::default(),
        ))
        .unwrap();
        block_on(library.sync(&rmapi::library::SyncOptions::default())).unwrap();
        Self {
            account,
            held,
            saved: state.saved_now(),
            doc: ItemId::parse(&id).unwrap(),
        }
    }

    /// the library as a launch brings it up, and the page held open
    fn open(&self) -> (Arc<Library<AccountEnv>>, Held) {
        let state = Arc::new(MemoryState::holding(self.saved.clone()));
        let library = block_on(Library::load(
            session_keeping(&self.account, &self.held, &state),
            &rmapi::library::LibraryOptions::default(),
        ))
        .unwrap();
        let library = Arc::new(library);
        let document = library.document(self.doc).unwrap();
        let page = block_on(document.page(rmapi::PageId::parse(PAGE).unwrap()))
            .unwrap()
            .unwrap();
        let page = block_on(page.open(rmapi::files::page::DeviceModel::Rm110)).unwrap();
        (library, page)
    }
}

/// a page held open that goes back to how it started every [`EDITS`] edits
struct Kept<'device> {
    device: &'device Device,
    library: Arc<Library<AccountEnv>>,
    page: Held,
    edits: usize,
}

impl<'device> Kept<'device> {
    fn new(device: &'device Device) -> Self {
        let (library, page) = device.open();
        Kept {
            device,
            library,
            page,
            edits: 0,
        }
    }

    fn page(&mut self) -> &mut Held {
        self.edits += 1;
        if self.edits.is_multiple_of(EDITS) {
            (self.library, self.page) = self.device.open();
        }
        &mut self.page
    }

    /// whether the next [`page`](Self::page) opens the page again, which makes new handles
    const fn reopens(&self) -> bool {
        (self.edits + 1).is_multiple_of(EDITS)
    }

    /// save the edits
    fn save(&self) {
        block_on(self.library.save()).unwrap();
    }
}

fn open_page(bencher: &mut Bencher, strokes: usize) {
    let device = Device::new(strokes);
    bencher.iter(|| black_box(device.open()));
}

#[bench]
fn open_page_100(bencher: &mut Bencher) {
    open_page(bencher, 100);
}

#[bench]
fn open_page_1000(bencher: &mut Bencher) {
    open_page(bencher, 1_000);
}

#[bench]
fn open_page_5000(bencher: &mut Bencher) {
    open_page(bencher, 5_000);
}

fn draw_at_end(bencher: &mut Bencher, strokes: usize) {
    let device = Device::new(strokes);
    let mut kept = Kept::new(&device);
    let points = points();
    bencher.iter(|| {
        let slot = kept
            .page()
            .edit()
            .unwrap()
            .first_layer()
            .unwrap()
            .add_stroke(At::End, &stroke(&points))
            .unwrap();
        black_box((slot, kept.save()))
    });
}

#[bench]
fn draw_stroke_at_end_100(bencher: &mut Bencher) {
    draw_at_end(bencher, 100);
}

#[bench]
fn draw_stroke_at_end_1000(bencher: &mut Bencher) {
    draw_at_end(bencher, 1_000);
}

#[bench]
fn draw_stroke_at_end_5000(bencher: &mut Bencher) {
    draw_at_end(bencher, 5_000);
}

fn draw_in_middle(bencher: &mut Bencher, strokes: usize) {
    let device = Device::new(strokes);
    let mut kept = Kept::new(&device);
    let handles = |page: &Held| -> Vec<Slot> {
        page.layers()
            .flat_map(|layer| layer.strokes())
            .map(|stroke| stroke.slot())
            .collect()
    };
    let mut targets = handles(&kept.page);
    let points = points();
    let mut rng = Rng(0x9e37_79b9_7f4a_7c15);
    bencher.iter(|| {
        let reopens = kept.reopens();
        let page = kept.page();
        if reopens {
            targets = handles(page);
        }
        let after = targets[rng.below(targets.len())];
        let slot = page
            .edit()
            .unwrap()
            .first_layer()
            .unwrap()
            .add_stroke(At::After(after), &stroke(&points))
            .unwrap();
        black_box((slot, kept.save()))
    });
}

#[bench]
fn draw_stroke_in_middle_100(bencher: &mut Bencher) {
    draw_in_middle(bencher, 100);
}

#[bench]
fn draw_stroke_in_middle_1000(bencher: &mut Bencher) {
    draw_in_middle(bencher, 1_000);
}

#[bench]
fn draw_stroke_in_middle_5000(bencher: &mut Bencher) {
    draw_in_middle(bencher, 5_000);
}

/// a stroke drawn and erased again: two edits and their two log entries
fn draw_and_erase(bencher: &mut Bencher, strokes: usize) {
    let device = Device::new(strokes);
    let mut kept = Kept::new(&device);
    let points = points();
    bencher.iter(|| {
        let page = kept.page();
        let slot = page
            .edit()
            .unwrap()
            .first_layer()
            .unwrap()
            .add_stroke(At::End, &stroke(&points))
            .unwrap();
        page.edit()
            .unwrap()
            .first_layer()
            .unwrap()
            .erase([slot])
            .unwrap();
        kept.save();
    });
}

#[bench]
fn draw_and_erase_stroke_100(bencher: &mut Bencher) {
    draw_and_erase(bencher, 100);
}

#[bench]
fn draw_and_erase_stroke_1000(bencher: &mut Bencher) {
    draw_and_erase(bencher, 1_000);
}

#[bench]
fn draw_and_erase_stroke_5000(bencher: &mut Bencher) {
    draw_and_erase(bencher, 5_000);
}

/// a stroke drawn, and what a screen then asks: what to draw differently
fn draw_and_read_changes(bencher: &mut Bencher, strokes: usize) {
    let device = Device::new(strokes);
    let mut kept = Kept::new(&device);
    let points = points();
    bencher.iter(|| {
        let page = kept.page();
        let seen = page.version();
        page.edit()
            .unwrap()
            .first_layer()
            .unwrap()
            .add_stroke(At::End, &stroke(&points))
            .unwrap();
        let changes = page.changes_since(seen);
        assert!(matches!(&changes, PageChanges::Delta(changes) if changes.len() == 1));
        let changes = read(changes);
        black_box((changes, kept.save()))
    });
}

/// read each change, as a screen does
fn read(changes: PageChanges<'_>) -> usize {
    match changes {
        PageChanges::Delta(delta) => delta.map(black_box).count(),
        PageChanges::Reset(reset) => reset.iter().map(black_box).count(),
    }
}

#[bench]
fn draw_stroke_and_read_what_changed_100(bencher: &mut Bencher) {
    draw_and_read_changes(bencher, 100);
}

#[bench]
fn draw_stroke_and_read_what_changed_1000(bencher: &mut Bencher) {
    draw_and_read_changes(bencher, 1_000);
}

#[bench]
fn draw_stroke_and_read_what_changed_5000(bencher: &mut Bencher) {
    draw_and_read_changes(bencher, 5_000);
}

/// one character typed at the end of the page's text
fn type_character(bencher: &mut Bencher, strokes: usize) {
    let device = Device::new(strokes);
    let mut kept = Kept::new(&device);
    bencher.iter(|| {
        {
            let mut editing = kept.page().edit().unwrap();
            let mut text = editing
                .text()
                .or_create(rmapi::files::page::DeviceModel::Rm110)
                .unwrap();
            let end = text.text().end();
            text.insert(end, "a").unwrap();
        }
        kept.save();
    });
}

#[bench]
fn type_character_100(bencher: &mut Bencher) {
    type_character(bencher, 100);
}

#[bench]
fn type_character_1000(bencher: &mut Bencher) {
    type_character(bencher, 1_000);
}

#[bench]
fn type_character_5000(bencher: &mut Bencher) {
    type_character(bencher, 5_000);
}
