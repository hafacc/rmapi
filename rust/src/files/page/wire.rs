//! the tagged little-endian encoding of version 6 blocks

/// why a block could not be read, which makes it a block kept as bytes
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum BlockError {
    /// a block of a type this crate does not read
    UnknownBlockType,
    /// a string is not utf-8
    StringNotUtf8,
    /// a scene item holds a value of another type than its block
    ItemType,
    /// a field has another tag than the one expected
    Tag,
    /// a length that runs past the bytes that remain
    LengthTooLarge,
    /// a varuint that does not fit 64 bits
    VaruintOverflow,
    /// an author's uuid is not sixteen bytes
    AuthorUuidLength,
    /// a subblock longer than what holds it
    SubblockTooLong,
    /// a subblock that was not read to its end
    SubblockUnread,
    /// a read past the end of the bytes
    ShortRead,
    /// a byte that should be a boolean is neither 0 nor 1
    NotABoolean,
}

/// how far the tenth byte of a varuint is shifted
const LAST_SHIFT: u32 = 63;

pub(crate) const TAG_BYTE1: u8 = 0x1;
pub(crate) const TAG_BYTE4: u8 = 0x4;
pub(crate) const TAG_BYTE8: u8 = 0x8;
pub(crate) const TAG_LENGTH4: u8 = 0xc;
pub(crate) const TAG_ID: u8 = 0xf;

pub(crate) type Parse<T> = Result<T, BlockError>;

/// a cursor over one block's body
pub(crate) struct Reader<'data> {
    data: &'data [u8],
    offset: usize,
    /// where the innermost subblock being read ends
    end: usize,
}

impl<'data> Reader<'data> {
    pub(crate) const fn new(data: &'data [u8]) -> Self {
        Reader {
            data,
            offset: 0,
            end: data.len(),
        }
    }

    const fn boundary(&self) -> usize {
        self.end
    }

    pub(crate) const fn remaining(&self) -> usize {
        self.boundary().saturating_sub(self.offset)
    }

    pub(crate) fn bytes(&mut self, length: usize) -> Parse<&'data [u8]> {
        let read = (length <= self.remaining())
            .then(|| self.offset.checked_add(length))
            .flatten()
            .and_then(|end| Some((end, self.data.get(self.offset..end)?)));
        if let Some((end, slice)) = read {
            self.offset = end;
            Ok(slice)
        } else {
            Err(BlockError::ShortRead)
        }
    }

    /// the rest of the innermost subblock, without reading it
    fn peek_rest(&self) -> &'data [u8] {
        self.data
            .get(self.offset..self.boundary())
            .unwrap_or_default()
    }

    /// read the rest of the innermost subblock
    pub(crate) fn rest(&mut self) -> &'data [u8] {
        let slice = self.peek_rest();
        self.offset = self.boundary();
        slice
    }

    fn array<const N: usize>(&mut self) -> Parse<[u8; N]> {
        self.bytes(N)?.try_into().map_err(|_| BlockError::ShortRead)
    }

    pub(crate) fn u8(&mut self) -> Parse<u8> {
        let [byte] = self.array()?;
        Ok(byte)
    }

    pub(crate) fn u16(&mut self) -> Parse<u16> {
        Ok(u16::from_le_bytes(self.array()?))
    }

    pub(crate) fn u32(&mut self) -> Parse<u32> {
        Ok(u32::from_le_bytes(self.array()?))
    }

    pub(crate) fn f32(&mut self) -> Parse<f32> {
        Ok(f32::from_le_bytes(self.array()?))
    }

    pub(crate) fn f64(&mut self) -> Parse<f64> {
        Ok(f64::from_le_bytes(self.array()?))
    }

    /// read a number written seven bits to a byte, lowest first, top bit set on all but the last
    pub(crate) fn varuint(&mut self) -> Parse<u64> {
        if let Some(byte) = self.peek_rest().first()
            && byte & 0x80 == 0
        {
            self.offset = self.offset.saturating_add(1);
            return Ok(u64::from(*byte));
        }
        let mut value = 0u64;
        let mut shift = 0u32;
        for (read, byte) in (1usize..).zip(self.peek_rest()) {
            // the tenth byte holds the one bit left of 64, and ends the number
            if shift == LAST_SHIFT && *byte > 1 {
                return Err(BlockError::VaruintOverflow);
            }
            value |= u64::from(byte & 0x7f).checked_shl(shift).unwrap_or(0);
            if byte & 0x80 == 0 {
                self.offset = self.offset.saturating_add(read);
                return Ok(value);
            }
            shift = shift.saturating_add(7);
        }
        Err(BlockError::ShortRead)
    }

    /// read a varuint length or count
    pub(crate) fn length(&mut self) -> Parse<usize> {
        let value = self.varuint()?;
        match usize::try_from(value) {
            Ok(length) if length <= self.remaining() => Ok(length),
            _ => Err(BlockError::LengthTooLarge),
        }
    }

    fn peek_tag(&mut self) -> Option<(u64, u8)> {
        let start = self.offset;
        let tag = self.varuint().ok();
        self.offset = start;
        tag.map(|raw| (raw >> 4, (raw & 0xf) as u8))
    }

    pub(crate) fn has_tag(&mut self, index: u64, kind: u8) -> bool {
        self.peek_tag() == Some((index, kind))
    }

    fn expect_tag(&mut self, index: u64, kind: u8) -> Parse<()> {
        let raw = self.varuint()?;
        if raw >> 4 == index && raw & 0xf == u64::from(kind) {
            Ok(())
        } else {
            Err(BlockError::Tag)
        }
    }

    pub(crate) fn tagged_u8(&mut self, index: u64) -> Parse<u8> {
        self.expect_tag(index, TAG_BYTE1)?;
        self.u8()
    }

    pub(crate) fn tagged_bool(&mut self, index: u64) -> Parse<bool> {
        match self.tagged_u8(index)? {
            0 => Ok(false),
            1 => Ok(true),
            _ => Err(BlockError::NotABoolean),
        }
    }

    pub(crate) fn tagged_u32(&mut self, index: u64) -> Parse<u32> {
        self.expect_tag(index, TAG_BYTE4)?;
        self.u32()
    }

    pub(crate) fn tagged_f32(&mut self, index: u64) -> Parse<f32> {
        self.expect_tag(index, TAG_BYTE4)?;
        self.f32()
    }

    pub(crate) fn tagged_f64(&mut self, index: u64) -> Parse<f64> {
        self.expect_tag(index, TAG_BYTE8)?;
        self.f64()
    }

    pub(crate) fn tagged_id(&mut self, index: u64) -> Parse<super::v6::CrdtId> {
        self.expect_tag(index, TAG_ID)?;
        self.id()
    }

    pub(crate) fn id(&mut self) -> Parse<super::v6::CrdtId> {
        Ok(super::v6::CrdtId {
            author: self.u8()?,
            counter: self.varuint()?,
        })
    }

    /// run `read` over a subblock, which it must consume exactly
    pub(crate) fn subblock<T>(
        &mut self,
        index: u64,
        read: impl FnOnce(&mut Self) -> Parse<T>,
    ) -> Parse<T> {
        self.expect_tag(index, TAG_LENGTH4)?;
        let length = self.u32()? as usize;
        if length > self.remaining() {
            return Err(BlockError::SubblockTooLong);
        }
        let end = self.offset.saturating_add(length);
        let outer = std::mem::replace(&mut self.end, end);
        let value = read(self);
        self.end = outer;
        let value = value?;
        if self.offset == end {
            Ok(value)
        } else {
            Err(BlockError::SubblockUnread)
        }
    }
}

#[derive(Default)]
pub(crate) struct Writer {
    pub(crate) out: Vec<u8>,
}

impl Writer {
    pub(crate) fn bytes(&mut self, bytes: &[u8]) {
        self.out.extend_from_slice(bytes);
    }

    pub(crate) fn u8(&mut self, value: u8) {
        self.out.push(value);
    }

    pub(crate) fn u16(&mut self, value: u16) {
        self.bytes(&value.to_le_bytes());
    }

    pub(crate) fn u32(&mut self, value: u32) {
        self.bytes(&value.to_le_bytes());
    }

    pub(crate) fn f32(&mut self, value: f32) {
        self.bytes(&value.to_le_bytes());
    }

    pub(crate) fn f64(&mut self, value: f64) {
        self.bytes(&value.to_le_bytes());
    }

    pub(crate) fn varuint(&mut self, value: u64) {
        let mut left = value;
        loop {
            let low = (left & 0x7f) as u8;
            left >>= 7;
            if left == 0 {
                self.out.push(low);
                break;
            }
            self.out.push(low | 0x80);
        }
    }

    pub(crate) fn length(&mut self, value: usize) {
        self.varuint(value as u64);
    }

    fn tag(&mut self, index: u64, kind: u8) {
        self.varuint((index << 4) | u64::from(kind));
    }

    pub(crate) fn tagged_u8(&mut self, index: u64, value: u8) {
        self.tag(index, TAG_BYTE1);
        self.u8(value);
    }

    pub(crate) fn tagged_bool(&mut self, index: u64, value: bool) {
        self.tagged_u8(index, u8::from(value));
    }

    pub(crate) fn tagged_u32(&mut self, index: u64, value: u32) {
        self.tag(index, TAG_BYTE4);
        self.u32(value);
    }

    pub(crate) fn tagged_f32(&mut self, index: u64, value: f32) {
        self.tag(index, TAG_BYTE4);
        self.f32(value);
    }

    pub(crate) fn tagged_f64(&mut self, index: u64, value: f64) {
        self.tag(index, TAG_BYTE8);
        self.f64(value);
    }

    pub(crate) fn tagged_id(&mut self, index: u64, id: super::v6::CrdtId) {
        self.tag(index, TAG_ID);
        self.id(id);
    }

    pub(crate) fn id(&mut self, id: super::v6::CrdtId) {
        self.u8(id.author);
        self.varuint(id.counter);
    }

    /// write a subblock
    pub(crate) fn subblock(&mut self, index: u64, write: impl FnOnce(&mut Self)) {
        self.tag(index, TAG_LENGTH4);
        let at = self.out.len();
        self.u32(0);
        write(self);
        let start = at.saturating_add(4);
        let length = u32::try_from(self.out.len().saturating_sub(start)).unwrap_or(u32::MAX);
        if let Some(slot) = self.out.get_mut(at..start) {
            slot.copy_from_slice(&length.to_le_bytes());
        }
    }
}

#[cfg(test)]
mod tests {
    use super::BlockError;
    use super::{Reader, TAG_BYTE4, Writer};
    use crate::files::page::blocks::CrdtId;

    #[test]
    fn round_trips_varuints() {
        for value in [0, 1, 127, 128, 300, u64::from(u32::MAX), u64::MAX] {
            let mut writer = Writer::default();
            writer.varuint(value);
            assert_eq!(Reader::new(&writer.out).varuint().unwrap(), value);
        }
    }

    #[test]
    fn rejects_an_overlong_varuint() {
        let mut bytes = vec![0xff; 10];
        bytes.push(0x01);
        assert_eq!(
            Reader::new(&bytes).varuint(),
            Err(BlockError::VaruintOverflow)
        );
        assert_eq!(
            Reader::new(&[0xff, 0xff, 0xff, 0xff, 0xff, 0xff, 0xff, 0xff, 0xff, 0x02]).varuint(),
            Err(BlockError::VaruintOverflow)
        );
    }

    #[test]
    fn a_varuint_is_seven_bits_to_a_byte_lowest_first() {
        let cases: [(u64, &[u8]); 6] = [
            (0, &[0x00]),
            (127, &[0x7f]),
            (128, &[0x80, 0x01]),
            (300, &[0xac, 0x02]),
            (
                1 << 63,
                &[0x80, 0x80, 0x80, 0x80, 0x80, 0x80, 0x80, 0x80, 0x80, 0x01],
            ),
            (
                u64::MAX,
                &[0xff, 0xff, 0xff, 0xff, 0xff, 0xff, 0xff, 0xff, 0xff, 0x01],
            ),
        ];
        for (value, bytes) in cases {
            let mut writer = Writer::default();
            writer.varuint(value);
            assert_eq!(writer.out, bytes, "{value}");
            let mut reader = Reader::new(bytes);
            assert_eq!(reader.varuint(), Ok(value));
            assert_eq!(reader.remaining(), 0);
        }
        // a number that takes more bytes than it needs still reads
        assert_eq!(Reader::new(&[0x80, 0x00]).varuint(), Ok(0));
        assert_eq!(Reader::new(&[0x80]).varuint(), Err(BlockError::ShortRead));
        assert_eq!(Reader::new(&[]).varuint(), Err(BlockError::ShortRead));
        let ten_and_more = [
            0x80, 0x80, 0x80, 0x80, 0x80, 0x80, 0x80, 0x80, 0x80, 0x80, 0x01,
        ];
        assert_eq!(
            Reader::new(&ten_and_more).varuint(),
            Err(BlockError::VaruintOverflow)
        );
    }

    #[test]
    fn peeks_without_consuming() {
        let mut writer = Writer::default();
        writer.tagged_u32(3, 7);
        let mut reader = Reader::new(&writer.out);
        assert!(reader.has_tag(3, TAG_BYTE4));
        assert!(!reader.has_tag(2, TAG_BYTE4));
        assert_eq!(reader.tagged_u32(3).unwrap(), 7);
        assert!(!reader.has_tag(3, TAG_BYTE4));
    }

    #[test]
    fn bounds_reads_to_the_subblock() {
        let mut writer = Writer::default();
        writer.subblock(1, |inner| inner.u8(9));
        writer.u8(10);
        let mut reader = Reader::new(&writer.out);
        let error = reader.subblock(1, Reader::u16).unwrap_err();
        std::assert_matches!(error, BlockError::ShortRead);
    }

    #[test]
    fn rejects_an_unread_subblock_tail() {
        let mut writer = Writer::default();
        writer.subblock(1, |inner| inner.u16(9));
        let mut reader = Reader::new(&writer.out);
        let error = reader.subblock(1, Reader::u8).unwrap_err();
        std::assert_matches!(error, BlockError::SubblockUnread);
    }

    #[test]
    fn rejects_a_subblock_longer_than_its_parent() {
        let bytes = [0x1c, 0xff, 0, 0, 0];
        let error = Reader::new(&bytes)
            .subblock(1, |inner| Ok(inner.rest().len()))
            .unwrap_err();
        std::assert_matches!(error, BlockError::SubblockTooLong);
    }

    #[test]
    fn rejects_mismatched_tags_and_booleans() {
        let mut writer = Writer::default();
        writer.tagged_u8(1, 2);
        let error = Reader::new(&writer.out).tagged_bool(1).unwrap_err();
        std::assert_matches!(error, BlockError::NotABoolean);
        let error = Reader::new(&writer.out).tagged_u32(1).unwrap_err();
        std::assert_matches!(error, BlockError::Tag);
        let mut writer = Writer::default();
        writer.tagged_id(2, CrdtId::new(1, 300));
        assert_eq!(
            Reader::new(&writer.out).tagged_id(2).unwrap(),
            CrdtId::new(1, 300)
        );
    }

    #[test]
    fn bounds_lengths_by_what_remains() {
        let mut writer = Writer::default();
        writer.length(4);
        writer.bytes(&[1, 2, 3]);
        assert_eq!(
            Reader::new(&writer.out).length(),
            Err(BlockError::LengthTooLarge)
        );
    }
}
