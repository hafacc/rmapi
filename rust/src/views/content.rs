//! a `.content` field named by its key in the file, as the bindings take one
//!
//! | key | value |
//! |---|---|
//! | `coverPageNumber` | a page's place in the page order from zero, or -1 for the page last visited |
//! | `fontName` | a string, empty for the device's own font |
//! | `lineHeight` | a whole number of at least zero, or -1 or `null` for the device's own |
//! | `margins` | a whole number of at least zero |
//! | `orientation` | `"portrait"` or `"landscape"` |
//! | `textAlignment` | as the file holds it, such as `"justify"` or `"left"` |
//! | `textScale` | a number |
//! | `zoomMode` | `"bestFit"`, `"fitToHeight"` or `"fitToWidth"` |
//! | `customZoom` | an object of the numbers `scale`, `centerX`, `centerY`, `pageWidth` and `pageHeight`, and an `orientation` |
//! | `viewBackgroundFilter` | as the file holds it, such as `"off"` or `"fullpage"` |

use crate::files::{ContentField, CoverPage, CustomZoom, Orientation, Zoom, ZoomMode};
use serde::Deserialize;
use serde_json::Value;

/// the view of a custom zoom as a binding gives it
#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct Custom {
    scale: f64,
    center_x: f64,
    center_y: f64,
    page_width: f64,
    page_height: f64,
    orientation: Orientation,
}

fn read<'de, T: Deserialize<'de>>(value: &'de Value) -> Option<T> {
    T::deserialize(value).ok()
}

fn cover(value: &Value) -> Option<ContentField<'static>> {
    let number = value.as_i64()?;
    let cover = if number == -1 {
        CoverPage::LastVisited
    } else {
        CoverPage::Page(u32::try_from(number).ok()?)
    };
    Some(ContentField::Cover(cover))
}

fn line_height(value: &Value) -> Option<ContentField<'static>> {
    let height = match value.as_i64() {
        Some(-1) => None,
        Some(height) => Some(u32::try_from(height).ok()?),
        None if value.is_null() => None,
        None => return None,
    };
    Some(ContentField::LineHeight(height))
}

fn zoom(value: &Value) -> Option<ContentField<'static>> {
    let zoom = match read(value)? {
        ZoomMode::BestFit => Zoom::BestFit,
        ZoomMode::FitToHeight => Zoom::FitToHeight,
        ZoomMode::FitToWidth => Zoom::FitToWidth,
        // a custom zoom needs its view, which `customZoom` gives
        _ => return None,
    };
    Some(ContentField::Zoom(zoom))
}

fn custom_zoom(value: &Value) -> Option<ContentField<'static>> {
    let custom: Custom = read(value)?;
    Some(ContentField::Zoom(Zoom::Custom(CustomZoom {
        scale: custom.scale,
        center_x: custom.center_x,
        center_y: custom.center_y,
        page_width: custom.page_width,
        page_height: custom.page_height,
        orientation: custom.orientation,
    })))
}

/// the field `key` names with `value`, or `None` for an unknown key or a value of another type
#[must_use]
pub fn content_field<'text>(key: &str, value: &'text Value) -> Option<ContentField<'text>> {
    match key {
        "coverPageNumber" => cover(value),
        "fontName" => value.as_str().map(ContentField::FontName),
        "lineHeight" => line_height(value),
        "margins" => value
            .as_u64()
            .and_then(|margins| u32::try_from(margins).ok())
            .map(ContentField::Margins),
        "orientation" => read(value).map(ContentField::Orientation),
        "textAlignment" => read(value).map(ContentField::TextAlignment),
        "textScale" => value.as_f64().map(ContentField::TextScale),
        "zoomMode" => zoom(value),
        "customZoom" => custom_zoom(value),
        "viewBackgroundFilter" => read(value).map(ContentField::BackgroundFilter),
        _ => None,
    }
}

#[cfg(test)]
mod tests {
    use super::content_field;
    use crate::files::{ContentField, CoverPage, CustomZoom, Orientation, Zoom};
    use serde_json::json;

    #[test]
    fn a_key_and_a_value_of_its_type_name_a_field() {
        assert_eq!(
            content_field("textScale", &json!(1.5)),
            Some(ContentField::TextScale(1.5))
        );
        assert_eq!(
            content_field("fontName", &json!("Noto Serif")),
            Some(ContentField::FontName("Noto Serif"))
        );
        assert_eq!(
            content_field("orientation", &json!("landscape")),
            Some(ContentField::Orientation(Orientation::Landscape))
        );
        assert_eq!(
            content_field("zoomMode", &json!("fitToWidth")),
            Some(ContentField::Zoom(Zoom::FitToWidth))
        );
        assert_eq!(content_field("zoomMode", &json!("customFit")), None);
        assert_eq!(
            content_field(
                "customZoom",
                &json!({
                    "scale": 2.0,
                    "centerX": 1.0,
                    "centerY": 3.0,
                    "pageWidth": 1404.0,
                    "pageHeight": 1872.0,
                    "orientation": "portrait",
                })
            ),
            Some(ContentField::Zoom(Zoom::Custom(CustomZoom {
                scale: 2.0,
                center_x: 1.0,
                center_y: 3.0,
                page_width: 1404.0,
                page_height: 1872.0,
                orientation: Orientation::Portrait,
            })))
        );
        assert_eq!(
            content_field("coverPageNumber", &json!(-1)),
            Some(ContentField::Cover(CoverPage::LastVisited))
        );
        assert_eq!(
            content_field("coverPageNumber", &json!(4)),
            Some(ContentField::Cover(CoverPage::Page(4)))
        );
        assert_eq!(content_field("coverPageNumber", &json!(-2)), None);
        assert_eq!(
            content_field("lineHeight", &json!(-1)),
            Some(ContentField::LineHeight(None))
        );
        assert_eq!(
            content_field("lineHeight", &json!(150)),
            Some(ContentField::LineHeight(Some(150)))
        );
        assert_eq!(content_field("margins", &json!(-3)), None);
        assert_eq!(content_field("textScale", &json!("big")), None);
        assert_eq!(content_field("cPages", &json!({})), None);
        assert_eq!(content_field("pageCount", &json!(3)), None);
    }
}
