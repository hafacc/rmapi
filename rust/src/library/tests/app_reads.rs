//! what an app reads of a library without a type switch or a file name: pages, highlights,
//! templates, stored files, what a purge takes, and an archive

use super::{library, synced};
use crate::entities::{PageId, Parent};
use crate::fake::{FakeCloud, id};
use crate::files::{FileName, PagePosition};
use crate::library::Handles as _;
use crate::library::HighlightSource;
use crate::test_support::insert_notebook;
use serde_json::json;

#[tokio::test]
async fn a_page_reads_its_highlights_and_template() {
    let cloud = FakeCloud::default();
    let doc = insert_notebook(&cloud, "notes", &[("p0", None)]);
    let page = PageId::named("p0");
    let highlights = json!({"highlights": [[{
        "text": "a passage",
        "color": 3,
        "start": 120,
        "length": 9,
        "rects": [{"x": 1.5, "y": 2.0, "width": 30.0, "height": 12.0}],
    }]]});
    cloud.put_file(
        doc.text().as_str(),
        &format!("{doc}.highlights/{page}.json"),
        serde_json::to_vec(&highlights).unwrap(),
        2_000,
    );
    let library = library(&cloud);
    synced(&library).await;

    let document = library.document(doc).unwrap();
    assert_eq!(document.page_count(), 1);
    let shown = document.page(page).await.unwrap().unwrap();
    assert_eq!(shown.index(), 0);
    assert!(shown.ink_file().is_none(), "the page has no .rm");
    let read = shown.highlights().await.unwrap();
    assert_eq!(read.len(), 1);
    assert_eq!(read[0].text, "a passage");
    assert_eq!((read[0].start, read[0].length), (Some(120), Some(9)));
    assert_eq!(read[0].source, HighlightSource::Highlights);
    #[cfg(feature = "template")]
    assert_eq!(
        shown.template().await.unwrap(),
        crate::files::template::PageTemplate::parse("Blank")
    );

    let added = document.add_page(PagePosition::End).await.unwrap();
    assert_eq!(added.index(), 1);
    assert_eq!(library.document(doc).unwrap().page_count(), 2);
}

#[tokio::test]
async fn an_entry_stores_each_of_its_files_by_handle() {
    let cloud = FakeCloud::default();
    let doc = insert_notebook(&cloud, "notes", &[("p0", None)]);
    let page = PageId::named("p0");
    cloud.put_file(
        doc.text().as_str(),
        &format!("{doc}.highlights/{page}.json"),
        br#"{"highlights": []}"#.to_vec(),
        2_000,
    );
    let library = library(&cloud);
    synced(&library).await;

    let entry = library.entry(doc).unwrap();
    let sidecar = entry.file(&FileName::Highlights(page)).unwrap();
    assert_eq!(sidecar.body_kind(), None);
    assert!(!sidecar.is_stored().await.unwrap());
    sidecar.store().await.unwrap();
    assert!(sidecar.is_stored().await.unwrap());

    entry.store_files().await.unwrap();
    for file in entry.files() {
        assert!(file.is_stored().await.unwrap(), "{:?}", file.name());
    }
    let reads = cloud.traffic().blob_reads;
    entry.store_files().await.unwrap();
    assert_eq!(
        cloud.traffic().blob_reads,
        reads,
        "a stored file is not read again"
    );
}

#[tokio::test]
async fn a_purge_preview_lists_what_goes_with_an_item() {
    let cloud = FakeCloud::default();
    cloud.insert_item(id("folder").text().as_str(), "folder", Parent::Root);
    cloud.insert_item(
        id("inner").text().as_str(),
        "inner",
        Parent::Folder(id("folder")),
    );
    cloud.insert_document(id("doc").text().as_str(), "a book", b"pdf");
    cloud.edit_metadata(id("doc").text().as_str(), |metadata| {
        metadata.parent = Parent::Folder(id("inner"));
    });
    let library = library(&cloud);
    synced(&library).await;

    let folder = library.folder(id("folder")).unwrap();
    let mut inside: Vec<_> = folder.descendants().map(|entry| entry.id()).collect();
    inside.sort();
    let mut expected = vec![id("inner"), id("doc")];
    expected.sort();
    assert_eq!(inside, expected);
    assert_eq!(
        library.entry(id("doc")).unwrap().descendants().len(),
        0,
        "a document holds nothing"
    );

    folder.trash().unwrap();
    let mut trashed: Vec<_> = library.trash().all().map(|entry| entry.id()).collect();
    trashed.sort();
    let mut expected = vec![id("folder"), id("inner"), id("doc")];
    expected.sort();
    assert_eq!(trashed, expected);
    assert!(
        library
            .trash()
            .all()
            .any(|entry| matches!(entry, crate::library::Entry::Document(_)))
    );
}

#[cfg(feature = "archive")]
#[tokio::test]
async fn an_archive_holds_the_document_as_this_device_shows_it() {
    let cloud = FakeCloud::default();
    let doc = insert_notebook(&cloud, "notes", &[("p0", None)]);
    let library = library(&cloud);
    synced(&library).await;
    let document = library.document(doc).unwrap();
    document.add_page(PagePosition::End).await.unwrap();
    let document = library.document(doc).unwrap().rename("renamed").unwrap();

    let sink = document
        .archive(std::io::Cursor::new(Vec::new()))
        .await
        .unwrap();
    let files = crate::library::archive::read_back(&sink.into_inner());
    let metadata: serde_json::Value =
        serde_json::from_slice(&files[&format!("{doc}.metadata")]).unwrap();
    assert_eq!(metadata["visibleName"], "renamed");
    let content = crate::files::Content::from_file(&files[&format!("{doc}.content")]).unwrap();
    assert_eq!(content.as_document().unwrap().page_order().count(), 2);
    assert_eq!(library.unsent(), 2, "an archive sends nothing");
}

#[cfg(feature = "archive")]
#[tokio::test]
async fn an_archive_handed_out_in_pieces_is_the_archive_written_whole() {
    let cloud = FakeCloud::default();
    let doc = insert_notebook(&cloud, "notes", &[("p0", None), ("p1", None)]);
    let library = library(&cloud);
    synced(&library).await;
    let document = library.document(doc).unwrap();

    let whole = document.archive(Vec::new()).await.unwrap();
    let mut chunks = document.archive_chunks().await.unwrap();
    let mut pieces: Vec<bytes::Bytes> = Vec::new();
    while let Some(chunk) = chunks.next_chunk().await.unwrap() {
        pieces.push(chunk);
    }
    assert!(pieces.len() > 1, "a file at a time");
    assert_eq!(chunks.next_chunk().await.unwrap(), None);
    assert_eq!(pieces.concat(), whole);
    let files = crate::library::archive::read_back(&whole);
    assert!(files.contains_key(&format!("{doc}.content")));
    assert!(files.contains_key(&format!("{doc}.metadata")));
}

#[cfg(feature = "template")]
#[tokio::test]
async fn a_template_the_tablet_holds_draws_nothing_and_says_so() {
    use crate::files::template::{PageSize, PageTemplate};
    use crate::library::DrawingError;
    let cloud = FakeCloud::default();
    let library = library(&cloud);
    synced(&library).await;
    let size = PageSize::new(1404.0, 1872.0).unwrap();

    let tablet = PageTemplate::parse("P Grid").unwrap();
    assert!(matches!(
        library.template_drawing(&tablet, size).await,
        Err(DrawingError::OnTablet)
    ));
    let unheld = PageTemplate::parse(&format!("{}:p", id("gone"))).unwrap();
    assert!(matches!(
        library.template_drawing(&unheld, size).await,
        Err(DrawingError::NotHeld(gone)) if gone == id("gone")
    ));
    let paper = PageTemplate::parse("P Grid small").unwrap();
    assert!(library.template_drawing(&paper, size).await.is_ok());
}
