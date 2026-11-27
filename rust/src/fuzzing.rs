//! parsers for the fuzz targets in `fuzz/`, built only under `cfg(fuzzing)`

use crate::raw::SchemaVersion;

use crate::raw::index::{ItemIndex, RootIndex, parse_index, serialize_index};

/// parse an index, and check that it survives being written and read again
#[expect(clippy::expect_used, reason = "a fuzz target reports by panicking")]
pub fn index(text: &str) {
    let Ok(index) = parse_index(text) else {
        return;
    };
    let schema = if index.id.is_some() {
        SchemaVersion::V4
    } else {
        SchemaVersion::V3
    };
    let name = index.id.clone().unwrap_or_else(|| "item".to_owned());
    let (_, bytes) = serialize_index(&name, &index.entries, schema);
    let text = String::from_utf8(bytes).expect("an index is written as text");
    let again = parse_index(&text).expect("a written index reads");
    let mut sorted = index.entries.clone();
    sorted.sort_by(|left, right| left.name.cmp(&right.name));
    if schema == SchemaVersion::V4 {
        for entry in &mut sorted {
            entry.kind = crate::raw::IndexEntryKind::File;
        }
    }
    assert_eq!(again.entries, sorted);

    // the typed forms write what the lines write
    let root = RootIndex::parse(text.as_bytes()).expect("a written index reads as a root index");
    let (_, lines) = serialize_index(&name, &sorted, SchemaVersion::V4);
    let (_, typed) = root.write();
    assert_eq!(names_of(&typed), names_of(&lines));
    let item = crate::ItemId::parse("3f2504e0-4f89-41d3-9a0c-0305e82c3301").expect("a uuid");
    let files =
        ItemIndex::parse(item, text.as_bytes()).expect("a written index reads as an item index");
    let (_, typed) = files.write(item, SchemaVersion::V4);
    // a schema 3 index renames the files of another item to this one's
    if schema == SchemaVersion::V4 {
        assert_eq!(names_of(&typed), names_of(&lines));
    }
}

/// the entry lines of an index, without the line that names it
fn names_of(index: &[u8]) -> Vec<&[u8]> {
    index.split(|byte| *byte == b'\n').skip(2).collect()
}

/// parse a notification frame
#[cfg(feature = "client")]
pub fn sync_event(text: &str) {
    let _ = crate::notifications::parse_sync_event(text);
}

/// merge `ours`, changed at `ours_at`, with `theirs`, changed at `theirs_at`, over `base`,
/// before either side's page list yields its authors to the other's
///
/// # Errors
/// If the sides are different kinds, or their author tables cannot be combined.
pub fn merge_content(
    base: Option<&crate::files::Content>,
    (ours, ours_at): (&crate::files::Content, u64),
    (theirs, theirs_at): (&crate::files::Content, u64),
) -> Result<(crate::files::Content, crate::files::Overwritten), crate::files::AnyContentMergeError>
{
    use crate::files::merge::Edited;
    crate::files::merge::merge_content(
        base,
        Edited::new(ours, ours_at),
        Edited::new(theirs, theirs_at),
    )
    .map(|merged| {
        (
            merged.content,
            crate::files::Overwritten::new(merged.overwritten),
        )
    })
}

/// merge two page lists, before either side yields its authors to the other's
///
/// # Errors
/// If their author tables cannot be combined.
pub fn merge_page_lists(
    ours: &crate::files::PageList,
    theirs: &crate::files::PageList,
) -> Result<(crate::files::PageList, crate::files::Overwritten), crate::files::ContentMergeError> {
    crate::files::merge::merge_page_lists(ours, theirs).map(|merged| {
        (
            merged.content,
            crate::files::Overwritten::new(merged.overwritten),
        )
    })
}

/// merge a copy of a page into the account's as the library does, `None` if it keeps them apart
#[cfg(feature = "library")]
#[must_use]
pub fn library_merge(ours: &[u8], account: &[u8]) -> Option<Vec<u8>> {
    let ours = crate::files::page::Page::read(ours).ok()?;
    let account = crate::files::page::Page::read(account).ok()?;
    crate::library::merge_page(&ours, &account)
        .ok()
        .map(|merged| merged.to_bytes())
}

/// whether two libraries hold the same items, with the same stamps
#[cfg(feature = "library")]
#[must_use]
pub fn same_items<P: crate::platform::Platform>(
    left: &crate::library::Library<P>,
    right: &crate::library::Library<P>,
) -> bool {
    let (left, right) = (left.tree(), right.tree());
    left.items().eq(right.items())
}

/// replace a library's saved state with a snapshot of the whole library
///
/// # Errors
/// The state store's error of replacing what it holds.
#[cfg(feature = "library")]
pub async fn compact<P: crate::platform::Platform>(
    library: &crate::library::Library<P>,
) -> Result<(), P::Error> {
    library.compact().await
}

/// the ids of a node's sequence in a page in order, erased items included
#[cfg(feature = "page")]
#[must_use]
pub fn page_sequence(
    page: &crate::files::page::Page,
    node: crate::files::page::blocks::CrdtId,
) -> Vec<crate::files::page::blocks::CrdtId> {
    page.sequence(node)
}

/// the node a layer of a page is in this page
#[cfg(feature = "page")]
#[must_use]
pub fn page_layer_node(
    page: &crate::files::page::Page,
    layer: crate::files::page::LayerId,
) -> Option<crate::files::page::blocks::CrdtId> {
    page.node_of(layer)
}

/// the items a node of a page shows, in order
#[cfg(feature = "page")]
#[must_use]
pub fn page_items(
    page: &crate::files::page::Page,
    node: crate::files::page::blocks::CrdtId,
) -> Vec<crate::files::page::Shown> {
    page.items(node)
}

/// the id of the item at a slot of a page
#[cfg(feature = "page")]
#[must_use]
pub fn page_id_of(
    page: &crate::files::page::Page,
    slot: crate::files::page::Slot,
) -> Option<crate::files::page::blocks::CrdtId> {
    page.id_of(slot)
}

/// an edit to a page as the library logs it
#[cfg(feature = "page")]
#[derive(Debug)]
pub struct Op(crate::files::page::EditOp);

#[cfg(feature = "page")]
impl Op {
    /// the op the bytes hold, if they hold one
    #[must_use]
    pub fn from_bytes(bytes: &[u8]) -> Option<Self> {
        crate::files::page::EditOp::from_bytes(bytes).map(Self)
    }

    /// the op as bytes
    #[must_use]
    pub fn to_bytes(&self) -> Vec<u8> {
        self.0.to_bytes()
    }

    /// the op that erases an item
    #[must_use]
    pub fn erase(item: crate::files::page::blocks::CrdtId) -> Self {
        Self(crate::files::page::EditOp::Erase { items: vec![item] })
    }

    /// the op that adds a stroke with the id `id` to `node`, between `left` and `right`
    #[must_use]
    pub fn add_stroke(
        node: crate::files::page::blocks::CrdtId,
        (id, left, right): (
            crate::files::page::blocks::CrdtId,
            crate::files::page::blocks::CrdtId,
            crate::files::page::blocks::CrdtId,
        ),
        stroke: &crate::files::page::EncodedStroke<'_>,
    ) -> Self {
        Self(crate::files::page::EditOp::AddStroke {
            node,
            id,
            left,
            right,
            stroke: stroke.into(),
        })
    }

    /// apply the op to a page, returning whether the page took it
    pub fn apply(&self, page: &mut crate::files::page::Page) -> bool {
        page.apply(&self.0).is_ok()
    }
}

/// merge two copies of a version 6 page from their bytes
///
/// # Errors
/// As for [`Page::merge`](crate::files::page::Page::merge).
#[cfg(feature = "page")]
pub fn merge_pages(
    ours: &[u8],
    theirs: &[u8],
) -> Result<crate::files::page::blocks::BlocksPage, crate::files::page::MergeError> {
    crate::files::page::merge_pages(ours, theirs)
}

/// the author slot a page gives an install, if it has one free
#[cfg(feature = "page")]
pub fn page_author(
    page: &mut crate::files::page::Page,
    install: crate::entities::InstallId,
) -> Option<u8> {
    page.claim_author(install).ok().map(|(slot, _)| slot)
}

/// work out an expression of a template with every name 1, which errs or gives a number
#[cfg(feature = "template")]
pub fn template_expression(text: &str) -> Option<f64> {
    crate::files::template::expression::evaluate_any(text).ok()
}
