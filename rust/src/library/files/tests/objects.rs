//! tests of the pages, `.content` fields and conflicts a library hands out as objects

use super::pages::{account_page, layer, seed, strokes, tablet_writes_an_unknown_block};
use super::{account_content, insert_notebook};
use crate::entities::{ItemKind, PageId, Parent};
use crate::fake::{FakeCloud, id};
use crate::files::page::{At, Color, DeviceModel, EncodedStroke, Pen, PointBytes};
use crate::files::{ContentEditError, PagePosition};
use crate::files::{ContentField, Metadata, Orientation};
use crate::library::Handles as _;
use crate::library::LibraryOptions;
use crate::library::tests::{compacted_now, reopen, save_now, saved_now, this_install};
use crate::library::tests::{library, synced};
use crate::library::{
    ConflictError, ContentError, CopyError, Document, DocumentPage, EditableFile, OpenPageError,
    PageError,
};
use crate::platform::MemoryStore;
use crate::platform::SavedState;
use std::assert_matches;
use std::sync::Arc;

fn named(pages: &[&str]) -> Vec<PageId> {
    pages.iter().map(|page| PageId::named(page)).collect()
}

async fn order<R: crate::library::LibraryRef + Clone>(document: &Document<R>) -> Vec<PageId> {
    let pages = document.pages().await.unwrap();
    pages.filter_map(|page| page.id()).collect()
}

#[tokio::test]
async fn a_document_hands_out_its_pages_in_order() {
    let cloud = FakeCloud::default();
    let doc = insert_notebook(&cloud, "notes", &[("p0", None), ("p1", None), ("p2", None)]);
    let library = library(&cloud);
    synced(&library).await;
    let document = library.document(doc).unwrap();

    let pages = document.pages().await.unwrap();
    assert_eq!(pages.len(), 3);
    let pages: Vec<_> = pages.collect();
    assert_eq!(
        pages
            .iter()
            .map(DocumentPage::listed_id)
            .collect::<Vec<_>>(),
        named(&["p0", "p1", "p2"])
    );
    assert_eq!(pages[1].document().id(), doc);
    assert_eq!(
        format!("{:?}", pages[1]),
        format!(
            "DocumentPage {{ document: {doc:?}, id: {:?}, index: 1 }}",
            Some(PageId::named("p1"))
        )
    );
    assert_eq!(
        document
            .page(PageId::named("p2"))
            .await
            .unwrap()
            .unwrap()
            .id(),
        pages[2].id()
    );
}

#[tokio::test]
async fn a_page_is_added_and_moved_to_a_place_another_page_names() {
    let cloud = FakeCloud::default();
    let doc = insert_notebook(&cloud, "notes", &[("p0", None), ("p1", None)]);
    let library = library(&cloud);
    synced(&library).await;
    let document = library.document(doc).unwrap();
    let first = document.page(PageId::named("p0")).await.unwrap().unwrap();

    let added = first.add_page_after().await.unwrap();
    assert_eq!(
        order(&document).await,
        [PageId::named("p0"), added.listed_id(), PageId::named("p1")]
    );
    let front = document.add_page(PagePosition::Start).await.unwrap();
    let back = document.add_page(PagePosition::End).await.unwrap();
    assert_eq!(order(&document).await.first(), Some(&front.listed_id()));
    assert_eq!(order(&document).await.last(), Some(&back.listed_id()));

    first.move_to(PagePosition::End).await.unwrap();
    assert_eq!(order(&document).await.last(), Some(&first.listed_id()));
    first.move_after(&front).await.unwrap();
    assert_eq!(
        order(&document).await[..2],
        [front.listed_id(), first.listed_id()]
    );
    front.delete().await.unwrap();
    back.delete().await.unwrap();
    assert_eq!(
        order(&document).await,
        [PageId::named("p0"), added.listed_id(), PageId::named("p1")]
    );

    synced(&library).await;
    let sent = account_content(&cloud, &doc);
    let sent: Vec<PageId> = sent.as_document().unwrap().page_order().collect();
    assert_eq!(
        sent,
        [PageId::named("p0"), added.listed_id(), PageId::named("p1")]
    );
}

#[tokio::test]
async fn a_page_of_another_document_names_no_place_to_move_to() {
    let cloud = FakeCloud::default();
    // two documents that list a page of the same id, as a copied document does
    let doc = insert_notebook(&cloud, "notes", &[("p0", None), ("p1", None)]);
    let other = insert_notebook(&cloud, "other", &[("p0", None)]);
    let library = library(&cloud);
    synced(&library).await;
    let document = library.document(doc).unwrap();
    let foreign = library
        .document(other)
        .unwrap()
        .page(PageId::named("p0"))
        .await
        .unwrap()
        .unwrap();
    let missing = PageId::named("p0");

    let last = document.page(PageId::named("p1")).await.unwrap().unwrap();
    assert_matches!(
        last.move_after(&foreign).await,
        Err(ContentError::OtherDocument(page)) if page == missing
    );
    last.move_after(&last).await.unwrap();
    assert_eq!(order(&document).await, named(&["p0", "p1"]));
    assert_eq!(library.unsent(), 0);
}

#[tokio::test]
async fn a_page_deleted_since_it_was_got_is_not_found() {
    let cloud = FakeCloud::default();
    let doc = insert_notebook(&cloud, "notes", &[("p0", None), ("p1", None)]);
    let library = library(&cloud);
    synced(&library).await;
    let document = library.document(doc).unwrap();
    let gone = document.page(PageId::named("p1")).await.unwrap().unwrap();
    let kept = document.page(PageId::named("p0")).await.unwrap().unwrap();
    gone.delete().await.unwrap();
    let missing = gone.listed_id();

    assert_matches!(
        gone.open(DeviceModel::Rm110).await,
        Err(OpenPageError::PageNotFound { page, .. }) if page == missing
    );
    assert_matches!(
        gone.move_to(PagePosition::Start).await,
        Err(ContentError::PageNotFound { page, .. }) if page == missing
    );
    assert_matches!(
        kept.move_after(&gone).await,
        Err(ContentError::PageNotFound { page, .. }) if page == missing
    );
    assert_matches!(
        gone.add_page_after().await,
        Err(ContentError::PageNotFound { page, .. }) if page == missing
    );
    assert_matches!(
        gone.move_after(&gone).await,
        Err(ContentError::PageNotFound { page, .. }) if page == missing
    );
    assert_matches!(
        gone.set_last_opened().await,
        Err(ContentError::PageNotFound { page, .. }) if page == missing
    );
    assert!(document.page(missing).await.unwrap().is_none());
    gone.delete().await.unwrap();
    assert_matches!(
        gone.read().await,
        Err(PageError::PageNotFound { page, .. }) if page == missing
    );

    assert!(
        document
            .page(PageId::named("never"))
            .await
            .unwrap()
            .is_none()
    );

    document.purge().unwrap();
    assert_matches!(kept.read().await, Err(PageError::NotHeld(item)) if item == doc);
    assert_matches!(
        document.pages().await.map(drop),
        Err(ContentError::NotHeld(_))
    );
}

#[tokio::test]
async fn a_page_is_read_and_drawn_on_through_its_object() {
    let cloud = FakeCloud::default();
    let seed = seed();
    let layer = layer(&seed);
    let doc = insert_notebook(&cloud, "notes", &[("p0", Some(seed.clone())), ("p1", None)]);
    let library = Arc::new(library(&cloud));
    synced(&library).await;
    let document = library.document(doc).unwrap();
    let page = document.page(PageId::named("p0")).await.unwrap().unwrap();
    assert!(page.read().await.unwrap().is_some());
    assert!(
        document
            .page(PageId::named("p1"))
            .await
            .unwrap()
            .unwrap()
            .read()
            .await
            .unwrap()
            .is_none()
    );

    let mut open = page.open(DeviceModel::Rm110).await.unwrap();
    assert_eq!(open.document().map(|held| held.id()), Some(doc));
    assert_eq!(open.document_page().map(|held| held.id()), Some(page.id()));
    assert_matches!(
        page.open(DeviceModel::Rm110).await,
        Err(OpenPageError::AlreadyOpen(open)) if open.page == page.listed_id()
    );
    let points = [0u8; 14];
    let line = EncodedStroke::new(
        Pen::Fineliner2,
        Color::Black,
        PointBytes::packed(&points).unwrap(),
    );
    open.edit()
        .unwrap()
        .layer_at(layer)
        .unwrap()
        .add_stroke(At::End, &line)
        .unwrap();
    open.close().await.unwrap();
    drop((page, document));

    save_now(&library);
    synced(&library).await;
    let before = strokes(&super::pages::scene(&seed)).len();
    assert_eq!(
        strokes(&account_page(&cloud, &doc, PageId::named("p0"))).len(),
        before + 1
    );
}

#[tokio::test]
async fn an_open_page_hands_back_its_document_as_the_library_has_it_now() {
    let cloud = FakeCloud::default();
    let doc = insert_notebook(&cloud, "notes", &[("p0", None)]);
    let library = Arc::new(library(&cloud));
    synced(&library).await;
    let document = library.document(doc).unwrap();
    let open = document
        .page(PageId::named("p0"))
        .await
        .unwrap()
        .unwrap()
        .open(DeviceModel::Rm110)
        .await
        .unwrap();

    cloud.edit_metadata(doc.text().as_str(), |metadata| {
        metadata.name = "renamed".to_owned();
    });
    synced(&library).await;
    assert_eq!(open.document().unwrap().name(), "renamed");

    cloud.remove_item(doc.text().as_str());
    synced(&library).await;
    assert!(open.document().is_none());
    assert!(open.document_page().is_none());
}

#[tokio::test]
async fn the_page_last_opened_is_set_and_read_as_a_page() {
    let cloud = FakeCloud::default();
    let doc = insert_notebook(&cloud, "notes", &[("p0", None), ("p1", None), ("p2", None)]);
    let library = library(&cloud);
    synced(&library).await;
    let document = library.document(doc).unwrap();

    let second = document.page(PageId::named("p1")).await.unwrap().unwrap();
    let second = second.set_last_opened().await.unwrap();
    assert_eq!(second.document().last_opened_index(), Some(1));
    let document = library.document(doc).unwrap();
    assert_eq!(document.last_opened_index(), Some(1));
    let last = document.last_opened_page().await.unwrap().unwrap();
    assert_eq!(last.id(), second.id());

    // the place is kept, so it names the page that moved into it
    document
        .page(PageId::named("p0"))
        .await
        .unwrap()
        .unwrap()
        .delete()
        .await
        .unwrap();
    let last = document.last_opened_page().await.unwrap().unwrap();
    assert_eq!(last.id(), Some(PageId::named("p2")));
}

#[tokio::test]
async fn the_page_last_opened_is_set_by_index() {
    let cloud = FakeCloud::default();
    let doc = insert_notebook(&cloud, "notes", &[("p0", None), ("p1", None), ("p2", None)]);
    let library = library(&cloud);
    synced(&library).await;
    let document = library.document(doc).unwrap();

    let set = document.set_last_opened_index(2).await.unwrap();
    assert_eq!(set.last_opened_index(), Some(2));
    assert_eq!(library.document(doc).unwrap().last_opened_index(), Some(2));
    let last = set.last_opened_page().await.unwrap().unwrap();
    assert_eq!(last.id(), Some(PageId::named("p2")));
}

#[tokio::test]
async fn a_page_index_is_set_on_a_document_that_lists_no_pages_yet() {
    let cloud = FakeCloud::default();
    let doc = id("pdf");
    cloud.insert_document(doc.text().as_str(), "a pdf", b"pdf");
    let library = library(&cloud);
    synced(&library).await;
    let document = library.document(doc).unwrap();
    // one page of the file, with no id
    let pages: Vec<_> = document.pages().await.unwrap().collect();
    assert_eq!(pages.len(), 1);
    assert_eq!(document.page_count(), 1);
    assert!(
        !document.needs_page_ids(),
        "a pdf has its pages from its file"
    );
    assert_eq!((pages[0].id(), pages[0].index()), (None, 0));
    assert_eq!(pages[0].source_page(), Some(0));
    assert!(pages[0].read().await.unwrap().is_none());
    assert_matches!(
        pages[0].open(DeviceModel::Rm110).await,
        Err(OpenPageError::NoPageIds(item)) if item == doc
    );
    assert_matches!(
        pages[0].delete().await,
        Err(ContentError::Edit(ContentEditError::NoPageList))
    );

    let set = document.set_last_opened_index(4).await.unwrap();
    assert_eq!(set.last_opened_index(), Some(4));
    assert!(set.last_opened_page().await.unwrap().is_none());

    synced(&library).await;
    let written = cloud.metadata(doc.text().as_str()).unwrap();
    assert_eq!(written.last_opened_page(), Some(4));
    assert_eq!(library.document(doc).unwrap().last_opened_index(), Some(4));
}

#[tokio::test]
async fn each_content_field_is_written_under_its_key() {
    let cloud = FakeCloud::default();
    let doc = insert_notebook(&cloud, "notes", &[("p0", None)]);
    let library = library(&cloud);
    synced(&library).await;
    let document = library.document(doc).unwrap();
    let fields = [
        ContentField::Cover(crate::files::CoverPage::Page(0)),
        ContentField::FontName("Noto Serif"),
        ContentField::LineHeight(Some(150)),
        ContentField::Margins(50),
        ContentField::Orientation(Orientation::Landscape),
        ContentField::TextAlignment(crate::files::TextAlignment::Left),
        ContentField::TextScale(1.5),
        ContentField::Zoom(crate::files::Zoom::FitToWidth),
        ContentField::BackgroundFilter(crate::files::BackgroundFilter::FullPage),
    ];
    for field in &fields {
        document.set_field(field).await.unwrap();
    }
    document
        .set_field(&ContentField::TextScale(f64::NAN))
        .await
        .unwrap();

    let edited = document.content().await.unwrap();
    assert_eq!(edited.cover(), Some(crate::files::CoverPage::Page(0)));
    assert_eq!(edited.font_name(), "Noto Serif");
    assert_eq!(edited.line_height(), Some(150));
    assert_eq!(edited.margins(), Some(50));
    assert_eq!(edited.orientation(), &Orientation::Landscape);
    assert_eq!(edited.text_alignment(), &crate::files::TextAlignment::Left);
    assert!((edited.text_scale() - 1.0).abs() < f64::EPSILON);
    assert_eq!(edited.zoom(), Some(crate::files::Zoom::FitToWidth));
    // a custom zoom is set with its view
    let view = crate::files::CustomZoom {
        scale: 2.0,
        center_x: 10.0,
        center_y: 20.0,
        page_width: 1404.0,
        page_height: 1872.0,
        orientation: Orientation::Portrait,
    };
    document
        .set_field(&ContentField::Zoom(crate::files::Zoom::Custom(
            view.clone(),
        )))
        .await
        .unwrap();
    let zoomed = document.content().await.unwrap();
    assert_eq!(zoomed.zoom(), Some(crate::files::Zoom::Custom(view)));
    assert_eq!(
        edited.background_filter(),
        Some(&crate::files::BackgroundFilter::FullPage)
    );
    assert_ne!(
        document.account_content(),
        Some(&*edited),
        "the object keeps the account's copy"
    );

    synced(&library).await;
    assert_eq!(account_content(&cloud, &doc).as_document(), Some(&*zoomed));
}

#[tokio::test]
async fn a_field_set_offline_survives_a_restart() {
    let cloud = FakeCloud::default();
    let doc = insert_notebook(&cloud, "notes", &[("p0", None)]);
    let blobs = MemoryStore::new();
    let mut saved_state = SavedState::default();
    let library = reopen(
        &cloud,
        &blobs,
        &saved_state,
        &LibraryOptions::default(),
        this_install(),
    );
    synced(&library).await;
    let document = library.document(doc).unwrap();
    let view = crate::files::CustomZoom {
        scale: f64::NAN,
        center_x: 10.0,
        center_y: 20.0,
        page_width: 1404.0,
        page_height: 1872.0,
        orientation: Orientation::Landscape,
    };
    document
        .set_field(&ContentField::Zoom(crate::files::Zoom::Custom(
            view.clone(),
        )))
        .await
        .unwrap();
    document
        .set_field(&ContentField::FontName("Noto Serif"))
        .await
        .unwrap();
    let edited = document.content().await.unwrap().to_bytes();

    saved_state = saved_now(&library);
    let from_log = reopen(
        &cloud,
        &blobs,
        &saved_state,
        &LibraryOptions::default(),
        this_install(),
    );
    let reopened = from_log.document(doc).unwrap().content().await.unwrap();
    assert_eq!(reopened.to_bytes(), edited);
    saved_state = compacted_now(&library);
    let from_snapshot = reopen(
        &cloud,
        &blobs,
        &saved_state,
        &LibraryOptions::default(),
        this_install(),
    );
    let reopened = from_snapshot
        .document(doc)
        .unwrap()
        .content()
        .await
        .unwrap();
    assert_eq!(reopened.to_bytes(), edited);
}

#[tokio::test]
async fn a_document_whose_content_is_not_a_documents_says_so() {
    let cloud = FakeCloud::default();
    let doc = id("bare");
    let metadata = Metadata::new_item_at("bare", Parent::Root, ItemKind::Document, 1_000);
    cloud.insert_files(
        doc.text().as_str(),
        &[
            (format!("{doc}.metadata"), metadata.to_bytes()),
            (
                format!("{doc}.content"),
                b"{\"templateVersion\":\"1.0.0\"}".to_vec(),
            ),
        ],
    );
    let library = library(&cloud);
    synced(&library).await;
    let document = library.document(doc).unwrap();

    assert_matches!(
        document.content().await,
        Err(ContentError::WrongContent { id: item, .. }) if item == doc
    );
    assert_matches!(
        document.add_page(PagePosition::End).await,
        Err(ContentError::WrongContent { .. })
    );
    assert_matches!(
        document.set_field(&ContentField::Margins(50)).await,
        Err(ContentError::WrongContent { .. })
    );
    let wrong = |kind| ContentError::<std::io::Error>::WrongContent { id: doc, kind }.to_string();
    assert_eq!(
        wrong(ItemKind::Document),
        format!("the .content of document {doc} is not a document's")
    );
    assert_eq!(
        wrong(ItemKind::Folder),
        format!("the .content of folder {doc} is not a folder's")
    );
}

#[tokio::test]
async fn a_document_without_a_page_list_refuses_a_new_page() {
    let cloud = FakeCloud::default();
    let doc = id("old");
    cloud.insert_document(doc.text().as_str(), "an old pdf", b"pdf");
    let library = library(&cloud);
    synced(&library).await;
    let document = library.document(doc).unwrap();
    let Some(content) = document.account_content() else {
        panic!("the fake's document has a .content");
    };
    if content.page_list().is_none() {
        assert_matches!(
            document.add_page(PagePosition::End).await,
            Err(ContentError::Edit(ContentEditError::NoPageList))
        );
    }
}

#[tokio::test]
async fn a_kept_conflict_gives_its_bytes_and_is_discarded_once() {
    let cloud = FakeCloud::default();
    let seed = seed();
    let layer = layer(&seed);
    let doc = insert_notebook(&cloud, "notes", &[("p0", Some(seed.clone()))]);
    let library = library(&cloud);
    synced(&library).await;
    assert_eq!(library.conflicts().len(), 0);
    library
        .add_stroke(
            &doc,
            PageId::named("p0"),
            layer,
            None,
            super::pages::stroke(1.0),
        )
        .await
        .unwrap();
    save_now(&library);
    tablet_writes_an_unknown_block(&cloud, &doc, PageId::named("p0"));
    let outcome = synced(&library).await;
    assert_eq!(outcome.report().conflicts.len(), 1);

    let mut conflicts = library.conflicts();
    assert_eq!(conflicts.len(), 1);
    let kept = conflicts.next().unwrap();
    drop(conflicts);
    assert_eq!(kept.file().id, doc);
    assert_eq!(kept.file().file, EditableFile::Page(PageId::named("p0")));
    let ours = kept.bytes().await.unwrap();
    assert_eq!(
        strokes(&super::pages::scene(&ours)).len(),
        strokes(&super::pages::scene(&seed)).len() + 1
    );

    let again = kept.clone();
    assert!(kept.discard());
    assert_matches!(
        again.bytes().await,
        Err(ConflictError::Copy(CopyError::Unavailable(_)))
    );
    assert!(!again.discard());
    assert_eq!(library.conflicts().len(), 0);
}

#[tokio::test]
async fn a_document_purged_here_hands_out_no_pages() {
    let cloud = FakeCloud::default();
    let doc = insert_notebook(&cloud, "notes", &[("p0", None), ("p1", None)]);
    let library = library(&cloud);
    synced(&library).await;
    let document = library.document(doc).unwrap();
    let first = document.page(PageId::named("p0")).await.unwrap().unwrap();
    document.purge().unwrap();

    assert_matches!(document.content().await, Err(ContentError::NotHeld(_)));
    assert_matches!(
        document.pages().await.map(|_| ()),
        Err(ContentError::NotHeld(_))
    );
    assert_matches!(
        document.page(PageId::named("p0")).await.map(|_| ()),
        Err(ContentError::NotHeld(_))
    );
    assert_matches!(
        first.move_after(&first).await,
        Err(ContentError::NotHeld(_))
    );
}

#[tokio::test]
async fn a_document_whose_content_names_no_type_is_read_as_its_body_says() {
    let cloud = FakeCloud::default();
    let doc = id("book");
    cloud.insert_document(doc.text().as_str(), "a book", b"the pdf");
    cloud.edit_content(doc.text().as_str(), |content| {
        let fields = content.as_object_mut().unwrap();
        fields.remove("fileType");
        fields.remove("orientation");
        fields.insert("pageCount".to_owned(), serde_json::json!(1.0));
    });
    let library = library(&cloud);
    synced(&library).await;
    let document = library.document(doc).unwrap();
    assert_eq!(document.kind(), crate::entities::DocumentKind::Pdf);
    assert_eq!(document.content().await.unwrap().page_count(), 1);

    document.add_tag("read").await.unwrap();
    synced(&library).await;
    let written: serde_json::Value = serde_json::from_slice(
        &cloud
            .file(doc.text().as_str(), &format!("{doc}.content"))
            .unwrap(),
    )
    .unwrap();
    assert_eq!(written["fileType"], "pdf");
    assert_eq!(written["orientation"], "portrait");
    assert_eq!(written["tags"][0]["name"], "read");
}
