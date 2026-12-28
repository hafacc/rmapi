//! tests of the page ids of a document the tablet never laid out, set and edited on its
//! `pages` list

use super::{account_json, insert_bodies, library, synced};
use crate::entities::{BodyKind, DocumentKind, ItemId, PageId};
use crate::fake::{FakeCloud, id};
use crate::files::{ContentEditError, Nullable, PagePosition};
use crate::library::ContentError;
use crate::library::Handles as _;
use serde_json::json;

/// the ids `doc`'s `pages` list holds in the library
async fn listed(
    library: &crate::library::Library<crate::fake::TestEnv>,
    doc: ItemId,
) -> Vec<PageId> {
    let content = library.document(doc).unwrap().content().await.unwrap();
    content
        .pages()
        .and_then(Nullable::value)
        .cloned()
        .unwrap_or_default()
}

fn named(names: &[&str]) -> Vec<PageId> {
    names.iter().map(|name| PageId::named(name)).collect()
}

/// the edit error `outcome` failed with, if it is one
fn refusal<T, E>(outcome: Result<T, ContentError<E>>) -> Option<ContentEditError> {
    match outcome {
        Err(ContentError::Edit(error)) => Some(error),
        _ => None,
    }
}

#[tokio::test]
async fn an_epub_s_page_count_is_set_and_sent() {
    let cloud = FakeCloud::default();
    let book = id("book");
    insert_bodies(
        &cloud,
        &book,
        DocumentKind::Epub,
        &[(BodyKind::Epub, b"epub")],
    );
    let library = library(&cloud);
    synced(&library).await;
    let document = library.document(book).unwrap();

    document.set_page_count(3).await.unwrap();
    let grown = listed(&library, book).await;
    assert_eq!(grown.len(), 3);
    let pages: Vec<PageId> = document
        .pages()
        .await
        .unwrap()
        .filter_map(|page| page.id())
        .collect();
    assert_eq!(pages, grown);
    document.set_page_count(2).await.unwrap();
    assert_eq!(listed(&library, book).await, grown[..2]);

    synced(&library).await;
    let sent = account_json(&cloud, &book);
    assert_eq!(sent["pages"], json!(grown[..2]));
    assert_eq!(sent["redirectionPageMap"], json!([0, 1]));
    assert_eq!(sent["pageCount"], 2);
    assert_eq!(sent["originalPageCount"], 2);
}

#[tokio::test]
async fn a_last_opened_page_past_an_epub_s_ids_adds_ids_up_to_it() {
    let cloud = FakeCloud::default();
    let book = id("book");
    insert_bodies(
        &cloud,
        &book,
        DocumentKind::Epub,
        &[(BodyKind::Epub, b"epub")],
    );
    let uploaded = PageId::named("uploaded");
    cloud.edit_content(book.text().as_str(), |content| {
        content["pages"] = json!([uploaded]);
        content["redirectionPageMap"] = json!([0]);
    });
    let library = library(&cloud);
    synced(&library).await;
    let document = library.document(book).unwrap();

    let opened = document.set_last_opened_index(2).await.unwrap();
    let pages = listed(&library, book).await;
    assert_eq!(pages.len(), 3);
    assert_eq!(pages[0], uploaded);
    assert_eq!(opened.last_opened_index(), Some(2));
    let last = opened.last_opened_page().await.unwrap().unwrap();
    assert_eq!(last.id(), Some(pages[2]));

    synced(&library).await;
    let sent = account_json(&cloud, &book);
    assert_eq!(sent["pages"], json!(pages));
    assert_eq!(sent["pageCount"], 3);
    let written = cloud.metadata(book.text().as_str()).unwrap();
    assert_eq!(written.last_opened_page(), Some(2));
}

#[tokio::test]
async fn a_page_count_is_refused_for_a_document_with_a_pdf_or_of_another_kind() {
    let cloud = FakeCloud::default();
    insert_bodies(
        &cloud,
        &id("rendered"),
        DocumentKind::Epub,
        &[(BodyKind::Epub, b"epub"), (BodyKind::Pdf, b"pdf")],
    );
    insert_bodies(
        &cloud,
        &id("paper"),
        DocumentKind::Pdf,
        &[(BodyKind::Pdf, b"pdf")],
    );
    insert_bodies(&cloud, &id("notes"), DocumentKind::Notebook, &[]);
    let library = library(&cloud);
    synced(&library).await;
    for (doc, error) in [
        ("rendered", ContentEditError::HasPdf),
        ("paper", ContentEditError::HasPdf),
        ("notes", ContentEditError::NotEpub),
    ] {
        let document = library.document(id(doc)).unwrap();
        let outcome = document.set_page_count(2).await;
        assert_eq!(refusal(outcome), Some(error), "{doc}");
    }
}

#[tokio::test]
async fn page_ids_are_set_and_edited_on_the_pages_list_of_a_pdf_and_an_epub() {
    let cloud = FakeCloud::default();
    insert_bodies(
        &cloud,
        &id("paper"),
        DocumentKind::Pdf,
        &[(BodyKind::Pdf, b"pdf")],
    );
    insert_bodies(
        &cloud,
        &id("book"),
        DocumentKind::Epub,
        &[(BodyKind::Epub, b"epub")],
    );
    let library = library(&cloud);
    synced(&library).await;
    for doc in [id("paper"), id("book")] {
        let document = library.document(doc).unwrap();
        let twice = document.set_pages(&named(&["a", "a"])).await;
        assert_eq!(
            refusal(twice),
            Some(ContentEditError::DuplicatePage(PageId::named("a")))
        );
        let document = document.set_pages(&named(&["a", "b"])).await.unwrap();
        let first = document.add_page(PagePosition::Start).await.unwrap();
        let page_b = document.page(PageId::named("b")).await.unwrap().unwrap();
        let after = page_b.add_page_after().await.unwrap();
        page_b.move_to(PagePosition::Start).await.unwrap();
        let page_a = document.page(PageId::named("a")).await.unwrap().unwrap();
        page_a.delete().await.unwrap();
        page_a.delete().await.unwrap();
        let expected = vec![PageId::named("b"), first.listed_id(), after.listed_id()];
        assert_eq!(listed(&library, doc).await, expected, "{doc}");
    }
    synced(&library).await;
    for doc in [id("paper"), id("book")] {
        let sent = account_json(&cloud, &doc);
        assert_eq!(sent["redirectionPageMap"], json!([1, -1, -1]), "{doc}");
        assert_eq!(sent["pageCount"], 3, "{doc}");
        assert!(sent.get("cPages").is_none(), "{doc}");
    }
}

#[tokio::test]
async fn a_page_count_sent_over_ids_another_device_wrote_keeps_them() {
    let cloud = FakeCloud::default();
    let book = id("book");
    insert_bodies(
        &cloud,
        &book,
        DocumentKind::Epub,
        &[(BodyKind::Epub, b"epub")],
    );
    let library = library(&cloud);
    synced(&library).await;
    library
        .document(book)
        .unwrap()
        .set_page_count(3)
        .await
        .unwrap();
    let device = named(&["d0", "d1"]);
    cloud.edit_content(book.text().as_str(), |content| {
        content["pages"] = json!(device);
        content["redirectionPageMap"] = json!([0, 1]);
        content["pageCount"] = json!(2);
        content["originalPageCount"] = json!(2);
    });
    synced(&library).await;
    let sent = account_json(&cloud, &book);
    let pages: Vec<PageId> = serde_json::from_value(sent["pages"].clone()).unwrap();
    assert_eq!(pages.len(), 3, "{sent}");
    assert_eq!(pages[..2], device, "{sent}");
    assert_eq!(sent["redirectionPageMap"], json!([0, 1, 2]));
    assert_eq!(sent["pageCount"], 3);
    assert_eq!(listed(&library, book).await, pages);
}

#[tokio::test]
async fn a_documents_bodies_come_epub_first_whatever_the_file_order() {
    let cloud = FakeCloud::default();
    insert_bodies(
        &cloud,
        &id("rendered"),
        DocumentKind::Epub,
        &[(BodyKind::Pdf, b"pdf"), (BodyKind::Epub, b"epub")],
    );
    insert_bodies(
        &cloud,
        &id("paper"),
        DocumentKind::Pdf,
        &[(BodyKind::Pdf, b"pdf")],
    );
    insert_bodies(&cloud, &id("notes"), DocumentKind::Notebook, &[]);
    let library = library(&cloud);
    synced(&library).await;
    let bodies = |doc| -> Vec<BodyKind> { library.document(id(doc)).unwrap().bodies().collect() };
    assert_eq!(bodies("rendered"), [BodyKind::Epub, BodyKind::Pdf]);
    assert_eq!(bodies("paper"), [BodyKind::Pdf]);
    assert_eq!(bodies("notes"), []);
}

#[cfg(feature = "bindings")]
#[tokio::test]
async fn a_library_buffer_gives_each_document_s_pages() {
    use crate::views::library as buffer;

    let cloud = FakeCloud::default();
    let book = id("book");
    insert_bodies(
        &cloud,
        &book,
        DocumentKind::Epub,
        &[(BodyKind::Epub, b"epub")],
    );
    let library = library(&cloud);
    synced(&library).await;
    let shown = || {
        let read = buffer::decode(&buffer::encode_tree(&library.entries())).unwrap();
        let item = read.items.first().unwrap();
        let document = library.document(book).unwrap();
        assert_eq!(item.page_count, document.page_count());
        assert_eq!(item.needs_page_ids, document.needs_page_ids());
        (item.page_count, item.needs_page_ids)
    };

    assert!(shown().1, "the tablet has not laid it out");
    let document = library.document(book).unwrap();
    document.set_page_count(3).await.unwrap();
    assert_eq!(shown(), (3, false));
}
