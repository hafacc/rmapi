//! the [`PageHighlight`] a page's highlights are read as, from either file that holds them

use crate::files::HighlightFragment;
use crate::files::page::{Color, HighlightRef, Rectangle};

/// which file a [`PageHighlight`] is from, which says how its rectangles are placed
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
#[non_exhaustive]
pub enum HighlightSource {
    /// the page's `.rm` file, its rectangles placed as the page's points are
    Page,
    /// the `.highlights` file older firmware wrote, its rectangles placed as
    /// [`Transform::highlight_rect`](crate::files::page::Transform::highlight_rect) says
    Highlights,
}

/// a highlighted passage of a page
#[derive(Debug, Clone, PartialEq)]
#[non_exhaustive]
pub struct PageHighlight {
    /// the highlighted text
    pub text: String,
    /// the color
    pub color: Color,
    /// the character offset into the page's text, if known
    pub start: Option<u32>,
    /// the number of characters highlighted, if known
    pub length: Option<u32>,
    /// the rectangles it covers
    pub rectangles: Vec<Rectangle>,
    /// the file it is from
    pub source: HighlightSource,
}

impl PageHighlight {
    /// a highlight the page's `.rm` file holds
    pub(crate) fn drawn(highlight: HighlightRef<'_>) -> Self {
        Self {
            text: highlight.text().to_owned(),
            color: highlight.color(),
            start: highlight.start(),
            length: highlight.length(),
            rectangles: highlight.rectangles().collect(),
            source: HighlightSource::Page,
        }
    }

    /// one fragment of a passage the `.highlights` file lists
    pub(crate) fn listed(fragment: &HighlightFragment) -> Self {
        Self {
            text: fragment.text.clone(),
            color: fragment.color,
            start: Some(fragment.start),
            length: Some(fragment.length),
            rectangles: fragment.rects.iter().map(Rectangle::from).collect(),
            source: HighlightSource::Highlights,
        }
    }
}
