//! what the account holds, checked whole after each write to it

use super::device::Mark;
use super::{resolved_starts, tag_names};
use crate::entities::{FileHash, ItemId, ItemKind, PageId};
use crate::fake::FakeCloud;
use crate::files::page::blocks::BlocksPage;
use crate::files::{Content, Template};
use std::cell::{Cell, RefCell};
use std::collections::{BTreeSet, HashSet};

/// the account, watched as calls are polled
///
/// Each write must leave an account that is complete by itself, since another device may read
/// it before the next write, and the next may never come.
#[derive(Debug)]
pub(super) struct Account {
    pub(super) cloud: FakeCloud,
    /// each root seen, in order
    roots: RefCell<Vec<(FileHash, u64)>>,
    /// the items already checked as they are
    checked: RefCell<HashSet<(String, FileHash)>>,
    /// the copies of pages that had ink where they came from
    inked: RefCell<HashSet<(ItemId, PageId)>>,
    /// the pages a device or the tablet deleted
    deleted: RefCell<HashSet<(ItemId, PageId)>>,
    /// the strokes a page showed while its document listed it
    landed: RefCell<HashSet<Mark>>,
    generation: Cell<u64>,
}

impl Account {
    pub(super) fn new(cloud: FakeCloud) -> Self {
        Self {
            cloud,
            roots: RefCell::default(),
            checked: RefCell::default(),
            inked: RefCell::default(),
            deleted: RefCell::default(),
            landed: RefCell::default(),
            generation: Cell::new(0),
        }
    }

    /// note that the page is a copy of one with ink, which must be sent with its file
    pub(super) fn note_inked(&self, doc: ItemId, page: PageId) {
        self.inked.borrow_mut().insert((doc, page));
        self.checked.borrow_mut().clear();
    }

    /// note that the ink of a copied page may have gone when it was deleted
    pub(super) fn note_ink_gone(&self, doc: ItemId, page: PageId) {
        self.inked.borrow_mut().remove(&(doc, page));
    }

    /// note that the page is about to be deleted, which leaves its file in the account
    pub(super) fn note_deleted(&self, doc: ItemId, page: PageId) {
        self.look();
        self.deleted.borrow_mut().insert((doc, page));
    }

    pub(super) fn was_deleted(&self, doc: ItemId, page: PageId) -> bool {
        self.deleted.borrow().contains(&(doc, page))
    }

    /// whether the stroke was in the account before its page was deleted
    pub(super) fn went_with_its_page(&self, mark: &Mark) -> bool {
        self.was_deleted(mark.0, mark.1) && self.landed.borrow().contains(mark)
    }

    /// the root `back` moves ago, or the first one seen
    pub(super) fn earlier_root(&self, back: usize) -> (FileHash, u64) {
        let roots = self.roots.borrow();
        let last = roots.len().saturating_sub(1);
        roots[last.saturating_sub(back)]
    }

    /// check the account if it moved since the last look
    pub(super) fn look(&self) {
        let generation = self.cloud.generation();
        if self.generation.replace(generation) == generation && generation != 0 {
            return;
        }
        let root = (self.cloud.root_hash(), generation);
        self.roots.borrow_mut().push(root);
        assert!(
            self.cloud.is_whole(),
            "an index named a blob the server never got"
        );
        for (id, _, _) in self.cloud.named_items() {
            let entry = self.cloud.entry(&id).expect("an item the root lists");
            if self.checked.borrow_mut().insert((id.clone(), entry.hash)) {
                self.check_item(&id);
            }
        }
    }

    fn check_item(&self, id: &str) {
        let metadata = self.cloud.metadata(id).expect("metadata that reads");
        let doc = ItemId::parse(id).expect("an item's id");
        match metadata.kind() {
            ItemKind::Folder => {}
            ItemKind::Template => {
                assert!(
                    self.definition(doc).is_some(),
                    "template {id} is in the account without its definition"
                );
            }
            ItemKind::Document => self.check_document(doc),
        }
    }

    fn check_document(&self, doc: ItemId) {
        let content = self.content(doc).expect("a document's content");
        let document = content.as_document().expect("a document's content");
        let names = self.cloud.file_names(doc.text().as_str());
        if document.file_type() == crate::entities::DocumentKind::Pdf {
            assert!(
                names.iter().any(|name| *name == format!("{doc}.pdf")),
                "document {doc} is in the account without its body"
            );
        }
        let listed: BTreeSet<PageId> = document.page_order().collect();
        for page in &listed {
            if self.inked.borrow().contains(&(doc, *page)) {
                assert!(
                    self.page(doc, *page).is_some(),
                    "copied page {page} of {doc} is listed without its ink"
                );
            }
        }
        let folder = format!("{doc}/");
        let ink = |name: &str| Some(name.strip_prefix(&folder)?.strip_suffix(".rm")?.to_owned());
        for name in names.iter().filter_map(|name| ink(name)) {
            let page = PageId::parse(&name).expect("a page's file is named for it");
            let ink = self.page(doc, page).expect("a page's file");
            let marks = resolved_starts(&ink).into_iter().map(|x| (doc, page, x));
            if listed.contains(&page) {
                self.landed.borrow_mut().extend(marks);
            } else {
                assert!(
                    self.was_deleted(doc, page),
                    "page {page} is in the account and {doc} does not list it"
                );
                let landed = self.landed.borrow();
                for mark in marks {
                    assert!(
                        landed.contains(&mark),
                        "stroke {} was sent to page {page}, which {doc} does not list",
                        f32::from_bits(mark.2)
                    );
                }
            }
        }
    }

    pub(super) fn content(&self, doc: ItemId) -> Option<Content> {
        let bytes = self
            .cloud
            .file(doc.text().as_str(), &format!("{doc}.content"))?;
        Some(Content::from_file(&bytes).expect("a content reads"))
    }

    pub(super) fn definition(&self, template: ItemId) -> Option<Template> {
        let name = template.text();
        let bytes = self
            .cloud
            .file(name.as_str(), &format!("{template}.template"))?;
        Some(Template::parse(&bytes, 0).expect("a definition reads"))
    }

    pub(super) fn page(&self, doc: ItemId, page: PageId) -> Option<BlocksPage> {
        let bytes = self
            .cloud
            .file(doc.text().as_str(), &format!("{doc}/{page}.rm"))?;
        Some(BlocksPage::read(&bytes).expect("a page reads"))
    }

    pub(super) fn pages(&self, doc: ItemId) -> Vec<PageId> {
        let content = self.content(doc);
        let document = content.as_ref().and_then(Content::as_document);
        document.map_or_default(|document| document.page_order().collect())
    }

    /// whether a page the document lists shows the stroke
    pub(super) fn shows(&self, (doc, page, start): &Mark) -> bool {
        self.pages(*doc).contains(page)
            && self
                .page(*doc, *page)
                .is_some_and(|ink| resolved_starts(&ink).contains(start))
    }

    /// the tags of a document and of its pages
    pub(super) fn tags(&self, doc: ItemId) -> HashSet<super::device::TagOf> {
        self.content(doc)
            .map_or_default(|content| tag_names(&content).into_iter().collect())
    }
}
