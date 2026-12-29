//! the json files a document keeps once per page

use super::recorded::{Change, Overwritten, Recorded, changes, parse_file, recorded_file};
use crate::entities::FileHash;
use crate::error::ValidationError;
use crate::files::{Color, Number};
use serde::{Deserialize, Serialize};
use serde_json::{Map, Value};
use std::borrow::Cow;

/// the keys a [`PageLayer`] names
const PAGE_LAYER_KEYS: &[&str] = &["name"];
super::extra_without!(page_layer_extra, PAGE_LAYER_KEYS);

/// the keys a [`PageMetadata`] names
const PAGE_METADATA_KEYS: &[&str] = &["layers"];
super::extra_without!(page_metadata_extra, PAGE_METADATA_KEYS);

/// the keys a [`HighlightRect`] names
const HIGHLIGHT_RECT_KEYS: &[&str] = &["x", "y", "width", "height"];
super::extra_without!(highlight_rect_extra, HIGHLIGHT_RECT_KEYS);

/// the keys a [`HighlightFragment`] names
const HIGHLIGHT_FRAGMENT_KEYS: &[&str] = &["text", "color", "start", "length", "rects"];
super::extra_without!(highlight_fragment_extra, HIGHLIGHT_FRAGMENT_KEYS);

/// a value, null as its default
fn or_default<'de, D: serde::Deserializer<'de>, T: Deserialize<'de> + Default>(
    deserializer: D,
) -> Result<T, D::Error> {
    Ok(Option::<T>::deserialize(deserializer)?.unwrap_or_default())
}

const fn yellow() -> Color {
    Color::Yellow
}

/// a color, null as yellow
fn color_or_yellow<'de, D: serde::Deserializer<'de>>(deserializer: D) -> Result<Color, D::Error> {
    Ok(Option::<Color>::deserialize(deserializer)?.unwrap_or(Color::Yellow))
}

fn zero() -> Number {
    Number::from(0u64)
}

/// a number, null as zero
fn number_or_zero<'de, D: serde::Deserializer<'de>>(deserializer: D) -> Result<Number, D::Error> {
    Ok(Option::<Number>::deserialize(deserializer)?.unwrap_or_else(zero))
}

/// a whole number from 0 to `u32::MAX`, `1.0` as 1 and null as 0
fn whole_or_zero<'de, D: serde::Deserializer<'de>>(deserializer: D) -> Result<u32, D::Error> {
    match super::lenient::whole_or_none(deserializer)? {
        Some(number) => u32::try_from(number).map_err(serde::de::Error::custom),
        None => Ok(0),
    }
}

/// the keys a [`PageHighlights`] names
const PAGE_HIGHLIGHTS_KEYS: &[&str] = &["highlights"];
super::extra_without!(page_highlights_extra, PAGE_HIGHLIGHTS_KEYS);

/// one layer of a page
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[non_exhaustive]
pub struct PageLayer {
    /// the name shown for the layer
    pub name: String,
    /// every other key, where one a field names is not written
    #[serde(flatten, serialize_with = "page_layer_extra")]
    pub extra: Map<String, Value>,
}

impl PageLayer {
    /// a layer with the given name
    pub fn new(name: impl Into<String>) -> Self {
        Self {
            name: name.into(),
            extra: Map::new(),
        }
    }
}

/// the fields of a page's metadata, which keeps a key it does not name in `extra`
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, Default)]
pub(crate) struct PageMetadataFields {
    /// the page's layers, in the order the page's strokes list them
    layers: Vec<PageLayer>,
    /// every other key, where one a field names is not written
    #[serde(flatten, serialize_with = "page_metadata_extra")]
    pub(crate) extra: Map<String, Value>,
}

/// one layer set at its place in the list
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub(crate) struct LayerEdit {
    /// the layer's place, counting from zero
    index: usize,
    /// the layer
    layer: PageLayer,
    /// the path of the layer's key, `layers/<index>`
    key: String,
}

changes! {
    /// one edit of a page's metadata
    pub(crate) enum PageMetadataChange of PageMetadataFields {
        Layers(layers: Vec<PageLayer>) = "layers",
    }
    custom {
        Layer(LayerEdit) {
            apply(edit, file) => match file.layers.get_mut(edit.index) {
                Some(layer) => layer.clone_from(&edit.layer),
                None => file.layers.push(edit.layer.clone()),
            },
            same_field(first, second) => first.index == second.index,
            same_in(edit, one, other) => one.layers.get(edit.index) == other.layers.get(edit.index),
            key(edit) => edit.key.as_str(),
            also => &["layers"],
        }
    }
}

/// a page's `<id>/<page>-metadata.json`, which names its layers, as read, with the edits
/// made to it since
///
/// Each setter records an edit, timed by [`now_millis`](crate::now_millis), and [`merge`](Self::merge)
/// puts the edits on a newer version as [`Metadata::merge`](super::Metadata::merge) does,
/// one layer at a time. A key it does not name is kept in [`extra`](Self::extra).
#[derive(Clone, PartialEq, Serialize, Deserialize)]
#[serde(transparent)]
pub struct PageMetadata {
    file: Recorded<PageMetadataFields, PageMetadataChange>,
}

recorded_file!(PageMetadata, PageMetadataFields, PageMetadataChange);

impl PageMetadata {
    /// the metadata of a page with these layers, set as edits of a page that has none
    #[must_use]
    pub fn new(layers: Vec<PageLayer>) -> Self {
        let fields = PageMetadataFields {
            layers: Vec::new(),
            extra: Map::new(),
        };
        let mut file = Recorded::new(fields, 0, None);
        if !layers.is_empty() {
            file.record(PageMetadataChange::Layers(layers));
        }
        Self { file }
    }

    /// the file read from `bytes`, with no edits
    ///
    /// # Errors
    /// [`ValidationError`] if `bytes` are not a page's metadata.
    pub fn parse(bytes: &[u8]) -> Result<Self, ValidationError> {
        Self::parse_as_of(bytes, 0)
    }

    /// the file read from `bytes`, made at `read_at`
    pub(crate) fn parse_as_of(bytes: &[u8], read_at: u64) -> Result<Self, ValidationError> {
        let fields = parse_file(bytes, None)?;
        Ok(Self {
            file: Recorded::new(fields, read_at, Some(FileHash::of(bytes))),
        })
    }

    /// the file of a page without one, made at `read_at`
    #[cfg(feature = "client")]
    pub(crate) fn absent(read_at: u64) -> Self {
        Self {
            file: Recorded::new(
                PageMetadataFields {
                    layers: Vec::new(),
                    extra: Map::new(),
                },
                read_at,
                None,
            ),
        }
    }

    /// the page's layers, in the order the page's strokes list them
    #[must_use]
    pub fn layers(&self) -> &[PageLayer] {
        &self.fields().layers
    }

    /// set the layer at `index`, counting from zero, where an index past the last layer
    /// adds it at the end
    pub fn set_layer(&mut self, index: usize, layer: PageLayer) -> &mut Self {
        let key = format!("layers/{index}");
        self.file
            .record(PageMetadataChange::Layer(LayerEdit { index, layer, key }));
        self
    }

    /// set every layer
    pub fn set_layers(&mut self, layers: Vec<PageLayer>) -> &mut Self {
        self.file.record(PageMetadataChange::Layers(layers));
        self
    }

    /// put this file's edits on `newer`, a later version of the same file, and hold that, as
    /// [`Metadata::merge`](super::Metadata::merge) does it, and return the fields both
    /// changed
    pub fn merge(&mut self, newer: &Self) -> Overwritten {
        self.file.merge_onto(&newer.file, |_| false)
    }

    /// the hash of the bytes the version as read was read from, or `None` if the page has
    /// none
    #[cfg(feature = "client")]
    pub(crate) const fn read_hash(&self) -> Option<FileHash> {
        self.file.read_hash()
    }

    /// take the file with its edits as written at `written_at`, as bytes with the hash
    /// `hash`, with no edits
    #[cfg(feature = "client")]
    pub(crate) fn written_as(&mut self, written_at: u64, hash: FileHash) {
        let written = self.fields().clone();
        self.file.moved_on(written, written_at, hash);
    }

    /// this file's fields as the metadata of a new page, its layers set as an edit
    #[cfg(feature = "client")]
    pub(crate) fn copied(&self) -> Self {
        let fields = PageMetadataFields {
            layers: Vec::new(),
            extra: self.fields().extra.clone(),
        };
        let mut file = Recorded::new(fields, 0, None);
        file.record(PageMetadataChange::Layers(self.layers().to_vec()));
        Self { file }
    }
}

/// a rectangle on the source page, from its top left, in device pixels of the page fitted to
/// the 1404×1872 screen: `min(1404 / width, 1872 / height)` per PDF point
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[non_exhaustive]
pub struct HighlightRect {
    /// the distance from the page's left edge
    #[serde(default = "zero", deserialize_with = "number_or_zero")]
    pub x: Number,
    /// the distance from the page's top edge
    #[serde(default = "zero", deserialize_with = "number_or_zero")]
    pub y: Number,
    /// the width
    #[serde(default = "zero", deserialize_with = "number_or_zero")]
    pub width: Number,
    /// the height
    #[serde(default = "zero", deserialize_with = "number_or_zero")]
    pub height: Number,
    /// every other key, where one a field names is not written
    #[serde(flatten, serialize_with = "highlight_rect_extra")]
    pub extra: Map<String, Value>,
}

impl HighlightRect {
    /// a rectangle at `(x, y)` from the page's top left
    #[must_use]
    pub fn new(x: f64, y: f64, width: f64, height: f64) -> Self {
        Self {
            x: x.into(),
            y: y.into(),
            width: width.into(),
            height: height.into(),
            extra: Map::new(),
        }
    }
}

/// one fragment of highlighted text on a pdf or epub page
///
/// A key left out or written as null reads as empty text, yellow, zero or no rectangles, and
/// is written back with that value.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[non_exhaustive]
pub struct HighlightFragment {
    /// the highlighted text
    #[serde(default, deserialize_with = "or_default")]
    pub text: String,
    /// the color, by the codes a page's strokes use
    #[serde(default = "yellow", deserialize_with = "color_or_yellow")]
    pub color: Color,
    /// the character offset of the fragment within the page's text
    #[serde(default, deserialize_with = "whole_or_zero")]
    pub start: u32,
    /// the number of characters highlighted
    #[serde(default, deserialize_with = "whole_or_zero")]
    pub length: u32,
    /// the rectangles the fragment covers, one per line
    #[serde(default, deserialize_with = "or_default")]
    pub rects: Vec<HighlightRect>,
    /// every other key, where one a field names is not written
    #[serde(flatten, serialize_with = "highlight_fragment_extra")]
    pub extra: Map<String, Value>,
}

impl HighlightFragment {
    /// a fragment of `length` characters from character `start` of the page's text
    pub fn new(
        text: impl Into<String>,
        color: Color,
        start: u32,
        length: u32,
        rects: Vec<HighlightRect>,
    ) -> Self {
        Self {
            text: text.into(),
            color,
            start,
            length,
            rects,
            extra: Map::new(),
        }
    }
}

/// the fields of a page's highlights, which keeps a key it does not name in `extra`
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, Default)]
pub(crate) struct PageHighlightsFields {
    /// the passages highlighted on the page, each as one fragment per line
    #[serde(default, deserialize_with = "or_default")]
    highlights: Vec<Vec<HighlightFragment>>,
    /// every other key, where one a field names is not written
    #[serde(flatten, serialize_with = "page_highlights_extra")]
    pub(crate) extra: Map<String, Value>,
}

changes! {
    /// one edit of a page's highlights
    pub(crate) enum HighlightsChange of PageHighlightsFields {
        Highlights(highlights: Vec<Vec<HighlightFragment>>) = "highlights",
    }
    custom {
        Add(Vec<HighlightFragment>) {
            apply(highlight, file) => {
                if !file.highlights.contains(highlight) {
                    file.highlights.push(highlight.clone());
                }
            },
            same_field(first, second) => first == second,
            same_in(highlight, one, other) => {
                one.highlights.contains(highlight) == other.highlights.contains(highlight)
            },
            key(_highlight) => "highlights",
        }
        Remove(Vec<HighlightFragment>) {
            apply(highlight, file) => file.highlights.retain(|kept| kept != highlight),
            same_field(first, second) => first == second,
            same_in(highlight, one, other) => {
                one.highlights.contains(highlight) == other.highlights.contains(highlight)
            },
            key(_highlight) => "highlights",
        }
    }
}

impl HighlightsChange {
    /// whether the edit adds or removes one highlight, which a merge always keeps
    const fn is_one(&self) -> bool {
        matches!(self, Self::Add(_) | Self::Remove(_))
    }
}

/// a page's `<id>.highlights/<page>.json`, as read, with the edits made to it since
///
/// Each setter records an edit, timed by [`now_millis`](crate::now_millis), and [`merge`](Self::merge)
/// puts the edits on a newer version as [`Metadata::merge`](super::Metadata::merge) does.
/// A highlight added or removed is its own edit, which a merge always keeps, so highlights
/// made on two devices both stay. A key it does not name is kept in [`extra`](Self::extra).
#[derive(Clone, PartialEq, Serialize, Deserialize)]
#[serde(transparent)]
pub struct PageHighlights {
    file: Recorded<PageHighlightsFields, HighlightsChange>,
}

recorded_file!(PageHighlights, PageHighlightsFields, HighlightsChange);

impl Default for PageHighlights {
    fn default() -> Self {
        Self {
            file: Recorded::new(PageHighlightsFields::default(), 0, None),
        }
    }
}

impl PageHighlights {
    /// the file read from `bytes`, with no edits
    ///
    /// # Errors
    /// [`ValidationError`] if `bytes` are not a page's highlights.
    pub fn parse(bytes: &[u8]) -> Result<Self, ValidationError> {
        Self::parse_as_of(bytes, 0)
    }

    /// the file read from `bytes`, made at `read_at`
    pub(crate) fn parse_as_of(bytes: &[u8], read_at: u64) -> Result<Self, ValidationError> {
        let fields = parse_file(bytes, None)?;
        Ok(Self {
            file: Recorded::new(fields, read_at, Some(FileHash::of(bytes))),
        })
    }

    /// the file of a page without one, made at `read_at`
    #[cfg(feature = "client")]
    pub(crate) fn absent(read_at: u64) -> Self {
        Self {
            file: Recorded::new(PageHighlightsFields::default(), read_at, None),
        }
    }

    /// the passages highlighted on the page, each as one fragment per line
    #[must_use]
    pub fn highlights(&self) -> &[Vec<HighlightFragment>] {
        &self.fields().highlights
    }

    /// add a passage, as one fragment per line, unless the page has it
    pub fn add_highlight(&mut self, highlight: Vec<HighlightFragment>) -> &mut Self {
        self.file.record(HighlightsChange::Add(highlight));
        self
    }

    /// remove a passage, if the page has it
    pub fn remove_highlight(&mut self, highlight: &[HighlightFragment]) -> &mut Self {
        self.file
            .record(HighlightsChange::Remove(highlight.to_vec()));
        self
    }

    /// set every passage
    pub fn set_highlights(&mut self, highlights: Vec<Vec<HighlightFragment>>) -> &mut Self {
        self.file.record(HighlightsChange::Highlights(highlights));
        self
    }

    /// put this file's edits on `newer`, a later version of the same file, and hold that, as
    /// [`Metadata::merge`](super::Metadata::merge) does it, keeping every highlight added or
    /// removed, and return the fields both changed
    pub fn merge(&mut self, newer: &Self) -> Overwritten {
        self.file.merge_onto(&newer.file, HighlightsChange::is_one)
    }

    /// the hash of the bytes the version as read was read from, or `None` if the page has
    /// none
    #[cfg(feature = "client")]
    pub(crate) const fn read_hash(&self) -> Option<FileHash> {
        self.file.read_hash()
    }

    /// take the file with its edits as written at `written_at`, as bytes with the hash
    /// `hash`, with no edits
    #[cfg(feature = "client")]
    pub(crate) fn written_as(&mut self, written_at: u64, hash: FileHash) {
        let written = self.fields().clone();
        self.file.moved_on(written, written_at, hash);
    }
}

/// a template name holds a newline, which `.pagedata` reads as the end of a page's name
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct NewlineInName;

impl std::fmt::Display for NewlineInName {
    fn fmt(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        formatter.write_str("a template name holds a newline")
    }
}

impl std::error::Error for NewlineInName {}

/// why [`PageData::set_template`] refused a template
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum SetTemplateError {
    /// the name holds a newline
    NewlineInName(NewlineInName),
    /// the index is more than one past the last page
    PastEnd {
        /// the index given
        index: usize,
        /// the number of pages the file names
        pages: usize,
    },
}

impl From<NewlineInName> for SetTemplateError {
    fn from(error: NewlineInName) -> Self {
        Self::NewlineInName(error)
    }
}

impl std::fmt::Display for SetTemplateError {
    fn fmt(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::NewlineInName(error) => std::fmt::Display::fmt(error, formatter),
            Self::PastEnd { index, pages } => write!(
                formatter,
                "page {index} is more than one past the last of {pages} pages"
            ),
        }
    }
}

impl std::error::Error for SetTemplateError {}

/// the template name of each page of a document, in page order
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, Default)]
#[serde(transparent)]
pub(crate) struct PageDataFields(Vec<String>);

/// one edit of a `.pagedata`
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub(crate) enum PageDataChange {
    /// one page's template set, the page counted from zero
    Template {
        /// the page's place
        index: usize,
        /// the template's name
        name: String,
    },
    /// every page's template set
    Templates(Vec<String>),
}

impl Change<PageDataFields> for PageDataChange {
    fn apply(&self, file: &mut PageDataFields) {
        match self {
            Self::Template { index, name } => {
                if let Some(template) = file.0.get_mut(*index) {
                    template.clone_from(name);
                } else if *index == file.0.len() {
                    file.0.push(name.clone());
                }
            }
            Self::Templates(names) => file.0.clone_from(names),
        }
    }

    fn same_field(&self, other: &Self) -> bool {
        match (self, other) {
            (Self::Template { index, .. }, Self::Template { index: other, .. }) => index == other,
            (Self::Templates(_), Self::Templates(_)) => true,
            _ => false,
        }
    }

    fn same_in(&self, one: &PageDataFields, other: &PageDataFields) -> bool {
        match self {
            Self::Template { index, .. } => one.0.get(*index) == other.0.get(*index),
            Self::Templates(_) => one == other,
        }
    }

    fn key(&self) -> Cow<'_, str> {
        match self {
            Self::Template { index, .. } => Cow::Owned(index.to_string()),
            Self::Templates(_) => Cow::Borrowed(""),
        }
    }

    fn overlaps(&self, other: &Self) -> bool {
        match (self, other) {
            (Self::Template { index, .. }, Self::Template { index: other, .. }) => index == other,
            (Self::Templates(_), _) | (_, Self::Templates(_)) => true,
        }
    }

    fn text_in(&self, file: &PageDataFields) -> String {
        let text = match self {
            Self::Template { index, .. } => file.0.get(*index).map(serde_json::to_string),
            Self::Templates(_) => Some(serde_json::to_string(&file.0)),
        };
        text.and_then(Result::ok).unwrap_or_default()
    }
}

/// a document's `.pagedata`, which names the template of each page, as read, with the edits
/// made to it since
///
/// Each setter records an edit, timed by [`now_millis`](crate::now_millis), and [`merge`](Self::merge)
/// puts the edits on a newer version as [`Metadata::merge`](super::Metadata::merge) does,
/// one page at a time.
#[derive(Clone, PartialEq, Serialize, Deserialize)]
#[serde(transparent)]
pub struct PageData {
    file: Recorded<PageDataFields, PageDataChange>,
}

/// `names` as a `.pagedata`'s names, refused if one holds a newline
fn names(names: impl IntoIterator<Item = impl Into<String>>) -> Result<Vec<String>, NewlineInName> {
    names
        .into_iter()
        .map(|name| {
            let name = name.into();
            if name.contains('\n') {
                Err(NewlineInName)
            } else {
                Ok(name)
            }
        })
        .collect()
}

impl PageData {
    /// the file that names the template of each page, in page order, set as edits of a
    /// document that has none
    ///
    /// # Errors
    /// [`NewlineInName`] if a name holds a newline, which would split it into two pages.
    pub fn new(
        templates: impl IntoIterator<Item = impl Into<String>>,
    ) -> Result<Self, NewlineInName> {
        let templates = names(templates)?;
        let mut file = Recorded::new(PageDataFields::default(), 0, None);
        if !templates.is_empty() {
            file.record(PageDataChange::Templates(templates));
        }
        Ok(Self { file })
    }

    /// the file whose bytes are `bytes`, such as a library item's `.pagedata` read from its
    /// files
    ///
    /// # Errors
    /// [`Utf8Error`](std::str::Utf8Error) if the bytes are not text.
    pub fn read(bytes: &[u8]) -> Result<Self, std::str::Utf8Error> {
        Self::read_as_of(bytes, 0)
    }

    /// the file whose bytes are `bytes`, made at `read_at`
    pub(crate) fn read_as_of(bytes: &[u8], read_at: u64) -> Result<Self, std::str::Utf8Error> {
        Ok(Self::read_text(std::str::from_utf8(bytes)?, read_at))
    }

    /// the file whose text is `text`, made at `read_at`
    pub(crate) fn read_text(text: &str, read_at: u64) -> Self {
        // only the last newline's empty line goes, since a real last page may have no template
        let fields = PageDataFields(text.split_terminator('\n').map(str::to_owned).collect());
        Self {
            file: Recorded::new(fields, read_at, Some(FileHash::of(text.as_bytes()))),
        }
    }

    /// the file of a document without one, made at `read_at`
    #[cfg(feature = "client")]
    pub(crate) const fn absent(read_at: u64) -> Self {
        Self {
            file: Recorded::new(PageDataFields(Vec::new()), read_at, None),
        }
    }

    /// the template name of each page, in page order
    pub fn templates(&self) -> impl ExactSizeIterator<Item = &str> {
        self.file.current().0.iter().map(String::as_str)
    }

    /// set the template of the page at `index`, counting from zero, where the index one past
    /// the last page adds a page
    ///
    /// # Errors
    /// [`SetTemplateError::NewlineInName`] if `name` holds a newline, and
    /// [`SetTemplateError::PastEnd`] if `index` is more than one past the last page; the file
    /// is left as it was.
    pub fn set_template(
        &mut self,
        index: usize,
        name: impl Into<String>,
    ) -> Result<&mut Self, SetTemplateError> {
        let pages = self.file.current().0.len();
        if index > pages {
            Err(SetTemplateError::PastEnd { index, pages })
        } else {
            let name = names([name])?.pop().unwrap_or_default();
            self.file.record(PageDataChange::Template { index, name });
            Ok(self)
        }
    }

    /// set the template of every page, in page order
    ///
    /// # Errors
    /// [`NewlineInName`] if a name holds a newline; the file is left as it was.
    pub fn set_templates(
        &mut self,
        templates: impl IntoIterator<Item = impl Into<String>>,
    ) -> Result<&mut Self, NewlineInName> {
        let names = names(templates)?;
        self.file.record(PageDataChange::Templates(names));
        Ok(self)
    }

    /// whether an edit changes the file from the version as read
    #[must_use]
    pub fn has_edits(&self) -> bool {
        self.file.changes_anything()
    }

    /// the file with its edits made, as the account holds it: each name on a line of its own
    #[must_use]
    pub fn to_bytes(&self) -> Vec<u8> {
        text_of(self.file.current())
    }

    /// put this file's edits on `newer`, a later version of the same file, and hold that, as
    /// [`Metadata::merge`](super::Metadata::merge) does it, and return the pages both
    /// changed, each by its place
    ///
    /// A page's template set more than one past the last page of `newer`, as after a page was
    /// deleted elsewhere, is dropped and returned with them.
    pub fn merge(&mut self, newer: &Self) -> Overwritten {
        self.file.merge_onto_fitting(
            &newer.file,
            |_| false,
            |change, file| match change {
                PageDataChange::Template { index, .. } => *index <= file.0.len(),
                PageDataChange::Templates(_) => true,
            },
        )
    }

    /// the hash of the bytes the version as read was read from, or `None` if the document
    /// has none
    #[cfg(feature = "client")]
    pub(crate) const fn read_hash(&self) -> Option<FileHash> {
        self.file.read_hash()
    }

    /// take the file with its edits as written at `written_at`, as bytes with the hash
    /// `hash`, with no edits
    #[cfg(feature = "client")]
    pub(crate) fn written_as(&mut self, written_at: u64, hash: FileHash) {
        let written = self.file.current().clone();
        self.file.moved_on(written, written_at, hash);
    }
}

/// the bytes of `fields`, each name on a line of its own
fn text_of(fields: &PageDataFields) -> Vec<u8> {
    let mut text = String::new();
    for name in &fields.0 {
        text.push_str(name);
        text.push('\n');
    }
    text.into_bytes()
}

impl std::fmt::Debug for PageData {
    fn fmt(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        formatter
            .debug_struct("PageData")
            .field("templates", self.file.current())
            .field("edits", &self.file.edits())
            .finish_non_exhaustive()
    }
}

#[cfg(test)]
mod tests {
    use super::{
        HighlightFragment, HighlightRect, PageData, PageHighlights, PageHighlightsFields,
        PageLayer, PageMetadata, PageMetadataFields,
    };
    use crate::link::test_platform;
    use serde_json::json;

    /// `value`'s json as bytes
    fn bytes(value: &serde_json::Value) -> Vec<u8> {
        serde_json::to_vec(value).unwrap()
    }

    /// `file`'s bytes as json
    fn json_of(file: &[u8]) -> serde_json::Value {
        serde_json::from_slice(file).unwrap()
    }

    #[test]
    fn highlights_round_trip_with_keys_this_crate_does_not_model() {
        let raw = json!({
            "highlights": [[{
                "text": "a passage",
                "color": 3,
                "start": 120,
                "length": 9,
                "rects": [{"x": 1.5, "y": 2.0, "width": 30.0, "height": 12.0, "page": 0}],
                "cfi": "/6/2"
            }]],
            "version": 2
        });
        let file = PageHighlights::parse(&bytes(&raw)).unwrap();
        let fragment = &file.highlights()[0][0];
        assert_eq!((fragment.start, fragment.length), (120, 9));
        assert_eq!(fragment.color, crate::files::Color::Yellow);
        assert_eq!(fragment.extra["cfi"], "/6/2");
        assert_eq!(fragment.rects[0].extra["page"], 0);
        assert_eq!(file.extra()["version"], 2);
        assert_eq!(json_of(&file.to_bytes()), raw);
    }

    #[test]
    fn highlights_read_a_key_left_out_or_null_as_its_default() {
        let raw = json!({
            "highlights": [[
                {"text": "no length", "color": 6, "start": 4.0, "rects": null},
                {"start": null, "length": 2, "rects": [{"x": 1, "y": null}]}
            ]]
        });
        let file = PageHighlights::parse(&bytes(&raw)).unwrap();
        let [first, second] = &file.highlights()[0][..] else {
            panic!("two fragments");
        };
        assert_eq!(
            (first.text.as_str(), first.color, first.start, first.length),
            ("no length", crate::files::Color::Blue, 4, 0)
        );
        assert_eq!(first.rects, []);
        assert_eq!(
            (
                second.text.as_str(),
                second.color,
                second.start,
                second.length
            ),
            ("", crate::files::Color::Yellow, 0, 2)
        );
        let rect = &second.rects[0];
        assert_eq!(
            [rect.x, rect.y, rect.width, rect.height].map(crate::files::Number::as_f64),
            [1.0, 0.0, 0.0, 0.0]
        );
        assert_eq!(PageHighlights::parse(b"{}").unwrap().highlights().len(), 0);
        let negative = json!({"highlights": [[{"length": -1}]]});
        assert!(PageHighlights::parse(&bytes(&negative)).is_err());
    }

    #[test]
    fn highlights_and_page_metadata_are_written_back_with_each_number_in_the_form_it_had() {
        let highlights = concat!(
            r#"{"highlights":[[{"text":"a passage","color":3,"start":120,"length":9,"#,
            r#""rects":[{"x":1,"y":2.0,"width":30,"height":12.5,"page":0}],"cfi":1.0}]],"#,
            r#""version":2}"#,
        );
        let file = PageHighlights::parse(highlights.as_bytes()).unwrap();
        assert!((file.highlights()[0][0].rects[0].width.as_f64() - 30.0).abs() < f64::EPSILON);
        assert_eq!(file.to_bytes(), highlights.as_bytes());

        let metadata = r#"{"layers":[{"name":"Layer 1","opacity":1,"shade":0.0}],"zoom":1}"#;
        let file = PageMetadata::parse(metadata.as_bytes()).unwrap();
        assert_eq!(file.to_bytes(), metadata.as_bytes());
    }

    #[test]
    fn a_named_key_in_extra_is_not_written_twice() {
        let raw = json!({
            "highlights": [[{
                "text": "a passage",
                "color": 3,
                "start": 120,
                "length": 9,
                "rects": [{"x": 1.5, "y": 2.0, "width": 30.0, "height": 12.0}]
            }]]
        });
        let mut file: PageHighlightsFields = serde_json::from_value(raw.clone()).unwrap();
        file.extra.insert("highlights".to_owned(), json!(7));
        let fragment = &mut file.highlights[0][0];
        for key in super::HIGHLIGHT_FRAGMENT_KEYS {
            fragment.extra.insert((*key).to_owned(), json!(7));
        }
        for key in super::HIGHLIGHT_RECT_KEYS {
            fragment.rects[0].extra.insert((*key).to_owned(), json!(7));
        }
        let written = serde_json::to_string(&file).unwrap();
        let back: PageHighlightsFields = serde_json::from_str(&written).unwrap();
        assert_eq!(serde_json::to_value(&back).unwrap(), raw, "{written}");

        let raw = json!({"layers": [{"name": "Layer 1"}]});
        let mut file: PageMetadataFields = serde_json::from_value(raw.clone()).unwrap();
        file.extra.insert("layers".to_owned(), json!(7));
        file.layers[0].extra.insert("name".to_owned(), json!(7));
        let written = serde_json::to_string(&file).unwrap();
        assert_eq!(
            serde_json::from_str::<serde_json::Value>(&written).unwrap(),
            raw
        );
    }

    #[test]
    fn page_data_reads_from_its_bytes() {
        let data = PageData::read(b"P Lines small\n\n").unwrap();
        assert_eq!(data.templates().collect::<Vec<_>>(), ["P Lines small", ""]);
        assert!(PageData::read(&[0xff]).is_err());
    }

    #[test]
    fn page_metadata_round_trips_with_keys_this_crate_does_not_model() {
        let raw = json!({"layers": [{"name": "Layer 1", "visible": false}], "zoom": 1});
        let file = PageMetadata::parse(&bytes(&raw)).unwrap();
        assert_eq!(file.layers()[0].name, "Layer 1");
        assert_eq!(json_of(&file.to_bytes()), raw);
    }

    #[test]
    fn a_page_data_merge_keeps_a_page_set_here_beside_one_set_on_the_newer_copy() {
        let read = PageData::read_as_of(b"a\nb\n", 100).unwrap();
        let mut ours = read.clone();
        test_platform::set_now(200);
        ours.set_template(0, "ours").unwrap();
        let mut newer = read;
        test_platform::set_now(300);
        newer.set_template(1, "theirs").unwrap();
        let overwritten = ours.merge(&newer);
        assert!(overwritten.is_empty());
        assert_eq!(ours.templates().collect::<Vec<_>>(), ["ours", "theirs"]);
        assert_eq!(ours.to_bytes(), b"ours\ntheirs\n");

        let mut earlier = PageData::read_as_of(b"a\n", 100).unwrap();
        earlier.set_template(0, "earlier").unwrap();
        test_platform::set_now(400);
        let mut later = PageData::read_as_of(b"a\n", 100).unwrap();
        later.set_template(0, "later").unwrap();
        let mut merged = earlier.clone();
        assert_eq!(merged.merge(&later).iter().collect::<Vec<_>>(), ["0"]);
        assert_eq!(merged.templates().collect::<Vec<_>>(), ["later"]);
        assert_eq!(
            PageData::new(["two\nlines"]).unwrap_err(),
            super::NewlineInName
        );
    }

    #[test]
    fn a_page_added_past_the_end_of_a_shorter_newer_copy_is_dropped_and_reported() {
        let read = PageData::read_as_of(b"a\nb\n", 100).unwrap();
        let mut ours = read;
        test_platform::set_now(200);
        ours.set_template(0, "first")
            .unwrap()
            .set_template(2, "added")
            .unwrap();
        let newer = PageData::read_as_of(b"a\n", 150).unwrap();
        let overwritten = ours.merge(&newer);
        assert_eq!(overwritten.iter().collect::<Vec<_>>(), ["2"]);
        assert_eq!(ours.templates().collect::<Vec<_>>(), ["first"]);
        assert_eq!(ours.to_bytes(), b"first\n");
    }

    #[test]
    fn a_template_is_set_on_a_page_or_the_one_after_the_last_and_no_further() {
        let mut data = PageData::read(b"a\n").unwrap();
        data.set_template(0, "first")
            .unwrap()
            .set_template(1, "added")
            .unwrap();
        assert_eq!(data.templates().collect::<Vec<_>>(), ["first", "added"]);
        let before = data.clone();
        assert_eq!(
            data.set_template(3, "far").unwrap_err(),
            super::SetTemplateError::PastEnd { index: 3, pages: 2 }
        );
        assert_eq!(
            data.set_template(usize::MAX, "far").unwrap_err(),
            super::SetTemplateError::PastEnd {
                index: usize::MAX,
                pages: 2
            }
        );
        assert_eq!(
            data.set_template(0, "two\nlines").unwrap_err(),
            super::SetTemplateError::NewlineInName(super::NewlineInName)
        );
        assert!(data == before, "a refused edit leaves the file as it was");
    }

    #[test]
    fn a_page_metadata_merge_keeps_a_layer_named_here_beside_one_named_on_the_newer_copy() {
        let raw = json!({"layers": [{"name": "one"}, {"name": "two"}]});
        let read = PageMetadata::parse_as_of(&bytes(&raw), 100).unwrap();
        let mut ours = read.clone();
        test_platform::set_now(200);
        ours.set_layer(0, PageLayer::new("first"));
        let mut newer = read;
        test_platform::set_now(300);
        newer.set_layer(1, PageLayer::new("second"));
        assert!(ours.merge(&newer).is_empty());
        let names: Vec<&str> = ours
            .layers()
            .iter()
            .map(|layer| layer.name.as_str())
            .collect();
        assert_eq!(names, ["first", "second"]);
    }

    #[test]
    fn a_highlights_merge_keeps_the_highlights_added_on_both_copies() {
        let passage = |text: &str| {
            vec![HighlightFragment::new(
                text,
                crate::files::Color::Yellow,
                0,
                1,
                vec![HighlightRect::new(0.0, 0.0, 1.0, 1.0)],
            )]
        };
        let read = PageHighlights::parse_as_of(&bytes(&json!({"highlights": [[]]})), 100).unwrap();
        let mut ours = read.clone();
        test_platform::set_now(200);
        ours.add_highlight(passage("ours")).remove_highlight(&[]);
        let mut newer = read;
        test_platform::set_now(300);
        newer.add_highlight(passage("theirs"));
        ours.merge(&newer);
        assert_eq!(ours.highlights(), [passage("theirs"), passage("ours")]);
        assert!(ours.has_edits());
    }
}
