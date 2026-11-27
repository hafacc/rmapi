//! merging two copies of a version 6 page

use super::ReadError;
use super::ids::{holds_unread_ids, sort_blocks, used_slots, visit_ids};
use super::model::Form;
use super::scene::{
    ResolveError, Sequence, offset_id, second_is_newer, state_run_rights, text_item_span,
    text_items_in_reading_order,
};
use super::v6::{
    Anchor, AuthorId, Block, BlockBody, BlocksPage, CrdtId, HEADER_LENGTH, IdKey, LwwValue,
    PageInfo, RootText, SceneInfo, SceneItem, SceneTree, SequenceItem, StyleValue, TextRun,
    TextStyle, TreeNode, WireString, whole_size,
};
use super::v6_write::{write_block, written_size};
use super::wire::Writer;
use crate::crdt::{AuthorError, plan_authors};
use bytes::Bytes;
use std::collections::btree_map::Entry;
use std::collections::{BTreeMap, BTreeSet, HashMap};
use std::error::Error as StdError;
use std::fmt::{self, Display, Formatter};
use std::ops::Range;
use std::sync::Arc;

/// one of the two copies [`Page::merge`](super::Page::merge) merges
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum MergeSide {
    /// the first
    Ours,
    /// the second
    Theirs,
}

impl Display for MergeSide {
    fn fmt(&self, formatter: &mut Formatter<'_>) -> fmt::Result {
        formatter.write_str(match self {
            Self::Ours => "ours",
            Self::Theirs => "theirs",
        })
    }
}

/// a part of a page that must be the same on both sides
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
#[non_exhaustive]
pub enum MergePart {
    /// the file header
    Header,
    /// the bytes after the last block
    Trailing,
    /// the author table block's header or unread bytes
    AuthorIds,
    /// the migration info block
    MigrationInfo,
    /// the page info block's header or unread bytes
    PageInfo,
    /// the scene info block's header or unread bytes
    SceneInfo,
    /// the scene tree entry for a node
    SceneTree(CrdtId),
    /// the tree node block for a node
    TreeNode(CrdtId),
    /// the typed text block's id or header
    Text,
    /// the block of an erased item
    Item {
        /// the sequence
        sequence: Sequence,
        /// the item
        item: CrdtId,
    },
    /// the blocks this crate cannot read
    Unknown,
}

impl Display for MergePart {
    fn fmt(&self, formatter: &mut Formatter<'_>) -> fmt::Result {
        match self {
            Self::Header => formatter.write_str("the file header"),
            Self::Trailing => formatter.write_str("the end of the file after the last block"),
            Self::AuthorIds => formatter.write_str("the author table block"),
            Self::MigrationInfo => formatter.write_str("the migration info block"),
            Self::PageInfo => formatter.write_str("the page info block"),
            Self::SceneInfo => formatter.write_str("the scene info block"),
            Self::SceneTree(node) => write!(formatter, "the scene tree entry for node {node}"),
            Self::TreeNode(node) => write!(formatter, "the tree node block for node {node}"),
            Self::Text => formatter.write_str("the typed text block"),
            Self::Item { sequence, item } => {
                write!(formatter, "the block of erased item {item} in {sequence}")
            }
            Self::Unknown => formatter.write_str("the set of blocks this crate cannot read"),
        }
    }
}

/// why two pages could not be merged
#[derive(Debug, Clone, PartialEq, Eq)]
#[non_exhaustive]
pub enum MergeError {
    /// a side is not a version 6 page
    Unreadable {
        /// the side
        side: MergeSide,
        /// why
        error: ReadError,
    },
    /// a side holds something the merge cannot write back as it was
    Unrepresentable(MergeSide),
    /// the author tables cannot be combined
    Authors(AuthorError),
    /// one id has a different live value on each side
    Values {
        /// the sequence
        sequence: Sequence,
        /// the item
        item: CrdtId,
    },
    /// one id was inserted between different neighbors on each side
    Neighbors {
        /// the sequence
        sequence: Sequence,
        /// the item
        item: CrdtId,
    },
    /// a part that must be the same differs
    Differs(MergePart),
    /// the merged page does not resolve
    Unresolved(ResolveError),
}

impl Display for MergeError {
    fn fmt(&self, formatter: &mut Formatter<'_>) -> fmt::Result {
        match self {
            Self::Unreadable { side, .. } => write!(formatter, "{side} could not be read"),
            Self::Unrepresentable(side) => {
                write!(
                    formatter,
                    "{side} holds something a merge cannot write back"
                )
            }
            Self::Authors(_) => formatter.write_str("the author tables cannot be combined"),
            Self::Values { sequence, item } => {
                write!(formatter, "item {item} in {sequence} differs on each side")
            }
            Self::Neighbors { sequence, item } => write!(
                formatter,
                "item {item} in {sequence} has different neighbors on each side"
            ),
            Self::Differs(part) => write!(formatter, "{part} differs on each side"),
            Self::Unresolved(_) => formatter.write_str("the merged page does not resolve"),
        }
    }
}

impl StdError for MergeError {
    fn source(&self) -> Option<&(dyn StdError + 'static)> {
        match self {
            Self::Unreadable { error, .. } => Some(error),
            Self::Authors(error) => Some(error),
            Self::Unresolved(error) => Some(error),
            Self::Unrepresentable(_)
            | Self::Values { .. }
            | Self::Neighbors { .. }
            | Self::Differs(_) => None,
        }
    }
}

/// the longest run a merge expands into one element per id
pub(crate) const MAX_RUN: u64 = 1 << 16;

/// the most ids of runs a merge expands on one page
const MAX_EXPANDED: u64 = 4 * MAX_RUN;

/// a block the page holds one of, as its form and value
#[derive(Debug, Clone, PartialEq)]
struct Single<T> {
    form: Form,
    value: T,
}

/// a neighbor, either stated by the file or implied by the element's place in a run
// where the two sides disagree on which, the run's reading wins
#[derive(Debug, Clone, Copy)]
struct Link {
    id: CrdtId,
    stated: bool,
}

impl Link {
    const fn stated(id: CrdtId) -> Self {
        Self { id, stated: true }
    }

    const fn implied(id: CrdtId) -> Self {
        Self { id, stated: false }
    }
}

/// one id of a sequence
#[derive(Debug, Clone)]
struct Element<L, R, K> {
    left: Link,
    right: Link,
    state: State<L, R, K>,
}

#[derive(Debug, Clone)]
enum State<L, R, K> {
    Live(L),
    /// erased, and written as part of a run that `R` describes
    Erased(R),
    /// erased some other way, and kept as read
    Kept(K),
}

impl<L, R, K> Element<L, R, K> {
    /// whether a run holds the element with others
    const fn in_run(&self) -> bool {
        !self.left.stated || !self.right.stated
    }
}

/// a scene item's block, with the bytes it was read from while they still stand for it
// a block is shared, which saves a copy of the model copying its strokes
#[derive(Debug, Clone)]
struct Held {
    block: Arc<Block>,
    read: Option<Bytes>,
}

/// an element of a node's sequence
type SceneElement = Element<Held, (u8, Form), Held>;

/// a block, with the bytes it was read from while they still stand for it
type HeldBlock = (Arc<Block>, Option<Bytes>);

/// a page to merge, with the bytes each block was read from while they still stand for it
pub(crate) struct ReadSide {
    page: BlocksPage,
    reads: Option<Vec<Bytes>>,
}

impl ReadSide {
    /// `bytes` read as a side of a merge
    #[cfg(feature = "client")]
    pub(crate) fn read(bytes: impl Into<Bytes>, side: MergeSide) -> Result<Self, MergeError> {
        Self::read_checked(&bytes.into(), side, true)
    }

    /// `bytes` this crate wrote, read as a side of a merge without checking that each stroke
    /// writes back, for a merge whose other side is read the same way
    pub(crate) fn read_written(
        bytes: impl Into<Bytes>,
        side: MergeSide,
    ) -> Result<Self, MergeError> {
        Self::read_checked(&bytes.into(), side, false)
    }

    fn read_checked(bytes: &Bytes, side: MergeSide, check: bool) -> Result<Self, MergeError> {
        let (page, spans) = BlocksPage::read_spans(bytes, check)
            .map_err(|error| MergeError::Unreadable { side, error })?;
        let reads = spans.into_iter().map(|span| bytes.slice(span)).collect();
        Ok(Self {
            page,
            reads: Some(reads),
        })
    }

    /// the page as blocks
    pub(crate) const fn page(&self) -> &BlocksPage {
        &self.page
    }

    /// the page as blocks, to change, which lets go of the bytes they were read from
    pub(crate) fn page_mut(&mut self) -> &mut BlocksPage {
        self.reads = None;
        &mut self.page
    }

    /// move the page's authors to slots that agree with `settled`
    #[cfg(any(feature = "client", test))]
    pub(crate) fn yield_to(&mut self, settled: &BlocksPage) -> Result<(), AuthorError> {
        let moves = yield_moves(&self.page, settled);
        if moves.is_empty() {
            Ok(())
        } else {
            renumber(self.page_mut(), &moves)
        }
    }
}

/// a live character of typed text, or a format code kept as read
#[derive(Debug, Clone, PartialEq)]
enum TextLive {
    Char { character: char, is_ascii: u8 },
    Kept(SequenceItem<TextRun>),
}

type TextElement = Element<TextLive, (), SequenceItem<TextRun>>;

/// the typed text block
#[derive(Debug, Clone)]
struct TextModel {
    block_id: CrdtId,
    pos: (u64, u64),
    width: u32,
    stamped_width: Option<LwwValue<u32>>,
    /// the first id and the length of each item, in the order each side's file lists them
    orders: Vec<Vec<(CrdtId, u64)>>,
    /// the characters of the styles in the order each side's file lists them
    style_orders: Vec<Vec<CrdtId>>,
    chars: BTreeMap<IdKey, TextElement>,
    styles: BTreeMap<IdKey, LwwValue<StyleValue>>,
}

/// a row of the author table, a slot and the uuid as the page stores it
type AuthorRow = (u16, [u8; 16]);

/// a page as registers and sequences, one element per id
#[derive(Debug, Clone)]
struct Model {
    header: [u8; HEADER_LENGTH],
    trailing: Vec<u8>,
    authors: Option<Single<Vec<AuthorRow>>>,
    migration: Option<Block>,
    page_info: Option<Single<PageInfo>>,
    scene_info: Option<Single<SceneInfo>>,
    trees: BTreeMap<IdKey, Single<SceneTree>>,
    nodes: BTreeMap<IdKey, Single<TreeNode>>,
    text: Option<Single<TextModel>>,
    items: BTreeMap<(IdKey, IdKey), SceneElement>,
    unknown: Vec<Block>,
}

/// the marker for a page this model cannot hold exactly
struct Unrepresentable;

fn only<T>(slot: &mut Option<T>, value: T) -> Result<(), Unrepresentable> {
    if slot.is_some() {
        Err(Unrepresentable)
    } else {
        *slot = Some(value);
        Ok(())
    }
}

fn insert_new<Key: Ord, V>(
    map: &mut BTreeMap<Key, V>,
    key: Key,
    value: V,
) -> Result<(), Unrepresentable> {
    if map.insert(key, value).is_some() {
        Err(Unrepresentable)
    } else {
        Ok(())
    }
}

/// the ids a run of `length` elements from `start` takes, each with its neighbors
fn run_links(
    start: CrdtId,
    left: CrdtId,
    right: CrdtId,
    length: u64,
    budget: &mut u64,
) -> Result<Vec<(CrdtId, Link, Link)>, Unrepresentable> {
    if length > MAX_RUN || start.counter.checked_add(length).is_none() {
        return Err(Unrepresentable);
    }
    *budget = budget.checked_sub(length).ok_or(Unrepresentable)?;
    let at = |offset: u64| CrdtId::new(start.author, start.counter.saturating_add(offset));
    Ok((0..length)
        .map(|offset| {
            let before = match offset.checked_sub(1) {
                Some(previous) => Link::implied(at(previous)),
                None => Link::stated(left),
            };
            let next = offset.saturating_add(1);
            let after = if next == length {
                Link::stated(right)
            } else {
                Link::implied(at(next))
            };
            (at(offset), before, after)
        })
        .collect())
}

/// a scene item block's parent, envelope and whether it has a value
const fn scene_item(body: &BlockBody) -> Option<(CrdtId, SequenceItem<()>, bool)> {
    const fn strip<V>(item: &SceneItem<V>) -> (CrdtId, SequenceItem<()>, bool) {
        (
            item.parent_id,
            SequenceItem {
                item_id: item.item.item_id,
                left_id: item.item.left_id,
                right_id: item.item.right_id,
                deleted_length: item.item.deleted_length,
                value: None,
            },
            item.item.value.is_some(),
        )
    }
    match body {
        BlockBody::Highlight(item) => Some(strip(item)),
        BlockBody::Group(item) => Some(strip(item)),
        BlockBody::Stroke(item) => Some(strip(item)),
        BlockBody::Text(item) | BlockBody::Tombstone(item) => Some(strip(item)),
        _ => None,
    }
}

impl Model {
    fn of(side: ReadSide) -> Result<Self, Unrepresentable> {
        let ReadSide { page, reads } = side;
        let mut model = Self {
            header: page.header,
            trailing: page.trailing,
            authors: None,
            migration: None,
            page_info: None,
            scene_info: None,
            trees: BTreeMap::new(),
            nodes: BTreeMap::new(),
            text: None,
            items: BTreeMap::new(),
            unknown: Vec::new(),
        };
        let mut budget = MAX_EXPANDED;
        let mut reads = reads.map(Vec::into_iter);
        for block in page.blocks {
            let read = reads.as_mut().and_then(Iterator::next);
            model.add((block, read), &mut budget)?;
        }
        Ok(model)
    }

    fn add(
        &mut self,
        (block, read): (Block, Option<Bytes>),
        budget: &mut u64,
    ) -> Result<(), Unrepresentable> {
        if let Some((parent, item, has_value)) = scene_item(&block.body) {
            self.add_item((block, read), parent, &item, has_value, budget)
        } else {
            self.add_register(&block, Form::of(&block), budget)
        }
    }

    fn add_register(
        &mut self,
        block: &Block,
        form: Form,
        budget: &mut u64,
    ) -> Result<(), Unrepresentable> {
        match &block.body {
            BlockBody::AuthorIds(rows) => {
                let mut slots = BTreeSet::new();
                if !rows.iter().all(|row| slots.insert(row.author)) {
                    return Err(Unrepresentable);
                }
                let table = rows.iter().map(|row| (row.author, row.uuid)).collect();
                only(&mut self.authors, Single { form, value: table })
            }
            BlockBody::MigrationInfo(_) => only(&mut self.migration, block.clone()),
            BlockBody::PageInfo(info) => only(&mut self.page_info, Single { form, value: *info }),
            BlockBody::SceneInfo(info) => only(&mut self.scene_info, Single { form, value: *info }),
            BlockBody::SceneTree(tree) => insert_new(
                &mut self.trees,
                tree.tree_id.key(),
                Single { form, value: *tree },
            ),
            BlockBody::TreeNode(node) => insert_new(
                &mut self.nodes,
                node.node_id.key(),
                Single {
                    form,
                    value: node.clone(),
                },
            ),
            BlockBody::RootText(text) => {
                let value = TextModel::of(text, budget)?;
                only(&mut self.text, Single { form, value })
            }
            // without its author table a page's ids cannot be matched to the other side's
            BlockBody::Unparsed(unread) if unread.block_type == AUTHOR_IDS => Err(Unrepresentable),
            _ => {
                self.unknown.push(block.clone());
                Ok(())
            }
        }
    }

    fn add_item(
        &mut self,
        (block, read): (Block, Option<Bytes>),
        parent: CrdtId,
        item: &SequenceItem<()>,
        has_value: bool,
        budget: &mut u64,
    ) -> Result<(), Unrepresentable> {
        let is_tombstone = matches!(block.body, BlockBody::Tombstone(_));
        let single = |state| Element {
            left: Link::stated(item.left_id),
            right: Link::stated(item.right_id),
            state,
        };
        if has_value && item.deleted_length == 0 && !is_tombstone {
            let element = single(State::Live(Held {
                block: Arc::new(block),
                read,
            }));
            insert_new(&mut self.items, (parent.key(), item.item_id.key()), element)
        } else if !has_value && item.deleted_length > 0 {
            let written = (block.body.block_type(), Form::of(&block));
            let links = run_links(
                item.item_id,
                item.left_id,
                item.right_id,
                u64::from(item.deleted_length),
                budget,
            )?;
            for (id, left, right) in links {
                let element = Element {
                    left,
                    right,
                    state: State::Erased(written.clone()),
                };
                insert_new(&mut self.items, (parent.key(), id.key()), element)?;
            }
            Ok(())
        } else if item.deleted_length <= 1 {
            let element = single(State::Kept(Held {
                block: Arc::new(block),
                read,
            }));
            insert_new(&mut self.items, (parent.key(), item.item_id.key()), element)
        } else {
            Err(Unrepresentable)
        }
    }
}

impl TextModel {
    fn of(text: &RootText, budget: &mut u64) -> Result<Self, Unrepresentable> {
        let mut chars = BTreeMap::new();
        for item in &text.items {
            for (id, element) in text_elements(item, budget)? {
                insert_new(&mut chars, id.key(), element)?;
            }
        }
        let mut styles = BTreeMap::new();
        for style in &text.styles {
            insert_new(&mut styles, style.char_id.key(), style.style)?;
        }
        Ok(Self {
            block_id: text.block_id,
            pos: (text.pos_x.to_bits(), text.pos_y.to_bits()),
            width: text.width.to_bits(),
            stamped_width: text.stamped_width.map(|stamped| LwwValue {
                timestamp: stamped.timestamp,
                value: stamped.value.to_bits(),
            }),
            orders: vec![
                text.items
                    .iter()
                    .map(|item| (item.item_id, text_item_span(item)))
                    .collect(),
            ],
            style_orders: vec![text.styles.iter().map(|style| style.char_id).collect()],
            chars,
            styles,
        })
    }
}

fn text_elements(
    item: &SequenceItem<TextRun>,
    budget: &mut u64,
) -> Result<Vec<(CrdtId, TextElement)>, Unrepresentable> {
    let single = |state| {
        vec![(
            item.item_id,
            Element {
                left: Link::stated(item.left_id),
                right: Link::stated(item.right_id),
                state,
            },
        )]
    };
    match &item.value {
        // an empty run takes no ids, so it is kept whole, as the file has it
        Some(run)
            if item.deleted_length == 0 && run.format.is_none() && !run.text.text.is_empty() =>
        {
            let characters: Vec<char> = run.text.text.chars().collect();
            let links = run_links(
                item.item_id,
                item.left_id,
                item.right_id,
                characters.len() as u64,
                budget,
            )?;
            Ok(links
                .into_iter()
                .zip(characters)
                .map(|((id, left, right), character)| {
                    let live = TextLive::Char {
                        character,
                        is_ascii: run.text.is_ascii,
                    };
                    (
                        id,
                        Element {
                            left,
                            right,
                            state: State::Live(live),
                        },
                    )
                })
                .collect())
        }
        Some(_) if item.deleted_length == 0 => {
            Ok(single(State::Live(TextLive::Kept(item.clone()))))
        }
        None if item.deleted_length > 0 => Ok(run_links(
            item.item_id,
            item.left_id,
            item.right_id,
            u64::from(item.deleted_length),
            budget,
        )?
        .into_iter()
        .map(|(id, left, right)| {
            (
                id,
                Element {
                    left,
                    right,
                    state: State::Erased(()),
                },
            )
        })
        .collect()),
        _ if item.deleted_length <= 1 => Ok(single(State::Kept(item.clone()))),
        _ => Err(Unrepresentable),
    }
}

/// the block form a merge keeps for an item each side erased differently
// the choice of form is unconfirmed against the tablet, see docs/crdt.md §9
fn preferred_tombstone(first: &(u8, Form), second: &(u8, Form)) -> Option<(u8, Form)> {
    let ((_, first_form), (_, second_form)) = (first, second);
    (first_form.tail == second_form.tail).then(|| first.max(second).clone())
}

/// the page info of a merged page, the larger of each count
// unconfirmed against the tablet, see docs/crdt.md §9
fn merge_page_info(first: &PageInfo, second: &PageInfo) -> PageInfo {
    PageInfo {
        loads_count: first.loads_count.max(second.loads_count),
        merges_count: first.merges_count.max(second.merges_count),
        text_chars_count: first.text_chars_count.max(second.text_chars_count),
        text_lines_count: first.text_lines_count.max(second.text_lines_count),
        type_folio_use_count: first.type_folio_use_count.max(second.type_folio_use_count),
    }
}

fn merge_link(first: Link, second: Link) -> Option<Link> {
    match (first.stated, second.stated) {
        (true, false) => Some(second),
        (false, true) => Some(first),
        _ => (first.id == second.id).then_some(first),
    }
}

/// the right neighbor of `item` from both sides
// a stated neighbor that is the item's own next id is a split run's reading, which a text
// merge then settles against the other side's in `settle_run_readings`
fn merge_right(item: CrdtId, first: Link, second: Link) -> Option<Link> {
    merge_link(first, second).or_else(|| {
        let next = CrdtId::new(item.author, item.counter.checked_add(1)?);
        [first, second].into_iter().find(|link| link.id == next)
    })
}

/// a right neighbor one side states for an item where the other reads the item's own next id
#[derive(Debug, Clone, Copy)]
struct RunReading {
    item: CrdtId,
    stated: CrdtId,
}

/// the reading of `item`'s right neighbor that differs from its own next id, where one side
/// reads that id and the other another
fn run_reading(item: CrdtId, first: Link, second: Link) -> Option<RunReading> {
    let next = CrdtId::new(item.author, item.counter.checked_add(1)?);
    let other = if first.id == next {
        second
    } else if second.id == next {
        first
    } else {
        return None;
    };
    (other.stated && other.id != next).then_some(RunReading {
        item,
        stated: other.id,
    })
}

/// settle each item's right neighbor that one side reads as its own next id and the other
/// states otherwise
///
/// Where the stated one is the right neighbor of the run the item goes on into, the two are one
/// reading and the item ends a part that states it, as a tablet writes it. Otherwise the two
/// disagree, whether a run holds the item there or a side states its next id.
fn settle_run_readings(
    chars: &mut BTreeMap<IdKey, TextElement>,
    readings: &[RunReading],
) -> Result<(), MergeError> {
    if readings.is_empty() {
        return Ok(());
    }
    let stated: HashMap<IdKey, CrdtId> = readings
        .iter()
        .map(|reading| (reading.item.key(), reading.stated))
        .collect();
    let mut settled = Vec::with_capacity(readings.len());
    // the element after, by id: its id, its left neighbor and the right of the run from it
    let mut after: Option<(IdKey, CrdtId, CrdtId)> = None;
    for (key, element) in chars.iter().rev() {
        let id = key.id();
        let next = offset_id(id, 1);
        let right = match after {
            Some((after_key, left, run_right))
                if after_key == next.key() && element.right.id == next && left == id =>
            {
                run_right
            }
            _ => element.right.id,
        };
        match stated.get(key) {
            Some(reading) if *reading == right => settled.push((*key, right)),
            Some(_) => {
                return Err(MergeError::Neighbors {
                    sequence: Sequence::Text,
                    item: id,
                });
            }
            None => {}
        }
        after = Some((*key, element.left.id, right));
    }
    for (key, right) in settled {
        if let Some(element) = chars.get_mut(&key) {
            element.right = Link::stated(right);
        }
    }
    Ok(())
}

/// the buffers two blocks are written to when they are compared
#[derive(Default)]
struct Scratch {
    one: Writer,
    other: Writer,
}

/// equality down to the bytes
// `PartialEq` would make a stroke with a NaN point differ from itself
trait Exact {
    fn exact(&self, other: &Self, scratch: &mut Scratch) -> bool;
}

impl Held {
    /// the block's bytes, as read or else written to `writer`
    fn bytes<'held>(&'held self, writer: &'held mut Writer) -> &'held [u8] {
        if let Some(read) = &self.read {
            read
        } else {
            writer.out.clear();
            write_block(writer, &self.block);
            &writer.out
        }
    }
}

impl Exact for Held {
    fn exact(&self, other: &Self, scratch: &mut Scratch) -> bool {
        let Scratch { one, other: second } = scratch;
        self.bytes(one) == other.bytes(second)
    }
}

impl Exact for TextLive {
    fn exact(&self, other: &Self, _: &mut Scratch) -> bool {
        self == other
    }
}

impl Exact for SequenceItem<TextRun> {
    fn exact(&self, other: &Self, _: &mut Scratch) -> bool {
        self == other
    }
}

/// one id's element from both sides, where erasure wins
fn merge_element<L: Exact + Clone, R: Clone, K: Exact + Clone>(
    first: &Element<L, R, K>,
    second: &Element<L, R, K>,
    sequence: Sequence,
    item: CrdtId,
    prefer: impl Fn(&R, &R) -> Option<R>,
    scratch: &mut Scratch,
) -> Result<Element<L, R, K>, MergeError> {
    let neighbors = MergeError::Neighbors { sequence, item };
    let left = merge_link(first.left, second.left).ok_or_else(|| neighbors.clone())?;
    let right = merge_right(item, first.right, second.right).ok_or(neighbors)?;
    let differs = MergeError::Differs(MergePart::Item { sequence, item });
    let state = match (&first.state, &second.state) {
        (State::Live(one), State::Live(other)) if one.exact(other, scratch) => {
            State::Live(one.clone())
        }
        (State::Live(_), State::Live(_)) => return Err(MergeError::Values { sequence, item }),
        (State::Live(_), erased) | (erased, State::Live(_)) => erased.clone(),
        (State::Erased(one), State::Erased(other)) => match (first.in_run(), second.in_run()) {
            (true, false) => State::Erased(one.clone()),
            (false, true) => State::Erased(other.clone()),
            _ => State::Erased(prefer(one, other).ok_or(differs)?),
        },
        (State::Erased(written), State::Kept(_)) | (State::Kept(_), State::Erased(written)) => {
            State::Erased(written.clone())
        }
        (State::Kept(one), State::Kept(other)) if one.exact(other, scratch) => {
            State::Kept(one.clone())
        }
        (State::Kept(_), State::Kept(_)) => return Err(differs),
    };
    Ok(Element { left, right, state })
}

/// two maps merged, a key both hold given the value `merge` makes of the two
fn merge_owned_maps<Key: Ord, V>(
    mut first: BTreeMap<Key, V>,
    second: BTreeMap<Key, V>,
    mut merge: impl FnMut(&Key, &V, &V) -> Result<V, MergeError>,
) -> Result<BTreeMap<Key, V>, MergeError> {
    for (key, value) in second {
        match first.entry(key) {
            Entry::Occupied(mut held) => {
                let merged = merge(held.key(), held.get(), &value)?;
                held.insert(merged);
            }
            Entry::Vacant(free) => {
                free.insert(value);
            }
        }
    }
    Ok(first)
}

fn merge_optional<T: Clone>(
    first: Option<&T>,
    second: Option<&T>,
    merge: impl FnOnce(&T, &T) -> Result<T, MergeError>,
) -> Result<Option<T>, MergeError> {
    match (first, second) {
        (Some(one), Some(other)) => merge(one, other).map(Some),
        (one, other) => Ok(one.or(other).cloned()),
    }
}

fn same<T: PartialEq + Clone>(first: &T, second: &T, part: MergePart) -> Result<T, MergeError> {
    if first == second {
        Ok(first.clone())
    } else {
        Err(MergeError::Differs(part))
    }
}

/// a register's newer write
fn latest<T: Clone, K: PartialOrd>(
    first: &LwwValue<T>,
    second: &LwwValue<T>,
    key: impl Fn(&T) -> K,
) -> LwwValue<T> {
    if second_is_newer(first, second, |one, other| key(one) > key(other)) {
        second.clone()
    } else {
        first.clone()
    }
}

fn latest_optional<T: Clone, K: PartialOrd>(
    first: Option<&LwwValue<T>>,
    second: Option<&LwwValue<T>>,
    key: impl Fn(&T) -> K,
) -> Option<LwwValue<T>> {
    match (first, second) {
        (Some(one), Some(other)) => Some(latest(one, other, key)),
        (one, other) => one.or(other).cloned(),
    }
}

fn wire_key(string: &WireString) -> (String, u8) {
    (string.text.clone(), string.is_ascii)
}

fn merge_single<T: Clone>(
    first: &Single<T>,
    second: &Single<T>,
    part: MergePart,
    merge: impl FnOnce(&T, &T) -> Result<T, MergeError>,
) -> Result<Single<T>, MergeError> {
    Ok(Single {
        form: same(&first.form, &second.form, part)?,
        value: merge(&first.value, &second.value)?,
    })
}

/// the page's own registers from both sides
// each copy of the page size is written if either side writes it, and holds the newest size
fn merge_scene_info(first: &SceneInfo, second: &SceneInfo) -> SceneInfo {
    let size = latest_optional(
        first.size().as_ref(),
        second.size().as_ref(),
        |(width, height)| (width.to_bits(), height.to_bits()),
    );
    let either = |written: fn(&SceneInfo) -> bool| written(first) || written(second);
    SceneInfo {
        current_layer: latest(&first.current_layer, &second.current_layer, |id| id.key()),
        background_visible: latest_optional(
            first.background_visible.as_ref(),
            second.background_visible.as_ref(),
            |visible| *visible,
        ),
        root_document_visible: latest_optional(
            first.root_document_visible.as_ref(),
            second.root_document_visible.as_ref(),
            |visible| *visible,
        ),
        paper_size: size
            .filter(|_| either(|info| info.paper_size.is_some()))
            .map(|size| whole_size(size.value)),
        unidentified_rectangle: latest_optional(
            first.unidentified_rectangle.as_ref(),
            second.unidentified_rectangle.as_ref(),
            |rectangle| {
                [
                    rectangle.x.to_bits(),
                    rectangle.y.to_bits(),
                    rectangle.width.to_bits(),
                    rectangle.height.to_bits(),
                ]
            },
        ),
        paper_size_f64: size
            .filter(|_| either(|info| info.paper_size_f64.is_some()))
            .map(|size| size.value),
        stamped_paper_size: size.filter(|_| either(|info| info.stamped_paper_size.is_some())),
        text_width_setting: latest_optional(
            first.text_width_setting.as_ref(),
            second.text_width_setting.as_ref(),
            |setting| *setting,
        ),
    }
}

fn merge_tree_node(first: &TreeNode, second: &TreeNode) -> TreeNode {
    let anchor = match (&first.anchor, &second.anchor) {
        (Some(one), Some(other)) => Some(Anchor {
            id: latest(&one.id, &other.id, |id| id.key()),
            kind: latest(&one.kind, &other.kind, |kind| *kind),
            // by bits, which breaks a tie on a NaN or a signed zero the same in either order
            threshold: latest(&one.threshold, &other.threshold, |value| value.to_bits()),
            origin_x: latest(&one.origin_x, &other.origin_x, |value| value.to_bits()),
        }),
        (one, other) => one.or(*other),
    };
    TreeNode {
        node_id: first.node_id,
        label: latest(&first.label, &second.label, wire_key),
        visible: latest(&first.visible, &second.visible, |visible| *visible),
        anchor,
    }
}

/// the rows of both sides' author tables
// a side that lists every row of the other keeps its order, as a tablet does not list by slot
fn merge_authors(first: &[AuthorRow], second: &[AuthorRow]) -> Vec<AuthorRow> {
    let holds = |all: &[AuthorRow], some: &[AuthorRow]| some.iter().all(|row| all.contains(row));
    match (holds(first, second), holds(second, first)) {
        (true, false) => first.to_vec(),
        (false, true) => second.to_vec(),
        (true, true) if first == second => first.to_vec(),
        _ => {
            let table: BTreeMap<u16, [u8; 16]> = first.iter().chain(second).copied().collect();
            table.into_iter().collect()
        }
    }
}

impl TextModel {
    /// the width and the id of the write that set it, [`CrdtId::END`] for one written without
    fn width_write(&self) -> LwwValue<u32> {
        self.stamped_width.unwrap_or(LwwValue {
            timestamp: CrdtId::END,
            value: self.width,
        })
    }
}

fn merge_text(first: TextModel, second: TextModel) -> Result<TextModel, MergeError> {
    let mut scratch = Scratch::default();
    let block_id = same(&first.block_id, &second.block_id, MergePart::Text)?;
    let (one, other) = (first.width_write(), second.width_write());
    let width = latest(&one, &other, |bits| *bits);
    // a tablet centers the text, so the place goes with the width
    let pos = if one == other {
        first.pos.max(second.pos)
    } else if width == one {
        first.pos
    } else {
        second.pos
    };
    let mut run_readings: Vec<RunReading> = Vec::new();
    let mut chars = merge_owned_maps(first.chars, second.chars, |id, one, other| {
        run_readings.extend(run_reading(id.id(), one.right, other.right));
        merge_element(
            one,
            other,
            Sequence::Text,
            id.id(),
            |(), ()| Some(()),
            &mut scratch,
        )
    })?;
    settle_run_readings(&mut chars, &run_readings)?;
    Ok(TextModel {
        block_id,
        pos,
        width: width.value,
        stamped_width: first.stamped_width.or(second.stamped_width).map(|_| width),
        orders: first.orders.into_iter().chain(second.orders).collect(),
        style_orders: first
            .style_orders
            .into_iter()
            .chain(second.style_orders)
            .collect(),
        chars,
        styles: merge_owned_maps(first.styles, second.styles, |_, one, other| {
            Ok(latest(one, other, |style| {
                (style.style.code(), style.marker)
            }))
        })?,
    })
}

impl Model {
    fn merge(self, other: Self) -> Result<Self, MergeError> {
        let mut scratch = Scratch::default();
        Ok(Self {
            header: same(&self.header, &other.header, MergePart::Header)?,
            trailing: same(&self.trailing, &other.trailing, MergePart::Trailing)?,
            authors: merge_optional(self.authors.as_ref(), other.authors.as_ref(), |one, two| {
                merge_single(one, two, MergePart::AuthorIds, |first, second| {
                    Ok(merge_authors(first, second))
                })
            })?,
            migration: merge_optional(
                self.migration.as_ref(),
                other.migration.as_ref(),
                |one, two| same(one, two, MergePart::MigrationInfo),
            )?,
            page_info: merge_optional(
                self.page_info.as_ref(),
                other.page_info.as_ref(),
                |one, two| {
                    merge_single(one, two, MergePart::PageInfo, |first, second| {
                        Ok(merge_page_info(first, second))
                    })
                },
            )?,
            scene_info: merge_optional(
                self.scene_info.as_ref(),
                other.scene_info.as_ref(),
                |one, two| {
                    merge_single(one, two, MergePart::SceneInfo, |first, second| {
                        Ok(merge_scene_info(first, second))
                    })
                },
            )?,
            trees: merge_owned_maps(self.trees, other.trees, |id, one, two| {
                same(one, two, MergePart::SceneTree(id.id()))
            })?,
            nodes: merge_owned_maps(self.nodes, other.nodes, |id, one, two| {
                merge_single(one, two, MergePart::TreeNode(id.id()), |first, second| {
                    Ok(merge_tree_node(first, second))
                })
            })?,
            text: match (self.text, other.text) {
                (Some(one), Some(two)) => Some(Single {
                    form: same(&one.form, &two.form, MergePart::Text)?,
                    value: merge_text(one.value, two.value)?,
                }),
                (one, two) => one.or(two),
            },
            items: merge_owned_maps(self.items, other.items, |(parent, id), one, two| {
                merge_element(
                    one,
                    two,
                    Sequence::Node(parent.id()),
                    id.id(),
                    preferred_tombstone,
                    &mut scratch,
                )
            })?,
            unknown: same(&self.unknown, &other.unknown, MergePart::Unknown)?,
        })
    }

    /// the blocks the model writes, before they are put in order, with any bytes they were read
    /// from, and whether its typed text was put in reading order
    fn into_blocks(mut self) -> (Vec<HeldBlock>, bool) {
        let items = std::mem::take(&mut self.items);
        self.into_blocks_around(&items)
    }

    /// the blocks the model writes, without taking it apart, as [`model_of`] checks them
    fn blocks(&self) -> Vec<(Arc<Block>, Option<Bytes>)> {
        let rest = Self {
            header: self.header,
            trailing: Vec::new(),
            authors: self.authors.clone(),
            migration: self.migration.clone(),
            page_info: self.page_info.clone(),
            scene_info: self.scene_info.clone(),
            trees: self.trees.clone(),
            nodes: self.nodes.clone(),
            text: self.text.clone(),
            items: BTreeMap::new(),
            unknown: self.unknown.clone(),
        };
        rest.into_blocks_around(&self.items).0
    }

    /// the model's blocks, with the scene items of `items` in place of its own
    fn into_blocks_around(
        self,
        items: &BTreeMap<(IdKey, IdKey), SceneElement>,
    ) -> (Vec<HeldBlock>, bool) {
        let mut blocks = Vec::new();
        let mut text_ordered = false;
        let mut made = |block: Block| blocks.push((Arc::new(block), None));
        if let Some(Single { form, value }) = self.authors {
            let rows = value
                .into_iter()
                .map(|(author, uuid)| AuthorId { uuid, author })
                .collect();
            made(form.block(BlockBody::AuthorIds(rows)));
        }
        self.migration.into_iter().for_each(&mut made);
        if let Some(Single { form, value }) = self.page_info {
            made(form.block(BlockBody::PageInfo(value)));
        }
        if let Some(Single { form, value }) = self.scene_info {
            made(form.block(BlockBody::SceneInfo(value)));
        }
        for Single { form, value } in self.trees.into_values() {
            made(form.block(BlockBody::SceneTree(value)));
        }
        if let Some(Single { form, value }) = self.text {
            let (text, ordered) = value.into_text();
            text_ordered = ordered;
            made(form.block(BlockBody::RootText(text)));
        }
        for Single { form, value } in self.nodes.into_values() {
            made(form.block(BlockBody::TreeNode(value)));
        }
        scene_blocks(items, &mut blocks);
        blocks.extend(
            self.unknown
                .into_iter()
                .map(|block| (Arc::new(block), None)),
        );
        (blocks, text_ordered)
    }

    /// the page the model writes, and whether its typed text was put in reading order
    fn into_page(self) -> (BlocksPage, bool) {
        let header = self.header;
        let trailing = self.trailing.clone();
        let (blocks, text_ordered) = self.into_blocks();
        let mut blocks: Vec<Block> = blocks
            .into_iter()
            .map(|(block, _)| Arc::unwrap_or_clone(block))
            .collect();
        sort_blocks(&mut blocks);
        (
            BlocksPage {
                header,
                blocks,
                trailing,
            },
            text_ordered,
        )
    }
}

const fn erased_item<V>(
    start: CrdtId,
    left: CrdtId,
    right: CrdtId,
    length: u32,
) -> SequenceItem<V> {
    SequenceItem {
        item_id: start,
        left_id: left,
        right_id: right,
        deleted_length: length,
        value: None,
    }
}

const fn erased_scene_item<V>(
    parent_id: CrdtId,
    start: CrdtId,
    left: CrdtId,
    right: CrdtId,
    length: u32,
) -> SceneItem<V> {
    SceneItem {
        parent_id,
        item: erased_item(start, left, right, length),
    }
}

/// a run of consecutive ids being gathered for writing
struct Pending<W> {
    start: CrdtId,
    last: CrdtId,
    left: CrdtId,
    right: CrdtId,
    length: u32,
    written: W,
}

impl<W: PartialEq> Pending<W> {
    const fn start(id: CrdtId, left: CrdtId, right: CrdtId, written: W) -> Self {
        Self {
            start: id,
            last: id,
            left,
            right,
            length: 1,
            written,
        }
    }

    /// add the next element if it continues the run
    fn extend(&mut self, id: CrdtId, left: CrdtId, right: CrdtId, written: &W) -> bool {
        let follows = id.author == self.last.author
            && Some(id.counter) == self.last.counter.checked_add(1)
            && self.right == id
            && left == self.last
            && *written == self.written;
        if follows {
            self.last = id;
            self.right = right;
            self.length = self.length.saturating_add(1);
        }
        follows
    }
}

/// add the blocks of every node's sequence to `out`
fn scene_blocks(
    items: &BTreeMap<(IdKey, IdKey), SceneElement>,
    out: &mut Vec<(Arc<Block>, Option<Bytes>)>,
) {
    let mut pending: Option<(CrdtId, Pending<(u8, Form)>)> = None;
    let flush = |pending: Option<(CrdtId, Pending<(u8, Form)>)>,
                 out: &mut Vec<(Arc<Block>, Option<Bytes>)>| {
        if let Some((parent, run)) = pending {
            let (block_type, form) = run.written;
            let (start, left, right, length) = (run.start, run.left, run.right, run.length);
            let body = match block_type {
                0x03 => BlockBody::Highlight(erased_scene_item(parent, start, left, right, length)),
                0x04 => BlockBody::Group(erased_scene_item(parent, start, left, right, length)),
                0x05 => BlockBody::Stroke(erased_scene_item(parent, start, left, right, length)),
                0x06 => BlockBody::Text(erased_scene_item(parent, start, left, right, length)),
                _ => BlockBody::Tombstone(erased_scene_item(parent, start, left, right, length)),
            };
            out.push((Arc::new(form.block(body)), None));
        }
    };
    for (&(parent, id), element) in items {
        let (parent, id) = (parent.id(), id.id());
        match &element.state {
            State::Erased(written) => {
                let (left, right) = (element.left.id, element.right.id);
                let continues = pending.as_mut().is_some_and(|(open, run)| {
                    *open == parent && run.extend(id, left, right, written)
                });
                if !continues {
                    flush(pending.take(), out);
                    pending = Some((parent, Pending::start(id, left, right, written.clone())));
                }
            }
            State::Live(held) | State::Kept(held) => {
                flush(pending.take(), out);
                out.push((Arc::clone(&held.block), held.read.clone()));
            }
        }
    }
    flush(pending, out);
}

/// put `written` in the order the sides that list exactly these items agree on, if any, and
/// say whether there was one
// a tablet lists neither the items nor the styles of typed text by id
fn keep_order<T, K: Copy + Ord + std::hash::Hash>(
    written: &mut [T],
    orders: Vec<Vec<K>>,
    id_of: impl Fn(&T) -> K,
) -> bool {
    let mut ids: Vec<K> = written.iter().map(&id_of).collect();
    ids.sort_unstable();
    let mut held = orders.into_iter().filter(|order| {
        order.len() == ids.len() && {
            let mut sorted = order.clone();
            sorted.sort_unstable();
            sorted == ids
        }
    });
    if let Some(order) = held.next()
        && held.all(|other| other == order)
    {
        let mut place = HashMap::with_capacity(order.len());
        for (index, id) in order.into_iter().enumerate() {
            place.entry(id).or_insert(index);
        }
        written.sort_by_cached_key(|one| place.get(&id_of(one)).copied());
        true
    } else {
        false
    }
}

/// a run of typed text as written, either characters or erased
#[derive(Debug, PartialEq)]
enum TextWritten {
    Chars(u8),
    Erased,
}

impl TextModel {
    /// the text block, and whether its runs were put in reading order
    fn into_text(self) -> (RootText, bool) {
        let mut items = Vec::new();
        let mut pending: Option<(Pending<TextWritten>, String)> = None;
        let flush = |pending: Option<(Pending<TextWritten>, String)>,
                     items: &mut Vec<SequenceItem<TextRun>>| {
            if let Some((run, text)) = pending {
                let mut item = erased_item(run.start, run.left, run.right, run.length);
                if let TextWritten::Chars(is_ascii) = run.written {
                    item.deleted_length = 0;
                    item.value = Some(TextRun {
                        text: WireString { text, is_ascii },
                        format: None,
                    });
                }
                items.push(item);
            }
        };
        for (id, element) in self.chars {
            let id = id.id();
            let (left, right) = (element.left.id, element.right.id);
            let (written, character) = match element.state {
                State::Live(TextLive::Char {
                    character,
                    is_ascii,
                }) => (TextWritten::Chars(is_ascii), Some(character)),
                State::Erased(()) => (TextWritten::Erased, None),
                State::Live(TextLive::Kept(item)) | State::Kept(item) => {
                    flush(pending.take(), &mut items);
                    items.push(item);
                    continue;
                }
            };
            let continues = pending.as_mut().is_some_and(|(run, text)| {
                let follows = run.extend(id, left, right, &written);
                if follows {
                    text.extend(character);
                }
                follows
            });
            if !continues {
                flush(pending.take(), &mut items);
                pending = Some((
                    Pending::start(id, left, right, written),
                    character.into_iter().collect(),
                ));
            }
        }
        flush(pending, &mut items);
        state_run_rights(&mut items);
        // a side's order is kept only for exactly its items, ids and lengths both, and the
        // runs are otherwise written as the text reads, as a tablet lists them
        let ordered = if !keep_order(&mut items, self.orders, |item| {
            (item.item_id, text_item_span(item))
        }) && let Some(read) = text_items_in_reading_order(&items)
        {
            items = read;
            true
        } else {
            false
        };
        // the first tablet page read with styles lists them highest character first
        let mut styles: Vec<TextStyle> = self
            .styles
            .into_iter()
            .rev()
            .map(|(char_id, style)| TextStyle {
                char_id: char_id.id(),
                style,
            })
            .collect();
        let _ = keep_order(&mut styles, self.style_orders, |style| style.char_id);
        let (pos_x, pos_y) = self.pos;
        let text = RootText {
            block_id: self.block_id,
            items,
            styles,
            pos_x: f64::from_bits(pos_x),
            pos_y: f64::from_bits(pos_y),
            width: f32::from_bits(self.width),
            stamped_width: self.stamped_width.map(|stamped| LwwValue {
                timestamp: stamped.timestamp,
                value: f32::from_bits(stamped.value),
            }),
        };
        (text, ordered)
    }
}

/// the type byte of an author table block
const AUTHOR_IDS: u8 = 0x09;

fn author_rows(page: &BlocksPage) -> Vec<(u16, crate::entities::InstallId)> {
    page.blocks
        .iter()
        .filter_map(|block| match &block.body {
            BlockBody::AuthorIds(rows) => Some(rows),
            _ => None,
        })
        .flatten()
        .map(|row| (row.author, row.install()))
        .collect()
}

/// rewrite the ids and author table rows of the slots `renames` moves
// refused where the page keeps ids as bytes, which would go on naming the old slot
fn renumber(page: &mut BlocksPage, renames: &BTreeMap<u16, u16>) -> Result<(), AuthorError> {
    let Some(author) = renames.keys().next().copied() else {
        return Ok(());
    };
    if holds_unread_ids(page) {
        return Err(AuthorError::Unmovable { author });
    }
    visit_ids(page, &mut |id| {
        if let Some(moved) = renames.get(&u16::from(id.author)) {
            id.author = u8::try_from(*moved).unwrap_or(id.author);
        }
    });
    for block in &mut page.blocks {
        if let BlockBody::AuthorIds(rows) = &mut block.body {
            for row in rows {
                row.author = renames.get(&row.author).copied().unwrap_or(row.author);
            }
        }
    }
    Ok(())
}

/// whether `next` goes on from `item` as one run of typed text, both [stating the right
/// neighbor of their run](state_run_rights), which a merge may write as one item or as parts
fn goes_on_into(item: &SequenceItem<TextRun>, next: &SequenceItem<TextRun>) -> bool {
    let span = text_item_span(item);
    let alike = match (&item.value, &next.value) {
        (Some(one), Some(other)) => {
            item.deleted_length == 0
                && next.deleted_length == 0
                && one.format.is_none()
                && other.format.is_none()
                && one.text.is_ascii == other.text.is_ascii
        }
        (None, None) => {
            item.deleted_length > 0
                && next.deleted_length > 0
                && item
                    .deleted_length
                    .checked_add(next.deleted_length)
                    .is_some()
        }
        _ => false,
    };
    alike
        && span > 0
        && next.item_id == offset_id(item.item_id, span)
        && item.right_id == next.right_id
        && next.left_id == offset_id(item.item_id, span.saturating_sub(1))
}

/// make `next`, which [goes on](goes_on_into) from `item`, part of it
fn join(item: &mut SequenceItem<TextRun>, next: &SequenceItem<TextRun>) {
    item.right_id = next.right_id;
    match (&mut item.value, &next.value) {
        (Some(run), Some(more)) => run.text.text.push_str(&more.text.text),
        _ => item.deleted_length = item.deleted_length.saturating_add(next.deleted_length),
    }
}

/// blocks as they are written, to compare two sets of them whatever their order
#[derive(Default)]
struct Written {
    bytes: Writer,
    blocks: Vec<Range<usize>>,
    /// the blocks taken as the bytes they were read from, which write back to them
    read: Vec<Bytes>,
}

impl Written {
    // the author table and the order of typed text are not the model's to keep, nor which of
    // two readings of a run's right neighbor a part states, nor whether a run is cut in parts
    fn add(&mut self, block: &Block, read: Option<&Bytes>) {
        let start = self.bytes.out.len();
        match (&block.body, read) {
            (BlockBody::AuthorIds(_), _) => return,
            (BlockBody::RootText(text), _) => {
                let mut items: Vec<&SequenceItem<TextRun>> = text.items.iter().collect();
                items.sort_by_key(|item| item.item_id.key());
                let mut items: Vec<SequenceItem<TextRun>> = items.into_iter().cloned().collect();
                state_run_rights(&mut items);
                let mut joined: Vec<SequenceItem<TextRun>> = Vec::with_capacity(items.len());
                for item in items {
                    match joined.last_mut() {
                        Some(last) if goes_on_into(last, &item) => join(last, &item),
                        _ => joined.push(item),
                    }
                }
                let mut styles = text.styles.clone();
                styles.sort_by_key(|style| style.char_id.key());
                let sorted = Form::of(block).block(BlockBody::RootText(RootText {
                    items: joined,
                    styles,
                    ..*text
                }));
                write_block(&mut self.bytes, &sorted);
            }
            (_, Some(read)) => {
                self.read.push(read.clone());
                return;
            }
            (_, None) => write_block(&mut self.bytes, block),
        }
        self.blocks.push(start..self.bytes.out.len());
    }

    fn sorted(&self) -> Vec<&[u8]> {
        let mut out: Vec<&[u8]> = self
            .blocks
            .iter()
            .filter_map(|range| self.bytes.out.get(range.clone()))
            .chain(self.read.iter().map(|read| &read[..]))
            .collect();
        out.sort_unstable();
        out
    }
}

/// a side as a [`Model`], refused unless writing it back gives the same blocks
fn model_of(side: ReadSide, which: MergeSide) -> Result<Model, MergeError> {
    let mut read = Written::default();
    let unread =
        |block: &&Block| side.reads.is_none() || matches!(block.body, BlockBody::RootText(_));
    read.bytes.out.reserve(
        side.page
            .blocks
            .iter()
            .filter(unread)
            .map(written_size)
            .sum(),
    );
    let reads = side.reads.iter().flatten().map(Some);
    for (block, bytes) in side
        .page
        .blocks
        .iter()
        .zip(reads.chain(std::iter::repeat(None)))
    {
        read.add(block, bytes);
    }
    let model = Model::of(side).map_err(|Unrepresentable| MergeError::Unrepresentable(which))?;
    let mut rebuilt = Written::default();
    rebuilt.bytes.out.reserve(read.bytes.out.len());
    for (block, bytes) in model.blocks() {
        rebuilt.add(&block, bytes.as_ref());
    }
    if rebuilt.sorted() == read.sorted() {
        Ok(model)
    } else {
        Err(MergeError::Unrepresentable(which))
    }
}

/// merge two copies of a version 6 page, as [`Page::merge`](super::Page::merge) does
#[cfg(any(test, fuzzing))]
pub(crate) fn merge_pages(ours: &[u8], theirs: &[u8]) -> Result<BlocksPage, MergeError> {
    merge_read(
        ReadSide::read_written(Bytes::copy_from_slice(ours), MergeSide::Ours)?,
        ReadSide::read_written(Bytes::copy_from_slice(theirs), MergeSide::Theirs)?,
    )
}

/// our copy merged into the account's, moving our authors to the slots the account gives them
#[cfg(feature = "client")]
pub(crate) fn merge_into_blocks(
    mut ours: ReadSide,
    theirs: ReadSide,
) -> Result<BlocksPage, MergeError> {
    ours.yield_to(theirs.page()).map_err(MergeError::Authors)?;
    merge_read(ours, theirs)
}

/// our bytes, which this crate wrote, merged into the account's, as [`merge_into_blocks`] merges
/// them
// both sides are read checked, even when this crate wrote the account's: the merged page is
// merged again with a checked read of the tablet's bytes, so a tablet stroke that does not write
// back must stay raw bytes here too
#[cfg(feature = "library")]
pub(crate) fn merge_bytes_into(ours: Bytes, theirs: Bytes) -> Result<BlocksPage, MergeError> {
    merge_into_blocks(
        ReadSide::read(ours, MergeSide::Ours)?,
        ReadSide::read(theirs, MergeSide::Theirs)?,
    )
}

/// merge two pages that each write back to the bytes they were read from
pub(crate) fn merge_read(ours: ReadSide, theirs: ReadSide) -> Result<BlocksPage, MergeError> {
    let (merged, text_ordered) = merge_scenes(ours, theirs)?;
    merged
        .check_resolves(text_ordered)
        .map_err(MergeError::Unresolved)?;
    Ok(merged)
}

/// merge two pages, without resolving the merge, and say whether the typed text was put in
/// reading order
fn merge_scenes(
    mut first: ReadSide,
    mut second: ReadSide,
) -> Result<(BlocksPage, bool), MergeError> {
    let mut used = used_slots(first.page());
    used.extend(used_slots(second.page()));
    let plan = plan_authors(
        &author_rows(first.page()),
        &author_rows(second.page()),
        &used,
        u16::from(u8::MAX),
    )
    .map_err(MergeError::Authors)?;
    if !plan.ours.is_empty() {
        renumber(first.page_mut(), &plan.ours).map_err(MergeError::Authors)?;
    }
    if !plan.theirs.is_empty() {
        renumber(second.page_mut(), &plan.theirs).map_err(MergeError::Authors)?;
    }
    let merged = model_of(first, MergeSide::Ours)?.merge(model_of(second, MergeSide::Theirs)?)?;
    Ok(merged.into_page())
}

/// the slots a page's authors move to so that they agree with `settled`
#[cfg(any(feature = "client", test))]
fn yield_moves(page: &BlocksPage, settled: &BlocksPage) -> BTreeMap<u16, u16> {
    crate::crdt::plan_yield(
        &author_rows(page),
        &author_rows(settled),
        &used_slots(page),
        &used_slots(settled),
        u16::from(u8::MAX),
    )
    .unwrap_or_default()
}
