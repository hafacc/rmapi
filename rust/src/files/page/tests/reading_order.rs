//! typed text written in reading order, as a tablet writes it

use super::edit::{OTHER, OURS, tablet_blocks};
use super::{all_pages, author_ids, id, install, is_private, page, root_text, tablet_uuid};
use crate::files::page::blocks::{AuthorId, BlockBody, BlocksPage, CrdtId};
use crate::files::page::{Page, merge_pages};

/// a run of typed text: its first id, its neighbors, how many ids it erased, and its text
type Run = (CrdtId, CrdtId, CrdtId, u32, Option<&'static str>);

/// a run as a page lists it
type Listed = (CrdtId, CrdtId, CrdtId, u32, Option<String>);

/// a one-layer tablet page with typed text made of `runs`, with [`OTHER`] in its author table
/// as slot 2
fn typed(runs: &[Run]) -> Vec<u8> {
    let other = AuthorId::new(install(OTHER), 2).uuid;
    let mut blocks = tablet_blocks();
    blocks[0] = (0x09, 1, author_ids(&[(&tablet_uuid(), 1), (&other, 2)]));
    // the text goes between the scene tree and the tree nodes
    blocks.insert(
        5,
        (0x07, 1, root_text(runs, &[(CrdtId::END, id(1, 300), 1)])),
    );
    page(&blocks)
}

/// the runs of a page's typed text, in the order it lists them
fn listed(bytes: &[u8]) -> Vec<Listed> {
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

/// the first ids of `runs`
fn first_ids(runs: &[Listed]) -> Vec<CrdtId> {
    runs.iter().map(|(first, ..)| *first).collect()
}

/// `bytes` read and typed on as `uuid`, putting `text` at each of `at`, UTF-16 offsets in
/// the text as it then reads
fn typed_on(bytes: &[u8], uuid: &str, edits: &[(usize, &str)]) -> Page {
    let mut page = Page::read(bytes).unwrap();
    page.edit_as(install(uuid)).unwrap();
    for (at, text) in edits {
        page.replace_text(*at..*at, text).unwrap();
    }
    page
}

fn shown(bytes: &[u8]) -> String {
    Page::read(bytes).unwrap().text_snapshot().unwrap().text
}

#[test]
fn a_word_typed_backward_is_listed_last_letter_first() {
    // as a tablet lists a word typed from its start, each letter put before the last
    let tablet = typed(&[
        (id(1, 42), CrdtId::END, id(1, 41), 0, Some("a")),
        (id(1, 41), CrdtId::END, id(1, 40), 0, Some("b")),
        (id(1, 40), CrdtId::END, CrdtId::END, 0, Some("c")),
    ]);
    let page = typed_on(&tablet, OURS, &[(3, "d"), (0, "z"), (0, "y")]);
    let bytes = page.to_bytes();
    assert_eq!(shown(&bytes), "yzabcd");
    let runs = listed(&bytes);
    let texts: Vec<_> = runs.iter().map(|run| run.4.as_deref().unwrap()).collect();
    assert_eq!(texts, ["y", "z", "a", "b", "c", "d"]);
    assert_eq!(
        first_ids(&runs)[2..5],
        [id(1, 42), id(1, 41), id(1, 40)],
        "the tablet's runs keep their order"
    );
    assert!(merge_pages(&bytes, &bytes).unwrap().to_bytes() == bytes);
}

#[test]
fn text_two_installs_typed_into_each_other_is_listed_as_it_reads() {
    // the second install typed "XY" inside the first's word, which the first then went on
    let tablet = typed(&[
        (id(1, 18), CrdtId::END, CrdtId::END, 0, Some("abc")),
        (id(2, 96), id(1, 20), id(1, 21), 0, Some("XY")),
        (id(1, 21), id(1, 20), CrdtId::END, 0, Some("def")),
    ]);
    let ours = typed_on(&tablet, OURS, &[(8, "!")]).to_bytes();
    assert_eq!(shown(&ours), "abcXYdef!");
    assert_eq!(
        first_ids(&listed(&ours))[..3],
        [id(1, 18), id(2, 96), id(1, 21)]
    );

    let theirs = typed_on(&tablet, OTHER, &[(0, "Q")]).to_bytes();
    let merged = merge_pages(&ours, &theirs).unwrap().to_bytes();
    assert!(merge_pages(&theirs, &ours).unwrap().to_bytes() == merged);
    assert_eq!(shown(&merged), "QabcXYdef!");
    let texts: Vec<_> = listed(&merged)
        .into_iter()
        .map(|run| run.4.unwrap())
        .collect();
    assert_eq!(texts, ["Q", "abc", "XY", "def", "!"]);
}

#[test]
fn a_run_typed_inside_is_written_as_two_where_it_reads() {
    let tablet = typed(&[(id(1, 18), CrdtId::END, CrdtId::END, 0, Some("abcd"))]);
    let page = typed_on(&tablet, OURS, &[(2, "X")]);
    let bytes = page.to_bytes();
    assert_eq!(shown(&bytes), "abXcd");
    let runs = listed(&bytes);
    let inserted = runs[1].0;
    assert_eq!(
        runs,
        [
            (
                id(1, 18),
                CrdtId::END,
                CrdtId::END,
                0,
                Some("ab".to_owned())
            ),
            (inserted, id(1, 19), id(1, 20), 0, Some("X".to_owned())),
            (id(1, 20), id(1, 19), CrdtId::END, 0, Some("cd".to_owned())),
        ]
    );
    assert!(merge_pages(&bytes, &tablet).unwrap().to_bytes() == bytes);
    assert!(merge_pages(&tablet, &bytes).unwrap().to_bytes() == bytes);

    // erasing what was typed inside leaves the run's parts apart, still in reading order
    let mut page = page;
    page.replace_text(2..3, "").unwrap();
    let bytes = page.to_bytes();
    assert_eq!(shown(&bytes), "abcd");
    assert_eq!(first_ids(&listed(&bytes)), [id(1, 18), inserted, id(1, 20)]);
}

#[test]
fn real_pages_keep_their_runs_order_when_typed_on() {
    let mut checked = 0;
    for path in all_pages() {
        let bytes = std::fs::read(&path).unwrap();
        let Ok(blocks) = BlocksPage::read(&bytes) else {
            continue;
        };
        if !blocks
            .blocks
            .iter()
            .any(|block| matches!(block.body, BlockBody::RootText(_)))
        {
            continue;
        }
        let original = first_ids(&listed(&bytes));
        let mut by_id = original.clone();
        by_id.sort_by_key(|first| first.key());
        let length = shown(&bytes).encode_utf16().count();
        let mut first_kept: Option<Vec<CrdtId>> = None;
        for at in [0, length / 2, length] {
            let typed = typed_on(&bytes, OURS, &[(at, "x")]).to_bytes();
            let kept: Vec<CrdtId> = first_ids(&listed(&typed))
                .into_iter()
                .filter(|first| original.contains(first))
                .collect();
            // a hand-built page that lists its runs by id is written in reading order instead
            if is_private(&path) || original != by_id {
                assert_eq!(kept, original, "{path:?} typed on at {at}");
            }
            let first_kept = first_kept.get_or_insert_with(|| kept.clone());
            assert_eq!(&kept, first_kept, "{path:?} typed on at {at} and at 0");
            if merge_pages(&bytes, &bytes).is_err() {
                continue;
            }
            // a hand-built page may list its blocks apart from the tablet's order, which a
            // merge writes, so only the text and a second merge must stay as they are
            let merged = merge_pages(&typed, &typed).unwrap().to_bytes();
            assert_eq!(
                listed(&merged),
                listed(&typed),
                "{path:?} typed on at {at} changed its text merging with itself"
            );
            assert!(
                merge_pages(&merged, &merged).unwrap().to_bytes() == merged,
                "{path:?} typed on at {at} changed merging with itself twice"
            );
        }
        checked += 1;
    }
    if checked == 0 {
        eprintln!("note: no pages with typed text; their runs' order is checked on none");
    }
}
