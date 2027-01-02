//! documents made offline and sent by a later sync

use super::{account_content, assert_sound, library, synced};
use crate::client::DocumentOptions;
use crate::entities::FileHash;
use crate::entities::{BodyKind, DocumentKind, ItemId, Parent};
use crate::entities::{DocumentBody, StoredBody};
use crate::fake::Unreachable;
use crate::fake::{FakeCloud, TestEnv, TestState, id, options};
use crate::library::Handles as _;
use crate::library::LibraryOptions;
use crate::library::Place as _;
use crate::library::tests::{compacted_now, reopen, saved_now, this_install};
use crate::library::{CreateError, Library, LostReason, SyncOutcome, SyncProgress};
use crate::platform::Platform;
use crate::platform::SavedState;
use crate::platform::{Blob, MemoryStore, Store};
use bytes::Bytes;
use std::assert_matches;
use std::collections::HashSet;
use std::sync::Arc;
use std::task::Poll;

/// create a document through the handle of the root or of `folder`, and return its id
async fn create<P: Platform>(
    library: &Library<P>,
    name: &str,
    body: DocumentBody<'_, P::Body>,
    folder: Option<ItemId>,
    options: &DocumentOptions<'_>,
) -> Result<ItemId, CreateError<P::Error>> {
    let document = match folder {
        None => library.root().create_document(name, body, options).await?,
        Some(folder) => {
            let folder = library.folder(folder).expect("the folder");
            folder.create_document(name, body, options).await?
        }
    };
    Ok(document.id())
}

fn settings() -> DocumentOptions<'static> {
    DocumentOptions {
        starred: true,
        margins: 50,
        line_height: Some(180),
        tags: &["to read"],
        ..DocumentOptions::default()
    }
}

#[tokio::test]
async fn a_body_sent_counts_its_bytes() {
    let cloud = FakeCloud::default();
    let library = library(&cloud);
    synced(&library).await;
    let body = Bytes::from_static(b"the epub");
    let options = DocumentOptions::default();
    let given = DocumentBody::Given {
        body: &body,
        kind: BodyKind::Epub,
    };
    create(&library, "a book", given, None, &options)
        .await
        .unwrap();

    let mut sending = Vec::new();
    library
        .sync_with_progress(&crate::library::SyncOptions::default(), |progress| {
            if let SyncProgress::Sending(progress) = progress {
                sending.push((progress.sent, progress.sent_bytes, progress.total_bytes));
            }
        })
        .await
        .unwrap();
    assert_eq!(sending.first(), Some(&(0, 0, 8)), "the body goes first");
    assert_eq!(sending.get(1), Some(&(1, 8, 8)));
    let (_, sent, total) = *sending.last().unwrap();
    assert_eq!(sent, total);
    assert!(total > 8, "then the write's own files");
}

#[tokio::test]
async fn a_document_made_offline_shows_at_once_and_lands_with_every_file() {
    let cloud = FakeCloud::default();
    cloud.insert_item(id("folder").text().as_str(), "books", Parent::Root);
    let library = library(&cloud);
    synced(&library).await;

    let before = cloud.traffic();
    let doc = create(
        &library,
        "a book",
        DocumentBody::Given {
            body: &Bytes::from_static(b"the epub"),
            kind: BodyKind::Epub,
        },
        Some(id("folder")),
        &settings(),
    )
    .await
    .unwrap();
    assert_eq!(cloud.traffic(), before, "made offline");
    let tree = library.tree();
    let item = tree.get(doc).unwrap();
    assert_eq!(item.name.value, "a book");
    assert_eq!(item.parent.value, Parent::Folder(id("folder")));
    assert!(item.starred.value);
    assert_eq!(item.document_kind, Some(DocumentKind::Epub));
    assert_eq!(item.body(BodyKind::Epub).unwrap().size, 8);
    assert_eq!(item.hash, None);
    assert_eq!(
        library.body(doc, None).await.unwrap().1,
        &b"the epub"[..],
        "from the store"
    );
    assert_eq!(
        library
            .content(doc)
            .await
            .unwrap()
            .unwrap()
            .as_document()
            .unwrap()
            .margins(),
        Some(50)
    );

    let mut sending = Vec::new();
    let outcome = library
        .sync_with_progress(&crate::library::SyncOptions::default(), |progress| {
            if let SyncProgress::Sending(progress) = progress {
                sending.push((progress.sent, progress.total));
            }
        })
        .await
        .unwrap();
    assert_matches!(outcome, SyncOutcome::Synced { .. });
    assert_eq!(sending.first(), Some(&(0, 1)), "the body goes first");
    assert_eq!(
        sending.last().map(|(sent, total)| sent == total),
        Some(true)
    );
    assert_sound(&cloud);

    let metadata = cloud.metadata(doc.text().as_str()).unwrap();
    assert_eq!(metadata.name(), "a book");
    assert_eq!(metadata.parent(), Parent::Folder(id("folder")));
    assert!(metadata.starred());
    assert_eq!(
        cloud
            .file(doc.text().as_str(), &format!("{doc}.epub"))
            .unwrap(),
        b"the epub"
    );
    assert_eq!(
        cloud
            .file(doc.text().as_str(), &format!("{doc}.pagedata"))
            .unwrap(),
        b"\n"
    );
    let content = account_content(&cloud, &doc)
        .as_document()
        .cloned()
        .unwrap();
    assert_eq!(content.file_type(), DocumentKind::Epub);
    assert_eq!(content.margins(), Some(50));
    assert_eq!(content.line_height(), Some(180));
    assert_eq!(
        content.tags().unwrap().names().collect::<Vec<_>>(),
        vec!["to read"],
        "as create_document builds it"
    );

    let item_ref = library.tree().item_ref(doc).expect("held at its new hash");
    assert_eq!(
        item_ref.hash(),
        cloud.entry(doc.text().as_str()).unwrap().hash
    );
    assert_eq!(library.unsent(), 0);
    let writes = cloud.traffic().root_writes;
    synced(&library).await;
    synced(&library).await;
    assert_eq!(cloud.traffic().root_writes, writes, "made once");
    let item = library.tree().get(doc).unwrap().clone();
    assert_eq!(item.name.value, "a book");
    assert!(item.body(BodyKind::Epub).is_some());
}

#[tokio::test]
async fn a_document_waits_out_a_failed_sync_and_a_lost_race() {
    let cloud = FakeCloud::default();
    let library = library(&cloud);
    synced(&library).await;
    let doc = create(
        &library,
        "a pdf",
        DocumentBody::Given {
            body: &Bytes::from_static(b"%PDF"),
            kind: BodyKind::Pdf,
        },
        None,
        &DocumentOptions::default(),
    )
    .await
    .unwrap();

    cloud.fail_requests(1);
    assert_matches!(
        library.sync(&crate::library::SyncOptions::default()).await,
        Err(crate::library::SyncError::Account(_))
    );
    assert!(cloud.metadata(doc.text().as_str()).is_none());
    assert_eq!(library.unsent(), 1, "still queued");
    assert!(library.status().last_failure.is_some());

    cloud.steal_races(1);
    let outcome = synced(&library).await;
    assert_matches!(outcome, SyncOutcome::Synced { retries: 1, .. });
    assert_eq!(
        cloud
            .named_items()
            .iter()
            .filter(|(id, ..)| id == doc.text().as_str())
            .count(),
        1
    );
    assert_sound(&cloud);
}

#[tokio::test]
async fn a_write_whose_answer_was_lost_does_not_make_the_document_twice() {
    let cloud = FakeCloud::default();
    let library = library(&cloud);
    synced(&library).await;
    let doc = create(
        &library,
        "a pdf",
        DocumentBody::Given {
            body: &Bytes::from_static(b"%PDF"),
            kind: BodyKind::Pdf,
        },
        None,
        &DocumentOptions::default(),
    )
    .await
    .unwrap();
    cloud.swallow_responses(1);
    synced(&library).await;
    synced(&library).await;
    assert_eq!(cloud.named_items().len(), 1);
    assert_eq!(library.tree().len(), 1);
    assert_eq!(library.unsent(), 0);
    assert!(library.tree().get(doc).unwrap().hash.is_some());
}

#[tokio::test]
async fn a_queued_document_survives_a_restart() {
    let cloud = FakeCloud::default();
    let blobs = MemoryStore::new();
    let mut saved_state = SavedState::default();
    {
        let library = reopen(
            &cloud,
            &blobs,
            &saved_state,
            &LibraryOptions::default(),
            this_install(),
        );
        synced(&library).await;
        create(
            &library,
            "kept",
            DocumentBody::Given {
                body: &Bytes::from_static(b"%PDF kept"),
                kind: BodyKind::Pdf,
            },
            None,
            &DocumentOptions::default(),
        )
        .await
        .unwrap();
        saved_state = saved_now(&library);
    }
    let reopened = reopen(
        &cloud,
        &blobs,
        &saved_state,
        &LibraryOptions::default(),
        this_install(),
    );
    assert_eq!(reopened.tree().len(), 1);
    synced(&reopened).await;
    let (id, name, _) = cloud.named_items().remove(0);
    assert_eq!(name, "kept");
    assert_eq!(cloud.file(&id, &format!("{id}.pdf")).unwrap(), b"%PDF kept");

    saved_state = compacted_now(&reopened);
    let compacted = reopen(
        &cloud,
        &blobs,
        &saved_state,
        &LibraryOptions::default(),
        this_install(),
    );
    synced(&compacted).await;
    assert_eq!(cloud.named_items().len(), 1);
}

#[tokio::test]
async fn a_setting_changed_before_the_first_sync_goes_with_the_document() {
    let cloud = FakeCloud::default();
    let library = library(&cloud);
    synced(&library).await;
    let doc = create(
        &library,
        "a pdf",
        DocumentBody::Given {
            body: &Bytes::from_static(b"%PDF"),
            kind: BodyKind::Pdf,
        },
        None,
        &DocumentOptions::default(),
    )
    .await
    .unwrap();
    library
        .set_content_field(doc, &crate::files::ContentField::TextScale(1.5))
        .await
        .unwrap();
    library.rename(doc, "renamed").unwrap();
    synced(&library).await;
    assert!(
        (account_content(&cloud, &doc)
            .as_document()
            .unwrap()
            .text_scale()
            - 1.5)
            .abs()
            < f64::EPSILON
    );
    assert_eq!(
        cloud.metadata(doc.text().as_str()).unwrap().name(),
        "renamed"
    );
    assert_eq!(library.unsent(), 0);
    assert_sound(&cloud);
}

#[tokio::test]
async fn a_body_the_platform_holds_is_sent_from_its_store() {
    let cloud = FakeCloud::default();
    let store = MemoryStore::new();
    let library = reopen(
        &cloud,
        &store,
        &SavedState::default(),
        &LibraryOptions::default(),
        this_install(),
    );
    synced(&library).await;

    let body = b"a large epub";
    let hash = FileHash::of(body);
    assert_matches!(
        create(
            &library,
            "x",
            DocumentBody::Stored(StoredBody::new(BodyKind::Epub, hash, 0)),
            None,
            &DocumentOptions::default()
        )
        .await,
        Err(CreateError::Unavailable(missing)) if missing == hash
    );
    store
        .put(&[Blob::new(hash, Bytes::from_static(body))])
        .await
        .unwrap();
    let doc = create(
        &library,
        "streamed",
        DocumentBody::Stored(StoredBody::new(BodyKind::Epub, hash, 0)),
        None,
        &DocumentOptions::default(),
    )
    .await
    .unwrap();
    synced(&library).await;
    assert_eq!(library.client().platform().uploads(), 1);
    assert_eq!(
        cloud
            .file(doc.text().as_str(), &format!("{doc}.epub"))
            .unwrap(),
        body
    );
    assert_sound(&cloud);

    // a stateless client reads it back
    let api = crate::fake::from_session(
        TestEnv::new(cloud.clone()),
        crate::fake::given_session(),
        &options(),
    );
    let item_ref = crate::ItemRef::assume_of(library.tree().item_ref(doc).unwrap());
    assert_eq!(
        api.body(item_ref, Some(BodyKind::Epub)).await.unwrap().1,
        &body[..]
    );
}

#[tokio::test]
async fn a_body_the_store_holds_something_else_for_is_never_sent() {
    let cloud = FakeCloud::default();
    let store = MemoryStore::new();
    let meant = FileHash::of(b"what was meant");
    let other = Bytes::from_static(b"what the store holds");
    store.put(&[Blob::new(meant, other.clone())]).await.unwrap();
    let library = reopen(
        &cloud,
        &store,
        &SavedState::default(),
        &LibraryOptions::default(),
        this_install(),
    );
    synced(&library).await;
    let wrong = DocumentBody::Stored(StoredBody::new(BodyKind::Pdf, meant, 0));
    assert_matches!(
        create(&library, "wrong", wrong, None, &DocumentOptions::default()).await,
        Err(CreateError::Unavailable(missing)) if missing == meant,
        "refused when it is made"
    );

    // the store changes under it before it is sent
    store
        .put(&[Blob::new(meant, Bytes::from_static(b"what was meant"))])
        .await
        .unwrap();
    let doc = create(&library, "wrong", wrong, None, &DocumentOptions::default())
        .await
        .unwrap();
    store.put(&[Blob::new(meant, other)]).await.unwrap();
    let outcome = synced(&library).await;
    assert!(
        matches!(
            outcome.report().lost_edits.as_slice(),
            [lost] if lost.reason() == LostReason::NoBody && lost.id() == doc
        ),
        "{outcome:?}"
    );
    assert_sound(&cloud);
    assert!(cloud.named_items().is_empty(), "nothing was written");
}

#[tokio::test]
async fn a_document_whose_body_the_store_lost_is_given_up_and_the_rest_is_sent() {
    let cloud = FakeCloud::default();
    cloud.insert_item(id("folder").text().as_str(), "books", Parent::Root);
    let store = MemoryStore::new();
    let library = reopen(
        &cloud,
        &store,
        &SavedState::default(),
        &LibraryOptions::default(),
        this_install(),
    );
    synced(&library).await;

    let body = b"%PDF soon gone";
    let doc = create(
        &library,
        "gone",
        DocumentBody::Given {
            body: &Bytes::from_static(body),
            kind: BodyKind::Pdf,
        },
        None,
        &DocumentOptions::default(),
    )
    .await
    .unwrap();
    library.rename(doc, "renamed").unwrap();
    library
        .set_content_field(doc, &crate::files::ContentField::TextScale(1.5))
        .await
        .unwrap();
    library.rename(id("folder"), "shelf").unwrap();
    store.lose(FileHash::of(body));

    let outcome = synced(&library).await;
    assert!(
        matches!(outcome, SyncOutcome::Synced { sent: 1, .. }),
        "{outcome:?}"
    );
    let report = outcome.report();
    assert_eq!(
        report.lost_edits.len(),
        2,
        "the create and the rename of it"
    );
    assert!(
        report
            .lost_edits
            .iter()
            .all(|lost| lost.reason() == LostReason::NoBody && lost.id() == doc)
    );
    assert_eq!(report.conflicts.len(), 1, "its .content edit is kept");
    assert!(library.tree().get(doc).is_none());
    assert_eq!(library.unsent(), 0);
    assert_eq!(
        cloud.named_items(),
        [(
            id("folder").text().as_str().to_owned(),
            "shelf".to_owned(),
            Parent::Root
        )]
    );
    assert_sound(&cloud);

    // the next sync has nothing left to stop for
    assert_matches!(synced(&library).await, SyncOutcome::UpToDate { .. });
}

#[tokio::test]
async fn a_sweep_while_a_document_is_being_made_keeps_its_body() {
    let cloud = FakeCloud::default();
    let stored = Arc::new(std::sync::atomic::AtomicBool::new(false));
    let library = reopen(
        &cloud,
        crate::test_support::SlowStore::new(Arc::clone(&stored), |_| true),
        &SavedState::default(),
        &LibraryOptions::default(),
        this_install(),
    );
    synced(&library).await;

    let sweep = async {
        while !stored.load(std::sync::atomic::Ordering::SeqCst) {
            tokio::task::yield_now().await;
        }
        library.prune_store().await
    };
    let options = DocumentOptions::default();
    let body = Bytes::from_static(b"%PDF swept?");
    let making = create(
        &library,
        "a pdf",
        DocumentBody::Given {
            body: &body,
            kind: BodyKind::Pdf,
        },
        None,
        &options,
    );
    let (doc, swept) = tokio::join!(making, sweep);
    swept.unwrap();
    let doc = doc.unwrap();
    assert_eq!(
        library.body(doc, None).await.unwrap().1,
        b"%PDF swept?".as_slice()
    );
    assert_matches!(synced(&library).await, SyncOutcome::Synced { sent: 1, .. });
    assert_eq!(cloud.named_items().len(), 1);
    assert_sound(&cloud);
}

#[tokio::test]
async fn a_kept_body_is_swept_once_its_document_is_deleted_unsent() {
    let cloud = FakeCloud::default();
    let store = MemoryStore::new();
    let library = reopen(
        &cloud,
        &store,
        &SavedState::default(),
        &LibraryOptions::default(),
        this_install(),
    );
    synced(&library).await;

    let body = Bytes::from_static(b"%PDF never sent");
    let hash = FileHash::of(&body);
    let doc = create(
        &library,
        "dropped",
        DocumentBody::Given {
            body: &body,
            kind: BodyKind::Pdf,
        },
        None,
        &DocumentOptions::default(),
    )
    .await
    .unwrap();
    library.prune_store().await.unwrap();
    assert_eq!(
        store.get_now(hash),
        Some(body),
        "kept while its document waits"
    );

    library.trash_item(doc).unwrap();
    library.purge(doc).unwrap();
    synced(&library).await;
    library.prune_store().await.unwrap();
    assert_eq!(store.get_now(hash), None);
    assert_eq!(library.client().platform().uploads(), 0);
    assert_eq!(cloud.named_items().len(), 0);
}

#[tokio::test]
async fn a_folder_and_a_document_made_in_the_trash_land_trashed() {
    let cloud = FakeCloud::default();
    let library = library(&cloud);
    synced(&library).await;

    let trash = library.trash();
    let folder = trash.create_folder("old notes").id();
    let body = DocumentBody::Given {
        body: &Bytes::from_static(b"%PDF-1.7 old"),
        kind: BodyKind::Pdf,
    };
    let document = trash
        .create_document("old paper", body, &DocumentOptions::default())
        .await
        .unwrap()
        .id();
    let mut shown: Vec<ItemId> = library.trash().children().map(|entry| entry.id()).collect();
    shown.sort();
    let mut made = vec![folder, document];
    made.sort();
    assert_eq!(shown, made, "the trash shows them at once");
    assert_eq!(library.root().children().count(), 0);

    synced(&library).await;
    let mut expected = vec![
        (folder.to_string(), "old notes".to_owned(), Parent::Trash),
        (document.to_string(), "old paper".to_owned(), Parent::Trash),
    ];
    expected.sort();
    assert_eq!(cloud.named_items(), expected);
    assert_sound(&cloud);
}

/// a store that says it holds every blob, as one whose files go missing under it does
#[derive(Debug, Default)]
struct ClaimsAll {
    blobs: MemoryStore<Unreachable>,
}

impl Store for ClaimsAll {
    type Error = Unreachable;

    fn has(&self, hashes: &[FileHash]) -> impl Future<Output = Result<Vec<bool>, Unreachable>> {
        std::future::ready(Ok(vec![true; hashes.len()]))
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
        self.blobs.clear().await
    }
}

#[tokio::test]
async fn a_body_the_platform_cannot_find_to_send_is_given_up_not_a_store_failure() {
    let cloud = FakeCloud::default();
    let library = reopen(
        &cloud,
        ClaimsAll::default(),
        &SavedState::default(),
        &LibraryOptions::default(),
        this_install(),
    );
    synced(&library).await;
    let body = b"%PDF said to be held";
    let doc = create(
        &library,
        "missing",
        DocumentBody::Given {
            body: &Bytes::from_static(body),
            kind: BodyKind::Pdf,
        },
        None,
        &DocumentOptions::default(),
    )
    .await
    .unwrap();
    library.store().blobs.lose(FileHash::of(body));

    let outcome = synced(&library).await;
    assert!(
        matches!(
            outcome.report().lost_edits.as_slice(),
            [lost] if lost.reason() == LostReason::NoBody && lost.id() == doc
        ),
        "{outcome:?}"
    );
    assert!(cloud.named_items().is_empty(), "nothing was written");
    assert_sound(&cloud);
}

/// a store whose writes wait until `held` is let go
#[derive(Debug, Default)]
struct HeldWrites {
    blobs: MemoryStore<Unreachable>,
    held: async_lock::Mutex<()>,
}

impl Store for HeldWrites {
    type Error = Unreachable;

    async fn has(&self, hashes: &[FileHash]) -> Result<Vec<bool>, Unreachable> {
        self.blobs.has(hashes).await
    }

    async fn get(&self, hash: FileHash) -> Result<Option<Bytes>, Unreachable> {
        self.blobs.get(hash).await
    }

    async fn put(&self, blobs: &[Blob]) -> Result<(), Unreachable> {
        let _turn = self.held.lock().await;
        self.blobs.put(blobs).await
    }

    async fn retain(&self, keep: &HashSet<FileHash>) -> Result<(), Unreachable> {
        self.blobs.retain(keep).await
    }

    async fn clear(&self) -> Result<(), Unreachable> {
        self.blobs.clear().await
    }
}

#[tokio::test]
async fn a_body_being_stored_holds_up_no_other_edit() {
    let cloud = FakeCloud::default();
    let library = reopen(
        &cloud,
        HeldWrites::default(),
        &SavedState::default(),
        &LibraryOptions::default(),
        this_install(),
    );
    synced(&library).await;
    let held = library.store().held.lock().await;
    let body = Bytes::from_static(b"a slow pdf");
    let settings = DocumentOptions::default();
    let mut creating = std::pin::pin!(create(
        &library,
        "slow",
        DocumentBody::Given {
            body: &body,
            kind: BodyKind::Pdf,
        },
        None,
        &settings,
    ));
    assert!(
        futures_util::FutureExt::now_or_never(creating.as_mut()).is_none(),
        "the body waits to be stored"
    );
    // `prune_store` takes the lock the create once held while it stored the body
    library.prune_store().await.unwrap();
    drop(held);
    let doc = creating.await.unwrap();
    let tree = library.tree();
    let stored = tree.get(doc).unwrap().body(BodyKind::Pdf).unwrap().hash;
    assert_eq!(stored, FileHash::of(&body));
    assert!(library.store().blobs.get_now(stored).is_some());
}

#[tokio::test]
async fn a_document_given_up_by_a_failed_sync_is_reported_after_a_restart() {
    let cloud = FakeCloud::default();
    cloud.insert_item(id("folder").text().as_str(), "books", Parent::Root);
    let store = MemoryStore::new();
    let restart = |saved: &SavedState| {
        reopen(
            &cloud,
            &store,
            saved,
            &LibraryOptions::default(),
            this_install(),
        )
    };
    let library = restart(&SavedState::default());
    synced(&library).await;
    let body = b"%PDF soon gone";
    let given = DocumentBody::Given {
        body: &Bytes::from_static(body),
        kind: BodyKind::Pdf,
    };
    let doc = create(&library, "gone", given, None, &DocumentOptions::default())
        .await
        .unwrap();
    library.rename(id("folder"), "shelf").unwrap();
    store.lose(FileHash::of(body));

    cloud.lose_root_write_answers(1);
    let failed = library.sync(&crate::library::SyncOptions::default()).await;
    assert!(failed.is_err(), "{failed:?}");
    let library = restart(&saved_now(&library));
    assert!(library.tree().get(doc).is_none());

    let outcome = synced(&library).await;
    let lost = &outcome.report().lost_edits;
    assert!(
        lost.iter().any(|lost| lost.id() == doc),
        "the document given up is never reported: {outcome:?}"
    );
}

#[tokio::test]
async fn a_document_given_up_by_a_sync_dropped_at_its_last_save_is_reported_by_the_next() {
    let cloud = FakeCloud::default();
    let store = MemoryStore::new();
    let client = crate::fake::from_session(
        TestEnv::with_store(cloud.clone(), &store).with_state(Arc::new(TestState::slow())),
        crate::fake::given_session(),
        &options(),
    );
    let library = Library::load(client, &LibraryOptions::default())
        .await
        .unwrap();
    synced(&library).await;
    let body = b"%PDF soon gone";
    let given = DocumentBody::Given {
        body: &Bytes::from_static(body),
        kind: BodyKind::Pdf,
    };
    let doc = create(&library, "gone", given, None, &DocumentOptions::default())
        .await
        .unwrap();
    library.root().create_folder("shelf");
    store.lose(FileHash::of(body));

    let sync_options = crate::library::SyncOptions::default();
    let mut sync = Box::pin(library.sync(&sync_options));
    std::future::poll_fn(|context| {
        let running = sync.as_mut().poll(context).is_pending();
        assert!(running, "the sync ends before it can be dropped");
        if library.unsent() == 0 {
            Poll::Ready(())
        } else {
            Poll::Pending
        }
    })
    .await;
    drop(sync);

    let outcome = synced(&library).await;
    let lost = &outcome.report().lost_edits;
    assert!(
        lost.iter().any(|lost| lost.id() == doc),
        "the document given up is never reported: {outcome:?}"
    );
}
