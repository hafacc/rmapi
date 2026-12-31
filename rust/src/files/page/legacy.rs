//! version 3 and 5 pages, a list of layers of strokes

use super::ReadError;
use super::codes::{Color, Pen};
use super::editable::{EncodedStroke, PointBytes};
use super::layer::{DrawnId, LastingId, StrokeRef};
use super::model::{Bounds, PointEncoding, Slot, next_stamp};
use super::v6::{CrdtId, FloatPoint, HEADER_LENGTH, read_float_point};
use super::v6_write::write_float_point;
use super::wire::{BlockError, Reader, Writer};
use std::ops::Range;

impl From<BlockError> for ReadError {
    // a version 3 or 5 page is read in fixed-size parts, which fail only where the bytes end
    fn from(_: BlockError) -> Self {
        Self::TooShort
    }
}

/// the fewest bytes in a layer
const MIN_LAYER_LENGTH: usize = 4;
/// the fewest bytes in a stroke
const MIN_STROKE_LENGTH: usize = 20;
/// the bytes in a point
const POINT_LENGTH: usize = 24;

/// the start of every `.rm` header, before the version digit
const HEADER_PREFIX: &[u8] = b"reMarkable .lines file, version=";

/// the version of a version 3 or 5 page, or `None` for a version 6 page
pub(crate) fn legacy_version(bytes: &[u8]) -> Result<Option<LegacyVersion>, ReadError> {
    let Some(header) = bytes.first_chunk::<HEADER_LENGTH>() else {
        return Err(ReadError::TooShort);
    };
    match header.strip_prefix(HEADER_PREFIX).and_then(<[u8]>::first) {
        Some(b'3') => Ok(Some(LegacyVersion::V3)),
        Some(b'5') => Ok(Some(LegacyVersion::V5)),
        Some(b'6') => Ok(None),
        Some(other) => Err(ReadError::UnsupportedVersion {
            version: char::from(*other),
        }),
        None => Err(ReadError::NotRm { header: *header }),
    }
}

/// the format of a version 3 or 5 page
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
#[non_exhaustive]
pub enum LegacyVersion {
    /// version 3
    V3,
    /// version 5
    V5,
}

impl LegacyVersion {
    /// the version's number, as the header spells it
    #[must_use]
    pub const fn number(self) -> u8 {
        match self {
            Self::V3 => 3,
            Self::V5 => 5,
        }
    }
}

/// a version 3 or 5 page
#[derive(Debug, Clone, PartialEq)]
#[non_exhaustive]
pub struct LegacyPage {
    /// the header as read
    pub header: [u8; HEADER_LENGTH],
    /// the format
    pub version: LegacyVersion,
    /// the layers, back to front
    pub layers: Vec<LegacyLayer>,
    /// bytes after the last layer
    pub trailing: Vec<u8>,
}

/// a layer of a version 3 or 5 page
#[derive(Debug, Clone, PartialEq, Default)]
#[non_exhaustive]
pub struct LegacyLayer {
    /// the strokes, in drawing order
    pub strokes: Vec<LegacyStroke>,
}

/// a stroke of a version 3 or 5 page
#[derive(Debug, Clone, PartialEq)]
#[non_exhaustive]
pub struct LegacyStroke {
    /// the tool
    pub pen: Pen,
    /// the color
    pub color: Color,
    /// an unexplained word, normally zero
    pub reserved: u32,
    /// the base width
    pub width: f32,
    /// the unexplained word version 5 added
    pub reserved_v5: u32,
    /// the points, from the page's top left, in the units of [`FloatPoint`]
    pub points: Vec<FloatPoint>,
}

impl LegacyStroke {
    /// a stroke of `points` drawn with `pen` in `color` at base width `width`, with both
    /// unexplained words zero
    #[must_use]
    pub const fn new(pen: Pen, color: Color, width: f32, points: Vec<FloatPoint>) -> Self {
        Self {
            pen,
            color,
            reserved: 0,
            width,
            reserved_v5: 0,
            points,
        }
    }
}

impl LegacyLayer {
    /// a layer of `strokes`
    #[must_use]
    pub const fn new(strokes: Vec<LegacyStroke>) -> Self {
        Self { strokes }
    }
}

impl LegacyPage {
    /// a page of `version` with `layers`, its header as the tablet writes it and nothing after
    #[must_use]
    pub fn new(version: LegacyVersion, layers: Vec<LegacyLayer>) -> Self {
        let mut header = [b' '; HEADER_LENGTH];
        let digit = match version {
            LegacyVersion::V3 => b'3',
            LegacyVersion::V5 => b'5',
        };
        let spelled = [HEADER_PREFIX, &[digit]].concat();
        if let Some(start) = header.get_mut(..spelled.len()) {
            start.copy_from_slice(&spelled);
        }
        Self {
            header,
            version,
            layers,
            trailing: Vec::new(),
        }
    }

    pub(super) fn read(bytes: &[u8], version: LegacyVersion) -> Result<Self, ReadError> {
        let Some((header, body)) = bytes.split_first_chunk::<HEADER_LENGTH>() else {
            return Err(ReadError::TooShort);
        };
        let header = *header;
        let mut reader = Reader::new(body);
        let layers = read_counted(&mut reader, MIN_LAYER_LENGTH, |reader| {
            Ok(LegacyLayer {
                strokes: read_counted(reader, MIN_STROKE_LENGTH, |reader| {
                    read_stroke(reader, version)
                })?,
            })
        })?;
        Ok(Self {
            header,
            version,
            layers,
            trailing: reader.rest().to_vec(),
        })
    }

    /// the page as bytes
    #[must_use]
    pub fn to_bytes(&self) -> Vec<u8> {
        let mut writer = Writer::default();
        writer.bytes(&self.header);
        writer.u32(count(self.layers.len()));
        for layer in &self.layers {
            writer.u32(count(layer.strokes.len()));
            for stroke in &layer.strokes {
                writer.u32(stroke.pen.code());
                writer.u32(stroke.color.code());
                writer.u32(stroke.reserved);
                writer.f32(stroke.width);
                if self.version == LegacyVersion::V5 {
                    writer.u32(stroke.reserved_v5);
                }
                writer.u32(count(stroke.points.len()));
                for point in &stroke.points {
                    write_float_point(&mut writer, point);
                }
            }
        }
        writer.bytes(&self.trailing);
        writer.out
    }
}

/// the author number of the ids a version 3 or 5 page's layers and strokes are given
const LEGACY_AUTHOR: u8 = 1;

/// a version 3 or 5 page, with its strokes laid out to read as a version 6 page's
#[derive(Debug, Clone)]
pub(crate) struct HeldLegacy {
    pub(crate) page: LegacyPage,
    /// the stamp of the handles it gives, which a clone keeps, as the strokes never change
    stamp: u32,
    /// every stroke's points in drawing order, as a version 1 stroke block encodes them
    points: Vec<[u8; POINT_LENGTH]>,
    strokes: Vec<HeldStroke>,
    /// each layer's strokes, as indexes into `strokes`
    layers: Vec<Range<u32>>,
}

#[derive(Debug, Clone)]
struct HeldStroke {
    pen: Pen,
    color: Color,
    width: f32,
    points: Range<usize>,
    bounds: Option<Bounds>,
}

impl HeldLegacy {
    pub(crate) fn new(page: LegacyPage) -> Self {
        let mut points = Vec::new();
        let mut strokes = Vec::new();
        let mut layers = Vec::with_capacity(page.layers.len());
        for layer in &page.layers {
            let first = count(strokes.len());
            for stroke in &layer.strokes {
                let start = points.len();
                points.extend(stroke.points.iter().map(encode_point));
                let encoded = points.get(start..).unwrap_or_default();
                strokes.push(HeldStroke {
                    pen: stroke.pen,
                    color: stroke.color,
                    width: stroke.width,
                    points: start..points.len(),
                    bounds: Bounds::of(encoded.as_flattened(), PointEncoding::Float),
                });
            }
            layers.push(first..count(strokes.len()));
        }
        Self {
            page,
            stamp: next_stamp(),
            points,
            strokes,
            layers,
        }
    }

    /// the nodes that stand for the layers, back to front
    pub(crate) fn layer_nodes(&self) -> impl Iterator<Item = CrdtId> + use<> {
        (1..=u64::try_from(self.layers.len()).unwrap_or(u64::MAX))
            .map(|counter| CrdtId::new(LEGACY_AUTHOR, counter))
    }

    /// the strokes of the layer `node` stands for, as indexes
    fn layer_strokes(&self, node: CrdtId) -> Range<u32> {
        let index = (node.author == LEGACY_AUTHOR)
            .then(|| node.counter.checked_sub(1))
            .flatten()
            .and_then(|index| usize::try_from(index).ok());
        index
            .and_then(|index| self.layers.get(index))
            .cloned()
            .unwrap_or(0..0)
    }

    /// the handles of the strokes of the layer `node` stands for, in drawing order
    pub(crate) fn slots(&self, node: CrdtId) -> impl Iterator<Item = Slot> + use<> {
        let page = self.stamp;
        self.layer_strokes(node)
            .map(move |index| Slot { page, index })
    }

    /// whether `handle` names a stroke of the layer `node` stands for
    pub(crate) fn holds(&self, node: CrdtId, handle: Slot) -> bool {
        handle.page == self.stamp && self.layer_strokes(node).contains(&handle.index)
    }

    /// the stroke a handle names, whose id is its place among all the page's strokes
    pub(crate) fn stroke(&self, handle: Slot) -> Option<StrokeRef<'_>> {
        if handle.page != self.stamp {
            return None;
        }
        let held = self.strokes.get(usize::try_from(handle.index).ok()?)?;
        let points = self.points.get(held.points.clone())?;
        let id = CrdtId::new(LEGACY_AUTHOR, u64::from(handle.index).saturating_add(1));
        Some(StrokeRef {
            handle,
            id: DrawnId::of(LastingId::of(id, None)),
            stroke: EncodedStroke {
                pen: held.pen,
                color: held.color,
                color_rgba: None,
                thickness_scale: f64::from(held.width),
                starting_length: 0.0,
                points: PointBytes::of(PointEncoding::Float, points.as_flattened()),
            },
            bounds: held.bounds,
        })
    }
}

fn encode_point(point: &FloatPoint) -> [u8; POINT_LENGTH] {
    let FloatPoint {
        x,
        y,
        speed,
        direction,
        width,
        pressure,
    } = *point;
    let mut bytes = [0; POINT_LENGTH];
    let values = [x, y, speed, direction, width, pressure];
    for (field, value) in bytes.as_chunks_mut().0.iter_mut().zip(values) {
        *field = value.to_le_bytes();
    }
    bytes
}

fn count(length: usize) -> u32 {
    u32::try_from(length).unwrap_or(u32::MAX)
}

/// read a `u32` count and then that many elements
fn read_counted<T>(
    reader: &mut Reader<'_>,
    min_length: usize,
    mut read: impl FnMut(&mut Reader<'_>) -> Result<T, ReadError>,
) -> Result<Vec<T>, ReadError> {
    let declared = reader.u32()?;
    let fits = usize::try_from(declared)
        .ok()
        .filter(|elements| elements.saturating_mul(min_length) <= reader.remaining());
    let Some(elements) = fits else {
        return Err(ReadError::CountTooLarge {
            count: declared,
            remaining: reader.remaining(),
        });
    };
    std::iter::repeat_with(|| read(reader))
        .take(elements)
        .collect()
}

fn read_stroke(reader: &mut Reader<'_>, version: LegacyVersion) -> Result<LegacyStroke, ReadError> {
    let pen = Pen::from_code(reader.u32()?);
    let color = Color::from_code(reader.u32()?);
    let reserved = reader.u32()?;
    let width = reader.f32()?;
    let reserved_v5 = match version {
        LegacyVersion::V3 => 0,
        LegacyVersion::V5 => reader.u32()?,
    };
    let points = read_counted(reader, POINT_LENGTH, |reader| Ok(read_float_point(reader)?))?;
    Ok(LegacyStroke {
        pen,
        color,
        reserved,
        width,
        reserved_v5,
        points,
    })
}
