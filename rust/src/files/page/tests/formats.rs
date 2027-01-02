//! bold and italic text laid out as a tablet writes it

use super::at_units;
use super::{
    author_ids, body, fixture, group_item, id, migration_info, page, page_info, read, scene_info,
    scene_tree, tablet_uuid, testdata, tree_node, typist,
};
use crate::entities::InstallId;
use crate::files::page::TextOffset;
use crate::files::page::blocks::{BlockBody, CrdtId};
use crate::files::page::wire::Writer;
use crate::files::page::{DeviceModel, InlineFormat, Page, TextError, TextFormat, merge_pages};

/// what a text run holds
#[derive(Debug, Clone, Copy)]
enum Held {
    Chars(&'static str),
    Code(u32),
    Erased,
}

/// the runs of " bold and italic." as a tablet wrote them, as `(counter, left, right, held)`
const RUNS: [(u64, u64, u64, Held); 13] = [
    (16, 0, 0, Held::Chars(" ")),
    (18, 16, 17, Held::Code(1)),
    (17, 16, 0, Held::Chars("b")),
    (20, 17, 19, Held::Chars("old")),
    (19, 17, 0, Held::Code(2)),
    (23, 19, 0, Held::Chars(" ")),
    (24, 23, 0, Held::Erased),
    (25, 24, 0, Held::Chars("and ")),
    (30, 28, 29, Held::Code(3)),
    (29, 28, 0, Held::Chars("i")),
    (32, 29, 31, Held::Chars("talic")),
    (31, 29, 0, Held::Code(4)),
    (37, 31, 0, Held::Chars(".")),
];

/// how far the tablet's counters are above those of [`RUNS`]
const TABLET_SHIFT: u64 = 86;

fn run(writer: &mut Writer, (counter, left, right, held): (u64, u64, u64, Held)) {
    let neighbor = |counter: u64| {
        if counter == 0 {
            id(0, 0)
        } else {
            id(1, counter)
        }
    };
    writer.subblock(0, |item| {
        item.tagged_id(2, id(1, counter));
        item.tagged_id(3, neighbor(left));
        item.tagged_id(4, neighbor(right));
        item.tagged_u32(5, u32::from(matches!(held, Held::Erased)));
        match held {
            Held::Chars(text) => item.subblock(6, |value| {
                value.length(text.len());
                value.u8(1);
                value.bytes(text.as_bytes());
            }),
            Held::Code(code) => item.subblock(6, |value| {
                value.length(0);
                value.u8(1);
                value.tagged_u32(2, code);
            }),
            Held::Erased => {}
        }
    });
}

/// a page whose typed text is [`RUNS`], in that order
pub(super) fn tablet_formats() -> Vec<u8> {
    let layer = id(0, 11);
    let text = body(|writer| {
        writer.tagged_id(1, id(0, 0));
        writer.subblock(2, |text| {
            text.subblock(1, |outer| {
                outer.subblock(1, |inner| {
                    inner.length(RUNS.len());
                    for held in RUNS {
                        run(inner, held);
                    }
                });
            });
            text.subblock(2, |outer| outer.subblock(1, |inner| inner.length(0)));
        });
        writer.subblock(3, |position| {
            position.f64(-468.0);
            position.f64(234.0);
        });
        writer.tagged_f32(4, 936.0);
    });
    page(&[
        (0x00, 1, migration_info()),
        (0x09, 1, author_ids(&[(&tablet_uuid(), 1)])),
        (0x0a, 1, page_info(Some(0))),
        (0x0d, 1, scene_info()),
        (0x01, 1, scene_tree(layer, CrdtId::ROOT)),
        (0x07, 1, text),
        (0x02, 1, tree_node(CrdtId::ROOT, "", false)),
        (0x02, 1, tree_node(layer, "Layer 1", false)),
        (
            0x04,
            1,
            group_item(CrdtId::ROOT, id(0, 13), id(0, 0), id(0, 0), layer),
        ),
    ])
}

/// a character or code as `(counter, left, right, held)`, where `None` is an erased character
type Element = (u64, u64, u64, Option<Result<char, u32>>);

/// every character and code of a page's typed text in file order, with counters lowered by `shift`
fn elements(bytes: &[u8], shift: u64) -> Vec<Element> {
    let lowered = |id: CrdtId| id.counter.saturating_sub(shift);
    let page = read(bytes);
    let mut out: Vec<Element> = Vec::new();
    for block in &page.blocks {
        let BlockBody::RootText(text) = &block.body else {
            continue;
        };
        for item in &text.items {
            let (first, right) = (lowered(item.item_id), lowered(item.right_id));
            let held: Vec<Option<Result<char, u32>>> = match &item.value {
                None => vec![None; item.deleted_length as usize],
                Some(run) => run.format.map_or_else(
                    || run.text.text.chars().map(|held| Some(Ok(held))).collect(),
                    |code| vec![Some(Err(code))],
                ),
            };
            for (offset, held) in (0u64..).zip(held) {
                let left = if offset == 0 {
                    lowered(item.left_id)
                } else {
                    first + offset - 1
                };
                out.push((first + offset, left, right, held));
            }
        }
    }
    out
}

const BOLD_AND_ITALIC: [(usize, InlineFormat); 4] = [
    (1, InlineFormat::BoldOn),
    (5, InlineFormat::BoldOff),
    (10, InlineFormat::ItalicOn),
    (16, InlineFormat::ItalicOff),
];

#[test]
fn text_a_tablet_made_bold_and_italic_reads_in_the_order_its_file_lists() {
    let bytes = tablet_formats();
    let text = read(&bytes).resolve().unwrap().text.unwrap();
    assert_eq!(text.paragraphs.len(), 1);
    assert_eq!(text.paragraphs[0].text, " bold and italic.");
    assert_eq!(
        text.paragraphs[0].formats,
        BOLD_AND_ITALIC.map(|(offset, format)| (offset, format.code()))
    );

    let page = Page::read(&bytes).unwrap();
    assert_eq!(page.to_bytes(), bytes);
    let shown = page.text().unwrap();
    assert_eq!(shown.to_string(), " bold and italic.");
    assert!(shown.formats().map(at_units).eq(BOLD_AND_ITALIC));
}

/// the tablet's own page, which only the main checkout keeps
#[test]
fn the_committed_page_has_the_runs_of_the_page_a_tablet_typed() {
    let path = testdata().join("private/pages/typed-formats.rm");
    let Ok(bytes) = std::fs::read(&path) else {
        eprintln!(
            "note: {} is absent; the tablet's format codes are not compared",
            path.display()
        );
        return;
    };
    let ours = elements(&tablet_formats(), 0);
    let whole = elements(&bytes, 0);
    let start = whole
        .iter()
        .position(|(counter, ..)| *counter == 16 + TABLET_SHIFT)
        .unwrap();
    let tablet = elements(&bytes, TABLET_SHIFT);
    // the tablet's first space goes after an erased character
    assert_eq!(tablet[start].3, ours[0].3);
    assert_eq!(tablet[start + 1..], ours[1..]);

    let text = read(&bytes).resolve().unwrap().text.unwrap();
    let last = text.paragraphs.last().unwrap();
    assert!(last.text.ends_with(" bold and italic."), "{last:?}");
    let before = last.text.chars().count() - " bold and italic.".chars().count();
    assert_eq!(
        last.formats,
        BOLD_AND_ITALIC.map(|(offset, format)| (before + offset, format.code()))
    );
}

/// a blank page with typed text that holds one space, as `typist` left it
fn one_space() -> Page {
    let mut page = Page::blank(DeviceModel::Rm110);
    let mut edit = page.edit_as(typist()).unwrap();
    let mut text = edit.text().or_create(DeviceModel::Rm110).unwrap();
    text.insert(TextOffset::from_units(0), " ").unwrap();
    page
}

/// the id of the first run of a page's typed text
fn first_run(page: &Page) -> CrdtId {
    page.to_blocks()
        .blocks
        .iter()
        .find_map(|block| match &block.body {
            BlockBody::RootText(text) => Some(text.items.first()?.item_id),
            _ => None,
        })
        .unwrap()
}

/// how far the counters of a page made by [`one_space`] are above those of [`RUNS`]
fn shift_of(page: &Page) -> u64 {
    first_run(page).counter - 16
}

/// the page a tablet left after " bold and italic." was typed, typed here the same way
fn typed_as_the_tablet_did() -> Page {
    let mut page = one_space();
    let mut edit = page.edit_as(typist()).unwrap();
    let mut text = edit.text().or_create(DeviceModel::Rm110).unwrap();
    text.insert_formatted(TextOffset::from_units(1), "bold", TextFormat::Bold)
        .unwrap();
    text.insert(TextOffset::from_units(5), " ").unwrap();
    text.insert(TextOffset::from_units(6), "x").unwrap();
    text.erase(TextOffset::from_units(6)..TextOffset::from_units(7))
        .unwrap();
    text.insert(TextOffset::from_units(6), "and ").unwrap();
    text.insert_formatted(TextOffset::from_units(10), "italic", TextFormat::Italic)
        .unwrap();
    text.insert(TextOffset::from_units(16), ".").unwrap();
    page
}

/// what [`typed_as_the_tablet_did`] wrote, in its order
fn written_as_the_tablet_did() -> Vec<Element> {
    let page = typed_as_the_tablet_did();
    elements(&page.to_bytes(), shift_of(&page))
}

#[test]
fn a_bold_and_an_italic_word_are_written_as_a_tablet_writes_them() {
    let page = typed_as_the_tablet_did();
    let shown = page.text().unwrap();
    assert_eq!(shown.to_string(), " bold and italic.");
    assert!(shown.formats().map(at_units).eq(BOLD_AND_ITALIC));

    let committed = std::fs::read(fixture("rm/tablet-formats.rm")).unwrap();
    assert_eq!(written_as_the_tablet_did(), elements(&committed, 0));

    let reread = Page::read(&page.to_bytes()).unwrap();
    assert!(
        reread
            .text()
            .unwrap()
            .formats()
            .map(at_units)
            .eq(BOLD_AND_ITALIC)
    );
}

/// the tablet's own page, which only the main checkout keeps
#[test]
fn a_bold_and_an_italic_word_are_written_as_the_page_a_tablet_typed_has_them() {
    let path = testdata().join("private/pages/typed-formats.rm");
    let Ok(bytes) = std::fs::read(&path) else {
        eprintln!(
            "note: {} is absent; what is written is not compared with the tablet's page",
            path.display()
        );
        return;
    };
    let written = written_as_the_tablet_did();
    let start = elements(&bytes, 0)
        .iter()
        .position(|(counter, ..)| *counter == 16 + TABLET_SHIFT)
        .unwrap();
    let tablet = elements(&bytes, TABLET_SHIFT).split_off(start);
    // the tablet's first space goes after an erased character
    assert_eq!(tablet[0].3, written[0].3);
    assert_eq!(tablet[1..], written[1..]);
}

#[test]
fn text_typed_after_a_formatted_word_goes_after_the_code_that_ends_it() {
    let mut page = one_space();
    let mut edit = page.edit_as(typist()).unwrap();
    let mut text = edit.text().or_create(DeviceModel::Rm110).unwrap();
    text.insert_formatted(TextOffset::from_units(1), "bold", TextFormat::Bold)
        .unwrap();
    text.insert(TextOffset::from_units(5), "!").unwrap();

    let shown = page.text().unwrap();
    assert_eq!(shown.to_string(), " bold!");
    assert!(
        shown
            .formats()
            .map(at_units)
            .eq(BOLD_AND_ITALIC[..2].iter().copied())
    );
    let written = elements(&page.to_bytes(), shift_of(&page));
    assert_eq!(written.last(), Some(&(23, 19, 0, Some(Ok('!')))));
}

#[test]
fn a_formatted_word_put_inside_text_reads_between_its_codes() {
    let mut page = one_space();
    let mut edit = page.edit_as(typist()).unwrap();
    let mut text = edit.text().or_create(DeviceModel::Rm110).unwrap();
    text.insert(TextOffset::from_units(1), "ab").unwrap();
    text.insert_formatted(TextOffset::from_units(2), "é😀x", TextFormat::Italic)
        .unwrap();
    text.insert_formatted(TextOffset::from_units(2), "", TextFormat::Bold)
        .unwrap();
    text.insert_formatted(TextOffset::from_units(0), "B", TextFormat::Bold)
        .unwrap();

    let expected = [
        (0, InlineFormat::BoldOn),
        (1, InlineFormat::BoldOff),
        (3, InlineFormat::ItalicOn),
        (7, InlineFormat::ItalicOff),
    ];
    let shown = page.text().unwrap();
    assert_eq!(shown.to_string(), "B aé😀xb");
    assert!(shown.formats().map(at_units).eq(expected));
    let reread = Page::read(&page.to_bytes()).unwrap();
    assert_eq!(reread.text().unwrap().to_string(), "B aé😀xb");
    assert!(reread.text().unwrap().formats().map(at_units).eq(expected));
}

#[test]
fn a_formatted_insert_at_a_bad_offset_changes_nothing() {
    let mut page = one_space();
    let mut edit = page.edit_as(typist()).unwrap();
    let mut text = edit.text().or_create(DeviceModel::Rm110).unwrap();
    text.insert(TextOffset::from_units(1), "😀").unwrap();
    let typed = page.to_bytes();
    let mut edit = page.edit_as(typist()).unwrap();
    let mut text = edit.text().or_create(DeviceModel::Rm110).unwrap();
    std::assert_matches!(
        text.insert_formatted(TextOffset::from_units(2), "bold", TextFormat::Bold),
        Err(TextError::NotOnCharBoundary(offset)) if offset.units() == 2
    );
    std::assert_matches!(
        text.insert_formatted(TextOffset::from_units(4), "bold", TextFormat::Bold),
        Err(TextError::BadTextRange { .. })
    );
    assert_eq!(page.to_bytes(), typed);
}

/// what a tablet writes for a format that crosses a paragraph is not known
#[test]
fn a_newline_in_formatted_text_stays_between_the_codes() {
    let mut page = one_space();
    let mut edit = page.edit_as(typist()).unwrap();
    let mut text = edit.text().or_create(DeviceModel::Rm110).unwrap();
    text.insert_formatted(TextOffset::from_units(1), "one\ntwo", TextFormat::Bold)
        .unwrap();

    let shown = page.text().unwrap();
    assert_eq!(shown.to_string(), " one\ntwo");
    assert_eq!(shown.paragraph_styles().count(), 2);
    assert!(
        shown
            .formats()
            .map(at_units)
            .eq([(1, InlineFormat::BoldOn), (8, InlineFormat::BoldOff)])
    );
}

#[test]
fn two_copies_that_each_type_a_formatted_word_merge_to_one_page() {
    let base = one_space();
    let word = |install: &str, word: &str, format: TextFormat| {
        let mut copy = Page::read(&base.to_bytes()).unwrap();
        let mut edit = copy.edit_as(InstallId::parse(install).unwrap()).unwrap();
        let mut text = edit.text().or_create(DeviceModel::Rm110).unwrap();
        text.insert_formatted(TextOffset::from_units(1), word, format)
            .unwrap();
        copy.to_bytes()
    };
    let first = word(
        "1a2b3c4d-5e6f-4a8b-9c0d-1e2f3a4b5c6d",
        "bold",
        TextFormat::Bold,
    );
    let second = word(
        "2b3c4d5e-6f7a-4b9c-8d1e-2f3a4b5c6d7e",
        "slanted",
        TextFormat::Italic,
    );
    let merged = merge_pages(&first, &second).unwrap().to_bytes();
    assert_eq!(merge_pages(&second, &first).unwrap().to_bytes(), merged);
    assert_eq!(merge_pages(&merged, &first).unwrap().to_bytes(), merged);

    let page = Page::read(&merged).unwrap();
    let shown = page.text().unwrap();
    let text = shown.to_string();
    assert!(text == " boldslanted" || text == " slantedbold", "{text}");
    let codes: Vec<_> = shown.formats().collect();
    assert_eq!(codes.len(), 4, "{codes:?}");
    for (word, format) in [("bold", TextFormat::Bold), ("slanted", TextFormat::Italic)] {
        let (on, off) = format.codes();
        let start = text.find(word).unwrap();
        assert!(
            codes.contains(&(TextOffset::from_units(start), on)),
            "{codes:?}"
        );
        assert!(
            codes.contains(&(TextOffset::from_units(start + word.len()), off)),
            "{codes:?}"
        );
    }
}

/// a tablet makes the letter first and gives the code the letter's left neighbor
#[test]
fn a_letter_typed_after_the_code_that_starts_a_format_goes_after_the_code() {
    let mut page = one_space();
    let mut edit = page.edit_as(typist()).unwrap();
    let mut text = edit.text().or_create(DeviceModel::Rm110).unwrap();
    text.insert_format(TextOffset::from_units(1), InlineFormat::BoldOn)
        .unwrap();
    text.insert(TextOffset::from_units(1), "b").unwrap();

    let shown = page.text().unwrap();
    assert_eq!(shown.to_string(), " b");
    assert!(
        shown
            .formats()
            .map(at_units)
            .eq([(1, InlineFormat::BoldOn)])
    );
    let written = elements(&page.to_bytes(), shift_of(&page));
    assert_eq!(
        written,
        [
            (16, 0, 0, Some(Ok(' '))),
            (17, 16, 0, Some(Err(1))),
            (18, 17, 0, Some(Ok('b'))),
        ]
    );
}
