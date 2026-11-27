//! the `.content` fields of a document that a caller sets, and the zoom of a new document

use super::DocumentFields;
use super::{BackgroundFilter, Orientation, TextAlignment, ZoomMode};

/// a view placed by hand, in the device pixels of the source page
#[derive(Debug, Clone, PartialEq)]
pub struct CustomZoom {
    /// `screen_height / view_height`, which the device offers from 0.5 to 5
    pub scale: f64,
    /// horizontal offset from the page center
    pub center_x: f64,
    /// distance down from the top of the page
    pub center_y: f64,
    /// the rendered page width in device pixels
    pub page_width: f64,
    /// the rendered page height in device pixels
    pub page_height: f64,
    /// the orientation this view was set in
    pub orientation: Orientation,
}

/// how a new document is scaled to the screen
#[derive(Debug, Clone, PartialEq, Default)]
#[non_exhaustive]
pub enum Zoom {
    /// fit the whole page on screen
    #[default]
    BestFit,
    /// scale so the page height fills the screen
    FitToHeight,
    /// scale so the page width fills the screen
    FitToWidth,
    /// a view placed by hand
    Custom(CustomZoom),
}

impl Zoom {
    /// the mode a `.content` names this zoom by
    #[must_use]
    pub const fn mode(&self) -> ZoomMode {
        match self {
            Self::BestFit => ZoomMode::BestFit,
            Self::FitToHeight => ZoomMode::FitToHeight,
            Self::FitToWidth => ZoomMode::FitToWidth,
            Self::Custom(_) => ZoomMode::CustomFit,
        }
    }

    /// the view placed by hand, if this is one
    #[must_use]
    pub const fn custom(&self) -> Option<&CustomZoom> {
        match self {
            Self::Custom(custom) => Some(custom),
            _ => None,
        }
    }
}

/// the page a document's thumbnail comes from
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum CoverPage {
    /// the page at this place in the page order, counting from zero
    Page(u32),
    /// the page the reader was last on
    LastVisited,
}

impl CoverPage {
    /// the number a `.content` holds for the cover, where -1 is the last visited page
    pub(crate) fn number(self) -> i64 {
        match self {
            Self::Page(page) => i64::from(page),
            Self::LastVisited => -1,
        }
    }
}

/// a field of a [`DocumentContent`](super::DocumentContent) and the value to give it
#[derive(Debug, Clone, PartialEq)]
#[non_exhaustive]
pub enum ContentField<'text> {
    /// the page the thumbnail comes from
    Cover(CoverPage),
    /// the font to render text in, or empty for the device's own
    FontName(&'text str),
    /// the line height, or `None` for the device's own
    LineHeight(Option<u32>),
    /// the margin in pixels
    Margins(u32),
    /// how the page is laid out
    Orientation(Orientation),
    /// how text is aligned
    TextAlignment(TextAlignment),
    /// the font size, where a value that is not finite is written as 1
    TextScale(f64),
    /// how the document is scaled to the screen, with the view of a custom zoom
    Zoom(Zoom),
    /// the adaptive contrast filter
    BackgroundFilter(BackgroundFilter),
}

/// the number a `.content` holds for a line height, where -1 is the device's own
pub(crate) fn line_height(height: Option<u32>) -> i64 {
    height.map_or(-1, i64::from)
}

impl ContentField<'_> {
    /// the same field and value, holding its own text
    pub(crate) fn to_owned_field(&self) -> FieldValue {
        match self {
            Self::Cover(cover) => FieldValue::Cover(*cover),
            Self::FontName(name) => FieldValue::FontName((*name).to_owned()),
            Self::LineHeight(height) => FieldValue::LineHeight(*height),
            Self::Margins(margins) => FieldValue::Margins(*margins),
            Self::Orientation(orientation) => FieldValue::Orientation(orientation.clone()),
            Self::TextAlignment(alignment) => FieldValue::TextAlignment(alignment.clone()),
            Self::TextScale(scale) => FieldValue::TextScale(*scale),
            Self::Zoom(zoom) => FieldValue::Zoom(zoom.clone()),
            Self::BackgroundFilter(filter) => FieldValue::BackgroundFilter(filter.clone()),
        }
    }

    /// set the field in `content`
    pub(crate) fn apply(&self, content: &mut DocumentFields) {
        match self {
            Self::Cover(cover) => content.cover_page_number = cover.number(),
            Self::FontName(name) => (*name).clone_into(&mut content.font_name),
            Self::LineHeight(height) => content.line_height = line_height(*height),
            Self::Margins(margins) => content.margins = Some((*margins).into()),
            Self::Orientation(orientation) => content.orientation = orientation.clone(),
            Self::TextAlignment(alignment) => content.text_alignment = alignment.clone(),
            Self::TextScale(scale) => {
                content.text_scale = if scale.is_finite() { *scale } else { 1.0 }.into();
            }
            Self::Zoom(zoom) => set_zoom(content, zoom),
            Self::BackgroundFilter(filter) => content.view_background_filter = Some(filter.clone()),
        }
    }
}

/// set the zoom mode of `content`, and the view of a custom zoom
pub(crate) fn set_zoom(content: &mut DocumentFields, zoom: &Zoom) {
    content.zoom_mode = Some(zoom.mode());
    if let Some(custom) = zoom.custom() {
        content.custom_zoom_scale = Some(custom.scale.into());
        content.custom_zoom_center_x = Some(custom.center_x.into());
        content.custom_zoom_center_y = Some(custom.center_y.into());
        content.custom_zoom_page_width = Some(custom.page_width.into());
        content.custom_zoom_page_height = Some(custom.page_height.into());
        content.custom_zoom_orientation = Some(custom.orientation.clone());
    }
}

/// a [`ContentField`] that holds its own text, as an edit of a
/// [`DocumentContent`](super::DocumentContent) records it
#[derive(Debug, Clone, PartialEq, serde::Serialize, serde::Deserialize)]
pub(crate) enum FieldValue {
    Cover(#[serde(with = "CoverPageState")] CoverPage),
    FontName(String),
    LineHeight(Option<u32>),
    Margins(u32),
    Orientation(Orientation),
    TextAlignment(TextAlignment),
    TextScale(f64),
    Zoom(#[serde(with = "ZoomState")] Zoom),
    BackgroundFilter(BackgroundFilter),
}

/// how a saved edit holds a [`CoverPage`]
#[derive(serde::Serialize, serde::Deserialize)]
#[serde(remote = "CoverPage")]
enum CoverPageState {
    Page(u32),
    LastVisited,
}

/// how a saved edit holds a [`Zoom`]
#[derive(serde::Serialize, serde::Deserialize)]
#[serde(remote = "Zoom")]
enum ZoomState {
    BestFit,
    FitToHeight,
    FitToWidth,
    Custom(#[serde(with = "CustomZoomState")] CustomZoom),
}

/// how a saved edit holds a [`CustomZoom`]
#[derive(serde::Serialize, serde::Deserialize)]
#[serde(remote = "CustomZoom")]
struct CustomZoomState {
    scale: f64,
    center_x: f64,
    center_y: f64,
    page_width: f64,
    page_height: f64,
    orientation: Orientation,
}

impl FieldValue {
    /// the field and value, borrowed
    pub(crate) fn as_field(&self) -> ContentField<'_> {
        match self {
            Self::Cover(cover) => ContentField::Cover(*cover),
            Self::FontName(name) => ContentField::FontName(name),
            Self::LineHeight(height) => ContentField::LineHeight(*height),
            Self::Margins(margins) => ContentField::Margins(*margins),
            Self::Orientation(orientation) => ContentField::Orientation(orientation.clone()),
            Self::TextAlignment(alignment) => ContentField::TextAlignment(alignment.clone()),
            Self::TextScale(scale) => ContentField::TextScale(*scale),
            Self::Zoom(zoom) => ContentField::Zoom(zoom.clone()),
            Self::BackgroundFilter(filter) => ContentField::BackgroundFilter(filter.clone()),
        }
    }

    /// whether `one` and `other` hold the same value of the field
    pub(crate) fn same_in(&self, one: &DocumentFields, other: &DocumentFields) -> bool {
        match self {
            Self::Cover(_) => one.cover_page_number == other.cover_page_number,
            Self::FontName(_) => one.font_name == other.font_name,
            Self::LineHeight(_) => one.line_height == other.line_height,
            Self::Margins(_) => one.margins == other.margins,
            Self::Orientation(_) => one.orientation == other.orientation,
            Self::TextAlignment(_) => one.text_alignment == other.text_alignment,
            Self::TextScale(_) => one.text_scale == other.text_scale,
            Self::Zoom(_) => {
                one.zoom_mode == other.zoom_mode
                    && one.custom_zoom_scale == other.custom_zoom_scale
                    && one.custom_zoom_center_x == other.custom_zoom_center_x
                    && one.custom_zoom_center_y == other.custom_zoom_center_y
                    && one.custom_zoom_page_width == other.custom_zoom_page_width
                    && one.custom_zoom_page_height == other.custom_zoom_page_height
                    && one.custom_zoom_orientation == other.custom_zoom_orientation
            }
            Self::BackgroundFilter(_) => one.view_background_filter == other.view_background_filter,
        }
    }

    /// the key the file names the field by
    pub(crate) const fn key(&self) -> &'static str {
        match self {
            Self::Cover(_) => "coverPageNumber",
            Self::FontName(_) => "fontName",
            Self::LineHeight(_) => "lineHeight",
            Self::Margins(_) => "margins",
            Self::Orientation(_) => "orientation",
            Self::TextAlignment(_) => "textAlignment",
            Self::TextScale(_) => "textScale",
            Self::Zoom(_) => "zoomMode",
            Self::BackgroundFilter(_) => "viewBackgroundFilter",
        }
    }
}
