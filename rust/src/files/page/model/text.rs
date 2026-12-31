//! editing the typed text by UTF-16 offsets

use super::order::{Order, offset_id};
use super::{
    Form, Other, OtherBody, PageModel, Run, RunRecords, RunValue, TextMeta, TextState, style_value,
};
use crate::files::page::codes::InlineFormat;
use crate::files::page::editable::{PageChange, TextSnapshot};
use crate::files::page::error::OpError;
use crate::files::page::merge::MAX_RUN;
use crate::files::page::op::{EditOp, TextInsert};
use crate::files::page::scene::{MAX_TEXT_CHARS, Sequence, second_is_newer};
use crate::files::page::text::TextOffset;
use crate::files::page::v6::{CrdtId, LwwValue, ParagraphStyle, TextStyle};
use std::collections::{BTreeMap, BTreeSet};

/// the `(min, current)` versions of a new text block
const TEXT_VERSIONS: (u8, u8) = (1, 1);

fn to_usize(value: u64) -> usize {
    usize::try_from(value).unwrap_or(usize::MAX)
}

fn to_u64(value: usize) -> u64 {
    u64::try_from(value).unwrap_or(u64::MAX)
}

/// a part of the typed text as shown
#[derive(Debug, Clone, Copy)]
pub(crate) enum TextPiece<'model> {
    /// characters, the first of which has the id `first`
    Chars {
        first: CrdtId,
        chars: &'model [char],
    },
    /// an inline format code
    Format(u32),
}

/// an op to apply and the change it shows, if a change short of a reset says it
pub(crate) type PlannedOp = (EditOp, Option<Vec<PageChange>>);

impl PageModel {
    fn text_state(&self) -> Result<&TextState, OpError> {
        self.text.as_ref().ok_or(OpError::NoText)
    }

    /// the text, if UTF-16 `start..end` lies within it, where an offset is `start == end`
    fn checked_range(&self, start: usize, end: usize) -> Result<&TextState, OpError> {
        let text = self.text_state()?;
        let total = to_usize(text.order.total().utf16);
        if start > end || end > total {
            Err(OpError::BadTextRange {
                start,
                end,
                len: total,
            })
        } else {
            Ok(text)
        }
    }

    pub(crate) fn text_meta(&self) -> Option<&TextMeta> {
        match self.other(self.text.as_ref()?.block)? {
            Other {
                body: OtherBody::Text(meta),
                ..
            } => Some(meta),
            _ => None,
        }
    }

    /// the character starting at UTF-16 offset `offset`, or `None` at the end
    fn char_at(&self, offset: usize) -> Result<Option<CrdtId>, OpError> {
        let text = self.text_state()?;
        let total = to_usize(text.order.total().utf16);
        if offset == total {
            return Ok(None);
        }
        let (id, inside) = text
            .order
            .find(
                &RunRecords(&self.runs),
                |counts| counts.utf16,
                to_u64(offset),
            )
            .ok_or(OpError::NotOnCharBoundary(offset))?;
        if inside == 0 {
            Ok(Some(id))
        } else {
            Err(OpError::NotOnCharBoundary(offset))
        }
    }

    /// the neighbors of something inserted at `offset`
    fn text_neighbors(&self, offset: usize) -> Result<(CrdtId, CrdtId), OpError> {
        let text = self.text_state()?;
        let Some(next) = self.char_at(offset)? else {
            return Ok((text.order.last().unwrap_or(CrdtId::END), CrdtId::END));
        };
        match text.order.element_before(next) {
            Some(left) => Ok((
                left,
                text.order
                    .follower(&RunRecords(&self.runs), left)
                    .unwrap_or(CrdtId::END),
            )),
            None => Ok((CrdtId::END, next)),
        }
    }

    /// the op that replaces UTF-16 `range` with `inserted`, and the change it shows
    pub(crate) fn plan_replace_text(
        &self,
        author: u8,
        range: std::ops::Range<usize>,
        inserted: &str,
    ) -> Result<(EditOp, Vec<PageChange>), OpError> {
        let (start, end) = (range.start, range.end);
        let text = self.checked_range(start, end)?;
        let (left, right) = self.text_neighbors(end)?;
        let mut erased: Vec<(CrdtId, u64)> = Vec::new();
        if start < end {
            let first = self
                .char_at(start)?
                .ok_or(OpError::NotOnCharBoundary(start))?;
            let records = RunRecords(&self.runs);
            let (last, _) = text
                .order
                .find(
                    &records,
                    |counts| counts.utf16,
                    to_u64(end.saturating_sub(1)),
                )
                .ok_or(OpError::NotOnCharBoundary(end))?;
            for (id, count, record) in text.order.between(first, last) {
                if !self.run(record).is_some_and(Run::live) {
                    continue;
                }
                match erased.last_mut() {
                    Some((held, held_count))
                        if offset_id(*held, *held_count) == id
                            && self.run_index_of(*held) == Some(record) =>
                    {
                        *held_count = held_count.saturating_add(count);
                    }
                    _ => erased.push((id, count)),
                }
            }
        }
        let insert = if inserted.is_empty() {
            None
        } else {
            let id = self.mint(author)?;
            let count = to_u64(inserted.chars().count());
            id.counter
                .checked_add(count)
                .ok_or(OpError::CountersUsedUp)?;
            Some(TextInsert {
                id,
                left,
                right,
                text: inserted.to_owned(),
            })
        };
        let changes = vec![PageChange::TextSplice {
            start: TextOffset::from_units(start),
            removed: end.saturating_sub(start),
            inserted: inserted.to_owned(),
            formats: Vec::new(),
        }];
        Ok((
            EditOp::Text {
                erased,
                inserted: insert,
            },
            changes,
        ))
    }

    /// the change a text edit shows, which is `planned` unless placing it moved characters
    pub(crate) fn text_shown(
        &mut self,
        planned: Option<Vec<PageChange>>,
    ) -> Option<Vec<PageChange>> {
        let moved = self
            .text
            .as_mut()
            .is_some_and(|text| text.order.take_moved());
        if moved && planned.is_some() {
            Some(vec![PageChange::TextReset {
                text: self.text_snapshot(),
            }])
        } else {
            planned
        }
    }

    /// the op that inserts a format code at UTF-16 `offset`, and the change it shows
    pub(crate) fn plan_format(
        &self,
        author: u8,
        offset: usize,
        code: u32,
    ) -> Result<(EditOp, Vec<PageChange>), OpError> {
        self.checked_range(offset, offset)?;
        let (left, right) = self.text_neighbors(offset)?;
        let id = self.mint(author)?;
        Ok((
            EditOp::Format {
                id,
                left,
                right,
                code,
            },
            vec![PageChange::TextSplice {
                start: TextOffset::from_units(offset),
                removed: 0,
                inserted: String::new(),
                formats: vec![(
                    TextOffset::from_units(offset),
                    InlineFormat::from_code(code),
                )],
            }],
        ))
    }

    /// the ops that insert `inserted` at UTF-16 `offset` between the codes `on` and `off`
    ///
    /// Each comes with the change it shows, or `None` where no splice says it.
    pub(crate) fn plan_formatted(
        &self,
        author: u8,
        offset: usize,
        inserted: &str,
        (on, off): (u32, u32),
    ) -> Result<Vec<PlannedOp>, OpError> {
        let text = self.checked_range(offset, offset)?;
        let Some(first) = inserted.chars().next() else {
            return Ok(Vec::new());
        };
        let (head, rest) = inserted.split_at(first.len_utf8());
        let (left, right) = self.text_neighbors(offset)?;
        let count = to_u64(inserted.chars().count());
        if text.order.total().visible.saturating_add(count) > to_u64(MAX_TEXT_CHARS) {
            return Err(OpError::TooLarge);
        }
        // a tablet makes the first letter, the code before it, the code after it, then the rest
        let letter = self.mint(author)?;
        let on_id = Self::mint_after(letter)?;
        let off_id = Self::mint_after(on_id)?;
        let rest_id = Self::mint_after(off_id)?;
        rest_id
            .counter
            .checked_add(count)
            .ok_or(OpError::CountersUsedUp)?;
        let after_letter = offset.saturating_add(first.len_utf16());
        let splice = |start: usize, inserted: &str, code: Option<u32>| {
            Some(vec![PageChange::TextSplice {
                start: TextOffset::from_units(start),
                removed: 0,
                inserted: inserted.to_owned(),
                formats: code
                    .map(|code| (TextOffset::from_units(start), InlineFormat::from_code(code)))
                    .into_iter()
                    .collect(),
            }])
        };
        let typed = |id: CrdtId, left: CrdtId, right: CrdtId, text: &str| EditOp::Text {
            erased: Vec::new(),
            inserted: Some(TextInsert {
                id,
                left,
                right,
                text: text.to_owned(),
            }),
        };
        let mut ops = vec![
            (typed(letter, left, right, head), splice(offset, head, None)),
            (
                EditOp::Format {
                    id: on_id,
                    left,
                    right: letter,
                    code: on,
                },
                splice(offset, "", Some(on)),
            ),
            (
                EditOp::Format {
                    id: off_id,
                    left: letter,
                    right,
                    code: off,
                },
                splice(after_letter, "", Some(off)),
            ),
        ];
        if !rest.is_empty() {
            // a splice at the offset of a code puts its text after the code
            ops.push((typed(rest_id, letter, off_id, rest), None));
        }
        Ok(ops)
    }

    /// the newline that starts the paragraph holding UTF-16 `offset`, or [`CrdtId::END`] for
    /// the first
    pub(crate) fn paragraph_start(&self, offset: usize) -> Result<CrdtId, OpError> {
        let text = self.text_state()?;
        let total = text.order.total();
        if offset > to_usize(total.utf16) {
            return Err(OpError::BadTextRange {
                start: offset,
                end: offset,
                len: to_usize(total.utf16),
            });
        }
        let records = RunRecords(&self.runs);
        let newlines = match self.char_at(offset)? {
            Some(id) => {
                text.order
                    .before(&records, id)
                    .ok_or(OpError::ItemNotFound(id))?
                    .newlines
            }
            None => total.newlines,
        };
        if newlines == 0 {
            Ok(CrdtId::END)
        } else {
            // counts naming a newline the order lacks only come from a damaged page
            text.order
                .find(
                    &records,
                    |counts| counts.newlines,
                    newlines.saturating_sub(1),
                )
                .map(|(id, _)| id)
                .ok_or(OpError::ItemNotFound(CrdtId::END))
        }
    }

    /// the run holding the element `id`
    fn run_index_of(&self, id: CrdtId) -> Option<u32> {
        let text = self.text.as_ref()?;
        text.order.record_of(id).map(|(record, _)| record)
    }

    /// the run whose ids include `id`
    pub(super) fn run_holding(&self, id: CrdtId) -> Option<u32> {
        let text = self.text.as_ref()?;
        let (_, index) = text.by_id.range(..=(id.key(), u32::MAX)).next_back()?;
        let run = self.run(*index)?;
        let offset = (run.id.author == id.author)
            .then(|| id.counter.checked_sub(run.id.counter))
            .flatten()?;
        (offset < run.span()).then_some(*index)
    }

    /// make `id` an element of the text if a run holds it
    fn ensure_text_element(&mut self, id: CrdtId) -> Result<(), OpError> {
        if id == CrdtId::END {
            return Ok(());
        }
        let holder = self.run_holding(id);
        let Some(text) = self.text.as_mut() else {
            return Err(OpError::NoText);
        };
        if text.order.contains(id) {
            return Ok(());
        }
        let index = holder.ok_or(OpError::ItemNotFound(id))?;
        text.order
            .materialize(&RunRecords(&self.runs), index, id)
            .map_err(OpError::Damaged)
    }

    /// whether the text already has any of the `count` ids from `id`
    fn text_ids_taken(&self, id: CrdtId, count: u64) -> bool {
        let Some(text) = self.text.as_ref() else {
            return false;
        };
        let last = offset_id(id, count.saturating_sub(1));
        let Some((_, index)) = text.by_id.range(..=(last.key(), u32::MAX)).next_back() else {
            return false;
        };
        self.run(*index).is_some_and(|run| {
            run.id.author == id.author
                && run.id.counter.saturating_add(run.span()) > id.counter
                && run.id.counter <= last.counter
        })
    }

    pub(crate) fn create_text(
        &mut self,
        pos_x: f64,
        pos_y: f64,
        width: f32,
        stamp: Option<CrdtId>,
    ) -> Result<Vec<PageChange>, OpError> {
        if self.text.is_some() {
            return Err(OpError::TextExists);
        }
        let block = self.add_other(
            Form::new(TEXT_VERSIONS),
            OtherBody::Text(TextMeta {
                block_id: CrdtId::END,
                styles: Vec::new(),
                pos_x,
                pos_y,
                width,
                stamped_width: stamp.map(|timestamp| LwwValue {
                    timestamp,
                    value: width,
                }),
            }),
        );
        self.text = Some(TextState {
            block,
            order: Order::empty(Sequence::Text),
            by_id: BTreeSet::new(),
            file_order: None,
            styles: BTreeMap::new(),
        });
        Ok(vec![PageChange::TextReset {
            text: self.text_snapshot(),
        }])
    }

    /// erase runs of ids and insert characters
    pub(crate) fn edit_text(
        &mut self,
        erased: &[(CrdtId, u64)],
        inserted: Option<&TextInsert>,
    ) -> Result<(), OpError> {
        self.text_state()?;
        // another copy may split runs differently, so regroup by this copy's runs
        let mut targets = Vec::with_capacity(erased.len());
        for (id, count) in erased {
            if *count == 0 {
                return Err(OpError::ItemNotFound(*id));
            }
            let (mut at, mut left) = (*id, *count);
            while left > 0 {
                let run = self
                    .run_holding(at)
                    .and_then(|index| self.run(index))
                    .ok_or(OpError::ItemNotFound(at))?;
                let held = run
                    .span()
                    .saturating_sub(at.counter.saturating_sub(run.id.counter))
                    .min(left);
                if run.live() {
                    targets.push((at, held));
                }
                left = left.saturating_sub(held);
                at = offset_id(at, held);
            }
        }
        let Some(insert) = inserted.filter(|insert| !insert.text.is_empty()) else {
            for (id, count) in targets {
                self.erase_text(id, count);
            }
            return Ok(());
        };
        let chars: Vec<char> = insert.text.chars().collect();
        let count = to_u64(chars.len());
        if insert.id == CrdtId::END || self.text_ids_taken(insert.id, count) {
            return Err(OpError::Taken(insert.id));
        }
        let erasing: u64 = targets.iter().map(|(_, held)| *held).sum();
        let shown = self.text_state()?.order.total().visible;
        if shown.saturating_sub(erasing).saturating_add(count) > to_u64(MAX_TEXT_CHARS) {
            return Err(OpError::TooLarge);
        }
        self.ensure_text_element(insert.left)?;
        self.ensure_text_element(insert.right)?;
        let text = self.text_state()?;
        // the one step that can fail goes first
        let backward = insert.left != CrdtId::END
            && insert.right != CrdtId::END
            && text.order.position(insert.left) >= text.order.position(insert.right);
        if backward {
            self.insert_run(insert.id, insert.left, insert.right, chars, None)?;
            for (id, count) in targets {
                self.erase_text(id, count);
            }
        } else {
            for (id, count) in targets {
                self.erase_text(id, count);
            }
            self.insert_run(insert.id, insert.left, insert.right, chars, None)?;
        }
        Ok(())
    }

    pub(crate) fn insert_format(
        &mut self,
        id: CrdtId,
        left: CrdtId,
        right: CrdtId,
        code: u32,
    ) -> Result<(), OpError> {
        self.text_state()?;
        if id == CrdtId::END || self.text_ids_taken(id, 1) {
            return Err(OpError::Taken(id));
        }
        self.ensure_text_element(left)?;
        self.ensure_text_element(right)?;
        self.insert_run(id, left, right, Vec::new(), Some(code))
    }

    /// place new characters or a format code between `left` and `right`, in runs up to [`MAX_RUN`]
    fn insert_run(
        &mut self,
        id: CrdtId,
        left: CrdtId,
        right: CrdtId,
        chars: Vec<char>,
        format: Option<u32>,
    ) -> Result<(), OpError> {
        let limit = to_usize(MAX_RUN);
        if format.is_some() || chars.len() <= limit {
            self.insert_one_run(id, left, right, chars, format)
        } else {
            let (mut first, mut before) = (id, left);
            for part in chars.chunks(limit) {
                self.insert_one_run(first, before, right, part.to_vec(), None)?;
                let held = to_u64(part.len());
                before = offset_id(first, held.saturating_sub(1));
                first = offset_id(first, held);
            }
            Ok(())
        }
    }

    /// place one run, extending the run it continues if there is one
    fn insert_one_run(
        &mut self,
        id: CrdtId,
        left: CrdtId,
        right: CrdtId,
        chars: Vec<char>,
        format: Option<u32>,
    ) -> Result<(), OpError> {
        let count = if format.is_some() {
            1
        } else {
            to_u64(chars.len())
        };
        let continued = if format.is_none() {
            self.continued_run(id, left, right, count)
        } else {
            None
        };
        let Some(text) = self.text.as_mut() else {
            return Err(OpError::NoText);
        };
        if let Some(index) = continued {
            let Some(Some(run)) = self.runs.get_mut(index as usize) else {
                return Err(OpError::NoText);
            };
            let Some(value) = run.value.as_mut() else {
                return Err(OpError::NoText);
            };
            let held = to_u64(value.chars.len());
            value.chars.extend(chars);
            let records = RunRecords(&self.runs);
            if let Err(error) = text
                .order
                .insert(&records, index, held, count, id, left, right)
            {
                text.order.remove(id, count);
                if let Some(Some(run)) = self.runs.get_mut(index as usize)
                    && let Some(value) = run.value.as_mut()
                {
                    value.chars.truncate(to_usize(held));
                }
                return Err(OpError::Damaged(error));
            }
        } else {
            let index = u32::try_from(self.runs.len()).unwrap_or(u32::MAX);
            self.runs.push(Some(Run {
                id,
                left,
                right,
                deleted_length: 0,
                value: Some(RunValue {
                    chars,
                    is_ascii: 1,
                    format,
                }),
            }));
            text.by_id.insert((id.key(), index));
            text.order.link(index, left, right);
            let records = RunRecords(&self.runs);
            if let Err(error) = text
                .order
                .insert(&records, index, 0, count, id, left, right)
            {
                text.order.unlink(index, left, right);
                text.order.remove(id, count);
                text.by_id.remove(&(id.key(), index));
                self.runs.pop();
                return Err(OpError::Damaged(error));
            }
        }
        text.file_order = None;
        for noted in [id, left, right] {
            self.note_id(noted);
        }
        self.max_counter = self
            .max_counter
            .max(id.counter.saturating_add(count.saturating_sub(1)));
        Ok(())
    }

    /// the live run that `count` new characters from `id` between `left` and `right` continue
    fn continued_run(&self, id: CrdtId, left: CrdtId, right: CrdtId, count: u64) -> Option<u32> {
        if left == CrdtId::END {
            return None;
        }
        let (index, offset) = self.text.as_ref()?.order.record_of(left)?;
        let run = self.run(index)?;
        let chars = run.live_chars()?;
        let continues = offset.saturating_add(1) == to_u64(chars.len())
            && to_u64(chars.len()).saturating_add(count) <= MAX_RUN
            && run.right == right
            && left.author == id.author
            && left.counter.checked_add(1) == Some(id.counter)
            && run.value.as_ref().is_some_and(|value| value.is_ascii == 1);
        continues.then_some(index)
    }

    /// erase `count` ids of one run from `id`, splitting the run around them
    fn erase_text(&mut self, id: CrdtId, count: u64) {
        let Some(text) = self.text.as_mut() else {
            return;
        };
        let Some((index, start)) = text.order.record_of(id) else {
            return;
        };
        let Some(Some(run)) = self.runs.get(index as usize) else {
            return;
        };
        let Some(value) = run.value.as_ref().filter(|_| run.live()) else {
            return;
        };
        if value.format.is_some() {
            if let Some(Some(held)) = self.runs.get_mut(index as usize) {
                held.value = None;
                held.deleted_length = 1;
            }
            text.order.recount(&RunRecords(&self.runs), index);
            text.file_order = None;
            return;
        }
        let total = to_u64(value.chars.len());
        let end = start.saturating_add(count).min(total);
        let (first, left, right, is_ascii) = (run.id, run.left, run.right, value.is_ascii);
        let at = |offset: u64| offset_id(first, offset);
        // cut the pieces while the run still counts them whole
        let records = RunRecords(&self.runs);
        text.order.split_before(&records, at(start));
        text.order.split_before(&records, at(end));

        let Some(Some(run)) = self.runs.get_mut(index as usize) else {
            return;
        };
        let Some(value) = run.value.as_mut() else {
            return;
        };
        let after = if start == 0 {
            let mut chars = std::mem::take(&mut value.chars);
            chars.drain(..to_usize(end));
            chars
        } else {
            let chars = value.chars.split_off(to_usize(end));
            value.chars.truncate(to_usize(start));
            chars
        };
        let erased = Run {
            id: at(start),
            left: if start > 0 {
                at(start.saturating_sub(1))
            } else {
                left
            },
            right: if end < total { at(end) } else { right },
            deleted_length: u32::try_from(end.saturating_sub(start)).unwrap_or(u32::MAX),
            value: None,
        };
        // the parts after the first, each with the offset in the old run it starts at
        let mut moved: Vec<(u64, Run)> = Vec::new();
        if start > 0 {
            run.right = at(start);
            moved.push((start, erased));
        } else {
            *run = erased;
        }
        if end < total {
            moved.push((
                end,
                Run {
                    id: at(end),
                    left: at(end.saturating_sub(1)),
                    right,
                    deleted_length: 0,
                    value: Some(RunValue {
                        chars: after,
                        is_ascii,
                        format: None,
                    }),
                },
            ));
        }
        let kept = (run.id, run.left, run.right);
        let erased_index = if start > 0 {
            u32::try_from(self.runs.len()).unwrap_or(u32::MAX)
        } else {
            index
        };
        text.order.unlink(index, left, right);
        text.by_id.remove(&(first.key(), index));
        let mut placed = vec![(index, kept)];
        for (offset, part) in moved {
            let part_index = u32::try_from(self.runs.len()).unwrap_or(u32::MAX);
            placed.push((part_index, (part.id, part.left, part.right)));
            self.runs.push(Some(part));
            text.order
                .rehome(&RunRecords(&self.runs), index, offset, part_index);
        }
        for (part_index, (part_id, part_left, part_right)) in placed {
            text.order.link(part_index, part_left, part_right);
            text.by_id.insert((part_id.key(), part_index));
        }
        text.order.recount(&RunRecords(&self.runs), erased_index);
        text.file_order = None;
    }

    /// write a paragraph's style register
    pub(crate) fn write_style(
        &mut self,
        char_id: CrdtId,
        timestamp: CrdtId,
        style: ParagraphStyle,
    ) -> Result<Vec<PageChange>, OpError> {
        let block = self.text_state()?.block;
        let write = LwwValue {
            timestamp,
            value: style_value(style),
        };
        let index = self
            .rewrite_other(block, |other| {
                let OtherBody::Text(meta) = &mut other.body else {
                    return None;
                };
                let mut found = false;
                for held in meta
                    .styles
                    .iter_mut()
                    .filter(|held| held.char_id == char_id)
                {
                    found = true;
                    if second_is_newer(&held.style, &write, |one, other| {
                        (one.style.code(), one.marker) > (other.style.code(), other.marker)
                    }) {
                        held.style = write;
                    }
                }
                if !found {
                    // a merge writes the styles highest character first
                    let at = meta
                        .styles
                        .iter()
                        .position(|held| held.char_id.key() < char_id.key())
                        .unwrap_or(meta.styles.len());
                    meta.styles.insert(
                        at,
                        TextStyle {
                            char_id,
                            style: write,
                        },
                    );
                }
                Some(Self::style_index(&meta.styles))
            })
            .flatten()
            .ok_or(OpError::NoText)?;
        self.note_id(char_id);
        let Some(text) = self.text.as_mut() else {
            return Err(OpError::NoText);
        };
        text.styles = index;
        let Some(text) = self.text.as_ref() else {
            return Err(OpError::NoText);
        };
        let shown = text.styles.get(&char_id.key()).copied();
        let paragraph = if char_id == CrdtId::END {
            Some(0)
        } else {
            let records = RunRecords(&self.runs);
            let is_newline = text
                .order
                .record_of(char_id)
                .is_some_and(|(record, offset)| {
                    self.run(record)
                        .and_then(Run::live_chars)
                        .and_then(|chars| chars.get(to_usize(offset)))
                        == Some(&'\n')
                });
            is_newline
                .then(|| text.order.before(&records, char_id))
                .flatten()
                .map(|counts| to_usize(counts.newlines).saturating_add(1))
        };
        Ok(paragraph
            .map(|paragraph| PageChange::ParagraphStyle {
                paragraph,
                style: shown,
            })
            .into_iter()
            .collect())
    }

    /// the shown characters and format codes of the typed text, in order
    pub(crate) fn text_pieces(&self) -> impl Iterator<Item = TextPiece<'_>> + Clone + '_ {
        self.text
            .iter()
            .flat_map(|text| text.order.pieces())
            .filter_map(|(first, piece)| {
                let run = self.run(piece.record)?;
                if let Some(chars) = run.live_chars() {
                    let start = to_usize(piece.start);
                    let end = start.saturating_add(to_usize(piece.len)).min(chars.len());
                    Some(TextPiece::Chars {
                        first,
                        chars: chars.get(start..end)?,
                    })
                } else if run.live() {
                    run.value.as_ref()?.format.map(TextPiece::Format)
                } else {
                    None
                }
            })
    }

    /// the typed text the page shows
    pub(crate) fn text_snapshot(&self) -> Option<TextSnapshot> {
        let text = self.text.as_ref()?;
        let meta = self.text_meta()?;
        let mut string = String::new();
        let mut utf16 = 0usize;
        let mut formats = Vec::new();
        let mut styles = vec![text.styles.get(&CrdtId::END.key()).copied()];
        for (first, piece) in text.order.pieces() {
            let Some(run) = self.run(piece.record) else {
                continue;
            };
            if let Some(chars) = run.live_chars() {
                for (offset, character) in (0u64..).zip(
                    chars
                        .iter()
                        .skip(to_usize(piece.start))
                        .take(to_usize(piece.len)),
                ) {
                    string.push(*character);
                    utf16 = utf16.saturating_add(character.len_utf16());
                    if *character == '\n' {
                        styles.push(text.styles.get(&offset_id(first, offset).key()).copied());
                    }
                }
            } else if run.live()
                && let Some(code) = run.value.as_ref().and_then(|value| value.format)
            {
                formats.push((TextOffset::from_units(utf16), InlineFormat::from_code(code)));
            }
        }
        Some(TextSnapshot {
            text: string,
            formats,
            styles,
            x: meta.pos_x,
            y: meta.pos_y,
            width: meta.width,
        })
    }
}
