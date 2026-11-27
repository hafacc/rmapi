//! resolving a version 6 page into what it shows

use super::model::order::{SortLink, toposort};
use super::v6::{
    BlockBody, BlocksPage, CrdtId, IdKey, LwwValue, ParagraphStyle, RootText, SequenceItem, Stroke,
    TextRun, UnparsedItem, WireHighlight, whole_size,
};
use std::cmp::Reverse;
use std::collections::{BTreeMap, BTreeSet, HashMap, HashSet};
use std::error::Error as StdError;
use std::fmt::{self, Display, Formatter};
use std::ops::Range;

/// a page's resolved contents
#[derive(Debug, Clone, PartialEq)]
#[non_exhaustive]
pub struct Scene<'page> {
    /// the scene tree's root node, whose items are the page's layers
    pub root: SceneNode<'page>,
    /// the typed text, if any
    pub text: Option<SceneText>,
    /// the selected layer, if set
    pub current_layer: Option<CrdtId>,
    /// whether the template is shown, if set
    pub background_visible: Option<bool>,
    /// whether the underlying document is shown, if set
    pub root_document_visible: Option<bool>,
    /// the page size in device pixels, if set
    pub paper_size: Option<(u32, u32)>,
}

impl<'page> Scene<'page> {
    /// the page's layers, in order
    pub fn layers(&self) -> impl Iterator<Item = &SceneNode<'page>> {
        self.root.items.iter().filter_map(|item| match item {
            NodeItem::Node(layer) => Some(layer),
            _ => None,
        })
    }

    /// every stroke in drawing order, including those in nested layers
    pub fn strokes(&self) -> impl Iterator<Item = (CrdtId, &'page Stroke)> {
        Strokes {
            open: vec![self.root.items.iter()],
        }
    }
}

/// the strokes under a node, with the items left to visit of each node on the way down
struct Strokes<'scene, 'page> {
    open: Vec<std::slice::Iter<'scene, NodeItem<'page>>>,
}

impl<'page> Iterator for Strokes<'_, 'page> {
    type Item = (CrdtId, &'page Stroke);

    fn next(&mut self) -> Option<Self::Item> {
        loop {
            match self.open.last_mut()?.next() {
                Some(NodeItem::Node(node)) => self.open.push(node.items.iter()),
                Some(NodeItem::Stroke { id, stroke }) => return Some((*id, *stroke)),
                Some(NodeItem::Highlight { .. } | NodeItem::Text { .. }) => {}
                None => {
                    self.open.pop();
                }
            }
        }
    }
}

/// a node of the scene tree, either a layer or a group within one
#[derive(Debug, Clone, PartialEq)]
#[non_exhaustive]
pub struct SceneNode<'page> {
    /// the node's id
    pub id: CrdtId,
    /// the name, if set
    pub label: Option<&'page str>,
    /// whether it is shown, if set
    pub visible: Option<bool>,
    /// the items it holds, in order
    pub items: Vec<NodeItem<'page>>,
}

/// an item in a node
#[derive(Debug, Clone, PartialEq)]
#[non_exhaustive]
pub enum NodeItem<'page> {
    /// a nested node
    Node(SceneNode<'page>),
    /// a stroke
    Stroke {
        /// the item's id
        id: CrdtId,
        /// the stroke
        stroke: &'page Stroke,
    },
    /// a highlight
    Highlight {
        /// the item's id
        id: CrdtId,
        /// the highlight
        highlight: &'page WireHighlight,
    },
    /// a text item with an undecoded value
    Text {
        /// the item's id
        id: CrdtId,
        /// the value
        value: &'page UnparsedItem,
    },
}

/// a page's typed text
#[derive(Debug, Clone, PartialEq)]
#[non_exhaustive]
pub struct SceneText {
    /// the paragraphs, in order
    pub paragraphs: Vec<Paragraph>,
    /// the text box's left edge
    pub x: f64,
    /// the text box's top edge
    pub y: f64,
    /// the text box's width
    pub width: f32,
}

/// a paragraph of typed text
#[derive(Debug, Clone, PartialEq, Eq)]
#[non_exhaustive]
pub struct Paragraph {
    /// the newline that starts it, or [`CrdtId::END`] for the first paragraph
    pub start: CrdtId,
    /// its text, without the newline
    pub text: String,
    /// inline format codes, each with the number of characters of `text` before it
    pub formats: Vec<(usize, u32)>,
    /// its style, if set
    pub style: Option<ParagraphStyle>,
}

/// the sequence a [`ResolveError`] is in
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum Sequence {
    /// the items of a scene tree node
    Node(CrdtId),
    /// the characters of the typed text
    Text,
}

impl Display for Sequence {
    fn fmt(&self, formatter: &mut Formatter<'_>) -> fmt::Result {
        match self {
            Self::Node(id) => write!(formatter, "node {id}"),
            Self::Text => formatter.write_str("the typed text"),
        }
    }
}

/// why a page could not be resolved
#[derive(Debug, Clone, PartialEq, Eq)]
#[non_exhaustive]
pub enum ResolveError {
    /// an item names a neighbor that is not in its sequence
    MissingNeighbor {
        /// the sequence
        sequence: Sequence,
        /// the item
        item: CrdtId,
        /// the neighbor it names
        neighbor: CrdtId,
    },
    /// two items in one sequence have the same id
    DuplicateItem {
        /// the sequence
        sequence: Sequence,
        /// the id
        item: CrdtId,
    },
    /// the items' neighbors contradict each other
    Cycle {
        /// the sequence
        sequence: Sequence,
    },
    /// a node contains itself
    NestedCycle {
        /// the node
        node: CrdtId,
    },
    /// two shown items place one node
    NodePlacedTwice {
        /// the node
        node: CrdtId,
    },
    /// a node is nested more than [`MAX_NESTING`] deep
    NestedTooDeep {
        /// the node
        node: CrdtId,
    },
    /// the typed text shows more than [`MAX_TEXT_CHARS`] characters
    TextTooLong,
}

impl Display for ResolveError {
    fn fmt(&self, formatter: &mut Formatter<'_>) -> fmt::Result {
        match self {
            Self::MissingNeighbor {
                sequence,
                item,
                neighbor,
            } => write!(
                formatter,
                "item {item} in {sequence} names {neighbor}, which is not there"
            ),
            Self::DuplicateItem { sequence, item } => {
                write!(formatter, "{sequence} has item {item} twice")
            }
            Self::Cycle { sequence } => {
                write!(formatter, "the order of {sequence} contradicts itself")
            }
            Self::NestedCycle { node } => write!(formatter, "node {node} contains itself"),
            Self::NodePlacedTwice { node } => write!(formatter, "node {node} is placed twice"),
            Self::NestedTooDeep { node } => {
                write!(formatter, "node {node} is nested too deep")
            }
            Self::TextTooLong => write!(
                formatter,
                "the typed text shows more than {MAX_TEXT_CHARS} characters"
            ),
        }
    }
}

impl StdError for ResolveError {}

/// the deepest a node may be nested under the root, where a layer is 1 deep
pub const MAX_NESTING: usize = 64;

/// the most blocks a page may hold
pub const MAX_BLOCKS: usize = 1 << 18;

/// the most characters a page's typed text may show
pub const MAX_TEXT_CHARS: usize = 1 << 18;

/// the nodes placed so far in a walk down from the root
#[derive(Debug, Default)]
pub(crate) struct Placed {
    /// the nodes from the root to the one being walked
    path: Vec<CrdtId>,
    seen: HashSet<CrdtId>,
}

impl Placed {
    /// step into `node`, which an item of the last node entered places
    pub(crate) fn enter(&mut self, node: CrdtId) -> Result<(), ResolveError> {
        if self.path.contains(&node) {
            Err(ResolveError::NestedCycle { node })
        } else if !self.seen.insert(node) {
            Err(ResolveError::NodePlacedTwice { node })
        } else if self.path.len() > MAX_NESTING {
            Err(ResolveError::NestedTooDeep { node })
        } else {
            self.path.push(node);
            Ok(())
        }
    }

    /// step out of the last node entered
    pub(crate) fn leave(&mut self) {
        self.path.pop();
    }
}

/// the sort key of [`concurrent_insert_rank`], where the lowest is placed first
pub(crate) type InsertRank = (Reverse<u8>, u64);

/// the order of items inserted into one gap, higher author first and then lower counter
// matches the tablet, per rmscene's `toposort_items`
pub(crate) const fn concurrent_insert_rank(id: CrdtId) -> InsertRank {
    (Reverse(id.author), id.counter)
}

fn register_rank(timestamp: CrdtId) -> (u64, u64) {
    crate::crdt::register_rank(u64::from(timestamp.author), timestamp.counter)
}

/// whether the second of two writes to one register wins
// equal timestamps fall back to `greater` so the result ignores argument order
pub(crate) fn second_is_newer<T>(
    first: &LwwValue<T>,
    second: &LwwValue<T>,
    greater: impl FnOnce(&T, &T) -> bool,
) -> bool {
    let (challenger, holder) = (
        register_rank(second.timestamp),
        register_rank(first.timestamp),
    );
    challenger > holder || (challenger == holder && greater(&second.value, &first.value))
}

/// the winner of two writes to one register
pub(crate) fn newer<'value, T: PartialOrd>(
    first: &'value LwwValue<T>,
    second: &'value LwwValue<T>,
) -> &'value LwwValue<T> {
    if second_is_newer(first, second, |one, other| one > other) {
        second
    } else {
        first
    }
}

/// the winning value of a register written several times
fn newest<'value, T: PartialOrd + 'value>(
    writes: impl IntoIterator<Item = &'value LwwValue<T>>,
) -> Option<&'value T> {
    writes.into_iter().reduce(newer).map(|write| &write.value)
}

/// an element of a sequence, with the neighbors it was inserted between
#[derive(Debug, Clone, Copy)]
pub(crate) struct Link {
    pub(crate) id: CrdtId,
    pub(crate) left: CrdtId,
    pub(crate) right: CrdtId,
}

/// the positions of `links` in sequence order, erased elements included
fn order(sequence: Sequence, links: &[Link]) -> Result<Vec<usize>, ResolveError> {
    let mut index = HashMap::with_capacity(links.len());
    for (position, link) in links.iter().enumerate() {
        if index.insert(link.id, position).is_some() {
            return Err(ResolveError::DuplicateItem {
                sequence,
                item: link.id,
            });
        }
    }
    let lookup = |item: CrdtId, neighbor: CrdtId| {
        if neighbor == CrdtId::END {
            Ok(None)
        } else {
            index
                .get(&neighbor)
                .copied()
                .map(Some)
                .ok_or(ResolveError::MissingNeighbor {
                    sequence,
                    item,
                    neighbor,
                })
        }
    };
    let sortable = links
        .iter()
        .map(|link| {
            Ok(SortLink {
                id: link.id,
                left: lookup(link.id, link.left)?,
                right: lookup(link.id, link.right)?,
            })
        })
        .collect::<Result<Vec<_>, ResolveError>>()?;
    let (placed, _) = toposort(sequence, &sortable)?;
    Ok(placed.into_iter().map(|(position, ..)| position).collect())
}

/// a sequence item as stored, taking consecutive ids from `id`
// an erased item takes `deleted_length` ids, any of which a later item may name
#[derive(Debug, Clone)]
struct Run<T> {
    id: CrdtId,
    left: CrdtId,
    right: CrdtId,
    elements: Elements<T>,
}

#[derive(Debug, Clone)]
enum Elements<T> {
    Live(Vec<T>),
    Erased(u32),
}

impl<T> Run<T> {
    fn new<'value, V>(
        item: &'value SequenceItem<V>,
        live: impl FnOnce(&'value V) -> Vec<T>,
    ) -> Self {
        let elements = match &item.value {
            Some(value) if item.deleted_length == 0 => Elements::Live(live(value)),
            _ => Elements::Erased(item.deleted_length.max(1)),
        };
        Self {
            id: item.item_id,
            left: item.left_id,
            right: item.right_id,
            elements,
        }
    }
}

pub(crate) const fn offset_id(start: CrdtId, offset: u64) -> CrdtId {
    CrdtId::new(start.author, start.counter.saturating_add(offset))
}

/// refuse two runs that claim one id, each given as its first id and length
pub(crate) fn check_overlaps(
    sequence: Sequence,
    spans: impl IntoIterator<Item = (CrdtId, u64)>,
) -> Result<(), ResolveError> {
    let mut spans: Vec<(CrdtId, u64)> = spans
        .into_iter()
        .filter(|(_, length)| *length > 0)
        .collect();
    spans.sort_unstable_by_key(|(start, length)| (start.key(), *length));
    for pair in spans.windows(2) {
        let [(start, length), (next, _)] = pair else {
            continue;
        };
        if start.author == next.author && start.counter.saturating_add(*length) > next.counter {
            return Err(ResolveError::DuplicateItem {
                sequence,
                item: *next,
            });
        }
    }
    Ok(())
}

/// one element per id, with the value of each live one
// an erased run keeps only its first id and the ids a neighbor names
fn materialize<T: Copy>(
    sequence: Sequence,
    runs: &[Run<T>],
) -> Result<(Vec<Link>, Vec<Option<T>>), ResolveError> {
    check_overlaps(
        sequence,
        runs.iter().map(|run| {
            let length = match &run.elements {
                Elements::Live(elements) => u64::try_from(elements.len()).unwrap_or(u64::MAX),
                Elements::Erased(length) => u64::from(*length),
            };
            (run.id, length)
        }),
    )?;
    let named: BTreeSet<IdKey> = runs
        .iter()
        .flat_map(|run| [run.left.key(), run.right.key()])
        .collect();
    let mut links = Vec::new();
    let mut values = Vec::new();
    for run in runs {
        let offsets: Vec<(u64, Option<T>)> = match &run.elements {
            Elements::Live(elements) => (0..).zip(elements.iter().copied().map(Some)).collect(),
            Elements::Erased(length) => std::iter::once(0)
                .chain(
                    named
                        .range(
                            offset_id(run.id, 1).key()..offset_id(run.id, u64::from(*length)).key(),
                        )
                        .map(|key| key.id().counter.saturating_sub(run.id.counter)),
                )
                .map(|offset| (offset, None))
                .collect(),
        };
        let mut previous = None;
        let mut rest = offsets.iter().peekable();
        while let Some((offset, value)) = rest.next() {
            links.push(Link {
                id: offset_id(run.id, *offset),
                left: previous.map_or(run.left, |before| offset_id(run.id, before)),
                right: rest
                    .peek()
                    .map_or(run.right, |(next, _)| offset_id(run.id, *next)),
            });
            values.push(*value);
            previous = Some(*offset);
        }
    }
    Ok((links, values))
}

/// the number of ids a text item takes
pub(crate) fn text_item_span(item: &SequenceItem<TextRun>) -> u64 {
    match &item.value {
        Some(run) if item.deleted_length == 0 => match run.format {
            Some(_) => 1,
            None => u64::try_from(run.text.text.chars().count()).unwrap_or(u64::MAX),
        },
        _ => u64::from(item.deleted_length.max(1)),
    }
}

/// a run of typed text, as reading order and right neighbors see it
#[derive(Debug, Clone, Copy)]
pub(crate) struct RunShape {
    pub(crate) id: CrdtId,
    /// the number of ids it takes
    pub(crate) span: u64,
    pub(crate) left: CrdtId,
    pub(crate) right: CrdtId,
    /// whether it is erased but keeps its value, which is never cut
    pub(crate) uncut: bool,
}

impl RunShape {
    pub(crate) fn of(item: &SequenceItem<TextRun>) -> Self {
        Self {
            id: item.item_id,
            span: text_item_span(item),
            left: item.left_id,
            right: item.right_id,
            uncut: item.deleted_length > 0 && item.value.is_some(),
        }
    }
}

/// the parts `runs` are read in, each a run's index and the offsets of its ids, from
/// `visits`, which gives in reading order each run's index with the first and last offset of
/// elements of it read in a row, or `None` if the runs do not read in parts
///
/// A run read in parts, others between them, is cut where each part starts, except one that is
/// never cut, which is written whole where it is first read.
pub(crate) fn reading_parts(
    runs: &[RunShape],
    visits: impl IntoIterator<Item = (usize, u64, u64)>,
) -> Option<Vec<(usize, Range<u64>)>> {
    let mut last_read: Vec<Option<u64>> = vec![None; runs.len()];
    let mut unread = runs.len();
    let mut starts: Vec<(usize, u64)> = Vec::with_capacity(runs.len());
    let mut previous = None;
    for (index, first, last) in visits {
        let run = runs.get(index)?;
        let read = last_read.get_mut(index)?;
        match *read {
            None if first != 0 => return None,
            None => {
                unread = unread.saturating_sub(1);
                starts.push((index, 0));
            }
            Some(before) if before >= first => return None,
            Some(_) if previous == Some(index) || run.uncut => {}
            Some(_) => starts.push((index, first)),
        }
        *read = Some(last);
        previous = Some(index);
    }
    if unread > 0 {
        return None;
    }
    let mut next_start: Vec<Option<u64>> = vec![None; runs.len()];
    let mut parts = Vec::with_capacity(starts.len());
    for (index, start) in starts.into_iter().rev() {
        let span = runs.get(index)?.span;
        let end = next_start.get_mut(index)?.replace(start).unwrap_or(span);
        parts.push((index, start..end));
    }
    parts.reverse();
    Some(parts)
}

/// the right neighbor each of `runs` is written with, as a tablet writes it: one that states
/// its own next id, where the run at that id goes on from it, states the right neighbor of the
/// run they make
pub(crate) fn run_rights(runs: &[RunShape]) -> Vec<CrdtId> {
    let lefts: HashMap<IdKey, CrdtId> = runs.iter().map(|run| (run.id.key(), run.left)).collect();
    let mut order: Vec<(IdKey, usize)> = runs
        .iter()
        .enumerate()
        .map(|(index, run)| (run.id.key(), index))
        .collect();
    order.sort_unstable_by_key(|(key, _)| Reverse(*key));
    let mut run_rights: HashMap<IdKey, CrdtId> = HashMap::with_capacity(runs.len());
    let mut rights: Vec<CrdtId> = runs.iter().map(|run| run.right).collect();
    for (key, index) in order {
        let Some(run) = runs.get(index) else {
            continue;
        };
        let next = offset_id(run.id, run.span);
        let goes_on = run.right == next
            && lefts.get(&next.key()) == Some(&offset_id(run.id, run.span.saturating_sub(1)));
        let right = match run_rights.get(&next.key()) {
            Some(right) if goes_on => *right,
            _ => run.right,
        };
        run_rights.insert(key, right);
        if let Some(slot) = rights.get_mut(index) {
            *slot = right;
        }
    }
    rights
}

/// have each of `items` state the right neighbor [`run_rights`] gives it
pub(crate) fn state_run_rights(items: &mut [SequenceItem<TextRun>]) {
    let shapes: Vec<RunShape> = items.iter().map(RunShape::of).collect();
    for (item, right) in items.iter_mut().zip(run_rights(&shapes)) {
        item.right_id = right;
    }
}

/// `items`, the runs of one typed text, in reading order, as a tablet lists them, or `None`
/// if they do not give one
///
/// A run that the text reads in parts, others typed between them, is written as those parts,
/// each after the first naming the id it follows as its left neighbor and each naming the
/// run's right neighbor as its right, as a tablet writes them. An erased run that keeps its
/// value is not cut.
pub(crate) fn text_items_in_reading_order(
    items: &[SequenceItem<TextRun>],
) -> Option<Vec<SequenceItem<TextRun>>> {
    let (links, _) = materialize(Sequence::Text, &text_runs_of(items)).ok()?;
    let positions = order(Sequence::Text, &links).ok()?;
    let owners: BTreeMap<IdKey, usize> = items
        .iter()
        .enumerate()
        .map(|(index, item)| (item.item_id.key(), index))
        .collect();
    let mut visits = Vec::with_capacity(positions.len());
    for position in positions {
        let id = links.get(position)?.id;
        let (first, index) = owners.range(..=id.key()).next_back()?;
        let first = first.id();
        let offset = (first.author == id.author)
            .then(|| id.counter.checked_sub(first.counter))
            .flatten()?;
        visits.push((*index, offset, offset));
    }
    let shapes: Vec<RunShape> = items.iter().map(RunShape::of).collect();
    let parts = reading_parts(&shapes, visits)?;
    Some(text_item_parts(items, &shapes, &parts))
}

/// the parts `parts` of `items`
fn text_item_parts(
    items: &[SequenceItem<TextRun>],
    shapes: &[RunShape],
    parts: &[(usize, Range<u64>)],
) -> Vec<SequenceItem<TextRun>> {
    // each cut's byte in its item's text, found in one walk of the item
    let mut cuts: Vec<Vec<u64>> = vec![Vec::new(); items.len()];
    for (index, ids) in parts {
        if let Some(cut) = cuts.get_mut(*index) {
            cut.extend([ids.start, ids.end]);
        }
    }
    let mut bytes: Vec<Vec<(u64, usize)>> = Vec::with_capacity(items.len());
    for (item, mut cut) in items.iter().zip(cuts) {
        cut.sort_unstable();
        cut.dedup();
        let mut found = Vec::new();
        if let Some(run) = &item.value
            && cut.len() > 2
        {
            let text = &run.text.text;
            let mut offsets = (0u64..).zip(text.char_indices().map(|(byte, _)| byte));
            for wanted in cut {
                let byte = offsets
                    .by_ref()
                    .find(|(offset, _)| *offset == wanted)
                    .map_or(text.len(), |(_, byte)| byte);
                found.push((wanted, byte));
            }
        }
        bytes.push(found);
    }
    parts
        .iter()
        .filter_map(|(index, ids)| {
            let item = items.get(*index)?;
            let span = shapes.get(*index)?.span;
            Some(if ids.start == 0 && ids.end >= span {
                item.clone()
            } else {
                let found = bytes.get(*index)?;
                let byte = |offset: u64, text: &str| {
                    found
                        .binary_search_by_key(&offset, |(at, _)| *at)
                        .ok()
                        .and_then(|at| found.get(at))
                        .map_or(text.len(), |(_, byte)| *byte)
                };
                text_item_part(item, ids.clone(), |text| {
                    text.get(byte(ids.start, text)..byte(ids.end, text))
                        .unwrap_or_default()
                        .to_owned()
                })
            })
        })
        .collect()
}

/// the ids `ids` of `item`, with `cut` giving the text of a part of a live run from its text
fn text_item_part(
    item: &SequenceItem<TextRun>,
    ids: Range<u64>,
    cut: impl FnOnce(&str) -> String,
) -> SequenceItem<TextRun> {
    let live = item.deleted_length == 0;
    let value = item.value.as_ref().map(|run| TextRun {
        text: if live && run.format.is_none() {
            super::v6::WireString {
                text: cut(&run.text.text),
                is_ascii: run.text.is_ascii,
            }
        } else {
            run.text.clone()
        },
        format: run.format,
    });
    SequenceItem {
        item_id: offset_id(item.item_id, ids.start),
        left_id: match ids.start.checked_sub(1) {
            Some(before) => offset_id(item.item_id, before),
            None => item.left_id,
        },
        right_id: item.right_id,
        deleted_length: if live {
            0
        } else {
            u32::try_from(ids.end.saturating_sub(ids.start)).unwrap_or(u32::MAX)
        },
        value,
    }
}

/// the value of a live item in a node's sequence
#[derive(Debug, Clone, Copy)]
enum Value<'page> {
    Node(CrdtId),
    Stroke(&'page Stroke),
    Highlight(&'page WireHighlight),
    Text(&'page UnparsedItem),
}

/// a page's blocks, gathered by what they describe
#[derive(Default)]
struct Gathered<'page> {
    sequences: HashMap<CrdtId, Vec<Run<Value<'page>>>>,
    labels: HashMap<CrdtId, Vec<LwwValue<&'page str>>>,
    visibility: HashMap<CrdtId, Vec<LwwValue<bool>>>,
    texts: Vec<&'page RootText>,
    current_layer: Vec<LwwValue<IdKey>>,
    background_visible: Vec<LwwValue<bool>>,
    root_document_visible: Vec<LwwValue<bool>>,
    paper_size: Vec<LwwValue<(f64, f64)>>,
}

impl<'page> Gathered<'page> {
    fn new(page: &'page BlocksPage) -> Self {
        let mut gathered = Gathered::default();
        for block in &page.blocks {
            let (parent, run) = match &block.body {
                BlockBody::Group(item) => (
                    item.parent_id,
                    Run::new(&item.item, |node| vec![Value::Node(*node)]),
                ),
                BlockBody::Stroke(item) => (
                    item.parent_id,
                    Run::new(&item.item, |line| vec![Value::Stroke(line)]),
                ),
                BlockBody::Highlight(item) => (
                    item.parent_id,
                    Run::new(&item.item, |highlight| vec![Value::Highlight(highlight)]),
                ),
                BlockBody::Text(item) => (
                    item.parent_id,
                    Run::new(&item.item, |value| vec![Value::Text(value)]),
                ),
                BlockBody::Tombstone(item) => {
                    let mut run = Run::new(&item.item, |_| Vec::new());
                    run.elements = Elements::Erased(item.item.deleted_length.max(1));
                    (item.parent_id, run)
                }
                other => {
                    gathered.register(other);
                    continue;
                }
            };
            gathered.sequences.entry(parent).or_default().push(run);
        }
        gathered
    }

    fn register(&mut self, body: &'page BlockBody) {
        match body {
            BlockBody::TreeNode(node) => {
                self.labels.entry(node.node_id).or_default().push(LwwValue {
                    timestamp: node.label.timestamp,
                    value: node.label.value.text.as_str(),
                });
                self.visibility
                    .entry(node.node_id)
                    .or_default()
                    .push(node.visible);
            }
            BlockBody::RootText(text) => self.texts.push(text),
            BlockBody::SceneInfo(info) => {
                self.current_layer.push(info.current_layer.keyed());
                self.background_visible.extend(info.background_visible);
                self.root_document_visible
                    .extend(info.root_document_visible);
                self.paper_size.extend(info.size());
            }
            _ => {}
        }
    }

    /// a node's elements in order, with the value of each live one
    fn ordered(&self, node: CrdtId) -> Result<Vec<(CrdtId, Option<Value<'page>>)>, ResolveError> {
        let runs = self.sequences.get(&node).map_or(&[][..], Vec::as_slice);
        let (links, values) = materialize(Sequence::Node(node), runs)?;
        Ok(order(Sequence::Node(node), &links)?
            .into_iter()
            .filter_map(|position| Some((links.get(position)?.id, *values.get(position)?)))
            .collect())
    }

    // `placed` keeps this no deeper than `MAX_NESTING` calls
    fn layer(&self, id: CrdtId, placed: &mut Placed) -> Result<SceneNode<'page>, ResolveError> {
        placed.enter(id)?;
        let mut items = Vec::new();
        for (item, value) in self.ordered(id)? {
            match value {
                Some(Value::Node(node)) => items.push(NodeItem::Node(self.layer(node, placed)?)),
                Some(Value::Stroke(stroke)) => items.push(NodeItem::Stroke { id: item, stroke }),
                Some(Value::Highlight(highlight)) => items.push(NodeItem::Highlight {
                    id: item,
                    highlight,
                }),
                Some(Value::Text(value)) => items.push(NodeItem::Text { id: item, value }),
                None => {}
            }
        }
        placed.leave();
        Ok(SceneNode {
            id,
            label: self.labels.get(&id).and_then(newest).copied(),
            visible: self.visibility.get(&id).and_then(newest).copied(),
            items,
        })
    }
}

impl BlocksPage {
    /// the layers, items and typed text the page shows
    ///
    /// # Errors
    /// [`ResolveError`] if the items' neighbors do not give one order.
    pub fn resolve(&self) -> Result<Scene<'_>, ResolveError> {
        let gathered = Gathered::new(self);
        let root = gathered.layer(CrdtId::ROOT, &mut Placed::default())?;
        Ok(Scene {
            root,
            text: resolve_text(&gathered.texts)?,
            current_layer: newest(&gathered.current_layer).copied().map(IdKey::id),
            background_visible: newest(&gathered.background_visible).copied(),
            root_document_visible: newest(&gathered.root_document_visible).copied(),
            paper_size: newest(&gathered.paper_size).copied().map(whole_size),
        })
    }

    /// check that the page resolves, leaving out ordering its typed text where that was done
    pub(crate) fn check_resolves(&self, text_ordered: bool) -> Result<(), ResolveError> {
        let gathered = Gathered::new(self);
        gathered.layer(CrdtId::ROOT, &mut Placed::default())?;
        if text_ordered {
            check_text_length(&gathered.texts)
        } else {
            resolve_text(&gathered.texts).map(drop)
        }
    }

    /// the ids in a node's sequence in order, erased items included, or none for an unknown node
    ///
    /// # Errors
    /// [`ResolveError`] if the items' neighbors do not give one order.
    pub fn sequence(&self, node: CrdtId) -> Result<Vec<CrdtId>, ResolveError> {
        Ok(Gathered::new(self)
            .ordered(node)?
            .into_iter()
            .map(|(id, _)| id)
            .collect())
    }
}

#[cfg(test)]
impl BlocksPage {
    /// a sequence's elements, each with the ids of its neighbors
    pub(crate) fn links(&self, sequence: Sequence) -> Result<Vec<Link>, ResolveError> {
        let gathered = Gathered::new(self);
        let links = match sequence {
            Sequence::Node(node) => {
                let runs = gathered.sequences.get(&node).map_or(&[][..], Vec::as_slice);
                materialize(sequence, runs)?.0
            }
            Sequence::Text => materialize(sequence, &text_runs(&gathered.texts))?.0,
        };
        Ok(links)
    }
}

#[derive(Debug, Clone, Copy)]
enum Element {
    Char(char),
    Format(u32),
}

fn text_runs(texts: &[&RootText]) -> Vec<Run<Element>> {
    text_runs_of(texts.iter().flat_map(|text| &text.items))
}

fn text_runs_of<'item>(
    items: impl IntoIterator<Item = &'item SequenceItem<TextRun>>,
) -> Vec<Run<Element>> {
    items
        .into_iter()
        .map(|item| {
            Run::new(item, |run: &TextRun| match run.format {
                Some(code) => vec![Element::Format(code)],
                None => run.text.text.chars().map(Element::Char).collect(),
            })
        })
        .collect()
}

/// refuse more shown characters than [`MAX_TEXT_CHARS`]
fn check_text_length(texts: &[&RootText]) -> Result<(), ResolveError> {
    let shown: usize = texts
        .iter()
        .flat_map(|text| &text.items)
        .filter(|item| item.deleted_length == 0)
        .filter_map(|item| item.value.as_ref())
        .filter(|run| run.format.is_none())
        .map(|run| run.text.text.chars().count())
        .sum();
    if shown > MAX_TEXT_CHARS {
        Err(ResolveError::TextTooLong)
    } else {
        Ok(())
    }
}

fn resolve_text(texts: &[&RootText]) -> Result<Option<SceneText>, ResolveError> {
    let Some(placed) = texts.iter().max_by_key(|text| text.block_id.key()) else {
        return Ok(None);
    };
    check_text_length(texts)?;
    let (links, values) = materialize(Sequence::Text, &text_runs(texts))?;
    let mut styles: HashMap<CrdtId, Vec<LwwValue<u8>>> = HashMap::new();
    for style in texts.iter().flat_map(|text| &text.styles) {
        styles.entry(style.char_id).or_default().push(LwwValue {
            timestamp: style.style.timestamp,
            value: style.style.value.style.code(),
        });
    }
    let paragraph = |start: CrdtId| Paragraph {
        start,
        text: String::new(),
        formats: Vec::new(),
        style: styles
            .get(&start)
            .and_then(newest)
            .map(|code| ParagraphStyle::from_code(*code)),
    };
    let mut paragraphs = Vec::new();
    let mut current = paragraph(CrdtId::END);
    let mut characters = 0usize;
    for position in order(Sequence::Text, &links)? {
        let (Some(link), Some(value)) = (links.get(position), values.get(position)) else {
            continue;
        };
        match *value {
            Some(Element::Char('\n')) => {
                let next = paragraph(link.id);
                paragraphs.push(std::mem::replace(&mut current, next));
                characters = 0;
            }
            Some(Element::Char(character)) => {
                current.text.push(character);
                characters = characters.saturating_add(1);
            }
            Some(Element::Format(code)) => current.formats.push((characters, code)),
            None => {}
        }
    }
    paragraphs.push(current);
    Ok(Some(SceneText {
        paragraphs,
        x: placed.pos_x,
        y: placed.pos_y,
        width: placed
            .stamped_width
            .map_or(placed.width, |stamped| stamped.value),
    }))
}
