//! how far a [`Page`]'s strokes, highlights and typed text reach

use super::codes::Tool;
use super::editable::{Page, PointBytes};
use super::model::Bounds;
use super::text::Text;
use super::v6::ParagraphStyle;

/// the height of a line of typed text of `style`, in page units
// unconfirmed against the tablet: the heights renderers of the format use
const fn line_height(style: Option<ParagraphStyle>) -> f32 {
    match style {
        Some(ParagraphStyle::Heading) => 150.0,
        _ => 71.0,
    }
}

/// the width a character of typed text of `style` is taken to take, in page units, to count
/// the lines a paragraph wraps onto
// unconfirmed against the tablet: about the widest of the tablet's fonts, so lines are not
// undercounted
const fn char_width(style: Option<ParagraphStyle>) -> f32 {
    match style {
        Some(ParagraphStyle::Heading) => 36.0,
        _ => 18.0,
    }
}

impl Bounds {
    /// the smallest bounds holding these and `other`
    const fn union(self, other: Self) -> Self {
        Self {
            min_x: self.min_x.min(other.min_x),
            min_y: self.min_y.min(other.min_y),
            max_x: self.max_x.max(other.max_x),
            max_y: self.max_y.max(other.max_y),
        }
    }

    /// these bounds grown by `margin` on every side
    fn grown(self, margin: f32) -> Self {
        Self {
            min_x: self.min_x - margin,
            min_y: self.min_y - margin,
            max_x: self.max_x + margin,
            max_y: self.max_y + margin,
        }
    }
}

/// the widest a stroke's points are drawn, its widths that are not finite left out, or 0 if
/// none is left
fn widest(points: PointBytes<'_>) -> f32 {
    let finite = |width: &f32| width.is_finite();
    match points {
        PointBytes::Float(points) => points
            .iter()
            .map(|point| {
                let [.., one, two, three, four, _, _, _, _] = *point;
                f32::from_le_bytes([one, two, three, four])
            })
            .filter(finite)
            .fold(0.0, f32::max),
        PointBytes::Packed(points) => points
            .iter()
            .map(|point| {
                let [_, _, _, _, _, _, _, _, _, _, low, high, _, _] = *point;
                f32::from(u16::from_le_bytes([low, high])) / 4.0
            })
            .fold(0.0, f32::max),
    }
}

/// the bounds typed text takes, its lines counted at a character width, or `None` if it has
/// no characters
#[expect(
    clippy::cast_precision_loss,
    reason = "a character count of a page's text, far below 2^24"
)]
fn text_bounds(text: Text<'_>) -> Option<Bounds> {
    if text.is_empty() {
        return None;
    }
    let text_box = text.text_box();
    let mut styles = text.paragraph_styles().map(|(_, style)| style);
    let mut height = 0.0f32;
    let mut paragraph = 0usize;
    let mut close = |chars: usize, style: Option<ParagraphStyle>| {
        let per_line = (text_box.width / char_width(style)).floor().max(1.0);
        let lines = (chars as f32 / per_line).ceil().max(1.0);
        height = lines.mul_add(line_height(style), height);
    };
    let mut style = styles.next().flatten();
    for one in text.chars() {
        if one == '\n' {
            close(paragraph, style);
            paragraph = 0;
            style = styles.next().flatten();
        } else {
            paragraph = paragraph.saturating_add(1);
        }
    }
    close(paragraph, style);
    #[expect(
        clippy::cast_possible_truncation,
        reason = "a text box's place on a page, which an f32 holds near enough"
    )]
    let (x, y) = (text_box.x as f32, text_box.y as f32);
    Some(Bounds {
        min_x: x,
        min_y: y,
        max_x: x + text_box.width,
        max_y: y + height,
    })
}

impl Page {
    /// the smallest rectangle holding everything drawn on the page, eraser strokes left out, in
    /// the units of its points, or `None` for a page with nothing on it
    ///
    /// A stroke's point whose place is not finite, NaN or infinite, is left out, and the rest
    /// of the stroke still counts.
    ///
    /// Its `max_y`, when past the screen's height, is the height to give
    /// `template::PageSize::scrolled` for a page scrolled down. Typed text's height is
    /// estimated, so it may be taller than the tablet draws it.
    #[must_use]
    pub fn content_bounds(&self) -> Option<Bounds> {
        let mut bounds: Option<Bounds> = None;
        let mut hold = |more: Bounds| {
            if [more.min_x, more.min_y, more.max_x, more.max_y]
                .iter()
                .all(|edge| edge.is_finite())
            {
                bounds = Some(bounds.map_or(more, |held| held.union(more)));
            }
        };
        for slot in self.layers().flat_map(|layer| layer.drawn()) {
            if let Some(stroke) = self.stroke(slot) {
                let erases = stroke.stroke().pen.tool().is_some_and(Tool::is_eraser);
                if !erases && let Some(drawn) = stroke.bounds() {
                    hold(drawn.grown(widest(stroke.stroke().points) / 2.0));
                }
            } else if let Some(highlight) = self.highlight(slot) {
                for rectangle in &highlight.highlight().rectangles {
                    #[expect(
                        clippy::cast_possible_truncation,
                        reason = "a place on a page, which an f32 holds near enough"
                    )]
                    let (x, y) = (rectangle.x as f32, rectangle.y as f32);
                    #[expect(
                        clippy::cast_possible_truncation,
                        reason = "a size on a page, which an f32 holds near enough"
                    )]
                    let (width, height) = (rectangle.width as f32, rectangle.height as f32);
                    hold(Bounds {
                        min_x: x.min(x + width),
                        min_y: y.min(y + height),
                        max_x: x.max(x + width),
                        max_y: y.max(y + height),
                    });
                }
            }
        }
        if let Some(text) = self.text().and_then(text_bounds) {
            hold(text);
        }
        bounds
    }
}
