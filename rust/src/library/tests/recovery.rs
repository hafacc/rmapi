//! tests of what a library does after a failure partway through a sync or a page close

use super::{assert_sound, synced};
use crate::client::DocumentOptions;
use crate::entities::InstallId;
use crate::entities::{BodyKind, DocumentBody, ItemId, PageId, Parent};
use crate::error::Error;
use crate::fake::{FakeCloud, TestEnv, Unreachable, id};
use crate::files::page::{At, Color, DeviceModel, EncodedStroke, Page, Pen, PointBytes};
use crate::library::Handles as _;
use crate::library::Place as _;
use crate::library::tests::{reopen, save_now, saved_now, this_install};
use crate::library::{
    ConflictReason, EditableFile, FetchError, FileConflict, Library, LibraryOptions, LibraryRef,
    OpenPage,
};
use crate::platform::SavedState;
use crate::platform::{MemoryStore, Store};
use crate::test_support::{FaultyStore, insert_notebook};
use bytes::Bytes;
use std::assert_matches;
use std::sync::Arc;

pub(super) const MODEL: DeviceModel = DeviceModel::Rm110;

pub(super) type Tested<S> = Library<TestEnv<Arc<S>>>;

pub(super) fn page() -> PageId {
    PageId::named("p0")
}

/// `bytes` with one more stroke, drawn as `install`
pub(super) fn with_a_stroke(bytes: &[u8], install: InstallId) -> Vec<u8> {
    let mut page = Page::read(bytes).unwrap();
    let points = [0u8; 14];
    let line = EncodedStroke::new(
        Pen::Fineliner2,
        Color::Black,
        PointBytes::packed(&points).unwrap(),
    );
    page.edit_as(install)
        .unwrap()
        .drawing_layer()
        .unwrap()
        .add_stroke(At::End, &line)
        .unwrap();
    page.to_bytes()
}

pub(super) fn tablet() -> InstallId {
    InstallId::named("the tablet")
}

/// a page with one stroke a tablet drew
pub(super) fn tablet_page() -> Vec<u8> {
    with_a_stroke(&Page::blank(MODEL).to_bytes(), tablet())
}

pub(super) fn strokes(page: &Page) -> usize {
    page.layers().map(|layer| layer.strokes().count()).sum()
}

fn page_file(doc: &ItemId) -> String {
    format!("{doc}/{}.rm", page())
}

/// the number of strokes on the account's copy of the page
pub(super) fn account_strokes(cloud: &FakeCloud, doc: &ItemId) -> usize {
    let bytes = cloud.file(doc.text().as_str(), &page_file(doc)).unwrap();
    strokes(&Page::read(&bytes).unwrap())
}

/// the number of strokes on the page as the library shows it
pub(super) async fn shown_strokes<S: Store<Error = Unreachable>>(
    library: &Tested<S>,
    doc: ItemId,
) -> usize {
    let shown = library.page(doc, page()).await.unwrap();
    shown.as_ref().map_or(0, strokes)
}

/// add a stroke to the account's copy of the page, as the tablet
pub(super) fn tablet_draws(cloud: &FakeCloud, doc: &ItemId, at: u64) {
    let name = page_file(doc);
    let bytes = cloud.file(doc.text().as_str(), &name).unwrap();
    cloud.put_file(
        doc.text().as_str(),
        &name,
        with_a_stroke(&bytes, tablet()),
        at,
    );
}

pub(super) fn draw<R: LibraryRef>(open: &mut OpenPage<R>) {
    let points = [0u8; 14];
    let line = EncodedStroke::new(
        Pen::Fineliner2,
        Color::Black,
        PointBytes::packed(&points).unwrap(),
    );
    open.edit()
        .unwrap()
        .drawing_layer()
        .unwrap()
        .add_stroke(At::End, &line)
        .unwrap();
}

pub(super) async fn open<S: Store<Error = Unreachable>>(
    library: &Tested<S>,
    doc: ItemId,
) -> OpenPage<&Tested<S>> {
    let document = library.document(doc).unwrap();
    document
        .page(page())
        .await
        .unwrap()
        .unwrap()
        .open(MODEL)
        .await
        .unwrap()
}

/// an account with a notebook whose one page the tablet drew a stroke on, and a folder
pub(super) fn account() -> (FakeCloud, ItemId) {
    let cloud = FakeCloud::default();
    let doc = insert_notebook(&cloud, "notes", &[("p0", Some(tablet_page()))]);
    cloud.insert_item(id("folder").text().as_str(), "folder", Parent::Root);
    (cloud, doc)
}

/// the library, or after a `restart` one loaded from what the host saved of it
fn resumed<S: Store<Error = Unreachable>>(
    saved_state: &mut SavedState,
    cloud: &FakeCloud,
    store: &Arc<S>,
    library: Tested<S>,
    options: &LibraryOptions,
    restart: bool,
) -> Tested<S> {
    if restart {
        *saved_state = saved_now(&library);
        drop(library);
        reopen(
            cloud,
            Arc::clone(store),
            saved_state,
            options,
            this_install(),
        )
    } else {
        library
    }
}

/// save and sync twice over, since a page edit is sent only once it is saved
pub(super) async fn settle<S: Store<Error = Unreachable>>(
    saved_state: &mut SavedState,
    library: &Tested<S>,
) {
    for _ in 0..2 {
        *saved_state = saved_now(library);
        synced(library).await;
    }
    *saved_state = saved_now(library);
}

/// poll `future` once
async fn polled<T>(future: &mut std::pin::Pin<&mut impl Future<Output = T>>) -> std::task::Poll<T> {
    std::future::poll_fn(|context| std::task::Poll::Ready(future.as_mut().poll(context))).await
}

/// poll `future` to its end, and panic if it is still waiting after many polls
async fn finished<T>(future: impl Future<Output = T>) -> T {
    let mut future = std::pin::pin!(future);
    for _ in 0..1_000_000 {
        if let std::task::Poll::Ready(output) = polled(&mut future).await {
            return output;
        }
    }
    panic!("still waiting: something a dropped call held was never released");
}

#[tokio::test]
async fn a_first_sync_whose_store_refuses_writes_fails_and_the_next_takes_the_account_in() {
    for restart in [false, true] {
        let (cloud, doc) = account();
        let store = Arc::new(FaultyStore::default());
        let options = LibraryOptions::default();
        let mut saved_state = SavedState::default();
        let library = reopen(
            &cloud,
            Arc::clone(&store),
            &saved_state,
            &LibraryOptions::default(),
            this_install(),
        );

        store.fail_writes(true);
        let failed = library.sync(&crate::library::SyncOptions::default()).await;
        assert_matches!(
            failed,
            Err(crate::library::SyncError::Store(_)),
            "restart: {restart}"
        );
        store.fail_writes(false);

        let library = resumed(&mut saved_state, &cloud, &store, library, &options, restart);
        finished(synced(&library)).await;
        assert!(library.folder(id("folder")).is_some());
        assert_eq!(shown_strokes(&library, doc).await, 1, "restart: {restart}");
        assert_eq!(library.unsent(), 0);
    }
}

#[tokio::test]
async fn a_sync_whose_store_answers_short_fails_and_the_next_sends_the_document_made_here() {
    let (cloud, _doc) = account();
    let store = Arc::new(FaultyStore::default());
    let library = reopen(
        &cloud,
        Arc::clone(&store),
        &SavedState::default(),
        &LibraryOptions::default(),
        this_install(),
    );
    synced(&library).await;
    let made = library
        .root()
        .create_document(
            "made here",
            DocumentBody::Given {
                body: &Bytes::from_static(b"the pdf"),
                kind: BodyKind::Pdf,
            },
            &DocumentOptions::default(),
        )
        .await
        .unwrap();

    store.answer_short(true);
    let failed = library.sync(&crate::library::SyncOptions::default()).await;
    assert_matches!(
        failed,
        Err(crate::library::SyncError::Account(Error::Unanswered { .. }))
    );
    assert!(library.document(made.id()).is_some(), "not given up");
    store.answer_short(false);

    finished(synced(&library)).await;
    assert!(cloud.metadata(made.id().text().as_str()).is_some());
    assert_eq!(library.unsent(), 0);
    assert_eq!(library.kept_conflicts(), []);
}

#[tokio::test]
async fn a_sync_whose_store_refuses_writes_sends_a_drawn_page_once_the_store_is_back() {
    for restart in [false, true] {
        let (cloud, doc) = account();
        let store = Arc::new(FaultyStore::default());
        let options = LibraryOptions::default();
        let mut saved_state = SavedState::default();
        let library = reopen(
            &cloud,
            Arc::clone(&store),
            &saved_state,
            &LibraryOptions::default(),
            this_install(),
        );
        synced(&library).await;
        save_now(&library);

        let mut copy = open(&library, doc).await;
        draw(&mut copy);
        copy.close().await.unwrap();
        library.rename(id("folder"), "renamed").unwrap();
        saved_state = saved_now(&library);
        // the account's copy moved too, so the sync has a merge to store
        tablet_draws(&cloud, &doc, 5_000);

        store.fail_writes(true);
        let failed = library.sync(&crate::library::SyncOptions::default()).await;
        assert_matches!(
            failed,
            Err(crate::library::SyncError::Store(_)),
            "restart: {restart}"
        );
        assert_eq!(account_strokes(&cloud, &doc), 2, "nothing of ours was sent");
        store.fail_writes(false);

        let library = resumed(&mut saved_state, &cloud, &store, library, &options, restart);
        finished(settle(&mut saved_state, &library)).await;
        assert_eq!(account_strokes(&cloud, &doc), 3, "restart: {restart}");
        assert_eq!(shown_strokes(&library, doc).await, 3);
        assert_eq!(
            cloud.metadata(id("folder").text().as_str()).unwrap().name(),
            "renamed"
        );
        assert_eq!(library.unsent(), 0);
        assert_eq!(library.kept_conflicts(), []);
        assert_sound(&cloud);
    }
}

/// a library with a rename, a new folder and a drawn page to send, and an account ahead of it
async fn with_edits_to_send(
    saved_state: &mut SavedState,
    store: &Arc<MemoryStore<Unreachable>>,
) -> (FakeCloud, ItemId, Tested<MemoryStore<Unreachable>>) {
    let (cloud, doc) = account();
    let library = reopen(
        &cloud,
        Arc::clone(store),
        saved_state,
        &LibraryOptions::default(),
        this_install(),
    );
    synced(&library).await;
    *saved_state = saved_now(&library);
    let mut copy = open(&library, doc).await;
    draw(&mut copy);
    copy.close().await.unwrap();
    library.rename(id("folder"), "renamed").unwrap();
    library.root().create_folder("made here");
    *saved_state = saved_now(&library);
    tablet_draws(&cloud, &doc, 5_000);
    (cloud, doc, library)
}

#[tokio::test]
async fn a_sync_dropped_at_any_point_and_run_again_sends_each_edit_once() {
    for restart in [false, true] {
        let mut polls = 0;
        loop {
            polls += 1;
            let store = Arc::new(MemoryStore::new());
            let mut saved_state = SavedState::default();
            let (cloud, doc, library) = with_edits_to_send(&mut saved_state, &store).await;

            let ended = {
                let options = crate::library::SyncOptions::default();
                let mut pass = std::pin::pin!(library.sync(&options));
                let mut ended = false;
                for _ in 0..polls {
                    if polled(&mut pass).await.is_ready() {
                        ended = true;
                        break;
                    }
                }
                ended
            };

            let options = LibraryOptions::default();
            let library = resumed(&mut saved_state, &cloud, &store, library, &options, restart);
            finished(settle(&mut saved_state, &library)).await;
            let said = format!("dropped after {polls} polls, restart: {restart}");
            assert_eq!(account_strokes(&cloud, &doc), 3, "{said}");
            assert_eq!(shown_strokes(&library, doc).await, 3, "{said}");
            let names: Vec<String> = cloud
                .named_items()
                .into_iter()
                .map(|(_, name, _)| name)
                .collect();
            assert_eq!(
                names.iter().filter(|name| *name == "made here").count(),
                1,
                "{said}: {names:?}"
            );
            assert!(names.iter().any(|name| name == "renamed"), "{said}");
            assert_eq!(library.unsent(), 0, "{said}");
            assert_eq!(library.kept_conflicts(), [], "{said}");
            assert_sound(&cloud);
            if ended {
                break;
            }
        }
        assert!(polls > 10, "a pass was cut at only {polls} points");
    }
}

#[tokio::test]
async fn a_close_the_store_refuses_fails_and_its_strokes_are_sent_once_the_store_is_back() {
    for restart in [false, true] {
        let (cloud, doc) = account();
        let store = Arc::new(FaultyStore::default());
        let options = LibraryOptions::default();
        let mut saved_state = SavedState::default();
        let library = reopen(
            &cloud,
            Arc::clone(&store),
            &saved_state,
            &LibraryOptions::default(),
            this_install(),
        );
        synced(&library).await;
        saved_state = saved_now(&library);

        let mut copy = open(&library, doc).await;
        draw(&mut copy);
        store.fail_writes(true);
        let failed = copy.close().await;
        assert_matches!(failed, Err(FetchError::Store(_)), "restart: {restart}");
        store.fail_writes(false);

        let library = resumed(&mut saved_state, &cloud, &store, library, &options, restart);
        assert_eq!(
            shown_strokes(&library, doc).await,
            2,
            "the stroke is on the page the library shows, restart: {restart}"
        );
        let again = open(&library, doc).await;
        assert_eq!(strokes(&again), 2, "and the document can be opened");
        again.close().await.unwrap();
        finished(settle(&mut saved_state, &library)).await;
        assert_eq!(account_strokes(&cloud, &doc), 2, "restart: {restart}");
        assert_eq!(library.unsent(), 0);
        assert_eq!(library.kept_conflicts(), []);
        assert_sound(&cloud);
    }
}

/// a library with a page open and drawn on, whose account copy changed and is not fetched
async fn open_with_the_account_ahead<'library>(
    cloud: &FakeCloud,
    doc: ItemId,
    library: &'library Tested<MemoryStore<Unreachable>>,
) -> OpenPage<&'library Tested<MemoryStore<Unreachable>>> {
    let mut copy = open(library, doc).await;
    draw(&mut copy);
    tablet_draws(cloud, &doc, 5_000);
    synced(library).await;
    copy
}

#[tokio::test]
async fn a_close_the_account_does_not_answer_fails_and_its_strokes_are_sent_later() {
    for restart in [false, true] {
        let (cloud, doc) = account();
        let store = Arc::new(MemoryStore::new());
        let options = LibraryOptions { fetch_pages: false };
        let mut saved_state = SavedState::default();
        let library = reopen(
            &cloud,
            Arc::clone(&store),
            &saved_state,
            &options,
            this_install(),
        );
        synced(&library).await;
        saved_state = saved_now(&library);

        let copy = open_with_the_account_ahead(&cloud, doc, &library).await;
        cloud.fail_requests(1);
        let failed = copy.close().await;
        assert_matches!(failed, Err(FetchError::Account(_)), "restart: {restart}");

        let library = resumed(&mut saved_state, &cloud, &store, library, &options, restart);
        assert_eq!(shown_strokes(&library, doc).await, 3, "restart: {restart}");
        finished(settle(&mut saved_state, &library)).await;
        assert_eq!(account_strokes(&cloud, &doc), 3, "restart: {restart}");
        assert_eq!(library.unsent(), 0);
        assert_eq!(library.kept_conflicts(), []);
        assert_sound(&cloud);
    }
}

#[tokio::test]
async fn a_close_dropped_while_it_waits_on_the_account_is_finished_by_the_next_sync() {
    for restart in [false, true] {
        let (cloud, doc) = account();
        let store = Arc::new(MemoryStore::new());
        let options = LibraryOptions { fetch_pages: false };
        let mut saved_state = SavedState::default();
        let library = reopen(
            &cloud,
            Arc::clone(&store),
            &saved_state,
            &options,
            this_install(),
        );
        synced(&library).await;
        saved_state = saved_now(&library);

        let copy = open_with_the_account_ahead(&cloud, doc, &library).await;
        let reads = cloud.traffic().blob_reads;
        {
            let mut closing = std::pin::pin!(copy.close());
            while cloud.traffic().blob_reads == reads {
                assert!(
                    polled(&mut closing).await.is_pending(),
                    "the close ended without reading the account's copy"
                );
            }
        }

        let library = resumed(&mut saved_state, &cloud, &store, library, &options, restart);
        finished(settle(&mut saved_state, &library)).await;
        assert_eq!(account_strokes(&cloud, &doc), 3, "restart: {restart}");
        assert_eq!(shown_strokes(&library, doc).await, 3);
        assert_eq!(library.unsent(), 0);
        assert_eq!(library.kept_conflicts(), []);
        assert_sound(&cloud);
    }
}

#[tokio::test]
async fn closing_a_page_the_document_stopped_listing_keeps_the_copy_and_says_why() {
    for restart in [false, true] {
        let cloud = FakeCloud::default();
        let pages = [("p0", Some(tablet_page())), ("p1", None)];
        let doc = insert_notebook(&cloud, "notes", &pages);
        let store = Arc::new(MemoryStore::new());
        let options = LibraryOptions::default();
        let mut saved_state = SavedState::default();
        let library = reopen(
            &cloud,
            Arc::clone(&store),
            &saved_state,
            &LibraryOptions::default(),
            this_install(),
        );
        synced(&library).await;
        saved_state = saved_now(&library);

        let mut copy = open(&library, doc).await;
        draw(&mut copy);
        let drawn = copy.to_bytes();
        // the tablet deletes the page while it is open here
        cloud.edit_content(doc.text().as_str(), |content| {
            content["cPages"]["pages"][0]["deleted"] =
                serde_json::json!({"timestamp": "1:9", "value": 1});
            content["pageCount"] = serde_json::json!(1);
        });
        synced(&library).await;
        copy.close().await.unwrap();

        assert_matches!(
            library.kept_conflicts().as_slice(),
            [FileConflict { reason: ConflictReason::PageDeleted, file: EditableFile::Page(kept), .. }]
                if *kept == page(),
            "restart: {restart}"
        );
        let outcome = synced(&library).await;
        assert_matches!(
            outcome.report().conflicts.as_slice(),
            [FileConflict {
                reason: ConflictReason::PageDeleted,
                file: EditableFile::Page(reported),
                ..
            }] if *reported == page(),
            "restart: {restart}"
        );
        assert_eq!(synced(&library).await.report().conflicts, [], "said once");

        let library = resumed(&mut saved_state, &cloud, &store, library, &options, restart);
        let conflicts: Vec<_> = library.conflicts().collect();
        assert_eq!(conflicts.len(), 1, "restart: {restart}");
        assert_eq!(conflicts[0].file().id, doc);
        assert_eq!(conflicts[0].bytes().await.unwrap(), drawn);
        finished(settle(&mut saved_state, &library)).await;
        assert_eq!(library.unsent(), 0, "a kept copy is not waited for");
        assert_eq!(account_strokes(&cloud, &doc), 1, "and is not sent");
        assert_sound(&cloud);

        let conflict = library.conflicts().next().unwrap();
        assert!(conflict.discard());
        assert_eq!(library.conflicts().len(), 0);
    }
}

#[tokio::test]
async fn a_document_whose_body_the_store_refuses_is_not_made_and_is_made_once_it_is_back() {
    let (cloud, _) = account();
    let store = Arc::new(FaultyStore::default());
    let mut saved_state = SavedState::default();
    let library = reopen(
        &cloud,
        Arc::clone(&store),
        &saved_state,
        &LibraryOptions::default(),
        this_install(),
    );
    synced(&library).await;
    let body = Bytes::from_static(b"%PDF");
    let options = DocumentOptions::default();
    let pdf = DocumentBody::Given {
        body: &body,
        kind: BodyKind::Pdf,
    };

    store.fail_writes(true);
    let failed = library
        .root()
        .create_document("a book", pdf, &options)
        .await;
    assert_matches!(failed.map(drop), Err(crate::library::CreateError::Store(_)));
    assert_eq!(library.unsent(), 0, "nothing was queued");
    assert_eq!(library.entries().iter().count(), 2);

    store.fail_writes(false);
    library
        .root()
        .create_document("a book", pdf, &options)
        .await
        .unwrap();
    settle(&mut saved_state, &library).await;
    let books = cloud
        .named_items()
        .into_iter()
        .filter(|(_, name, _)| name == "a book");
    assert_eq!(books.count(), 1);
    assert_sound(&cloud);
}

#[tokio::test]
async fn a_body_the_store_cannot_read_at_a_sync_is_the_stores_failure() {
    let (cloud, _) = account();
    let store = Arc::new(FaultyStore::default());
    let library = reopen(
        &cloud,
        Arc::clone(&store),
        &SavedState::default(),
        &LibraryOptions::default(),
        this_install(),
    );
    synced(&library).await;
    let body = Bytes::from_static(b"%PDF");
    let pdf = DocumentBody::Given {
        body: &body,
        kind: BodyKind::Pdf,
    };
    library
        .root()
        .create_document("a book", pdf, &DocumentOptions::default())
        .await
        .unwrap();

    store.fail_gets(true);
    let failed = library.sync(&crate::library::SyncOptions::default()).await;
    assert_matches!(failed, Err(crate::library::SyncError::Store(_)));
    assert_eq!(library.unsent(), 1, "the create is still queued");
}

#[tokio::test]
async fn signing_out_of_a_store_that_fails_says_so_and_the_next_library_deletes_what_is_left() {
    let (cloud, _) = account();
    let store = Arc::new(FaultyStore::default());
    let library = reopen(
        &cloud,
        Arc::clone(&store),
        &SavedState::default(),
        &LibraryOptions::default(),
        this_install(),
    );
    synced(&library).await;
    assert!(!store.blobs.is_empty());

    store.fail_writes(true);
    assert_matches!(library.sign_out().await, Err(_));
    assert!(!store.blobs.is_empty(), "the blobs are still there");

    store.fail_writes(false);
    let another_account = FakeCloud::default();
    let next = reopen(
        &another_account,
        Arc::clone(&store),
        &SavedState::default(),
        &LibraryOptions::default(),
        this_install(),
    );
    next.prune_store().await.unwrap();
    assert!(
        !store.blobs.is_empty(),
        "a library that has not synced does not know what to keep"
    );
    synced(&next).await;
    next.prune_store().await.unwrap();
    assert!(store.blobs.is_empty());
}

#[tokio::test]
async fn signing_out_sends_nothing_that_was_queued() {
    let (cloud, doc) = account();
    let store = Arc::new(MemoryStore::new());
    let library = reopen(
        &cloud,
        Arc::clone(&store),
        &SavedState::default(),
        &LibraryOptions::default(),
        this_install(),
    );
    synced(&library).await;
    library.rename(id("folder"), "renamed").unwrap();
    let mut copy = open(&library, doc).await;
    draw(&mut copy);
    copy.close().await.unwrap();
    let before = cloud.traffic();

    library.sign_out().await.unwrap();
    assert_eq!(cloud.traffic(), before, "signing out makes no request");
    assert_eq!(
        cloud.metadata(id("folder").text().as_str()).unwrap().name(),
        "folder"
    );
    assert_eq!(account_strokes(&cloud, &doc), 1);
    assert!(store.is_empty());

    // the saved state is the host's to delete: without it the next library starts empty
    let next = reopen(
        &cloud,
        Arc::clone(&store),
        &SavedState::default(),
        &LibraryOptions::default(),
        this_install(),
    );
    assert_eq!(next.unsent(), 0);
    assert_eq!(next.entries().iter().count(), 0);
}
