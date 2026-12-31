use super::scene::{compacted_tombstone, crdt_example};
use super::{
    after, all_pages, author_ids, draw, group_item, id, install, is_private, line_item, live,
    migration_info, page, page_info, read, scene_info, scene_tree, slot_held, stroke_ids,
    tablet_uuid, tree_node,
};
use crate::crdt::AuthorError;
use crate::entities::InstallId;
use crate::files::page::blocks::BlockBody;
use crate::files::page::blocks::BlocksPage;
use crate::files::page::blocks::CrdtId;
use crate::files::page::{
    At, Color, EditError, Highlight, LayerError, OpError, Page, ResolveError, TextError,
};
pub(super) use crate::test_support::stroke;

pub(super) const LAYER: CrdtId = CrdtId::new(0, 11);
pub(super) const OURS: &str = "9f0e2c1a-5b3d-4e6f-8a7b-0c1d2e3f4a5b";
pub(super) const OTHER: &str = "1a2b3c4d-5e6f-4a7b-8c9d-0e1f2a3b4c5d";
/// an install whose uuid sorts below [`OURS`] and prefers the same slot
pub(super) const CLASHING: &str = "1a2b3c4d-5e6f-4a7b-8c9d-0000000000d7";
/// the slot [`OURS`] and [`CLASHING`] prefer
pub(super) const OURS_SLOT: u8 = 236;
/// the slot [`OTHER`] prefers
pub(super) const OTHER_SLOT: u8 = 193;

/// the blocks every real one-layer page starts with, in the tablet's order
pub(super) fn tablet_blocks() -> Vec<(u8, u8, Vec<u8>)> {
    vec![
        (0x09, 1, author_ids(&[(&tablet_uuid(), 1)])),
        (0x00, 1, migration_info()),
        (0x0a, 1, page_info(Some(0))),
        (0x0d, 1, scene_info()),
        (0x01, 1, scene_tree(LAYER, CrdtId::ROOT)),
        (0x02, 2, tree_node(CrdtId::ROOT, "", false)),
        (0x02, 2, tree_node(LAYER, "Layer 1", false)),
        (
            0x04,
            1,
            group_item(CrdtId::ROOT, id(0, 13), CrdtId::END, CrdtId::END, LAYER),
        ),
    ]
}

/// a one-layer tablet page with strokes `1:14`, `1:15` and so on
pub(super) fn tablet_page(strokes: u64) -> BlocksPage {
    let point: &[(f32, f32)] = &[(1.0, 1.0)];
    let mut blocks = tablet_blocks();
    let mut left = CrdtId::END;
    for counter in 14..14 + strokes {
        blocks.push((
            0x05,
            2,
            line_item(LAYER, id(1, counter), left, CrdtId::END, Some(point)),
        ));
        left = id(1, counter);
    }
    read(&page(&blocks))
}

pub(super) fn highlight(text: &str) -> Highlight {
    Highlight {
        start: Some(0),
        length: Some(4),
        color: Color::from_code(3),
        text: text.to_owned(),
        rectangles: Vec::new(),
        color_rgba: None,
    }
}

fn slots(page: &BlocksPage) -> Vec<(u16, String)> {
    page.blocks
        .iter()
        .find_map(|block| match &block.body {
            BlockBody::AuthorIds(rows) => Some(
                rows.iter()
                    .map(|row| (row.author, row.install().to_string()))
                    .collect(),
            ),
            _ => None,
        })
        .unwrap_or_default()
}

/// write and reread a page, checking nothing is lost
pub(super) fn reread(page: &BlocksPage) -> BlocksPage {
    let reread = read(&page.to_bytes());
    assert_eq!(&reread, page);
    reread
}

fn block_types(page: &BlocksPage) -> Vec<u8> {
    page.blocks
        .iter()
        .map(|block| block.body.block_type())
        .collect()
}

#[test]
fn a_page_whose_counters_are_used_up_is_refused_rather_than_wrapped() {
    let point: &[(f32, f32)] = &[(1.0, 1.0)];
    for highest in [u64::MAX, u64::MAX - 1] {
        let mut blocks = tablet_blocks();
        blocks.push((
            0x05,
            2,
            line_item(LAYER, id(1, highest), CrdtId::END, CrdtId::END, Some(point)),
        ));
        let mut scene = live(&read(&page(&blocks)));
        assert_eq!(
            draw(&mut scene, OURS, LAYER, At::End, &stroke(1.0)),
            Err(LayerError::CountersUsedUp)
        );
    }
}

#[test]
fn a_new_id_is_past_the_ids_an_anchor_names_and_not_the_mark_of_a_line() {
    let after_anchor_to = |character: CrdtId| {
        let mut blocks = tablet_blocks();
        blocks.push((0x01, 1, scene_tree(id(1, 20), LAYER)));
        blocks.push((0x02, 2, tree_node(id(1, 20), "", true)));
        blocks.push((
            0x04,
            1,
            group_item(LAYER, id(1, 21), CrdtId::END, CrdtId::END, id(1, 20)),
        ));
        let mut page = read(&page(&blocks));
        for block in &mut page.blocks {
            if let BlockBody::TreeNode(node) = &mut block.body
                && let Some(anchor) = &mut node.anchor
            {
                anchor.id.value = character;
            }
        }
        let mut page = live(&page);
        draw(&mut page, OURS, LAYER, At::End, &stroke(1.0))
            .unwrap()
            .counter
    };
    let (first_line, last_line) = (id(0, (1 << 48) - 2), id(0, (1 << 48) - 1));
    assert_eq!(after_anchor_to(first_line), 22);
    assert_eq!(after_anchor_to(last_line), 22);
    assert_eq!(after_anchor_to(id(1, 30)), 31);
    assert_eq!(after_anchor_to(id(1, last_line.counter)), 1 << 48);
}

#[test]
fn takes_the_slot_its_uuid_prefers_past_any_in_use_and_keeps_the_rest() {
    let point: &[(f32, f32)] = &[(1.0, 1.0)];
    let mut blocks = tablet_blocks();
    blocks.push((
        0x05,
        2,
        line_item(
            LAYER,
            id(OURS_SLOT, 14),
            CrdtId::END,
            CrdtId::END,
            Some(point),
        ),
    ));
    let mut page = live(&read(&page(&blocks)));
    page.edit_as(install(OURS)).unwrap();
    page.edit_as(install(OTHER)).unwrap();
    page.edit_as(install(OURS)).unwrap();
    assert_eq!(slot_held(&page, OURS), Some(u16::from(OURS_SLOT + 1)));
    assert_eq!(slot_held(&page, OTHER), Some(u16::from(OTHER_SLOT)));
    let page = page.to_blocks();
    assert_eq!(
        slots(&page),
        [
            (1, "495ba59f-c943-2b5c-b455-3682f6948906".to_owned()),
            (u16::from(OTHER_SLOT), OTHER.to_owned()),
            (u16::from(OURS_SLOT + 1), OURS.to_owned()),
        ]
    );
    reread(&page);
}

#[test]
fn an_install_takes_one_slot_on_every_page() {
    let mut without_table = tablet_blocks();
    without_table.remove(0);
    for blocks in [
        tablet_page(2),
        read(&crdt_example()),
        read(&compacted_tombstone()),
        read(&page(&without_table)),
    ] {
        let mut page = live(&blocks);
        page.edit_as(install(OURS)).unwrap();
        page.edit_as(install(OTHER)).unwrap();
        assert_eq!(slot_held(&page, OURS), Some(u16::from(OURS_SLOT)));
        assert_eq!(slot_held(&page, OTHER), Some(u16::from(OTHER_SLOT)));
    }
    assert_eq!(crate::crdt::preferred_slot(CLASHING), u16::from(OURS_SLOT));
}

#[test]
fn adds_an_author_table_to_a_page_without_one() {
    let mut blocks = tablet_blocks();
    blocks.remove(0);
    let mut page = live(&read(&page(&blocks)));
    draw(&mut page, OURS, LAYER, At::End, &stroke(1.0)).unwrap();
    // the migration id 1:1 holds slot 1
    assert_eq!(slot_held(&page, OURS), Some(u16::from(OURS_SLOT)));
    let page = page.to_blocks();
    assert_eq!(slots(&page), [(u16::from(OURS_SLOT), OURS.to_owned())]);
    assert_eq!(block_types(&page)[..2], [0x09, 0x00]);
    reread(&page);
}

#[test]
fn counts_past_every_id_in_the_page() {
    let mut page = live(&read(&crdt_example()));
    let first = draw(&mut page, OURS, LAYER, At::End, &stroke(1.0)).unwrap();
    // the strokes' timestamp 1:99 is the highest id in the page
    assert_eq!(first, id(OURS_SLOT, 100));

    let mut page = live(&read(&compacted_tombstone()));
    assert_eq!(
        draw(&mut page, OURS, LAYER, At::End, &stroke(1.0)).unwrap(),
        id(OURS_SLOT, 100)
    );
    page.edit_as(install(OURS))
        .unwrap()
        .layer_at(LAYER)
        .unwrap()
        .rename("renamed")
        .unwrap();
    assert_eq!(
        draw(&mut page, OURS, LAYER, At::End, &stroke(2.0)).unwrap(),
        id(OURS_SLOT, 102)
    );

    let mut page = live(&read(&super::page(&tablet_blocks())));
    assert_eq!(
        draw(&mut page, OURS, LAYER, At::End, &stroke(1.0)).unwrap(),
        id(OURS_SLOT, 14)
    );
}

#[test]
fn places_strokes_at_the_end_after_an_item_and_at_the_start() {
    let mut page = live(&read(&crdt_example()));
    let last = draw(&mut page, OURS, LAYER, At::End, &stroke(1.0)).unwrap();
    let at = after(&page, id(1, 20));
    let middle = draw(&mut page, OURS, LAYER, at, &stroke(2.0)).unwrap();
    let first = draw(&mut page, OURS, LAYER, At::Start, &stroke(3.0)).unwrap();
    let at = after(&page, id(1, 17));
    let after_erased = draw(&mut page, OURS, LAYER, at, &stroke(4.0)).unwrap();
    let page = page.to_blocks();
    assert_eq!(
        stroke_ids(&page),
        [first, id(1, 20), middle, id(1, 21), after_erased, last]
    );
    assert_eq!(
        page.sequence(LAYER).unwrap(),
        [
            first,
            id(1, 14),
            id(1, 20),
            middle,
            id(1, 15),
            id(1, 18),
            id(1, 21),
            id(1, 16),
            id(1, 19),
            id(1, 17),
            after_erased,
            last,
        ]
    );
    reread(&page);
}

#[test]
fn places_strokes_around_a_compacted_run() {
    let mut page = live(&read(&compacted_tombstone()));
    let at = after(&page, id(1, 22));
    let after_run = draw(&mut page, OURS, LAYER, at, &stroke(2.0)).unwrap();
    let at_end = draw(&mut page, OURS, LAYER, At::End, &stroke(3.0)).unwrap();
    let sequence = page.to_blocks().sequence(LAYER).unwrap();
    let position = |item: CrdtId| sequence.iter().position(|found| *found == item).unwrap();
    assert!(position(id(1, 22)) < position(after_run));
    assert!(position(after_run) < position(id(1, 23)));
    assert_eq!(sequence.last(), Some(&at_end));

    let mut blocks = tablet_blocks();
    let mut erased = super::tombstone(LAYER, id(1, 14), CrdtId::END, CrdtId::END);
    let deleted_at = erased.len() - 4;
    erased[deleted_at..].copy_from_slice(&3u32.to_le_bytes());
    blocks.push((0x05, 2, erased));
    let mut page = live(&read(&super::page(&blocks)));
    let appended = draw(&mut page, OURS, LAYER, At::End, &stroke(1.0)).unwrap();
    let page = page.to_blocks();
    let BlockBody::Stroke(item) = &page.blocks.last().unwrap().body else {
        panic!("the stroke is the last block");
    };
    assert_eq!(
        (item.item.item_id, item.item.left_id),
        (appended, id(1, 16))
    );
}

#[test]
fn erases_the_way_the_tablet_does() {
    let mut page = live(&tablet_page(3));
    let erased = page.slot_of(id(1, 15)).unwrap();
    {
        let mut edit = page.edit_as(install(OURS)).unwrap();
        let mut layer = edit.layer_at(LAYER).unwrap();
        layer.erase([erased]).unwrap();
        layer.erase([erased]).unwrap();
    }
    let page = page.to_blocks();
    assert_eq!(stroke_ids(&page), [id(1, 14), id(1, 16)]);
    let erased = page
        .blocks
        .iter()
        .find_map(|block| match &block.body {
            BlockBody::Stroke(item) if item.item.item_id == id(1, 15) => Some(item),
            _ => None,
        })
        .unwrap();
    assert_eq!((erased.item.deleted_length, &erased.item.value), (1, &None));
    assert_eq!(slots(&page).len(), 2);
    reread(&page);

    let before = read(&compacted_tombstone());
    let mut page = live(&before);
    let erased = page.slot_of(id(1, 21)).unwrap();
    page.edit_as(install(OURS))
        .unwrap()
        .layer_at(LAYER)
        .unwrap()
        .erase([erased])
        .unwrap();
    assert_eq!(page.to_blocks().sequence(LAYER), before.sequence(LAYER));
}

#[test]
fn adds_renames_and_hides_layers() {
    let mut page = live(&tablet_page(1));
    let mut edit = page.edit_as(install(OURS)).unwrap();
    let mut added = edit.add_layer("Sketch").unwrap();
    let layer = added.node();
    assert_eq!(layer, id(OURS_SLOT, 100));
    let drawn = added.add_stroke_from(At::End, &stroke(1.0)).unwrap();
    added.set_visible(false).unwrap();
    edit.layer_at(LAYER).unwrap().rename("Ink").unwrap();
    assert!(edit.layer_at(id(9, 9)).is_none());
    let drawn = page.id_of(drawn).unwrap();
    let page = page.to_blocks();
    let scene = page.resolve().unwrap();
    let layers: Vec<_> = scene
        .layers()
        .map(|layer| (layer.id, layer.label, layer.visible))
        .collect();
    assert_eq!(
        layers,
        [
            (LAYER, Some("Ink"), Some(true)),
            (layer, Some("Sketch"), Some(false)),
        ]
    );
    assert_eq!(
        scene.strokes().map(|(id, _)| id).collect::<Vec<_>>(),
        [id(1, 14), drawn]
    );
    assert_eq!(
        block_types(&page),
        [
            0x09, 0x00, 0x0a, 0x0d, 0x01, 0x01, 0x02, 0x02, 0x02, 0x04, 0x04, 0x05, 0x05
        ]
    );
    reread(&page);
}

#[test]
fn adds_a_highlight() {
    let mut page = live(&tablet_page(1));
    let at = after(&page, id(1, 14));
    let added = page
        .edit_as(install(OURS))
        .unwrap()
        .layer_at(LAYER)
        .unwrap()
        .add_highlight(at, highlight("word"))
        .unwrap();
    let added = page.id_of(added).unwrap();
    let page = page.to_blocks();
    let scene = page.resolve().unwrap();
    let layer = scene.layers().next().unwrap();
    std::assert_matches!(
        layer.items.last(),
        Some(crate::files::page::blocks::NodeItem::Highlight { id, highlight })
            if *id == added && highlight.text.text == "word"
    );
    reread(&page);
}

#[test]
fn refuses_what_it_cannot_place() {
    let mut page = live(&tablet_page(1));
    let mut edit = page.edit_as(install(OURS)).unwrap();
    assert!(edit.layer_at(id(9, 9)).is_none());

    let mut damaged = tablet_blocks();
    damaged.push((
        0x05,
        2,
        line_item(LAYER, id(1, 14), id(1, 99), CrdtId::END, None),
    ));
    let mut page = live(&read(&super::page(&damaged)));
    assert_eq!(
        page.edit_as(install(OURS)).map(drop).unwrap_err(),
        EditError::ReadOnly
    );

    let mut full: Vec<(Vec<u8>, u16)> = Vec::new();
    for slot in 1..=255u16 {
        let uuid = format!("00000000-0000-0000-0000-{slot:012}");
        full.push((
            crate::files::page::blocks::AuthorId::new(install(&uuid), slot)
                .uuid
                .to_vec(),
            slot,
        ));
    }
    let rows: Vec<(&[u8], u16)> = full
        .iter()
        .map(|(uuid, slot)| (uuid.as_slice(), *slot))
        .collect();
    let page = read(&super::page(&[(0x09, 1, author_ids(&rows))]));
    let error = Page::read(&page.to_bytes())
        .unwrap()
        .edit_as(InstallId::parse(OURS).unwrap())
        .map(drop)
        .unwrap_err();
    std::assert_matches!(error, EditError::Authors(AuthorError::Full));
    assert!(
        std::error::Error::source(&error)
            .is_some_and(|source| source.downcast_ref::<AuthorError>().is_some())
    );
    let cycle = || ResolveError::NestedCycle { node: LAYER };
    assert!(std::error::Error::source(&LayerError::Damaged(Some(cycle()))).is_some());
    assert!(std::error::Error::source(&TextError::Damaged(None)).is_none());
    for (error, text) in [
        (
            EditError::Authors(AuthorError::Full).to_string(),
            "the page's author table takes no author",
        ),
        (EditError::ReadOnly.to_string(), "the page can only be read"),
        (
            EditError::TooLarge.to_string(),
            "the page has no room for another author",
        ),
        (
            LayerError::Damaged(Some(cycle())).to_string(),
            "the page is damaged",
        ),
        (
            LayerError::CountersUsedUp.to_string(),
            "the page's counters are used up",
        ),
        (
            LayerError::from(OpError::NodeNotFound(LAYER)).to_string(),
            "the page is damaged",
        ),
        (
            TextError::from(OpError::NoText).to_string(),
            "the page is damaged",
        ),
    ] {
        assert_eq!(error, text);
    }
}

/// a page two installs took turns on: each made a layer and a stroke, so their ids interleave
fn two_installs_in_turn() -> Vec<u8> {
    let point: &[(f32, f32)] = &[(1.0, 1.0)];
    let other = crate::files::page::blocks::AuthorId::new(install(OTHER), 2).uuid;
    let (second, third) = (id(2, 20), id(1, 21));
    // the tablet writes ids in the order they were made, not grouped by author
    let mut blocks = vec![
        (0x09, 1, author_ids(&[(&tablet_uuid(), 1), (&other, 2)])),
        (0x00, 1, migration_info()),
        (0x0a, 1, page_info(Some(0))),
        (0x0d, 1, scene_info()),
        (0x01, 1, scene_tree(LAYER, CrdtId::ROOT)),
        (0x01, 1, scene_tree(second, CrdtId::ROOT)),
        (0x01, 1, scene_tree(third, CrdtId::ROOT)),
        (0x02, 2, tree_node(CrdtId::ROOT, "", false)),
        (0x02, 2, tree_node(LAYER, "Layer 1", false)),
        (0x02, 2, tree_node(second, "Layer 2", false)),
        (0x02, 2, tree_node(third, "Layer 3", false)),
        (
            0x04,
            1,
            group_item(CrdtId::ROOT, id(0, 13), CrdtId::END, CrdtId::END, LAYER),
        ),
        (
            0x04,
            1,
            group_item(CrdtId::ROOT, id(2, 22), id(0, 13), CrdtId::END, second),
        ),
        (
            0x04,
            1,
            group_item(CrdtId::ROOT, id(1, 23), id(2, 22), CrdtId::END, third),
        ),
    ];
    let mut left = CrdtId::END;
    for stroke in [id(1, 14), id(2, 15), id(1, 16)] {
        blocks.push((
            0x05,
            2,
            line_item(LAYER, stroke, left, CrdtId::END, Some(point)),
        ));
        left = stroke;
    }
    page(&blocks)
}

#[test]
fn keeps_two_installs_ids_in_the_order_they_were_made() {
    let bytes = two_installs_in_turn();
    let original = read(&bytes);
    let mut sorted = original.clone();
    crate::files::page::ids::sort_blocks(&mut sorted.blocks);
    assert_eq!(sorted, original);
    assert!(
        crate::files::page::merge_pages(&bytes, &bytes)
            .unwrap()
            .to_bytes()
            == bytes,
        "the page changed merging with itself"
    );

    let mut edited = live(&original);
    draw(&mut edited, OURS, LAYER, At::End, &stroke(1.0)).unwrap();
    let edited = reread(&edited.to_blocks());
    let kept = edited
        .blocks
        .iter()
        .filter(|block| original.blocks.contains(block))
        .count();
    assert_eq!(
        kept,
        original.blocks.len() - 1,
        "only the author table changes"
    );
    let mut sorted = edited.clone();
    crate::files::page::ids::sort_blocks(&mut sorted.blocks);
    assert_eq!(sorted, edited);
}

#[test]
fn keeps_real_pages_in_the_tablets_block_order() {
    let mut checked = 0;
    for path in all_pages().into_iter().filter(|path| is_private(path)) {
        let bytes = std::fs::read(&path).unwrap();
        let Ok(original) = BlocksPage::read(&bytes) else {
            continue;
        };
        let mut sorted = original.clone();
        crate::files::page::ids::sort_blocks(&mut sorted.blocks);
        assert_eq!(sorted, original, "{path:?} is not in the tablet's order");

        let mut edited = live(&original);
        let live_stroke = original
            .resolve()
            .unwrap()
            .strokes()
            .next()
            .map(|(id, _)| edited.slot_of(id).unwrap());
        {
            let mut edit = edited.edit_as(install(OURS)).unwrap();
            let mut ours = edit.add_layer("ours").unwrap();
            ours.add_stroke_from(At::End, &stroke(2.0)).unwrap();
            let mut first = edit.layer_at(LAYER).unwrap();
            first.add_stroke_from(At::End, &stroke(1.0)).unwrap();
            if let Some(erased) = live_stroke {
                first.erase([erased]).unwrap();
            }
            first.rename("renamed").unwrap();
        }
        let edited = reread(&edited.to_blocks());
        let kept: Vec<_> = edited
            .blocks
            .iter()
            .filter(|block| original.blocks.contains(block))
            .collect();
        let unchanged: Vec<_> = original
            .blocks
            .iter()
            .filter(|block| edited.blocks.contains(block))
            .collect();
        assert_eq!(kept, unchanged, "{path:?} moved a block it did not change");
        assert_eq!(
            edited.resolve().unwrap().strokes().count(),
            original.resolve().unwrap().strokes().count() + 2 - usize::from(live_stroke.is_some()),
        );
        checked += 1;
    }
    if checked == 0 {
        eprintln!("note: no private pages; the tablet's block order is checked on none");
    }
}

#[test]
fn a_batch_of_strokes_that_does_not_fit_draws_none() {
    use crate::files::page::{EncodedStroke, Pen, PointBytes};
    let point: &[(f32, f32)] = &[(1.0, 1.0)];
    let mut blocks = tablet_blocks();
    blocks.push((
        0x05,
        2,
        line_item(
            LAYER,
            id(1, u64::MAX - 3),
            CrdtId::END,
            CrdtId::END,
            Some(point),
        ),
    ));
    let mut scene = Page::read(&page(&blocks)).unwrap();
    let before = scene.to_bytes();
    let points = [0u8; 14];
    let drawn = EncodedStroke::new(
        Pen::Fineliner,
        Color::Black,
        PointBytes::packed(&points).unwrap(),
    );
    {
        let mut edit = scene.edit_as(InstallId::parse(OURS).unwrap()).unwrap();
        let mut layer = edit.drawing_layer().unwrap();
        let three = [drawn, drawn, drawn];
        assert_eq!(
            layer.add_strokes(At::End, three),
            Err(LayerError::CountersUsedUp)
        );
        assert_eq!(layer.add_strokes(At::End, &three[..2]).unwrap().len(), 2);
    }
    assert_ne!(scene.to_bytes(), before);
    let strokes = scene
        .layers()
        .map(|layer| layer.strokes().count())
        .sum::<usize>();
    assert_eq!(
        strokes, 3,
        "the refused batch drew nothing, the next one two"
    );
}
