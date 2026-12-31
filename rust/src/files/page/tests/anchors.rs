//! strokes and highlights in groups anchored to the typed text

#[cfg(feature = "bindings")]
mod viewer;

use super::edit::{LAYER, OTHER, OURS, tablet_blocks};
use super::{
    BlockBody, BlocksPage, CrdtId, all_pages, body, group_item, id, install, line_item, page,
    root_text, scene_tree, tree_node, typist,
};
use crate::files::page::v6::LwwValue;
use crate::files::page::{
    At, Bounds, Color, DrawnId, EditOp, EncodedStroke, Highlight, LayerError, Page, PageChange,
    PageChanges, PageMut, ParagraphStyle, Pen, PointBytes, Rectangle, Slot, TextOffset, TextWidth,
};
use proptest::prelude::*;
use proptest::sample::Index;

const FIRST_LINE: CrdtId = CrdtId::FIRST_LINE;
const LAST_LINE: CrdtId = CrdtId::LAST_LINE;
/// the first line's baseline in body text, in the box [`root_text`] writes, 234 down
const BODY: f64 = 234.0 + 4.0 + 29.593_75;
/// from one paragraph of body text to the next
const STEP: f64 = 69.546_875;
/// from one line of a paragraph of body text to the next
const WRAPPED: f64 = 45.546_875;
/// where every group's stroke starts, as stored
const STORED: (f32, f32) = (10.25, -20.5);

/// the character `offset` of [`typed`]'s text
fn character(offset: u64) -> CrdtId {
    id(1, 1_000 + offset)
}

/// a group to put on a page
#[derive(Debug, Clone, Copy)]
struct Group {
    parent: CrdtId,
    anchor: Option<(CrdtId, u8, f32)>,
}

/// a group in the layer anchored to `character`, 100 to the left
fn anchored(character: CrdtId) -> Group {
    Group {
        parent: LAYER,
        anchor: Some((character, 2, -100.0)),
    }
}

/// the node of the group `index`
fn node(index: usize) -> CrdtId {
    id(1, 2_000 + index as u64)
}

fn anchor_node(node: CrdtId, (character, kind, origin_x): (CrdtId, u8, f32)) -> Vec<u8> {
    let mut bytes = tree_node(node, "", false);
    bytes.extend(body(|writer| {
        writer.subblock(7, |lww| {
            lww.tagged_id(1, id(1, 1));
            lww.tagged_id(2, character);
        });
        writer.subblock(8, |lww| {
            lww.tagged_id(1, id(1, 1));
            lww.tagged_u8(2, kind);
        });
        for (tag, value) in [(9, 35.748), (10, origin_x)] {
            writer.subblock(tag, |lww| {
                lww.tagged_id(1, id(1, 1));
                lww.tagged_f32(2, value);
            });
        }
    }));
    bytes
}

/// the runs of `text` as one run, or as none for an empty text
fn typed(text: &str) -> Vec<(CrdtId, CrdtId, CrdtId, u32, Option<&str>)> {
    if text.is_empty() {
        Vec::new()
    } else {
        vec![(character(0), CrdtId::END, CrdtId::END, 0, Some(text))]
    }
}

/// a page of the text block `text` with `groups`, each holding one stroke from [`STORED`]
fn page_of(text: Option<Vec<u8>>, groups: &[Group]) -> Page {
    let mut blocks = tablet_blocks();
    blocks.extend(text.map(|text| (0x07, 1, text)));
    for (index, group) in groups.iter().enumerate() {
        let (node, item) = (node(index), id(1, 3_000 + index as u64));
        blocks.push((0x01, 1, scene_tree(node, group.parent)));
        blocks.push((
            0x02,
            2,
            group.anchor.map_or_else(
                || tree_node(node, "", false),
                |anchor| anchor_node(node, anchor),
            ),
        ));
        blocks.push((
            0x04,
            1,
            group_item(group.parent, item, CrdtId::END, CrdtId::END, node),
        ));
        blocks.push((
            0x05,
            2,
            line_item(
                node,
                id(1, 4_000 + index as u64),
                CrdtId::END,
                CrdtId::END,
                Some(&[STORED, (0.0, 0.0)]),
            ),
        ));
    }
    let page = Page::read(&page(&blocks)).unwrap();
    assert!(!page.is_read_only());
    page
}

/// a page of `text` with a group anchored to each of `characters`
fn page_with(text: &str, characters: &[CrdtId]) -> Page {
    let groups: Vec<Group> = characters.iter().copied().map(anchored).collect();
    page_of(Some(root_text(&typed(text), &[])), &groups)
}

fn slot(page: &Page, group: usize) -> Slot {
    page.slot_of(id(1, 4_000 + group as u64)).unwrap()
}

/// where the stroke of the group `group` starts
fn place(page: &Page, group: usize) -> (f32, f32) {
    let first = page.stroke(slot(page, group)).unwrap().points().next();
    first.map(|point| (point.x, point.y)).unwrap()
}

/// where a stroke stored at [`STORED`] is in a group `x` across and `y` down
#[expect(clippy::cast_possible_truncation, reason = "a point is an f32")]
fn placed(x: f64, y: f64) -> (f32, f32) {
    (
        (f64::from(STORED.0) + x) as f32,
        (f64::from(STORED.1) + y) as f32,
    )
}

fn edit(page: &mut Page) -> PageMut<'_> {
    page.edit_as(typist()).unwrap()
}

/// two packed points from `x` and `y`
fn points(x: f32, y: f32) -> [u8; 28] {
    let mut bytes = [7; 28];
    for (point, by) in bytes.as_chunks_mut::<14>().0.iter_mut().zip([0.0, 1.5]) {
        point[..4].copy_from_slice(&(x + by).to_le_bytes());
        point[4..8].copy_from_slice(&(y + by).to_le_bytes());
    }
    bytes
}

fn line(points: &[u8]) -> EncodedStroke<'_> {
    EncodedStroke::new(
        Pen::Fineliner2,
        Color::Black,
        PointBytes::packed(points).unwrap(),
    )
}

/// the bytes of a stroke's points, as placed and as stored
fn bytes_of(page: &Page, slot: Slot) -> (Vec<u8>, Vec<u8>) {
    let points = page.stroke(slot).unwrap().stroke().points;
    let mut placed = Vec::new();
    points.write_to(&mut placed);
    (placed, points.stored().to_vec())
}

/// every stroke and highlight of a page, and its place
type Places = Vec<(DrawnId, Vec<u8>, Option<Bounds>, Vec<Rectangle>)>;

fn places(page: &Page) -> Places {
    page.layers()
        .flat_map(|layer| {
            let strokes = layer.strokes().map(|stroke| {
                (
                    stroke.id(),
                    bytes_of(page, stroke.slot()).0,
                    stroke.bounds(),
                    Vec::new(),
                )
            });
            let highlights = layer.highlights().map(|highlight| {
                (
                    highlight.id(),
                    Vec::new(),
                    None,
                    highlight.rectangles().collect(),
                )
            });
            strokes.chain(highlights).collect::<Vec<_>>()
        })
        .collect()
}

/// check that a page places what the bytes it writes do
fn check_fresh(page: &Page) {
    assert_eq!(places(page), places(&Page::read(&page.to_bytes()).unwrap()));
}

/// the nodes whose items `changes` give again
fn reset(page: &Page, changes: &PageChanges<'_>) -> Vec<CrdtId> {
    let PageChanges::Delta(changes) = changes else {
        panic!("a reset");
    };
    changes
        .clone()
        .filter_map(|change| match change {
            PageChange::NodeReset { node, .. } => page.node_of(*node),
            _ => None,
        })
        .collect()
}

#[test]
fn a_group_is_placed_by_the_baseline_of_its_characters_line() {
    // characters 0 to 3 are the first line with its newline, and 4 to 7 the second
    let page = page_with(
        "one\ntwo\nthree",
        &[
            character(0),
            character(3),
            character(4),
            character(7),
            character(12),
            FIRST_LINE,
            LAST_LINE,
        ],
    );
    for (group, lines) in [0.0, 0.0, 1.0, 1.0, 2.0, 0.0, 2.0].into_iter().enumerate() {
        assert_eq!(
            place(&page, group),
            placed(-100.0, f64::mul_add(lines, STEP, BODY)),
            "group {group}"
        );
    }
    let first = page.stroke(slot(&page, 0)).unwrap();
    let bounds = first.bounds().unwrap();
    let (x, y) = place(&page, 0);
    assert_eq!((bounds.max_x, bounds.min_y), (x, y));
    assert_eq!(first.points().next_back().unwrap().x, -100.0);
    check_fresh(&page);
}

#[test]
fn a_group_stays_on_the_line_its_erased_character_was_on() {
    // "two" is erased, then its newline too, which leaves the line above
    let mut page = page_with("one\ntwo\nthree", &[character(5), character(7)]);
    let offset = TextOffset::from_units;
    let mut writer = edit(&mut page);
    let mut text = writer
        .text()
        .or_create(crate::files::page::DeviceModel::Rm110)
        .unwrap();
    text.erase(offset(4)..offset(7)).unwrap();
    assert_eq!(place(&page, 0), placed(-100.0, BODY + STEP));
    check_fresh(&page);
    let mut writer = edit(&mut page);
    let mut text = writer
        .text()
        .or_create(crate::files::page::DeviceModel::Rm110)
        .unwrap();
    text.erase(offset(3)..offset(5)).unwrap();
    for group in [0, 1] {
        assert_eq!(place(&page, group), placed(-100.0, BODY));
    }
    check_fresh(&page);

    // a run read already erased, whose later ids no item names
    let erased = [
        (character(0), CrdtId::END, CrdtId::END, 0, Some("one\n")),
        (character(4), character(3), CrdtId::END, 5, None),
        (character(9), character(8), CrdtId::END, 0, Some("\nx")),
    ];
    let page = page_of(
        Some(root_text(&erased, &[])),
        &[anchored(character(6)), anchored(character(10))],
    );
    assert_eq!(place(&page, 0), placed(-100.0, BODY + STEP));
    assert_eq!(place(&page, 1), placed(-100.0, 2.0f64.mul_add(STEP, BODY)));
}

#[test]
fn each_paragraph_style_sets_its_own_lines() {
    let first = |ascent: f64| 234.0 + 4.0 + ascent;
    // the baseline of a second paragraph under one of body text
    let below = |gap: f64, ascent: f64| 234.0 + 4.0 + WRAPPED + gap + ascent;
    for (code, own, second) in [
        (0, BODY, below(24.0, 29.593_75)),
        (1, BODY, below(24.0, 29.593_75)),
        (2, first(59.187_5), below(88.0, 59.187_5)),
        (3, first(33.296_875), below(40.0, 33.296_875)),
        (4, BODY, below(24.0, 29.593_75)),
        (5, BODY, below(24.0, 29.593_75)),
        (6, BODY, below(24.0, 29.593_75)),
        (7, BODY, below(24.0, 29.593_75)),
        (10, BODY, below(24.0, 29.593_75)),
    ] {
        for (starts, offset, expected) in [(CrdtId::END, 0, own), (character(3), 4, second)] {
            let page = page_of(
                Some(root_text(
                    &typed("one\ntwo\nthree"),
                    &[(starts, id(1, 1), code)],
                )),
                &[anchored(character(offset))],
            );
            assert_eq!(place(&page, 0), placed(-100.0, expected), "style {code}");
        }
    }
    let page = page_of(
        Some(root_text(
            &typed("title\nbody"),
            &[(CrdtId::END, id(1, 1), 2)],
        )),
        &[anchored(LAST_LINE)],
    );
    assert_eq!(
        place(&page, 0),
        placed(-100.0, 234.0 + 4.0 + 76.0 + 24.0 + 29.593_75)
    );
}

#[test]
fn a_paragraph_that_wraps_takes_a_line_for_each_it_fills() {
    // the box is 936 wide, so 53 of a or 49 of b fit in the 928 inside it
    let text = format!("{}\n{}\nend", "a".repeat(53), "b".repeat(120));
    let page = page_with(
        &text,
        &[
            character(52),
            character(53),
            character(54),
            character(103),
            character(173),
            LAST_LINE,
        ],
    );
    for (group, (steps, wraps)) in [
        (0.0, 0.0),
        (0.0, 0.0),
        (1.0, 0.0),
        (1.0, 1.0),
        (1.0, 2.0),
        (2.0, 2.0),
    ]
    .into_iter()
    .enumerate()
    {
        assert_eq!(
            place(&page, group),
            placed(
                -100.0,
                f64::mul_add(steps, STEP, f64::mul_add(wraps, WRAPPED, BODY))
            ),
            "group {group}"
        );
    }
    // a line breaks after its last space, and spaces hang past its end
    let text = format!("{} {}   b", "a".repeat(30), "a".repeat(53));
    let page = page_with(
        &text,
        &[character(30), character(31), character(86), LAST_LINE],
    );
    for (group, wraps) in [0.0, 1.0, 1.0, 2.0].into_iter().enumerate() {
        assert_eq!(
            place(&page, group),
            placed(-100.0, f64::mul_add(wraps, WRAPPED, BODY)),
            "group {group}"
        );
    }
    // the width a tablet stamped is the one the box has
    let mut blocks = page.to_blocks();
    for block in &mut blocks.blocks {
        if let BlockBody::RootText(text) = &mut block.body {
            text.stamped_width = Some(LwwValue {
                timestamp: id(1, 1),
                value: 4_000.0,
            });
        }
    }
    let page = Page::read(&blocks.to_bytes()).unwrap();
    assert_eq!(place(&page, 3), placed(-100.0, BODY));
    // a line separator ends the line and not the paragraph
    let page = page_with("a\u{2028}b", &[character(1), character(2)]);
    assert_eq!(place(&page, 0), placed(-100.0, BODY));
    assert_eq!(place(&page, 1), placed(-100.0, BODY + WRAPPED));
}

#[test]
fn an_anchor_to_no_line_leaves_a_group_at_its_height() {
    let groups: Vec<Group> = [FIRST_LINE, LAST_LINE, character(0), CrdtId::END, id(9, 9)]
        .into_iter()
        .map(anchored)
        .collect();
    let page = page_of(None, &groups);
    for group in 0..groups.len() {
        assert_eq!(place(&page, group), STORED, "group {group}");
    }
    let page = page_with("text", &[id(9, 9), CrdtId::END, character(4)]);
    for group in 0..3 {
        assert_eq!(place(&page, group), placed(-100.0, 0.0), "group {group}");
    }
    let page = page_with("", &[FIRST_LINE, LAST_LINE]);
    for group in 0..2 {
        assert_eq!(place(&page, group), placed(-100.0, BODY), "group {group}");
    }
}

#[test]
fn text_added_to_a_page_places_the_groups_anchored_to_its_lines() {
    let mut page = page_of(None, &[anchored(FIRST_LINE), anchored(id(9, 9))]);
    let before = page.version();
    edit(&mut page)
        .text()
        .or_create(crate::files::page::DeviceModel::Rm110)
        .unwrap();
    assert_eq!(place(&page, 0), placed(-100.0, BODY));
    assert_eq!(place(&page, 1), placed(-100.0, 0.0));
    let mut moved = reset(&page, &page.changes_since(before));
    moved.sort_by_key(|node| node.key());
    assert_eq!(moved, [node(0), node(1)]);
    check_fresh(&page);
}

#[test]
fn a_nested_group_adds_to_the_place_of_the_one_around_it() {
    let nested = |anchor| Group {
        parent: node(0),
        anchor,
    };
    let mut page = page_of(
        Some(root_text(&typed("one\ntwo"), &[])),
        &[
            anchored(character(0)),
            nested(None),
            nested(Some((character(4), 2, 30.0))),
            Group {
                parent: LAYER,
                anchor: None,
            },
        ],
    );
    assert_eq!(place(&page, 1), placed(-100.0, BODY));
    assert_eq!(place(&page, 2), placed(-70.0, 2.0f64.mul_add(BODY, STEP)));
    assert_eq!(place(&page, 3), STORED);

    let layer = page.layers().next().unwrap().id();
    for group in [1, 2, 3] {
        let after = At::After(slot(&page, group));
        let bytes = points(3.0, 7.0);
        let added = edit(&mut page)
            .layer(layer)
            .unwrap()
            .add_stroke(after, &line(&bytes))
            .unwrap();
        let item = page.model().unwrap().item(added).unwrap();
        assert_eq!(item.parent, node(group));
        assert_eq!(bytes_of(&page, added).0, bytes);
    }
}

#[test]
fn a_kind_1_anchor_places_a_group_from_its_characters_left_edge() {
    let group = Group {
        parent: LAYER,
        anchor: Some((character(2), 1, 30.0)),
    };
    let mut page = page_of(Some(root_text(&typed("one"), &[])), &[group]);
    // the box is at -468, and o is 1163 and n 1194 64ths wide
    let left = -464.0 + (1163.0 + 1194.0) / 64.0;
    assert_eq!(place(&page, 0), placed(left, BODY));
    let moved = moved_by(&mut page, |text| {
        text.insert(TextOffset::START, "o").unwrap();
    });
    assert_eq!(moved, [node(0)]);
    assert_eq!(place(&page, 0), placed(left + 1163.0 / 64.0, BODY));
    moved_by(&mut page, |text| {
        text.set_paragraph_style(TextOffset::START, ParagraphStyle::Bullet)
            .unwrap();
    });
    assert_eq!(place(&page, 0), placed(left + 1163.0 / 64.0 + 48.0, BODY));
}

#[test]
fn a_position_that_is_not_finite_counts_as_none() {
    for off in [f32::NAN, f32::INFINITY, f32::NEG_INFINITY] {
        let group = Group {
            parent: LAYER,
            anchor: Some((character(0), 2, off)),
        };
        let page = page_of(Some(root_text(&typed("one"), &[])), &[group]);
        assert_eq!(place(&page, 0), placed(0.0, BODY), "origin {off}");

        let mut blocks = page_with("one", &[character(0)]).to_blocks();
        for block in &mut blocks.blocks {
            if let BlockBody::RootText(text) = &mut block.body {
                (text.pos_x, text.pos_y) = (f64::from(off), f64::from(off));
                text.width = off;
            }
        }
        let page = Page::read(&blocks.to_bytes()).unwrap();
        assert_eq!(
            place(&page, 0),
            placed(-100.0, 4.0 + 29.593_75),
            "box {off}"
        );
    }
}

#[test]
fn a_position_past_any_coordinate_counts_as_none() {
    let moved_to = |x: f64, y: f64, groups: &[Group]| {
        let mut blocks = page_of(Some(root_text(&typed("one"), &[])), groups).to_blocks();
        for block in &mut blocks.blocks {
            if let BlockBody::RootText(text) = &mut block.body {
                (text.pos_x, text.pos_y) = (x, y);
            }
        }
        Page::read(&blocks.to_bytes()).unwrap()
    };
    let around = anchored(character(0));
    let inside = Group {
        parent: node(0),
        anchor: Some((character(0), 2, -100.0)),
    };
    for far in [1e39, -1e39, f64::MAX] {
        let mut page = moved_to(far, far, &[around]);
        assert_eq!(place(&page, 0), placed(-100.0, 4.0 + 29.593_75));
        let bytes = points(12.5, 400.0);
        let after = At::After(slot(&page, 0));
        let layer = page.layers().next().unwrap().id();
        let added = edit(&mut page)
            .layer(layer)
            .unwrap()
            .add_stroke(after, &line(&bytes))
            .unwrap();
        assert_eq!(bytes_of(&page, added).0, bytes);
        check_fresh(&page);
    }
    // each in range, and not both together
    let page = moved_to(0.0, 3e38, &[around, inside]);
    assert_eq!(place(&page, 1), placed(-200.0, 0.0));
}

#[test]
fn text_up_to_the_last_id_is_laid_out() {
    let first = id(1, u64::MAX - 3);
    let runs = [(first, CrdtId::END, CrdtId::END, 0, Some("ab\nc"))];
    let page = page_of(Some(root_text(&runs, &[])), &[anchored(id(1, u64::MAX))]);
    assert_eq!(place(&page, 0), placed(-100.0, BODY + STEP));
    let bottom = page.content_bounds().unwrap().max_y;
    assert!((f64::from(bottom) - (234.0 + 4.0 + STEP + WRAPPED)).abs() < 1e-3);
}

#[test]
fn a_new_id_is_past_the_ids_on_a_page_with_ink_anchored_to_its_last_line() {
    let bytes = std::fs::read(super::fixture("rm/anchors-erased.rm")).unwrap();
    let mut page = Page::read(&bytes).unwrap();
    let layer = page.layers().next().unwrap().id();
    let added = edit(&mut page)
        .layer(layer)
        .unwrap()
        .add_stroke(At::End, &line(&points(0.0, 0.0)))
        .unwrap();
    assert_eq!(page.id_of(added).unwrap().counter, 443);
}

#[test]
fn a_highlight_in_a_group_and_the_pages_size_are_where_the_tablet_shows_them() {
    let mut page = page_with(&"\n".repeat(40), &[LAST_LINE]);
    let baseline = 40.0f64.mul_add(STEP, BODY);
    let stored = Rectangle {
        x: 100.0,
        y: 2.0 + baseline,
        width: 40.0,
        height: 20.0,
    };
    let layer = page.layers().next().unwrap().id();
    let after = At::After(slot(&page, 0));
    let slot = edit(&mut page)
        .layer(layer)
        .unwrap()
        .add_highlight(after, Highlight::new(Color::Yellow, "word", vec![stored]))
        .unwrap();
    let held = page.highlight(slot).unwrap();
    assert_eq!(held.highlight.rectangles[0].x, 200.0);
    assert!((held.highlight.rectangles[0].y - 2.0).abs() < 1e-9);
    assert_eq!(held.rectangles().collect::<Vec<_>>(), [stored]);
    assert_eq!(held.to_highlight().rectangles, [stored]);
    assert_eq!(
        (held.text(), held.color(), held.color_rgba()),
        ("word", Color::Yellow, None)
    );
    assert_eq!((held.start(), held.length()), (None, None));
    check_fresh(&page);

    #[cfg(feature = "template")]
    assert_eq!(
        f64::from(
            page.geometry()
                .size(&crate::files::Orientation::Portrait)
                .page_height()
        ),
        (baseline + 22.0).ceil()
    );
    let bounds = page.content_bounds().unwrap();
    assert!(f64::from(bounds.max_y) > baseline + 21.9, "{bounds:?}");
    // the text ends under the last line, and the highlight 22 below its baseline reaches further
    assert!(f64::from(bounds.max_y) < baseline + 22.1, "{bounds:?}");
}

#[test]
fn an_item_after_one_in_a_group_joins_the_group() {
    let mut page = page_with("one\ntwo", &[character(4)]);
    page.keep_ops();
    let layer = page.layers().next().unwrap().id();
    let first = slot(&page, 0);
    let bytes = points(12.75, 400.0);
    let mut writer = edit(&mut page);
    let mut writer = writer.layer(layer).unwrap();
    let joined = writer.add_stroke(At::After(first), &line(&bytes)).unwrap();
    let more: Vec<Slot> = writer
        .add_strokes(At::After(joined), [line(&bytes), line(&bytes)])
        .unwrap()
        .collect();
    let ends = [At::Start, At::End].map(|at| writer.add_stroke(at, &line(&bytes)).unwrap());
    let parent = |slot: Slot| page.model().unwrap().item(slot).unwrap().parent;
    for slot in [joined, more[0], more[1]] {
        assert_eq!(parent(slot), node(0));
        let (placed, stored) = bytes_of(&page, slot);
        assert_eq!(placed, bytes);
        assert_ne!(stored, bytes);
    }
    for slot in ends {
        assert_eq!(parent(slot), LAYER);
        assert_eq!(bytes_of(&page, slot), (bytes.to_vec(), bytes.to_vec()));
    }
    check_fresh(&page);

    // the ops hold what is stored, so a replay of them saved gives the same page
    let mut again = page_with("one\ntwo", &[character(4)]);
    for op in page.take_ops() {
        again
            .apply(&EditOp::from_bytes(&op.to_bytes()).unwrap())
            .unwrap();
    }
    assert_eq!(again.to_bytes(), page.to_bytes());
    assert_eq!(places(&again), places(&page));

    let mut writer = edit(&mut page);
    let mut other = writer.add_layer("other").unwrap();
    assert_eq!(
        other.add_stroke(At::After(first), &line(&bytes)),
        Err(LayerError::SlotNotFound(first))
    );
}

#[test]
fn an_edit_an_older_version_saved_replays_as_it_was_stored() {
    let bytes = points(1.0, 2.0);
    let op = |node: CrdtId, counter: u64| EditOp::AddStroke {
        node,
        id: id(1, counter),
        left: CrdtId::END,
        right: CrdtId::END,
        stroke: (&line(&bytes)).into(),
    };
    let mut page = page_with("one", &[character(0)]);
    page.apply(&op(node(0), 9_000)).unwrap();
    page.apply(&op(LAYER, 9_001)).unwrap();
    for counter in [9_000, 9_001] {
        assert_eq!(
            bytes_of(&page, page.slot_of(id(1, counter)).unwrap()).1,
            bytes
        );
    }
    check_fresh(&page);
}

#[test]
fn a_stroke_copied_from_a_group_keeps_its_place_and_in_its_group_its_bytes() {
    let source = page_with("one\ntwo", &[character(0), character(4)]);
    let mut page = source.clone();
    let layer = page.layers().next().unwrap().id();
    let read = source.stroke(slot(&source, 0)).unwrap().stroke();
    let targets = [
        At::After(slot(&page, 0)),
        At::After(slot(&page, 1)),
        At::End,
    ];
    let mut writer = edit(&mut page);
    let copies = targets.map(|at| writer.layer(layer).unwrap().add_stroke(at, &read).unwrap());
    let (placed, stored) = bytes_of(&source, slot(&source, 0));
    for copy in copies {
        assert_eq!(bytes_of(&page, copy).0, placed);
        assert_eq!(page.stroke(copy).unwrap().stroke(), read);
    }
    assert_eq!(bytes_of(&page, copies[0]).1, stored);
    assert_ne!(bytes_of(&page, copies[1]).1, stored);
    assert_eq!(bytes_of(&page, copies[2]).1, placed);

    let mut blank = Page::blank(crate::files::page::DeviceModel::Rm110);
    let copy = edit(&mut blank)
        .drawing_layer()
        .unwrap()
        .add_stroke(At::End, &read)
        .unwrap();
    assert_eq!(bytes_of(&blank, copy).1, placed);
    assert_ne!(read, line(&stored));
}

/// edit the typed text of `page`, returning the groups the changes give again
fn moved_by(
    page: &mut Page,
    change: impl FnOnce(&mut crate::files::page::TextMut<'_>),
) -> Vec<CrdtId> {
    let before = page.version();
    let mut writer = edit(page);
    change(
        &mut writer
            .text()
            .or_create(crate::files::page::DeviceModel::Rm110)
            .unwrap(),
    );
    check_fresh(page);
    reset(page, &page.changes_since(before))
}

#[test]
fn a_text_edit_tells_of_each_group_it_moved_and_of_no_other() {
    let long = "a".repeat(52);
    let mut page = page_with(
        &format!("{long}\ntwo\nthree"),
        &[character(0), character(53), character(57), LAST_LINE],
    );
    let at = TextOffset::from_units;
    let lower = [node(1), node(2), node(3)];
    assert_eq!(
        moved_by(&mut page, |text| text.insert(at(0), "a").unwrap()),
        []
    );
    // the 54th character wraps
    let mut moved = moved_by(&mut page, |text| text.insert(at(0), "a").unwrap());
    moved.sort_by_key(|node| node.key());
    assert_eq!(moved, lower);
    assert_eq!(place(&page, 1), placed(-100.0, BODY + STEP + WRAPPED));
    let after_two = 55 + 3;
    let mut moved = moved_by(&mut page, |text| text.insert(at(after_two), "\n").unwrap());
    moved.sort_by_key(|node| node.key());
    assert_eq!(moved, lower[1..]);
    // a format with text after it, which is shown as a reset of the text
    let mut moved = moved_by(&mut page, |text| {
        text.insert_formatted(
            at(after_two),
            "\nmore\n",
            crate::files::page::TextFormat::Bold,
        )
        .unwrap();
    });
    moved.sort_by_key(|node| node.key());
    moved.dedup();
    assert_eq!(moved, lower[1..]);
    let mut moved = moved_by(&mut page, |text| {
        text.set_paragraph_style(at(0), ParagraphStyle::Heading)
            .unwrap();
    });
    moved.sort_by_key(|node| node.key());
    assert_eq!(moved, [node(0), node(1), node(2), node(3)]);
    assert_eq!(
        moved_by(&mut page, |text| {
            text.set_paragraph_style(at(0), ParagraphStyle::Heading)
                .unwrap();
        }),
        []
    );
    // 27 characters of the heading fit on a line of the medium column, and 21 of the narrow one
    let mut moved = moved_by(&mut page, |text| text.set_width(TextWidth::Narrow).unwrap());
    moved.sort_by_key(|node| node.key());
    assert_eq!(moved, lower);
}

#[test]
fn a_replay_tells_of_each_group_it_moved() {
    let mut edited = page_with("one\ntwo\nthree", &[character(0), character(4), LAST_LINE]);
    let mut replayed = edited.clone();
    edited.keep_ops();
    for style in [
        ParagraphStyle::Heading,
        ParagraphStyle::Plain,
        ParagraphStyle::Bold,
    ] {
        moved_by(&mut edited, |writer| {
            writer
                .set_paragraph_style(TextOffset::from_units(4), style)
                .unwrap();
        });
    }
    let before = replayed.version();
    replayed
        .replay(edited.take_ops().map(Ok), |error| error)
        .unwrap();
    assert_eq!(places(&replayed), places(&edited));
    let mut moved = reset(&replayed, &replayed.changes_since(before));
    moved.sort_by_key(|node| node.key());
    assert_eq!(moved, [node(1), node(2)]);

    // what was replayed before an op that is refused is placed too
    let insert = EditOp::Format {
        id: id(1, 9_000),
        left: id(9, 9),
        right: CrdtId::END,
        code: 1,
    };
    moved_by(&mut edited, |writer| {
        writer.insert(TextOffset::START, "\n").unwrap();
    });
    assert!(
        replayed
            .replay(edited.take_ops().chain([insert]).map(Ok), |error| error)
            .is_err()
    );
    assert_eq!(places(&replayed), places(&edited));
}

#[test]
fn a_format_code_moves_a_group_anchored_to_it() {
    let mut page = page_with("one\ntwo", &[character(4), id(9, 9)]);
    page.apply(&EditOp::Format {
        id: id(9, 9),
        left: character(5),
        right: character(6),
        code: 1,
    })
    .unwrap();
    assert_eq!(place(&page, 0), placed(-100.0, BODY + STEP));
    assert_eq!(place(&page, 1), placed(-100.0, BODY + STEP));
    check_fresh(&page);
}

#[test]
fn erasing_a_group_from_a_page_lets_go_of_its_place() {
    let mut page = page_with("one", &[character(0)]);
    page.apply(&EditOp::Erase {
        items: vec![id(1, 3_000)],
    })
    .unwrap();
    assert_eq!(places(&page), []);
    check_fresh(&page);
    assert_eq!(
        moved_by(&mut page, |text| text
            .insert(TextOffset::START, "\n")
            .unwrap()),
        []
    );
}

#[test]
fn a_merge_places_groups_by_the_newest_anchor_and_text() {
    let base = page_with("one\ntwo", &[character(4)]).to_blocks();
    let mut ours = base.clone();
    for block in &mut ours.blocks {
        if let BlockBody::TreeNode(node) = &mut block.body
            && let Some(anchor) = &mut node.anchor
        {
            anchor.origin_x.timestamp = id(1, 5_000);
            anchor.origin_x.value = 50.0;
        }
    }
    let mut merged = Page::read(&ours.to_bytes()).unwrap();
    let mut theirs = Page::read(&base.to_bytes()).unwrap();
    moved_by(&mut theirs, |text| {
        text.insert(TextOffset::START, "\n").unwrap();
    });
    merged.merge(&theirs).unwrap();
    assert_eq!(place(&merged, 0), placed(50.0, 2.0f64.mul_add(STEP, BODY)));
    check_fresh(&merged);
}

#[test]
fn every_real_page_places_its_groups_as_its_bytes_do_and_writes_them_back() {
    for path in all_pages() {
        let bytes = std::fs::read(&path).unwrap();
        let page = Page::read(&bytes).unwrap();
        check_fresh(&page);
        let anchored =
            page.to_blocks().blocks.iter().any(
                |block| matches!(&block.body, BlockBody::TreeNode(node) if node.anchor.is_some()),
            );
        let raw = |stroke: crate::files::page::StrokeRef<'_>| {
            let (placed, stored) = bytes_of(&page, stroke.slot());
            placed == stored
        };
        if !anchored {
            assert!(
                page.layers().flat_map(|layer| layer.strokes()).all(raw),
                "{path:?} moves a stroke with no anchor"
            );
        }
        assert_eq!(page.to_bytes(), bytes, "{path:?}");
    }
}

/// a random edit of a page of anchored groups
#[derive(Debug, Clone)]
enum Op {
    Replace(Index, Index, String),
    Style(Index, u8),
    Formatted(Index, String),
    Width(u8),
    Stroke(Index, (f32, f32)),
    Highlight(Index),
    Erase(Index),
}

fn any_text() -> impl Strategy<Value = String> {
    proptest::string::string_regex(
        "(\n|[a-c ]|[a-c]{40}|[a-c]{9} [a-c]{30} |\u{2028}|\u{1f600}){0,4}",
    )
    .unwrap()
}

fn any_op() -> impl Strategy<Value = Op> {
    let index = any::<Index>;
    let place = (-900.0f32..900.0, -100.0f32..9_000.0);
    prop_oneof![
        6 => (index(), index(), any_text()).prop_map(|(from, to, text)| Op::Replace(from, to, text)),
        2 => (index(), 0u8..11).prop_map(|(at, style)| Op::Style(at, style)),
        1 => (index(), any_text()).prop_map(|(at, text)| Op::Formatted(at, text)),
        1 => (0u8..4).prop_map(Op::Width),
        3 => (index(), place).prop_map(|(at, place)| Op::Stroke(at, place)),
        1 => index().prop_map(Op::Highlight),
        1 => index().prop_map(Op::Erase),
    ]
}

fn any_groups() -> impl Strategy<Value = Vec<Group>> {
    let character = prop_oneof![
        6 => (0u64..14).prop_map(character),
        1 => Just(FIRST_LINE),
        1 => Just(LAST_LINE),
        1 => Just(id(9, 9)),
    ];
    let anchor = proptest::option::weighted(0.8, (character, 0u8..5, -900.0f32..900.0));
    proptest::collection::vec((any::<Index>(), anchor), 1..6).prop_map(|groups| {
        groups
            .into_iter()
            .enumerate()
            .map(|(index, (parent, anchor))| Group {
                parent: match parent.index(index * 2 + 2) {
                    nested if nested < index => node(nested),
                    _ => LAYER,
                },
                anchor,
            })
            .collect()
    })
}

/// apply `op` as the install `uuid`
fn apply(page: &mut Page, uuid: &str, op: &Op) {
    let (starts, end) = {
        let text = page.text().unwrap();
        let mut units = 0;
        let mut starts = vec![0];
        starts.extend(text.chars().map(|one| {
            units += one.len_utf16();
            units
        }));
        (starts, units)
    };
    let at = |index: &Index| TextOffset::from_units(starts[index.index(starts.len())]);
    assert_eq!(starts.last(), Some(&end));
    let layer = page.layers().next().unwrap().id();
    let slots: Vec<Slot> = page.layers().next().unwrap().drawn();
    let after = |index: &Index| match index.index(slots.len() + 2) {
        0 => At::Start,
        1 => At::End,
        next => At::After(slots[next - 2]),
    };
    let mut writer = page.edit_as(install(uuid)).unwrap();
    if let Op::Stroke(index, (x, y)) = op {
        let bytes = points(*x, *y);
        let slot = writer
            .layer(layer)
            .unwrap()
            .add_stroke(after(index), &line(&bytes))
            .unwrap();
        // converted to the group and back
        let (placed, _) = bytes_of(page, slot);
        for (placed, given) in placed
            .as_chunks::<14>()
            .0
            .iter()
            .zip(bytes.as_chunks::<14>().0)
        {
            for field in [0..4, 4..8] {
                let of = |bytes: &[u8]| f32::from_le_bytes(bytes.try_into().unwrap());
                let (placed, given) = (of(&placed[field.clone()]), of(&given[field]));
                assert!((placed - given).abs() <= 0.001, "{placed} for {given}");
            }
            assert_eq!(placed[8..], given[8..]);
        }
        return;
    }
    if let Op::Highlight(index) = op {
        let rectangle = Rectangle {
            x: 1.5,
            y: 700.25,
            width: 3.0,
            height: 4.0,
        };
        writer
            .layer(layer)
            .unwrap()
            .add_highlight(
                after(index),
                Highlight::new(Color::Yellow, "", vec![rectangle]),
            )
            .unwrap();
        return;
    }
    if let Op::Erase(index) = op {
        if !slots.is_empty() {
            writer
                .layer(layer)
                .unwrap()
                .erase([slots[index.index(slots.len())]])
                .unwrap();
        }
        return;
    }
    let mut text = writer
        .text()
        .or_create(crate::files::page::DeviceModel::Rm110)
        .unwrap();
    match op {
        Op::Replace(from, to, inserted) => {
            let (from, to) = (at(from), at(to));
            text.replace(from.min(to)..from.max(to), inserted).unwrap();
        }
        Op::Style(index, style) => {
            text.set_paragraph_style(at(index), ParagraphStyle::from_code(*style))
                .unwrap();
        }
        Op::Formatted(index, inserted) => {
            text.insert_formatted(at(index), inserted, crate::files::page::TextFormat::Bold)
                .unwrap();
        }
        Op::Width(code) => text.set_width(TextWidth::from_code(*code)).unwrap(),
        Op::Stroke(..) | Op::Highlight(_) | Op::Erase(_) => {}
    }
}

proptest! {
    #![proptest_config(crate::proptest_config(128))]

    /// the place of every stroke and highlight, kept up to date over edits, is the one the
    /// written bytes give, and a viewer told of the changes shows it
    #[test]
    fn edits_and_merges_keep_every_group_in_its_place(
        text in any_text(),
        groups in any_groups(),
        ours in proptest::collection::vec(any_op(), 0..14),
        theirs in proptest::collection::vec(any_op(), 0..6),
    ) {
        let text = format!("{text}\nmore\n\nend");
        let mut page = page_of(Some(root_text(&typed(&text), &[])), &groups);
        let base = page.clone();
        let mut other = page.clone();
        page.keep_ops();
        #[cfg(feature = "bindings")]
        let mut viewer = viewer::Viewer::default();
        #[cfg(feature = "bindings")]
        viewer.update(&page);
        for op in &ours {
            apply(&mut page, OURS, op);
            check_fresh(&page);
            #[cfg(feature = "bindings")]
            {
                viewer.update(&page);
                let mut whole = viewer::Viewer::default();
                whole.update(&page);
                prop_assert_eq!(viewer.shown(), whole.shown());
            }
        }
        // what undoing nothing does: the page read again and the kept ops made on it
        let mut replayed = base;
        #[cfg(feature = "bindings")]
        let mut watcher = viewer::Viewer::default();
        #[cfg(feature = "bindings")]
        watcher.update(&replayed);
        replayed.replay(page.take_ops().map(Ok), |error| error).unwrap();
        prop_assert_eq!(places(&replayed), places(&page));
        #[cfg(feature = "bindings")]
        {
            watcher.update(&replayed);
            let mut whole = viewer::Viewer::default();
            whole.update(&replayed);
            prop_assert_eq!(watcher.shown(), whole.shown());
        }
        for op in &theirs {
            apply(&mut other, OTHER, op);
        }
        let mut merged = page.clone();
        merged.merge(&other).unwrap();
        check_fresh(&merged);
        other.merge(&page).unwrap();
        prop_assert_eq!(places(&merged), places(&other));
    }

    /// a stroke read from a group and put back there has the bytes it had, and one that went
    /// through placed bytes is where it was
    #[test]
    fn a_stroke_put_back_in_its_group_is_unchanged(
        origin_x in -2_000.0f32..2_000.0,
        lines in 0usize..60,
        (x, y) in (-5_000.0f32..5_000.0, -5_000.0f32..5_000.0),
    ) {
        let group = Group { parent: LAYER, anchor: Some((LAST_LINE, 2, origin_x)) };
        let mut page = page_of(Some(root_text(&typed(&"\n".repeat(lines)), &[])), &[group]);
        let stored = points(x, y);
        page.apply(&EditOp::AddStroke {
            node: node(0),
            id: id(1, 9_000),
            left: CrdtId::END,
            right: CrdtId::END,
            stroke: (&line(&stored)).into(),
        }).unwrap();
        let first = page.slot_of(id(1, 9_000)).unwrap();
        let source = page.clone();
        let read = source.stroke(first).unwrap().stroke();
        let layer = page.layers().next().unwrap().id();
        let same = edit(&mut page).layer(layer).unwrap().add_stroke(At::After(first), &read).unwrap();
        prop_assert_eq!(bytes_of(&page, same).1, stored);

        let (placed, _) = bytes_of(&page, first);
        let through = edit(&mut page).layer(layer).unwrap()
            .add_stroke(At::After(first), &line(&placed)).unwrap();
        let (again, back) = bytes_of(&page, through);
        for (bytes, given, by) in [(&again, &placed, 0.0005), (&back, &stored.to_vec(), 0.0005)] {
            for (one, two) in bytes.as_chunks::<14>().0.iter().zip(given.as_chunks::<14>().0) {
                for field in [0..4, 4..8] {
                    let of = |bytes: &[u8]| f32::from_le_bytes(bytes.try_into().unwrap());
                    prop_assert!((of(&one[field.clone()]) - of(&two[field])).abs() <= by);
                }
            }
        }
    }
}

/// a page copied whole keeps its text and its anchors, so its groups stay where they were
#[test]
fn a_page_copied_as_blocks_places_its_groups_alike() {
    let page = page_with("one\ntwo", &[character(4)]);
    let copy = Page::try_from(&BlocksPage::read(&page.to_bytes()).unwrap()).unwrap();
    assert_eq!(places(&copy), places(&page));
}
