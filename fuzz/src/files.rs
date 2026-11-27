//! what the file targets share: the account's files read and written back, and timed edits
//! made on two copies of one

use arbitrary::Arbitrary;
use rmapi::ItemKind;
use rmapi::files::{
    Content, DocumentContent, FolderContent, Metadata, PageData, PageHighlights, PageLayer,
    PageMetadata, PagePosition, TemplateContent,
};
use serde_json::Value;

/// every kind of `.content`
pub const KINDS: [ItemKind; 3] = [ItemKind::Document, ItemKind::Folder, ItemKind::Template];

/// keys the files name, which a raw write sets as their setters do
const NAMED_KEYS: &[&str] = &[
    "visibleName",
    "parent",
    "pinned",
    "lastModified",
    "lastOpened",
    "pageCount",
    "pages",
    "cPages",
    "redirectionPageMap",
    "originalPageCount",
    "sizeInBytes",
    "dummyDocument",
    "formatVersion",
    "tags",
    "fileType",
    "layers",
    "highlights",
];

/// a key a raw write sets
#[derive(Debug, Arbitrary)]
pub enum Key {
    /// one of [`NAMED_KEYS`]
    Named(u8),
    /// a key holding a `/`, which is one key, not a path
    Slashed,
    /// any key
    Other(String),
}

impl Key {
    /// the key as text
    #[must_use]
    pub fn text(&self) -> String {
        match self {
            Self::Named(index) => NAMED_KEYS[usize::from(*index) % NAMED_KEYS.len()].to_owned(),
            Self::Slashed => "a/b".to_owned(),
            Self::Other(key) => key.clone(),
        }
    }
}

/// a json value a raw write sets
#[derive(Debug, Arbitrary)]
pub enum Json {
    Null,
    Bool(bool),
    Number(i64),
    Text(String),
}

impl Json {
    /// the value as json
    #[must_use]
    pub fn value(&self) -> Value {
        match self {
            Self::Null => Value::Null,
            Self::Bool(flag) => Value::Bool(*flag),
            Self::Number(number) => Value::from(*number),
            Self::Text(text) => Value::from(text.as_str()),
        }
    }
}

/// one edit made on one copy, ours or the newer one
#[derive(Debug, Arbitrary)]
pub enum Edit {
    /// the clock moves on by this many milliseconds
    Wait(u8),
    /// a key set raw, or removed
    Key(Key, Option<Json>),
    /// a field set by its own setter, the field picked by the number
    Setter(u8, Json),
    /// a page added at the start, or else the end
    AddPage(bool),
    /// the page at this place deleted
    DeletePage(u8),
    /// the page at this place moved to the start, or else the end
    MovePage(u8, bool),
    /// a tag added, or else removed
    Tag(bool, String),
    /// an entry of a sidecar's list set at this place, from the other copy's at that place
    Entry(u8, u8),
}

/// an edit and the copy it is made on: ours when true, else the newer one
pub type SidedEdit = (bool, Edit);

/// the edits a part of the input gives, or none
#[must_use]
pub fn edits(part: &[u8]) -> Vec<SidedEdit> {
    arbitrary::Unstructured::new(part)
        .arbitrary()
        .unwrap_or_default()
}

/// make the timed `edits` on `ours` and `newer`, with `edit` making one on a copy, given the
/// other copy as it was before the edits
pub fn make_edits<F: Clone>(
    (ours, newer): (&mut F, &mut F),
    edits: &[SidedEdit],
    edit: impl Fn(&mut F, &F, &Edit),
) {
    let (ours_before, newer_before) = (ours.clone(), newer.clone());
    let mut now = crate::NOW_MILLIS;
    crate::set_now(now);
    for (on_ours, change) in edits {
        if let Edit::Wait(millis) = change {
            now = now.saturating_add(u64::from(*millis));
            crate::set_now(now);
        } else if *on_ours {
            edit(ours, &newer_before, change);
        } else {
            edit(newer, &ours_before, change);
        }
    }
}

/// `content` written and read back as `kind`, which must write the same bytes
///
/// # Panics
/// If the bytes written do not read back to themselves.
pub fn content_round_trip(content: &Content, kind: ItemKind) {
    let written = content.to_bytes();
    let again = Content::parse(&written, kind, 0, rmapi::files::PageIdSeed::random())
        .expect("a written .content reads");
    assert_eq!(again.to_bytes(), written, "a .content changed writing back");
}

/// make `edit` on a `.metadata`
pub fn edit_metadata(metadata: &mut Metadata, _other: &Metadata, edit: &Edit) {
    match edit {
        Edit::Key(key, value) => {
            let _ = match value {
                Some(value) => metadata.set_extra(key.text(), value.value()),
                None => metadata.remove_extra(&key.text()),
            };
        }
        Edit::Setter(field, value) => match (field % 3, value) {
            (0, Json::Text(name)) => {
                metadata.set_name(name.as_str());
            }
            (1, Json::Bool(starred)) => {
                metadata.set_starred(*starred);
            }
            (_, Json::Number(millis)) => {
                metadata.set_last_opened(u64::try_from(*millis).ok());
            }
            _ => {}
        },
        _ => {}
    }
}

/// make `edit` on a `.content` of any kind
pub fn edit_content(content: &mut Content, _other: &Content, edit: &Edit) {
    match content {
        Content::Document(document) => edit_document(document, edit),
        Content::Folder(folder) => edit_folder(folder, edit),
        Content::Template(template) => edit_template(template, edit),
        _ => {}
    }
}

/// make `edit` on a document's `.content`
fn edit_document(document: &mut DocumentContent, edit: &Edit) {
    let page_at = |document: &DocumentContent, place: u8| {
        let pages: Vec<_> = document.page_order().collect();
        (!pages.is_empty()).then(|| pages[usize::from(place) % pages.len()])
    };
    let position = |start: bool| {
        if start {
            PagePosition::Start
        } else {
            PagePosition::End
        }
    };
    match edit {
        Edit::Key(key, value) => {
            let _ = match value {
                Some(value) => document.set_extra(key.text(), value.value()),
                None => document.remove_extra(&key.text()),
            };
        }
        Edit::Setter(field, value) => match (field % 3, value) {
            (0, Json::Text(size)) => {
                document.set_size_in_bytes(Some(size.as_str()));
            }
            (1, Json::Bool(dummy)) => {
                document.set_dummy_document(Some(*dummy));
            }
            (_, Json::Number(count)) => {
                document.set_raw_page_count(*count);
            }
            _ => {}
        },
        Edit::AddPage(start) => {
            let _ = document.add_page(position(*start));
        }
        Edit::DeletePage(place) => {
            if let Some(page) = page_at(document, *place) {
                let _ = document.delete_page(page);
            }
        }
        Edit::MovePage(place, start) => {
            if let Some(page) = page_at(document, *place) {
                let _ = document.move_page(page, position(*start));
            }
        }
        Edit::Tag(add, name) => {
            if *add {
                document.add_tag(name);
            } else {
                document.remove_tag(name);
            }
        }
        Edit::Wait(_) | Edit::Entry(..) => {}
    }
}

/// make `edit` on a folder's `.content`
fn edit_folder(folder: &mut FolderContent, edit: &Edit) {
    match edit {
        Edit::Key(key, value) => {
            let _ = match value {
                Some(value) => folder.set_extra(key.text(), value.value()),
                None => folder.remove_extra(&key.text()),
            };
        }
        Edit::Tag(true, name) => {
            folder.add_tag(name);
        }
        Edit::Tag(false, name) => {
            folder.remove_tag(name);
        }
        _ => {}
    }
}

/// make `edit` on a template's `.content`
fn edit_template(template: &mut TemplateContent, edit: &Edit) {
    if let Edit::Key(key, value) = edit {
        let _ = match value {
            Some(value) => template.set_extra(key.text(), value.value()),
            None => template.remove_extra(&key.text()),
        };
    }
}

/// make `edit` on a page's metadata
pub fn edit_page_metadata(metadata: &mut PageMetadata, other: &PageMetadata, edit: &Edit) {
    match edit {
        Edit::Key(key, value) => {
            let _ = match value {
                Some(value) => metadata.set_extra(key.text(), value.value()),
                None => metadata.remove_extra(&key.text()),
            };
        }
        Edit::Entry(place, from) => {
            let layer = other
                .layers()
                .get(usize::from(*from))
                .cloned()
                .unwrap_or_else(|| PageLayer::new(format!("Layer {from}")));
            metadata.set_layer(usize::from(*place), layer);
        }
        Edit::Setter(..) => {
            metadata.set_layers(other.layers().to_vec());
        }
        _ => {}
    }
}

/// make `edit` on a page's highlights
pub fn edit_highlights(highlights: &mut PageHighlights, other: &PageHighlights, edit: &Edit) {
    match edit {
        Edit::Key(key, value) => {
            let _ = match value {
                Some(value) => highlights.set_extra(key.text(), value.value()),
                None => highlights.remove_extra(&key.text()),
            };
        }
        Edit::Entry(place, from) => {
            if let Some(highlight) = other.highlights().get(usize::from(*from)) {
                highlights.add_highlight(highlight.clone());
            }
            if let Some(highlight) = highlights.highlights().get(usize::from(*place)).cloned() {
                highlights.remove_highlight(&highlight);
            }
        }
        Edit::Setter(..) => {
            highlights.set_highlights(other.highlights().to_vec());
        }
        _ => {}
    }
}

/// make `edit` on a `.pagedata`
pub fn edit_page_data(page_data: &mut PageData, other: &PageData, edit: &Edit) {
    match edit {
        Edit::Entry(place, from) => {
            let name = other
                .templates()
                .nth(usize::from(*from))
                .unwrap_or("Blank")
                .to_owned();
            let _ = page_data.set_template(usize::from(*place), name);
        }
        Edit::Setter(_, Json::Text(name)) => {
            let _ = page_data.set_template(0, name.as_str());
        }
        Edit::Setter(..) => {
            let _ = page_data.set_templates(other.templates());
        }
        _ => {}
    }
}
