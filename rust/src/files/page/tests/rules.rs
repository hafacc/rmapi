//! tests named for the page merge rules of docs/crdt.md §5.1

use super::edit::{LAYER, tablet_blocks};
use super::{id, page, root_text, tombstone};
use crate::files::page::blocks::{BlockBody, BlocksPage, CrdtId, Sequence};
use crate::files::page::merge::MAX_RUN;
use crate::files::page::{MergeError, MergeSide, merge_pages};

/// a one-layer tablet page with `extra` blocks after
fn tablet_with(extra: Vec<(u8, u8, Vec<u8>)>) -> Vec<u8> {
    let mut blocks = tablet_blocks();
    blocks.extend(extra);
    page(&blocks)
}

/// a page whose layer holds one run of `length` erased ids
fn erased_run(length: u64) -> Vec<u8> {
    let mut erased = tombstone(LAYER, id(1, 100), CrdtId::END, CrdtId::END);
    let deleted_at = erased.len() - 4;
    erased[deleted_at..].copy_from_slice(&u32::try_from(length).unwrap().to_le_bytes());
    tablet_with(vec![(0x08, 1, erased)])
}

#[test]
fn a_run_of_more_than_65_536_ids_is_not_merged() {
    assert_eq!(MAX_RUN, 0x1_0000);
    let most = erased_run(MAX_RUN);
    assert_eq!(merge_pages(&most, &most).unwrap().to_bytes(), most);

    let longer = erased_run(MAX_RUN + 1);
    assert_eq!(
        merge_pages(&longer, &most).map(drop),
        Err(MergeError::Unrepresentable(MergeSide::Ours))
    );
    assert_eq!(
        merge_pages(&most, &longer).map(drop),
        Err(MergeError::Unrepresentable(MergeSide::Theirs))
    );
}

/// a run of typed text: its first id, its neighbors, how many ids it erased, and its text
type Run = (CrdtId, CrdtId, CrdtId, u32, Option<&'static str>);

/// a one-layer page with typed text made of `runs`
fn typed(runs: &[Run]) -> Vec<u8> {
    let text = root_text(runs, &[(CrdtId::END, id(1, 30), 1)]);
    tablet_with(vec![(0x07, 1, text)])
}

/// the first id, right neighbor and erased length of each run of the page's typed text
fn runs(bytes: &[u8]) -> Vec<(CrdtId, CrdtId, u32)> {
    let page = BlocksPage::read(bytes).unwrap();
    let text = page.blocks.iter().find_map(|block| match &block.body {
        BlockBody::RootText(text) => Some(text),
        _ => None,
    });
    text.unwrap()
        .items
        .iter()
        .map(|run| (run.item_id, run.right_id, run.deleted_length))
        .collect()
}

#[test]
fn a_stated_right_neighbor_that_is_the_items_own_next_id_reads_as_the_one_the_run_had() {
    // one copy erased the character 1:16 while its run ended there, and states the end;
    // the other typed on, erased the next character, and so holds 1:16 split off its
    // run, stating 1:17
    let ended = typed(&[(id(1, 16), CrdtId::END, CrdtId::END, 1, None)]);
    let grown = typed(&[
        (id(1, 16), CrdtId::END, id(1, 17), 0, Some("h")),
        (id(1, 17), id(1, 16), CrdtId::END, 1, None),
    ]);
    let merged = merge_pages(&ended, &grown).unwrap().to_bytes();
    assert_eq!(merge_pages(&grown, &ended).unwrap().to_bytes(), merged);
    assert_eq!(
        runs(&merged),
        [(id(1, 16), CrdtId::END, 1), (id(1, 17), CrdtId::END, 1)],
        "both are erased, and 1:16 states the run's right neighbor, as a tablet writes it"
    );

    // any other id stated as the right neighbor is a different insertion, and refused
    let elsewhere = typed(&[
        (id(1, 16), CrdtId::END, id(1, 18), 0, Some("h")),
        (id(1, 18), id(1, 16), CrdtId::END, 1, None),
    ]);
    for (ours, theirs) in [(&ended, &elsewhere), (&elsewhere, &ended)] {
        assert_eq!(
            merge_pages(ours, theirs).map(drop),
            Err(MergeError::Neighbors {
                sequence: Sequence::Text,
                item: id(1, 16)
            })
        );
    }
}
