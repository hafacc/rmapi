//! the layers, strokes and typed text a [`Page`] hands out

use super::at_units;
use super::{TABLET, all_pages};
use crate::entities::InstallId;
use crate::files::page::FIRST_LAYER_NAME;
use crate::files::page::TextOffset;
use crate::files::page::blocks::BlocksPage;
use crate::files::page::blocks::{CrdtId, NodeItem, SceneNode};
use crate::files::page::{
    At, Color, DeviceModel, EditError, EditOp, EncodedStroke, Highlight, InlineFormat, LayerError,
    LayerId, Page, PageChange, PageChanges, PageMut, ParagraphStyle, Pen, PointBytes, Slot,
    TextBox, TextEntry, TextError,
};
use std::assert_matches;

const OURS: &str = "0f1e2d3c-4b5a-4968-8778-695a4b3c2d1e";

/// the page, to edit as [`OURS`]
fn edit(page: &mut Page) -> PageMut<'_> {
    page.edit_as(InstallId::parse(OURS).unwrap()).unwrap()
}

/// the id of the layer at `index` of the page's layers
fn layer_at(page: &Page, index: usize) -> LayerId {
    page.layers().nth(index).unwrap().id()
}

fn line(points: &[u8]) -> EncodedStroke<'_> {
    EncodedStroke::new(
        Pen::Fineliner2,
        Color::Black,
        PointBytes::packed(points).unwrap(),
    )
}

fn handles(page: &Page, layer: usize) -> Vec<Slot> {
    let layer = page.layers().nth(layer).unwrap();
    layer.strokes().map(|stroke| stroke.slot()).collect()
}

/// the ids of the strokes and highlights a resolved node shows, nested ones included
fn drawn_ids(node: &SceneNode<'_>, strokes: &mut Vec<CrdtId>, highlights: &mut Vec<CrdtId>) {
    for item in &node.items {
        match item {
            NodeItem::Node(child) => drawn_ids(child, strokes, highlights),
            NodeItem::Stroke { id, .. } => strokes.push(*id),
            NodeItem::Highlight { id, .. } => highlights.push(*id),
            NodeItem::Text { .. } => {}
        }
    }
}

#[test]
fn a_blank_page_has_no_layers_until_one_is_drawn_on() {
    let mut page = Page::empty();
    assert_eq!(page.layers().count(), 0);

    page.keep_ops();
    let layer = edit(&mut page).drawing_layer().unwrap().node();
    assert_eq!(layer, CrdtId::new(0, 11), "the id the tablet gives");
    assert_eq!(page.take_ops().count(), 2, "the author and the layer");
    let again = edit(&mut page).drawing_layer().unwrap().node();
    assert_eq!(again, CrdtId::new(0, 11));
    assert_eq!(page.take_ops().count(), 0, "the layer is made once");

    let layers: Vec<_> = page.layers().collect();
    assert_eq!(layers.len(), 1);
    assert_eq!(layers[0].name(), FIRST_LAYER_NAME);
    assert!(layers[0].is_visible());
    assert!(!layers[0].is_current());
    let first = layers[0].id();
    assert_eq!(edit(&mut page).layer(first).unwrap().id(), first);
    assert!(edit(&mut page).layer_at(CrdtId::new(9, 9)).is_none());
}

#[test]
fn a_layer_draws_erases_and_changes_itself() {
    let mut page = Page::blank(DeviceModel::Rm02a);
    let points = [0u8; 28];
    let mut editing = edit(&mut page);
    let mut second = editing.add_layer("second").unwrap();
    let first = second.add_stroke(At::End, &line(&points)).unwrap();
    let before = second.add_stroke(At::Start, &line(&points)).unwrap();
    let between = second
        .add_stroke(At::After(before), &line(&points))
        .unwrap();
    let marked = second
        .add_highlight(At::End, Highlight::new(Color::Yellow, "word", Vec::new()))
        .unwrap();
    second.rename("ink").unwrap();
    second.set_visible(false).unwrap();
    second.make_current().unwrap();
    let id = second.id();

    assert_eq!(handles(&page, 0), []);
    assert_eq!(handles(&page, 1), [before, between, first]);
    let layer = page.layers().nth(1).unwrap();
    assert_eq!(layer.id(), id);
    assert_eq!(layer.name(), "ink");
    assert!(!layer.is_visible());
    assert!(layer.is_current());
    assert!(!page.layers().next().unwrap().is_current());
    let highlights: Vec<_> = layer.highlights().collect();
    assert_eq!(highlights.len(), 1);
    assert_eq!(highlights[0].slot(), marked);
    assert_eq!(highlights[0].highlight().text, "word");
    assert_eq!(page.highlight(marked).unwrap().slot(), marked);
    assert!(page.stroke(marked).is_none());
    let read = page.stroke(first).unwrap();
    assert_eq!(read.slot(), first);
    assert_eq!(read.stroke().points.as_bytes(), points);

    let mut editing = edit(&mut page);
    let mut second = editing.layer(id).unwrap();
    second.erase([between, marked]).unwrap();
    second.erase([between]).unwrap();
    assert_eq!(handles(&page, 1), [before, first]);
    assert_eq!(page.layers().nth(1).unwrap().highlights().count(), 0);

    let again = Page::read(&page.to_bytes()).unwrap();
    let layer = again.layers().nth(1).unwrap();
    assert_eq!((layer.id(), layer.name()), (id, "ink"));
    assert_eq!(layer.strokes().count(), 2);
}

#[test]
fn a_handle_of_another_layer_is_refused_and_nothing_is_erased() {
    let mut page = Page::blank(DeviceModel::Rm02a);
    let points = [0u8; 14];
    let mut editing = edit(&mut page);
    let mut first = editing.drawing_layer().unwrap();
    let kept = first.add_stroke(At::End, &line(&points)).unwrap();
    let mut second = editing.add_layer("second").unwrap();
    let other = second.add_stroke(At::End, &line(&points)).unwrap();

    assert!(second.layer().contains(other));
    assert!(!second.layer().contains(kept));
    assert_eq!(
        second.erase([other, kept]),
        Err(LayerError::SlotNotFound(kept))
    );
    assert_eq!(
        second.add_stroke(At::After(kept), &line(&points)),
        Err(LayerError::SlotNotFound(kept))
    );
    let nowhere = Slot {
        page: 0,
        index: 9_999,
    };
    assert_eq!(
        second.erase([nowhere]),
        Err(LayerError::SlotNotFound(nowhere))
    );
    assert_eq!(handles(&page, 0), [kept]);
    assert_eq!(handles(&page, 1), [other]);

    let second = layer_at(&page, 1);
    edit(&mut page)
        .layer(second)
        .unwrap()
        .erase([other])
        .unwrap();
    let layer = page.layers().nth(1).unwrap();
    assert!(layer.contains(other), "an erased item is still the layer's");
    assert_eq!(layer.strokes().count(), 0);
}

#[test]
fn a_handle_of_another_page_names_nothing() {
    let points = [0u8; 14];
    let drawn = || {
        let mut page = Page::blank(DeviceModel::Rm02a);
        let mut editing = edit(&mut page);
        let mut layer = editing.drawing_layer().unwrap();
        let first = layer.add_stroke(At::End, &line(&points)).unwrap();
        let second = layer.add_stroke(At::End, &line(&points)).unwrap();
        (page, first, second)
    };
    let (one, first, _) = drawn();
    let (mut other, also_first, also_second) = drawn();
    assert_ne!(first, also_first, "the same place in two pages");
    #[cfg(feature = "bindings")]
    assert_eq!(Slot::from_raw(first.to_raw()), first);

    assert!(other.stroke(first).is_none());
    assert!(other.highlight(first).is_none());
    assert!(!other.layers().next().unwrap().contains(first));
    let layer = layer_at(&other, 0);
    let mut editing = edit(&mut other);
    let mut layer = editing.layer(layer).unwrap();
    assert_eq!(layer.erase([first]), Err(LayerError::SlotNotFound(first)));
    assert_eq!(
        layer.add_stroke(At::After(first), &line(&points)),
        Err(LayerError::SlotNotFound(first))
    );
    assert_eq!(handles(&other, 0), [also_first, also_second]);

    let mut copy = one.clone();
    assert!(copy.stroke(first).is_some());
    assert_eq!(copy.id_of(first), one.id_of(first));
    let layer = layer_at(&copy, 0);
    edit(&mut copy)
        .layer(layer)
        .unwrap()
        .erase([first])
        .unwrap();
    assert!(
        one.stroke(first).is_some(),
        "the page it was cloned from is as it was"
    );

    let mut one = one;
    let mut copy = one.clone();
    let [mine, theirs] = [&mut one, &mut copy].map(|page| {
        let layer = layer_at(page, 0);
        edit(page)
            .layer(layer)
            .unwrap()
            .add_stroke(At::End, &line(&points))
            .unwrap()
    });
    assert_ne!(mine, theirs, "each copy names what it adds apart");
    assert!(one.stroke(theirs).is_none());
    assert!(copy.stroke(mine).is_none());
    let layer = layer_at(&one, 0);
    assert_eq!(
        edit(&mut one).layer(layer).unwrap().erase([theirs]),
        Err(LayerError::SlotNotFound(theirs))
    );
    let again = copy.clone();
    assert!(again.stroke(theirs).is_some(), "a clone of a clone");
    assert!(copy.stroke(theirs).is_some());

    let again = Page::read(&one.to_bytes()).unwrap();
    assert!(
        again.stroke(first).is_none(),
        "a page read again is another page"
    );
}

#[test]
fn an_erased_item_of_a_nested_group_is_still_the_layers() {
    let mut page = Page::read(&super::scene::nested_group(true)).unwrap();
    assert!(!page.is_read_only());
    let slot = |page: &Page, counter: u64| page.slot_of(CrdtId::new(1, counter)).unwrap();
    let (shown, erased, valued) = (slot(&page, 60), slot(&page, 61), slot(&page, 62));
    let (group, own, other) = (slot(&page, 52), slot(&page, 63), slot(&page, 64));
    assert_eq!(handles(&page, 0), [shown, own]);
    assert_eq!(handles(&page, 1), [other]);

    let first = page.layers().next().unwrap();
    for handle in [shown, erased, valued, own] {
        assert!(first.contains(handle), "{handle:?}");
        assert!(
            !page.layers().nth(1).unwrap().contains(handle),
            "{handle:?}"
        );
    }
    assert!(!first.contains(group), "a group is no stroke or highlight");
    assert!(!first.contains(other));

    let (first, second) = (layer_at(&page, 0), layer_at(&page, 1));
    let mut editing = edit(&mut page);
    let mut layer = editing.layer(first).unwrap();
    assert_eq!(layer.erase([group]), Err(LayerError::SlotNotFound(group)));
    layer.erase([shown, erased, valued]).unwrap();
    layer.erase([shown]).unwrap();
    assert!(layer.layer().contains(shown));
    assert_eq!(
        editing.layer(second).unwrap().erase([shown]),
        Err(LayerError::SlotNotFound(shown))
    );
    assert_eq!(handles(&page, 0), [own]);
}

#[test]
fn a_stroke_erased_with_its_value_kept_is_not_read() {
    let page = Page::read(&super::scene::nested_group(true)).unwrap();
    let valued = page.slot_of(CrdtId::new(1, 62)).unwrap();
    assert!(page.stroke(valued).is_none());
    let shown = page.slot_of(CrdtId::new(1, 60)).unwrap();
    assert!(page.stroke(shown).is_some());
    assert_eq!(page.id_of(shown), Some(CrdtId::new(1, 60)));
    assert_eq!(page.to_bytes(), super::scene::nested_group(true));
}

#[test]
fn erased_runs_too_long_to_join_are_written_apart() {
    let length = 3_000_000_000u32;
    let (first, second) = (CrdtId::new(1, 10), CrdtId::new(1, 3_000_000_010));
    let bytes = super::page(&[(
        0x07,
        1,
        super::root_text(
            &[
                (first, CrdtId::END, second, length, None),
                (
                    second,
                    CrdtId::new(1, 3_000_000_009),
                    CrdtId::END,
                    length,
                    None,
                ),
            ],
            &[],
        ),
    )]);
    let mut page = Page::read(&bytes).unwrap();
    let mut editing = edit(&mut page);
    let TextEntry::Occupied(mut text) = editing.text() else {
        panic!("the page has text");
    };
    text.insert(TextOffset::from_units(0), "x").unwrap();

    let written = page.to_blocks();
    let erased: Vec<(CrdtId, u32)> = written
        .blocks
        .iter()
        .filter_map(|block| match &block.body {
            crate::files::page::blocks::BlockBody::RootText(text) => Some(&text.items),
            _ => None,
        })
        .flatten()
        .filter(|item| item.value.is_none())
        .map(|item| (item.item_id, item.deleted_length))
        .collect();
    assert_eq!(erased, [(first, length), (second, length)]);
}

#[test]
fn a_page_gets_its_one_text_only_when_asked() {
    let mut page = Page::empty();
    edit(&mut page);
    assert!(page.text().is_none());
    let shown = page.version();
    assert_matches!(edit(&mut page).text(), TextEntry::Vacant(_));
    assert!(page.text().is_none(), "looking adds nothing");
    assert_eq!(page.version(), shown);

    page.keep_ops();
    let mut editing = edit(&mut page);
    let text = editing.text().or_create(DeviceModel::Rm110).unwrap();
    assert!(text.text().is_empty());
    let mut made = page.take_ops();
    assert_matches!(made.next(), Some(EditOp::Author { .. }));
    assert_eq!(
        made.collect::<Vec<_>>(),
        [EditOp::CreateText {
            x: -468.0,
            y: 234.0,
            width: 936.0,
            stamp: Some(CrdtId::new(0, 2)),
        }]
    );
    assert_matches!(edit(&mut page).text(), TextEntry::Occupied(_));
    edit(&mut page)
        .text()
        .or_create(DeviceModel::Rm02a)
        .unwrap();
    assert_eq!(page.take_ops().count(), 0, "the text is made once");
    assert_matches!(
        page.changes_since(shown),
        PageChanges::Delta(changes)
            if matches!(changes.clone().collect::<Vec<_>>()[..], [PageChange::TextReset { .. }])
    );

    let text = page.text().unwrap();
    assert_eq!(text.id(), CrdtId::END);
    assert_eq!(
        text.text_box(),
        TextBox {
            x: -468.0,
            y: 234.0,
            width: 936.0
        }
    );
    assert_eq!(text.to_string(), "");
    assert_eq!(
        text.paragraph_styles().collect::<Vec<_>>(),
        [(TextOffset::START, None)]
    );
}

/// the text block a page writes
fn written_text(page: &Page) -> crate::files::page::blocks::RootText {
    let blocks = page.to_blocks();
    blocks
        .blocks
        .into_iter()
        .find_map(|block| match block.body {
            crate::files::page::blocks::BlockBody::RootText(text) => Some(text),
            _ => None,
        })
        .unwrap()
}

#[test]
fn new_text_takes_the_box_of_the_pages_paper_before_the_models_screen() {
    let boxes = [
        (DeviceModel::Rm100, (-468.0, 234.0, 936.0)),
        (DeviceModel::Rm110, (-468.0, 234.0, 936.0)),
        (DeviceModel::Rm02a, (-576.0, 234.0, 1152.0)),
        (DeviceModel::Rm03a, (-243.0, 234.0, 486.0)),
        (DeviceModel::Rm102, (-468.0, 234.0, 936.0)),
    ];
    for (model, (x, y, width)) in boxes {
        let other = if model == DeviceModel::Rm02a {
            DeviceModel::Rm110
        } else {
            DeviceModel::Rm02a
        };
        let expected = TextBox { x, y, width };

        let mut sized = Page::blank(model);
        let screen = model.screen();
        assert_eq!(
            sized.to_blocks().resolve().unwrap().paper_size,
            Some((screen.width, screen.height))
        );
        edit(&mut sized).text().or_create(other).unwrap();
        assert_eq!(sized.text().unwrap().text_box(), expected, "{model:?}");
        let stamped = written_text(&sized).stamped_width.unwrap();
        assert_eq!(
            (stamped.timestamp, stamped.value),
            (CrdtId::new(0, 2), width)
        );

        let mut unsized_page = Page::empty();
        edit(&mut unsized_page).text().or_create(model).unwrap();
        assert_eq!(
            unsized_page.text().unwrap().text_box(),
            expected,
            "{model:?}"
        );
        assert_eq!(written_text(&unsized_page).stamped_width, Some(stamped));
    }
}

#[test]
fn new_text_reaches_a_copy_through_its_op() {
    let mut page = Page::blank(DeviceModel::Rm02a);
    edit(&mut page);
    page.keep_ops();
    edit(&mut page)
        .text()
        .or_create(DeviceModel::Rm02a)
        .unwrap();
    let made = page.take_ops().nth(1).unwrap();
    let made = EditOp::from_bytes(&made.to_bytes()).unwrap();
    let mut copy = Page::blank(DeviceModel::Rm02a);
    edit(&mut copy);
    copy.apply(&made).unwrap();
    assert_eq!(copy.to_bytes(), page.to_bytes());
    assert_eq!(
        copy.apply(&made),
        Err(crate::files::page::OpError::TextExists)
    );
}

#[test]
fn text_is_typed_by_utf16_offsets() {
    let mut page = Page::empty();
    let mut editing = edit(&mut page);
    let mut text = editing.text().or_create(DeviceModel::Rm110).unwrap();
    text.insert(TextOffset::from_units(0), "one\ntwo").unwrap();
    text.insert(TextOffset::from_units(3), " \u{1f600}")
        .unwrap();
    assert_eq!(text.text().to_string(), "one \u{1f600}\ntwo");
    assert_eq!(text.text().end().units(), 10);
    assert_eq!(
        text.insert(TextOffset::from_units(5), "x"),
        Err(TextError::NotOnCharBoundary(TextOffset::from_units(5)))
    );
    assert_eq!(
        text.erase(TextOffset::from_units(4)..TextOffset::from_units(11)),
        Err(TextError::BadTextRange {
            start: TextOffset::from_units(4),
            end: TextOffset::from_units(11),
            end_of_text: TextOffset::from_units(10),
        })
    );
    text.erase(TextOffset::from_units(3)..TextOffset::from_units(6))
        .unwrap();
    text.replace(TextOffset::from_units(0)..TextOffset::from_units(3), "ONE")
        .unwrap();
    text.insert_format(TextOffset::from_units(3), InlineFormat::BoldOff)
        .unwrap();
    text.set_paragraph_style(TextOffset::from_units(5), ParagraphStyle::Heading)
        .unwrap();
    assert_eq!(
        text.set_paragraph_style(TextOffset::from_units(8), ParagraphStyle::Heading),
        Err(TextError::BadTextRange {
            start: TextOffset::from_units(8),
            end: TextOffset::from_units(8),
            end_of_text: TextOffset::from_units(7),
        })
    );
    let again = Page::read(&page.to_bytes()).unwrap();
    for page in [&page, &again] {
        let text = page.text().unwrap();
        assert_eq!(text.to_string(), "ONE\ntwo");
        assert_eq!(text.chars().count(), 7);
        assert_eq!(
            text.formats().map(at_units).collect::<Vec<_>>(),
            [(3, InlineFormat::BoldOff)]
        );
        assert_eq!(
            text.paragraph_styles().collect::<Vec<_>>(),
            [
                (TextOffset::START, None),
                (TextOffset::from_units(4), Some(ParagraphStyle::Heading))
            ]
        );
    }
}

#[test]
fn a_page_that_cannot_be_edited_refuses_every_handle_edit() {
    let bytes = std::fs::read(super::testdata().join("rm/quirk-author-ids.rm")).unwrap();
    let mut page = Page::read(&bytes).unwrap();
    assert!(page.is_read_only());
    assert_eq!(
        page.edit_as(InstallId::parse(OURS).unwrap()).err(),
        Some(EditError::ReadOnly)
    );
}

#[test]
fn the_handles_of_every_page_show_what_its_blocks_resolve_to() {
    for path in all_pages() {
        let bytes = std::fs::read(&path).unwrap();
        let Ok(blocks) = BlocksPage::read(&bytes) else {
            continue;
        };
        let (Ok(scene), Ok(page)) = (blocks.resolve(), Page::read(&bytes)) else {
            continue;
        };
        if page.damage().is_some() || page.model().is_none() {
            continue;
        }
        let resolved: Vec<&SceneNode<'_>> = scene.layers().collect();
        let held: Vec<_> = page.layers().collect();
        assert_eq!(held.len(), resolved.len(), "{}", path.display());
        for (layer, node) in held.iter().zip(&resolved) {
            let (mut strokes, mut highlights) = (Vec::new(), Vec::new());
            drawn_ids(node, &mut strokes, &mut highlights);
            assert_eq!(layer.node(), node.id);
            assert_eq!(layer.name(), node.label.unwrap_or_default());
            assert_eq!(layer.is_visible(), node.visible.unwrap_or(true));
            assert_eq!(layer.is_current(), scene.current_layer == Some(node.id));
            let shown: Vec<CrdtId> = layer
                .strokes()
                .map(|stroke| page.id_of(stroke.slot()).unwrap())
                .collect();
            assert_eq!(shown, strokes, "{}", path.display());
            let shown: Vec<CrdtId> = layer
                .highlights()
                .map(|held| page.id_of(held.slot()).unwrap())
                .collect();
            assert_eq!(shown, highlights, "{}", path.display());
            for stroke in layer.strokes() {
                assert!(layer.contains(stroke.slot()));
                assert_eq!(page.stroke(stroke.slot()), Some(stroke));
            }
        }

        let snapshot = page.text_snapshot();
        let text = page.text();
        assert_eq!(text.is_some(), snapshot.is_some());
        if let (Some(text), Some(snapshot)) = (text, snapshot) {
            assert_eq!(text.to_string(), snapshot.text);
            assert_eq!(text.end().units(), snapshot.text.encode_utf16().count());
            assert_eq!(text.formats().collect::<Vec<_>>(), snapshot.formats);
            assert_eq!(
                text.paragraph_styles()
                    .map(|(_, style)| style)
                    .collect::<Vec<_>>(),
                snapshot.styles
            );
            assert_eq!(
                text.text_box(),
                TextBox {
                    x: snapshot.x,
                    y: snapshot.y,
                    width: snapshot.width
                }
            );
        }
    }
}

#[test]
fn a_stroke_read_from_one_page_is_drawn_on_another() {
    let tablet = InstallId::parse(TABLET).unwrap();
    let mut source = Page::empty();
    let points = [7u8; 14];
    let mut thick = line(&points);
    thick.thickness_scale = 3.0;
    let drawn = source
        .edit_as(tablet)
        .unwrap()
        .drawing_layer()
        .unwrap()
        .add_stroke(At::End, &thick)
        .unwrap();

    let mut page = Page::empty();
    let mut editing = edit(&mut page);
    let mut layer = editing.drawing_layer().unwrap();
    let copied = source.stroke(drawn).unwrap().stroke();
    let first = layer.add_stroke(At::End, &copied).unwrap();
    let blocks = BlocksPage::read(&source.to_bytes()).unwrap();
    let scene = blocks.resolve().unwrap();
    let (_, read) = scene.strokes().next().unwrap();
    let second = layer.add_stroke_from(At::End, read).unwrap();
    for handle in [first, second] {
        let stroke = page.stroke(handle).unwrap().stroke();
        assert_eq!(stroke.points.as_bytes(), points);
        assert_eq!(stroke.thickness_scale, 3.0);
    }
}

#[test]
fn a_version_of_another_page_or_of_a_clone_gets_a_reset() {
    let mut page = Page::blank(DeviceModel::Rm110);
    edit(&mut page);
    let other = Page::blank(DeviceModel::Rm110);
    let fork = page.clone();
    let seen = page.version();
    assert_matches!(page.changes_since(seen), PageChanges::Delta(changes) if changes.len() == 0);
    edit(&mut page).add_layer("second").unwrap();
    assert_matches!(page.changes_since(other.version()), PageChanges::Reset(_));
    assert_matches!(page.changes_since(fork.version()), PageChanges::Reset(_));
    assert_matches!(page.changes_since(seen), PageChanges::Delta(changes) if changes.len() > 0);
}
