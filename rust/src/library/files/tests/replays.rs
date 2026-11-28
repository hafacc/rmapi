//! page list edits made one after another, each starting from what the last one made

use super::{account_content, insert_notebook, shown};
use crate::entities::PageId;
use crate::fake::FakeCloud;
use crate::files::edit::PageSlot;
use crate::library::Handles as _;
use crate::library::LibraryOptions;
use crate::library::tests::{library, synced};
use crate::library::tests::{reopen, saved_now, this_install};
use crate::platform::MemoryStore;
use crate::platform::SavedState;

#[tokio::test]
async fn a_long_run_of_page_edits_shows_what_a_restart_replays() {
    let cloud = FakeCloud::default();
    let doc = insert_notebook(&cloud, "notes", &[("p0", None), ("p1", None)]);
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

    let mut expected = vec![PageId::named("p0"), PageId::named("p1")];
    for round in 0..40usize {
        let at = round % expected.len();
        let added = library
            .document(doc)
            .unwrap()
            .page_of(expected[at])
            .add_page_after()
            .await
            .unwrap()
            .listed_id();
        expected.insert(at + 1, added);
        if round % 7 == 3 {
            library.delete_page(doc, expected.remove(0)).await.unwrap();
        }
        if round % 11 == 5 {
            let moved = expected.remove(0);
            library.move_page(doc, moved, PageSlot::End).await.unwrap();
            expected.push(moved);
        }
        assert_eq!(library.page_order(doc).await.unwrap(), expected);
    }
    let edited = library.content(doc).await.unwrap().unwrap();
    saved_state = saved_now(&library);
    drop(library);

    let reopened = reopen(
        &cloud,
        &blobs,
        &saved_state,
        &LibraryOptions::default(),
        this_install(),
    );
    assert_eq!(
        reopened.content(doc).await.unwrap().unwrap(),
        edited,
        "replayed from the anchor"
    );
    synced(&reopened).await;
    let landed = account_content(&cloud, &doc);
    let live: Vec<PageId> = shown(&landed)
        .into_iter()
        .filter(|page| expected.contains(page))
        .collect();
    assert_eq!(live, expected);
}

#[tokio::test]
async fn documents_with_the_same_content_each_show_their_own_edits() {
    let cloud = FakeCloud::default();
    let one = insert_notebook(&cloud, "one", &[("p0", None)]);
    let other = insert_notebook(&cloud, "other", &[("p0", None)]);
    let library = library(&cloud);
    synced(&library).await;

    let first = library
        .document(one)
        .unwrap()
        .add_page(crate::files::PagePosition::End)
        .await
        .unwrap()
        .listed_id();
    let second = library
        .document(other)
        .unwrap()
        .add_page(crate::files::PagePosition::End)
        .await
        .unwrap()
        .listed_id();
    let third = library
        .document(one)
        .unwrap()
        .add_page(crate::files::PagePosition::End)
        .await
        .unwrap()
        .listed_id();
    let start = PageId::named("p0");
    assert_eq!(
        library.page_order(one).await.unwrap(),
        [start, first, third]
    );
    assert_eq!(library.page_order(other).await.unwrap(), [start, second]);
}
