//! what an app reads of a library without a type switch or a file name: pages, highlights,
//! templates, stored files, what a purge takes, and an archive

use super::{library, synced};
use crate::entities::{FileHash, ItemId, PageId, Parent};
use crate::fake::{FakeCloud, TestEnv, Unreachable, id};
use crate::files::{FileName, PagePosition};
use crate::library::Handles as _;
use crate::library::{HighlightSource, Library, LibraryOptions};
use crate::platform::{Blob, MemoryStore, Platform as _, SavedState, Store};
use crate::test_support::insert_notebook;
use bytes::Bytes;
use serde_json::json;
use std::collections::HashSet;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::time::Duration;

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

/// a notebook `notes` of 40 drawn pages and a pdf, in a library that has
/// synced without its pages
async fn an_unstored_notebook() -> (FakeCloud, Library<TestEnv<CountedStore>>, ItemId) {
    let cloud = FakeCloud::default();
    let labels: Vec<String> = (0..40).map(|at| format!("p{at}")).collect();
    let pages: Vec<(&str, Option<Vec<u8>>)> = labels
        .iter()
        .map(|label| (label.as_str(), Some(label.repeat(100).into_bytes())))
        .collect();
    let doc = insert_notebook(&cloud, "notes", &pages);
    cloud.put_file(
        doc.text().as_str(),
        &format!("{doc}.pdf"),
        vec![7; 50_000],
        2_000,
    );
    let library = super::reopen(
        &cloud,
        CountedStore::default(),
        &SavedState::default(),
        &LibraryOptions { fetch_pages: false },
        super::this_install(),
    );
    synced(&library).await;
    (cloud, library, doc)
}

/// a memory store that counts its `has` and `clear` calls
#[derive(Default)]
struct CountedStore {
    blobs: MemoryStore<Unreachable>,
    asked: AtomicUsize,
    cleared: AtomicUsize,
}

impl Store for CountedStore {
    type Error = Unreachable;

    async fn has(&self, hashes: &[FileHash]) -> Result<Vec<bool>, Unreachable> {
        self.asked.fetch_add(1, Ordering::SeqCst);
        self.blobs.has(hashes).await
    }

    async fn get(&self, hash: FileHash) -> Result<Option<Bytes>, Unreachable> {
        self.blobs.get(hash).await
    }

    async fn put(&self, blobs: &[Blob]) -> Result<(), Unreachable> {
        self.blobs.put(blobs).await
    }

    async fn retain(&self, keep: &HashSet<FileHash>) -> Result<(), Unreachable> {
        self.blobs.retain(keep).await
    }

    async fn clear(&self) -> Result<(), Unreachable> {
        self.cleared.fetch_add(1, Ordering::SeqCst);
        self.blobs.clear().await
    }
}

#[tokio::test]
async fn only_a_sign_out_clears_the_store_of_an_empty_account() {
    let cloud = FakeCloud::default();
    let library = super::reopen(
        &cloud,
        CountedStore::default(),
        &SavedState::default(),
        &LibraryOptions::default(),
        super::this_install(),
    );
    let store = std::sync::Arc::clone(library.client().platform().store());
    synced(&library).await;
    library.prune_store().await.unwrap();
    assert_eq!(store.cleared.load(Ordering::SeqCst), 0);
    library.sign_out().await.unwrap();
    assert_eq!(store.cleared.load(Ordering::SeqCst), 1);
}

#[tokio::test(start_paused = true)]
async fn an_entry_s_files_are_stored_together_with_their_progress_in_bytes() {
    let (cloud, library, doc) = an_unstored_notebook().await;
    let entry = library.entry(doc).unwrap();
    let first = entry.file(&FileName::Page(PageId::named("p0"))).unwrap();
    first.store().await.unwrap();
    let missing: u64 = entry
        .unstored_files()
        .await
        .unwrap()
        .map(|file| file.size())
        .sum();

    let round_trip = Duration::from_millis(80);
    cloud.pace(round_trip, round_trip);
    let start = tokio::time::Instant::now();
    let mut reports = Vec::new();
    entry
        .store_files_with_progress(|progress| reports.push((progress.received, progress.size)))
        .await
        .unwrap();
    assert!(
        start.elapsed() < round_trip * 5,
        "{:?} for 41 files",
        start.elapsed()
    );
    assert_eq!(reports.first(), Some(&(0, missing)));
    assert_eq!(reports.last(), Some(&(missing, missing)));
    assert!(reports.is_sorted());
    assert_eq!(entry.unstored_files().await.unwrap().len(), 0);

    let mut none = Vec::new();
    entry
        .store_files_with_progress(|progress| none.push((progress.received, progress.size)))
        .await
        .unwrap();
    assert_eq!(none, [(0, 0)], "every file was held");
}

#[tokio::test]
async fn an_older_handle_counts_the_files_it_was_handed_out_with() {
    let (cloud, library, doc) = an_unstored_notebook().await;
    let entry = library.entry(doc).unwrap();
    entry.store_files().await.unwrap();
    let size: u64 = entry.files().map(|file| file.size()).sum();
    let page = format!("{doc}/{}.rm", PageId::named("p0"));
    cloud.put_file(doc.text().as_str(), &page, vec![1; 9_000], 3_000);
    synced(&library).await;
    assert_eq!(entry.unstored_files().await.unwrap().len(), 0);
    assert_eq!(entry.local_size_bytes().await.unwrap(), size);
    let entry = library.entry(doc).unwrap();
    assert!(entry.unstored_files().await.unwrap().len() > 0);
}

#[tokio::test]
async fn the_files_not_stored_are_asked_for_a_batch_at_a_time() {
    let (_, library, doc) = an_unstored_notebook().await;
    let store = std::sync::Arc::clone(library.client().platform().store());
    let entry = library.entry(doc).unwrap();
    let files = entry.files().len();
    let batches = files.div_ceil(32);
    let size: u64 = entry.files().map(|file| file.size()).sum();

    store.asked.store(0, Ordering::SeqCst);
    let unstored: Vec<_> = library.unstored_files().await.unwrap().collect();
    assert_eq!(store.asked.swap(0, Ordering::SeqCst), batches);
    assert!(unstored.iter().all(|file| file.id == doc));
    let missing: u64 = unstored.iter().map(|file| file.size).sum();
    let by_entry: Vec<_> = entry
        .unstored_files()
        .await
        .unwrap()
        .map(|file| file.hash())
        .collect();
    assert_eq!(store.asked.swap(0, Ordering::SeqCst), batches);
    assert_eq!(
        unstored.iter().map(|file| file.hash).collect::<Vec<_>>(),
        by_entry
    );
    assert_eq!(entry.local_size_bytes().await.unwrap(), size - missing);
    assert_eq!(store.asked.load(Ordering::SeqCst), batches);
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
    let mut pieces: Vec<Bytes> = Vec::new();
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
