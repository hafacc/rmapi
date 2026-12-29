//! resolving pages built from arbitrary item blocks, with ids drawn from a few authors and
//! counters so neighbors often name each other, and hostile erased lengths and counters
//! near the top of the range: no panic, bounded time, and the same answer whatever order
//! the blocks are in

#![no_main]

use arbitrary::Arbitrary;
use libfuzzer_sys::fuzz_target;
use rmapi::files::page::blocks::CrdtId;
use rmapi::files::page::blocks::{
    Block, BlockBody, RootText, SceneItem, SceneTree, SequenceItem, TextRun, UnparsedItem,
    WireString,
};
use rmapi::files::page::blocks::{BlocksPage, Stroke};
use rmapi::files::page::blocks::{PackedPoint, Points};
use rmapi::files::page::{Color, Pen};
// linked for the clock and randomness it gives rmapi
use rmapi_fuzz as _;

#[derive(Debug, Arbitrary)]
struct Id(u8, u8);

impl Id {
    fn crdt(&self) -> CrdtId {
        let counter = match self.1 % 20 {
            17 => u64::MAX - 1,
            18 => u64::MAX,
            19 => u64::from(u32::MAX),
            small => u64::from(small),
        };
        CrdtId::new(self.0 % 3, counter)
    }
}

#[derive(Debug, Arbitrary)]
struct Envelope {
    parent: Id,
    item: Id,
    left: Id,
    right: Id,
    deleted: u32,
}

impl Envelope {
    fn deleted_length(&self) -> u32 {
        match self.deleted % 8 {
            0..=3 => 0,
            4 => 1,
            5 => 3,
            6 => u32::MAX,
            _ => self.deleted,
        }
    }

    fn scene_item<V>(&self, value: Option<V>) -> SceneItem<V> {
        SceneItem {
            parent_id: self.parent.crdt(),
            item: self.sequence_item(value),
        }
    }

    fn sequence_item<V>(&self, value: Option<V>) -> SequenceItem<V> {
        SequenceItem {
            item_id: self.item.crdt(),
            left_id: self.left.crdt(),
            right_id: self.right.crdt(),
            deleted_length: self.deleted_length(),
            value,
        }
    }
}

#[derive(Debug, Arbitrary)]
enum Spec {
    Stroke(Envelope, bool),
    Group(Envelope, Id, bool),
    Tombstone(Envelope),
    Tree {
        tree: Id,
        node: Id,
        parent: Id,
    },
    Text {
        block: Id,
        runs: Vec<(Envelope, String, bool, Option<u8>)>,
    },
}

fn stroke() -> Stroke {
    let mut stroke = Stroke::new(
        Pen::from_code(17),
        Color::from_code(0),
        Points::Packed(vec![PackedPoint {
            x: 1.0,
            y: 1.0,
            speed: 40,
            width: 16,
            direction: 128,
            pressure: 204,
        }]),
    );
    stroke.thickness_scale = 2.0;
    stroke
}

fn block(body: BlockBody) -> Block {
    let version = if matches!(body, BlockBody::Stroke(_)) {
        2
    } else {
        1
    };
    Block {
        reserved: 0,
        min_version: version,
        current_version: version,
        body,
        tail: Vec::new(),
    }
}

fn body(spec: &Spec) -> BlockBody {
    match spec {
        Spec::Stroke(envelope, live) => BlockBody::Stroke(envelope.scene_item(live.then(stroke))),
        Spec::Group(envelope, node, live) => {
            BlockBody::Group(envelope.scene_item(live.then(|| node.crdt())))
        }
        Spec::Tombstone(envelope) => {
            BlockBody::Tombstone(envelope.scene_item(None::<UnparsedItem>))
        }
        Spec::Tree { tree, node, parent } => BlockBody::SceneTree(SceneTree::new(
            tree.crdt(),
            node.crdt(),
            false,
            parent.crdt(),
        )),
        Spec::Text { block, runs } => BlockBody::RootText(RootText::new(
            block.crdt(),
            runs.iter()
                .map(|(envelope, text, live, format)| {
                    envelope.sequence_item(live.then(|| TextRun {
                        text: WireString {
                            text: text.clone(),
                            is_ascii: 1,
                        },
                        format: format.map(u32::from),
                    }))
                })
                .collect(),
            Vec::new(),
            0.0,
            0.0,
            100.0,
        )),
    }
}

fn page(specs: &[Spec], reversed: bool) -> BlocksPage {
    let mut blocks: Vec<Block> = specs.iter().map(|spec| block(body(spec))).collect();
    if reversed {
        blocks.reverse();
    }
    BlocksPage::new(blocks)
}

fuzz_target!(|specs: Vec<Spec>| {
    let forward = page(&specs, false);
    let backward = page(&specs, true);
    let one = forward.resolve();
    let other = backward.resolve();
    assert_eq!(one.is_ok(), other.is_ok(), "{one:?} {other:?}");
    if let (Ok(one), Ok(other)) = (&one, &other) {
        assert_eq!(one, other, "the order of the blocks changed what resolves");
    }
    let bytes = forward.to_bytes();
    let reread = BlocksPage::read(&bytes).expect("a written page reads");
    assert_eq!(reread.to_bytes(), bytes);
    assert_eq!(reread.resolve().is_ok(), one.is_ok());
});
