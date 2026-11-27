//! the order typed text is written in once edited, against sorting every character

use super::edit::{OTHER, OURS, tablet_blocks};
use super::{author_ids, id, install, page, root_text, tablet_uuid, testdata};
use crate::files::page::blocks::{AuthorId, BlockBody, BlocksPage, CrdtId};
use crate::files::page::merge::MergeError;
use crate::files::page::scene::{RunShape, reading_parts};
use crate::files::page::{DeviceModel, Page, merge_pages};
use proptest::prelude::*;

/// a run of typed text: its first id, its neighbors, how many ids it erased, and its text
type Run = (CrdtId, CrdtId, CrdtId, u32, Option<&'static str>);

/// a run as written, field by field
type Written = (
    CrdtId,
    CrdtId,
    CrdtId,
    u32,
    Option<(String, u8, Option<u32>)>,
);

/// a one-layer tablet page with typed text made of `runs`, with [`OTHER`] in its author table
/// as slot 2
fn typed(runs: &[Run]) -> Vec<u8> {
    let other = AuthorId::new(install(OTHER), 2).uuid;
    let mut blocks = tablet_blocks();
    blocks[0] = (0x09, 1, author_ids(&[(&tablet_uuid(), 1), (&other, 2)]));
    blocks.insert(
        5,
        (0x07, 1, root_text(runs, &[(CrdtId::END, id(1, 300), 1)])),
    );
    page(&blocks)
}

fn shown(page: &Page) -> String {
    page.text_snapshot().map_or_default(|text| text.text)
}

/// the runs `page` writes, and those sorting every character writes
fn written_both_ways(page: &Page) -> (Vec<Written>, Vec<Written>) {
    let model = page.model().unwrap();
    let fields = |run: &crate::files::page::model::Run| {
        (
            run.id,
            run.left,
            run.right,
            run.deleted_length,
            run.value
                .as_ref()
                .map(|value| (value.chars.iter().collect(), value.is_ascii, value.format)),
        )
    };
    (
        model
            .written_runs()
            .iter()
            .map(|run| fields(run.as_ref()))
            .collect(),
        model.written_runs_by_sort().iter().map(fields).collect(),
    )
}

/// the runs of a page's typed text, as it lists them
fn listed(bytes: &[u8]) -> Vec<(CrdtId, CrdtId, CrdtId, u32, Option<String>)> {
    let page = BlocksPage::read(bytes).unwrap();
    page.blocks
        .iter()
        .find_map(|block| match &block.body {
            BlockBody::RootText(text) => Some(text),
            _ => None,
        })
        .unwrap()
        .items
        .iter()
        .map(|item| {
            (
                item.item_id,
                item.left_id,
                item.right_id,
                item.deleted_length,
                item.value.as_ref().map(|run| run.text.text.clone()),
            )
        })
        .collect()
}

/// the pages the property starts from
fn start_pages() -> Vec<Vec<u8>> {
    let mut pages = vec![
        typed(&[(id(1, 18), CrdtId::END, CrdtId::END, 0, Some("hello world"))]),
        typed(&[
            (id(1, 18), CrdtId::END, id(1, 21), 0, Some("abc")),
            (id(2, 96), id(1, 20), id(1, 21), 0, Some("XY")),
            (id(1, 21), id(1, 20), CrdtId::END, 0, Some("def")),
        ]),
        typed(&[
            (id(1, 42), CrdtId::END, id(1, 41), 0, Some("a")),
            (id(1, 41), CrdtId::END, id(1, 40), 0, Some("b")),
            (id(1, 40), CrdtId::END, CrdtId::END, 0, Some("c")),
        ]),
        typed(&[
            (id(1, 18), CrdtId::END, CrdtId::END, 0, Some("ab")),
            (id(1, 20), id(1, 19), CrdtId::END, 3, None),
            (id(1, 23), id(1, 22), CrdtId::END, 0, Some("cd")),
        ]),
    ];
    for name in [
        "typed-styles",
        "tablet-formats",
        "merge-text-ours",
        "typed-width",
    ] {
        pages.push(std::fs::read(testdata().join(format!("rm/{name}.rm"))).unwrap());
    }
    pages
}

/// one replacement of typed text: by which copy, its ends as shares of the text, and its text
type Edit = (bool, u16, u16, String);

fn edits() -> impl Strategy<Value = Vec<Edit>> {
    prop::collection::vec(
        (any::<bool>(), any::<u16>(), any::<u16>(), "[ab\n😀]{0,3}"),
        0..12,
    )
}

/// `edit` made on `page`
fn apply(page: &mut Page, (_, from, to, text): &Edit) {
    let units = shown(page).encode_utf16().count();
    let boundaries: Vec<usize> = std::iter::once(0)
        .chain(shown(page).chars().scan(0, |units, character| {
            *units += character.len_utf16();
            Some(*units)
        }))
        .collect();
    let at = |share: u16| boundaries[usize::from(share) % boundaries.len()].min(units);
    let (mut from, mut to) = (at(*from), at(*to));
    if from > to {
        std::mem::swap(&mut from, &mut to);
    }
    page.replace_text(from..to, text).unwrap();
}

proptest! {
    #![proptest_config(crate::proptest_config(96))]
    #[test]
    fn edited_text_is_written_as_sorting_every_character_writes_it(
        start in 0..8usize,
        first in edits(),
        more in edits(),
    ) {
        let base = &start_pages()[start];
        let mut ours = Page::read(base).unwrap();
        let mut theirs = Page::read(base).unwrap();
        if ours.text_snapshot().is_none() {
            ours.edit_as(install(OURS)).unwrap();
            ours.create_text(DeviceModel::Rm110).unwrap();
            theirs = ours.clone();
        }
        ours.edit_as(install(OURS)).unwrap();
        theirs.edit_as(install(OTHER)).unwrap();
        for edit in &first {
            let page = if edit.0 { &mut ours } else { &mut theirs };
            apply(page, edit);
            let (written, sorted) = written_both_ways(page);
            prop_assert_eq!(written, sorted);
        }
        let mut merged = ours.clone();
        if merged.merge(&theirs).is_ok() {
            merged.edit_as(install(OURS)).unwrap();
            for edit in &more {
                apply(&mut merged, edit);
                let (written, sorted) = written_both_ways(&merged);
                prop_assert_eq!(written, sorted);
            }
        }
    }
}

/// shapes of live runs of `spans` ids each, the last `uncut` of them erased with their value
fn shapes(spans: &[u64], uncut: usize) -> Vec<RunShape> {
    let uncut_from = spans.len().saturating_sub(uncut);
    (0u64..)
        .zip(spans)
        .map(|(index, span)| RunShape {
            id: id(1, 100 * (index + 1)),
            span: *span,
            left: CrdtId::END,
            right: CrdtId::END,
            uncut: usize::try_from(index).unwrap() >= uncut_from,
        })
        .collect()
}

#[test]
fn runs_that_do_not_read_in_parts_give_no_parts() {
    let runs = shapes(&[3, 2], 0);
    assert_eq!(
        reading_parts(&runs, [(0, 0, 0), (1, 0, 1), (0, 1, 2)]),
        Some(vec![(0, 0..1), (1, 0..2), (0, 1..3)])
    );
    // first read past its first id
    assert_eq!(reading_parts(&runs, [(0, 1, 2), (1, 0, 1)]), None);
    // read backward
    assert_eq!(
        reading_parts(&runs, [(0, 0, 1), (1, 0, 1), (0, 1, 2)]),
        None
    );
    // never read
    assert_eq!(reading_parts(&runs, [(0, 0, 2)]), None);
    // an erased run with its value is read in parts but written whole where it is first read
    let runs = shapes(&[3, 2], 1);
    assert_eq!(
        reading_parts(&runs, [(1, 0, 0), (0, 0, 2), (1, 1, 1)]),
        Some(vec![(1, 0..2), (0, 0..3)])
    );
}

#[test]
fn a_run_that_cannot_be_read_falls_back_to_id_order_and_still_writes_its_text() {
    // an empty run is never read, so the text is written by id
    let tablet = typed(&[
        (id(1, 30), CrdtId::END, CrdtId::END, 0, Some("ab")),
        (id(1, 20), CrdtId::END, id(1, 30), 0, Some("")),
    ]);
    let mut page = Page::read(&tablet).unwrap();
    page.edit_as(install(OURS)).unwrap();
    page.replace_text(2..2, "c").unwrap();
    let (written, sorted) = written_both_ways(&page);
    assert_eq!(written, sorted);
    let firsts: Vec<CrdtId> = written.iter().map(|run| run.0).collect();
    let mut by_id = firsts.clone();
    by_id.sort_by_key(|first| first.key());
    assert_eq!(firsts, by_id);
    let bytes = page.to_bytes();
    let reread = Page::read(&bytes).unwrap();
    assert_eq!(shown(&reread), "abc");
    assert!(reread.to_bytes() == bytes);
}

#[test]
fn an_erased_run_that_keeps_its_value_is_left_whole_and_the_rest_read_in_order() {
    // 1:21 names an id inside the erased run 1:10, so the run is read in two places
    let tablet = typed(&[
        (id(1, 40), CrdtId::END, CrdtId::END, 0, Some("z")),
        (id(1, 10), id(1, 40), CrdtId::END, 4, Some("gone")),
        (id(1, 21), id(1, 11), id(1, 12), 0, Some("in")),
        (id(1, 30), id(1, 40), id(1, 10), 0, Some("q")),
    ]);
    let mut page = Page::read(&tablet).unwrap();
    page.edit_as(install(OURS)).unwrap();
    page.replace_text(0..0, "a").unwrap();
    let (written, sorted) = written_both_ways(&page);
    assert_eq!(written, sorted);
    let firsts: Vec<CrdtId> = written.iter().map(|run| run.0).collect();
    let erased = firsts.iter().position(|first| *first == id(1, 10)).unwrap();
    assert_eq!(written[erased].3, 4, "the erased run is written whole");
    assert_eq!(
        (firsts[1], firsts[2]),
        (id(1, 40), id(1, 30)),
        "the rest keeps reading order"
    );
    let bytes = page.to_bytes();
    let reread = Page::read(&bytes).unwrap();
    assert_eq!(shown(&reread), shown(&page));
    assert!(reread.to_bytes() == bytes);
}

#[test]
fn runs_listed_in_two_items_that_go_on_from_each_other_merge() {
    // as a writer that splits runs lists them: the first states the second as its right
    let split = typed(&[
        (id(1, 10), CrdtId::END, id(1, 12), 0, Some("ab")),
        (id(1, 12), id(1, 11), CrdtId::END, 0, Some("cd")),
    ]);
    let merged = merge_pages(&split, &split).unwrap().to_bytes();
    assert_eq!(
        listed(&merged),
        [(
            id(1, 10),
            CrdtId::END,
            CrdtId::END,
            0,
            Some("abcd".to_owned())
        )]
    );
    let whole = typed(&[(id(1, 10), CrdtId::END, CrdtId::END, 0, Some("abcd"))]);
    assert!(merge_pages(&split, &whole).unwrap().to_bytes() == merged);
    let erased = typed(&[
        (id(1, 10), CrdtId::END, id(1, 12), 2, None),
        (id(1, 12), id(1, 11), CrdtId::END, 2, None),
    ]);
    assert_eq!(
        listed(&merge_pages(&erased, &erased).unwrap().to_bytes()),
        [(id(1, 10), CrdtId::END, CrdtId::END, 4, None)]
    );
}

#[test]
fn copies_that_disagree_on_a_runs_right_neighbor_are_refused_in_any_order() {
    let whole = typed(&[(id(1, 10), CrdtId::END, CrdtId::END, 0, Some("abcd"))]);
    // its ids split, 1:11 stating the id of an inserted z as its right
    let contrary = typed(&[
        (id(1, 10), CrdtId::END, id(2, 5), 0, Some("ab")),
        (id(2, 5), id(1, 11), id(1, 12), 0, Some("z")),
        (id(1, 12), id(1, 11), CrdtId::END, 0, Some("cd")),
    ]);
    // its ids split, 1:11 stating its own next id, as older writers did
    let stated = typed(&[
        (id(1, 10), CrdtId::END, id(1, 12), 0, Some("ab")),
        (id(1, 12), id(1, 11), CrdtId::END, 0, Some("cd")),
        (id(2, 5), id(1, 11), id(1, 12), 0, Some("z")),
    ]);
    let refused = |result: Result<BlocksPage, MergeError>| matches!(result, Err(MergeError::Neighbors { item, .. }) if item == id(1, 11));
    assert!(refused(merge_pages(&whole, &contrary)));
    assert!(refused(merge_pages(&contrary, &whole)));
    assert!(refused(merge_pages(&stated, &contrary)));
    let agreed = merge_pages(&whole, &stated).unwrap().to_bytes();
    assert!(merge_pages(&stated, &whole).unwrap().to_bytes() == agreed);
    assert!(refused(merge_pages(&agreed, &contrary)));
}
