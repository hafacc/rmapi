//! the files an item is made of, by what each is for

use crate::entities::{BodyKind, IdText, ItemId, PageId};
use std::cmp::Ordering;
use std::fmt::{self, Display, Formatter};
use std::sync::Arc;

/// one of the files an item has once
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
#[non_exhaustive]
pub enum FileRole {
    /// the `.content` file
    Content,
    /// the `.metadata` file
    Metadata,
    /// the `.pagedata` file, one template name per line
    PageData,
    /// the `.pdf` or `.epub` file
    Body(BodyKind),
    /// the `.template` file, which only template items have
    Template,
}

/// every role, to read a suffix back
const ROLES: [FileRole; 6] = [
    FileRole::Content,
    FileRole::Metadata,
    FileRole::PageData,
    FileRole::Body(BodyKind::Pdf),
    FileRole::Body(BodyKind::Epub),
    FileRole::Template,
];

impl FileRole {
    /// the file-name suffix
    #[must_use]
    pub(crate) const fn suffix(self) -> &'static str {
        match self {
            Self::Content => ".content",
            Self::Metadata => ".metadata",
            Self::PageData => ".pagedata",
            Self::Body(BodyKind::Pdf) => ".pdf",
            Self::Body(BodyKind::Epub) => ".epub",
            Self::Template => ".template",
        }
    }
}

impl Display for FileRole {
    fn fmt(&self, formatter: &mut Formatter<'_>) -> fmt::Result {
        formatter.write_str(self.suffix())
    }
}

/// which of an item's files, as its index names it
#[derive(Debug, Clone, PartialEq, Eq, Hash)]
#[non_exhaustive]
pub enum FileName {
    /// `<id>.content` and the other files an item has once
    Role(FileRole),
    /// `<id>/<page>.rm`, the strokes of a page
    Page(PageId),
    /// `<id>/<page>-metadata.json`, the layer names of a page
    PageMetadata(PageId),
    /// `<id>.highlights/<page>.json`, the highlighted text of a page
    Highlights(PageId),
    /// a name of no shape above, whole
    Other(OtherName),
}

/// a file name [`FileName::parse`] found no shape for
#[derive(Debug, Clone, PartialEq, Eq, Hash)]
pub struct OtherName(Arc<str>);

impl OtherName {
    /// a name kept whole, as the index has it
    pub(crate) fn new(name: &str) -> Self {
        Self(Arc::from(name))
    }

    /// the name as the index has it
    #[must_use]
    pub fn as_str(&self) -> &str {
        &self.0
    }
}

impl Display for OtherName {
    fn fmt(&self, formatter: &mut Formatter<'_>) -> fmt::Result {
        formatter.write_str(&self.0)
    }
}

/// the text after `<id>/<page>` in the name of a page's strokes
const PAGE_SUFFIX: &str = ".rm";

/// the text after `<id>/<page>` in the name of a page's layer names
const PAGE_METADATA_SUFFIX: &str = "-metadata.json";

/// the text between `<id>` and `<page>` in the name of a page's highlights
const HIGHLIGHTS_FOLDER: &str = ".highlights/";

/// the text after `<id>.highlights/<page>`
const HIGHLIGHTS_SUFFIX: &str = ".json";

impl FileName {
    /// read the name the index of `item` lists a file under
    #[must_use]
    pub fn parse(item: ItemId, name: &str) -> Self {
        Self::typed(item, name).unwrap_or_else(|| Self::Other(OtherName::new(name)))
    }

    /// read a name that has a known shape as a file of whichever item it names
    pub(crate) fn parse_of_any_item(name: &str) -> Option<Self> {
        let owner = ItemId::from_text(name.get(..uuid::fmt::Hyphenated::LENGTH)?)?;
        Self::typed(owner, name)
    }

    /// the name, if it has one of the shapes this type names
    fn typed(item: ItemId, name: &str) -> Option<Self> {
        let rest = name.strip_prefix(item.text().as_str())?;
        let paged = |rest: &str, suffix: &str| {
            let (page, after) = rest.split_at_checked(uuid::fmt::Hyphenated::LENGTH)?;
            (after == suffix).then(|| PageId::from_text(page))?
        };
        if let Some(rest) = rest.strip_prefix('/') {
            paged(rest, PAGE_SUFFIX)
                .map(FileName::Page)
                .or_else(|| paged(rest, PAGE_METADATA_SUFFIX).map(FileName::PageMetadata))
        } else if let Some(rest) = rest.strip_prefix(HIGHLIGHTS_FOLDER) {
            paged(rest, HIGHLIGHTS_SUFFIX).map(FileName::Highlights)
        } else {
            ROLES
                .into_iter()
                .find(|role| role.suffix() == rest)
                .map(FileName::Role)
        }
    }

    /// the name as the index of `item` lists it
    #[must_use]
    pub fn display(&self, item: ItemId) -> impl Display + '_ {
        Wire(self.parts(item))
    }

    /// the pieces the name is written from, in order
    fn parts(&self, item: ItemId) -> [Part<'_>; 4] {
        let id = Part::Id(item.text());
        let text = Part::Text;
        match self {
            Self::Role(role) => [id, text(role.suffix()), text(""), text("")],
            Self::Page(page) => [id, text("/"), Part::Id(page.text()), text(PAGE_SUFFIX)],
            Self::PageMetadata(page) => [
                id,
                text("/"),
                Part::Id(page.text()),
                text(PAGE_METADATA_SUFFIX),
            ],
            Self::Highlights(page) => [
                id,
                text(HIGHLIGHTS_FOLDER),
                Part::Id(page.text()),
                text(HIGHLIGHTS_SUFFIX),
            ],
            Self::Other(name) => [text(name.as_str()), text(""), text(""), text("")],
        }
    }

    /// append the name as the index of `item` lists it
    pub(crate) fn push(&self, item: ItemId, out: &mut Vec<u8>) {
        for part in &self.parts(item) {
            out.extend_from_slice(part.as_str().as_bytes());
        }
    }

    /// the order of two names of `item` as an index lists them, bytewise
    pub(crate) fn wire_order(&self, other: &Self, item: ItemId) -> Ordering {
        let (left, right) = (self.parts(item), other.parts(item));
        left.iter()
            .flat_map(|part| part.as_str().bytes())
            .cmp(right.iter().flat_map(|part| part.as_str().bytes()))
    }
}

/// one piece of a file name
enum Part<'name> {
    Text(&'name str),
    Id(IdText),
}

impl Part<'_> {
    fn as_str(&self) -> &str {
        match self {
            Part::Text(text) => text,
            Part::Id(id) => id.as_str(),
        }
    }
}

/// a file name as its pieces
struct Wire<'name>([Part<'name>; 4]);

impl Display for Wire<'_> {
    fn fmt(&self, formatter: &mut Formatter<'_>) -> fmt::Result {
        self.0
            .iter()
            .try_for_each(|part| formatter.write_str(part.as_str()))
    }
}

impl From<FileRole> for FileName {
    fn from(role: FileRole) -> Self {
        Self::Role(role)
    }
}

#[cfg(test)]
mod tests {
    use super::{FileName, FileRole};
    use crate::entities::{BodyKind, ItemId, PageId};
    use proptest::prelude::*;

    const ITEM: &str = "3f2504e0-4f89-41d3-9a0c-0305e82c3301";
    const PAGE: &str = "0d2f1c3a-5b6e-4f70-8a91-b2c3d4e5f607";

    fn item() -> ItemId {
        ITEM.parse().unwrap()
    }

    #[test]
    fn each_known_shape_reads_as_its_kind() {
        let page: PageId = PAGE.parse().unwrap();
        for (name, expected) in [
            (format!("{ITEM}.content"), FileName::Role(FileRole::Content)),
            (format!("{ITEM}.metadata"), FileRole::Metadata.into()),
            (format!("{ITEM}.pagedata"), FileRole::PageData.into()),
            (format!("{ITEM}.pdf"), FileRole::Body(BodyKind::Pdf).into()),
            (
                format!("{ITEM}.epub"),
                FileRole::Body(BodyKind::Epub).into(),
            ),
            (format!("{ITEM}.template"), FileRole::Template.into()),
            (format!("{ITEM}/{PAGE}.rm"), FileName::Page(page)),
            (
                format!("{ITEM}/{PAGE}-metadata.json"),
                FileName::PageMetadata(page),
            ),
            (
                format!("{ITEM}.highlights/{PAGE}.json"),
                FileName::Highlights(page),
            ),
        ] {
            let parsed = FileName::parse(item(), &name);
            assert_eq!(parsed, expected, "{name}");
            assert_eq!(parsed.display(item()).to_string(), name);
        }
    }

    #[test]
    fn a_name_of_no_known_shape_is_kept_whole() {
        let upper = PAGE.to_uppercase();
        for name in [
            String::new(),
            ITEM.to_owned(),
            format!("{ITEM}."),
            format!("{ITEM}.epubindex"),
            format!("{ITEM}.thumbnails/{PAGE}.jpg"),
            format!("{ITEM}.textconversion/{PAGE}.json"),
            format!("{ITEM}/{PAGE}.rm "),
            format!("{ITEM}/{upper}.rm"),
            format!("{ITEM}/{PAGE}/x.rm"),
            format!("{PAGE}.content"),
            format!("{ITEM}.contenté"),
            "é".repeat(40),
        ] {
            let parsed = FileName::parse(item(), &name);
            assert!(matches!(&parsed, FileName::Other(other) if other.as_str() == name));
            assert_eq!(parsed.display(item()).to_string(), name);
        }
    }

    fn name() -> impl Strategy<Value = String> {
        let page = "[0-9a-f]{8}-[0-9a-f]{4}-[0-9a-f]{4}-[0-9a-f]{4}-[0-9a-f]{12}";
        prop_oneof![
            ".{0,90}",
            "[0-9a-f./-]{0,90}",
            "\\.[a-z]{1,12}".prop_map(|suffix| format!("{ITEM}{suffix}")),
            (
                prop_oneof![Just("/"), Just(".highlights/"), Just(".thumbnails/")],
                page,
                prop_oneof![
                    Just(".rm"),
                    Just("-metadata.json"),
                    Just(".json"),
                    Just(".jpg"),
                    Just("")
                ],
                any::<bool>(),
            )
                .prop_map(|(folder, page, suffix, ours)| {
                    let id = if ours { ITEM } else { PAGE };
                    format!("{id}{folder}{page}{suffix}")
                }),
        ]
    }

    proptest! {
        #[test]
        fn every_name_writes_back_byte_for_byte(name in name()) {
            let parsed = FileName::parse(item(), &name);
            prop_assert_eq!(&parsed.display(item()).to_string(), &name);
            let mut pushed = Vec::new();
            parsed.push(item(), &mut pushed);
            prop_assert_eq!(pushed, name.as_bytes());
        }

        #[test]
        fn names_order_as_their_text_does(left in name(), right in name()) {
            let (one, two) = (FileName::parse(item(), &left), FileName::parse(item(), &right));
            prop_assert_eq!(one.wire_order(&two, item()), left.as_bytes().cmp(right.as_bytes()));
        }
    }
}
