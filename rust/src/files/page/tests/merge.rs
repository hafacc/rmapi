use super::edit::{
    CLASHING, LAYER, OTHER, OTHER_SLOT, OURS, OURS_SLOT, highlight, reread, stroke, tablet_blocks,
    tablet_page,
};
use super::{
    TABLET, all_pages, author_ids, body, id, is_private, line_item, page, root_text, tablet_uuid,
    testdata, tombstone, yield_authors,
};
use super::{after, claim, drawn, edited, erased, install, on, slot_held, stroke_ids};
use crate::crdt::AuthorError;
use crate::files::page::blocks::BlockBody;
use crate::files::page::blocks::BlocksPage;
use crate::files::page::blocks::{CrdtId, NodeItem, Sequence};
use crate::files::page::{At, DrawnId, LayerId, Page};
use crate::files::page::{MergeError, MergePart, MergeSide, ResolveError, merge_pages};

/// a tablet page with both installs in its author table, each at its preferred slot
fn shared_base(strokes: u64) -> BlocksPage {
    let mut page = tablet_page(strokes);
    claim(&mut page, OURS);
    claim(&mut page, OTHER);
    page
}

/// merge both ways, checking they agree and that merging again changes nothing
fn merged(first: &[u8], second: &[u8]) -> BlocksPage {
    let one = merge_pages(first, second).unwrap();
    let other = merge_pages(second, first).unwrap();
    assert_eq!(
        one.to_bytes(),
        other.to_bytes(),
        "the merge is not commutative"
    );
    let bytes = one.to_bytes();
    assert_eq!(merge_pages(&bytes, &bytes).unwrap().to_bytes(), bytes);
    reread(&one)
}

fn absorbs(merged: &BlocksPage, side: &[u8]) {
    let bytes = merged.to_bytes();
    assert_eq!(merge_pages(&bytes, side).unwrap().to_bytes(), bytes);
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
        .unwrap()
}

#[test]
fn merges_every_real_page_with_itself_to_its_own_bytes() {
    let mut checked = 0;
    for path in all_pages().into_iter().filter(|path| is_private(path)) {
        let bytes = std::fs::read(&path).unwrap();
        if BlocksPage::read(&bytes).is_err() {
            continue;
        }
        let merged =
            merge_pages(&bytes, &bytes).unwrap_or_else(|error| panic!("{path:?}: {error}"));
        assert!(
            merged.to_bytes() == bytes,
            "{path:?} changed merging with itself"
        );
        checked += 1;
    }
    if checked == 0 {
        eprintln!("note: no private pages; merging real pages is checked on none");
    }
}

#[test]
fn merges_committed_pages_with_themselves_or_says_why_not() {
    let refused = [
        ("rm/quirk-author-ids.rm", "cannot write back"),
        // the merge keeps one style per character, and this page styles its end twice
        ("rm/quirk-text-runs.rm", "write back"),
    ];
    for path in all_pages().into_iter().filter(|path| !is_private(path)) {
        let bytes = std::fs::read(&path).unwrap();
        let Ok(page) = BlocksPage::read(&bytes) else {
            continue;
        };
        let name = path.strip_prefix(testdata()).unwrap().to_str().unwrap();
        match merge_pages(&bytes, &bytes) {
            Ok(merged) => {
                assert_eq!(merged.resolve(), page.resolve(), "{name}");
                assert!(
                    refused.iter().all(|(refused, _)| *refused != name),
                    "{name} merged"
                );
            }
            Err(error) => assert!(
                refused
                    .iter()
                    .any(|(refused, why)| *refused == name && error.to_string().contains(why)),
                "{name}: {error}"
            ),
        }
    }
}

#[test]
fn unions_what_each_side_drew_and_erased() {
    let base = shared_base(3);
    let mut ours = base.clone();
    let our_stroke = edited(&mut ours, OURS, |edit| {
        let at = after(edit.page(), id(1, 14));
        let drawn = drawn(edit, LAYER, at, &stroke(1.0));
        erased(edit, LAYER, id(1, 16));
        drawn
    });
    let mut theirs = base.clone();
    let (their_stroke, highlight) = edited(&mut theirs, OTHER, |edit| {
        let drawn = drawn(edit, LAYER, At::End, &stroke(2.0));
        erased(edit, LAYER, id(1, 14));
        let added = on(edit, LAYER)
            .add_highlight(At::End, highlight("word"))
            .unwrap();
        (drawn, edit.page().id_of(added).unwrap())
    });

    let (ours, theirs) = (ours.to_bytes(), theirs.to_bytes());
    let page = merged(&ours, &theirs);
    assert_eq!(stroke_ids(&page), [our_stroke, id(1, 15), their_stroke]);
    let scene = page.resolve().unwrap();
    assert!(
        scene
            .layers()
            .next()
            .unwrap()
            .items
            .iter()
            .any(|item| matches!(item, NodeItem::Highlight { id, .. } if *id == highlight))
    );
    absorbs(&page, &ours);
    absorbs(&page, &theirs);
    absorbs(&page, &base.to_bytes());
}

#[test]
fn keeps_the_newer_write_of_each_register() {
    let base = shared_base(1);
    let mut ours = base.clone();
    edited(&mut ours, OURS, |edit| {
        let mut layer = on(edit, LAYER);
        layer.rename("ours").unwrap();
        layer.rename("ours again").unwrap();
    });
    let mut theirs = base;
    edited(&mut theirs, OTHER, |edit| {
        let mut layer = on(edit, LAYER);
        layer.rename("theirs").unwrap();
        layer.set_visible(false).unwrap();
        layer.set_visible(true).unwrap();
        layer.set_visible(false).unwrap();
    });

    let page = merged(&ours.to_bytes(), &theirs.to_bytes());
    let scene = page.resolve().unwrap();
    let layer = scene.layers().next().unwrap();
    assert_eq!(
        (layer.label, layer.visible),
        (Some("ours again"), Some(false))
    );

    // one write each at the same counter, so the higher slot wins
    let base = tablet_page(1);
    let mut ours = base.clone();
    edited(&mut ours, OURS, |edit| on(edit, LAYER).rename("a").unwrap());
    let mut theirs = base;
    edited(&mut theirs, OTHER, |edit| {
        on(edit, LAYER).rename("b").unwrap();
    });
    let page = merged(&ours.to_bytes(), &theirs.to_bytes());
    let label = page
        .resolve()
        .unwrap()
        .layers()
        .next()
        .unwrap()
        .label
        .map(str::to_owned);
    assert_eq!(
        slots(&page)[1..],
        [
            (u16::from(OTHER_SLOT), OTHER.to_owned()),
            (u16::from(OURS_SLOT), OURS.to_owned())
        ]
    );
    assert_eq!(label.as_deref(), Some("a"));
}

#[test]
fn installs_that_join_apart_keep_their_slots() {
    let base = tablet_page(2);
    let mut ours = base.clone();
    let our_stroke = edited(&mut ours, OURS, |edit| {
        let at = after(edit.page(), id(1, 14));
        drawn(edit, LAYER, at, &stroke(1.0))
    });
    let mut theirs = base;
    let their_stroke = edited(&mut theirs, OTHER, |edit| {
        let at = after(edit.page(), id(1, 14));
        drawn(edit, LAYER, at, &stroke(2.0))
    });
    let page = merged(&ours.to_bytes(), &theirs.to_bytes());
    assert_eq!(
        slots(&page),
        [
            (1, TABLET.to_owned()),
            (u16::from(OTHER_SLOT), OTHER.to_owned()),
            (u16::from(OURS_SLOT), OURS.to_owned()),
        ]
    );
    assert_eq!(
        stroke_ids(&page),
        [id(1, 14), our_stroke, their_stroke, id(1, 15)],
        "the higher slot first in the gap both drew into"
    );
    absorbs(&page, &ours.to_bytes());
    absorbs(&page, &theirs.to_bytes());
}

#[test]
fn merges_layers_added_on_both_sides() {
    let base = shared_base(1);
    let mut ours = base.clone();
    edited(&mut ours, OURS, |edit| {
        let mut layer = edit.add_layer("ours").unwrap();
        layer.add_stroke_from(At::End, &stroke(1.0)).unwrap();
    });
    let mut theirs = base;
    edited(&mut theirs, OTHER, |edit| {
        let mut layer = edit.add_layer("theirs").unwrap();
        layer.add_stroke_from(At::End, &stroke(2.0)).unwrap();
    });
    let page = merged(&ours.to_bytes(), &theirs.to_bytes());
    let scene = page.resolve().unwrap();
    let labels: Vec<_> = scene.layers().map(|layer| layer.label.unwrap()).collect();
    assert_eq!(labels.len(), 3);
    assert_eq!(labels[0], "Layer 1");
    assert_eq!(stroke_ids(&page).len(), 3);
}

#[test]
fn moves_the_higher_uuid_of_a_slot_both_took() {
    let base = tablet_page(2);
    let mut ours = base.clone();
    let (our_stroke, our_layer) = edited(&mut ours, OURS, |edit| {
        assert_eq!(slot_held(edit.page(), OURS), Some(u16::from(OURS_SLOT)));
        let at = after(edit.page(), id(1, 14));
        let drawn = drawn(edit, LAYER, at, &stroke(1.0));
        let layer = edit.add_layer("ours").unwrap().node();
        on(edit, LAYER).rename("renamed by us").unwrap();
        erased(edit, LAYER, id(1, 15));
        (drawn, layer)
    });
    let mut theirs = base.clone();
    let their_stroke = edited(&mut theirs, CLASHING, |edit| {
        assert_eq!(slot_held(edit.page(), CLASHING), Some(u16::from(OURS_SLOT)));
        let at = after(edit.page(), id(1, 14));
        drawn(edit, LAYER, at, &stroke(2.0))
    });

    let (ours_bytes, theirs_bytes) = (ours.to_bytes(), theirs.to_bytes());
    let page = merged(&ours_bytes, &theirs_bytes);
    assert_eq!(
        slots(&page),
        [
            (1, TABLET.to_owned()),
            (2, OURS.to_owned()),
            (u16::from(OURS_SLOT), CLASHING.to_owned()),
        ]
    );
    let moved = |id: CrdtId| CrdtId::new(2, id.counter);
    let scene = page.resolve().unwrap();
    let layers: Vec<_> = scene
        .layers()
        .map(|layer| (layer.id, layer.label))
        .collect();
    assert_eq!(
        layers,
        [
            (LAYER, Some("renamed by us")),
            (moved(our_layer), Some("ours"))
        ]
    );
    let strokes = stroke_ids(&page);
    assert!(strokes.contains(&their_stroke) && strokes.contains(&moved(our_stroke)));
    assert!(strokes.contains(&id(1, 14)) && !strokes.contains(&id(1, 15)));

    // only the slot changes in their page, the base and our blocks
    absorbs(&page, &theirs_bytes);
    absorbs(&page, &base.to_bytes());
    let mut renumbered = ours.clone();
    crate::files::page::ids::visit_ids(&mut renumbered, &mut |id| {
        if id.author == OURS_SLOT {
            id.author = 2;
        }
    });
    for block in &renumbered.blocks {
        if !matches!(block.body, BlockBody::AuthorIds(_)) {
            assert!(page.blocks.contains(block), "{block:?}");
        }
    }
    // the old copy of the side that moved now clashes with the merge
    assert_eq!(
        merge_pages(&page.to_bytes(), &ours_bytes).unwrap_err(),
        MergeError::Authors(AuthorError::Moved {
            uuid: crate::files::AuthorUuid::parse(OURS)
        })
    );
}

const POINT: &[(f32, f32)] = &[(1.0, 1.0)];

/// a one-layer tablet page with `extra` blocks after
fn tablet_with(extra: Vec<(u8, u8, Vec<u8>)>) -> Vec<u8> {
    let mut blocks = tablet_blocks();
    blocks.extend(extra);
    page(&blocks)
}

fn stroke_at(counter: u64, left: CrdtId, points: Option<&[(f32, f32)]>) -> (u8, u8, Vec<u8>) {
    (
        0x05,
        2,
        line_item(LAYER, id(1, counter), left, CrdtId::END, points),
    )
}

/// a one-layer page with typed text in a box whose left edge is `box_left`
fn tablet_text(runs: &[(CrdtId, CrdtId, CrdtId, u32, Option<&str>)], box_left: f64) -> Vec<u8> {
    let mut bytes = root_text(runs, &[(CrdtId::END, id(1, 30), 1)]);
    let at = bytes.len() - 5 - 16;
    bytes[at..at + 8].copy_from_slice(&box_left.to_le_bytes());
    tablet_with(vec![(0x07, 1, bytes)])
}

/// a page shaped like one typed on a tablet, with its styles listed highest character first
fn tablet_styles() -> Vec<u8> {
    let text = root_text(
        &[
            (id(1, 17), CrdtId::END, CrdtId::END, 1, None),
            (id(1, 18), id(1, 17), CrdtId::END, 0, Some("Head\nbody\n")),
            (id(1, 29), id(1, 27), CrdtId::END, 0, Some("dot\n")),
            (id(1, 35), id(1, 32), CrdtId::END, 0, Some("todo")),
        ],
        &[
            (id(1, 32), id(1, 34), 6),
            (id(1, 27), id(1, 28), 4),
            (CrdtId::END, id(1, 16), 2),
        ],
    );
    let mut blocks = tablet_blocks();
    blocks.insert(5, (0x07, 1, text));
    page(&blocks)
}

#[test]
fn a_page_with_styles_as_the_tablet_lists_them_merges_with_itself_to_its_own_bytes() {
    let bytes = tablet_styles();
    assert_eq!(merge_pages(&bytes, &bytes).unwrap().to_bytes(), bytes);
    let mut live = Page::read(&bytes).unwrap();
    live.claim_author(
        crate::entities::InstallId::parse("0f1e2d3c-4b5a-4968-8778-695a4b3c2d1e").unwrap(),
    )
    .unwrap();
    let (second, _) = live.text().unwrap().paragraph_styles().nth(1).unwrap();
    live.set_paragraph_style(second.units(), crate::files::page::ParagraphStyle::Bold)
        .unwrap();
    let edited = live.to_bytes();
    assert_eq!(merge_pages(&edited, &bytes).unwrap().to_bytes(), edited);
    assert_eq!(merge_pages(&bytes, &edited).unwrap().to_bytes(), edited);
}

#[test]
fn float_registers_with_one_stamp_merge_the_same_either_way_round() {
    let anchored = |threshold: f32, origin_x: f32| {
        let mut blocks = tablet_blocks();
        blocks[6] = (0x02, 2, super::tree_node(LAYER, "Layer 1", true));
        let mut page = BlocksPage::read(&page(&blocks)).unwrap();
        for block in &mut page.blocks {
            if let BlockBody::TreeNode(node) = &mut block.body
                && let Some(anchor) = &mut node.anchor
            {
                anchor.threshold.value = threshold;
                anchor.origin_x.value = origin_x;
            }
        }
        page.to_bytes()
    };
    for (one, other) in [(0.0, -0.0), (f32::NAN, 1.0), (f32::NAN, -f32::NAN)] {
        let (first, second) = (anchored(one, other), anchored(other, one));
        assert_ne!(first, second);
        let forward = merge_pages(&first, &second).unwrap().to_bytes();
        let backward = merge_pages(&second, &first).unwrap().to_bytes();
        assert!(forward == backward, "{one} against {other}");
    }
}

/// one run of typed text
const TYPED_HI: [(CrdtId, CrdtId, CrdtId, u32, Option<&str>); 1] =
    [(CrdtId::new(1, 16), CrdtId::END, CrdtId::END, 0, Some("hi"))];

/// a tablet page whose typed text is in a box `width` wide, stamped with `stamp` if given
fn boxed_text(box_left: f64, width: f32, stamp: Option<CrdtId>) -> Vec<u8> {
    let mut bytes = root_text(&TYPED_HI, &[(CrdtId::END, id(1, 30), 1)]);
    let at = bytes.len() - 5 - 16;
    bytes[at..at + 8].copy_from_slice(&box_left.to_le_bytes());
    let at = bytes.len() - 4;
    bytes[at..].copy_from_slice(&width.to_le_bytes());
    if let Some(stamp) = stamp {
        bytes.extend(body(|writer| {
            writer.subblock(5, |outer| {
                outer.subblock(1, |inner| {
                    inner.tagged_id(1, stamp);
                    inner.tagged_f32(2, width);
                });
            });
        }));
    }
    tablet_with(vec![(0x07, 1, bytes)])
}

/// a tablet page whose text was made narrow after it was typed
fn narrow_late() -> Vec<u8> {
    boxed_text(-370.0, 740.0, Some(id(1, 28)))
}

/// the left edge, width and stamped width of a page's text box
fn text_box(page: &BlocksPage) -> (f64, f32, Option<(CrdtId, f32)>) {
    page.blocks
        .iter()
        .find_map(|block| match &block.body {
            BlockBody::RootText(text) => Some((
                text.pos_x,
                text.width,
                text.stamped_width
                    .map(|stamped| (stamped.timestamp, stamped.value)),
            )),
            _ => None,
        })
        .unwrap()
}

#[test]
fn keeps_one_text_box_where_no_width_is_stamped() {
    let (ours, theirs) = (
        fixture("merge-text-box-ours.rm"),
        fixture("merge-text-box-theirs.rm"),
    );
    let page = merged(&ours, &theirs);
    assert_eq!(text_box(&page), (-468.0, 936.0, None));

    let wider = boxed_text(-576.0, 1152.0, None);
    let page = merged(&ours, &wider);
    assert_eq!(
        text_box(&page),
        (-576.0, 1152.0, None),
        "both read as the first write: the greater width, as for any register"
    );
}

#[test]
fn keeps_the_text_box_whose_stamped_width_is_newer() {
    let early = boxed_text(-576.0, 1152.0, Some(id(0, 2)));
    let late = boxed_text(-400.0, 800.0, Some(id(1, 40)));
    let page = merged(&early, &late);
    assert_eq!(text_box(&page), (-400.0, 800.0, Some((id(1, 40), 800.0))));

    let unstamped = boxed_text(-468.0, 936.0, None);
    let page = merged(&unstamped, &early);
    assert_eq!(text_box(&page), (-576.0, 1152.0, Some((id(0, 2), 1152.0))));

    let wide_unstamped = boxed_text(-700.0, 1400.0, None);
    let page = merged(&wide_unstamped, &narrow_late());
    assert_eq!(
        text_box(&page),
        (-370.0, 740.0, Some((id(1, 28), 740.0))),
        "a width without a stamp reads as the first write, and its plain copy follows"
    );

    let narrow = boxed_text(-243.0, 486.0, Some(id(0, 2)));
    let page = merged(&narrow, &early);
    assert_eq!(
        text_box(&page),
        (-576.0, 1152.0, Some((id(0, 2), 1152.0))),
        "one stamp on both sides: the greater width, as for any register"
    );
}

/// pairs of sides for the cases a merge refuses or resolves in a particular way
pub(super) fn merge_fixtures() -> Vec<(&'static str, Vec<u8>)> {
    refused_fixtures()
        .into_iter()
        .chain(resolved_fixtures())
        .collect()
}

fn refused_fixtures() -> Vec<(&'static str, Vec<u8>)> {
    let mut scene_info_tail = super::scene_info();
    scene_info_tail.extend([0xbc, 0x01, 0, 0, 0, 0]);
    let mut with_tail = tablet_blocks();
    with_tail[3] = (0x0d, 1, scene_info_tail);
    let mut moved_author = tablet_blocks();
    moved_author[0] = (0x09, 1, author_ids(&[(&tablet_uuid(), 2)]));
    vec![
        (
            "rm/merge-live-values-ours.rm",
            tablet_with(vec![stroke_at(14, CrdtId::END, Some(POINT))]),
        ),
        (
            "rm/merge-live-values-theirs.rm",
            tablet_with(vec![stroke_at(14, CrdtId::END, Some(&[(2.0, 2.0)]))]),
        ),
        (
            "rm/merge-neighbors-ours.rm",
            tablet_with(vec![
                stroke_at(14, CrdtId::END, Some(POINT)),
                stroke_at(15, id(1, 14), Some(POINT)),
            ]),
        ),
        (
            "rm/merge-neighbors-theirs.rm",
            tablet_with(vec![
                stroke_at(14, CrdtId::END, Some(POINT)),
                stroke_at(15, CrdtId::END, Some(POINT)),
            ]),
        ),
        (
            "rm/merge-unknown-block-ours.rm",
            tablet_with(vec![(0x0b, 1, vec![1])]),
        ),
        (
            "rm/merge-unknown-block-theirs.rm",
            tablet_with(vec![(0x0b, 1, vec![2])]),
        ),
        ("rm/merge-scene-info-tail-ours.rm", tablet_with(vec![])),
        ("rm/merge-scene-info-tail-theirs.rm", page(&with_tail)),
        ("rm/merge-moved-author-ours.rm", tablet_with(vec![])),
        ("rm/merge-moved-author-theirs.rm", page(&moved_author)),
    ]
}

fn resolved_fixtures() -> Vec<(&'static str, Vec<u8>)> {
    let mut compacted = tombstone(LAYER, id(1, 15), id(1, 14), CrdtId::END);
    let deleted_at = compacted.len() - 4;
    compacted[deleted_at..].copy_from_slice(&3u32.to_le_bytes());
    vec![
        (
            "rm/merge-tombstone-forms-ours.rm",
            tablet_with(vec![
                stroke_at(14, CrdtId::END, Some(POINT)),
                stroke_at(15, id(1, 14), None),
            ]),
        ),
        (
            "rm/merge-tombstone-forms-theirs.rm",
            tablet_with(vec![
                stroke_at(14, CrdtId::END, Some(POINT)),
                (0x08, 1, tombstone(LAYER, id(1, 15), id(1, 14), CrdtId::END)),
            ]),
        ),
        (
            "rm/merge-compacted-run-ours.rm",
            tablet_with(vec![
                stroke_at(14, CrdtId::END, Some(POINT)),
                (0x05, 2, compacted),
            ]),
        ),
        (
            "rm/merge-compacted-run-theirs.rm",
            tablet_with(vec![
                stroke_at(14, CrdtId::END, Some(POINT)),
                stroke_at(15, id(1, 14), Some(POINT)),
                stroke_at(16, id(1, 15), Some(POINT)),
                stroke_at(17, id(1, 16), Some(POINT)),
            ]),
        ),
        ("rm/typed-styles.rm", tablet_styles()),
        ("rm/merge-text-box-ours.rm", tablet_text(&TYPED_HI, -468.0)),
        ("rm/merge-text-box-theirs.rm", tablet_text(&TYPED_HI, 0.0)),
        (
            "rm/merge-text-ours.rm",
            tablet_text(
                &[
                    (id(1, 16), CrdtId::END, CrdtId::END, 0, Some("helo")),
                    (id(1, 20), id(1, 19), CrdtId::END, 0, Some("!")),
                ],
                -468.0,
            ),
        ),
        (
            "rm/merge-text-theirs.rm",
            tablet_text(
                &[
                    (id(1, 16), CrdtId::END, CrdtId::END, 0, Some("h")),
                    (id(1, 17), id(1, 16), CrdtId::END, 1, None),
                    (id(1, 18), id(1, 17), CrdtId::END, 0, Some("lo")),
                    (id(2, 21), id(1, 17), id(1, 18), 0, Some("a")),
                ],
                -468.0,
            ),
        ),
    ]
}

fn fixture(name: &str) -> Vec<u8> {
    merge_fixtures()
        .into_iter()
        .find(|(path, _)| path.ends_with(name))
        .unwrap()
        .1
}

#[expect(
    clippy::panic_in_result_fn,
    reason = "a test helper: the assertion is the test, and the result is what the tests compare"
)]
fn merge_fixture(case: &str) -> Result<BlocksPage, MergeError> {
    let (ours, theirs) = (
        fixture(&format!("merge-{case}-ours.rm")),
        fixture(&format!("merge-{case}-theirs.rm")),
    );
    let one = merge_pages(&ours, &theirs);
    let other = merge_pages(&theirs, &ours);
    assert_eq!(one.is_ok(), other.is_ok(), "{case}");
    one
}

#[test]
fn refuses_what_has_no_merge_rule() {
    let layer = Sequence::Node(LAYER);
    assert_eq!(
        merge_fixture("live-values").unwrap_err(),
        MergeError::Values {
            sequence: layer,
            item: id(1, 14)
        }
    );
    assert_eq!(
        merge_fixture("neighbors").unwrap_err(),
        MergeError::Neighbors {
            sequence: layer,
            item: id(1, 15)
        }
    );
    assert_eq!(
        merge_fixture("unknown-block").unwrap_err(),
        MergeError::Differs(MergePart::Unknown)
    );
    assert_eq!(
        merge_fixture("scene-info-tail").unwrap_err(),
        MergeError::Differs(MergePart::SceneInfo)
    );
    assert_eq!(
        merge_fixture("moved-author").unwrap_err(),
        MergeError::Authors(AuthorError::Moved {
            uuid: crate::files::AuthorUuid::parse(TABLET)
        })
    );
    assert_eq!(
        merge_pages(b"not a page", &fixture("merge-text-ours.rm")),
        Err(MergeError::Unreadable {
            side: MergeSide::Ours,
            error: crate::files::page::ReadError::NotVersion6
        })
    );
    let layer = Sequence::Node(CrdtId::new(0, 11));
    let item = CrdtId::new(1, 5);
    for (error, text) in [
        (
            MergeError::Unreadable {
                side: MergeSide::Ours,
                error: crate::files::page::ReadError::NotVersion6,
            },
            "ours could not be read",
        ),
        (
            MergeError::Unrepresentable(MergeSide::Ours),
            "ours holds something a merge cannot write back",
        ),
        (
            MergeError::Authors(AuthorError::Full),
            "the author tables cannot be combined",
        ),
        (
            MergeError::Values {
                sequence: layer,
                item,
            },
            "item 1:5 in node 0:11 differs on each side",
        ),
        (
            MergeError::Neighbors {
                sequence: layer,
                item,
            },
            "item 1:5 in node 0:11 has different neighbors on each side",
        ),
        (
            MergeError::Differs(MergePart::Header),
            "the file header differs on each side",
        ),
    ] {
        assert_eq!(error.to_string(), text);
    }
    let unreadable = merge_pages(b"", b"").unwrap_err();
    assert!(
        std::error::Error::source(&unreadable).is_some_and(|source| source
            .downcast_ref::<crate::files::page::ReadError>()
            .is_some())
    );
}

#[test]
fn prefers_one_tombstone_form_whichever_side_it_is_on() {
    let page = reread(&merge_fixture("tombstone-forms").unwrap());
    let erased: Vec<u8> = page
        .blocks
        .iter()
        .filter(|block| match &block.body {
            BlockBody::Stroke(item) => item.item.item_id == id(1, 15),
            BlockBody::Tombstone(item) => item.item.item_id == id(1, 15),
            _ => false,
        })
        .map(|block| block.body.block_type())
        .collect();
    assert_eq!(erased, [0x08]);
}

#[test]
fn keeps_a_compacted_run_whole() {
    let ours = fixture("merge-compacted-run-ours.rm");
    let page = merged(&ours, &fixture("merge-compacted-run-theirs.rm"));
    assert_eq!(page.to_bytes(), ours);
    assert_eq!(stroke_ids(&page), [id(1, 14)]);
}

#[test]
fn merges_typed_text_by_character() {
    let page = reread(&merge_fixture("text").unwrap());
    let text = page.resolve().unwrap().text.unwrap();
    assert_eq!(text.paragraphs[0].text, "halo!");
    let BlockBody::RootText(root) = &page.blocks[5].body else {
        panic!("the text follows the scene tree");
    };
    let runs: Vec<_> = root
        .items
        .iter()
        .map(|item| {
            (
                item.item_id.counter,
                item.deleted_length,
                item.value.as_ref().map(|run| run.text.text.as_str()),
            )
        })
        .collect();
    assert_eq!(
        runs,
        [
            (16, 0, Some("h")),
            (17, 1, None),
            (21, 0, Some("a")),
            (18, 0, Some("lo")),
            (20, 0, Some("!")),
        ],
        "the runs are written as they read"
    );
}

#[test]
fn merges_a_stroke_with_a_nan_point_with_itself() {
    let mut page = tablet_page(1);
    edited(&mut page, OURS, |edit| {
        drawn(edit, LAYER, At::End, &stroke(f32::NAN))
    });
    let bytes = page.to_bytes();
    assert_eq!(merge_pages(&bytes, &bytes).unwrap().to_bytes(), bytes);
    let mut other = page.clone();
    edited(&mut other, OTHER, |edit| {
        drawn(edit, LAYER, At::End, &stroke(2.0))
    });
    let other = other.to_bytes();
    let one = merge_pages(&bytes, &other).unwrap().to_bytes();
    assert_eq!(one, merge_pages(&other, &bytes).unwrap().to_bytes());
    assert_eq!(merge_pages(&one, &one).unwrap().to_bytes(), one);
}

#[test]
fn merges_page_and_scene_info() {
    let base = tablet_page(0);
    let mut ours = base.clone();
    let mut theirs = base.clone();
    for block in &mut ours.blocks {
        match &mut block.body {
            BlockBody::PageInfo(info) => info.loads_count = 9,
            BlockBody::SceneInfo(info) => {
                info.current_layer.timestamp = id(1, 50);
                info.current_layer.value = id(1, 49);
                info.background_visible = None;
                info.paper_size = None;
            }
            _ => {}
        }
    }
    for block in &mut theirs.blocks {
        match &mut block.body {
            BlockBody::PageInfo(info) => {
                info.merges_count = 4;
                info.type_folio_use_count = None;
            }
            BlockBody::SceneInfo(info) => {
                if let Some(visible) = &mut info.background_visible {
                    visible.timestamp = id(1, 60);
                    visible.value = false;
                }
            }
            _ => {}
        }
    }
    let page = merged(&ours.to_bytes(), &theirs.to_bytes());
    let scene = page.resolve().unwrap();
    assert_eq!(scene.current_layer, Some(id(1, 49)));
    assert_eq!(scene.background_visible, Some(false));
    assert_eq!(scene.paper_size, Some((1404, 1872)));
    let info = page
        .blocks
        .iter()
        .find_map(|block| match &block.body {
            BlockBody::PageInfo(info) => Some(*info),
            _ => None,
        })
        .unwrap();
    assert_eq!(
        (
            info.loads_count,
            info.merges_count,
            info.type_folio_use_count
        ),
        (9, 4, Some(0))
    );

    let mut resized = base.clone();
    for block in &mut resized.blocks {
        if let BlockBody::SceneInfo(info) = &mut block.body {
            info.paper_size = Some((1620, 2160));
        }
    }
    let page = merged(&base.to_bytes(), &resized.to_bytes());
    assert_eq!(
        page.resolve().unwrap().paper_size,
        Some((1620, 2160)),
        "both read as the first write: the greater size, as for any register"
    );
    let mut padded = base.clone();
    padded.header[HEADER_PAD] = 0;
    assert_eq!(
        merge_pages(&base.to_bytes(), &padded.to_bytes()).unwrap_err(),
        MergeError::Differs(MergePart::Header)
    );
}

const HEADER_PAD: usize = 42;

#[test]
fn refuses_a_side_it_cannot_write_back() {
    let point: &[(f32, f32)] = &[(1.0, 1.0)];
    let mut blocks = tablet_blocks();
    blocks.push((
        0x05,
        2,
        line_item(LAYER, id(1, 14), CrdtId::END, CrdtId::END, Some(point)),
    ));
    blocks.push((
        0x05,
        2,
        line_item(LAYER, id(1, 14), CrdtId::END, CrdtId::END, Some(point)),
    ));
    let twice = page(&blocks);
    let plain = page(&tablet_blocks());
    assert_eq!(
        merge_pages(&plain, &twice).unwrap_err(),
        MergeError::Unrepresentable(MergeSide::Theirs)
    );
    let erased_with_a_value = body(|writer| {
        super::envelope(writer, LAYER, id(1, 14), CrdtId::END, CrdtId::END, 3);
        writer.subblock(6, |value| value.bytes(&[7]));
    });
    let mut blocks = tablet_blocks();
    blocks.push((0x08, 1, erased_with_a_value));
    assert_eq!(
        merge_pages(&page(&blocks), &plain).unwrap_err(),
        MergeError::Unrepresentable(MergeSide::Ours)
    );
    let mut huge = tombstone(LAYER, id(1, 14), CrdtId::END, CrdtId::END);
    let deleted_at = huge.len() - 4;
    huge[deleted_at..].copy_from_slice(&u32::MAX.to_le_bytes());
    let mut blocks = tablet_blocks();
    blocks.push((0x05, 2, huge));
    assert_eq!(
        merge_pages(&plain, &page(&blocks)).unwrap_err(),
        MergeError::Unrepresentable(MergeSide::Theirs)
    );
}

#[test]
fn merges_real_pages_edited_apart() {
    let mut checked = 0;
    for path in all_pages().into_iter().filter(|path| is_private(path)) {
        let bytes = std::fs::read(&path).unwrap();
        let Ok(base) = BlocksPage::read(&bytes) else {
            continue;
        };
        let mut ours = base.clone();
        let erased = base.resolve().unwrap().strokes().next().map(|(id, _)| id);
        let layers = base.resolve().unwrap().layers().count();
        edited(&mut ours, OURS, |edit| {
            drawn(edit, LAYER, At::Start, &stroke(1.0));
            if let Some(item) = erased {
                super::erased(edit, LAYER, item);
            }
        });
        let mut theirs = base;
        edited(&mut theirs, OTHER, |edit| {
            let mut layer = edit.add_layer("theirs").unwrap();
            layer.add_stroke_from(At::End, &stroke(2.0)).unwrap();
            on(edit, LAYER).rename("renamed").unwrap();
        });

        let page = merged(&ours.to_bytes(), &theirs.to_bytes());
        absorbs(&page, &bytes);
        let scene = page.resolve().unwrap();
        let strokes = stroke_ids(&page);
        assert!(strokes.len() >= 2, "{path:?}");
        assert!(
            erased.is_none_or(|erased| !strokes.contains(&erased)),
            "{path:?}"
        );
        assert_eq!(scene.layers().count(), layers + 1, "{path:?}");
        let first = scene.layers().next().unwrap();
        assert_eq!(first.label, Some("renamed"), "{path:?}");
        checked += 1;
    }
    if checked == 0 {
        eprintln!("note: no private pages; merging edited real pages is checked on none");
    }
}

#[test]
fn merges_real_pages_with_a_stroke_added_by_a_new_author() {
    let mut checked = 0;
    for path in all_pages().into_iter().filter(|path| is_private(path)) {
        let bytes = std::fs::read(&path).unwrap();
        let Ok(original) = BlocksPage::read(&bytes) else {
            continue;
        };
        let layer = original
            .resolve()
            .unwrap()
            .layers()
            .next()
            .map(|layer| layer.id);
        let mut changed = original;
        let (layer, drawn) = edited(&mut changed, OURS, |edit| {
            let layer = match layer {
                Some(layer) => layer,
                None => edit.add_layer("Layer 1").unwrap().node(),
            };
            (layer, drawn(edit, layer, At::End, &stroke(1.0)))
        });
        let edited_bytes = changed.to_bytes();

        let one =
            merge_pages(&edited_bytes, &bytes).unwrap_or_else(|error| panic!("{path:?}: {error}"));
        let other =
            merge_pages(&bytes, &edited_bytes).unwrap_or_else(|error| panic!("{path:?}: {error}"));
        assert!(
            one.to_bytes() == edited_bytes,
            "{path:?} merged into another page"
        );
        assert!(
            other.to_bytes() == edited_bytes,
            "{path:?} merged into another page"
        );
        let scene = one.resolve().unwrap();
        let shown = scene.layers().find(|found| found.id == layer).unwrap();
        std::assert_matches!(shown.items.last(), Some(NodeItem::Stroke { id, .. }) if *id == drawn,
            "{path:?}"
        );
        checked += 1;
    }
    if checked == 0 {
        eprintln!("note: no private pages; merging a new author's stroke is checked on none");
    }
}

#[test]
fn a_copy_follows_its_author_to_the_slot_a_merge_moved_it_to() {
    let base = tablet_page(1);
    let mut ours = base.clone();
    edited(&mut ours, OURS, |edit| {
        drawn(edit, LAYER, At::End, &stroke(1.0))
    });
    let mut other = base;
    edited(&mut other, CLASHING, |edit| {
        drawn(edit, LAYER, At::End, &stroke(2.0))
    });
    // both took the same slot and our uuid sorts higher, so the merge moves us
    let merged = merge_pages(&other.to_bytes(), &ours.to_bytes()).unwrap();
    edited(&mut ours, OURS, |edit| {
        drawn(edit, LAYER, At::End, &stroke(3.0))
    });
    std::assert_matches!(
        merge_pages(&ours.to_bytes(), &merged.to_bytes()),
        Err(MergeError::Authors(AuthorError::Moved { .. }))
    );

    assert!(yield_authors(&mut ours, &merged).unwrap());
    let both = merge_pages(&ours.to_bytes(), &merged.to_bytes()).unwrap();
    assert_eq!(both.resolve().unwrap().strokes().count(), 4);
    assert!(
        !yield_authors(&mut ours, &merged).unwrap(),
        "once is enough"
    );
    assert!(
        !yield_authors(&mut other, &merged).unwrap(),
        "the side that kept its slot has nothing to follow"
    );
}

#[cfg(feature = "client")]
#[test]
fn a_merge_into_the_account_moves_our_author_though_the_account_uuid_sorts_higher() {
    let base = tablet_page(1);
    let mut ours = base.clone();
    edited(&mut ours, CLASHING, |edit| {
        drawn(edit, LAYER, At::End, &stroke(1.0))
    });
    let mut account = base;
    edited(&mut account, OURS, |edit| {
        drawn(edit, LAYER, At::End, &stroke(2.0))
    });
    let account = Page::read(&account.to_bytes()).unwrap();
    let ours = Page::read(&ours.to_bytes()).unwrap();

    let merged = BlocksPage::read(&ours.merge_into(&account).unwrap().to_bytes()).unwrap();
    let kept = slots(&merged);
    assert!(
        kept.contains(&(u16::from(OURS_SLOT), OURS.to_owned())),
        "{kept:?}"
    );
    assert_eq!(merged.resolve().unwrap().strokes().count(), 3);
    let symmetric = BlocksPage::read(&super::merged(&ours, &account).to_bytes()).unwrap();
    assert!(
        !slots(&symmetric).contains(&(u16::from(OURS_SLOT), OURS.to_owned())),
        "the plain merge moves the higher uuid"
    );
}

/// the ids of the strokes a page shows, in drawing order
fn drawn_ids(page: &Page) -> Vec<DrawnId> {
    page.layers()
        .flat_map(|layer| layer.strokes())
        .map(|stroke| stroke.id())
        .collect()
}

/// the ids of the highlights a page shows, in order
fn highlight_ids(page: &Page) -> Vec<DrawnId> {
    page.layers()
        .flat_map(|layer| layer.highlights())
        .map(|highlight| highlight.id())
        .collect()
}

/// the name of the layer `layer` on `page`, if it has the layer
fn layer_name(page: &Page, layer: LayerId) -> Option<&str> {
    page.layer(layer).map(|found| found.name())
}

#[test]
fn a_layer_keeps_its_id_and_takes_edits_when_a_merge_moves_its_author() {
    let base = tablet_page(1);
    let mut ours = base.clone();
    let our_node = edited(&mut ours, OURS, |edit| {
        edit.add_layer("ours").unwrap().node()
    });
    let mut theirs = base;
    let their_node = edited(&mut theirs, CLASHING, |edit| {
        edit.add_layer("theirs").unwrap().node()
    });
    assert_eq!(our_node, their_node, "both copies made the same raw id");
    let ours = Page::read(&ours.to_bytes()).unwrap();
    let theirs = Page::read(&theirs.to_bytes()).unwrap();
    let held = ours.layer_id(our_node);
    let their_layer = theirs.layer_id(their_node);
    assert_ne!(held, their_layer);
    assert_eq!(
        layer_name(&theirs, held),
        None,
        "their copy lists no such install"
    );

    let mut merged = super::merged(&ours, &theirs);
    assert!(
        slots(&BlocksPage::read(&merged.to_bytes()).unwrap()).contains(&(2, OURS.to_owned())),
        "the merge moves our author"
    );
    assert_eq!(layer_name(&merged, held), Some("ours"));
    assert_eq!(layer_name(&merged, their_layer), Some("theirs"));
    assert!(merged.layers().any(|layer| layer.id() == held));
    merged
        .edit_as(install(OURS))
        .unwrap()
        .layer(held)
        .unwrap()
        .rename("renamed")
        .unwrap();
    let reread = Page::read(&merged.to_bytes()).unwrap();
    assert_eq!(layer_name(&reread, held), Some("renamed"));
    assert_eq!(layer_name(&reread, their_layer), Some("theirs"));
}

#[test]
fn a_stroke_keeps_its_id_when_a_merge_moves_its_author_and_the_page_is_read_again() {
    let base = tablet_page(1);
    let mut ours = base.clone();
    edited(&mut ours, OURS, |edit| {
        drawn(edit, LAYER, At::End, &stroke(1.0));
        on(edit, LAYER)
            .add_highlight(At::End, highlight("ours"))
            .unwrap();
    });
    let mut theirs = base;
    edited(&mut theirs, CLASHING, |edit| {
        drawn(edit, LAYER, At::End, &stroke(2.0))
    });
    let ours = Page::read(&ours.to_bytes()).unwrap();
    let theirs = Page::read(&theirs.to_bytes()).unwrap();
    let our_highlights = highlight_ids(&ours);
    assert_eq!(our_highlights.len(), 1);
    let [tablet, our_stroke] = drawn_ids(&ours)[..] else {
        panic!("the tablet's stroke and ours");
    };
    let [_, their_stroke] = drawn_ids(&theirs)[..] else {
        panic!("the tablet's stroke and theirs");
    };
    assert_eq!(our_stroke.install(), Some(install(OURS)));
    assert_eq!(their_stroke.install(), Some(install(CLASHING)));
    assert_ne!(our_stroke, their_stroke);

    for (first, second) in [(&ours, &theirs), (&theirs, &ours)] {
        let merged = super::merged(first, second);
        assert!(
            slots(&BlocksPage::read(&merged.to_bytes()).unwrap()).contains(&(2, OURS.to_owned())),
            "the merge moves our author"
        );
        let held = drawn_ids(&merged);
        assert_eq!(held.len(), 3);
        for kept in [tablet, our_stroke, their_stroke] {
            assert!(held.contains(&kept), "{kept} is on the merged page");
        }
        assert_eq!(highlight_ids(&merged), our_highlights);
        let reread = Page::read(&merged.to_bytes()).unwrap();
        assert_eq!(drawn_ids(&reread), held);
        assert_eq!(highlight_ids(&reread), our_highlights);
    }
}

#[test]
fn an_author_does_not_move_on_a_page_that_keeps_ids_as_bytes() {
    let mut blocks = tablet_blocks();
    blocks.push((0x0b, 1, vec![1, 2, 3]));
    let base = BlocksPage::read(&page(&blocks)).unwrap();
    let mut ours = base.clone();
    edited(&mut ours, OURS, |edit| {
        drawn(edit, LAYER, At::End, &stroke(1.0))
    });
    let mut other = base;
    edited(&mut other, CLASHING, |edit| {
        drawn(edit, LAYER, At::End, &stroke(2.0))
    });
    let unmovable = AuthorError::Unmovable {
        author: u16::from(OURS_SLOT),
    };
    for (first, second) in [(&other, &ours), (&ours, &other)] {
        assert_eq!(
            merge_pages(&first.to_bytes(), &second.to_bytes()).unwrap_err(),
            MergeError::Authors(unmovable.clone())
        );
    }
    let before = ours.to_bytes();
    assert_eq!(yield_authors(&mut ours, &other), Err(unmovable));
    assert_eq!(ours.to_bytes(), before);
}

/// a tablet page with `runs` erased runs in a row, each of the longest length a merge takes
fn erased_runs(runs: u64) -> Vec<u8> {
    let length = crate::files::page::merge::MAX_RUN;
    let mut blocks = tablet_blocks();
    let mut left = CrdtId::END;
    for run in 0..runs {
        let start = 100 + run * length;
        let mut erased = tombstone(LAYER, id(1, start), left, CrdtId::END);
        let deleted_at = erased.len() - 4;
        erased[deleted_at..].copy_from_slice(&u32::try_from(length).unwrap().to_le_bytes());
        blocks.push((0x08, 1, erased));
        left = id(1, start + length - 1);
    }
    page(&blocks)
}

#[test]
fn refuses_a_page_with_more_erased_ids_than_a_merge_expands() {
    let few = erased_runs(1);
    assert_eq!(merge_pages(&few, &few).unwrap().to_bytes(), few);

    let many = erased_runs(20);
    assert!(many.len() < 2_000, "{} bytes", many.len());
    std::assert_matches!(
        merge_pages(&many, &few),
        Err(MergeError::Unrepresentable(MergeSide::Ours))
    );
    std::assert_matches!(
        merge_pages(&few, &many),
        Err(MergeError::Unrepresentable(MergeSide::Theirs))
    );
}

#[test]
fn a_copy_gives_up_a_slot_the_settled_copy_gave_to_another_install() {
    let base = tablet_page(1);
    let strokes_of = |page: &BlocksPage, slot: u8| -> Vec<CrdtId> {
        page.resolve()
            .unwrap()
            .strokes()
            .map(|(id, _)| id)
            .filter(|id| id.author == slot)
            .collect()
    };
    // whichever uuid sorts higher, the settled copy keeps its ids
    for (settled_uuid, late_uuid) in [(OURS, CLASHING), (CLASHING, OURS)] {
        let mut settled = base.clone();
        edited(&mut settled, settled_uuid, |edit| {
            drawn(edit, LAYER, At::End, &stroke(1.0))
        });
        let mut late = base.clone();
        edited(&mut late, late_uuid, |edit| {
            drawn(edit, LAYER, At::End, &stroke(2.0))
        });
        let kept = strokes_of(&settled, OURS_SLOT);
        assert_eq!(strokes_of(&late, OURS_SLOT), kept, "both took the slot");

        assert!(yield_authors(&mut late, &settled).unwrap());
        assert_eq!(strokes_of(&late, OURS_SLOT), []);
        let merged = merge_pages(&late.to_bytes(), &settled.to_bytes()).unwrap();
        assert_eq!(strokes_of(&merged, OURS_SLOT), kept);
        assert_eq!(merged.resolve().unwrap().strokes().count(), 3);
        assert!(!yield_authors(&mut settled, &merged).unwrap());
        assert!(
            !yield_authors(&mut late, &merged).unwrap(),
            "once is enough"
        );
    }
}

/// two copies of a page that order the same two erased items opposite ways around a third
pub(crate) fn contradicting_pages() -> (Vec<u8>, Vec<u8>) {
    let apart = || {
        vec![
            (
                0x08,
                1,
                tombstone(LAYER, id(1, 40), CrdtId::END, CrdtId::END),
            ),
            (
                0x08,
                1,
                tombstone(LAYER, id(1, 42), CrdtId::END, CrdtId::END),
            ),
        ]
    };
    let mut ours = apart();
    ours.push((0x08, 1, tombstone(LAYER, id(1, 50), id(1, 40), id(1, 42))));
    let mut theirs = apart();
    theirs.push((0x08, 1, tombstone(LAYER, id(1, 52), id(1, 42), id(1, 40))));
    (tablet_with(ours), tablet_with(theirs))
}

#[test]
fn refuses_sides_whose_items_order_each_other_both_ways() {
    let (ours, theirs) = contradicting_pages();
    for side in [&ours, &theirs] {
        BlocksPage::read(side).unwrap().resolve().unwrap();
    }
    let contradicts = MergeError::Unresolved(ResolveError::Cycle {
        sequence: Sequence::Node(LAYER),
    });
    assert_eq!(merge_pages(&ours, &theirs).unwrap_err(), contradicts);
    assert_eq!(merge_pages(&theirs, &ours).unwrap_err(), contradicts);
    assert_eq!(contradicts.to_string(), "the merged page does not resolve");
    let mut live = Page::read(&ours).unwrap();
    std::assert_matches!(
        live.merge(&Page::read(&theirs).unwrap()),
        Err(MergeError::Unresolved(ResolveError::Cycle { .. }))
    );
}

#[test]
fn merges_typed_text_whose_runs_are_not_listed_by_id() {
    let runs = [
        (id(1, 20), id(1, 17), CrdtId::END, 0, Some("lo")),
        (id(1, 16), CrdtId::END, id(1, 20), 0, Some("he")),
        (id(1, 18), id(1, 17), id(1, 20), 0, Some("l")),
    ];
    let styles = [(id(1, 20), id(1, 31), 2), (CrdtId::END, id(1, 30), 1)];
    let listed = |runs: &[_], styles: &[_]| tablet_with(vec![(0x07, 1, root_text(runs, styles))]);
    let shuffled = listed(&runs, &styles);
    let by_id = merged(
        &listed(&[runs[1], runs[2], runs[0]], &styles),
        &tablet_with(Vec::new()),
    )
    .to_bytes();
    let runs_of = |bytes: &[u8]| -> Vec<u64> {
        BlocksPage::read(bytes)
            .unwrap()
            .blocks
            .iter()
            .filter_map(|block| match &block.body {
                BlockBody::RootText(text) => Some(&text.items),
                _ => None,
            })
            .flatten()
            .map(|item| item.item_id.counter)
            .collect()
    };
    assert_eq!(runs_of(&shuffled), [20, 16, 18]);
    assert_eq!(runs_of(&by_id), [16, 18, 20]);
    assert_eq!(
        runs_of(&merged(&shuffled, &shuffled).to_bytes()),
        [20, 16, 18],
        "a side that holds every merged run keeps its order"
    );
    assert_eq!(merged(&shuffled, &by_id).to_bytes(), by_id);

    let live = Page::read(&shuffled).unwrap();
    assert_eq!(live.to_bytes(), shuffled);
    assert_eq!(live.text().unwrap().to_string(), "hello");
    let merged = super::merged(&live, &Page::read(&by_id).unwrap());
    assert_eq!(merged.to_bytes(), by_id);
}

#[cfg(feature = "library")]
#[test]
fn an_anchor_with_a_tablet_stroke_that_does_not_write_back_merges_with_the_account_copy() {
    use crate::files::page::merge_bytes_into;
    let (tablet, quirky) = super::quirky_tablet_page();
    // the library's anchor: the page as this crate writes it after our author joined
    let mut ours = BlocksPage::read(&tablet).unwrap();
    claim(&mut ours, OURS);
    let ours = ours.to_bytes();
    let added = line_item(
        LAYER,
        id(1, 15),
        CrdtId::END,
        CrdtId::END,
        Some(&[(2.0, 2.0)]),
    );
    let theirs = with_block(&tablet, &added);
    let merged = merge_bytes_into(ours.into(), theirs.into())
        .unwrap()
        .to_bytes();
    let holds = |part: &[u8]| merged.windows(part.len()).any(|window| window == part);
    assert!(
        holds(&quirky),
        "the tablet's stroke is kept as it was written"
    );
    assert!(holds(&added), "the account's new stroke is merged in");
}

#[cfg(feature = "library")]
#[test]
fn a_writer_closed_while_the_tablet_drew_still_merges_with_the_account_copy() {
    use crate::files::page::merge_bytes_into;
    let (tablet, quirky) = super::quirky_tablet_page();
    let mut anchor = BlocksPage::read(&tablet).unwrap();
    claim(&mut anchor, OURS);
    let anchor = anchor.to_bytes();
    let mut writer = BlocksPage::read(&anchor).unwrap();
    edited(&mut writer, OURS, |edit| {
        drawn(edit, LAYER, At::End, &stroke(3.0))
    });
    let writer = writer.to_bytes();
    let added = line_item(
        LAYER,
        id(1, 15),
        CrdtId::END,
        CrdtId::END,
        Some(&[(2.0, 2.0)]),
    );
    let theirs = with_block(&tablet, &added);
    let library = merge_bytes_into(anchor.into(), theirs.clone().into())
        .unwrap()
        .to_bytes();
    // the writer closes into the library's page, and the next sync merges that with the account
    let closed = merge_bytes_into(writer.into(), library.into())
        .unwrap()
        .to_bytes();
    assert!(
        closed.windows(quirky.len()).any(|window| window == quirky),
        "the tablet's stroke is kept as it was written"
    );
    merge_bytes_into(closed.into(), theirs.into()).unwrap();
}

/// a page's bytes with one more stroke block
#[cfg(feature = "library")]
fn with_block(page: &[u8], body: &[u8]) -> Vec<u8> {
    let mut out = page.to_vec();
    out.extend_from_slice(&u32::try_from(body.len()).unwrap().to_le_bytes());
    out.extend_from_slice(&[0, 1, 2, 0x05]);
    out.extend_from_slice(body);
    out
}

#[test]
fn an_empty_run_of_typed_text_merges_with_itself_to_its_own_bytes() {
    let bytes = super::text_runs_styled(&[(id(1, 20), 17)]);
    let merged = merge_pages(&bytes, &bytes).unwrap();
    assert_eq!(merged.to_bytes(), bytes);
    assert_eq!(
        merged.resolve(),
        BlocksPage::read(&bytes).unwrap().resolve()
    );
}
