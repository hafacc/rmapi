//! document bodies the platform reads into its store and sends from it

use super::{library, synced};
use crate::fake::{FakeCloud, id};
use crate::library::BodyError;
use crate::platform::Store as _;
use std::assert_matches;

#[tokio::test]
async fn the_platform_reads_a_body_into_its_store() {
    let cloud = FakeCloud::default();
    cloud.insert_document(id("doc").text().as_str(), "a book", b"the pdf");
    let library = library(&cloud);
    synced(&library).await;
    let reads = cloud.traffic().blob_reads;

    let body = library.store_body(id("doc"), None).await.unwrap();
    assert_eq!(body.kind(), crate::entities::BodyKind::Pdf);
    assert_eq!(cloud.traffic().blob_reads, reads + 1);
    assert_eq!(
        library.store().get(body.sha256()).await.unwrap().unwrap(),
        "the pdf"
    );
    // held now, so neither a read nor a second download asks the account
    assert_eq!(library.body(id("doc"), None).await.unwrap().1, "the pdf");
    library.store_body(id("doc"), None).await.unwrap();
    assert_eq!(cloud.traffic().blob_reads, reads + 1);
}

#[tokio::test]
async fn a_body_read_that_is_not_what_was_asked_for_is_refused() {
    let cloud = FakeCloud::default();
    cloud.insert_document(id("doc").text().as_str(), "a book", b"the pdf");
    let library = library(&cloud);
    synced(&library).await;
    cloud.truncate_reads(1);
    assert_matches!(
        library.body(id("doc"), None).await,
        Err(BodyError::Account(crate::Error::Validation(_)))
    );
    let hash = library
        .tree()
        .get(id("doc"))
        .unwrap()
        .default_body()
        .unwrap()
        .hash;
    assert_eq!(library.store().has(&[hash]).await.unwrap(), [false]);
}

#[tokio::test]
async fn a_body_download_reports_its_bytes_as_they_arrive() {
    use crate::DownloadProgress;
    use crate::library::Handles as _;
    let cloud = FakeCloud::default();
    cloud.insert_document(id("doc").text().as_str(), "a book", b"the pdf!");
    let library = library(&cloud);
    synced(&library).await;
    let document = library.document(id("doc")).unwrap();

    let mut heard = Vec::new();
    document
        .store_body_with_progress(None, |progress| heard.push(progress))
        .await
        .unwrap();
    let progress = |received| DownloadProgress { received, size: 8 };
    assert_eq!(heard, [progress(4), progress(8)], "half, then the whole");

    heard.clear();
    document
        .store_body_with_progress(None, |progress| heard.push(progress))
        .await
        .unwrap();
    assert_eq!(
        heard,
        [progress(8)],
        "a body the store holds is whole at once"
    );
}

#[tokio::test]
async fn a_file_that_is_not_a_body_reports_once_it_is_stored() {
    use crate::files::{FileName, FileRole};
    use crate::library::Handles as _;
    let cloud = FakeCloud::default();
    cloud.insert_document(id("doc").text().as_str(), "a book", b"the pdf");
    let library = library(&cloud);
    synced(&library).await;
    let entry = library.entry(id("doc")).unwrap();
    let content = entry.file(&FileName::Role(FileRole::Content)).unwrap();

    let mut heard = Vec::new();
    content
        .store_with_progress(|progress| heard.push((progress.received, progress.size)))
        .await
        .unwrap();
    assert_eq!(heard, [(content.size(), content.size())]);
}

#[tokio::test]
async fn a_download_dropped_partway_stores_nothing() {
    use crate::library::Handles as _;
    let cloud = FakeCloud::default();
    cloud.insert_document(id("doc").text().as_str(), "a book", b"the pdf");
    let library = library(&cloud);
    synced(&library).await;
    let document = library.document(id("doc")).unwrap();
    let heard = std::cell::RefCell::new(Vec::new());
    {
        let mut download = std::pin::pin!(document.store_body_with_progress(None, |progress| {
            heard.borrow_mut().push(progress.received);
        }));
        // the fake reports half the body, then yields before it stores any of it
        for _ in 0..100 {
            let pending = std::future::poll_fn(|context| {
                std::task::Poll::Ready(download.as_mut().poll(context).is_pending())
            });
            assert!(pending.await);
            if !heard.borrow().is_empty() {
                break;
            }
        }
    }
    assert_eq!(*heard.borrow(), [3]);
    let body = document.body_file(None).unwrap();
    assert!(!body.is_stored().await.unwrap());
}
