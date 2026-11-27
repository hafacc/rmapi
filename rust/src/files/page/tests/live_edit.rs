//! edits to a [`Page`], checked against `scene.rs` and a reader of its changes

#![expect(
    clippy::similar_names,
    clippy::type_complexity,
    clippy::needless_for_each,
    clippy::drop_non_drop,
    reason = "tests: a line beside a live page"
)]

use super::edit::{LAYER, OTHER, OURS, highlight, stroke, tablet_page};
use super::live::{check_order, same_shown, shown_live, shown_scene};
use super::scene::{compacted_tombstone, crdt_example, tombstone_anchor};
use super::{all_pages, is_private, read};
use crate::entities::InstallId;
use crate::files::page::FIRST_LAYER_NAME;
use crate::files::page::TextOffset;
use crate::files::page::blocks::CrdtId;
use crate::files::page::blocks::{BlocksPage, Stroke};
use crate::files::page::model::encode_points;
use crate::files::page::{
    At, EditError, EditOp, EncodedStroke, InlineFormat, LayerId, OpError, Page, PageChange,
    PageChanges, ParagraphStyle, Shown, Slot, TextSnapshot,
};
use proptest::prelude::*;
use std::collections::BTreeMap;

/// a stroke to add, with its points encoded into `buffer`
pub(super) fn stroke_in<'buffer>(
    line: &Stroke,
    buffer: &'buffer mut Vec<u8>,
) -> EncodedStroke<'buffer> {
    let (encoding, points) = encode_points(&line.points);
    *buffer = points;
    EncodedStroke {
        pen: line.pen,
        color: line.color,
        color_rgba: line.color_rgba,
        thickness_scale: line.thickness_scale,
        starting_length: line.starting_length,
        points: crate::files::page::PointBytes::of(encoding, buffer),
    }
}

/// edit `page` as the install `uuid` from here on
fn claim(page: &mut Page, uuid: &str) {
    drop(page.edit_as(InstallId::parse(uuid).unwrap()).unwrap());
}

/// a node's name and visibility
fn registers(page: &Page, node: CrdtId) -> (Option<&str>, Option<bool>) {
    page.model()
        .map_or((None, None), |model| model.node_registers(node))
}

/// a reader that knows only the changes it is handed
#[derive(Debug, Clone, Default, PartialEq)]
pub(crate) struct Reader {
    nodes: BTreeMap<LayerId, (Option<String>, Option<bool>, Vec<Shown>)>,
    text: Option<TextSnapshot>,
    scene: (
        Option<LayerId>,
        Option<bool>,
        Option<bool>,
        Option<(u32, u32)>,
    ),
}

/// a reader's view of a node and the items it holds
#[derive(Debug, Clone, PartialEq)]
pub(super) enum Seen {
    Node(LayerId, Option<String>, Option<bool>, Vec<Self>),
    Item(Shown),
}

fn utf16_index(text: &str, offset: usize) -> usize {
    let mut units = 0;
    for (byte, character) in text.char_indices() {
        if units == offset {
            return byte;
        }
        units += character.len_utf16();
    }
    assert_eq!(units, offset, "an offset past the text");
    text.len()
}

impl Reader {
    fn node(&mut self, node: LayerId) -> &mut (Option<String>, Option<bool>, Vec<Shown>) {
        self.nodes.entry(node).or_default()
    }

    pub(super) fn apply(&mut self, change: &PageChange) {
        match change {
            PageChange::NodeAdd {
                parent,
                index,
                node,
            } => {
                self.node(*node);
                self.node(*parent).2.insert(*index, Shown::Node(*node));
            }
            PageChange::NodeSet {
                node,
                label,
                visible,
            } => {
                let entry = self.node(*node);
                entry.0.clone_from(label);
                entry.1 = *visible;
            }
            PageChange::StrokeAdd { node, index, slot } => {
                self.node(*node).2.insert(*index, Shown::Stroke(*slot));
            }
            PageChange::HighlightAdd { node, index, slot } => {
                self.node(*node).2.insert(*index, Shown::Highlight(*slot));
            }
            PageChange::TextItemAdd { node, index, slot } => {
                self.node(*node).2.insert(*index, Shown::Text(*slot));
            }
            PageChange::ItemRemove { node, index } => {
                self.node(*node).2.remove(*index);
            }
            PageChange::NodeReset { node, items } => self.node(*node).2.clone_from(items),
            PageChange::TextSplice {
                start,
                removed,
                inserted,
                formats,
            } => {
                let text = self.text.as_mut().expect("a splice of text there is");
                let (start, removed) = (start.units(), *removed);
                let from = utf16_index(&text.text, start);
                let to = utf16_index(&text.text, start + removed);
                let paragraph = text.text[..from].matches('\n').count();
                let lost = text.text[from..to].matches('\n').count();
                let gained = inserted.matches('\n').count();
                text.styles
                    .splice(paragraph + 1..paragraph + 1 + lost, vec![None; gained]);
                text.text.replace_range(from..to, inserted);
                let added: usize = inserted.encode_utf16().count();
                let mut kept = Vec::new();
                let mut placed = false;
                let put_new = |kept: &mut Vec<(usize, InlineFormat)>| {
                    for (offset, code) in formats {
                        kept.push((offset.units(), *code));
                    }
                };
                let held = std::mem::take(&mut text.formats);
                for (at, code) in held.into_iter().map(|(at, code)| (at.units(), code)) {
                    if at < start {
                        kept.push((at, code));
                    } else if at == start || at == start + removed {
                        kept.push((start, code));
                    } else if at < start + removed {
                    } else {
                        if !placed {
                            put_new(&mut kept);
                            placed = true;
                        }
                        kept.push((at + added - removed, code));
                    }
                }
                if !placed {
                    put_new(&mut kept);
                }
                kept.sort_by_key(|(at, _)| *at);
                text.formats = kept
                    .into_iter()
                    .map(|(at, code)| (TextOffset::from_units(at), code))
                    .collect();
            }
            PageChange::TextReset { text } => self.text.clone_from(text),
            PageChange::ParagraphStyle { paragraph, style } => {
                let text = self.text.as_mut().expect("a style of text there is");
                text.styles[*paragraph] = *style;
            }
            PageChange::SceneInfo {
                current_layer,
                background_visible,
                root_document_visible,
                paper_size,
            } => {
                self.scene = (
                    *current_layer,
                    *background_visible,
                    *root_document_visible,
                    *paper_size,
                );
            }
        }
    }

    pub(crate) fn apply_all(&mut self, changes: &PageChanges<'_>) {
        match changes {
            PageChanges::Delta(changes) => changes.clone().for_each(|change| self.apply(change)),
            PageChanges::Reset(changes) => {
                *self = Self::default();
                changes.iter().for_each(|change| self.apply(change));
            }
        }
    }

    fn seen_node(&self, node: LayerId, depth: usize) -> Seen {
        let (label, visible, items) = self.nodes.get(&node).cloned().unwrap_or_default();
        assert!(depth < 64, "a node contains itself");
        Seen::Node(
            node,
            label,
            visible,
            items
                .iter()
                .map(|item| match item {
                    Shown::Node(child) => self.seen_node(*child, depth + 1),
                    other => Seen::Item(*other),
                })
                .collect(),
        )
    }

    /// the page the reader shows
    pub(super) fn seen(
        &self,
    ) -> (
        Seen,
        Option<TextSnapshot>,
        (
            Option<LayerId>,
            Option<bool>,
            Option<bool>,
            Option<(u32, u32)>,
        ),
    ) {
        (
            self.seen_node(LayerId::ROOT, 0),
            self.text.clone(),
            self.scene,
        )
    }
}

/// a reader of `page`, and the version it saw
pub(super) fn start_reader(page: &Page) -> (Reader, crate::files::page::PageVersion) {
    let mut reader = Reader::default();
    reader.apply_all(&page.changes_since(page.version() + 1));
    (reader, page.version())
}

/// bring a reader up to date with `page`, checking it shows what a new one does
pub(super) fn check_reader(
    reader: &mut Reader,
    seen_at: &mut crate::files::page::PageVersion,
    page: &Page,
) {
    reader.apply_all(&page.changes_since(*seen_at));
    *seen_at = page.version();
    let mut fresh = Reader::default();
    fresh.apply_all(&page.changes_since(page.version() + 1));
    assert_eq!(
        reader.seen(),
        fresh.seen(),
        "a reader of the changes shows otherwise"
    );
}

/// one edit, with targets chosen from what the page holds
#[derive(Debug, Clone)]
pub(super) enum Op {
    Stroke { layer: Pick, at: Pick },
    Highlight { layer: Pick, at: Pick },
    Erase(Vec<Pick>),
    AddLayer,
    Rename { layer: Pick, name: u8 },
    Hide { layer: Pick, visible: bool },
}

/// a choice among any number of options
#[derive(Debug, Clone, Copy)]
pub(super) struct Pick(pub(super) usize);

impl Pick {
    pub(super) fn index(self, count: usize) -> usize {
        self.0 % count.max(1)
    }
}

fn pick() -> impl Strategy<Value = Pick> {
    any::<usize>().prop_map(Pick)
}

pub(super) fn ops(size: usize) -> impl Strategy<Value = Vec<Op>> {
    prop::collection::vec(
        prop_oneof![
            6 => (pick(), pick()).prop_map(|(layer, at)| Op::Stroke { layer, at }),
            1 => (pick(), pick()).prop_map(|(layer, at)| Op::Highlight { layer, at }),
            2 => prop::collection::vec(pick(), 1..4).prop_map(Op::Erase),
            1 => Just(Op::AddLayer),
            1 => (pick(), any::<u8>()).prop_map(|(layer, name)| Op::Rename { layer, name }),
            1 => (pick(), any::<bool>()).prop_map(|(layer, visible)| Op::Hide { layer, visible }),
        ],
        0..size,
    )
}

/// the layers a page shows and the live items of each
fn targets(page: &BlocksPage) -> (Vec<CrdtId>, Vec<(CrdtId, CrdtId)>) {
    let scene = page.resolve().unwrap();
    let layers: Vec<CrdtId> = scene.layers().map(|layer| layer.id).collect();
    let items = scene
        .layers()
        .flat_map(|layer| {
            layer.items.iter().filter_map(|item| match item {
                crate::files::page::blocks::NodeItem::Stroke { id, .. }
                | crate::files::page::blocks::NodeItem::Highlight { id, .. } => {
                    Some((layer.id, *id))
                }
                _ => None,
            })
        })
        .collect();
    (layers, items)
}

/// the place an item goes: the start, the end, or after an item that is one element
fn placement(live: &Page, layer: CrdtId, at: Pick) -> At {
    let singles: Vec<Slot> = live
        .sequence(layer)
        .iter()
        .filter_map(|id| {
            let slot = live.slot_of(*id)?;
            let single = live.model()?.item(slot)?.span() == 1;
            (single && live.id_of(slot) == Some(*id)).then_some(slot)
        })
        .collect();
    match at.index(singles.len() + 2) {
        0 => At::Start,
        position if position > singles.len() => At::End,
        position => At::After(singles[position - 1]),
    }
}

/// the ids of the nodes and items a node shows, in order
fn shown_ids(live: &Page, node: CrdtId) -> Vec<CrdtId> {
    live.items(node)
        .into_iter()
        .map(|shown| match shown {
            Shown::Node(layer) => live.node_of(layer).unwrap(),
            Shown::Stroke(slot) | Shown::Highlight(slot) | Shown::Text(slot) => {
                live.id_of(slot).unwrap()
            }
        })
        .collect()
}

/// the highest counter of any id the page's sequences hold
fn highest_counter(live: &Page) -> u64 {
    let model = live.model().unwrap();
    model
        .sequences
        .keys()
        .flat_map(|node| live.sequence(node.id()))
        .map(|id| id.counter)
        .max()
        .unwrap_or_default()
}

/// make the edit `op` through the page's objects, checking it did what it was asked
#[expect(
    clippy::too_many_lines,
    reason = "one arm and its checks for each edit"
)]
fn apply(live: &mut Page, op: &Op, number: usize) {
    let (layers, items) = targets(&live.to_blocks());
    let x = f32::from(u8::try_from(number % 200).unwrap());
    let pick = |layer: &Pick| layers.get(layer.index(layers.len().max(1))).copied();
    match op {
        Op::Stroke { layer, at } | Op::Highlight { layer, at } => {
            let Some(layer) = pick(layer) else {
                return;
            };
            let at = placement(live, layer, *at);
            let before = shown_ids(live, layer);
            let highest = highest_counter(live);
            let anchor = match at {
                At::After(slot) => live.id_of(slot),
                At::Start | At::End => None,
            };
            let mut edit = live.edit_as(InstallId::parse(OURS).unwrap()).unwrap();
            let mut layer_mut = edit.layer_at(layer).unwrap();
            let added = if let Op::Stroke { .. } = op {
                layer_mut.add_stroke_from(at, &stroke(x)).unwrap()
            } else {
                layer_mut.add_highlight(at, highlight("word")).unwrap()
            };
            drop(edit);
            let id = live.id_of(added).unwrap();
            assert!(id.counter > highest, "a new item takes a fresh id");
            assert!(!before.contains(&id), "a new item takes an unused id");
            // the place is in the sequence, which holds erased items too
            let sequence = live.sequence(layer);
            let position = sequence.iter().position(|item| *item == id).unwrap();
            let expected = match anchor {
                Some(anchor) => sequence.iter().position(|item| *item == anchor).unwrap() + 1,
                None if at == At::Start => 0,
                None => sequence.len() - 1,
            };
            assert_eq!(position, expected, "the new item lands at {at:?}");
            let mut rest = shown_ids(live, layer);
            rest.retain(|shown| *shown != id);
            assert_eq!(rest, before, "the other items stay as they were");
        }
        Op::Erase(picks) => {
            if items.is_empty() {
                return;
            }
            let mut by_layer: BTreeMap<CrdtId, Vec<Slot>> = BTreeMap::new();
            for pick in picks {
                let (node, item) = items[pick.index(items.len())];
                by_layer
                    .entry(node)
                    .or_default()
                    .push(live.slot_of(item).unwrap());
            }
            let before: BTreeMap<CrdtId, Vec<CrdtId>> = by_layer
                .keys()
                .map(|node| (*node, shown_ids(live, *node)))
                .collect();
            let erased: Vec<CrdtId> = by_layer
                .values()
                .flatten()
                .map(|slot| live.id_of(*slot).unwrap())
                .collect();
            let mut edit = live.edit_as(InstallId::parse(OURS).unwrap()).unwrap();
            for (node, slots) in by_layer {
                edit.layer_at(node).unwrap().erase(slots).unwrap();
            }
            drop(edit);
            for (node, shown) in before {
                let kept: Vec<CrdtId> = shown
                    .into_iter()
                    .filter(|id| !erased.contains(id))
                    .collect();
                assert_eq!(
                    shown_ids(live, node),
                    kept,
                    "exactly the picked items are erased"
                );
            }
        }
        Op::AddLayer => {
            let mut edit = live.edit_as(InstallId::parse(OURS).unwrap()).unwrap();
            edit.add_layer("added").unwrap();
            drop(edit);
            let (after, _) = targets(&live.to_blocks());
            let new: Vec<CrdtId> = after
                .iter()
                .filter(|layer| !layers.contains(layer))
                .copied()
                .collect();
            assert_eq!(new.len(), 1, "one layer is added");
            assert_eq!(registers(live, new[0]).0, Some("added"));
        }
        Op::Rename { layer, name } => {
            if let Some(layer) = pick(layer) {
                let label = format!("layer {name}");
                let mut edit = live.edit_as(InstallId::parse(OURS).unwrap()).unwrap();
                edit.layer_at(layer).unwrap().rename(&label).unwrap();
                drop(edit);
                assert_eq!(registers(live, layer).0, Some(label.as_str()));
            }
        }
        Op::Hide { layer, visible } => {
            if let Some(layer) = pick(layer) {
                let mut edit = live.edit_as(InstallId::parse(OURS).unwrap()).unwrap();
                edit.layer_at(layer).unwrap().set_visible(*visible).unwrap();
                drop(edit);
                assert_eq!(registers(live, layer).1, Some(*visible));
            }
        }
    }
}

/// check that the page reads back the same and is ordered as `scene.rs` orders it
pub(super) fn check_live(live: &Page) {
    let bytes = live.to_bytes();
    let scene = BlocksPage::read(&bytes).unwrap();
    let resolved = scene.resolve().unwrap();
    assert!(same_shown(&shown_live(live), &shown_scene(&resolved)));
    for node in live.model().unwrap().sequences.keys() {
        check_order(live, &scene, node.id(), "edited");
    }
    let reread = Page::read(&bytes).unwrap();
    assert!(reread.to_bytes() == bytes);
}

fn start_pages() -> Vec<Vec<u8>> {
    vec![
        tablet_page(0).to_bytes(),
        tablet_page(3).to_bytes(),
        crdt_example(),
        tombstone_anchor(),
        compacted_tombstone(),
    ]
}

proptest! {
    #![proptest_config(crate::proptest_config(128))]
    #[test]
    fn edits_match_resolve_and_readers_follow(start in 0..5usize, ops in ops(24)) {
        let bytes = &start_pages()[start];
        let mut live = Page::read(bytes).unwrap();
        claim(&mut live, OURS);
        let (mut reader, mut seen_at) = start_reader(&live);
        for (number, op) in ops.iter().enumerate() {
            apply(&mut live, op, number);
            check_live(&live);
            check_reader(&mut reader, &mut seen_at, &live);
        }
    }
}

#[test]
fn edits_real_pages_as_resolve_shows_them() {
    let (mut checked, mut legacy) = (0, 0);
    for path in all_pages().into_iter().filter(|path| is_private(path)) {
        let bytes = std::fs::read(&path).unwrap();
        let mut live = Page::read(&bytes).unwrap();
        if BlocksPage::read(&bytes).is_err() {
            assert!(
                matches!(
                    live.edit_as(InstallId::parse(OURS).unwrap()),
                    Err(EditError::ReadOnly)
                ),
                "{path:?} is a page from before version 6 that could be edited"
            );
            legacy += 1;
            continue;
        }
        claim(&mut live, OURS);
        let picks = Pick;
        let script = [
            Op::Stroke {
                layer: picks(0),
                at: picks(usize::MAX),
            },
            Op::Stroke {
                layer: picks(0),
                at: picks(1),
            },
            Op::Stroke {
                layer: picks(0),
                at: picks(0),
            },
            Op::Erase(vec![picks(0), picks(7)]),
            Op::AddLayer,
            Op::Stroke {
                layer: picks(usize::MAX),
                at: picks(usize::MAX),
            },
            Op::Highlight {
                layer: picks(0),
                at: picks(3),
            },
            Op::Rename {
                layer: picks(0),
                name: 1,
            },
            Op::Hide {
                layer: picks(0),
                visible: false,
            },
        ];
        for (number, op) in script.iter().enumerate() {
            apply(&mut live, op, number);
        }
        check_live(&live);
        checked += 1;
    }
    eprintln!("edited {checked} private pages; {legacy} from before version 6 can only be read");
}

#[test]
fn refuses_what_it_cannot_do_and_changes_nothing() {
    let bytes = tablet_page(2).to_bytes();
    let mut live = Page::read(&bytes).unwrap();
    let mut buffer = Vec::new();
    let line = stroke(1.0);
    assert_eq!(
        live.draw(LAYER, At::End, &stroke_in(&line, &mut buffer))
            .unwrap_err(),
        OpError::NoAuthor
    );
    claim(&mut live, OURS);
    let version = live.version();
    let before = live.to_bytes();
    assert_eq!(
        live.draw(CrdtId::new(9, 9), At::End, &stroke_in(&line, &mut buffer))
            .unwrap_err(),
        OpError::NodeNotFound(CrdtId::new(9, 9))
    );
    assert_eq!(
        live.erase_in(
            LAYER,
            [Slot {
                page: 0,
                index: 999
            }]
        )
        .unwrap_err(),
        OpError::SlotNotFound(Slot {
            page: 0,
            index: 999
        })
    );
    assert_eq!(
        live.rename_layer(CrdtId::new(9, 9), "x").unwrap_err(),
        OpError::NodeNotFound(CrdtId::new(9, 9))
    );
    assert_eq!(live.replace_text(0..0, "x").unwrap_err(), OpError::NoText);
    assert!(live.to_bytes() == before);
    assert_eq!(live.version(), version);
    std::assert_matches!(
        live.changes_since(version),
        PageChanges::Delta(changes) if changes.len() == 0
    );
}

#[test]
fn a_stroke_placed_against_the_order_is_refused_and_leaves_nothing_behind() {
    let mut live = Page::read(&tablet_page(2).to_bytes()).unwrap();
    claim(&mut live, OURS);
    let mut buffer = Vec::new();
    let line = stroke(1.0);
    let mut drawn_on = |page: &mut Page| {
        page.draw(LAYER, At::End, &stroke_in(&line, &mut buffer))
            .unwrap()
    };
    let first = drawn_on(&mut live);
    let second = drawn_on(&mut live);
    let (first, second) = (live.id_of(first).unwrap(), live.id_of(second).unwrap());
    let mut before = live.clone();

    let mut data = crate::files::page::op::StrokeData::from(&stroke(1.0));
    data.timestamp_id = Some(CrdtId::new(200, 900_000));
    let backward = EditOp::AddStroke {
        node: LAYER,
        id: CrdtId::new(201, 800_000),
        left: second,
        right: first,
        stroke: data,
    };
    std::assert_matches!(live.apply(&backward), Err(OpError::Damaged(_)));
    assert!(live.to_bytes() == before.to_bytes());
    let (next, other) = (drawn_on(&mut live), drawn_on(&mut before));
    assert_eq!(
        live.id_of(next),
        before.id_of(other),
        "the next id is minted as if the stroke had never been tried"
    );
}

#[test]
fn types_text_with_surrogate_pairs_and_paragraphs() {
    let mut live = Page::read(&tablet_page(0).to_bytes()).unwrap();
    claim(&mut live, OURS);
    let (mut reader, mut seen_at) = start_reader(&live);
    live.create_text(crate::files::page::DeviceModel::Rm110)
        .unwrap();
    live.replace_text(0..0, "héllo 😀 world").unwrap();
    check_reader(&mut reader, &mut seen_at, &live);
    assert_eq!(live.text_snapshot().unwrap().text, "héllo 😀 world");
    assert_eq!(
        live.replace_text(7..7, "x").unwrap_err(),
        OpError::NotOnCharBoundary(7)
    );
    live.replace_text(6..8, "🎉🎉").unwrap();
    assert_eq!(live.text_snapshot().unwrap().text, "héllo 🎉🎉 world");
    live.replace_text(5..6, "\n").unwrap();
    live.set_paragraph_style(6, ParagraphStyle::Heading)
        .unwrap();
    live.insert_format(0, 3).unwrap();
    live.replace_text(0..1, "H").unwrap();
    check_reader(&mut reader, &mut seen_at, &live);
    let text = live.text_snapshot().unwrap();
    assert_eq!(text.text, "Héllo\n🎉🎉 world");
    assert_eq!(text.styles, [None, Some(ParagraphStyle::Heading)]);
    assert_eq!(text.formats, [(TextOffset::START, InlineFormat::ItalicOn)]);
    check_live(&live);
    let reread = Page::read(&live.to_bytes()).unwrap();
    assert_eq!(reread.text_snapshot(), live.text_snapshot());
}

/// one text edit, as a range by fractions of the text and its replacement
#[derive(Debug, Clone)]
enum TextOp {
    Replace(Pick, Pick, String),
    Format(Pick, u32),
    Formatted(Pick, String, bool),
    Style(Pick, u8),
}

fn text_ops() -> impl Strategy<Value = Vec<TextOp>> {
    prop::collection::vec(
        prop_oneof![
            6 => (pick(), pick(), "[ab\n😀é]{0,4}").prop_map(|(from, to, text)| TextOp::Replace(from, to, text)),
            1 => (pick(), 0..4u32).prop_map(|(at, code)| TextOp::Format(at, code)),
            2 => (pick(), "[ab\n😀é]{0,4}", any::<bool>()).prop_map(|(at, text, bold)| TextOp::Formatted(at, text, bold)),
            1 => (pick(), 0..8u8).prop_map(|(at, code)| TextOp::Style(at, code)),
        ],
        0..30,
    )
}

/// the offsets of `text` that are not inside a surrogate pair
fn boundaries(text: &str) -> Vec<usize> {
    let mut out = vec![0];
    let mut units = 0;
    for character in text.chars() {
        units += character.len_utf16();
        out.push(units);
    }
    out
}

proptest! {
    #![proptest_config(crate::proptest_config(128))]
    #[test]
    fn typed_text_matches_resolve_and_readers_follow(ops in text_ops()) {
        let mut live = Page::read(&tablet_page(0).to_bytes()).unwrap();
        claim(&mut live, OURS);
        let (mut reader, mut seen_at) = start_reader(&live);
        live.create_text(crate::files::page::DeviceModel::Rm110).unwrap();
        let mut expected = String::new();
        for op in &ops {
            let offsets = boundaries(&expected);
            match op {
                TextOp::Replace(from, to, text) => {
                    let (mut from, mut to) = (offsets[from.index(offsets.len())], offsets[to.index(offsets.len())]);
                    if from > to {
                        std::mem::swap(&mut from, &mut to);
                    }
                    live.replace_text(from..to, text).unwrap();
                    let (byte_from, byte_to) = (utf16_index(&expected, from), utf16_index(&expected, to));
                    expected.replace_range(byte_from..byte_to, text);
                }
                TextOp::Format(at, code) => {
                    live.insert_format(offsets[at.index(offsets.len())], *code).unwrap();
                }
                TextOp::Formatted(at, text, bold) => {
                    let at = offsets[at.index(offsets.len())];
                    let codes = if *bold { (1, 2) } else { (3, 4) };
                    live.insert_formatted(at, text, codes).unwrap();
                    expected.insert_str(utf16_index(&expected, at), text);
                }
                TextOp::Style(at, code) => {
                    live.set_paragraph_style(offsets[at.index(offsets.len())], ParagraphStyle::from_code(*code)).unwrap();
                }
            }
            prop_assert_eq!(&live.text_snapshot().unwrap().text, &expected);
            check_live(&live);
            check_reader(&mut reader, &mut seen_at, &live);
        }
    }
}

#[test]
fn hands_out_a_reset_when_too_far_behind() {
    let mut live = Page::read(&tablet_page(0).to_bytes()).unwrap();
    claim(&mut live, OURS);
    let mut buffer = Vec::new();
    let line = stroke(1.0);
    for _ in 0..1100 {
        live.draw(LAYER, At::End, &stroke_in(&line, &mut buffer))
            .unwrap();
    }
    std::assert_matches!(
        live.changes_since(crate::files::page::PageVersion::default()),
        PageChanges::Reset(_)
    );
    std::assert_matches!(live.changes_since(live.version() - 10), PageChanges::Delta(changes) if changes.len() == 10);
    std::assert_matches!(
        live.changes_since(live.version() + 1),
        PageChanges::Reset(_)
    );
}

#[test]
fn another_copy_applies_the_ops_edits_return() {
    let bytes = crdt_example();
    let mut live = Page::read(&bytes).unwrap();
    live.keep_ops();
    {
        let mut edit = live.edit_as(InstallId::parse(OURS).unwrap()).unwrap();
        let mut layer = edit.layer_at(LAYER).unwrap();
        let line = stroke(1.0);
        let first = layer.add_stroke_from(At::End, &line).unwrap();
        let second = layer.add_stroke_from(At::After(first), &line).unwrap();
        layer.add_stroke_from(At::Start, &line).unwrap();
        layer
            .add_highlight(At::After(second), highlight("word"))
            .unwrap();
        layer.erase([first]).unwrap();
        let mut added = edit.add_layer("Sketch").unwrap();
        added.rename("Ink").unwrap();
        added.set_visible(false).unwrap();
        added.make_current().unwrap();
        let mut text = edit
            .text()
            .or_create(crate::files::page::DeviceModel::Rm110)
            .unwrap();
        let at = TextOffset::from_units;
        text.insert(at(0), "one\ntwo").unwrap();
        text.replace(at(1)..at(2), "😀").unwrap();
        text.insert(at(4), "x").unwrap();
        text.insert_format(at(3), InlineFormat::BoldOn).unwrap();
        text.set_paragraph_style(at(6), ParagraphStyle::Bold)
            .unwrap();
    }
    let ops: Vec<EditOp> = live.take_ops().collect();
    std::assert_matches!(ops.first(), Some(EditOp::Author { .. }));
    let mut copy = Page::read(&bytes).unwrap();
    let (mut reader, mut seen_at) = start_reader(&copy);
    for op in &ops {
        copy.apply(op).unwrap();
    }
    assert!(
        copy.to_bytes() == live.to_bytes(),
        "the copy wrote otherwise"
    );
    check_reader(&mut reader, &mut seen_at, &copy);
    check_live(&copy);
    let before = copy.to_bytes();
    for op in &ops {
        if let Err(error) = copy.apply(op) {
            std::assert_matches!(error, OpError::Taken(_) | OpError::TextExists);
        }
    }
    assert!(
        copy.to_bytes() == before,
        "applying the ops again changed the page"
    );
}

#[test]
fn text_typed_among_runs_inserted_apart_is_shown_as_it_lands() {
    let mut base = Page::empty();
    claim(&mut base, OURS);
    base.create_text(crate::files::page::DeviceModel::Rm110)
        .unwrap();
    let base = base.to_bytes();
    let typed_by = |uuid: &str, text: &str| {
        let mut page = Page::read(&base).unwrap();
        claim(&mut page, uuid);
        page.replace_text(0..0, text).unwrap();
        page
    };

    let mut moved = 0;
    for (typist, other) in [(OURS, OTHER), (OTHER, OURS)] {
        let mut merged = super::merged(&typed_by(typist, "ab"), &typed_by(other, "cd"));
        claim(&mut merged, typist);
        let len = merged.text().unwrap().end().units();
        assert_eq!(len, 4);
        for start in 0..=len {
            for end in start..=len {
                for typed in ["", "xy"] {
                    let mut page = merged.clone();
                    let mut reader = Reader::default();
                    reader
                        .apply_all(&page.changes_since(crate::files::page::PageVersion::default()));
                    let version = page.version();
                    page.replace_text(start..end, typed).unwrap();
                    let changes = page.changes_since(version);
                    std::assert_matches!(changes, PageChanges::Delta(_));
                    reader.apply_all(&changes);
                    let mut fresh = Reader::default();
                    fresh
                        .apply_all(&page.changes_since(crate::files::page::PageVersion::default()));
                    assert_eq!(reader, fresh, "{start}..{end} replaced with {typed:?}");
                    let text = page.text_snapshot().unwrap().text;
                    if !typed.is_empty() && text.find(typed) != Some(start) {
                        moved += 1;
                    }
                }
            }
        }
    }
    assert!(moved > 0, "the case this test is for");
}

#[test]
fn a_stroke_drawn_among_strokes_drawn_apart_is_shown_as_it_lands() {
    let base = tablet_page(2).to_bytes();
    let drawn_by = |uuid: &str| {
        let mut page = Page::read(&base).unwrap();
        claim(&mut page, uuid);
        let mut buffer = Vec::new();
        for x in [1.0, 2.0] {
            page.draw(LAYER, At::End, &stroke_in(&stroke(x), &mut buffer))
                .unwrap();
        }
        page
    };
    for (drawer, other) in [(OURS, OTHER), (OTHER, OURS)] {
        let mut merged = super::merged(&drawn_by(drawer), &drawn_by(other));
        claim(&mut merged, drawer);
        for after in merged.items(LAYER) {
            let Shown::Stroke(after) = after else {
                continue;
            };
            let mut page = merged.clone();
            let mut reader = Reader::default();
            reader.apply_all(&page.changes_since(crate::files::page::PageVersion::default()));
            let version = page.version();
            let mut buffer = Vec::new();
            page.draw(
                LAYER,
                At::After(after),
                &stroke_in(&stroke(3.0), &mut buffer),
            )
            .unwrap();
            let changes = page.changes_since(version);
            std::assert_matches!(changes, PageChanges::Delta(_));
            reader.apply_all(&changes);
            let mut fresh = Reader::default();
            fresh.apply_all(&page.changes_since(crate::files::page::PageVersion::default()));
            assert_eq!(reader, fresh);
        }
    }
}

fn typed(text: &str) -> Page {
    let mut page = Page::empty();
    claim(&mut page, OURS);
    page.create_text(crate::files::page::DeviceModel::Rm110)
        .unwrap();
    page.replace_text(0..0, text).unwrap();
    page
}

#[test]
fn erasures_that_meet_are_written_as_one_run() {
    for erasures in [
        vec![0..1, 0..1],
        vec![1..2, 0..1, 0..1],
        vec![2..3, 0..2, 0..1],
        vec![1..3, 0..2],
    ] {
        let mut page = typed("abcd");
        for range in erasures.clone() {
            page.replace_text(range, "").unwrap();
        }
        let bytes = page.to_bytes();
        let merged = crate::files::page::merge_pages(&bytes, &bytes);
        assert_eq!(
            merged.map(|page| page.to_bytes()),
            Ok(bytes.clone()),
            "{erasures:?}"
        );
        let read = Page::read(&bytes).unwrap();
        assert!(!read.is_read_only());
        assert_eq!(read.to_bytes(), bytes);
        assert_eq!(read.text_snapshot(), page.text_snapshot());
    }
}

#[test]
fn a_run_erased_on_one_copy_and_typed_onto_on_another_merges() {
    let base = typed("ab").to_bytes();
    let mut longer = Page::read(&base).unwrap();
    claim(&mut longer, OURS);
    longer.replace_text(2..2, "cd").unwrap();
    let mut erased = Page::read(&base).unwrap();
    claim(&mut erased, OTHER);
    erased.replace_text(0..2, "").unwrap();

    let first = super::merged(&longer, &erased);
    assert_eq!(first.text_snapshot().unwrap().text, "cd");
    // the copy that erased meets the merged page, as after a sync
    let second = super::merged(&erased, &first);
    assert_eq!(second.to_bytes(), first.to_bytes());
    let third = super::merged(&first, &erased);
    assert_eq!(third.to_bytes(), first.to_bytes());
}

#[test]
fn the_layer_to_draw_on_is_the_current_one_else_the_first_else_a_new_first() {
    let mut page = Page::empty();
    assert_eq!(page.drawing_layer_node().unwrap_err(), OpError::NoAuthor);
    claim(&mut page, OURS);

    let (first, made) = page.drawing_layer_node().unwrap();
    assert!(made.is_some(), "a page with no layer gets one");
    assert_eq!(FIRST_LAYER_NAME, "Layer 1");
    assert_eq!(
        registers(&page, first),
        (Some(FIRST_LAYER_NAME), Some(true))
    );
    assert_eq!(
        page.items(CrdtId::ROOT),
        [Shown::Node(page.layer_id(first))]
    );
    let made_on = page.version();
    assert_eq!(page.drawing_layer_node().unwrap(), (first, None));
    assert_eq!(page.version(), made_on, "and it is not made twice");

    let (second, _) = page.add_layer_node("above").unwrap();
    assert_eq!(page.drawing_layer_node().unwrap(), (first, None));
    page.set_current_layer(second).unwrap();
    assert_eq!(page.drawing_layer_node().unwrap(), (second, None));

    // the root is not a layer, so it is passed over
    page.set_current_layer(CrdtId::ROOT).unwrap();
    assert_eq!(page.drawing_layer_node().unwrap(), (first, None));

    let mut copy = Page::read(&page.to_bytes()).unwrap();
    assert_eq!(copy.drawing_layer_node().unwrap(), (first, None));
}

#[test]
fn installs_drawing_on_one_blank_page_apart_make_one_first_layer() {
    let drawn = |uuid: &str, x: f32| {
        let mut page = Page::empty();
        claim(&mut page, uuid);
        let (layer, made) = page.drawing_layer_node().unwrap();
        assert!(made.is_some());
        let mut buffer = Vec::new();
        page.draw(layer, At::End, &stroke_in(&stroke(x), &mut buffer))
            .unwrap();
        (page, layer)
    };
    let (ours, layer) = drawn(OURS, 1.0);
    let (theirs, other) = drawn(OTHER, 2.0);
    assert_eq!(layer, other);
    assert_eq!(layer, LAYER, "the id the tablet gives a page's first layer");

    let merged = crate::files::page::merge_pages(&ours.to_bytes(), &theirs.to_bytes()).unwrap();
    let scene = merged.resolve().unwrap();
    let labels: Vec<Option<&str>> = scene.layers().map(|layer| layer.label).collect();
    assert_eq!(labels, [Some(FIRST_LAYER_NAME)]);
    assert_eq!(scene.strokes().count(), 2);

    // and it is the layer of a page the tablet made
    let tablet = Page::blank(crate::files::page::DeviceModel::Rm02a).to_bytes();
    let joined = crate::files::page::merge_pages(&merged.to_bytes(), &tablet).unwrap();
    let scene = joined.resolve().unwrap();
    assert_eq!(scene.layers().count(), 1);
    assert_eq!(scene.strokes().count(), 2);

    // a copy applies the op that made the layer
    let mut made_on = Page::empty();
    claim(&mut made_on, OURS);
    let (_, op) = made_on.drawing_layer_node().unwrap();
    let mut copy = Page::empty();
    copy.apply(&op.unwrap()).unwrap();
    assert_eq!(
        copy.items(CrdtId::ROOT),
        [Shown::Node(copy.layer_id(LAYER))]
    );
}

#[test]
fn a_page_whose_first_layer_ids_are_taken_gets_a_layer_of_its_own() {
    let mut page = Page::empty();
    claim(&mut page, OURS);
    let (first, _) = page.drawing_layer_node().unwrap();
    page.apply(&EditOp::Erase {
        items: vec![CrdtId::new(0, 13)],
    })
    .unwrap();
    assert_eq!(page.items(CrdtId::ROOT), []);

    let (second, made) = page.drawing_layer_node().unwrap();
    assert!(made.is_some());
    assert_ne!(second, first);
    assert_eq!(
        page.items(CrdtId::ROOT),
        [Shown::Node(page.layer_id(second))]
    );
    check_live(&page);
}

/// three installs
const INSTALLS: [&str; 3] = [OURS, OTHER, "5c3d2e1f-0a9b-4c8d-9e7f-6a5b4c3d2e1f"];

/// one round on a blank page, as each install's stroke count, whether it erases one, and its merge
fn blank_round() -> impl Strategy<Value = [(u8, bool, Option<usize>); 3]> {
    let install = || (0u8..3, any::<bool>(), proptest::option::of(0usize..3));
    [install(), install(), install()]
}

proptest! {
    #![proptest_config(crate::proptest_config(64))]

    #[test]
    fn installs_drawing_on_a_blank_page_converge_on_one_layer(
        rounds in prop::collection::vec(blank_round(), 1..4),
    ) {
        let mut copies: Vec<Page> = INSTALLS.iter().map(|_| Page::empty()).collect();
        let mut x = 0.0f32;
        let (mut drawn, mut erased) = (0usize, std::collections::BTreeSet::new());
        for round in &rounds {
            for (at, (strokes, erase, _)) in round.iter().enumerate() {
                let page = &mut copies[at];
                claim(page, INSTALLS[at]);
                for _ in 0..*strokes {
                    let (layer, _) = page.drawing_layer_node().unwrap();
                    prop_assert_eq!(layer, LAYER);
                    x += 1.0;
                    let mut buffer = Vec::new();
                    page.draw(layer, At::End, &stroke_in(&stroke(x), &mut buffer))
                        .unwrap();
                    drawn += 1;
                }
                let first = page.items(LAYER).into_iter().find_map(|item| match item {
                    Shown::Stroke(slot) => Some(slot),
                    _ => None,
                });
                if let (true, Some(slot)) = (*erase, first) {
                    erased.insert(page.id_of(slot).unwrap());
                    page.erase_in(LAYER, [slot]).unwrap();
                }
            }
            for (at, (_, _, other)) in round.iter().enumerate() {
                if let Some(other) = other.filter(|other| *other != at) {
                    let merged = crate::files::page::merge_pages(
                        &copies[at].to_bytes(),
                        &copies[other].to_bytes(),
                    )
                    .unwrap();
                    copies[at] = Page::read(&merged.to_bytes()).unwrap();
                    check_live(&copies[at]);
                }
            }
        }

        let bytes: Vec<Vec<u8>> = copies.iter().map(Page::to_bytes).collect();
        let merge = |first: &[u8], second: &[u8]| {
            crate::files::page::merge_pages(first, second).unwrap().to_bytes()
        };
        let all = merge(&merge(&bytes[0], &bytes[1]), &bytes[2]);
        for [one, two, three] in [[0, 2, 1], [1, 0, 2], [1, 2, 0], [2, 0, 1], [2, 1, 0]] {
            prop_assert_eq!(&merge(&merge(&bytes[one], &bytes[two]), &bytes[three]), &all);
            prop_assert_eq!(&merge(&bytes[one], &merge(&bytes[two], &bytes[three])), &all);
        }
        let merged = read(&all);
        let scene = merged.resolve().unwrap();
        prop_assert!(scene.layers().count() <= 1);
        prop_assert_eq!(scene.strokes().count(), drawn - erased.len());
    }
}

#[test]
fn the_layer_to_draw_on_a_page_the_tablet_drew_is_the_one_it_made() {
    let mut page = Page::read(&tablet_page(1).to_bytes()).unwrap();
    assert_eq!(page.drawing_layer_node().unwrap(), (LAYER, None));
    assert_eq!(registers(&page, LAYER).0, Some(FIRST_LAYER_NAME));
}

#[test]
fn a_blank_page_with_a_layer_is_the_tablets_and_takes_a_stroke() {
    let mut page = Page::blank(crate::files::page::DeviceModel::Rm02a);
    assert!(!page.is_read_only());
    let bytes = page.to_bytes();
    assert_eq!(Page::read(&bytes).unwrap().to_bytes(), bytes);
    let read = BlocksPage::read(&bytes).unwrap();
    assert_eq!(read.resolve().unwrap().paper_size, Some((1620, 2160)));
    // the slot the uuid prefers
    claim(&mut page, "0f1e2d3c-4b5a-4968-8778-695a4b3c2d1e");
    assert_eq!(
        super::slot_held(&page, "0f1e2d3c-4b5a-4968-8778-695a4b3c2d1e"),
        Some(138)
    );
    let (layer, made) = page.drawing_layer_node().unwrap();
    assert!(made.is_none(), "the layer the page came with");
    assert_eq!(registers(&page, layer).0, Some(FIRST_LAYER_NAME));
    assert_eq!(page.items(layer), []);
    page.draw(layer, At::End, &stroke_in(&stroke(1.0), &mut Vec::new()))
        .unwrap();
    let written = BlocksPage::read(&page.to_bytes()).unwrap();
    let scene = written.resolve().unwrap();
    assert_eq!(scene.layers().count(), 1);
    assert_eq!(scene.strokes().count(), 1);
}

#[test]
fn points_give_their_positions_whatever_the_encoding() {
    use crate::files::page::blocks::FloatPoint;
    use crate::files::page::blocks::{PackedPoint, Points};
    let packed = Points::Packed(vec![PackedPoint {
        x: 1.0,
        y: 2.0,
        speed: 0,
        width: 0,
        direction: 0,
        pressure: 0,
    }]);
    let floats = Points::Float(vec![FloatPoint {
        x: 3.0,
        y: 4.0,
        speed: 0.0,
        direction: 0.0,
        width: 0.0,
        pressure: 0.0,
    }]);
    assert_eq!(packed.xy().collect::<Vec<_>>(), [(1.0, 2.0)]);
    assert_eq!(floats.xy().collect::<Vec<_>>(), [(3.0, 4.0)]);
    assert_eq!(
        (packed.xy().len(), floats.xy().next_back()),
        (1, Some((3.0, 4.0)))
    );
}

#[test]
fn a_live_page_and_its_blocks_show_the_same_and_convert_both_ways() {
    let mut live = Page::blank(crate::files::page::DeviceModel::Rm02a);
    claim(&mut live, OURS);
    let layer = live.drawing_layer_node().unwrap().0;
    live.draw(layer, At::End, &stroke_in(&stroke(1.0), &mut Vec::new()))
        .unwrap();

    let blocks = live.to_blocks();
    assert_eq!(blocks.to_bytes(), live.to_bytes());
    let scene = blocks.resolve().unwrap();
    assert_eq!(scene.layers().count(), 1);
    assert_eq!(scene.strokes().count(), 1);

    let again = Page::try_from(&blocks).unwrap();
    assert_eq!(again.to_bytes(), live.to_bytes());
    assert_eq!(again.items(layer).len(), 1);

    let mut broken = blocks;
    broken.header[0] = b'x';
    assert!(matches!(
        Page::try_from(&broken),
        Err(crate::files::page::ReadError::NotRm { .. })
    ));
}

#[test]
fn text_typed_a_character_at_a_time_is_kept_in_few_pieces() {
    let mut page = Page::empty();
    claim(&mut page, OURS);
    page.create_text(crate::files::page::DeviceModel::Rm110)
        .unwrap();
    let typed = 1_000;
    for at in 0..typed {
        page.replace_text(at..at, "a").unwrap();
    }
    let pieces = |page: &Page| {
        let text = page.model().unwrap().text.as_ref().unwrap();
        text.order.pieces().count()
    };
    let most = usize::try_from(crate::files::page::model::order::MAX_PIECE).unwrap();
    assert_eq!(pieces(&page), typed.div_ceil(most));
    page.replace_text(0..1, "").unwrap();
    assert_eq!(pieces(&page), typed.div_ceil(most) + 1);
    assert_eq!(page.text_snapshot().unwrap().text, "a".repeat(typed - 1));
    check_live(&page);
}
