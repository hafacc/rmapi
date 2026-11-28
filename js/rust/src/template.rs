//! the template a page names, and why a template could not be laid out

use crate::convert::{named, type_error, with_field};
use rmapi::files::template::{LayoutError, PageTemplate, Paper};
use wasm_bindgen::prelude::*;

/// the papers by the names JavaScript gives them
const PAPERS: [(&str, Paper); 73] = [
    ("blank", Paper::Blank),
    ("isometric", Paper::Isometric),
    ("notes", Paper::Notes),
    ("perspective1", Paper::Perspective1),
    ("perspective2", Paper::Perspective2),
    ("bassTab", Paper::BassTab),
    ("calligraphyLarge", Paper::CalligraphyLarge),
    ("calligraphyMedium", Paper::CalligraphyMedium),
    ("checklist", Paper::Checklist),
    ("cornell", Paper::Cornell),
    ("day", Paper::Day),
    ("dotsLarge", Paper::DotsLarge),
    ("dotsSmall", Paper::DotsSmall),
    ("dotsSmallBottom", Paper::DotsSmallBottom),
    ("dotsSmallTop", Paper::DotsSmallTop),
    ("fourStoryboards", Paper::FourStoryboards),
    ("gridBottom", Paper::GridBottom),
    ("gridLarge", Paper::GridLarge),
    ("gridMarginLarge", Paper::GridMarginLarge),
    ("gridMarginMedium", Paper::GridMarginMedium),
    ("gridMedium", Paper::GridMedium),
    ("gridSmall", Paper::GridSmall),
    ("gridTop", Paper::GridTop),
    ("guitarChords", Paper::GuitarChords),
    ("guitarTab", Paper::GuitarTab),
    ("hexagonLarge", Paper::HexagonLarge),
    ("hexagonMedium", Paper::HexagonMedium),
    ("hexagonSmall", Paper::HexagonSmall),
    ("linedBottom", Paper::LinedBottom),
    ("linedHeading", Paper::LinedHeading),
    ("linedTop", Paper::LinedTop),
    ("linesLarge", Paper::LinesLarge),
    ("linesMedium", Paper::LinesMedium),
    ("linesSmall", Paper::LinesSmall),
    ("marginLarge", Paper::MarginLarge),
    ("marginMedium", Paper::MarginMedium),
    ("marginSmall", Paper::MarginSmall),
    ("oneStoryboard", Paper::OneStoryboard),
    ("pianoSheetLarge", Paper::PianoSheetLarge),
    ("pianoSheetMedium", Paper::PianoSheetMedium),
    ("pianoSheetSmall", Paper::PianoSheetSmall),
    ("twoStoryboards", Paper::TwoStoryboards),
    ("usCollege", Paper::UsCollege),
    ("usLegal", Paper::UsLegal),
    ("week", Paper::Week),
    ("week2", Paper::Week2),
    ("weekUs", Paper::WeekUs),
    (
        "landscapeCalligraphyLarge",
        Paper::LandscapeCalligraphyLarge,
    ),
    (
        "landscapeCalligraphyMedium",
        Paper::LandscapeCalligraphyMedium,
    ),
    ("landscapeChecklist", Paper::LandscapeChecklist),
    ("landscapeChecklistDouble", Paper::LandscapeChecklistDouble),
    ("landscapeDayPlanner", Paper::LandscapeDayPlanner),
    ("landscapeDotsBottom", Paper::LandscapeDotsBottom),
    ("landscapeDotsTop", Paper::LandscapeDotsTop),
    ("landscapeFourStoryboards", Paper::LandscapeFourStoryboards),
    ("landscapeGridBottom", Paper::LandscapeGridBottom),
    ("landscapeGridMarginLarge", Paper::LandscapeGridMarginLarge),
    (
        "landscapeGridMarginMedium",
        Paper::LandscapeGridMarginMedium,
    ),
    ("landscapeGridTop", Paper::LandscapeGridTop),
    ("landscapeLinesBottom", Paper::LandscapeLinesBottom),
    ("landscapeLinesMedium", Paper::LandscapeLinesMedium),
    ("landscapeLinesSmall", Paper::LandscapeLinesSmall),
    ("landscapeLinesTop", Paper::LandscapeLinesTop),
    ("landscapeMarginMedium", Paper::LandscapeMarginMedium),
    ("landscapeMarginSmall", Paper::LandscapeMarginSmall),
    ("landscapeOneStoryboard", Paper::LandscapeOneStoryboard),
    ("landscapeOneStoryboard2", Paper::LandscapeOneStoryboard2),
    ("landscapePianoSheetLarge", Paper::LandscapePianoSheetLarge),
    (
        "landscapePianoSheetMedium",
        Paper::LandscapePianoSheetMedium,
    ),
    ("landscapePianoSheetSmall", Paper::LandscapePianoSheetSmall),
    ("landscapeTwoStoryboards", Paper::LandscapeTwoStoryboards),
    ("landscapeWeek", Paper::LandscapeWeek),
    ("landscapeWeekUs", Paper::LandscapeWeekUs),
];

/// the paper JavaScript names `name`
pub(crate) fn paper(name: &str) -> Result<Paper, JsValue> {
    PAPERS
        .iter()
        .find(|(known, _)| *known == name)
        .map(|(_, paper)| *paper)
        .ok_or_else(|| type_error(&format!("{name} is not a paper rmapi has")))
}

fn paper_name(paper: Paper) -> &'static str {
    PAPERS
        .iter()
        .find(|(_, known)| *known == paper)
        .map_or("blank", |(name, _)| name)
}

/// a template that could not be laid out, with why as `reason`
pub(crate) fn layout_error(error: LayoutError) -> JsValue {
    let reason = match error {
        LayoutError::Undefined => "undefined",
        LayoutError::Malformed => "malformed",
        _ => "tooLarge",
    };
    with_field(
        named("LayoutError", &error),
        "reason",
        &JsValue::from_str(reason),
    )
}

fn set(object: &js_sys::Object, key: &str, value: &JsValue) {
    // a key set on a plain object made here cannot fail
    let _ = js_sys::Reflect::set(object, &JsValue::from_str(key), value);
}

/// the template a page's `template` names, as an object, or `undefined` for an empty name or
/// a `:p` or `:l` name whose id does not read
#[wasm_bindgen(js_name = pageTemplate)]
#[must_use]
pub fn page_template(name: &str) -> JsValue {
    PageTemplate::parse(name).map_or(JsValue::UNDEFINED, |template| {
        page_template_object(&template)
    })
}

/// a template a page names, as `rmapi-js`'s `PageTemplate` object
pub(crate) fn page_template_object(template: &PageTemplate) -> JsValue {
    let object = js_sys::Object::new();
    match template {
        PageTemplate::BuiltIn(paper) => {
            set(&object, "type", &JsValue::from_str("builtIn"));
            set(&object, "paper", &JsValue::from_str(paper_name(*paper)));
        }
        PageTemplate::Account { id, landscape } => {
            set(&object, "type", &JsValue::from_str("account"));
            set(&object, "id", &JsValue::from_str(&id.to_string()));
            set(&object, "landscape", &JsValue::from_bool(*landscape));
        }
        PageTemplate::OnTablet { name } => {
            set(&object, "type", &JsValue::from_str("onTablet"));
            set(&object, "name", &JsValue::from_str(name));
        }
        _ => return JsValue::UNDEFINED,
    }
    object.into()
}

/// a `PageTemplate` object of `rmapi-js`
#[derive(serde::Deserialize)]
#[serde(tag = "type", rename_all = "camelCase")]
enum PageTemplateIn {
    BuiltIn { paper: String },
    Account { id: String, landscape: bool },
    OnTablet { name: String },
}

/// the name a page gives `template` by, as the tablet writes it
///
/// # Errors
/// A `TypeError` for a value that is not a `PageTemplate`.
#[wasm_bindgen(js_name = pageTemplateName)]
pub fn page_template_name(template: JsValue) -> Result<String, JsValue> {
    Ok(page_template_in(template)?.to_string())
}

/// a `PageTemplate` object of `rmapi-js` as the core's
pub(crate) fn page_template_in(template: JsValue) -> Result<PageTemplate, JsValue> {
    Ok(match crate::convert::from_js(template)? {
        PageTemplateIn::BuiltIn { paper: name } => PageTemplate::BuiltIn(paper(&name)?),
        PageTemplateIn::Account { id, landscape } => PageTemplate::Account {
            id: crate::convert::item_id(&id)?,
            landscape,
        },
        PageTemplateIn::OnTablet { name } => PageTemplate::parse(&name)
            .filter(|template| matches!(template, PageTemplate::OnTablet { .. }))
            .ok_or_else(|| type_error(&format!("{name:?} is not a template on the tablet")))?,
    })
}

/// the name a page gives the tablet's paper `paper` by, as the tablet writes it
///
/// # Errors
/// A `TypeError` if `paper` is not a paper rmapi has a version of.
#[wasm_bindgen(js_name = builtInPageName)]
pub fn built_in_page_name(paper_wire: &str) -> Result<String, JsValue> {
    Ok(paper(paper_wire)?.page_name().to_owned())
}

/// the name of every paper rmapi has a version of, in the core's order
#[wasm_bindgen]
#[must_use]
pub fn papers() -> Vec<String> {
    Paper::ALL
        .iter()
        .filter_map(|paper| {
            PAPERS
                .iter()
                .find(|(_, named)| named == paper)
                .map(|(name, _)| (*name).to_owned())
        })
        .collect()
}
