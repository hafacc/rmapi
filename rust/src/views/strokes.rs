//! strokes to draw, buffer kind 2
//!
//! This is the one buffer a caller writes.
//!
//! ```text
//! header   0  preamble, kind 2
//!          8  u32  how many strokes
//!         12  u32  zero
//! strokes 16  32 bytes each, in the order to draw them
//! points      right after the strokes: every stroke's points, in the same order
//! ```
//!
//! A stroke:
//!
//! ```text
//!  0  u32  pen code
//!  4  u32  color code
//!  8  f64  thickness scale
//! 16  f32  starting length
//! 20  u32  color as 0xAARRGGBB, when flag 1 is set
//! 24  u8   flags: 1 has a 0xAARRGGBB color
//! 25  u8   point encoding to store: 1 or 2
//! 26  u16  zero
//! 28  u32  how many points
//! ```
//!
//! A point is six `f32`s: x, y, speed, width, direction, pressure, in the units the
//! encoding stores. Encoding 2, the tablet's own, stores speed and width as `u16` and
//! direction and pressure as `u8`, so those four are rounded toward zero and held within
//! the type's range. Encoding 1 stores all six as given.

use crate::files::page::{Color, EncodedStroke, Pen, PointBytes, PointEncoding};
use crate::views::read::{Malformed, Reader, offset_by};
use crate::views::writer::Writer;
use crate::views::{Kind, PREAMBLE};

const HEADER: usize = 16;
const STROKE: usize = 32;

/// the number of `f32`s in a point
pub const POINT_FIELDS: usize = 6;

/// the bytes a point takes in the buffer
const POINT: usize = POINT_FIELDS * 4;

const HAS_RGBA: u8 = 1;

/// a stroke read from a buffer, its points encoded as a page stores them
#[derive(Debug, Clone, PartialEq)]
pub struct StrokeBuf {
    /// the tool
    pub pen: Pen,
    /// the color
    pub color: Color,
    /// the color as `0xAARRGGBB`
    pub color_rgba: Option<u32>,
    /// the width, scaled
    pub thickness_scale: f64,
    /// the length at which the stroke starts
    pub starting_length: f32,
    /// how `points` is encoded
    pub encoding: PointEncoding,
    /// the points, encoded
    pub points: Vec<u8>,
}

impl StrokeBuf {
    /// the stroke as [`LayerMut::add_stroke`](crate::files::page::LayerMut::add_stroke) takes it
    #[must_use]
    pub fn as_stroke(&self) -> EncodedStroke<'_> {
        // the points were encoded whole
        let points = match self.encoding {
            PointEncoding::Float => PointBytes::float(&self.points),
            PointEncoding::Packed => PointBytes::packed(&self.points),
        }
        .unwrap_or(PointBytes::Packed(&[]));
        let mut stroke = EncodedStroke::new(self.pen, self.color, points);
        stroke.thickness_scale = self.thickness_scale;
        stroke.starting_length = self.starting_length;
        stroke.color_rgba = self.color_rgba;
        stroke
    }
}

#[expect(
    clippy::cast_possible_truncation,
    clippy::cast_sign_loss,
    reason = "a packed point stores integers, and `as` holds a float within the type's range"
)]
fn pack(point: [f32; POINT_FIELDS], out: &mut Vec<u8>) {
    let [x, y, speed, width, direction, pressure] = point;
    out.extend_from_slice(&x.to_le_bytes());
    out.extend_from_slice(&y.to_le_bytes());
    out.extend_from_slice(&(speed as u16).to_le_bytes());
    out.extend_from_slice(&(width as u16).to_le_bytes());
    out.push(direction as u8);
    out.push(pressure as u8);
}

fn float(point: [f32; POINT_FIELDS], out: &mut Vec<u8>) {
    let [x, y, speed, width, direction, pressure] = point;
    for field in [x, y, speed, direction, width, pressure] {
        out.extend_from_slice(&field.to_le_bytes());
    }
}

/// how a point is encoded as the page stores it
type Encode = fn([f32; POINT_FIELDS], &mut Vec<u8>);

/// decode the strokes a caller wrote
///
/// # Errors
/// [`Malformed`] if the bytes are not a buffer of strokes, or hold more or fewer points
/// than the strokes count.
pub fn decode(bytes: &[u8]) -> Result<Vec<StrokeBuf>, Malformed> {
    let reader = Reader::open(bytes, Kind::Strokes)?;
    let count = reader.index(PREAMBLE)?;
    let records = reader.table(HEADER, count, STROKE)?;
    let mut points_at = HEADER.saturating_add(count.saturating_mul(STROKE));
    let mut strokes = Vec::with_capacity(count);
    for at in records {
        let flags = reader.u8(offset_by(at, 24)?)?;
        let (encoding, put): (_, Encode) = match reader.u8(offset_by(at, 25)?)? {
            1 => (PointEncoding::Float, float),
            2 => (PointEncoding::Packed, pack),
            _ => return Err(Malformed::Value { at }),
        };
        let point_count = reader.index(offset_by(at, 28)?)?;
        let length = point_count
            .checked_mul(POINT)
            .ok_or(Malformed::Value { at })?;
        let given = reader.bytes(points_at, length)?;
        points_at = offset_by(points_at, length)?;
        let mut points = Vec::with_capacity(point_count.saturating_mul(encoding.point_size()));
        for chunk in given.as_chunks::<POINT>().0 {
            let mut point = [0.0f32; POINT_FIELDS];
            for (field, bytes) in point.iter_mut().zip(chunk.as_chunks::<4>().0) {
                *field = f32::from_le_bytes(*bytes);
            }
            put(point, &mut points);
        }
        strokes.push(StrokeBuf {
            pen: Pen::from_code(reader.u32(at)?),
            color: Color::from_code(reader.u32(offset_by(at, 4)?)?),
            color_rgba: (flags & HAS_RGBA != 0).then_some(reader.u32(offset_by(at, 20)?)?),
            thickness_scale: reader.f64(offset_by(at, 8)?)?,
            starting_length: reader.f32(offset_by(at, 16)?)?,
            encoding,
            points,
        });
    }
    if points_at == bytes.len() {
        Ok(strokes)
    } else {
        Err(Malformed::Length {
            declared: points_at,
            actual: bytes.len(),
        })
    }
}

/// a stroke to write into a buffer
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct StrokeSpec<'points> {
    /// the tool
    pub pen: Pen,
    /// the color
    pub color: Color,
    /// the color as `0xAARRGGBB`
    pub color_rgba: Option<u32>,
    /// the width, scaled
    pub thickness_scale: f64,
    /// the length at which the stroke starts
    pub starting_length: f32,
    /// how the page is to store the points
    pub encoding: PointEncoding,
    /// the points: x, y, speed, width, direction, pressure
    pub points: &'points [[f32; POINT_FIELDS]],
}

/// encode strokes as a caller in another language does
#[must_use]
pub fn encode(strokes: &[StrokeSpec<'_>]) -> Vec<u8> {
    let fixed = HEADER.saturating_add(STROKE.saturating_mul(strokes.len()));
    let mut writer = Writer::new(Kind::Strokes, fixed);
    writer.fixed.index(strokes.len());
    writer.fixed.u32(0);
    for stroke in strokes {
        let out = &mut writer.fixed;
        out.u32(stroke.pen.code());
        out.u32(stroke.color.code());
        out.f64(stroke.thickness_scale);
        out.f32(stroke.starting_length);
        out.u32(stroke.color_rgba.unwrap_or_default());
        out.u8(if stroke.color_rgba.is_some() {
            HAS_RGBA
        } else {
            0
        });
        out.u8(match stroke.encoding {
            PointEncoding::Float => 1,
            PointEncoding::Packed => 2,
        });
        out.zeros(2);
        out.index(stroke.points.len());
        for point in stroke.points {
            for field in point {
                writer.tail.f32(*field);
            }
        }
    }
    writer.finish()
}
