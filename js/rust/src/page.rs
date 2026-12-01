//! `.rm` pages: read through buffer kind 1, edited through [`page_edits!`], and the client's
//! calls that read and write them

use crate::blocks::{with_inner, with_item, with_part};
use crate::client::Client;
use crate::convert::{
    JsError, already_open, big, failure, from_js, item_ref, js_error, named, page_id,
    page_not_found, read_ref, type_error, with_field, with_reason,
};
use crate::held::{Holding, Shared, holder};
use js_sys::{Array, Promise};
use rmapi::ClientFiles as _;
use rmapi::files::page::{
    At, DeviceModel, EditError, Highlight, InstallId, LayerError, LayerId, MergeError, MergeSide,
    Page as CorePage, PageMut, PageVersion, ReadError, Rectangle, ResolveError, Slot, TextEntry,
    TextError, TextFormat, TextMut, TextOffset,
};
use rmapi::kind::Document;
use rmapi::{AllPagesError, DocumentRef, OpenPageError, PageId};
use serde::Deserialize;
use std::cell::RefCell;
use std::rc::Rc;
use wasm_bindgen::prelude::*;

impl JsError for ReadError {
    fn to_js(&self) -> JsValue {
        let made = with_reason(named("ReadError", self), self);
        match self {
            Self::NotRm { header } => with_field(
                made,
                "header",
                &js_sys::Uint8Array::from(&header[..]).into(),
            ),
            Self::UnsupportedVersion { version } => {
                with_field(made, "version", &JsValue::from_str(&version.to_string()))
            }
            Self::CountTooLarge { count, remaining } => with_field(
                with_field(made, "count", &JsValue::from(*count)),
                "remaining",
                &JsValue::from(u32::try_from(*remaining).unwrap_or(u32::MAX)),
            ),
            _ => made,
        }
    }
}

impl JsError for EditError {
    fn to_js(&self) -> JsValue {
        let made = with_reason(named("EditError", self), self);
        match self {
            Self::Authors(error) => with_inner(made, &error.to_js()),
            _ => made,
        }
    }
}

/// `error` with the damage that left the page with no order, where there is one
fn with_damage(error: JsValue, damage: Option<&ResolveError>) -> JsValue {
    match damage {
        Some(damage) => with_inner(error, &damage.to_js()),
        None => error,
    }
}

impl JsError for LayerError {
    fn to_js(&self) -> JsValue {
        let made = with_reason(named("LayerError", self), self);
        match self {
            Self::SlotNotFound(slot) => with_field(made, "slot", &big(slot.to_raw())),
            Self::Damaged(damage) => with_damage(made, damage.as_ref()),
            _ => made,
        }
    }
}

impl JsError for TextError {
    fn to_js(&self) -> JsValue {
        let made = with_reason(named("TextError", self), self);
        let offset =
            |offset: &TextOffset| JsValue::from(u32::try_from(offset.to_raw()).unwrap_or(u32::MAX));
        match self {
            Self::BadTextRange {
                start,
                end,
                end_of_text,
            } => {
                let made = with_field(made, "start", &offset(start));
                let made = with_field(made, "end", &offset(end));
                with_field(made, "endOfText", &offset(end_of_text))
            }
            Self::NotOnCharBoundary(at) => with_field(made, "offset", &offset(at)),
            Self::Damaged(damage) => with_damage(made, damage.as_ref()),
            _ => made,
        }
    }
}

/// a side of a merge, as `"ours"` or `"theirs"`
fn side(side: MergeSide) -> JsValue {
    JsValue::from_str(&side.to_string())
}

impl JsError for MergeError {
    fn to_js(&self) -> JsValue {
        let made = with_reason(named("MergeError", self), self);
        match self {
            Self::Unreadable { side: which, error } => {
                with_inner(with_field(made, "side", &side(*which)), &error.to_js())
            }
            Self::Unrepresentable(which) => with_field(made, "side", &side(*which)),
            Self::Authors(error) => with_inner(made, &error.to_js()),
            Self::Values { sequence, item } | Self::Neighbors { sequence, item } => {
                with_item(made, *sequence, *item)
            }
            Self::Differs(part) => with_part(made, *part),
            Self::Unresolved(error) => with_inner(made, &error.to_js()),
            _ => made,
        }
    }
}

js_error!(OpenPageError<crate::convert::JsFailure>, |error, message| {
    OpenPageError::Account(account) => account.to_js(),
    OpenPageError::PageNotFound { id, page } => page_not_found(&message, *id, *page),
    OpenPageError::AlreadyOpen(open) => already_open(open),
    _ => failure("RmapiError", &message),
});

js_error!(AllPagesError<crate::convert::JsFailure>, |error, message| {
    AllPagesError::Account(account) => account.to_js(),
    AllPagesError::AlreadyOpen(open) => already_open(open),
    _ => failure("RmapiError", &message),
});

/// a type that holds a page to read, which [`page_reads!`] gives the read methods
pub(crate) trait ReadPage {
    /// run `read` on the page
    ///
    /// # Errors
    /// Whatever the holder throws when it no longer holds the page.
    fn read_page<T>(&self, read: impl FnOnce(&CorePage) -> T) -> Result<T, JsValue>;
}

/// a type that holds a page to edit as one install, which [`page_edits!`] gives the edit
/// methods
pub(crate) trait EditPage {
    /// run `edit` on the page, as the holder's install
    ///
    /// # Errors
    /// Whatever the holder throws when the page cannot be edited, or what `edit` returns.
    fn edit_page<T>(
        &mut self,
        edit: impl FnOnce(&mut PageMut<'_>) -> Result<T, JsValue>,
    ) -> Result<T, JsValue>;
}

/// a layer's id from the twenty-five bytes `rmapi-js` holds it as
pub(crate) fn layer_id(raw: &[u8]) -> Result<LayerId, JsValue> {
    <[u8; 25]>::try_from(raw)
        .map(LayerId::from_raw)
        .map_err(|_| type_error("a layer id is twenty-five bytes"))
}

/// where a new item goes: `"start"`, `"end"`, or `"after"` the item at `after`
pub(crate) fn at(place: &str, after: Option<u64>) -> Result<At, JsValue> {
    match (place, after) {
        ("start", _) => Ok(At::Start),
        ("end", _) => Ok(At::End),
        ("after", Some(slot)) => Ok(At::After(Slot::from_raw(slot))),
        _ => Err(type_error(
            "a place is \"start\", \"end\" or { after } a slot",
        )),
    }
}

/// a tablet by its model number, such as `RM110`
pub(crate) fn device_model(number: &str) -> Result<DeviceModel, JsValue> {
    DeviceModel::from_model_number(number)
        .ok_or_else(|| type_error(&format!("not a model number: {number}")))
}

/// every known tablet's model number and display, each as `[model, name, width, height, dpi]`
#[wasm_bindgen(js_name = deviceScreens)]
#[must_use]
pub fn device_screens() -> Array {
    DeviceModel::ALL
        .into_iter()
        .map(|model| {
            let screen = model.screen();
            Array::of5(
                &model.model_number().into(),
                &screen.name.into(),
                &screen.width.into(),
                &screen.height.into(),
                &screen.dpi.into(),
            )
        })
        .collect()
}

/// a highlight as `rmapi-js` gives one
#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct HighlightIn {
    color: u32,
    color_rgba: Option<u32>,
    text: String,
    start: Option<u32>,
    length: Option<u32>,
    rectangles: Vec<RectangleIn>,
}

#[derive(Deserialize)]
struct RectangleIn {
    x: f64,
    y: f64,
    width: f64,
    height: f64,
}

/// the highlight `value` spells
pub(crate) fn highlight(value: JsValue) -> Result<Highlight, JsValue> {
    let read: HighlightIn = from_js(value)?;
    let rectangles = read
        .rectangles
        .iter()
        .map(|rectangle| Rectangle {
            x: rectangle.x,
            y: rectangle.y,
            width: rectangle.width,
            height: rectangle.height,
        })
        .collect();
    let mut made = Highlight::new(read.color.into(), read.text, rectangles);
    made.color_rgba = read.color_rgba;
    made.start = read.start;
    made.length = read.length;
    Ok(made)
}

/// the layer `raw` names, to edit
pub(crate) fn layer_mut<'edit>(
    edit: &'edit mut PageMut<'_>,
    raw: &[u8],
) -> Result<rmapi::files::page::LayerMut<'edit>, JsValue> {
    let id = layer_id(raw)?;
    edit.layer(id)
        .ok_or_else(|| failure("LayerError", "the page has no such layer"))
}

/// the typed text, to edit, refused on a page without any
pub(crate) fn text_mut<'edit>(edit: &'edit mut PageMut<'_>) -> Result<TextMut<'edit>, JsValue> {
    match edit.text() {
        TextEntry::Occupied(text) => Ok(text),
        TextEntry::Vacant(_) => Err(failure("TextError", "the page has no typed text")),
    }
}

/// the offset `units` UTF-16 code units into the typed text
pub(crate) const fn offset(units: u32) -> TextOffset {
    TextOffset::from_raw(units as usize)
}

/// an orientation as the `.content` spells it
pub(crate) fn orientation(wire: &str) -> Result<rmapi::files::Orientation, JsValue> {
    from_js(JsValue::from_str(wire))
}

/// where a page's points land on the page as a reader shows it
#[wasm_bindgen]
#[derive(Debug, Clone, Copy)]
pub struct PageTransform {
    inner: rmapi::files::page::Transform,
}

impl PageTransform {
    pub(crate) const fn of(inner: rmapi::files::page::Transform) -> Self {
        Self { inner }
    }
}

fn bounds(bounds: &rmapi::files::page::Bounds) -> Vec<f32> {
    vec![bounds.min_x, bounds.min_y, bounds.max_x, bounds.max_y]
}

#[wasm_bindgen]
impl PageTransform {
    /// a stroke point's or a `.rm` highlight's place, as `[x, y]`
    #[must_use]
    pub fn point(&self, x: f32, y: f32) -> Vec<f32> {
        let (x, y) = self.inner.point(x, y);
        vec![x, y]
    }

    /// a stroke's width, or any other length in the page's units
    #[must_use]
    pub fn width(&self, width: f32) -> f32 {
        self.inner.width(width)
    }

    /// a highlight rectangle of the page's own file, as `[minX, minY, maxX, maxY]`
    #[must_use]
    pub fn rectangle(&self, x: f64, y: f64, width: f64, height: f64) -> Vec<f32> {
        bounds(&self.inner.rectangle(&Rectangle {
            x,
            y,
            width,
            height,
        }))
    }

    /// a rectangle of a `.highlights` file, as `[minX, minY, maxX, maxY]`
    #[wasm_bindgen(js_name = highlightRect)]
    #[must_use]
    pub fn highlight_rect(&self, x: f64, y: f64, width: f64, height: f64) -> Vec<f32> {
        bounds(&self.inner.highlight_rect(&Rectangle {
            x,
            y,
            width,
            height,
        }))
    }
}

/// what places a page's points on the page as it is shown
#[wasm_bindgen]
#[derive(Debug, Clone, Copy)]
pub struct PageGeometry {
    inner: rmapi::files::page::PageGeometry,
}

impl PageGeometry {
    pub(crate) const fn of(inner: rmapi::files::page::PageGeometry) -> Self {
        Self { inner }
    }
}

/// a notebook page, or a PDF page `width` by `height` points when both are given
pub(crate) const fn over(width: Option<f32>, height: Option<f32>) -> rmapi::files::page::Over {
    match (width, height) {
        (Some(width), Some(height)) => rmapi::files::page::Over::PdfPage { width, height },
        _ => rmapi::files::page::Over::Notebook,
    }
}

#[wasm_bindgen]
impl PageGeometry {
    /// the geometry of a page with no `.rm` file, as a blank page of `model` has it
    ///
    /// # Errors
    /// A `TypeError` for an unknown model number.
    pub fn blank(model: &str) -> Result<Self, JsValue> {
        Ok(Self::of(rmapi::files::page::PageGeometry::blank(
            device_model(model)?,
        )))
    }

    /// the `.rm` format version the page is written in: 3, 5 or 6
    #[wasm_bindgen(js_name = formatVersion)]
    #[must_use]
    #[expect(
        clippy::missing_const_for_fn,
        reason = "wasm-bindgen exports no const function"
    )]
    pub fn format_version(&self) -> u8 {
        self.inner.format_version()
    }

    /// the screen the page was drawn on, upright, as `[width, height]`
    #[must_use]
    pub fn screen(&self) -> Vec<u32> {
        let (width, height) = self.inner.screen();
        vec![width, height]
    }

    /// the page's size standing `orientation`, as `[width, height, pageHeight]`
    ///
    /// # Errors
    /// A `TypeError` for an orientation that is not text.
    #[wasm_bindgen(js_name = pageSize)]
    pub fn page_size(&self, orientation: &str) -> Result<Vec<f32>, JsValue> {
        let size = self.inner.size(&self::orientation(orientation)?);
        Ok(vec![size.width(), size.height(), size.page_height()])
    }

    /// how the page's coordinates land on the page shown standing `orientation`, over a
    /// notebook page, or over a PDF page `width` by `height` points when given
    ///
    /// # Errors
    /// A `TypeError` for an orientation that is not text.
    pub fn frame(
        &self,
        orientation: &str,
        width: Option<f32>,
        height: Option<f32>,
    ) -> Result<Option<PageTransform>, JsValue> {
        let orientation = self::orientation(orientation)?;
        Ok(self
            .inner
            .frame(&orientation, over(width, height))
            .map(PageTransform::of))
    }
}

/// the color to draw the color code `code` in on a white page, as `0xRRGGBB`
#[wasm_bindgen(js_name = colorDisplayRgb)]
#[must_use]
#[expect(
    clippy::missing_const_for_fn,
    reason = "wasm-bindgen exports no const function"
)]
pub fn color_display_rgb(code: u32) -> u32 {
    rmapi::files::Color::from_code(code).display_rgb()
}

/// the read methods of a [`ReadPage`] holder, as `rmapi-js`'s page classes call them
///
/// `page_reads!(Holder)` adds them to the exported class `Holder`: `version`, `changesSince`,
/// `toBytes`, `authors`, `readOnly`, `damage`, `legacy`, `toBlocks`, `legacyVersion`,
/// `layerContains`, `hasText`, `textWidth`, `formatVersion`, `screen`, `pageSize`, `frame`,
/// `geometry` and `contentBounds`. Every one throws what [`ReadPage::read_page`] throws once
/// the holder lets the page go.
macro_rules! page_reads {
    ($holder:ident) => {
        #[wasm_bindgen::prelude::wasm_bindgen(js_class = $holder)]
        impl $holder {
            /// the page's version, as `[stamp, number]`
            ///
            /// # Errors
            /// As for the holder.
            pub fn version(&self) -> Result<js_sys::Array, wasm_bindgen::JsValue> {
                use crate::page::ReadPage as _;
                self.read_page(|page| {
                    let (stamp, number) = page.version().to_raw();
                    js_sys::Array::of2(
                        &wasm_bindgen::JsValue::from(stamp),
                        &crate::convert::big(number),
                    )
                })
            }

            /// what the page shows differently since the version `[stamp, number]`, or all
            /// of it, as a buffer of kind 1
            ///
            /// # Errors
            /// As for the holder.
            #[wasm_bindgen::prelude::wasm_bindgen(js_name = changesSince)]
            pub fn changes_since(
                &self,
                stamp: Option<u32>,
                number: Option<u64>,
            ) -> Result<js_sys::Uint8Array, wasm_bindgen::JsValue> {
                use crate::page::ReadPage as _;
                let since = crate::page::since(stamp, number);
                self.read_page(|page| {
                    let bytes = rmapi::views::page::encode(page, since);
                    js_sys::Uint8Array::from(&bytes[..])
                })
            }

            /// the page as a `.rm` file
            ///
            /// # Errors
            /// As for the holder.
            #[wasm_bindgen::prelude::wasm_bindgen(js_name = toBytes)]
            pub fn to_bytes(&self) -> Result<js_sys::Uint8Array, wasm_bindgen::JsValue> {
                use crate::page::ReadPage as _;
                self.read_page(|page| js_sys::Uint8Array::from(&page.to_bytes()[..]))
            }

            /// the install ids the page's author table lists
            ///
            /// # Errors
            /// As for the holder.
            pub fn authors(&self) -> Result<Vec<String>, wasm_bindgen::JsValue> {
                use crate::page::ReadPage as _;
                self.read_page(|page| page.authors().map(|install| install.to_string()).collect())
            }

            /// whether the page can only be read
            ///
            /// # Errors
            /// As for the holder.
            #[wasm_bindgen::prelude::wasm_bindgen(js_name = readOnly)]
            pub fn read_only(&self) -> Result<bool, wasm_bindgen::JsValue> {
                use crate::page::ReadPage as _;
                self.read_page(rmapi::files::page::Page::is_read_only)
            }

            /// why the page's items give no order, if they do not
            ///
            /// # Errors
            /// As for the holder.
            pub fn damage(&self) -> Result<wasm_bindgen::JsValue, wasm_bindgen::JsValue> {
                use crate::convert::JsError as _;
                use crate::page::ReadPage as _;
                self.read_page(|page| {
                    page.damage()
                        .map_or(wasm_bindgen::JsValue::UNDEFINED, |damage| damage.to_js())
                })
            }

            /// the version 3 or 5 page as read, or `undefined` for a version 6 page
            ///
            /// # Errors
            /// As for the holder.
            pub fn legacy(&self) -> Result<wasm_bindgen::JsValue, wasm_bindgen::JsValue> {
                use crate::page::ReadPage as _;
                self.read_page(|page| {
                    page.legacy()
                        .map_or(Ok(wasm_bindgen::JsValue::UNDEFINED), crate::blocks::legacy)
                })?
            }

            /// the page as its header, blocks and trailing bytes, which are none for a
            /// version 3 or 5 page
            ///
            /// # Errors
            /// As for the holder.
            #[wasm_bindgen::prelude::wasm_bindgen(js_name = toBlocks)]
            pub fn to_blocks(&self) -> Result<wasm_bindgen::JsValue, wasm_bindgen::JsValue> {
                use crate::page::ReadPage as _;
                self.read_page(|page| crate::blocks::held(page.to_blocks()))?
            }

            /// 3 or 5 for a page of that version, which can only be read
            ///
            /// # Errors
            /// As for the holder.
            #[wasm_bindgen::prelude::wasm_bindgen(js_name = legacyVersion)]
            pub fn legacy_version(&self) -> Result<Option<u8>, wasm_bindgen::JsValue> {
                use crate::page::ReadPage as _;
                self.read_page(|page| page.legacy().map(|legacy| legacy.version.number()))
            }

            /// whether `slot` names a stroke or highlight of the layer, erased or not
            ///
            /// # Errors
            /// A `TypeError` for an id that is not twenty-five bytes, and as for the holder.
            #[wasm_bindgen::prelude::wasm_bindgen(js_name = layerContains)]
            pub fn layer_contains(
                &self,
                layer: &[u8],
                slot: u64,
            ) -> Result<bool, wasm_bindgen::JsValue> {
                use crate::page::ReadPage as _;
                let id = crate::page::layer_id(layer)?;
                self.read_page(|page| {
                    page.layer(id).is_some_and(|layer| {
                        layer.contains(rmapi::files::page::Slot::from_raw(slot))
                    })
                })
            }

            /// whether the page has typed text
            ///
            /// # Errors
            /// As for the holder.
            #[wasm_bindgen::prelude::wasm_bindgen(js_name = hasText)]
            pub fn has_text(&self) -> Result<bool, wasm_bindgen::JsValue> {
                use crate::page::ReadPage as _;
                self.read_page(|page| page.text().is_some())
            }

            /// the typed text's width setting, if the page records one
            ///
            /// # Errors
            /// As for the holder.
            #[wasm_bindgen::prelude::wasm_bindgen(js_name = textWidth)]
            pub fn text_width(&self) -> Result<Option<u8>, wasm_bindgen::JsValue> {
                use crate::page::ReadPage as _;
                self.read_page(|page| {
                    page.text()
                        .and_then(|text| text.width_setting())
                        .map(rmapi::files::page::TextWidth::code)
                })
            }

            /// the `.rm` format version the page is written in: 3, 5 or 6
            ///
            /// # Errors
            /// As for the holder.
            #[wasm_bindgen::prelude::wasm_bindgen(js_name = formatVersion)]
            pub fn format_version(&self) -> Result<u8, wasm_bindgen::JsValue> {
                use crate::page::ReadPage as _;
                self.read_page(rmapi::files::page::Page::format_version)
            }

            /// the screen the page was drawn on, upright, as `[width, height]`
            ///
            /// # Errors
            /// As for the holder.
            pub fn screen(&self) -> Result<Vec<u32>, wasm_bindgen::JsValue> {
                use crate::page::ReadPage as _;
                self.read_page(|page| {
                    let (width, height) = page.screen();
                    vec![width, height]
                })
            }

            /// the page's size standing `orientation`, as `[width, height, pageHeight]`
            ///
            /// # Errors
            /// A `TypeError` for an orientation that is not text, and as for the holder.
            #[wasm_bindgen::prelude::wasm_bindgen(js_name = pageSize)]
            pub fn page_size(&self, orientation: &str) -> Result<Vec<f32>, wasm_bindgen::JsValue> {
                use crate::page::ReadPage as _;
                let orientation = crate::page::orientation(orientation)?;
                self.read_page(|page| {
                    let size = page.size(&orientation);
                    vec![size.width(), size.height(), size.page_height()]
                })
            }

            /// how the page's coordinates land on the page shown standing `orientation`, over
            /// a notebook page, or over a PDF page `width` by `height` points when given
            ///
            /// # Errors
            /// A `TypeError` for an orientation that is not text, and as for the holder.
            pub fn frame(
                &self,
                orientation: &str,
                width: Option<f32>,
                height: Option<f32>,
            ) -> Result<Option<crate::page::PageTransform>, wasm_bindgen::JsValue> {
                use crate::page::ReadPage as _;
                let orientation = crate::page::orientation(orientation)?;
                let over = crate::page::over(width, height);
                self.read_page(|page| {
                    page.frame(&orientation, over)
                        .map(crate::page::PageTransform::of)
                })
            }

            /// what places the page's points on the page as it is shown
            ///
            /// # Errors
            /// As for the holder.
            pub fn geometry(&self) -> Result<crate::page::PageGeometry, wasm_bindgen::JsValue> {
                use crate::page::ReadPage as _;
                self.read_page(|page| crate::page::PageGeometry::of(page.geometry()))
            }

            /// the smallest rectangle holding everything on the page, as
            /// `[minX, minY, maxX, maxY]`, or `undefined` for a page with nothing on it
            ///
            /// # Errors
            /// As for the holder.
            #[wasm_bindgen::prelude::wasm_bindgen(js_name = contentBounds)]
            pub fn content_bounds(&self) -> Result<Option<Vec<f32>>, wasm_bindgen::JsValue> {
                use crate::page::ReadPage as _;
                self.read_page(|page| {
                    page.content_bounds()
                        .map(|bounds| vec![bounds.min_x, bounds.min_y, bounds.max_x, bounds.max_y])
                })
            }
        }
    };
}

pub(crate) use page_reads;

/// the edit methods of an [`EditPage`] holder, as `rmapi-js`'s page editor calls them
///
/// `page_edits!(Holder)` adds them to the exported class `Holder`: `addLayer`,
/// `drawingLayer`, `addStrokes`, `addHighlight`, `erase`, `renameLayer`, `setLayerVisible`,
/// `makeLayerCurrent`, `createText`, `replaceText`, `insertFormatted`, `insertFormat`,
/// `setTextWidth` and `setParagraphStyle`. A layer is named by its twenty-five raw bytes, an
/// item by its slot, and a text offset in UTF-16 code units. Another module stamps a holder
/// with `pub(crate) use page_edits;` added after this definition, and an `EditPage` impl
/// that calls the holder's `edit`, as a library's open page would.
macro_rules! page_edits {
    ($holder:ident) => {
        #[wasm_bindgen::prelude::wasm_bindgen(js_class = $holder)]
        impl $holder {
            /// add a layer after the page's last one, returning its id
            ///
            /// # Errors
            /// A `LayerError` if the page refuses it, and as for the holder.
            #[wasm_bindgen::prelude::wasm_bindgen(js_name = addLayer)]
            pub fn add_layer(&mut self, name: &str) -> Result<Vec<u8>, wasm_bindgen::JsValue> {
                use crate::convert::JsError as _;
                use crate::page::EditPage as _;
                self.edit_page(|edit| {
                    let layer = edit.add_layer(name).map_err(|error| error.to_js())?;
                    Ok(layer.id().to_raw().to_vec())
                })
            }

            /// the layer to draw on, made if the page has none, as its id
            ///
            /// # Errors
            /// A `LayerError` if the page refuses it, and as for the holder.
            #[wasm_bindgen::prelude::wasm_bindgen(js_name = drawingLayer)]
            pub fn drawing_layer(&mut self) -> Result<Vec<u8>, wasm_bindgen::JsValue> {
                use crate::convert::JsError as _;
                use crate::page::EditPage as _;
                self.edit_page(|edit| {
                    let layer = edit.drawing_layer().map_err(|error| error.to_js())?;
                    Ok(layer.id().to_raw().to_vec())
                })
            }

            /// draw the strokes of a buffer of kind 2, returning their slots
            ///
            /// # Errors
            /// A `ViewError` for a buffer that is not one, a `LayerError` if the page
            /// refuses them, and as for the holder.
            #[wasm_bindgen::prelude::wasm_bindgen(js_name = addStrokes)]
            pub fn add_strokes(
                &mut self,
                layer: &[u8],
                place: &str,
                after: Option<u64>,
                strokes: &[u8],
            ) -> Result<Vec<u64>, wasm_bindgen::JsValue> {
                use crate::convert::JsError as _;
                use crate::page::EditPage as _;
                let at = crate::page::at(place, after)?;
                let read = rmapi::views::strokes::decode(strokes)
                    .map_err(|error| crate::convert::named("ViewError", &error))?;
                self.edit_page(|edit| {
                    let mut layer = crate::page::layer_mut(edit, layer)?;
                    let slots = layer
                        .add_strokes(
                            at,
                            read.iter().map(rmapi::views::strokes::StrokeBuf::as_stroke),
                        )
                        .map_err(|error| error.to_js())?;
                    Ok(slots.map(rmapi::files::page::Slot::to_raw).collect())
                })
            }

            /// add a highlight, returning its slot
            ///
            /// # Errors
            /// A `TypeError` for a value that is not a highlight, a `LayerError` if the page
            /// refuses it, and as for the holder.
            #[wasm_bindgen::prelude::wasm_bindgen(js_name = addHighlight)]
            pub fn add_highlight(
                &mut self,
                layer: &[u8],
                place: &str,
                after: Option<u64>,
                highlight: wasm_bindgen::JsValue,
            ) -> Result<u64, wasm_bindgen::JsValue> {
                use crate::convert::JsError as _;
                use crate::page::EditPage as _;
                let at = crate::page::at(place, after)?;
                let highlight = crate::page::highlight(highlight)?;
                self.edit_page(|edit| {
                    let mut layer = crate::page::layer_mut(edit, layer)?;
                    let slot = layer
                        .add_highlight(at, highlight)
                        .map_err(|error| error.to_js())?;
                    Ok(slot.to_raw())
                })
            }

            /// erase strokes and highlights of a layer, all or none
            ///
            /// # Errors
            /// A `LayerError` if the page refuses it, and as for the holder.
            pub fn erase(
                &mut self,
                layer: &[u8],
                slots: Vec<u64>,
            ) -> Result<(), wasm_bindgen::JsValue> {
                use crate::convert::JsError as _;
                use crate::page::EditPage as _;
                self.edit_page(|edit| {
                    let mut layer = crate::page::layer_mut(edit, layer)?;
                    layer
                        .erase(slots.into_iter().map(rmapi::files::page::Slot::from_raw))
                        .map_err(|error| error.to_js())
                })
            }

            /// rename a layer
            ///
            /// # Errors
            /// A `LayerError` if the page refuses it, and as for the holder.
            #[wasm_bindgen::prelude::wasm_bindgen(js_name = renameLayer)]
            pub fn rename_layer(
                &mut self,
                layer: &[u8],
                name: &str,
            ) -> Result<(), wasm_bindgen::JsValue> {
                use crate::convert::JsError as _;
                use crate::page::EditPage as _;
                self.edit_page(|edit| {
                    crate::page::layer_mut(edit, layer)?
                        .rename(name)
                        .map_err(|error| error.to_js())
                })
            }

            /// show or hide a layer
            ///
            /// # Errors
            /// A `LayerError` if the page refuses it, and as for the holder.
            #[wasm_bindgen::prelude::wasm_bindgen(js_name = setLayerVisible)]
            pub fn set_layer_visible(
                &mut self,
                layer: &[u8],
                visible: bool,
            ) -> Result<(), wasm_bindgen::JsValue> {
                use crate::convert::JsError as _;
                use crate::page::EditPage as _;
                self.edit_page(|edit| {
                    crate::page::layer_mut(edit, layer)?
                        .set_visible(visible)
                        .map_err(|error| error.to_js())
                })
            }

            /// make a layer the page's selected layer
            ///
            /// # Errors
            /// A `LayerError` if the page refuses it, and as for the holder.
            #[wasm_bindgen::prelude::wasm_bindgen(js_name = makeLayerCurrent)]
            pub fn make_layer_current(
                &mut self,
                layer: &[u8],
            ) -> Result<(), wasm_bindgen::JsValue> {
                use crate::convert::JsError as _;
                use crate::page::EditPage as _;
                self.edit_page(|edit| {
                    crate::page::layer_mut(edit, layer)?
                        .make_current()
                        .map_err(|error| error.to_js())
                })
            }

            /// add empty typed text in the box the tablet `model` gives it, unless the page
            /// has typed text
            ///
            /// # Errors
            /// A `TypeError` for an unknown model, a `TextError` if the page refuses it, and
            /// as for the holder.
            #[wasm_bindgen::prelude::wasm_bindgen(js_name = createText)]
            pub fn create_text(&mut self, model: &str) -> Result<(), wasm_bindgen::JsValue> {
                use crate::convert::JsError as _;
                use crate::page::EditPage as _;
                let model = crate::page::device_model(model)?;
                self.edit_page(|edit| {
                    edit.text()
                        .or_create(model)
                        .map(|_| ())
                        .map_err(|error| error.to_js())
                })
            }

            /// replace the typed text from `start` to `end` with `text`
            ///
            /// # Errors
            /// A `TextError` if the page refuses it, and as for the holder.
            #[wasm_bindgen::prelude::wasm_bindgen(js_name = replaceText)]
            pub fn replace_text(
                &mut self,
                start: u32,
                end: u32,
                text: &str,
            ) -> Result<(), wasm_bindgen::JsValue> {
                use crate::convert::JsError as _;
                use crate::page::EditPage as _;
                self.edit_page(|edit| {
                    crate::page::text_mut(edit)?
                        .replace(crate::page::offset(start)..crate::page::offset(end), text)
                        .map_err(|error| error.to_js())
                })
            }

            /// insert `text` at `at` in `format`, `"bold"` or `"italic"`
            ///
            /// # Errors
            /// A `TextError` if the page refuses it, and as for the holder.
            #[wasm_bindgen::prelude::wasm_bindgen(js_name = insertFormatted)]
            pub fn insert_formatted(
                &mut self,
                at: u32,
                text: &str,
                format: &str,
            ) -> Result<(), wasm_bindgen::JsValue> {
                use crate::convert::JsError as _;
                use crate::page::EditPage as _;
                let format = crate::page::text_format(format)?;
                self.edit_page(|edit| {
                    crate::page::text_mut(edit)?
                        .insert_formatted(crate::page::offset(at), text, format)
                        .map_err(|error| error.to_js())
                })
            }

            /// insert one inline format code at `at`
            ///
            /// # Errors
            /// A `TextError` if the page refuses it, and as for the holder.
            #[wasm_bindgen::prelude::wasm_bindgen(js_name = insertFormat)]
            pub fn insert_format(
                &mut self,
                at: u32,
                code: u32,
            ) -> Result<(), wasm_bindgen::JsValue> {
                use crate::convert::JsError as _;
                use crate::page::EditPage as _;
                self.edit_page(|edit| {
                    crate::page::text_mut(edit)?
                        .insert_format(
                            crate::page::offset(at),
                            rmapi::files::page::InlineFormat::from_code(code),
                        )
                        .map_err(|error| error.to_js())
                })
            }

            /// set the typed text's width setting by its code
            ///
            /// # Errors
            /// A `TextError` if the page refuses it, and as for the holder.
            #[wasm_bindgen::prelude::wasm_bindgen(js_name = setTextWidth)]
            pub fn set_text_width(&mut self, code: u8) -> Result<(), wasm_bindgen::JsValue> {
                use crate::convert::JsError as _;
                use crate::page::EditPage as _;
                let width = rmapi::files::page::TextWidth::from_code(code);
                self.edit_page(|edit| {
                    crate::page::text_mut(edit)?
                        .set_width(width)
                        .map_err(|error| error.to_js())
                })
            }

            /// set the style of the paragraph holding `at`, by its code
            ///
            /// # Errors
            /// A `TextError` if the page refuses it, and as for the holder.
            #[wasm_bindgen::prelude::wasm_bindgen(js_name = setParagraphStyle)]
            pub fn set_paragraph_style(
                &mut self,
                at: u32,
                code: u8,
            ) -> Result<(), wasm_bindgen::JsValue> {
                use crate::convert::JsError as _;
                use crate::page::EditPage as _;
                self.edit_page(|edit| {
                    crate::page::text_mut(edit)?
                        .set_paragraph_style(
                            crate::page::offset(at),
                            rmapi::files::page::ParagraphStyle::from_code(code),
                        )
                        .map_err(|error| error.to_js())
                })
            }
        }
    };
}

pub(crate) use page_edits;

/// the version `[stamp, number]` names, if both are given
pub(crate) fn since(stamp: Option<u32>, number: Option<u64>) -> Option<PageVersion> {
    stamp
        .zip(number)
        .map(|(stamp, number)| PageVersion::from_raw((stamp, number)))
}

/// a text format by its name
pub(crate) fn text_format(name: &str) -> Result<TextFormat, JsValue> {
    match name {
        "bold" => Ok(TextFormat::Bold),
        "italic" => Ok(TextFormat::Italic),
        _ => Err(type_error("a format is \"bold\" or \"italic\"")),
    }
}

/// a `.rm` page, read from its bytes or made blank
#[wasm_bindgen]
#[derive(Debug, Clone)]
pub struct Page {
    inner: Rc<RefCell<CorePage>>,
}

impl Page {
    /// `page`, to hand to JavaScript
    pub(crate) fn of(page: CorePage) -> Self {
        crate::heap::grow_ahead();
        Self {
            inner: Rc::new(RefCell::new(page)),
        }
    }

    /// a copy of the page
    pub(crate) fn copy(&self) -> CorePage {
        self.inner.borrow().clone()
    }
}

impl ReadPage for Page {
    fn read_page<T>(&self, read: impl FnOnce(&CorePage) -> T) -> Result<T, JsValue> {
        Ok(read(&self.inner.borrow()))
    }
}

page_reads!(Page);

#[wasm_bindgen]
impl Page {
    /// read a `.rm` file
    ///
    /// # Errors
    /// A `ReadError` if the bytes are not a page this version reads.
    pub fn parse(bytes: &[u8]) -> Result<Self, JsValue> {
        CorePage::read(bytes)
            .map(Self::of)
            .map_err(|error| error.to_js())
    }

    /// a new page as the tablet `model` makes it
    ///
    /// # Errors
    /// A `TypeError` for an unknown model number.
    pub fn blank(model: &str) -> Result<Self, JsValue> {
        Ok(Self::of(CorePage::blank(device_model(model)?)))
    }

    /// a copy of the page that shares no edits with this one
    #[wasm_bindgen(js_name = clone)]
    #[must_use]
    pub fn duplicate(&self) -> Self {
        Self::of(self.copy())
    }

    /// merge `other`, another copy of the page, into this one
    ///
    /// # Errors
    /// A `MergeError` if the two cannot be merged without guessing; the page is then left as
    /// it was.
    pub fn merge(&self, other: &Self) -> Result<(), JsValue> {
        // a page merged with itself, or with an editor's page, shares the cell
        let other = other.copy();
        let merged = self.inner.borrow_mut().merge(&other);
        merged.map_err(|error| error.to_js())
    }

    /// an editor of this page that edits as `install`
    ///
    /// # Errors
    /// A `TypeError` if `install` is not a uuid.
    #[wasm_bindgen(js_name = editAs)]
    pub fn edit_as(&self, install: &str) -> Result<PageEditor, JsValue> {
        let install = InstallId::parse(install).map_err(|error| named("TypeError", &error))?;
        Ok(PageEditor {
            page: Rc::clone(&self.inner),
            install,
        })
    }
}

/// a [`Page`] edited as one install
#[wasm_bindgen]
#[derive(Debug)]
pub struct PageEditor {
    page: Rc<RefCell<CorePage>>,
    install: InstallId,
}

impl EditPage for PageEditor {
    fn edit_page<T>(
        &mut self,
        edit: impl FnOnce(&mut PageMut<'_>) -> Result<T, JsValue>,
    ) -> Result<T, JsValue> {
        let mut page = self.page.borrow_mut();
        let mut editing = page.edit_as(self.install).map_err(|error| error.to_js())?;
        edit(&mut editing)
    }
}

page_edits!(PageEditor);

/// a page the client holds, which it edits as its own install; freeing it lets the page go
#[wasm_bindgen]
#[derive(Debug)]
pub struct ClientPage {
    held: Holding<rmapi::ClientPage<Shared>>,
}

impl ClientPage {
    /// `held`, to hand to JavaScript
    const fn of(held: rmapi::ClientPage<Shared>) -> Self {
        Self {
            held: Holding::Held(held),
        }
    }
}

impl ReadPage for ClientPage {
    fn read_page<T>(&self, read: impl FnOnce(&CorePage) -> T) -> Result<T, JsValue> {
        Ok(read(&self.held))
    }
}

impl EditPage for ClientPage {
    fn edit_page<T>(
        &mut self,
        edit: impl FnOnce(&mut PageMut<'_>) -> Result<T, JsValue>,
    ) -> Result<T, JsValue> {
        let mut editing = self
            .held
            .held_mut()?
            .edit()
            .map_err(|error| error.to_js())?;
        edit(&mut editing)
    }
}

page_reads!(ClientPage);
page_edits!(ClientPage);
holder!(ClientPage, held);

#[wasm_bindgen]
impl ClientPage {
    /// the page's id
    ///
    /// # Errors
    /// A `TypeError` once let go of.
    pub fn id(&self) -> Result<String, JsValue> {
        match &self.held {
            Holding::Held(held) => Ok(held.id().to_string()),
            _ => Err(type_error(
                "the page was let go of, or a push or pull has it",
            )),
        }
    }

    /// merge `newer`, another copy of the page, into this one
    ///
    /// # Errors
    /// A `MergeError` if the two cannot be merged without guessing, and a `PutRunningError`
    /// while a push or pull runs; the page is then left as it was.
    pub fn merge(&mut self, newer: &Page) -> Result<(), JsValue> {
        self.held
            .held_mut()?
            .merge(&newer.inner.borrow())
            .map_err(|error| error.to_js())
    }

    /// the page, once let go of with `release`
    #[wasm_bindgen(js_name = intoPage)]
    #[must_use]
    pub fn into_page(self) -> Page {
        Page::of((*self.held).clone())
    }
}

/// pages gathered for one `putManyPages`, each copied as it is added
#[wasm_bindgen]
#[derive(Debug, Default)]
pub struct PageBatch {
    pages: Vec<(PageId, CorePage)>,
}

#[wasm_bindgen]
impl PageBatch {
    /// an empty batch
    #[wasm_bindgen(constructor)]
    #[must_use]
    pub fn new() -> Self {
        Self::default()
    }

    /// add a copy of `page` as page `id`
    ///
    /// # Errors
    /// A `TypeError` if `id` is not a uuid.
    pub fn add(&mut self, id: &str, page: &Page) -> Result<(), JsValue> {
        self.pages.push((page_id(id)?, page.copy()));
        Ok(())
    }

    /// add a copy of a client's page as page `id`
    ///
    /// # Errors
    /// A `TypeError` if `id` is not a uuid.
    #[wasm_bindgen(js_name = addHeld)]
    pub fn add_held(&mut self, id: &str, page: &ClientPage) -> Result<(), JsValue> {
        self.pages.push((page_id(id)?, (*page.held).clone()));
        Ok(())
    }
}

fn document(id: &str, hash: &str) -> Result<DocumentRef, JsValue> {
    read_ref::<Document>(id, hash)
}

/// the client's calls that read and write pages
#[wasm_bindgen]
impl Client {
    /// a page of the document, held by the client, or `undefined` if it has no `.rm`
    pub fn page(&self, id: String, hash: String, page: String) -> Promise {
        self.run(move |client| async move {
            let item = document(&id, &hash)?;
            let page = page_id(&page)?;
            let held = (&client)
                .page(item, page)
                .await
                .map_err(|error| error.to_js())?;
            Ok(held.map_or(JsValue::UNDEFINED, |held| ClientPage::of(held).into()))
        })
    }

    /// the account's copy of a page, not held, or `undefined` if it has no `.rm`
    #[wasm_bindgen(js_name = accountPage)]
    pub fn account_page(&self, id: String, hash: String, page: String) -> Promise {
        self.run(move |client| async move {
            let item = document(&id, &hash)?;
            let page = page_id(&page)?;
            let read = client
                .account_page(item, page)
                .await
                .map_err(|error| error.to_js())?;
            Ok(read.map_or(JsValue::UNDEFINED, |read| Page::of(read).into()))
        })
    }

    /// every page of the document that has a `.rm`, each held, in page order
    #[wasm_bindgen(js_name = allPages)]
    pub fn all_pages(&self, id: String, hash: String) -> Promise {
        self.run(move |client| async move {
            let item = document(&id, &hash)?;
            let pages = (&client)
                .all_pages(item)
                .await
                .map_err(|error| error.to_js())?;
            Ok(pages
                .into_iter()
                .map(|held| JsValue::from(ClientPage::of(held)))
                .collect::<Array>()
                .into())
        })
    }

    /// write a copy of `page` as page `page_id`, resolving to the document's new reference
    #[wasm_bindgen(js_name = putPage)]
    pub fn put_page(&self, id: String, hash: String, page_id_text: String, page: &Page) -> Promise {
        let value = page.copy();
        self.put_one(id, hash, page_id_text, value)
    }

    /// write a copy of a held page as page `page_id`
    #[wasm_bindgen(js_name = putHeldPage)]
    pub fn put_held_page(
        &self,
        id: String,
        hash: String,
        page_id_text: String,
        page: &ClientPage,
    ) -> Promise {
        let value = (*page.held).clone();
        self.put_one(id, hash, page_id_text, value)
    }

    /// write every page of `batch` in one root write
    #[wasm_bindgen(js_name = putManyPages)]
    pub fn put_many_pages(&self, id: String, hash: String, batch: PageBatch) -> Promise {
        self.run(move |client| async move {
            let item = document(&id, &hash)?;
            let done = client
                .put_many_pages(item, &batch.pages)
                .await
                .map_err(|error| error.to_js())?;
            Ok(item_ref(done))
        })
    }

    /// hold `page` as page `page_id` of the document, taking it out of `page`, which is then
    /// left blank
    ///
    /// # Errors
    /// An `AlreadyOpenError` if the client holds a copy of the page; `page` is then left as it
    /// was.
    pub fn adopt(
        &self,
        id: &str,
        hash: &str,
        page_id_text: &str,
        page: &Page,
    ) -> Result<ClientPage, JsValue> {
        let item = document(id, hash)?;
        let page_id = page_id(page_id_text)?;
        let value = page.inner.replace(CorePage::blank(DeviceModel::Rm110));
        match (&self.core()).adopt(item, page_id, value) {
            Ok(held) => Ok(ClientPage::of(held)),
            Err(refused) => {
                let error = refused.open.to_js();
                page.inner.replace(*refused.value);
                Err(error)
            }
        }
    }

    /// a blank page as the tablet `model` makes it, held as page `page_id` of the document
    ///
    /// # Errors
    /// A `TypeError` for an unknown model, and an `AlreadyOpenError` if the client holds a
    /// copy of the page.
    #[wasm_bindgen(js_name = blankPage)]
    pub fn blank_page(
        &self,
        id: &str,
        hash: &str,
        page_id_text: &str,
        model: &str,
    ) -> Result<ClientPage, JsValue> {
        let item = document(id, hash)?;
        let page_id = page_id(page_id_text)?;
        let model = device_model(model)?;
        let held = (&self.core())
            .blank_page(item, page_id, model)
            .map_err(|error| error.to_js())?;
        Ok(ClientPage::of(held))
    }
}

impl Client {
    fn put_one(&self, id: String, hash: String, page: String, value: CorePage) -> Promise {
        self.run(move |client| async move {
            let item = document(&id, &hash)?;
            let page = page_id(&page)?;
            let done = client
                .put_page(item, page, &value)
                .await
                .map_err(|error| error.to_js())?;
            Ok(item_ref(done))
        })
    }
}
