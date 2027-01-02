//! how far a [`Page`]'s strokes, highlights and typed text reach

use super::codes::Tool;
use super::editable::{Page, PointBytes};
use super::layout::finite;
use super::model::{Bounds, PointEncoding};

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
    let bytes = points.stored();
    match points.encoding() {
        PointEncoding::Float => bytes
            .as_chunks::<24>()
            .0
            .iter()
            .map(|point| {
                let [.., one, two, three, four, _, _, _, _] = *point;
                f32::from_le_bytes([one, two, three, four])
            })
            .filter(|width| width.is_finite())
            .fold(0.0, f32::max),
        PointEncoding::Packed => bytes
            .as_chunks::<14>()
            .0
            .iter()
            .map(|point| {
                let [_, _, _, _, _, _, _, _, _, _, low, high, _, _] = *point;
                f32::from(u16::from_le_bytes([low, high])) / 4.0
            })
            .fold(0.0, f32::max),
    }
}

impl Page {
    /// the smallest rectangle holding everything drawn on the page, eraser strokes left out, in
    /// the units of its points, or `None` for a page with nothing on it
    ///
    /// A stroke's point whose place is not finite, NaN or infinite, is left out, and the rest
    /// of the stroke still counts.
    ///
    /// Items of a group anchored to the typed text count where the tablet shows them.
    ///
    /// Its `max_y`, when past the screen's height, is the height to give
    /// `template::PageSize::scrolled` for a page scrolled down. Typed text
    /// counts to the bottom of its last line.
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
                for rectangle in highlight.rectangles() {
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
        if let Some(text) = self.text_bounds() {
            hold(text);
        }
        bounds
    }

    /// the bounds of the typed text's box, down to the bottom of its last line, or `None` if it has
    /// no characters
    #[expect(
        clippy::cast_possible_truncation,
        reason = "a text box's place on a page, which an f32 holds near enough"
    )]
    fn text_bounds(&self) -> Option<Bounds> {
        let text = self.text().filter(|text| !text.is_empty())?;
        let text_box = text.text_box();
        let x = finite(text_box.x) as f32;
        Some(Bounds {
            min_x: x,
            min_y: finite(text_box.y) as f32,
            max_x: x + text_box.width,
            max_y: self.model()?.text_bottom()? as f32,
        })
    }
}
