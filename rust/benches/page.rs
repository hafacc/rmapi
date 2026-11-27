//! editing a page in real time, with nightly Rust's built-in benchmarks: each edit should
//! cost about the same on a page of 100 strokes as on one of 5,000
//!
//! ```sh
//! cargo +nightly bench --features bindings --bench page
//! ```

#![feature(test)]
#![expect(
    clippy::arithmetic_side_effects,
    clippy::indexing_slicing,
    unstable_features,
    clippy::unwrap_used,
    reason = "a benchmark"
)]

extern crate test;

#[expect(
    dead_code,
    unreachable_pub,
    reason = "each benchmark uses some of the shared helpers"
)]
#[path = "support.rs"]
mod support;

use rmapi::files::page::{At, Page, PageChanges, Slot, TextOffset};
use std::hint::black_box;
use support::{FirstLayer as _, Rng, points, stroke};
use test::Bencher;

const INSTALL: &str = "5c3d2e1f-0a9b-4c8d-9e7f-6a5b4c3d2e1f";

/// the page to edit as the benchmark's install
fn edit(page: &mut Page) -> rmapi::files::page::PageMut<'_> {
    static INSTALLED: std::sync::LazyLock<rmapi::files::page::InstallId> =
        std::sync::LazyLock::new(|| rmapi::files::page::InstallId::parse(INSTALL).unwrap());
    page.edit_as(*INSTALLED).unwrap()
}

/// a page of one layer holding `strokes` strokes
fn page(strokes: usize) -> Page {
    let mut page = Page::blank(rmapi::files::page::DeviceModel::Rm110);
    let mut editing = edit(&mut page);
    let mut layer = editing.drawing_layer().unwrap();
    let points = points();
    for _ in 0..strokes {
        layer.add_stroke(At::End, &stroke(&points)).unwrap();
    }
    Page::read(&page.to_bytes()).unwrap()
}

/// a page as it reads from its bytes, ready for edits
fn opened(strokes: usize) -> Page {
    let mut page = page(strokes);
    edit(&mut page);
    page
}

/// the handles of the strokes of the page's layer
fn slots(page: &Page) -> Vec<Slot> {
    page.layers()
        .flat_map(|layer| layer.strokes())
        .map(|stroke| stroke.slot())
        .collect()
}

/// a page that goes back to how it started every so many edits, so a benchmark's many
/// iterations time edits on a page of the size it names; the copy costs a thousandth of
/// a page's clone per edit
struct Kept {
    start: Page,
    page: Page,
    edits: usize,
}

impl Kept {
    fn new(page: Page) -> Self {
        Self {
            start: page.clone(),
            page,
            edits: 0,
        }
    }

    fn page(&mut self) -> &mut Page {
        self.edits += 1;
        if self.edits.is_multiple_of(1_000) {
            self.page = self.start.clone();
        }
        &mut self.page
    }
}

fn add_at_end(bencher: &mut Bencher, strokes: usize) {
    let page = opened(strokes);
    let mut kept = Kept::new(page);
    let points = points();
    bencher.iter(|| {
        black_box(
            edit(kept.page())
                .first_layer()
                .unwrap()
                .add_stroke(At::End, &stroke(&points))
                .unwrap(),
        )
    });
}

fn add_in_middle(bencher: &mut Bencher, strokes: usize) {
    let page = opened(strokes);
    let targets = slots(&page);
    let mut kept = Kept::new(page);
    let points = points();
    let mut rng = Rng(0x9e37_79b9_7f4a_7c15);
    bencher.iter(|| {
        let after = targets[rng.below(targets.len())];
        black_box(
            edit(kept.page())
                .first_layer()
                .unwrap()
                .add_stroke(At::After(after), &stroke(&points))
                .unwrap(),
        )
    });
}

#[bench]
fn add_stroke_at_end_100(bencher: &mut Bencher) {
    add_at_end(bencher, 100);
}

#[bench]
fn add_stroke_at_end_1000(bencher: &mut Bencher) {
    add_at_end(bencher, 1_000);
}

#[bench]
fn add_stroke_at_end_5000(bencher: &mut Bencher) {
    add_at_end(bencher, 5_000);
}

#[bench]
fn add_stroke_in_middle_100(bencher: &mut Bencher) {
    add_in_middle(bencher, 100);
}

#[bench]
fn add_stroke_in_middle_1000(bencher: &mut Bencher) {
    add_in_middle(bencher, 1_000);
}

#[bench]
fn add_stroke_in_middle_5000(bencher: &mut Bencher) {
    add_in_middle(bencher, 5_000);
}

/// an eraser gesture: fifty strokes drawn, then erased in one call
fn erase_gesture(bencher: &mut Bencher, strokes: usize) {
    let page = opened(strokes);
    let mut kept = Kept::new(page);
    let points = points();
    bencher.iter(|| {
        let page = kept.page();
        let drawn: Vec<Slot> = std::iter::repeat_with(|| {
            edit(page)
                .first_layer()
                .unwrap()
                .add_stroke(At::End, &stroke(&points))
                .unwrap()
        })
        .take(50)
        .collect();
        edit(page).first_layer().unwrap().erase(drawn).unwrap();
    });
}

/// the fifty strokes alone, to subtract from [`erase_gesture`]
fn draw_fifty(bencher: &mut Bencher, strokes: usize) {
    let page = opened(strokes);
    let mut kept = Kept::new(page);
    let points = points();
    bencher.iter(|| {
        let page = kept.page();
        for _ in 0..50 {
            black_box(
                edit(page)
                    .first_layer()
                    .unwrap()
                    .add_stroke(At::End, &stroke(&points))
                    .unwrap(),
            );
        }
    });
}

#[bench]
fn erase_gesture_of_50_on_100(bencher: &mut Bencher) {
    erase_gesture(bencher, 100);
}

#[bench]
fn erase_gesture_of_50_on_5000(bencher: &mut Bencher) {
    erase_gesture(bencher, 5_000);
}

#[bench]
fn draw_50_on_100(bencher: &mut Bencher) {
    draw_fifty(bencher, 100);
}

#[bench]
fn draw_50_on_5000(bencher: &mut Bencher) {
    draw_fifty(bencher, 5_000);
}

/// a stroke and the changes a screen pulls after it
fn add_and_pull(bencher: &mut Bencher, strokes: usize) {
    let page = opened(strokes);
    let mut kept = Kept::new(page);
    let points = points();
    let mut seen = kept.page.version();
    bencher.iter(|| {
        let page = kept.page();
        if page.version() != seen {
            seen = page.version();
        }
        edit(page)
            .first_layer()
            .unwrap()
            .add_stroke(At::End, &stroke(&points))
            .unwrap();
        let changes = read(page.changes_since(seen));
        seen = page.version();
        black_box(changes)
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
fn add_stroke_and_pull_changes_100(bencher: &mut Bencher) {
    add_and_pull(bencher, 100);
}

#[bench]
fn add_stroke_and_pull_changes_5000(bencher: &mut Bencher) {
    add_and_pull(bencher, 5_000);
}

/// a drawing session: a thousand strokes on an empty layer, the screen pulling the
/// changes after each
#[bench]
fn draw_session_of_1000_strokes(bencher: &mut Bencher) {
    let start = opened(0);
    let points = points();
    bencher.iter(|| {
        let mut page = start.clone();
        let mut seen = page.version();
        for _ in 0..1_000 {
            edit(&mut page)
                .first_layer()
                .unwrap()
                .add_stroke(At::End, &stroke(&points))
                .unwrap();
            black_box(page.changes_since(seen));
            seen = page.version();
        }
        page
    });
}

/// a page with `characters` characters of typed text
fn text_page(characters: usize) -> Page {
    let mut page = Page::blank(rmapi::files::page::DeviceModel::Rm110);
    let line = "the quick brown fox jumps over the lazy dog\n";
    let mut text = String::new();
    while text.len() < characters {
        text.push_str(line);
    }
    text.truncate(characters);
    edit(&mut page)
        .text()
        .or_create(rmapi::files::page::DeviceModel::Rm110)
        .unwrap()
        .insert(TextOffset::START, &text)
        .unwrap();
    let mut page = Page::read(&page.to_bytes()).unwrap();
    edit(&mut page);
    page
}

/// one keystroke at a random place: a letter typed, or one deleted
fn keystroke(page: &mut Page, rng: &mut Rng) {
    let mut editing = edit(page);
    let mut text = editing
        .text()
        .or_create(rmapi::files::page::DeviceModel::Rm110)
        .unwrap();
    let at = rng.below(text.text().end().to_raw() + 1);
    if rng.below(4) == 0 && at > 0 {
        text.erase(TextOffset::from_raw(at - 1)..TextOffset::from_raw(at))
            .unwrap();
    } else {
        text.insert(TextOffset::from_raw(at), "e").unwrap();
    }
}

fn keystrokes(bencher: &mut Bencher, characters: usize) {
    let mut kept = Kept::new(text_page(characters));
    let mut rng = Rng(0x2545_f491_4f6c_dd1d);
    bencher.iter(|| keystroke(kept.page(), &mut rng));
}

#[bench]
fn keystroke_on_500_characters(bencher: &mut Bencher) {
    keystrokes(bencher, 500);
}

#[bench]
fn keystroke_on_5000_characters(bencher: &mut Bencher) {
    keystrokes(bencher, 5_000);
}

/// typing at one place, as a person does: each letter right after the last
#[bench]
fn typing_in_the_middle_of_5000_characters(bencher: &mut Bencher) {
    let mut kept = Kept::new(text_page(5_000));
    let mut at = 2_500;
    bencher.iter(|| {
        let page = kept.page();
        let mut editing = edit(page);
        let mut text = editing
            .text()
            .or_create(rmapi::files::page::DeviceModel::Rm110)
            .unwrap();
        if text.text().end().to_raw() == 5_000 {
            at = 2_500;
        }
        text.insert(TextOffset::from_raw(at), "e").unwrap();
        at += 1;
    });
}

#[bench]
fn ten_thousand_random_keystrokes_on_5000_characters(bencher: &mut Bencher) {
    let start = text_page(5_000);
    bencher.iter(|| {
        let mut page = start.clone();
        let mut rng = Rng(0x2545_f491_4f6c_dd1d);
        for _ in 0..10_000 {
            keystroke(&mut page, &mut rng);
        }
        page
    });
}

/// a page of `characters` typed one at a time, each after the last
fn typed_page(characters: usize) -> Page {
    let mut page = Page::blank(rmapi::files::page::DeviceModel::Rm110);
    let mut editing = edit(&mut page);
    let mut text = editing
        .text()
        .or_create(rmapi::files::page::DeviceModel::Rm110)
        .unwrap();
    for at in 0..characters {
        text.insert(TextOffset::from_raw(at), "a").unwrap();
    }
    page
}

/// delete every character of a typed run from its start, one at a time
fn delete_forward(bencher: &mut Bencher, characters: usize) {
    let start = typed_page(characters);
    bencher.iter(|| {
        let mut page = start.clone();
        let mut editing = edit(&mut page);
        let mut text = editing
            .text()
            .or_create(rmapi::files::page::DeviceModel::Rm110)
            .unwrap();
        for _ in 0..characters {
            text.erase(TextOffset::START..TextOffset::from_raw(1))
                .unwrap();
        }
        page
    });
}

#[bench]
fn delete_forward_of_2500_characters(bencher: &mut Bencher) {
    delete_forward(bencher, 2_500);
}

#[bench]
fn delete_forward_of_20000_characters(bencher: &mut Bencher) {
    delete_forward(bencher, 20_000);
}

#[bench]
fn open_100(bencher: &mut Bencher) {
    let bytes = page(100).to_bytes();
    bencher.iter(|| Page::read(black_box(&bytes)).unwrap());
}

#[bench]
fn open_5000(bencher: &mut Bencher) {
    let bytes = page(5_000).to_bytes();
    bencher.iter(|| Page::read(black_box(&bytes)).unwrap());
}

#[bench]
fn to_bytes_100(bencher: &mut Bencher) {
    let page = page(100);
    bencher.iter(|| page.to_bytes());
}

#[bench]
fn to_bytes_5000(bencher: &mut Bencher) {
    let page = page(5_000);
    bencher.iter(|| page.to_bytes());
}

/// a page of `characters` characters of typed text, as read, with a letter typed in the middle
fn edited_text_page(characters: usize) -> Page {
    let mut page = text_page(characters);
    edit(&mut page)
        .text()
        .or_create(rmapi::files::page::DeviceModel::Rm110)
        .unwrap()
        .insert(TextOffset::from_raw(characters / 2), "e")
        .unwrap();
    page
}

#[bench]
fn to_bytes_of_edited_text_of_5000_characters(bencher: &mut Bencher) {
    let page = edited_text_page(5_000);
    bencher.iter(|| page.to_bytes());
}

#[bench]
fn to_bytes_of_edited_text_of_50000_characters(bencher: &mut Bencher) {
    let page = edited_text_page(50_000);
    bencher.iter(|| page.to_bytes());
}

/// merge two copies of a page of `characters` typed characters that each took 100 keystrokes
fn merge_text(bencher: &mut Bencher, characters: usize) {
    const OTHER: &str = "0d1c2b3a-4f5e-4a6b-8c7d-9e0f1a2b3c4d";
    let start = text_page(characters);
    let mut ours = start.clone();
    let mut theirs = start;
    theirs
        .edit_as(rmapi::files::page::InstallId::parse(OTHER).unwrap())
        .unwrap();
    let mut rng = Rng(0x2545_f491_4f6c_dd1d);
    for _ in 0..100 {
        keystroke(&mut ours, &mut rng);
        let mut editing = theirs
            .edit_as(rmapi::files::page::InstallId::parse(OTHER).unwrap())
            .unwrap();
        let mut text = editing
            .text()
            .or_create(rmapi::files::page::DeviceModel::Rm110)
            .unwrap();
        let at = rng.below(text.text().end().to_raw() + 1);
        text.insert(TextOffset::from_raw(at), "o").unwrap();
    }
    bencher.iter(|| {
        let mut merged = ours.clone();
        merged.merge(&theirs).unwrap();
        merged
    });
}

#[bench]
fn merge_text_of_5000_characters(bencher: &mut Bencher) {
    merge_text(bencher, 5_000);
}

#[bench]
fn merge_text_of_50000_characters(bencher: &mut Bencher) {
    merge_text(bencher, 50_000);
}

#[bench]
fn open_text_of_50000_characters(bencher: &mut Bencher) {
    let bytes = text_page(50_000).to_bytes();
    bencher.iter(|| Page::read(black_box(&bytes)).unwrap());
}

#[bench]
fn content_bounds_of_5000_strokes(bencher: &mut Bencher) {
    let page = page(5_000);
    bencher.iter(|| black_box(&page).content_bounds());
}
