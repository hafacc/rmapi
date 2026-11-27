//! a template laid out for a page: the lines, shapes and text it draws
//!
//! A [`Template`] is a drawing written as rules: constants worked out against the screen's
//! size, and groups that tile their children across the page, paths and text placed by
//! them. [`Template::layout`] works the rules out for a screen and page of given sizes and
//! returns a [`Drawing`], the [`Mark`]s to draw in order, in the page's pixels. The app
//! draws them.
//!
//! A page names its template in its `.content`. [`PageTemplate::parse`] reads that name:
//! one of the tablet's papers, such as `P Lines small`, `Isometric` or `LS Week`, is a
//! [`Paper`], whose [`template`](Paper::template) is rmapi's own version of it in the same
//! format, and `<id>:p` or `<id>:l` is a template item of the account, which
//! [`ClientFiles::template`] reads. Either lays out the same way. Any other name is a
//! template the tablet holds that rmapi has no version of.
//!
//! # What a template holds
//!
//! - `constants`, a list of one-name objects worked out in order, so a later one may use an
//!   earlier one. A value is a number, an expression, or a color `"#rrggbb"` a path may name.
//! - An expression is a string of numbers, names, `+ - * / %`, comparisons, `! && ||`,
//!   `? :` and parentheses, read as JavaScript reads them, with true as 1. Its names are the
//!   constants, `templateWidth` and `templateHeight`, the upright screen's size,
//!   `paperOriginX` (`templateWidth / 2 - templateHeight / 2`) and `paperOriginY` (0),
//!   `parentWidth` and `parentHeight`, the size of the group around it, and in a text's
//!   `position`, `textWidth`, the width of its own text. rmapi adds `pageLeft`, the page's
//!   left edge: 0 on an upright page, and `paperOriginX` on a landscape one, where the
//!   drawing is moved right to the middle of the wider page. The tablet's own files are not
//!   known to have a name for it, though its calligraphy papers start rules there.
//! - A `group` places its `children` at its `boundingBox`'s corner, and they see its size
//!   as `parentWidth` and `parentHeight`. Its `repeat` tiles it, `rows` down and `columns`
//!   across, one box apart: a count, `"down"` or `"right"` to the page's edge, `"up"` or
//!   `"left"` to the other edge, or `"infinite"` both ways. The page's edge is below the
//!   screen's once the page has been scrolled down. A count's whole part is taken, and a
//!   count below 1 (0, or less) lays the box once, as 1 does; the tablet's own files are
//!   not known to give one.
//! - A `path` is `data` of `M`, `L`, `C` and `Z` with their coordinates, stroked
//!   `strokeWidth` wide in `strokeColor`, and filled with `fillColor` when it has one. A
//!   path with no `strokeWidth` is a hairline, half a pixel wide and gray `#c0c0c0` unless
//!   it names a color, as the tablet draws one; with a width it is black unless it names a
//!   color. A width of 0 is the thinnest line the screen can draw, as in a PDF, and only
//!   when it names a color. `strokeDash`, a list of lengths (numbers or expressions),
//!   dashes the stroke: a dash, a gap, and so on in turn, from the start of each piece.
//!   Its lengths must add up to at least [`MIN_DASH_PATTERN`], half a pixel. It is rmapi's
//!   own key; the tablet's own files are not known to have one, though it
//!   dashes the rules of its calligraphy papers.
//! - A `text` is `text` set at `fontSize`, bold when `bold` is true, in black, with its
//!   `position` the start of its baseline.
//!
//! The tablet lays a template out on its upright screen, `templateWidth` the shorter side,
//! whichever way the page stands and whatever `orientation` the template gives itself. On a
//! page of a landscape notebook, wider than tall, the drawing is moved right to the middle,
//! and repeats fill the wider page; [`Template::layout`] says how to ask for one, with a
//! [`PageSize`].
//!
//! An item of another type is passed over. A color is `#rrggbb`, or `#rrggbbaa` with its
//! opacity last (unconfirmed: no template seen has one).
//!
//! `textWidth` is the width the tablet gives the text: the width of its ink, from the left
//! edge of the first glyph to the right edge of the last, in whole pixels, set with the
//! advance widths and kerning of reMarkable Sans, the tablet's font, held here with each
//! glyph's ink (the font itself is not). A character the font lacks is set as its
//! missing-glyph box, and a tab as a space.
//!
//! # Drawing the marks
//!
//! rmapi lays a template out but does not draw it. To draw a [`Drawing`] as the tablet
//! does:
//!
//! - Set [`Text`] in [IBM Plex Sans](https://github.com/IBM/plex), regular, or bold where
//!   [`bold`](Text::bold) is set. It is free under the Open Font License, and near
//!   reMarkable Sans, whose widths place the text.
//! - Stroke a [`Shape`] with square (projecting) caps and bevel joins, as the tablet does.
//!   A [`stroke_width`](Shape::stroke_width) of 0 is the thinnest line the screen can draw.
//! - Dash a stroke by its [`dash`](Shape::dash) lengths.
//! - A hairline, a path the template gives no width, comes out half a pixel wide in gray
//!   `#c0c0c0`; draw it as given.
//!
//! A template that cannot be worked out, such as one naming something nothing defines,
//! gives a [`LayoutError`] rather than a drawing, since a page drawn half right is worse
//! than one left blank. So does one that takes too much work: laying out is bounded, for
//! each screen's area of page and in all, above what any of the tablet's papers takes
//! on any page, so a hostile file cannot hold it up for long. The dashes a stroke will be
//! drawn with count toward that work, so a drawing never holds more than a bounded number
//! of them.
//!
//! # Examples
//!
//! ```
//! use rmapi::files::template::{Mark, PageSize, PageTemplate, PathStep};
//!
//! let Some(PageTemplate::BuiltIn(paper)) = PageTemplate::parse("P Lines small") else {
//!     unreachable!("a paper the tablet has")
//! };
//! let drawing = paper.template().layout(PageSize::new(1404.0, 1872.0)?)?;
//! for mark in drawing.marks() {
//!     match mark {
//!         Mark::Shape(shape) => {
//!             for step in shape.steps {
//!                 if let PathStep::MoveTo { x, y } = step {
//!                     println!("a line from {x}, {y}");
//!                 }
//!             }
//!         }
//!         Mark::Text(text) => println!("{} at {}, {}", text.text, text.x, text.y),
//!         _ => {}
//!     }
//! }
//! # Ok::<(), Box<dyn std::error::Error>>(())
//! ```
#![cfg_attr(
    feature = "client",
    doc = "",
    doc = "[`ClientFiles::template`]: crate::ClientFiles::template"
)]
#![cfg_attr(
    not(feature = "client"),
    doc = "",
    doc = "[`ClientFiles::template`]: crate#features"
)]

mod builtin;
pub(crate) mod expression;
mod font;
mod layout;
#[cfg(test)]
mod tests;

pub use builtin::{PageTemplate, Paper};

use crate::files::Template;
use std::error::Error;
use std::fmt::{self, Display, Formatter};
use std::ops::Range;

/// the least a dash pattern's lengths may add up to, in pixels; the tablet's own dashes add
/// up to 15
///
/// It bounds how many dashes a stroke takes for its length, and [`Template::layout`]
/// counts the dashes each dashed stroke lays (its length, the length through a curve's
/// control points, over its pattern's, and the pattern once more for each piece) against
/// its bounded work, so a renderer is never given a drawing of more dashes than that.
pub const MIN_DASH_PATTERN: f32 = 0.5;

impl Template {
    /// what this template draws on a page of `size`
    ///
    /// The page's [`width`](PageSize::width) by [`height`](PageSize::height) is the screen
    /// as the page stands: `height` by `width` of the tablet's upright screen for a page of
    /// a landscape notebook, one whose [`DocumentContent::orientation`] is
    /// [`Orientation::Landscape`], since the tablet turns the whole notebook. A page records
    /// its upright screen's size, as [`Page::paper_size`], but not how far it has grown.
    ///
    /// The tablet lays a template out on the upright screen whichever way the page stands,
    /// and whatever orientation the template gives itself: `templateWidth` is the screen's
    /// shorter side and `templateHeight` its longer, so `paperOriginX` is the same either way.
    /// On a page wider than that, a landscape page, the drawing is moved right to the
    /// middle, by half of how much wider it is, and `pageLeft` is the page's left edge in the
    /// template's units. A page starts the screen's size and grows taller as it is
    /// scrolled down, as [`PageSize::scrolled`] gives it; repeats fill the whole page, across
    /// and down.
    ///
    /// # Errors
    /// [`LayoutError`] if the template cannot be worked out.
    ///
    /// [`DocumentContent::orientation`]: crate::files::DocumentContent::orientation
    /// [`Orientation::Landscape`]: crate::files::Orientation::Landscape
    #[cfg_attr(
        feature = "page",
        doc = "",
        doc = "[`Page::paper_size`]: crate::files::page::Page::paper_size"
    )]
    #[cfg_attr(
        not(feature = "page"),
        doc = "",
        doc = "[`Page::paper_size`]: crate#features"
    )]
    pub fn layout(&self, size: PageSize) -> Result<Drawing, LayoutError> {
        let PageSize {
            width,
            height,
            page_height,
        } = size;
        let screen = (width.min(height), width.max(height));
        let mut drawing = Drawing {
            width,
            height: page_height,
            records: Vec::new(),
            steps: Vec::new(),
            dashes: Vec::new(),
            text: String::new(),
        };
        let wide = |(across, down): (f32, f32)| (f64::from(across), f64::from(down));
        layout::lay_out(
            self.items(),
            self.constants().unwrap_or_default(),
            wide(screen),
            wide((width, page_height)),
            &mut drawing,
        )?;
        Ok(drawing)
    }
}

/// the size of a page to lay a template out on, in pixels: its screen as the page stands,
/// and how tall it has grown by being scrolled down
///
/// [`new`](Self::new) gives a page the screen's size, and [`scrolled`](Self::scrolled) one
/// grown taller. Both refuse a size no page could have, so [`Template::layout`] is only
/// ever given a real one.
///
/// # Examples
///
/// ```
/// use rmapi::files::template::PageSize;
///
/// let page = PageSize::new(1404.0, 1872.0)?.scrolled(2400.0)?;
/// assert_eq!((page.width(), page.height(), page.page_height()), (1404.0, 1872.0, 2400.0));
/// assert!(PageSize::new(0.0, 1872.0).is_err());
/// assert!(PageSize::new(1404.0, 1872.0)?.scrolled(1000.0).is_err());
/// # Ok::<(), rmapi::files::template::PageSizeError>(())
/// ```
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct PageSize {
    width: f32,
    height: f32,
    page_height: f32,
}

impl PageSize {
    /// a page `width` by `height`, the screen as the page stands, not scrolled
    ///
    /// # Errors
    /// [`PageSizeError`] if `width` or `height` is not a finite number above 0.
    pub fn new(width: f32, height: f32) -> Result<Self, PageSizeError> {
        if [width, height]
            .iter()
            .all(|size| size.is_finite() && *size > 0.0)
        {
            Ok(Self {
                width,
                height,
                page_height: height,
            })
        } else {
            Err(PageSizeError(()))
        }
    }

    /// this page grown `page_height` tall by being scrolled down, its screen the same
    ///
    /// # Errors
    /// [`PageSizeError`] if `page_height` is not finite or is less than the screen's
    /// [`height`](Self::height), since a page is never shorter than its screen.
    pub fn scrolled(self, page_height: f32) -> Result<Self, PageSizeError> {
        if page_height.is_finite() && page_height >= self.height {
            Ok(Self {
                page_height,
                ..self
            })
        } else {
            Err(PageSizeError(()))
        }
    }

    /// a page `width` by `height`, `page_height` tall, which the caller has checked
    #[cfg(feature = "page")]
    pub(crate) const fn of_page(width: f32, height: f32, page_height: f32) -> Self {
        Self {
            width,
            height,
            page_height,
        }
    }

    /// the screen's width, the page's
    #[must_use]
    pub const fn width(self) -> f32 {
        self.width
    }

    /// the screen's height
    #[must_use]
    pub const fn height(self) -> f32 {
        self.height
    }

    /// the page's height, the screen's or more once it is scrolled down
    #[must_use]
    pub const fn page_height(self) -> f32 {
        self.page_height
    }
}

/// a page size no page could have: a width or height that is not a finite number above 0,
/// or a scrolled page shorter than its screen
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct PageSizeError(());

impl Display for PageSizeError {
    fn fmt(&self, formatter: &mut Formatter<'_>) -> fmt::Result {
        formatter.write_str(
            "a page's width and height must be finite numbers above 0, and a scrolled page no \
             shorter than its screen",
        )
    }
}

impl Error for PageSizeError {}

/// what a template draws on one page, in the page's pixels
///
/// It is [`width`](Self::width) by [`height`](Self::height) pixels, the page as it stands.
#[derive(Debug, Clone, PartialEq)]
pub struct Drawing {
    width: f32,
    height: f32,
    records: Vec<Record>,
    steps: Vec<PathStep>,
    dashes: Vec<f32>,
    text: String,
}

impl Drawing {
    /// the width the marks are placed across
    #[must_use]
    pub const fn width(&self) -> f32 {
        self.width
    }

    /// the height the marks are placed down
    #[must_use]
    pub const fn height(&self) -> f32 {
        self.height
    }

    /// the marks, in the order to draw them
    pub fn marks(&self) -> impl ExactSizeIterator<Item = Mark<'_>> {
        self.records.iter().map(|record| match record {
            Record::Shape {
                steps,
                dash,
                stroke_width,
                stroke,
                fill,
            } => Mark::Shape(Shape {
                steps: self.steps.get(steps.clone()).unwrap_or_default(),
                dash: self.dashes.get(dash.clone()).unwrap_or_default(),
                stroke_width: *stroke_width,
                stroke: *stroke,
                fill: *fill,
            }),
            Record::Text {
                text,
                x,
                y,
                font_size,
                bold,
            } => Mark::Text(Text {
                text: self.text.get(text.clone()).unwrap_or_default(),
                x: *x,
                y: *y,
                font_size: *font_size,
                bold: *bold,
                color: Rgba::BLACK,
            }),
        })
    }

    /// add a shape of `steps`, dashed by `dash`
    pub(crate) fn push_shape(
        &mut self,
        steps: impl IntoIterator<Item = PathStep>,
        dash: impl IntoIterator<Item = f32>,
        stroke_width: f32,
        stroke: Option<Rgba>,
        fill: Option<Rgba>,
    ) {
        let start = self.steps.len();
        self.steps.extend(steps);
        let dash_start = self.dashes.len();
        self.dashes.extend(dash);
        self.records.push(Record::Shape {
            steps: start..self.steps.len(),
            dash: dash_start..self.dashes.len(),
            stroke_width,
            stroke,
            fill,
        });
    }

    /// add a text
    pub(crate) fn push_text(&mut self, text: &str, x: f32, y: f32, font_size: f32, bold: bool) {
        let start = self.text.len();
        self.text.push_str(text);
        self.records.push(Record::Text {
            text: start..self.text.len(),
            x,
            y,
            font_size,
            bold,
        });
    }

    /// how many steps, dash lengths and marks it holds
    pub(crate) const fn size(&self) -> usize {
        self.steps
            .len()
            .saturating_add(self.dashes.len())
            .saturating_add(self.records.len())
    }

    /// a drawing with no marks
    #[cfg(feature = "bindings")]
    pub(crate) const fn empty(width: f32, height: f32) -> Self {
        Self {
            width,
            height,
            records: Vec::new(),
            steps: Vec::new(),
            dashes: Vec::new(),
            text: String::new(),
        }
    }
}

/// a mark as a drawing keeps it
#[derive(Debug, Clone, PartialEq)]
enum Record {
    Shape {
        steps: Range<usize>,
        dash: Range<usize>,
        stroke_width: f32,
        stroke: Option<Rgba>,
        fill: Option<Rgba>,
    },
    Text {
        text: Range<usize>,
        x: f32,
        y: f32,
        font_size: f32,
        bold: bool,
    },
}

/// one thing a template draws
#[derive(Debug, Clone, Copy, PartialEq)]
#[non_exhaustive]
pub enum Mark<'drawing> {
    /// a line, a curve or a shape
    Shape(Shape<'drawing>),
    /// text
    Text(Text<'drawing>),
}

/// a line, a curve or a shape, stroked when it has a stroke and filled when it has a fill
///
/// The tablet strokes it with square (projecting) caps and bevel joins.
#[derive(Debug, Clone, Copy, PartialEq)]
#[non_exhaustive]
pub struct Shape<'drawing> {
    /// its outline
    pub steps: &'drawing [PathStep],
    /// the lengths of its stroke's dashes and of the gaps between them, in turn, from the
    /// start of each piece, repeated along it; empty for a solid stroke
    ///
    /// A list of odd length repeats with dashes and gaps swapped, as in a PDF or SVG. It
    /// never holds a negative length and, when not empty, its lengths add up to at least
    /// [`MIN_DASH_PATTERN`].
    pub dash: &'drawing [f32],
    /// the width of its stroke, 0 for the thinnest line the screen can draw
    pub stroke_width: f32,
    /// the color of its stroke
    pub stroke: Option<Rgba>,
    /// the color it is filled with
    pub fill: Option<Rgba>,
}

/// text, set in reMarkable Sans on the tablet; draw it in IBM Plex Sans, which is near it
#[derive(Debug, Clone, Copy, PartialEq)]
#[non_exhaustive]
pub struct Text<'drawing> {
    /// the text
    pub text: &'drawing str,
    /// where its baseline starts across
    pub x: f32,
    /// where its baseline is down
    pub y: f32,
    /// its size, in pixels to the em
    pub font_size: f32,
    /// whether it is bold
    pub bold: bool,
    /// its color
    pub color: Rgba,
}

/// one step of a shape's outline
#[derive(Debug, Clone, Copy, PartialEq)]
pub enum PathStep {
    /// start a new piece at `x`, `y`
    MoveTo {
        /// across
        x: f32,
        /// down
        y: f32,
    },
    /// a straight line to `x`, `y`
    LineTo {
        /// across
        x: f32,
        /// down
        y: f32,
    },
    /// a cubic curve to `x`, `y`, pulled toward the two control points
    CubicTo {
        /// the first control point across
        x1: f32,
        /// the first control point down
        y1: f32,
        /// the second control point across
        x2: f32,
        /// the second control point down
        y2: f32,
        /// across
        x: f32,
        /// down
        y: f32,
    },
    /// close the piece back to where it started
    Close,
}

/// a color with its opacity
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub struct Rgba {
    /// red
    pub red: u8,
    /// green
    pub green: u8,
    /// blue
    pub blue: u8,
    /// opacity, 255 for opaque
    pub alpha: u8,
}

impl Rgba {
    /// opaque black
    pub const BLACK: Self = Self::opaque(0, 0, 0);

    /// an opaque color
    #[must_use]
    pub const fn opaque(red: u8, green: u8, blue: u8) -> Self {
        Self {
            red,
            green,
            blue,
            alpha: u8::MAX,
        }
    }

    /// the color as `0xAARRGGBB`
    #[must_use]
    pub const fn to_argb(self) -> u32 {
        u32::from_be_bytes([self.alpha, self.red, self.green, self.blue])
    }

    /// the color of `0xAARRGGBB`
    #[must_use]
    pub const fn from_argb(argb: u32) -> Self {
        let [alpha, red, green, blue] = argb.to_be_bytes();
        Self {
            red,
            green,
            blue,
            alpha,
        }
    }
}

/// why a template could not be laid out
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[non_exhaustive]
pub enum LayoutError {
    /// an expression names something nothing defines
    Undefined,
    /// a value is not as the format writes it: a number that is not one or is too large to
    /// draw, a path that stops short, a color that is not one, text with no size, or a dash
    /// pattern shorter than [`MIN_DASH_PATTERN`] in all
    Malformed,
    /// it tiles without end, nests too deep, takes too much work to lay out, or draws more
    /// than a page could show
    TooLarge,
}

impl Display for LayoutError {
    fn fmt(&self, formatter: &mut Formatter<'_>) -> fmt::Result {
        formatter.write_str(match self {
            Self::Undefined => "the template names something nothing defines",
            Self::Malformed => "the template holds a value that is not as the format writes it",
            Self::TooLarge => "the template draws more than a page could show",
        })
    }
}

impl Error for LayoutError {}
