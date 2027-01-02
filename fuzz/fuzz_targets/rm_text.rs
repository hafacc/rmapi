//! typed text edited by offsets, by two authors in turn, on a blank page or on a committed page
//! with text another install typed, picked by the first byte: no panic, a refused edit changes
//! nothing, and after every edit the text the page hands out is what its bytes resolve to and
//! what a page read from them hands out

#![no_main]

use libfuzzer_sys::fuzz_target;
use rmapi::files::page::blocks::BlocksPage;
use rmapi::files::page::{DeviceModel, Page, ParagraphStyle, TextEntry, TextOffset};
// linked for the clock and randomness it gives rmapi
use rmapi_fuzz as _;

const AUTHORS: [&str; 2] = [
    "1a2b3c4d-5e6f-4a7b-8c9d-0e1f2a3b4c5d",
    "5c3d2e1f-0a9b-4c8d-9e7f-6a5b4c3d2e1f",
];

/// what an edit types: one and two code units a character, newlines, and nothing
/// the committed pages with typed text the input can start from, besides a blank page
// runs by another author, split runs that state their right neighbors, erased runs and an
// empty run
const STARTS: [&[u8]; 7] = [
    include_bytes!("../../testdata/rm/typed-styles.rm"),
    include_bytes!("../../testdata/rm/tablet-formats.rm"),
    include_bytes!("../../testdata/rm/typed-width.rm"),
    include_bytes!("../../testdata/rm/merge-text-ours.rm"),
    include_bytes!("../../testdata/rm/merge-text-theirs.rm"),
    include_bytes!("../../testdata/rm/quirk-text-runs.rm"),
    include_bytes!("../../testdata/rm/every-block.rm"),
];

const TYPED: [&str; 7] = ["a", "é\n", "\n", "😀x", "hello world", "", "\n\n"];

fn check(page: &Page) {
    let bytes = page.to_bytes();
    let blocks = BlocksPage::read(&bytes).expect("a live page writes a page");
    assert!(
        blocks.to_bytes() == bytes,
        "an edited page wrote back changed"
    );
    let scene = blocks.resolve().expect("typed text resolves");
    let resolved = scene.text.expect("the page has text");
    let paragraphs: Vec<&str> = resolved
        .paragraphs
        .iter()
        .map(|paragraph| paragraph.text.as_str())
        .collect();
    let shown = page.text().expect("the page has text").to_string();
    assert_eq!(
        shown,
        paragraphs.join("\n"),
        "the text is not what resolves"
    );
    let again = Page::read(&bytes).expect("a live page writes a page");
    assert_eq!(again.text().expect("the page has text").to_string(), shown);
    assert!(again.to_bytes() == bytes, "a page read back wrote changed");
}

fuzz_target!(|data: &[u8]| {
    let Some((start, data)) = data.split_first() else {
        return;
    };
    let mut page = match STARTS.get(usize::from(*start) % (STARTS.len() + 1)) {
        Some(bytes) => Page::read(bytes).expect("a committed page reads"),
        None => Page::blank(DeviceModel::Rm110),
    };
    for author in AUTHORS {
        page.edit_as(rmapi::files::page::InstallId::parse(author).expect("a uuid"))
            .expect("a start page takes an author")
            .text()
            .or_create(DeviceModel::Rm110)
            .expect("a start page takes text");
    }
    // a few hundred edits reach every case, and checks stay quick
    for chunk in data.chunks(4).take(256) {
        let [kind, at, length, what] =
            [0, 1, 2, 3].map(|field| chunk.get(field).copied().unwrap_or(0));
        let author = AUTHORS[usize::from(kind >> 7)];
        let before = page.to_bytes();
        let mut edit = page
            .edit_as(rmapi::files::page::InstallId::parse(author).expect("a uuid"))
            .expect("an author the page has");
        let TextEntry::Occupied(mut text) = edit.text() else {
            panic!("the text went away");
        };
        // a start past the end and a range that splits a character are refused
        let start = usize::from(at) % (text.text().end().to_raw() + 2);
        let end = start + usize::from(length % 6);
        let typed = TYPED[usize::from(what) % TYPED.len()];
        let (start, end) = (TextOffset::from_raw(start), TextOffset::from_raw(end));
        let done = match kind % 6 {
            0 | 1 => text.insert(start, typed),
            2 => text.erase(start..end),
            3 => text.replace(start..end, typed),
            4 => text.insert_format(
                start,
                rmapi::files::page::InlineFormat::from_code(u32::from(what)),
            ),
            _ => text.set_paragraph_style(start, ParagraphStyle::from_code(what % 9)),
        };
        if done.is_ok() {
            check(&page);
        } else {
            assert!(page.to_bytes() == before, "a refused edit changed the page");
        }
    }
});
