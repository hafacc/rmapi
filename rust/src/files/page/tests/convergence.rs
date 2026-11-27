//! property tests that merging pages converges

use super::edit::{CLASHING, highlight, stroke, tablet_page};
use super::{TABLET, after, claim, install, live, read, yield_authors};
use crate::files::page::blocks::BlockBody;
use crate::files::page::blocks::BlocksPage;
use crate::files::page::blocks::{CrdtId, NodeItem};
use crate::files::page::{At, Page, merge_pages};
use proptest::prelude::*;
use proptest::sample::Index;
use std::collections::BTreeMap;

/// three installs, with uuids in ascending order
const AUTHORS: [&str; 3] = [
    "1a2b3c4d-5e6f-4a7b-8c9d-0e1f2a3b4c5d",
    "5c3d2e1f-0a9b-4c8d-9e7f-6a5b4c3d2e1f",
    "9f0e2c1a-5b3d-4e6f-8a7b-0c1d2e3f4a5b",
];

/// one edit, with targets chosen from what the copy holds
#[derive(Debug, Clone)]
enum Op {
    Stroke { layer: Index, at: Index },
    Highlight { layer: Index, at: Index },
    Erase(Index),
    AddLayer,
    Rename { layer: Index, name: u8 },
    Hide { layer: Index, visible: bool },
}

fn ops() -> impl Strategy<Value = Vec<Op>> {
    prop::collection::vec(
        prop_oneof![
            4 => (any::<Index>(), any::<Index>()).prop_map(|(layer, at)| Op::Stroke { layer, at }),
            1 => (any::<Index>(), any::<Index>()).prop_map(|(layer, at)| Op::Highlight { layer, at }),
            2 => any::<Index>().prop_map(Op::Erase),
            1 => Just(Op::AddLayer),
            1 => (any::<Index>(), any::<u8>()).prop_map(|(layer, name)| Op::Rename { layer, name }),
            1 => (any::<Index>(), any::<bool>()).prop_map(|(layer, visible)| Op::Hide { layer, visible }),
        ],
        0..8,
    )
}

/// the place an item goes in the layer's sequence
fn placement(page: &Page, layer: CrdtId, at: Index) -> At {
    let sequence = page.sequence(layer);
    match at.index(sequence.len() + 2) {
        0 => At::Start,
        position if position > sequence.len() => At::End,
        position => after(page, sequence[position - 1]),
    }
}

fn apply(blocks: &mut BlocksPage, author: &str, ops: &[Op]) {
    let mut page = live(blocks);
    for (number, op) in ops.iter().enumerate() {
        let scene = page.to_blocks();
        let scene = scene.resolve().unwrap();
        let layers: Vec<CrdtId> = scene.layers().map(|layer| layer.id).collect();
        let live: Vec<(CrdtId, CrdtId)> = scene
            .layers()
            .flat_map(|layer| {
                layer.items.iter().filter_map(|item| match item {
                    NodeItem::Stroke { id, .. } | NodeItem::Highlight { id, .. } => {
                        Some((layer.id, *id))
                    }
                    _ => None,
                })
            })
            .collect();
        let pick = |index: &Index| layers[index.index(layers.len())];
        let at = match op {
            Op::Stroke { layer, at } | Op::Highlight { layer, at } => {
                Some(placement(&page, pick(layer), *at))
            }
            _ => None,
        };
        let erased = match op {
            Op::Erase(index) if !live.is_empty() => {
                let (layer, item) = live[index.index(live.len())];
                Some((layer, page.slot_of(item).unwrap()))
            }
            _ => None,
        };
        let mut edit = page.edit_as(install(author)).unwrap();
        match (op, at) {
            (Op::Stroke { layer, .. }, Some(at)) => {
                let offset = f32::from(u16::try_from(number).unwrap_or(0));
                edit.layer_at(pick(layer))
                    .unwrap()
                    .add_stroke_from(at, &stroke(offset))
                    .unwrap();
            }
            (Op::Highlight { layer, .. }, Some(at)) => {
                edit.layer_at(pick(layer))
                    .unwrap()
                    .add_highlight(at, highlight("word"))
                    .unwrap();
            }
            (Op::Erase(_), _) => {
                if let Some((layer, slot)) = erased {
                    edit.layer_at(layer).unwrap().erase([slot]).unwrap();
                }
            }
            (Op::AddLayer, _) => {
                edit.add_layer("added").unwrap();
            }
            (Op::Rename { layer, name }, _) => {
                edit.layer_at(pick(layer))
                    .unwrap()
                    .rename(&format!("layer {name}"))
                    .unwrap();
            }
            (Op::Hide { layer, visible }, _) => {
                edit.layer_at(pick(layer))
                    .unwrap()
                    .set_visible(*visible)
                    .unwrap();
            }
            _ => {}
        }
    }
    *blocks = page.to_blocks();
}

fn merge(first: &[u8], second: &[u8]) -> Vec<u8> {
    merge_pages(first, second).unwrap().to_bytes()
}

/// three copies of one page, of which the second merges the first part way through
fn replicas(histories: &[Vec<Op>; 5]) -> [Vec<u8>; 3] {
    let mut base = tablet_page(2);
    for author in AUTHORS {
        claim(&mut base, author);
    }
    let [
        first_early,
        second_early,
        first_late,
        second_late,
        third_ops,
    ] = histories;
    let mut first = base.clone();
    apply(&mut first, AUTHORS[0], first_early);
    let mut second = base.clone();
    apply(&mut second, AUTHORS[1], second_early);
    let mut second = merge_pages(&second.to_bytes(), &first.to_bytes()).unwrap();
    apply(&mut first, AUTHORS[0], first_late);
    apply(&mut second, AUTHORS[1], second_late);
    let mut third = base;
    apply(&mut third, AUTHORS[2], third_ops);
    [first.to_bytes(), second.to_bytes(), third.to_bytes()]
}

/// the ids of a page's nodes and their sequences, erased items included
fn sequences(page: &BlocksPage) -> Vec<(CrdtId, Vec<CrdtId>)> {
    let mut nodes = vec![CrdtId::ROOT];
    nodes.extend(page.resolve().unwrap().layers().map(|layer| layer.id));
    nodes
        .into_iter()
        .map(|node| (node, page.sequence(node).unwrap()))
        .collect()
}

proptest! {
    #![proptest_config(crate::proptest_config(96))]

    #[test]
    fn page_merges_converge(histories in [ops(), ops(), ops(), ops(), ops()]) {
        let [one, two, three] = replicas(&histories);
        for page in [&one, &two, &three] {
            prop_assert_eq!(&merge(page, page), page);
        }
        for (first, second) in [(&one, &two), (&one, &three), (&two, &three)] {
            prop_assert_eq!(merge(first, second), merge(second, first));
        }
        let all = merge(&merge(&one, &two), &three);
        prop_assert_eq!(&merge(&one, &merge(&two, &three)), &all);
        prop_assert_eq!(&merge(&merge(&one, &three), &two), &all);
        for page in [&one, &two, &three] {
            prop_assert_eq!(&merge(&all, page), &all);
        }

        let merged = read(&all);
        super::scene::assert_ordered_as_the_oracle(&merged);
        for page in [&one, &two, &three] {
            for (node, order) in sequences(&read(page)) {
                let kept: Vec<CrdtId> = merged
                    .sequence(node)
                    .unwrap()
                    .into_iter()
                    .filter(|id| order.contains(id))
                    .collect();
                prop_assert_eq!(kept, order);
            }
        }
    }

    #[test]
    fn a_slot_both_took_merges(ours_ops in ops(), theirs_ops in ops()) {
        let base = tablet_page(2);
        let mut ours = base.clone();
        apply(&mut ours, AUTHORS[2], &ours_ops);
        claim(&mut ours, AUTHORS[2]);
        let mut theirs = base.clone();
        apply(&mut theirs, CLASHING, &theirs_ops);
        claim(&mut theirs, CLASHING);
        let (ours, theirs) = (ours.to_bytes(), theirs.to_bytes());
        let merged = merge(&ours, &theirs);
        prop_assert_eq!(&merge(&theirs, &ours), &merged);
        prop_assert_eq!(&merge(&merged, &merged), &merged);
        prop_assert_eq!(&merge(&merged, &theirs), &merged);
        prop_assert_eq!(&merge(&merged, &base.to_bytes()), &merged);
        let strokes = |bytes: &[u8]| read(bytes).resolve().unwrap().strokes().count();
        prop_assert!(strokes(&merged) <= strokes(&ours) + strokes(&theirs));
    }

    #[test]
    fn installs_sync_without_a_kept_copy(
        (first_uuid, second_uuid) in prop_oneof![
            3 => (any::<u128>().prop_map(uuid_text), any::<u128>().prop_map(uuid_text)),
            1 => Just((AUTHORS[2].to_owned(), CLASHING.to_owned())),
            1 => Just((CLASHING.to_owned(), AUTHORS[2].to_owned())),
        ],
        histories in [ops(), ops(), ops(), ops(), ops()],
    ) {
        prop_assume!(first_uuid != second_uuid);
        let [first_early, second_early, tablet_ops, first_late, second_late] = &histories;
        let base = tablet_page(2);
        let mut tablet = base.clone();
        apply(&mut tablet, TABLET, tablet_ops);
        let mut first = base.clone();
        apply(&mut first, &first_uuid, first_early);
        let mut second = base;
        apply(&mut second, &second_uuid, second_early);

        let mut account = tablet;
        for (copy, uuid, later) in [
            (&mut first, &first_uuid, first_late),
            (&mut second, &second_uuid, second_late),
        ] {
            account = sync(copy, &account);
            *copy = account.clone();
            apply(copy, uuid, later);
        }
        for copy in [&first, &second] {
            account = sync(copy, &account);
        }
        for copy in [&first, &second] {
            let bytes = account.to_bytes();
            let mut copy = copy.clone();
            yield_authors(&mut copy, &account).unwrap();
            prop_assert_eq!(merge(&bytes, &copy.to_bytes()), bytes);
        }
    }
}

/// an install that prefers the slot of [`CLASHING`] and `AUTHORS[2]`, and sorts between them
fn third_clashing() -> String {
    let slot = crate::crdt::preferred_slot(CLASHING);
    (0u128..100_000)
        .map(|number| uuid_text((0x5555u128 << 112) | number))
        .find(|uuid| crate::crdt::preferred_slot(uuid) == slot)
        .expect("one uuid in 254 prefers the slot")
}

/// three or four installs, some of which prefer one slot, in any order
fn installs() -> impl Strategy<Value = Vec<String>> {
    let pool = vec![
        AUTHORS[2].to_owned(),
        CLASHING.to_owned(),
        third_clashing(),
        AUTHORS[0].to_owned(),
        AUTHORS[1].to_owned(),
    ];
    proptest::sample::subsequence(pool, 3..=4).prop_shuffle()
}

/// one round of a session, as each install's edits and the installs that then sync, in order
fn round() -> impl Strategy<Value = (Vec<Vec<Op>>, Vec<usize>)> {
    (
        prop::collection::vec(ops(), 4),
        proptest::sample::subsequence(vec![0usize, 1, 2, 3], 0..=4).prop_shuffle(),
    )
}

/// the install that wrote each item of a page and the item's value, if it is not erased
fn identities(page: &BlocksPage) -> BTreeMap<(CrdtId, CrdtId), (Option<String>, Option<String>)> {
    let authors: BTreeMap<u16, String> = page
        .blocks
        .iter()
        .filter_map(|block| match &block.body {
            BlockBody::AuthorIds(rows) => Some(rows),
            _ => None,
        })
        .flatten()
        .map(|row| (row.author, row.install().to_string()))
        .collect();
    let scene = page.resolve().unwrap();
    let live: BTreeMap<(CrdtId, CrdtId), String> = scene
        .layers()
        .flat_map(|layer| {
            layer.items.iter().filter_map(move |item| match item {
                NodeItem::Stroke { id, .. } | NodeItem::Highlight { id, .. } => {
                    Some(((layer.id, *id), format!("{item:?}")))
                }
                _ => None,
            })
        })
        .collect();
    sequences(page)
        .into_iter()
        .flat_map(|(node, order)| order.into_iter().map(move |id| (node, id)))
        .map(|key| {
            let (_, id) = key;
            let author = authors.get(&u16::from(id.author)).cloned();
            (key, (author, live.get(&key).cloned()))
        })
        .collect()
}

/// every permutation of `0..count`
fn orders(count: usize) -> Vec<Vec<usize>> {
    if count == 0 {
        vec![Vec::new()]
    } else {
        orders(count - 1)
            .into_iter()
            .flat_map(|order| {
                (0..count).map(move |at| {
                    let mut longer = order.clone();
                    longer.insert(at, count - 1);
                    longer
                })
            })
            .collect()
    }
}

proptest! {
    #![proptest_config(crate::proptest_config(48))]

    #[test]
    fn installs_that_took_one_slot_sync_in_any_order(
        uuids in installs(),
        tablet_ops in ops(),
        rounds in prop::collection::vec(round(), 1..4),
    ) {
        let base = tablet_page(2);
        let mut account = base.clone();
        apply(&mut account, TABLET, &tablet_ops);
        let mut copies: Vec<BlocksPage> = uuids.iter().map(|_| base.clone()).collect();
        let mut sent = identities(&account);
        for (edits, syncing) in &rounds {
            for ((copy, uuid), ops) in copies.iter_mut().zip(&uuids).zip(edits) {
                apply(copy, uuid, ops);
            }
            for at in syncing.iter().filter(|at| **at < uuids.len()) {
                account = sync(&copies[*at], &account);
                copies[*at] = account.clone();
                // an item the account held is the same install's, with the same value
                let now = identities(&account);
                for (key, (author, value)) in &sent {
                    let (author_now, value_now) = now.get(key).expect("an item stays");
                    prop_assert_eq!(author_now, author, "{:?}", key);
                    prop_assert!(value_now.is_none() || value_now == value, "{:?}", key);
                }
                sent = now;
            }
        }

        let mut ends: BTreeMap<Vec<u8>, Vec<u8>> = BTreeMap::new();
        for order in orders(uuids.len()) {
            let mut account = account.clone();
            let mut copies = copies.clone();
            for at in &order {
                account = sync(&copies[*at], &account);
                copies[*at] = account.clone();
            }
            let settled = account.to_bytes();
            for copy in &copies {
                prop_assert_eq!(sync(copy, &account).to_bytes(), settled.clone());
            }
            let now = identities(&account);
            for (key, (author, value)) in &sent {
                let (author_now, value_now) = now.get(key).expect("an item stays");
                prop_assert_eq!(author_now, author, "{:?}", key);
                prop_assert!(value_now.is_none() || value_now == value, "{:?}", key);
            }
            // the orders that give each install the same slot end with the same bytes
            let table = account
                .blocks
                .iter()
                .find(|block| matches!(block.body, BlockBody::AuthorIds(_)))
                .map_or_default(|block| format!("{:?}", block.body).into_bytes());
            let known = ends.entry(table).or_insert_with(|| settled.clone());
            prop_assert_eq!(&*known, &settled);
        }
    }
}

/// a uuid in its usual text form
fn uuid_text(bits: u128) -> String {
    uuid::Uuid::from_u128(bits).to_string()
}

/// sync an install's copy with the account's, its authors yielding to the account's first
fn sync(copy: &BlocksPage, account: &BlocksPage) -> BlocksPage {
    let mut ours = copy.clone();
    yield_authors(&mut ours, account).unwrap();
    let merged = merge_pages(&ours.to_bytes(), &account.to_bytes()).unwrap();
    merged.resolve().unwrap();
    merged
}
