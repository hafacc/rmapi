//! several installs editing one page over rounds of syncs

use super::live_edit::{Pick, check_live};
use crate::crdt::preferred_slot;
use crate::entities::InstallId;
use crate::files::page::blocks::BlockBody;
use crate::files::page::blocks::BlocksPage;
use crate::files::page::blocks::CrdtId;
use crate::files::page::{
    At, Color, DeviceModel, EditOp, EncodedStroke, Page, Pen, PointBytes, Shown, merge_pages,
};
use proptest::prelude::*;
use std::collections::{BTreeMap, BTreeSet};

/// four installs, the first of which makes the page
const AUTHORS: [&str; 4] = [
    "1a2b3c4d-5e6f-4a7b-8c9d-0e1f2a3b4c5d",
    "5c3d2e1f-0a9b-4c8d-9e7f-6a5b4c3d2e1f",
    "9f0e2c1a-5b3d-4e6f-8a7b-0c1d2e3f4a5b",
    "c0ffee00-1234-4abc-8def-0123456789ab",
];

/// one edit, with targets chosen from what the copy holds
#[derive(Debug, Clone)]
enum Edit {
    Start,
    End,
    After(Pick),
    Erase(Pick),
    Type {
        at: Pick,
        removed: usize,
        text: &'static str,
    },
    Format(Pick),
}

fn pick() -> impl Strategy<Value = Pick> {
    any::<usize>().prop_map(Pick)
}

fn edits() -> impl Strategy<Value = Vec<Edit>> {
    prop::collection::vec(
        prop_oneof![
            1 => Just(Edit::Start),
            1 => Just(Edit::End),
            4 => pick().prop_map(Edit::After),
            1 => pick().prop_map(Edit::Erase),
            6 => (pick(), 0..4usize, prop::sample::select(vec!["", "x", "yz", "\n", "😀", "abc"]))
                .prop_map(|(at, removed, text)| Edit::Type { at, removed, text }),
            1 => pick().prop_map(Edit::Format),
        ],
        0..6,
    )
}

/// rounds of edits, one list for each of `replicas` installs
fn rounds(replicas: usize) -> impl Strategy<Value = Vec<Vec<Vec<Edit>>>> {
    prop::collection::vec(prop::collection::vec(edits(), replicas), 2..5)
}

fn open(bytes: &[u8], author: &str) -> Page {
    let mut page = Page::read(bytes).unwrap();
    assert!(!page.is_read_only());
    page.edit_as(InstallId::parse(author).unwrap()).unwrap();
    page
}

/// the UTF-16 offsets a character starts at, and the end
fn boundaries(text: &str) -> Vec<usize> {
    let mut out = vec![0];
    for character in text.chars() {
        out.push(out.last().unwrap() + character.len_utf16());
    }
    out
}

fn stroke(page: &mut Page, layer: CrdtId, at: At) -> CrdtId {
    stroke_op(page, layer, at).0
}

fn stroke_op(page: &mut Page, layer: CrdtId, at: At) -> (CrdtId, EditOp) {
    let points = [0u8; 14];
    page.keep_ops();
    let slot = page
        .draw(
            layer,
            at,
            &EncodedStroke {
                pen: Pen::Fineliner2,
                color: Color::Black,
                color_rgba: None,
                thickness_scale: 2.0,
                starting_length: 0.0,
                points: PointBytes::packed(&points).unwrap(),
            },
        )
        .unwrap();
    let op = page.take_ops().last().unwrap();
    (page.id_of(slot).unwrap(), op)
}

/// make an edit, returning its op
fn apply(page: &mut Page, layer: CrdtId, edit: &Edit) -> Option<EditOp> {
    let sequence = page.sequence(layer);
    match edit {
        Edit::Start => {
            let (made, op) = stroke_op(page, layer, At::Start);
            if let Some(first) = sequence.first() {
                let now = page.sequence(layer);
                let at = |id| now.iter().position(|found| *found == id).unwrap();
                assert!(at(made) < at(*first), "not before what was first");
            }
            Some(op)
        }
        Edit::End => Some(stroke_op(page, layer, At::End).1),
        Edit::After(pick) if !sequence.is_empty() => {
            let left = sequence[pick.index(sequence.len())];
            let slot = page.slot_of(left).unwrap();
            let (made, op) = stroke_op(page, layer, At::After(slot));
            let now = page.sequence(layer);
            let at = |id| now.iter().position(|found| *found == id).unwrap();
            assert!(at(made) > at(left), "not after the item it was put after");
            Some(op)
        }
        Edit::Erase(pick) => {
            let shown: Vec<_> = page
                .items(layer)
                .into_iter()
                .filter_map(|item| match item {
                    Shown::Stroke(slot) => Some(slot),
                    _ => None,
                })
                .collect();
            (!shown.is_empty()).then(|| {
                page.erase_in(layer, [shown[pick.index(shown.len())]])
                    .unwrap()
            })
        }
        Edit::Type { at, removed, text } => {
            let bounds = boundaries(&page.text_snapshot().unwrap().text);
            let from = at.index(bounds.len());
            let to = (from + removed).min(bounds.len() - 1);
            Some(page.replace_text(bounds[from]..bounds[to], text).unwrap())
        }
        Edit::Format(at) => {
            let bounds = boundaries(&page.text_snapshot().unwrap().text);
            Some(
                page.insert_format(bounds[at.index(bounds.len())], 1)
                    .unwrap(),
            )
        }
        Edit::After(_) => None,
    }
}

fn merge(first: &[u8], second: &[u8]) -> Vec<u8> {
    merge_pages(first, second)
        .unwrap_or_else(|error| panic!("refused: {error}"))
        .to_bytes()
}

/// merge the copies in every order, checking each resolves to the same page
fn settle(copies: &[Page]) -> Vec<u8> {
    let bytes: Vec<Vec<u8>> = copies.iter().map(Page::to_bytes).collect();
    let mut merged: BTreeSet<Vec<u8>> = BTreeSet::new();
    for first in 0..bytes.len() {
        for second in 0..bytes.len() {
            if first == second {
                continue;
            }
            let rest: Vec<usize> = (0..bytes.len())
                .filter(|index| *index != first && *index != second)
                .collect();
            let mut left = merge(&bytes[first], &bytes[second]);
            for index in &rest {
                left = merge(&left, &bytes[*index]);
            }
            let mut right = bytes[second].clone();
            for index in &rest {
                right = merge(&right, &bytes[*index]);
            }
            merged.insert(left);
            merged.insert(merge(&bytes[first], &right));
        }
    }
    assert_eq!(merged.len(), 1, "the order of merging shows");
    let all = merged.into_iter().next().unwrap();
    BlocksPage::read(&all)
        .unwrap()
        .resolve()
        .unwrap_or_else(|error| panic!("merged, but {error}"));
    for side in &bytes {
        assert!(merge(&all, side) == all, "a copy changes the merge of all");
    }
    let mut live = copies[0].clone();
    for other in &copies[1..] {
        live.merge(other)
            .unwrap_or_else(|error| panic!("the live merge refused: {error}"));
    }
    assert!(live.to_bytes() == all, "the live merge wrote otherwise");
    check_live(&live);
    all
}

/// a page with a layer and typed text, made by the first install
fn base() -> (Vec<u8>, CrdtId) {
    let mut page = Page::empty();
    page.edit_as(InstallId::parse(AUTHORS[0]).unwrap()).unwrap();
    let (layer, _) = page.add_layer_node("Layer 1").unwrap();
    page.create_text(DeviceModel::Rm110).unwrap();
    page.replace_text(0..0, "hello").unwrap();
    (page.to_bytes(), layer)
}

fn session(authors: &[&str], rounds: &[Vec<Vec<Edit>>]) {
    let (mut account, layer) = base();
    for round in rounds {
        let mut copies: Vec<Page> = authors
            .iter()
            .map(|author| open(&account, author))
            .collect();
        let mut ops: Vec<Vec<EditOp>> = Vec::new();
        for (copy, edits) in copies.iter_mut().zip(round) {
            ops.push(
                edits
                    .iter()
                    .filter_map(|edit| apply(copy, layer, edit))
                    .collect(),
            );
            check_live(copy);
        }
        account = settle(&copies);
        // each copy takes the next one's edits as ops
        for (index, copy) in copies.iter().enumerate() {
            let next = (index + 1) % copies.len();
            let mut taken = copy.clone();
            for op in &ops[next] {
                taken
                    .apply(op)
                    .unwrap_or_else(|error| panic!("an op of another copy: {error}"));
            }
            check_live(&taken);
            let merged = super::merged(copy, &copies[next]);
            assert_eq!(taken.text_snapshot(), merged.text_snapshot());
            assert_eq!(taken.sequence(layer), merged.sequence(layer));
        }
    }
}

proptest! {
    #![proptest_config(crate::proptest_config(256))]

    #[test]
    fn three_installs_always_merge_to_one_page(rounds in rounds(3)) {
        session(&AUTHORS[..3], &rounds);
    }
}

proptest! {
    #![proptest_config(crate::proptest_config(64))]

    #[test]
    fn four_installs_always_merge_to_one_page(rounds in rounds(4)) {
        session(&AUTHORS, &rounds);
    }
}

/// the first id and neighbors of every run of typed text
fn runs(page: &Page) -> BTreeMap<CrdtId, (CrdtId, CrdtId)> {
    BlocksPage::read(&page.to_bytes())
        .unwrap()
        .blocks
        .iter()
        .filter_map(|block| match &block.body {
            BlockBody::RootText(text) => Some(&text.items),
            _ => None,
        })
        .flatten()
        .map(|item| (item.item_id, (item.left_id, item.right_id)))
        .collect()
}

/// the neighbors of the run `page` holds and `before` does not
fn added(page: &Page, before: &Page) -> (CrdtId, CrdtId, CrdtId) {
    let old = runs(before);
    let new: Vec<_> = runs(page)
        .into_iter()
        .filter(|(id, _)| !old.contains_key(id))
        .collect();
    assert_eq!(new.len(), 1, "{new:?}");
    let (id, (left, right)) = new[0];
    (id, left, right)
}

#[test]
fn typing_between_runs_only_the_tiebreak_orders_merges() {
    let [high, low, third] = [AUTHORS[0], AUTHORS[1], AUTHORS[2]];
    assert!(preferred_slot(high) > preferred_slot(low));
    let mut page = Page::empty();
    page.edit_as(InstallId::parse(high).unwrap()).unwrap();
    page.create_text(DeviceModel::Rm110).unwrap();
    page.replace_text(0..0, "P").unwrap();
    let start = page.to_bytes();

    let mut first = open(&start, high);
    first.replace_text(1..1, "abc").unwrap();
    let mut second = open(&start, low);
    second.replace_text(1..1, "n").unwrap();
    let account = settle(&[first, second]);
    assert_eq!(open(&account, high).text_snapshot().unwrap().text, "Pabcn");

    let synced = open(&account, third);
    let mut between = synced.clone();
    between.replace_text(4..4, "x").unwrap();
    assert_eq!(between.text_snapshot().unwrap().text, "Pabcxn");
    let (_, left, right) = added(&between, &synced);
    assert_eq!(
        (left.author, right),
        (first_slot(high), CrdtId::END),
        "states the run it follows, and no right neighbor that run does not have"
    );

    let mut inside = open(&account, low);
    inside.replace_text(3..3, "e").unwrap();
    assert_eq!(inside.text_snapshot().unwrap().text, "Pabnec");
    let held = inside.clone();
    inside.replace_text(4..4, "y").unwrap();
    assert_eq!(inside.text_snapshot().unwrap().text, "Pabnecy");
    let (_, _, right) = added(&inside, &held);
    assert_eq!(right, CrdtId::END);

    let all = settle(&[between, inside]);
    assert_eq!(open(&all, high).text_snapshot().unwrap().text, "Pabnecxy");
}

fn first_slot(uuid: &str) -> u8 {
    u8::try_from(preferred_slot(uuid)).unwrap()
}

#[test]
fn a_stroke_states_only_a_right_neighbor_its_left_already_precedes() {
    let (start, layer) = base();
    let mut first = open(&start, AUTHORS[0]);
    let one = stroke(&mut first, layer, At::End);
    let two = stroke(&mut first, layer, At::End);
    let mut second = open(&start, AUTHORS[1]);
    let apart = stroke(&mut second, layer, At::End);
    let account = settle(&[first, second]);

    let mut page = open(&account, AUTHORS[2]);
    assert_eq!(page.sequence(layer), [one, two, apart]);
    let neighbors = |page: &Page, id: CrdtId| {
        let scene = BlocksPage::read(&page.to_bytes()).unwrap();
        scene
            .blocks
            .iter()
            .find_map(|block| match &block.body {
                BlockBody::Stroke(item) if item.item.item_id == id => {
                    Some((item.item.left_id, item.item.right_id))
                }
                _ => None,
            })
            .unwrap()
    };
    let slot = page.slot_of(one).unwrap();
    let chained = stroke(&mut page, layer, At::After(slot));
    assert_eq!(neighbors(&page, chained), (one, two));
    let slot = page.slot_of(two).unwrap();
    let loose = stroke(&mut page, layer, At::After(slot));
    assert_eq!(neighbors(&page, loose), (two, CrdtId::END));
    let before = stroke(&mut page, layer, At::Start);
    assert_eq!(neighbors(&page, before), (CrdtId::END, one));
}

#[test]
fn an_erase_from_a_copy_that_split_the_run_otherwise_applies() {
    let mut page = Page::empty();
    page.edit_as(InstallId::parse(AUTHORS[0]).unwrap()).unwrap();
    page.create_text(DeviceModel::Rm110).unwrap();
    page.replace_text(0..0, "abcdef").unwrap();
    let start = page.to_bytes();

    let mut first = open(&start, AUTHORS[0]);
    let wide = first.replace_text(1..4, "").unwrap();
    let mut second = open(&start, AUTHORS[1]);
    let narrow = second.replace_text(2..3, "").unwrap();

    let merged = super::merged(&first, &second);
    second.apply(&wide).unwrap();
    assert_eq!(second.text_snapshot().unwrap().text, "aef");
    first.apply(&narrow).unwrap();
    assert_eq!(first.text_snapshot().unwrap().text, "aef");
    for copy in [&first, &second] {
        check_live(copy);
        assert_eq!(copy.text_snapshot(), merged.text_snapshot());
    }
    // an id no run holds is refused
    let before = second.to_bytes();
    let EditOp::Text { erased, .. } = &wide else {
        panic!("{wide:?}");
    };
    let (id, _) = erased[0];
    let past = EditOp::Text {
        erased: vec![(id, 40)],
        inserted: None,
    };
    std::assert_matches!(
        second.apply(&past),
        Err(crate::files::page::OpError::ItemNotFound(_))
    );
    assert_eq!(second.to_bytes(), before);
}

#[test]
fn a_text_edit_whose_insert_is_refused_erases_nothing() {
    let mut page = Page::empty();
    page.edit_as(InstallId::parse(AUTHORS[0]).unwrap()).unwrap();
    page.create_text(DeviceModel::Rm110).unwrap();
    page.replace_text(0..0, "abcdef").unwrap();
    let EditOp::Text { erased, .. } = page.clone().replace_text(1..4, "").unwrap() else {
        panic!("not a text edit");
    };
    let (first, _) = erased[0];
    let before = page.to_bytes();
    // an insert between an element and itself contradicts itself
    for between in [first, CrdtId::new(first.author, first.counter + 4)] {
        let op = EditOp::Text {
            erased: erased.clone(),
            inserted: Some(crate::files::page::TextInsert {
                id: CrdtId::new(first.author, first.counter + 100),
                left: between,
                right: between,
                text: "\n".to_owned(),
            }),
        };
        assert!(page.apply(&op).is_err());
        assert_eq!(page.text_snapshot().unwrap().text, "abcdef");
        assert_eq!(page.to_bytes(), before);
    }
}

#[test]
fn text_past_the_longest_run_a_merge_takes_still_merges() {
    let limit = usize::try_from(crate::files::page::merge::MAX_RUN).unwrap();
    let lengths = |page: &Page| -> Vec<usize> {
        BlocksPage::read(&page.to_bytes())
            .unwrap()
            .blocks
            .iter()
            .filter_map(|block| match &block.body {
                BlockBody::RootText(text) => Some(&text.items),
                _ => None,
            })
            .flatten()
            .map(|item| item.value.as_ref().unwrap().text.text.len())
            .collect()
    };
    let mut pasted = Page::empty();
    pasted
        .edit_as(InstallId::parse(AUTHORS[0]).unwrap())
        .unwrap();
    pasted.create_text(DeviceModel::Rm110).unwrap();
    let paste = pasted.replace_text(0..0, &"a".repeat(limit + 7)).unwrap();
    assert_eq!(lengths(&pasted), [limit, 7]);

    let mut typed = Page::empty();
    typed
        .edit_as(InstallId::parse(AUTHORS[0]).unwrap())
        .unwrap();
    typed.create_text(DeviceModel::Rm110).unwrap();
    typed.replace_text(0..0, &"a".repeat(limit - 1)).unwrap();
    typed.replace_text(limit - 1..limit - 1, "b").unwrap();
    typed.replace_text(limit..limit, "c").unwrap();
    assert_eq!(lengths(&typed), [limit, 1]);

    for (page, length) in [(&pasted, limit + 7), (&typed, limit + 1)] {
        let bytes = page.to_bytes();
        assert_eq!(merge(&bytes, &bytes), bytes);
        assert_eq!(super::merged(page, page).to_bytes(), bytes);
        assert_eq!(page.text().unwrap().end().units(), length);
    }
    let mut replayed = Page::empty();
    replayed
        .edit_as(InstallId::parse(AUTHORS[0]).unwrap())
        .unwrap();
    replayed.create_text(DeviceModel::Rm110).unwrap();
    replayed.apply(&paste).unwrap();
    assert_eq!(replayed.to_bytes(), pasted.to_bytes());
}
