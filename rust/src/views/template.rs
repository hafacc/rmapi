//! a template laid out for a page, buffer kind 5
//!
//! ```text
//! header   0  preamble, kind 5
//!          8  f32  width
//!         12  f32  height
//!         16  4 zero bytes
//!         20  u32  how many marks
//!         24  u32  how many steps
//!         28  u32  the offset of the coordinates
//! marks   32  32 bytes each, in the order to draw them
//! steps       right after the marks: one byte for each step of every shape, in order
//! coords      at the offset in the header, a multiple of four: f32s, for each shape in
//!             order its steps' coordinates and then its dash lengths
//! texts       after the coordinates: what the texts point at
//! ```
//!
//! A step is `M` (two coordinates, x and y), `L` (two), `C` (six: x1, y1, x2, y2, x, y)
//! or `Z` (none), as the ASCII byte of its letter.
//!
//! A shape:
//!
//! ```text
//!  0  u8   1
//!  1  u8   flags: 1 stroked, 2 filled
//!  2  u16  zero
//!  4  u32  stroke color as 0xAARRGGBB, when stroked
//!  8  u32  fill color as 0xAARRGGBB, when filled
//! 12  f32  stroke width
//! 16  u32  the index of its first step
//! 20  u32  how many steps
//! 24  u32  the index of its first coordinate
//! 28  u32  how many dash lengths, right after its steps' coordinates; 0 for a solid stroke
//! ```
//!
//! A text:
//!
//! ```text
//!  0  u8   2
//!  1  u8   flags: 1 bold
//!  2  u16  zero
//!  4  u32  color as 0xAARRGGBB
//!  8  u32  zero
//! 12  f32  font size
//! 16  text the text
//! 24  f32  x of the start of its baseline
//! 28  f32  y of its baseline
//! ```

use crate::files::template::{Drawing, MIN_DASH_PATTERN, Mark, PathStep, Rgba};
use crate::views::read::{Malformed, Reader, offset_by};
use crate::views::writer::Writer;
use crate::views::{Kind, PREAMBLE};

const HEADER: usize = 32;
const MARK: usize = 32;

const SHAPE: u8 = 1;
const TEXT: u8 = 2;

const STROKED: u8 = 1;
const FILLED: u8 = 2;
const BOLD: u8 = 1;

/// the letter and coordinates of a step
const fn step_parts(step: &PathStep) -> (u8, [f32; 6], usize) {
    match *step {
        PathStep::MoveTo { x, y } => (b'M', [x, y, 0.0, 0.0, 0.0, 0.0], 2),
        PathStep::LineTo { x, y } => (b'L', [x, y, 0.0, 0.0, 0.0, 0.0], 2),
        PathStep::CubicTo {
            x1,
            y1,
            x2,
            y2,
            x,
            y,
        } => (b'C', [x1, y1, x2, y2, x, y], 6),
        PathStep::Close => (b'Z', [0.0; 6], 0),
    }
}

/// encode a drawing for a binding to read
#[must_use]
pub fn encode(drawing: &Drawing) -> Vec<u8> {
    let marks = drawing.marks();
    let fixed = HEADER.saturating_add(MARK.saturating_mul(marks.len()));
    let mut writer = Writer::new(Kind::Template, fixed);
    let mut steps = Vec::new();
    let mut coordinates = Vec::new();
    for mark in drawing.marks() {
        if let Mark::Shape(shape) = mark {
            for step in shape.steps {
                let (letter, values, count) = step_parts(step);
                steps.push(letter);
                coordinates.extend(values.iter().take(count));
            }
            coordinates.extend(shape.dash);
        }
    }
    writer.tail.raw(&steps);
    while !writer.tail.len().is_multiple_of(4) {
        writer.tail.u8(0);
    }
    let coordinates_at = writer.tail_offset();
    for value in &coordinates {
        writer.tail.f32(*value);
    }
    writer.fixed.f32(drawing.width());
    writer.fixed.f32(drawing.height());
    writer.fixed.zeros(4);
    writer.fixed.index(marks.len());
    writer.fixed.index(steps.len());
    writer.fixed.u32(coordinates_at);
    let (mut step, mut coordinate) = (0usize, 0usize);
    for mark in drawing.marks() {
        match mark {
            Mark::Shape(shape) => {
                let flags = (if shape.stroke.is_some() { STROKED } else { 0 })
                    | (if shape.fill.is_some() { FILLED } else { 0 });
                let out = &mut writer.fixed;
                out.u8(SHAPE);
                out.u8(flags);
                out.zeros(2);
                out.u32(shape.stroke.map_or(0, Rgba::to_argb));
                out.u32(shape.fill.map_or(0, Rgba::to_argb));
                out.f32(shape.stroke_width);
                out.index(step);
                out.index(shape.steps.len());
                out.index(coordinate);
                out.index(shape.dash.len());
                step = step.saturating_add(shape.steps.len());
                coordinate = shape.steps.iter().fold(coordinate, |sum, step| {
                    let (_, _, count) = step_parts(step);
                    sum.saturating_add(count)
                });
                coordinate = coordinate.saturating_add(shape.dash.len());
            }
            Mark::Text(text) => {
                let placed = writer.text(Some(text.text));
                let out = &mut writer.fixed;
                out.u8(TEXT);
                out.u8(if text.bold { BOLD } else { 0 });
                out.zeros(2);
                out.u32(text.color.to_argb());
                out.zeros(4);
                out.f32(text.font_size);
                out.text(placed);
                out.f32(text.x);
                out.f32(text.y);
            }
        }
    }
    writer.finish()
}

/// the `f32` at `at`, refused unless `allowed`
fn checked(
    reader: &Reader<'_>,
    at: usize,
    allowed: impl Fn(f32) -> bool,
) -> Result<f32, Malformed> {
    let value = reader.f32(at)?;
    if allowed(value) {
        Ok(value)
    } else {
        Err(Malformed::Value { at })
    }
}

/// a size above 0
fn positive(value: f32) -> bool {
    value.is_finite() && value > 0.0
}

/// a width or length of 0 or more
fn non_negative(value: f32) -> bool {
    value.is_finite() && value >= 0.0
}

/// decode a drawing a binding was given
///
/// It holds to what [`Template::layout`] guarantees of a drawing: its size, coordinates,
/// widths and lengths finite, its size and font sizes above 0, its widths and dash lengths
/// 0 or more, and a dash pattern's lengths adding up to at least [`MIN_DASH_PATTERN`].
///
/// # Errors
/// [`Malformed`] if the bytes are not a buffer of a drawing.
///
/// [`Template::layout`]: crate::files::Template::layout
pub fn decode(bytes: &[u8]) -> Result<Drawing, Malformed> {
    let reader = Reader::open(bytes, Kind::Template)?;
    let mut drawing = Drawing::empty(
        checked(&reader, PREAMBLE, positive)?,
        checked(&reader, 12, positive)?,
    );
    let count = reader.index(20)?;
    let step_count = reader.index(24)?;
    let coordinates_at = reader.index(28)?;
    let records = reader.table(HEADER, count, MARK)?;
    let steps_at = HEADER.saturating_add(count.saturating_mul(MARK));
    let letters = reader.bytes(steps_at, step_count)?;
    let color = |at: usize, present: bool| -> Result<Option<Rgba>, Malformed> {
        Ok(present.then_some(Rgba::from_argb(reader.u32(at)?)))
    };
    for at in records {
        let flags = reader.u8(offset_by(at, 1)?)?;
        match reader.u8(at)? {
            SHAPE => {
                let first = reader.index(offset_by(at, 16)?)?;
                let length = reader.index(offset_by(at, 20)?)?;
                let mut coordinate = reader.index(offset_by(at, 24)?)?;
                let letters = first
                    .checked_add(length)
                    .and_then(|end| letters.get(first..end))
                    .ok_or(Malformed::Value { at })?;
                let dashes = reader.index(offset_by(at, 28)?)?;
                let mut steps = Vec::with_capacity(letters.len());
                let mut next = || -> Result<f32, Malformed> {
                    let value = checked(
                        &reader,
                        offset_by(
                            coordinates_at,
                            coordinate.checked_mul(4).ok_or(Malformed::Value { at })?,
                        )?,
                        f32::is_finite,
                    )?;
                    coordinate = coordinate.saturating_add(1);
                    Ok(value)
                };
                for letter in letters {
                    steps.push(match letter {
                        b'M' => PathStep::MoveTo {
                            x: next()?,
                            y: next()?,
                        },
                        b'L' => PathStep::LineTo {
                            x: next()?,
                            y: next()?,
                        },
                        b'C' => PathStep::CubicTo {
                            x1: next()?,
                            y1: next()?,
                            x2: next()?,
                            y2: next()?,
                            x: next()?,
                            y: next()?,
                        },
                        b'Z' => PathStep::Close,
                        _ => return Err(Malformed::Value { at: steps_at }),
                    });
                }
                let dash = std::iter::repeat_with(&mut next)
                    .take(dashes)
                    .collect::<Result<Vec<_>, _>>()?;
                if dash.iter().any(|length| *length < 0.0)
                    || (!dash.is_empty() && dash.iter().sum::<f32>() < MIN_DASH_PATTERN)
                {
                    return Err(Malformed::Value { at });
                }
                drawing.push_shape(
                    steps,
                    dash,
                    checked(&reader, offset_by(at, 12)?, non_negative)?,
                    color(offset_by(at, 4)?, flags & STROKED != 0)?,
                    color(offset_by(at, 8)?, flags & FILLED != 0)?,
                );
            }
            TEXT => {
                let text = reader.text(offset_by(at, 16)?)?.unwrap_or_default();
                drawing.push_text(
                    text,
                    checked(&reader, offset_by(at, 24)?, f32::is_finite)?,
                    checked(&reader, offset_by(at, 28)?, f32::is_finite)?,
                    checked(&reader, offset_by(at, 12)?, positive)?,
                    flags & BOLD != 0,
                );
            }
            _ => return Err(Malformed::Value { at }),
        }
    }
    Ok(drawing)
}
