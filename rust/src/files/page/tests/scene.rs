use super::{
    all_pages, body, envelope, group_item, id, line_item, lww_bool, lww_string, page, read,
    root_text, scene_info, scene_tree, stroke_ids, testdata, tombstone,
};
use crate::files::page::blocks::BlocksPage;
use crate::files::page::blocks::{CrdtId, NodeItem, Paragraph, Sequence};
use crate::files::page::{Page, ParagraphStyle, ResolveError};
use proptest::prelude::*;
use proptest::sample::Index;
use std::collections::HashSet;

const LAYER: CrdtId = CrdtId::new(0, 11);

/// a tree node whose label and visibility have the given timestamps
fn tree_node_at(node: CrdtId, label: (&str, CrdtId), visible: (bool, CrdtId)) -> Vec<u8> {
    body(|writer| {
        writer.tagged_id(1, node);
        lww_string(writer, 2, label.1, label.0, 1);
        lww_bool(writer, 3, visible.1, visible.0);
    })
}

/// the blocks that make [`LAYER`] the page's one layer
fn one_layer() -> Vec<(u8, u8, Vec<u8>)> {
    vec![
        (0x01, 1, scene_tree(LAYER, CrdtId::ROOT)),
        (
            0x02,
            1,
            tree_node_at(LAYER, ("Layer 1", id(0, 12)), (true, id(0, 0))),
        ),
        (
            0x04,
            1,
            group_item(CrdtId::ROOT, id(0, 13), CrdtId::END, CrdtId::END, LAYER),
        ),
    ]
}

/// the page in `docs/crdt.md` §2.1
pub(super) fn crdt_example() -> Vec<u8> {
    let point: &[(f32, f32)] = &[(1.0, 1.0)];
    let mut blocks = one_layer();
    blocks.extend([
        (
            0x05,
            2,
            line_item(LAYER, id(1, 14), id(0, 0), id(0, 0), None),
        ),
        (0x08, 1, tombstone(LAYER, id(1, 15), id(1, 14), id(0, 0))),
        (
            0x05,
            2,
            line_item(LAYER, id(1, 16), id(1, 15), id(0, 0), None),
        ),
        (0x08, 1, tombstone(LAYER, id(1, 17), id(1, 16), id(0, 0))),
        (
            0x05,
            2,
            line_item(LAYER, id(1, 18), id(1, 15), id(1, 16), None),
        ),
        (
            0x05,
            2,
            line_item(LAYER, id(1, 19), id(1, 16), id(1, 17), None),
        ),
        (
            0x05,
            2,
            line_item(LAYER, id(1, 20), id(1, 14), id(1, 15), Some(point)),
        ),
        (
            0x05,
            2,
            line_item(LAYER, id(1, 21), id(1, 18), id(1, 16), Some(point)),
        ),
    ]);
    page(&blocks)
}

/// strokes 1:1 and 2:3 around an erased 1:2
// dropping the tombstone before sorting, as rmapi-js 14.x did, moves 2:3 to the front
pub(super) fn tombstone_anchor() -> Vec<u8> {
    let point: &[(f32, f32)] = &[(1.0, 1.0)];
    let mut blocks = one_layer();
    blocks.extend([
        (
            0x05,
            2,
            line_item(LAYER, id(1, 1), id(0, 0), id(0, 0), Some(point)),
        ),
        (
            0x05,
            2,
            line_item(LAYER, id(1, 2), id(1, 1), id(0, 0), None),
        ),
        (
            0x05,
            2,
            line_item(LAYER, id(2, 3), id(1, 2), id(0, 0), Some(point)),
        ),
        (
            0x05,
            2,
            line_item(LAYER, id(1, 4), id(1, 1), id(1, 2), Some(point)),
        ),
    ]);
    page(&blocks)
}

fn counters(ids: &[CrdtId]) -> Vec<u64> {
    ids.iter().map(|id| id.counter).collect()
}

#[test]
fn orders_the_design_doc_example() {
    let page = read(&crdt_example());
    assert_eq!(
        counters(&page.sequence(LAYER).unwrap()),
        [14, 20, 15, 18, 21, 16, 19, 17]
    );
    assert_eq!(counters(&stroke_ids(&page)), [20, 21]);
    let scene = page.resolve().unwrap();
    let layers: Vec<_> = scene.layers().collect();
    assert_eq!(layers.len(), 1);
    assert_eq!(
        (layers[0].id, layers[0].label, layers[0].visible),
        (LAYER, Some("Layer 1"), Some(true))
    );
}

#[test]
fn keeps_tombstones_in_the_sort() {
    let page = read(&tombstone_anchor());
    assert_eq!(stroke_ids(&page), [id(1, 1), id(1, 4), id(2, 3)]);
}

#[test]
fn breaks_ties_by_higher_author_then_lower_counter() {
    let point: &[(f32, f32)] = &[(1.0, 1.0)];
    let mut blocks = one_layer();
    for item in [id(1, 5), id(2, 9), id(1, 4), id(2, 7)] {
        blocks.push((
            0x05,
            2,
            line_item(LAYER, item, CrdtId::END, CrdtId::END, Some(point)),
        ));
    }
    let page = read(&page(&blocks));
    assert_eq!(stroke_ids(&page), [id(2, 7), id(2, 9), id(1, 4), id(1, 5)]);
}

/// an erased run 1:19 to 1:22 in one tombstone, with later strokes naming its middle and end
pub(super) fn compacted_tombstone() -> Vec<u8> {
    let point: &[(f32, f32)] = &[(1.0, 1.0)];
    let mut blocks = one_layer();
    let mut erased = tombstone(LAYER, id(1, 19), id(1, 18), CrdtId::END);
    let deleted_at = erased.len() - 4;
    erased[deleted_at..].copy_from_slice(&4u32.to_le_bytes());
    blocks.extend([
        (
            0x05,
            2,
            line_item(LAYER, id(1, 18), CrdtId::END, CrdtId::END, Some(point)),
        ),
        (0x08, 1, erased),
        (
            0x05,
            2,
            line_item(LAYER, id(1, 23), id(1, 22), CrdtId::END, Some(point)),
        ),
        (
            0x05,
            2,
            line_item(LAYER, id(1, 30), id(1, 20), id(1, 21), Some(point)),
        ),
    ]);
    page(&blocks)
}

#[test]
fn expands_a_compacted_tombstone() {
    let page = read(&compacted_tombstone());
    assert_eq!(
        counters(&page.sequence(LAYER).unwrap()),
        [18, 19, 20, 30, 21, 22, 23]
    );
    assert_eq!(counters(&stroke_ids(&page)), [18, 30, 23]);
}

#[test]
fn keeps_a_huge_erased_length_cheap() {
    let mut blocks = one_layer();
    let mut erased = tombstone(LAYER, id(1, 1), CrdtId::END, CrdtId::END);
    let deleted_at = erased.len() - 4;
    erased[deleted_at..].copy_from_slice(&u32::MAX.to_le_bytes());
    blocks.push((0x08, 1, erased));
    let page = read(&page(&blocks));
    assert_eq!(page.sequence(LAYER).unwrap(), [id(1, 1)]);
}

#[test]
fn refuses_a_missing_neighbor() {
    let point: &[(f32, f32)] = &[(1.0, 1.0)];
    let mut blocks = one_layer();
    blocks.push((
        0x05,
        2,
        line_item(LAYER, id(1, 20), id(1, 14), id(0, 0), Some(point)),
    ));
    let error = read(&page(&blocks)).resolve().unwrap_err();
    assert_eq!(
        error,
        ResolveError::MissingNeighbor {
            sequence: Sequence::Node(LAYER),
            item: id(1, 20),
            neighbor: id(1, 14),
        }
    );
    assert_eq!(
        error.to_string(),
        "item 1:20 in node 0:11 names 1:14, which is not there"
    );
}

#[test]
fn refuses_a_duplicate_item() {
    let mut blocks = one_layer();
    blocks.push((0x08, 1, tombstone(LAYER, id(1, 20), id(0, 0), id(0, 0))));
    blocks.push((0x08, 1, tombstone(LAYER, id(1, 20), id(0, 0), id(0, 0))));
    let error = read(&page(&blocks)).resolve().unwrap_err();
    assert_eq!(
        error,
        ResolveError::DuplicateItem {
            sequence: Sequence::Node(LAYER),
            item: id(1, 20)
        }
    );
    assert_eq!(error.to_string(), "node 0:11 has item 1:20 twice");
}

#[test]
fn refuses_an_erased_run_that_overlaps_another_item() {
    let point: &[(f32, f32)] = &[(1.0, 1.0)];
    let erased = |item: CrdtId, left: CrdtId, length: u32| {
        body(|writer| envelope(writer, LAYER, item, left, CrdtId::END, length))
    };
    let runs = [
        erased(id(1, 14), CrdtId::END, 3),
        erased(id(1, 15), id(1, 14), 2),
    ];
    let live = line_item(LAYER, id(1, 16), id(1, 14), CrdtId::END, Some(point));
    for (first, second, duplicate) in [
        ((0x08, &runs[0]), (0x08, &runs[1]), id(1, 15)),
        ((0x08, &runs[0]), (0x05, &live), id(1, 16)),
    ] {
        let mut blocks = one_layer();
        blocks.push((first.0, 1, first.1.clone()));
        blocks.push((second.0, 2, second.1.clone()));
        assert_eq!(
            read(&page(&blocks)).resolve().unwrap_err(),
            ResolveError::DuplicateItem {
                sequence: Sequence::Node(LAYER),
                item: duplicate,
            }
        );
    }
}

#[test]
fn refuses_a_cycle() {
    let mut blocks = one_layer();
    blocks.push((0x08, 1, tombstone(LAYER, id(1, 1), id(1, 2), id(0, 0))));
    blocks.push((0x08, 1, tombstone(LAYER, id(1, 2), id(1, 1), id(0, 0))));
    let page = read(&page(&blocks));
    let error = page.resolve().unwrap_err();
    assert_eq!(
        error,
        ResolveError::Cycle {
            sequence: Sequence::Node(LAYER)
        }
    );
    assert_eq!(
        error.to_string(),
        "the order of node 0:11 contradicts itself"
    );
    assert!(page.sequence(LAYER).is_err());
}

#[test]
fn refuses_a_node_inside_itself() {
    let mut blocks = one_layer();
    blocks.push((
        0x04,
        1,
        group_item(LAYER, id(1, 1), CrdtId::END, CrdtId::END, LAYER),
    ));
    let error = read(&page(&blocks)).resolve().unwrap_err();
    assert_eq!(error, ResolveError::NestedCycle { node: LAYER });
    assert_eq!(error.to_string(), "node 0:11 contains itself");
}

/// the node `depth` below the root in [`nested_chain`] and [`placed_twice`]
fn chained(depth: u64) -> CrdtId {
    if depth == 0 {
        CrdtId::ROOT
    } else {
        id(1, 100 + depth)
    }
}

/// a page of `depth` nodes, each placed in the one before
pub(super) fn nested_chain(depth: u64) -> Vec<u8> {
    let blocks: Vec<_> = (0..depth)
        .map(|level| {
            let item = id(1, 1_000_000 + level);
            (
                0x04,
                1,
                group_item(
                    chained(level),
                    item,
                    CrdtId::END,
                    CrdtId::END,
                    chained(level + 1),
                ),
            )
        })
        .collect();
    page(&blocks)
}

/// a page of `depth` nodes, each placed twice in the one before
pub(super) fn placed_twice(depth: u64) -> Vec<u8> {
    let blocks: Vec<_> = (0..depth)
        .flat_map(|level| {
            [0, 1].map(|copy| {
                let item = id(1, 1_000_000 + 2 * level + copy);
                (
                    0x04,
                    1,
                    group_item(
                        chained(level),
                        item,
                        CrdtId::END,
                        CrdtId::END,
                        chained(level + 1),
                    ),
                )
            })
        })
        .collect();
    page(&blocks)
}

#[test]
fn refuses_a_node_placed_twice() {
    let bytes = placed_twice(40);
    let error = read(&bytes).resolve().unwrap_err();
    assert_eq!(error, ResolveError::NodePlacedTwice { node: chained(40) });
    assert_eq!(error.to_string(), "node 1:140 is placed twice");
    let live = Page::read(&bytes).unwrap();
    assert_eq!(live.damage(), Some(&error));
    assert_eq!(live.to_bytes(), bytes);
    assert_eq!(super::merged(&live, &live).to_bytes(), bytes);
}

#[test]
fn refuses_nodes_nested_past_the_limit() {
    let limit = u64::try_from(crate::files::page::MAX_NESTING).unwrap();
    let allowed = nested_chain(limit);
    assert!(read(&allowed).resolve().is_ok());
    assert_eq!(Page::read(&allowed).unwrap().damage(), None);

    for depth in [limit + 1, 300, 60_000] {
        let bytes = nested_chain(depth);
        let error = read(&bytes).resolve().unwrap_err();
        let node = chained(limit + 1);
        assert_eq!(error, ResolveError::NestedTooDeep { node });
        assert_eq!(error.to_string(), "node 1:165 is nested too deep");
        let live = Page::read(&bytes).unwrap();
        assert_eq!(live.damage(), Some(&error));
        assert_eq!(super::merged(&live, &live).to_bytes(), bytes);
    }
}

#[test]
fn places_many_format_codes_in_a_long_paragraph() {
    use crate::files::page::{DeviceModel, Page};
    let mut live = Page::blank(DeviceModel::Rm110);
    live.edit_as(
        crate::entities::InstallId::parse("0f1e2d3c-4b5a-4968-8778-695a4b3c2d1e").unwrap(),
    )
    .unwrap();
    live.create_text(DeviceModel::Rm110).unwrap();
    live.replace_text(0..0, &"é".repeat(40_000)).unwrap();
    live.replace_text(0..0, "first\n").unwrap();
    for (index, code) in (0..2_000usize).zip(1..) {
        live.insert_format(6 + index * 20, code).unwrap();
    }
    let blocks = live.to_blocks();
    let text = blocks.resolve().unwrap().text.unwrap();
    let expected: Vec<(usize, u32)> = (0..2_000usize)
        .zip(1..)
        .map(|(index, code)| (index * 20, code))
        .collect();
    assert_eq!(text.paragraphs[1].formats, expected);
}

#[test]
fn refuses_more_blocks_than_a_page_may_hold() {
    use crate::files::page::{EditError, MAX_BLOCKS, Page, ReadError};
    let empty = (0x63, 1, Vec::new());
    let mut bytes = page(&vec![empty; MAX_BLOCKS]);
    assert_eq!(BlocksPage::read(&bytes).unwrap().blocks.len(), MAX_BLOCKS);
    let mut live = Page::read(&bytes).unwrap();
    assert_eq!(
        live.edit_as(
            crate::entities::InstallId::parse("0f1e2d3c-4b5a-4968-8778-695a4b3c2d1e").unwrap()
        )
        .map(drop)
        .unwrap_err(),
        EditError::TooLarge,
        "the author table would be one block more"
    );
    assert_eq!(live.to_bytes(), bytes);

    bytes.extend([0, 0, 0, 0, 0, 1, 1, 0x63]);
    assert_eq!(BlocksPage::read(&bytes), Err(ReadError::TooManyBlocks));
    assert_eq!(Page::read(&bytes).err(), Some(ReadError::TooManyBlocks));
    assert_eq!(Page::read(&bytes).unwrap_err(), ReadError::TooManyBlocks);
}

#[test]
fn refuses_more_typed_text_than_a_page_may_show() {
    use crate::files::page::{MAX_TEXT_CHARS, OpError, Page};
    let typed = |length: usize| {
        let text = "a".repeat(length);
        let mut blocks = one_layer();
        blocks.push((
            0x07,
            1,
            root_text(
                &[(id(1, 16), CrdtId::END, CrdtId::END, 0, Some(text.as_str()))],
                &[],
            ),
        ));
        page(&blocks)
    };
    let full = typed(MAX_TEXT_CHARS);
    assert!(read(&full).resolve().is_ok());
    let mut live = Page::read(&full).unwrap();
    assert_eq!(live.damage(), None);
    live.edit_as(
        crate::entities::InstallId::parse("0f1e2d3c-4b5a-4968-8778-695a4b3c2d1e").unwrap(),
    )
    .unwrap();
    assert_eq!(live.replace_text(0..0, "b").unwrap_err(), OpError::TooLarge);
    live.replace_text(0..1, "b").unwrap();
    assert_eq!(live.text().unwrap().end().units(), MAX_TEXT_CHARS);

    let over = typed(MAX_TEXT_CHARS + 1);
    assert_eq!(
        read(&over).resolve().unwrap_err(),
        ResolveError::TextTooLong
    );
    let live = Page::read(&over).unwrap();
    assert_eq!(live.damage(), Some(&ResolveError::TextTooLong));
    assert_eq!(live.to_bytes(), over);
}

/// the second layer of [`nested_group`]
pub(super) const SECOND: CrdtId = CrdtId::new(1, 40);
/// the group in the first layer of [`nested_group`]
pub(super) const GROUP: CrdtId = CrdtId::new(1, 50);

/// two layers, the first with a stroke and a group of `1:60` shown and `1:61` erased
///
/// With `valued`, the group also has `1:62`, erased with its value still in the block.
pub(super) fn nested_group(valued: bool) -> Vec<u8> {
    let point: &[(f32, f32)] = &[(1.0, 1.0)];
    let mut blocks = super::edit::tablet_blocks();
    blocks.extend([
        (0x01, 1, scene_tree(SECOND, CrdtId::ROOT)),
        (0x01, 1, scene_tree(GROUP, LAYER)),
        (0x02, 2, super::tree_node(SECOND, "Layer 2", false)),
        (0x02, 2, super::tree_node(GROUP, "", true)),
        (
            0x04,
            1,
            group_item(CrdtId::ROOT, id(1, 42), id(0, 13), CrdtId::END, SECOND),
        ),
        (
            0x04,
            1,
            group_item(LAYER, id(1, 52), CrdtId::END, CrdtId::END, GROUP),
        ),
        (
            0x05,
            2,
            line_item(GROUP, id(1, 60), CrdtId::END, CrdtId::END, Some(point)),
        ),
        (
            0x05,
            2,
            line_item(GROUP, id(1, 61), id(1, 60), CrdtId::END, None),
        ),
        (
            0x05,
            2,
            line_item(LAYER, id(1, 63), id(1, 52), CrdtId::END, Some(point)),
        ),
        (
            0x05,
            2,
            line_item(SECOND, id(1, 64), CrdtId::END, CrdtId::END, Some(point)),
        ),
    ]);
    if valued {
        blocks.push((
            0x05,
            2,
            super::line_item_deleted(GROUP, id(1, 62), id(1, 61), CrdtId::END, Some(point), 1),
        ));
    }
    page(&blocks)
}

#[test]
fn nests_layers_and_keeps_every_kind_of_item() {
    let inner = id(0, 30);
    let point: &[(f32, f32)] = &[(1.0, 1.0)];
    let mut blocks = one_layer();
    blocks.extend([
        (
            0x04,
            1,
            group_item(LAYER, id(1, 1), CrdtId::END, CrdtId::END, inner),
        ),
        (
            0x05,
            2,
            line_item(inner, id(1, 2), CrdtId::END, CrdtId::END, Some(point)),
        ),
        (0x03, 1, super::highlight_item(true)),
    ]);
    blocks.push((
        0x06,
        1,
        body(|writer| {
            envelope(writer, LAYER, id(1, 5), id(1, 1), CrdtId::END, 0);
            writer.subblock(6, |value| value.bytes(&[9, 9]));
        }),
    ));
    let page = read(&page(&blocks));
    let scene = page.resolve().unwrap();
    let layer = scene.layers().next().unwrap();
    let kinds: Vec<&str> = layer
        .items
        .iter()
        .map(|item| match item {
            NodeItem::Node(nested) => {
                assert_eq!(
                    (nested.id, nested.label, nested.visible),
                    (inner, None, None)
                );
                "layer"
            }
            NodeItem::Stroke { .. } => "stroke",
            NodeItem::Highlight { id: highlight, .. } => {
                assert_eq!(*highlight, id(1, 30));
                "highlight"
            }
            NodeItem::Text { value, .. } => {
                assert_eq!(value.item_type, 9);
                "text"
            }
        })
        .collect();
    assert_eq!(kinds, ["layer", "text", "highlight"]);
    assert_eq!(scene.strokes().count(), 1);
    assert_eq!(page.sequence(id(9, 9)).unwrap(), []);
}

#[test]
fn takes_the_newest_register_write_whatever_the_file_order() {
    let mut blocks = one_layer();
    blocks.push((
        0x02,
        1,
        tree_node_at(LAYER, ("older", id(2, 15)), (false, id(2, 15))),
    ));
    blocks.push((
        0x02,
        1,
        tree_node_at(LAYER, ("newer", id(1, 16)), (true, id(1, 16))),
    ));
    blocks.push((
        0x02,
        1,
        tree_node_at(LAYER, ("oldest", id(1, 1)), (false, id(1, 1))),
    ));
    blocks.push((0x0d, 1, scene_info()));
    let scene_page = read(&page(&blocks));
    let scene = scene_page.resolve().unwrap();
    let layer = scene.layers().next().unwrap();
    assert_eq!((layer.label, layer.visible), (Some("newer"), Some(true)));
    assert_eq!(scene.current_layer, Some(LAYER));
    assert_eq!(
        (scene.background_visible, scene.root_document_visible),
        (Some(true), Some(false))
    );
    assert_eq!(scene.paper_size, Some((1404, 1872)));
    assert_eq!(scene.text, None);

    blocks.push((
        0x02,
        1,
        tree_node_at(LAYER, ("a tie", id(1, 16)), (false, id(1, 16))),
    ));
    let scene_page = read(&page(&blocks));
    let scene = scene_page.resolve().unwrap();
    let layer = scene.layers().next().unwrap();
    assert_eq!((layer.label, layer.visible), (Some("newer"), Some(true)));
}

#[test]
fn resolves_typed_text() {
    let data = root_text(
        &[
            // "hello\nworld" typed, then "wor" erased, which splits the run
            (id(1, 10), CrdtId::END, CrdtId::END, 0, Some("hello\n")),
            (id(1, 16), id(1, 15), CrdtId::END, 3, None),
            (id(1, 19), id(1, 18), CrdtId::END, 0, Some("ld")),
            // " there" typed between the "o" and the newline
            (id(1, 30), id(1, 14), id(1, 15), 0, Some(" there")),
            // an empty run takes no ids
            (id(1, 40), CrdtId::END, CrdtId::END, 0, Some("")),
        ],
        &[
            (CrdtId::END, id(1, 5), 2),
            (CrdtId::END, id(1, 4), 3),
            (id(1, 15), id(1, 5), 4),
        ],
    );
    let text = read(&page(&[(0x07, 1, data)]))
        .resolve()
        .unwrap()
        .text
        .unwrap();
    assert_eq!(
        text.paragraphs,
        [
            Paragraph {
                start: CrdtId::END,
                text: "hello there".to_owned(),
                formats: Vec::new(),
                style: Some(ParagraphStyle::Heading),
            },
            Paragraph {
                start: id(1, 15),
                text: "ld".to_owned(),
                formats: Vec::new(),
                style: Some(ParagraphStyle::Bullet),
            },
        ]
    );
    assert_eq!((text.x, text.y, text.width), (-468.0, 234.0, 936.0));
}

#[test]
fn places_format_codes_and_refuses_damaged_text() {
    let page_bytes = super::quirk_text_runs();
    let text = read(&page_bytes).resolve().unwrap().text.unwrap();
    assert_eq!(text.paragraphs.len(), 1);
    assert_eq!(text.paragraphs[0].text, "ab");
    assert_eq!(text.paragraphs[0].formats, [(1, 3)]);
    assert_eq!(text.paragraphs[0].style, Some(ParagraphStyle::Heading));

    let damaged = root_text(&[(id(1, 10), id(1, 3), CrdtId::END, 0, Some("x"))], &[]);
    let error = read(&page(&[(0x07, 1, damaged)])).resolve().unwrap_err();
    assert_eq!(
        error,
        ResolveError::MissingNeighbor {
            sequence: Sequence::Text,
            item: id(1, 10),
            neighbor: id(1, 3)
        }
    );
    assert_eq!(
        error.to_string(),
        "item 1:10 in the typed text names 1:3, which is not there"
    );
}

/// a sequence's order by a sort written apart from the crate's, or `None` if it has none
pub(crate) fn oracle_order(page: &BlocksPage, sequence: Sequence) -> Option<Vec<CrdtId>> {
    let links = page.links(sequence).ok()?;
    let mut placed: HashSet<CrdtId> = HashSet::from([CrdtId::END]);
    let mut order = Vec::new();
    while order.len() < links.len() {
        let next = links
            .iter()
            .filter(|link| !placed.contains(&link.id) && placed.contains(&link.left))
            .filter(|link| {
                links
                    .iter()
                    .all(|other| other.right != link.id || placed.contains(&other.id))
            })
            .map(|link| link.id)
            .min_by_key(|id| (std::cmp::Reverse(id.author), id.counter))?;
        placed.insert(next);
        order.push(next);
    }
    Some(order)
}

/// check every sequence of a page against [`oracle_order`]
pub(crate) fn assert_ordered_as_the_oracle(page: &BlocksPage) {
    let scene = page.resolve().unwrap();
    let mut nodes = vec![CrdtId::ROOT];
    nodes.extend(scene.layers().map(|layer| layer.id));
    for node in nodes {
        assert_eq!(
            Some(page.sequence(node).unwrap()),
            oracle_order(page, Sequence::Node(node)),
            "node {node}"
        );
    }
    let text = page.links(Sequence::Text).unwrap();
    let starts: Vec<CrdtId> = scene
        .text
        .iter()
        .flat_map(|text| &text.paragraphs)
        .map(|paragraph| paragraph.start)
        .filter(|start| *start != CrdtId::END)
        .collect();
    let oracle = oracle_order(page, Sequence::Text).unwrap();
    assert_eq!(oracle.len(), text.len());
    let breaks: HashSet<CrdtId> = starts.iter().copied().collect();
    let in_order: Vec<CrdtId> = oracle
        .into_iter()
        .filter(|id| breaks.contains(id))
        .collect();
    assert_eq!(in_order, starts, "paragraph breaks");
}

#[test]
fn resolves_every_page() {
    for path in all_pages() {
        let bytes = std::fs::read(&path).unwrap();
        Page::read(&bytes).unwrap();
        if let Ok(page) = BlocksPage::read(&bytes) {
            page.resolve()
                .unwrap_or_else(|error| panic!("{path:?}: {error}"));
            assert_ordered_as_the_oracle(&page);
        }
    }
}

#[test]
fn orders_the_real_page_the_design_doc_quotes() {
    let path = testdata().join(
        "private/pages/6fe118f1-c32a-4222-9a39-47a2d9aaa3ed/b049c8d9-7308-4d1f-8fda-a6ed5b281452.rm",
    );
    let Ok(bytes) = std::fs::read(&path) else {
        eprintln!("note: {path:?} is absent; skipping");
        return;
    };
    let page = BlocksPage::read(&bytes).unwrap();
    let scene = page.resolve().unwrap();
    let layer = scene.layers().next().unwrap().id;
    let order: Vec<String> = page
        .sequence(layer)
        .unwrap()
        .iter()
        .map(ToString::to_string)
        .collect();
    let expected = [
        "1:14", "1:20", "1:15", "1:18", "1:21", "1:16", "1:19", "1:17",
    ];
    let start = order.iter().position(|id| id == "1:14").unwrap();
    assert_eq!(order[start..start + expected.len()], expected);
}

/// an edit by one copy
#[derive(Debug, Clone)]
enum Edit {
    Insert(Index),
    Erase(Index),
}

fn edits() -> impl Strategy<Value = Vec<Edit>> {
    prop::collection::vec(
        prop_oneof![3 => any::<Index>().prop_map(Edit::Insert), 1 => any::<Index>().prop_map(Edit::Erase)],
        0..12,
    )
}

/// the elements a copy has seen, in order, and which are erased
#[derive(Debug, Clone, Default)]
struct Replica {
    order: Vec<CrdtId>,
    links: Vec<(CrdtId, CrdtId, CrdtId)>,
    erased: HashSet<CrdtId>,
}

impl Replica {
    fn apply(&mut self, author: u8, counter: &mut u64, edits: &[Edit]) {
        for edit in edits {
            match edit {
                Edit::Insert(index) => {
                    let at = index.index(self.order.len() + 1);
                    let left = if at == 0 {
                        CrdtId::END
                    } else {
                        self.order[at - 1]
                    };
                    let right = self.order.get(at).copied().unwrap_or(CrdtId::END);
                    *counter += 1;
                    let item = CrdtId::new(author, *counter);
                    self.order.insert(at, item);
                    self.links.push((item, left, right));
                }
                Edit::Erase(index) if !self.order.is_empty() => {
                    self.erased
                        .insert(self.order[index.index(self.order.len())]);
                }
                Edit::Erase(_) => {}
            }
        }
    }
}

/// a page of two copies that share `prefix` and then diverge, with blocks placed by `shuffle`
fn diverged(
    prefix: &[Edit],
    first: &[Edit],
    second: &[Edit],
    shuffle: &[Index],
) -> (Vec<u8>, Replica, Replica) {
    let mut shared = Replica::default();
    let mut counter = 0;
    shared.apply(1, &mut counter, prefix);
    let (mut one, mut two) = (shared.clone(), shared);
    let mut second_counter = counter;
    one.apply(1, &mut counter, first);
    two.apply(2, &mut second_counter, second);

    let mut links = one.links.clone();
    links.extend(two.links.iter().filter(|link| !one.links.contains(link)));
    let erased: HashSet<CrdtId> = one.erased.union(&two.erased).copied().collect();
    let point: &[(f32, f32)] = &[(1.0, 1.0)];
    let mut blocks = one_layer();
    let mut runs = Vec::new();
    for (item, left, right) in &links {
        let gone = erased.contains(item);
        blocks.push(if gone && item.counter % 2 == 0 {
            (0x08, 1, tombstone(LAYER, *item, *left, *right))
        } else {
            (
                0x05,
                2,
                line_item(LAYER, *item, *left, *right, (!gone).then_some(point)),
            )
        });
        let character = if item.counter % 4 == 0 { "\n" } else { "x" };
        runs.push((
            *item,
            *left,
            *right,
            u32::from(gone),
            (!gone).then_some(character),
        ));
    }
    permute(&mut runs, shuffle);
    blocks.push((0x07, 1, root_text(&runs, &[(CrdtId::END, id(1, 1), 1)])));
    permute(&mut blocks, shuffle);
    (page(&blocks), one, two)
}

fn permute<T>(items: &mut [T], shuffle: &[Index]) {
    for (position, index) in shuffle.iter().enumerate() {
        if position + 1 < items.len() {
            let other = index.index(items.len() - position) + position;
            items.swap(position, other);
        }
    }
}

proptest! {
    #[test]
    fn resolution_ignores_block_order(
        prefix in edits(),
        first in edits(),
        second in edits(),
        shuffle in prop::collection::vec(any::<Index>(), 0..48),
    ) {
        let (ordered, _, _) = diverged(&prefix, &first, &second, &[]);
        let (shuffled, _, _) = diverged(&prefix, &first, &second, &shuffle);
        let (ordered, shuffled) = (read(&ordered), read(&shuffled));
        prop_assert_eq!(ordered.resolve().unwrap(), shuffled.resolve().unwrap());
        prop_assert_eq!(ordered.sequence(LAYER).unwrap(), shuffled.sequence(LAYER).unwrap());
        assert_ordered_as_the_oracle(&shuffled);
    }

    #[test]
    fn resolution_keeps_each_replicas_order(
        prefix in edits(),
        first in edits(),
        second in edits(),
    ) {
        let (bytes, one, two) = diverged(&prefix, &first, &second, &[]);
        let merged = read(&bytes).sequence(LAYER).unwrap();
        for replica in [one, two] {
            let seen: HashSet<CrdtId> = replica.order.iter().copied().collect();
            let kept: Vec<CrdtId> = merged.iter().copied().filter(|item| seen.contains(item)).collect();
            prop_assert_eq!(kept, replica.order);
        }
    }
}

/// every item of every sequence in a page, as its sequence, first id, span and neighbors
fn stated(page: &BlocksPage) -> Vec<(Sequence, CrdtId, u64, CrdtId, CrdtId)> {
    use crate::files::page::blocks::{BlockBody, SceneItem, SequenceItem};
    fn span<V>(item: &SequenceItem<V>, live: u64) -> u64 {
        if item.value.is_some() && item.deleted_length == 0 {
            live
        } else {
            u64::from(item.deleted_length.max(1))
        }
    }
    fn row<V>(item: &SceneItem<V>) -> (Sequence, CrdtId, u64, CrdtId, CrdtId) {
        let inner = &item.item;
        (
            Sequence::Node(item.parent_id),
            inner.item_id,
            span(inner, 1),
            inner.left_id,
            inner.right_id,
        )
    }
    let mut out = Vec::new();
    for block in &page.blocks {
        match &block.body {
            BlockBody::Highlight(item) => out.push(row(item)),
            BlockBody::Group(item) => out.push(row(item)),
            BlockBody::Stroke(item) => out.push(row(item)),
            BlockBody::Text(item) | BlockBody::Tombstone(item) => out.push(row(item)),
            BlockBody::RootText(text) => out.extend(text.items.iter().map(|item| {
                let live = item.value.as_ref().map_or(1, |run| {
                    u64::try_from(run.text.text.chars().count().max(1)).unwrap()
                });
                (
                    Sequence::Text,
                    item.item_id,
                    span(item, live),
                    item.left_id,
                    item.right_id,
                )
            })),
            _ => {}
        }
    }
    out
}

/// the items whose right neighbor follows their left one only by the tiebreak
fn loosely_placed(page: &BlocksPage) -> Vec<(Sequence, CrdtId)> {
    let items = stated(page);
    let holder = |sequence: Sequence, id: CrdtId| {
        items.iter().position(|(found, start, span, _, _)| {
            *found == sequence
                && start.author == id.author
                && (start.counter..start.counter + span).contains(&id.counter)
        })
    };
    let mut out = Vec::new();
    for (index, (sequence, id, _, left, right)) in items.iter().enumerate() {
        if *left == CrdtId::END || *right == CrdtId::END {
            continue;
        }
        // ids reached from `left` without this item
        let mut reached = HashSet::from([*left]);
        let mut queue = vec![*left];
        while let Some(at) = queue.pop() {
            let mut next = Vec::new();
            if let Some(held) = holder(*sequence, at) {
                let (_, start, span, _, stated_right) = items[held];
                if held != index {
                    if at.counter + 1 < start.counter + span {
                        next.push(CrdtId::new(at.author, at.counter + 1));
                    } else {
                        next.push(stated_right);
                    }
                }
            }
            for (other, (found, start, _, stated_left, _)) in items.iter().enumerate() {
                if other != index && found == sequence && *stated_left == at {
                    next.push(*start);
                }
            }
            for id in next {
                if id != CrdtId::END && reached.insert(id) {
                    queue.push(id);
                }
            }
        }
        if !reached.contains(right) {
            out.push((*sequence, *id));
        }
    }
    out
}

#[test]
fn every_real_item_states_a_right_neighbor_its_left_precedes() {
    let mut items = 0;
    for path in all_pages() {
        let name = path.file_name().unwrap().to_string_lossy().into_owned();
        if name.starts_with("merge-") || name.starts_with("quirk-") {
            continue;
        }
        let bytes = std::fs::read(&path).unwrap();
        Page::read(&bytes).unwrap();
        if let Ok(page) = BlocksPage::read(&bytes) {
            items += stated(&page)
                .iter()
                .filter(|(_, _, _, left, right)| *left != CrdtId::END && *right != CrdtId::END)
                .count();
            assert_eq!(loosely_placed(&page), [], "{path:?}");
        }
    }
    eprintln!("checked {items} items placed between two others");
}

#[test]
fn a_highlight_made_new_reads_back_as_written() {
    use crate::files::page::blocks::{
        Block, BlockBody, SceneItem, SequenceItem, WireHighlight, WireString,
    };
    use crate::files::page::{Color, Rectangle};
    let highlight = WireHighlight::new(
        Color::Yellow,
        WireString::new("marked"),
        vec![Rectangle {
            x: 1.0,
            y: 2.0,
            width: 3.0,
            height: 4.0,
        }],
    );
    let page = BlocksPage::new(vec![Block {
        reserved: 0,
        min_version: 2,
        current_version: 2,
        body: BlockBody::Highlight(SceneItem {
            parent_id: LAYER,
            item: SequenceItem {
                item_id: id(1, 20),
                left_id: CrdtId::END,
                right_id: CrdtId::END,
                deleted_length: 0,
                value: Some(highlight),
            },
        }),
        tail: Vec::new(),
    }]);
    assert_eq!(BlocksPage::read(&page.to_bytes()).unwrap(), page);
}
