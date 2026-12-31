//! a buffer writer

use crate::files::page::PointBytes;
use crate::views::{ABSENT, FORMAT_VERSION, Kind, MAGIC};

/// a count, an index or an offset as a `u32`
pub(crate) fn index(value: usize) -> u32 {
    u32::try_from(value).unwrap_or(u32::MAX)
}

/// bytes appended to, a number at a time
#[derive(Debug, Default)]
pub(crate) struct Bytes(Vec<u8>);

impl Bytes {
    pub(crate) const fn len(&self) -> usize {
        self.0.len()
    }

    pub(crate) fn u8(&mut self, value: u8) {
        self.0.push(value);
    }

    pub(crate) fn u32(&mut self, value: u32) {
        self.0.extend_from_slice(&value.to_le_bytes());
    }

    pub(crate) fn u64(&mut self, value: u64) {
        self.0.extend_from_slice(&value.to_le_bytes());
    }

    pub(crate) fn f32(&mut self, value: f32) {
        self.0.extend_from_slice(&value.to_le_bytes());
    }

    pub(crate) fn f64(&mut self, value: f64) {
        self.0.extend_from_slice(&value.to_le_bytes());
    }

    pub(crate) fn raw(&mut self, bytes: &[u8]) {
        self.0.extend_from_slice(bytes);
    }

    pub(crate) fn points(&mut self, points: PointBytes<'_>) {
        points.write_to(&mut self.0);
    }

    pub(crate) fn zeros(&mut self, count: usize) {
        self.0.resize(self.0.len().saturating_add(count), 0);
    }

    pub(crate) fn index(&mut self, value: usize) {
        self.u32(index(value));
    }

    pub(crate) fn text(&mut self, text: Text) {
        self.u32(text.offset);
        self.u32(text.len);
    }
}

/// an optional bool as its byte
pub(crate) const fn optional_bool(value: Option<bool>) -> u8 {
    match value {
        Some(false) => 0,
        Some(true) => 1,
        None => 2,
    }
}

/// where a text's bytes went
#[derive(Debug, Clone, Copy)]
pub(crate) struct Text {
    pub(crate) offset: u32,
    pub(crate) len: u32,
}

/// a buffer being written
#[derive(Debug)]
pub(crate) struct Writer {
    /// the preamble, the header and the tables
    pub(crate) fixed: Bytes,
    /// what the records point at
    pub(crate) tail: Bytes,
    /// where the texts of the list being written went, kept between lists
    pub(crate) texts: Vec<Text>,
    /// the pages of the item being written, kept between items
    pub(crate) pages: Vec<(crate::PageId, crate::FileHash)>,
    fixed_len: usize,
    /// the room asked for the tail, when any was
    tail_room: usize,
}

impl Writer {
    /// a writer whose preamble, header and tables take `fixed_len` bytes
    pub(crate) fn new(kind: Kind, fixed_len: usize) -> Self {
        Self::with_tail_capacity(kind, fixed_len, 0)
    }

    /// a writer with room for `tail` bytes of what its records point at
    pub(crate) fn with_tail_capacity(kind: Kind, fixed_len: usize, tail: usize) -> Self {
        let mut buffer = Vec::with_capacity(fixed_len.saturating_add(tail));
        buffer.resize(fixed_len, 0);
        let mut fixed = Bytes(Vec::with_capacity(fixed_len));
        fixed.raw(&MAGIC);
        fixed.u8(kind.code());
        fixed.u8(FORMAT_VERSION);
        // the length, filled in by `finish`
        fixed.u32(0);
        Self {
            fixed,
            tail: Bytes(buffer),
            texts: Vec::new(),
            pages: Vec::new(),
            fixed_len,
            tail_room: tail,
        }
    }

    /// make room for `more` bytes of what the records point at
    pub(crate) fn reserve_tail(&mut self, more: usize) {
        self.tail.0.reserve(more);
    }

    /// the offset the next byte added to the tail gets
    pub(crate) fn tail_offset(&self) -> u32 {
        index(self.tail.len())
    }

    /// pad the tail so its next offset is a multiple of eight
    pub(crate) fn align(&mut self) {
        let over = self.tail.len() % 8;
        if over != 0 {
            self.tail.zeros(8usize.saturating_sub(over));
        }
    }

    /// put a text's bytes in the tail
    pub(crate) fn text(&mut self, text: Option<&str>) -> Text {
        match text {
            Some(text) => {
                let offset = self.tail_offset();
                self.tail.raw(text.as_bytes());
                Text {
                    offset,
                    len: index(text.len()),
                }
            }
            None => Text {
                offset: ABSENT,
                len: 0,
            },
        }
    }

    /// put each text's bytes in the tail and remember where, for the list written next
    pub(crate) fn texts<'text>(&mut self, texts: impl Iterator<Item = &'text str>) {
        let mut placed = std::mem::take(&mut self.texts);
        placed.clear();
        placed.extend(texts.map(|text| self.text(Some(text))));
        self.texts = placed;
    }

    /// put each name's bytes in the tail and remember where, for the list written next
    pub(crate) fn names<'name>(
        &mut self,
        names: impl Iterator<Item = Option<std::borrow::Cow<'name, str>>>,
    ) {
        let mut placed = std::mem::take(&mut self.texts);
        placed.clear();
        placed.extend(names.map(|name| self.text(name.as_deref())));
        self.texts = placed;
    }

    /// put a value in the tail as JSON, or no text if it cannot be written
    pub(crate) fn json(&mut self, value: &impl serde::Serialize) -> Text {
        let (offset, start) = (self.tail_offset(), self.tail.0.len());
        if serde_json::to_writer(&mut self.tail.0, value).is_ok() {
            Text {
                offset,
                len: index(self.tail.0.len().saturating_sub(start)),
            }
        } else {
            self.tail.0.truncate(start);
            self.text(None)
        }
    }

    /// start a list of `count` entries in the tail and return its offset
    pub(crate) fn list(&mut self, count: usize) -> u32 {
        if count == 0 {
            ABSENT
        } else {
            self.align();
            let offset = self.tail_offset();
            self.tail.index(count);
            offset
        }
    }

    /// the buffer: the records, then the tail
    pub(crate) fn finish(self) -> Vec<u8> {
        let Self {
            fixed: Bytes(fixed),
            tail: Bytes(mut buffer),
            fixed_len,
            tail_room,
            ..
        } = self;
        debug_assert!(
            tail_room == 0 || buffer.len() <= fixed_len.saturating_add(tail_room),
            "the tail fits the room asked for it"
        );
        debug_assert_eq!(
            fixed.len(),
            fixed_len,
            "the records fill exactly the space set aside for them"
        );
        for (slot, byte) in buffer.iter_mut().zip(&fixed) {
            *slot = *byte;
        }
        let length = index(buffer.len()).to_le_bytes();
        if let Some(slot) = buffer.get_mut(4..8) {
            slot.copy_from_slice(&length);
        }
        buffer
    }
}
