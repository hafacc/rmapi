//! tests of what reading a page says of a block it cannot read

use super::edit::{LAYER, tablet_blocks};
use super::{author_ids, body, envelope, id, page};
use crate::files::page::blocks::{BlockBody, BlocksPage, CrdtId};
use crate::files::page::{MergeError, MergePart, MergeSide, Page, merge_pages};

/// a tablet page with `block` after its own
fn with(block: (u8, u8, Vec<u8>)) -> Vec<u8> {
    let mut blocks = tablet_blocks();
    blocks.push(block);
    page(&blocks)
}

/// the blocks no reader of this crate has a type for, or could not read as their type
fn unread(bytes: &[u8]) -> Vec<u8> {
    let page = BlocksPage::read(bytes).unwrap();
    page.blocks
        .iter()
        .filter_map(|block| match &block.body {
            BlockBody::Unparsed(unparsed) => Some(unparsed.block_type),
            _ => None,
        })
        .collect()
}

/// a block that fails with an unknown type, bad utf-8, a wrong value type or a short uuid
#[test]
fn a_block_that_cannot_be_read_is_kept_as_bytes_and_the_page_still_reads() {
    let not_utf8 = body(|writer| {
        writer.tagged_id(1, LAYER);
        writer.subblock(2, |lww| {
            lww.tagged_id(1, id(0, 12));
            lww.subblock(2, |string| {
                string.length(2);
                string.u8(1);
                string.bytes(&[0xff, 0xfe]);
            });
        });
    });
    let wrong_item_type = body(|writer| {
        envelope(writer, LAYER, id(1, 40), CrdtId::END, CrdtId::END, 0);
        writer.subblock(6, |value| value.u8(0x09));
    });
    let short_uuid = author_ids(&[(&[1, 2, 3], 1)]);
    let cases = [
        ("an unknown type", (0x0e, 1, vec![1, 2, 3])),
        ("a string that is not utf-8", (0x02, 2, not_utf8)),
        ("a value of another type", (0x05, 2, wrong_item_type)),
        ("an author uuid of three bytes", (0x09, 1, short_uuid)),
    ];
    for (case, block) in cases {
        let kind = block.0;
        let bytes = with(block);
        assert_eq!(unread(&bytes), [kind], "{case}");
        assert_eq!(
            BlocksPage::read(&bytes).unwrap().to_bytes(),
            bytes,
            "{case}: written back as it was"
        );
        let live = Page::read(&bytes);
        assert!(live.is_ok(), "{case}: {live:?}");

        // a merge takes it only when the other side holds the same bytes, and never
        // without the author table that says whose each id is
        let without = page(&tablet_blocks());
        if kind == 0x09 {
            assert_eq!(
                merge_pages(&bytes, &bytes).map(drop),
                Err(MergeError::Unrepresentable(MergeSide::Ours)),
                "{case}"
            );
        } else {
            assert_eq!(merge_pages(&bytes, &bytes).unwrap().to_bytes(), bytes);
            assert_eq!(
                merge_pages(&bytes, &without).map(drop),
                Err(MergeError::Differs(MergePart::Unknown)),
                "{case}"
            );
        }
    }
}

#[test]
fn a_page_cut_short_anywhere_in_its_last_block_reads_and_writes_back_what_is_left() {
    let bytes = page(&tablet_blocks());
    for cut in 1..40 {
        let short = &bytes[..bytes.len() - cut];
        let read = BlocksPage::read(short);
        assert_eq!(
            read.map(|page| page.to_bytes()),
            Ok(short.to_vec()),
            "{cut}"
        );
    }
}

#[test]
fn a_page_that_holds_as_many_blocks_as_a_page_may_takes_no_new_author() {
    use crate::files::page::{EditError, MAX_BLOCKS};
    let empty = (0x63, 1, Vec::new());
    let bytes = page(&vec![empty; MAX_BLOCKS]);
    let mut full = Page::read(&bytes).unwrap();
    let install =
        crate::entities::InstallId::parse("0f1e2d3c-4b5a-4968-8778-695a4b3c2d1e").unwrap();
    assert_eq!(full.edit_as(install).map(drop), Err(EditError::TooLarge));
    assert_eq!(full.to_bytes(), bytes, "and is left as it was");
}
