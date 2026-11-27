//! where a [`Page`]'s points land on the page as a reader shows it

use super::codes::DeviceModel;
use super::editable::Page;
use super::model::Bounds;
use super::v6::Rectangle;
use crate::files::{HighlightRect, Orientation};

/// the screen of the reMarkable 1 and 2, the only tablets that wrote pages that record none
const DEFAULT_SCREEN: (u32, u32) = (1404, 1872);

/// the tablet's pixels per PDF point under a version 6 page, 227 to the inch
// unconfirmed on the Paper Pro
const V6_PER_POINT: f32 = 227.0 / 72.0;

/// the first version that counts x from the page's center line
const FIRST_CENTERED: u8 = 6;

/// what a page's strokes are drawn over
#[derive(Debug, Clone, Copy, PartialEq)]
pub enum Over {
    /// a notebook page, the tablet's screen
    Notebook,
    /// a page of a PDF or EPUB document, `width` by `height` PDF points
    PdfPage {
        /// the width in PDF points
        width: f32,
        /// the height in PDF points
        height: f32,
    },
}

/// one way of carrying the file's coordinates onto the page as it stands
#[derive(Debug, Clone, Copy, PartialEq)]
struct Mapping {
    /// page units per file unit
    scale: f32,
    /// added to a file x before scaling
    shift_x: f32,
    /// the upright screen's width, for points recorded upright on a page shown landscape
    turned_from: Option<f32>,
}

impl Mapping {
    const IDENTITY: Self = Self {
        scale: 1.0,
        shift_x: 0.0,
        turned_from: None,
    };

    fn point(&self, x: f32, y: f32) -> (f32, f32) {
        let (across, down) = match self.turned_from {
            Some(width) => (y, width - x),
            None => (x, y),
        };
        ((across + self.shift_x) * self.scale, down * self.scale)
    }

    fn rectangle(&self, x: f32, y: f32, width: f32, height: f32) -> Bounds {
        let (one_x, one_y) = self.point(x, y);
        let (other_x, other_y) = self.point(x + width, y + height);
        Bounds {
            min_x: one_x.min(other_x),
            min_y: one_y.min(other_y),
            max_x: one_x.max(other_x),
            max_y: one_y.max(other_y),
        }
    }
}

/// a page's coordinates carried onto the page as it is shown, from [`Page::frame`]
///
/// Over a notebook page it gives the screen's pixels as the page stands, and over a
/// document page its PDF points, both from the top left corner.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Transform {
    /// for the page's strokes and highlights
    ink: Mapping,
    /// for the rectangles of a `.highlights` file
    marks: Mapping,
}

impl Transform {
    /// a stroke point's or a `.rm` highlight's place, as `(x, y)`
    #[must_use]
    pub fn point(&self, x: f32, y: f32) -> (f32, f32) {
        self.ink.point(x, y)
    }

    /// a stroke's width, or any other length in the page's units
    #[must_use]
    pub fn width(&self, width: f32) -> f32 {
        width * self.ink.scale
    }

    /// a highlight rectangle of the page's own file
    #[must_use]
    #[expect(
        clippy::cast_possible_truncation,
        reason = "a place on a page, which an f32 holds near enough"
    )]
    pub fn rectangle(&self, rectangle: &Rectangle) -> Bounds {
        self.ink.rectangle(
            rectangle.x as f32,
            rectangle.y as f32,
            rectangle.width as f32,
            rectangle.height as f32,
        )
    }

    /// a rectangle of a `.highlights` file, such as a [`PageHighlight`]'s from one or a
    /// [`HighlightRect`] made into one, which counts from the left edge of the page fitted to
    /// the screen, whatever the page's version
    ///
    #[cfg_attr(
        feature = "library",
        doc = "[`PageHighlight`]: crate::library::PageHighlight"
    )]
    #[cfg_attr(not(feature = "library"), doc = "[`PageHighlight`]: crate#features")]
    #[must_use]
    #[expect(
        clippy::cast_possible_truncation,
        reason = "a place on a page, which an f32 holds near enough"
    )]
    pub fn highlight_rect(&self, rectangle: &Rectangle) -> Bounds {
        self.marks.rectangle(
            rectangle.x as f32,
            rectangle.y as f32,
            rectangle.width as f32,
            rectangle.height as f32,
        )
    }
}

impl From<&HighlightRect> for Rectangle {
    fn from(rect: &HighlightRect) -> Self {
        Self {
            x: rect.x.as_f64(),
            y: rect.y.as_f64(),
            width: rect.width.as_f64(),
            height: rect.height.as_f64(),
        }
    }
}

/// `screen` as a page of a document standing `orientation` shows it
fn standing(screen: (u32, u32), orientation: &Orientation) -> (u32, u32) {
    let (width, height) = screen;
    match orientation {
        Orientation::Landscape => (width.max(height), width.min(height)),
        _ => screen,
    }
}

/// the tablet's pixels per PDF point where a page fits a `width` by `height` PDF page to
/// the screen, as a version 3 or 5 page and a `.highlights` file do
#[expect(
    clippy::cast_precision_loss,
    reason = "a screen's pixels, far below 2^24"
)]
fn fitted(screen: (u32, u32), width: f32, height: f32) -> f32 {
    let (screen_width, screen_height) = screen;
    (screen_width as f32 / width).min(screen_height as f32 / height)
}

/// what places a page's points on the page as it is shown: its format version, the screen
/// it was drawn on, and how far down it is written
///
/// Get it from [`Page::geometry`], or from [`blank`](Self::blank) for a page with no `.rm`
/// file, such as one with only highlights.
///
/// ```
/// use rmapi::files::Orientation;
/// use rmapi::files::page::{DeviceModel, Over, Page, PageGeometry};
///
/// let blank = PageGeometry::blank(DeviceModel::Rm110);
/// assert_eq!(blank, Page::blank(DeviceModel::Rm110).geometry());
/// let frame = blank.frame(&Orientation::Portrait, Over::Notebook).unwrap();
/// assert_eq!(frame.point(0.0, 100.0), (702.0, 100.0));
/// ```
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct PageGeometry {
    version: u8,
    screen: (u32, u32),
    /// the lowest edge of what a version 6 page holds, or 0
    bottom: f32,
}

impl PageGeometry {
    /// the geometry of a page with no `.rm` file, as [`Page::blank`] of `model` has it
    #[must_use]
    pub const fn blank(model: DeviceModel) -> Self {
        let screen = model.screen();
        Self {
            version: FIRST_CENTERED,
            screen: (screen.width, screen.height),
            bottom: 0.0,
        }
    }

    /// the `.rm` format version the page is written in: 3, 5 or 6
    #[must_use]
    pub const fn format_version(&self) -> u8 {
        self.version
    }

    /// the screen the page was drawn on, upright, in its pixels: the size it records, or the
    /// reMarkable 2's for a page that records none
    #[must_use]
    pub const fn screen(&self) -> (u32, u32) {
        self.screen
    }

    /// the page's size as a document standing `orientation` shows it, taller than the
    /// screen for a version 6 page written further down than one screen
    #[cfg(feature = "template")]
    #[must_use]
    #[expect(
        clippy::cast_precision_loss,
        reason = "a screen's pixels, far below 2^24"
    )]
    pub fn size(&self, orientation: &Orientation) -> crate::files::template::PageSize {
        let (width, height) = standing(self.screen, orientation);
        let (width, height) = (width as f32, height as f32);
        crate::files::template::PageSize::of_page(width, height, self.bottom.max(height))
    }

    /// how the page's coordinates land on the page shown standing `orientation` over `over`,
    /// or `None` over a document page whose size is not a finite number above 0
    ///
    /// A version 6 page counts x from the page's center line and, over a document page, 227
    /// of its units to the inch of the PDF page; a version 3 or 5 page counts x from the
    /// left edge, fits a document page to the 1404×1872 screen, and records a landscape page
    /// on the upright screen, which the transform turns a quarter counterclockwise. The
    /// rectangles of a `.highlights` file count as a version 5 page's do, upright.
    #[must_use]
    #[expect(
        clippy::cast_precision_loss,
        reason = "a screen's pixels, far below 2^24"
    )]
    pub fn frame(&self, orientation: &Orientation, over: Over) -> Option<Transform> {
        let centered = self.version >= FIRST_CENTERED;
        let turns = !centered && matches!(orientation, Orientation::Landscape);
        match over {
            Over::Notebook => {
                let (screen_width, _) = self.screen;
                let (width, _) = standing(self.screen, orientation);
                let ink = Mapping {
                    scale: 1.0,
                    shift_x: if centered { width as f32 / 2.0 } else { 0.0 },
                    turned_from: turns.then_some(screen_width as f32),
                };
                Some(Transform {
                    ink,
                    marks: Mapping::IDENTITY,
                })
            }
            Over::PdfPage { width, height } => {
                let sized = [width, height]
                    .iter()
                    .all(|size| size.is_finite() && *size > 0.0);
                sized.then(|| over_pdf(centered, orientation, turns, width, height))
            }
        }
    }
}

#[expect(
    clippy::cast_precision_loss,
    reason = "a screen's pixels, far below 2^24"
)]
fn over_pdf(
    centered: bool,
    orientation: &Orientation,
    turns: bool,
    width: f32,
    height: f32,
) -> Transform {
    let (upright_width, _) = DEFAULT_SCREEN;
    let per_point = if centered {
        V6_PER_POINT
    } else {
        fitted(standing(DEFAULT_SCREEN, orientation), width, height)
    };
    let ink = Mapping {
        scale: per_point.recip(),
        shift_x: if centered {
            width / 2.0 * per_point
        } else {
            0.0
        },
        turned_from: turns.then_some(upright_width as f32),
    };
    let marks = Mapping {
        scale: fitted(DEFAULT_SCREEN, width, height).recip(),
        ..Mapping::IDENTITY
    };
    Transform { ink, marks }
}

impl Page {
    /// what places the page's points on the page as it is shown, which
    /// [`PageGeometry::blank`] gives for a page with no `.rm` file
    #[must_use]
    pub fn geometry(&self) -> PageGeometry {
        let placing = self.placing();
        let bottom = if placing.version >= FIRST_CENTERED {
            self.content_bounds()
                .map_or(0.0, |bounds| bounds.max_y.ceil())
        } else {
            0.0
        };
        PageGeometry { bottom, ..placing }
    }

    /// the geometry without the page's height, which placing its points does not need
    fn placing(&self) -> PageGeometry {
        PageGeometry {
            version: self
                .legacy()
                .map_or(FIRST_CENTERED, |page| page.version.number()),
            screen: self
                .paper_size()
                .filter(|(width, height)| *width > 0 && *height > 0)
                .unwrap_or(DEFAULT_SCREEN),
            bottom: 0.0,
        }
    }

    /// the `.rm` format version the page is written in, as [`PageGeometry::format_version`]
    /// gives it
    #[must_use]
    pub fn format_version(&self) -> u8 {
        self.placing().version
    }

    /// the screen the page was drawn on, as [`PageGeometry::screen`] gives it
    #[must_use]
    pub fn screen(&self) -> (u32, u32) {
        self.placing().screen
    }

    /// the page's size as a document standing `orientation` shows it, as
    /// [`PageGeometry::size`] gives it
    #[cfg(feature = "template")]
    #[must_use]
    pub fn size(&self, orientation: &Orientation) -> crate::files::template::PageSize {
        self.geometry().size(orientation)
    }

    /// how the page's coordinates land on the page shown standing `orientation` over `over`,
    /// as [`PageGeometry::frame`] gives it
    ///
    /// ```
    /// use rmapi::files::Orientation;
    /// use rmapi::files::page::{DeviceModel, Over, Page};
    ///
    /// let page = Page::blank(DeviceModel::Rm110);
    /// let frame = page.frame(&Orientation::Portrait, Over::Notebook).unwrap();
    /// assert_eq!(frame.point(0.0, 100.0), (702.0, 100.0));
    /// ```
    #[must_use]
    pub fn frame(&self, orientation: &Orientation, over: Over) -> Option<Transform> {
        self.placing().frame(orientation, over)
    }
}

#[cfg(test)]
mod tests {
    use super::{Over, PageGeometry, Transform};
    use crate::entities::InstallId;
    use crate::files::page::blocks::FloatPoint;
    use crate::files::page::{
        At, Color, DeviceModel, EncodedStroke, LegacyLayer, LegacyPage, LegacyStroke,
        LegacyVersion, Page, Pen, PointBytes, Rectangle, StrokePoint,
    };
    use crate::files::{HighlightRect, Orientation};

    const PORTRAIT: Orientation = Orientation::Portrait;
    const LANDSCAPE: Orientation = Orientation::Landscape;

    fn close(one: (f32, f32), other: (f32, f32)) -> bool {
        (one.0 - other.0).abs() < 1e-3 && (one.1 - other.1).abs() < 1e-3
    }

    /// a version 6 page with one packed stroke of `points`, each `(x, y, speed, width,
    /// direction, pressure)` as the file packs it
    fn drawn(model: DeviceModel, points: &[(f32, f32, u16, u16, u8, u8)]) -> Page {
        let bytes: Vec<u8> = points
            .iter()
            .flat_map(|&(x, y, speed, width, direction, pressure)| {
                let mut point = Vec::with_capacity(14);
                point.extend(x.to_le_bytes());
                point.extend(y.to_le_bytes());
                point.extend(speed.to_le_bytes());
                point.extend(width.to_le_bytes());
                point.extend([direction, pressure]);
                point
            })
            .collect();
        let mut page = Page::blank(model);
        let install = InstallId::parse("0f1e2d3c-4b5a-4968-8778-695a4b3c2d1e").unwrap();
        let mut edit = page.edit_as(install).unwrap();
        let stroke = EncodedStroke::new(
            Pen::Fineliner2,
            Color::Black,
            PointBytes::packed(&bytes).unwrap(),
        );
        edit.drawing_layer()
            .unwrap()
            .add_stroke(At::End, &stroke)
            .unwrap();
        Page::read(&page.to_bytes()).unwrap()
    }

    fn legacy(version: LegacyVersion, points: Vec<FloatPoint>) -> Page {
        let stroke = LegacyStroke::new(Pen::Ballpoint, Color::Blue, 2.0, points);
        let page = LegacyPage::new(version, vec![LegacyLayer::new(vec![stroke])]);
        Page::read(&page.to_bytes()).unwrap()
    }

    const fn float(x: f32, y: f32) -> FloatPoint {
        FloatPoint {
            x,
            y,
            speed: 1.5,
            direction: 0.5,
            width: 3.25,
            pressure: 0.75,
        }
    }

    fn only_points(page: &Page) -> Vec<StrokePoint> {
        let strokes: Vec<_> = page.layers().flat_map(|layer| layer.strokes()).collect();
        assert_eq!(strokes.len(), 1);
        strokes[0].points().collect()
    }

    fn notebook(page: &Page, orientation: &Orientation) -> Transform {
        page.frame(orientation, Over::Notebook).unwrap()
    }

    const LETTER: Over = Over::PdfPage {
        width: 612.0,
        height: 792.0,
    };

    #[test]
    fn packed_points_read_in_real_units() {
        let page = drawn(DeviceModel::Rm110, &[(-10.0, 20.0, 6, 13, 255, 51)]);
        let [point] = only_points(&page)[..] else {
            panic!("one point")
        };
        assert_eq!((point.x, point.y), (-10.0, 20.0));
        assert_eq!((point.speed, point.width), (1.5, 3.25));
        assert!((point.direction - std::f32::consts::TAU).abs() < 1e-6);
        assert!((point.pressure - 0.2).abs() < 1e-6);
        let stroke = page
            .layers()
            .flat_map(|layer| layer.strokes())
            .next()
            .unwrap();
        assert_eq!(stroke.points().len(), 1);
        assert_eq!(stroke.points().next_back(), Some(point));
    }

    #[test]
    fn float_points_read_as_they_are() {
        let bytes: Vec<u8> = [1.0f32, 2.0, 1.5, 0.5, 3.25, 0.75]
            .iter()
            .flat_map(|value| value.to_le_bytes())
            .collect();
        let points: Vec<StrokePoint> = PointBytes::float(&bytes).unwrap().points().collect();
        assert_eq!(
            points,
            [StrokePoint {
                x: 1.0,
                y: 2.0,
                speed: 1.5,
                direction: 0.5,
                width: 3.25,
                pressure: 0.75,
            }]
        );
    }

    #[test]
    fn legacy_strokes_read_the_same_way() {
        for version in [LegacyVersion::V3, LegacyVersion::V5] {
            let page = legacy(version, vec![float(1.0, 2.0), float(3.0, 4.0)]);
            assert_eq!(page.format_version(), version.number());
            let points = only_points(&page);
            assert_eq!(points.len(), 2);
            assert_eq!(
                (points[1].x, points[1].y, points[1].width),
                (3.0, 4.0, 3.25)
            );
            assert_eq!((points[0].speed, points[0].pressure), (1.5, 0.75));
        }
        assert_eq!(Page::blank(DeviceModel::Rm110).format_version(), 6);
    }

    #[test]
    fn a_blank_geometry_is_a_blank_pages() {
        for model in DeviceModel::ALL {
            assert_eq!(PageGeometry::blank(model), Page::blank(model).geometry());
        }
    }

    #[test]
    fn a_page_that_records_no_screen_has_the_remarkable_2s() {
        assert_eq!(legacy(LegacyVersion::V5, Vec::new()).screen(), (1404, 1872));
        assert_eq!(Page::blank(DeviceModel::Rm02a).screen(), (1620, 2160));
    }

    #[test]
    fn a_version_6_notebook_counts_x_from_the_center_of_the_page_as_it_stands() {
        let page = Page::blank(DeviceModel::Rm110);
        assert!(close(
            notebook(&page, &PORTRAIT).point(0.0, 10.0),
            (702.0, 10.0)
        ));
        assert!(close(
            notebook(&page, &LANDSCAPE).point(0.0, 10.0),
            (936.0, 10.0)
        ));
        assert_eq!(notebook(&page, &PORTRAIT).width(2.0), 2.0);
        let pro = Page::blank(DeviceModel::Rm02a);
        assert!(close(
            notebook(&pro, &PORTRAIT).point(-810.0, 0.0),
            (0.0, 0.0)
        ));
    }

    #[test]
    fn an_older_notebook_counts_from_the_left_and_turns_landscape_a_quarter() {
        let page = legacy(LegacyVersion::V5, Vec::new());
        assert!(close(
            notebook(&page, &PORTRAIT).point(5.0, 10.0),
            (5.0, 10.0)
        ));
        let turned = notebook(&page, &LANDSCAPE);
        assert!(close(turned.point(0.0, 0.0), (0.0, 1404.0)));
        assert!(close(turned.point(1404.0, 1872.0), (1872.0, 0.0)));
    }

    #[test]
    fn a_version_6_page_over_a_pdf_takes_227_units_to_the_inch_from_its_center() {
        let page = Page::blank(DeviceModel::Rm110);
        let frame = page.frame(&PORTRAIT, LETTER).unwrap();
        assert!(close(frame.point(0.0, 0.0), (306.0, 0.0)));
        assert!(close(frame.point(227.0, 227.0), (378.0, 72.0)));
        assert!((frame.width(227.0) - 72.0).abs() < 1e-3);
        assert_eq!(page.frame(&LANDSCAPE, LETTER), Some(frame));
    }

    #[test]
    fn an_older_page_over_a_pdf_fits_it_to_the_screen() {
        let page = legacy(LegacyVersion::V5, Vec::new());
        let frame = page.frame(&PORTRAIT, LETTER).unwrap();
        assert!(close(frame.point(1404.0, 0.0), (612.0, 0.0)));
        let wide = Over::PdfPage {
            width: 792.0,
            height: 612.0,
        };
        let turned = page.frame(&LANDSCAPE, wide).unwrap();
        let per_point = 1404.0 / 612.0;
        assert!(close(turned.point(1404.0, 0.0), (0.0, 0.0)));
        assert!(close(
            turned.point(0.0, 1872.0),
            (1872.0 / per_point, 612.0)
        ));
    }

    #[test]
    fn a_pdf_page_with_no_size_has_no_frame() {
        let page = Page::blank(DeviceModel::Rm110);
        for (width, height) in [(0.0, 792.0), (612.0, f32::NAN), (-1.0, 1.0)] {
            assert_eq!(page.frame(&PORTRAIT, Over::PdfPage { width, height }), None);
        }
    }

    #[test]
    fn highlights_of_either_file_land_on_the_pdf_page() {
        let page = Page::blank(DeviceModel::Rm110);
        let frame = page.frame(&PORTRAIT, LETTER).unwrap();
        let in_page = frame.rectangle(&Rectangle {
            x: 0.0,
            y: 227.0,
            width: -227.0,
            height: 227.0,
        });
        assert!(close((in_page.min_x, in_page.min_y), (234.0, 72.0)));
        assert!(close((in_page.max_x, in_page.max_y), (306.0, 144.0)));
        let beside = frame.highlight_rect(&(&HighlightRect::new(0.0, 0.0, 1404.0, 23.4)).into());
        assert!(close((beside.min_x, beside.min_y), (0.0, 0.0)));
        assert!(close(
            (beside.max_x, beside.max_y),
            (612.0, 23.4 * 612.0 / 1404.0)
        ));
    }

    #[cfg(feature = "template")]
    #[test]
    fn a_version_6_page_written_past_its_screen_is_that_much_taller() {
        let page = drawn(DeviceModel::Rm110, &[(0.0, 3000.5, 0, 8, 0, 0)]);
        let size = page.size(&PORTRAIT);
        assert_eq!((size.width(), size.height()), (1404.0, 1872.0));
        assert_eq!(size.page_height(), 3002.0);
        let landscape = page.size(&LANDSCAPE);
        assert_eq!((landscape.width(), landscape.height()), (1872.0, 1404.0));
        let short = drawn(DeviceModel::Rm110, &[(0.0, 10.0, 0, 8, 0, 0)]);
        assert_eq!(short.size(&PORTRAIT).page_height(), 1872.0);
        let older = legacy(LegacyVersion::V5, vec![float(0.0, 3000.0)]);
        assert_eq!(older.size(&PORTRAIT).page_height(), 1872.0);
    }
}
