//! tests that produce each error and reason of the library that no other test produced

use super::recovery::{MODEL, account, draw, open, tablet_page};
use super::{library, synced};
use crate::entities::{FileHash, PageId};
use crate::fake::FakeCloud;
use crate::files::page::{EditError, ReadError};
use crate::files::{ContentEditError, PagePosition};
use crate::library::Handles as _;
use crate::library::LibraryOptions;
use crate::library::tests::{reopen, save_new, save_now, saved_now, this_install};
use crate::library::{
    ConflictReason, ContentConflict, ContentError, CopyError, LoadError, LostReason, OpenPageError,
    PageError, SyncFailureKind,
};
use crate::platform::MemoryStore;
use crate::platform::SavedState;
use crate::test_support::insert_notebook;
use std::assert_matches;
use std::sync::Arc;

#[tokio::test]
async fn a_failed_sync_says_whether_the_session_the_server_or_the_account_was_at_fault() {
    let (cloud, _) = account();
    let library = library(&cloud);

    cloud.refuse_sessions(1);
    let refused = library
        .sync(&crate::library::SyncOptions::default())
        .await
        .unwrap_err();
    assert!(refused.is_unauthorized(), "{refused:?}");
    let failure = library.status().last_failure.unwrap();
    assert_eq!(failure.kind, SyncFailureKind::Unauthorized);
    assert!(!failure.is_transient());

    cloud.server_errors(1);
    let troubled = library
        .sync(&crate::library::SyncOptions::default())
        .await
        .unwrap_err();
    assert_eq!(troubled.status(), Some(503));
    let failure = library.status().last_failure.unwrap();
    assert_eq!(failure.kind, SyncFailureKind::Transient);
    assert!(failure.is_transient());

    cloud.set_root_index(b"5\n".to_vec());
    let unreadable = library
        .sync(&crate::library::SyncOptions::default())
        .await
        .unwrap_err();
    assert_matches!(
        unreadable,
        crate::library::SyncError::Account(crate::Error::Validation(_))
    );
    let failure = library.status().last_failure.unwrap();
    assert_eq!(failure.kind, SyncFailureKind::Other);
    assert!(!failure.is_transient());
}

#[tokio::test]
async fn edits_queued_with_a_delete_of_an_item_the_account_dropped_are_lost_as_purged() {
    let (cloud, doc) = account();
    let library = library(&cloud);
    synced(&library).await;

    let document = library.document(doc).unwrap();
    document.rename("ours").unwrap();
    document.trash().unwrap();
    document.purge().unwrap();
    cloud.remove_item(doc.text().as_str());
    let outcome = synced(&library).await;

    let lost = &outcome.report().lost_edits;
    assert!(!lost.is_empty(), "{outcome:?}");
    for edit in lost {
        assert_eq!(edit.reason(), LostReason::Purged, "{edit:?}");
        assert_eq!(edit.edit.id(), doc);
    }
    assert_eq!(outcome.report().recovered, []);
    assert_eq!(library.unsent(), 0);
}

/// a version 5 page with no layers
fn old_page() -> Vec<u8> {
    let mut bytes = format!("{:43}", "reMarkable .lines file, version=5").into_bytes();
    bytes.extend(0u32.to_le_bytes());
    bytes
}

#[tokio::test]
async fn a_page_of_an_old_version_is_read_and_is_not_opened_for_writing() {
    let cloud = FakeCloud::default();
    let doc = insert_notebook(&cloud, "notes", &[("p0", Some(old_page()))]);
    let library = library(&cloud);
    synced(&library).await;
    let document = library.document(doc).unwrap();
    let page = document.page(PageId::named("p0")).await.unwrap().unwrap();

    let read = page.read().await.unwrap().unwrap();
    assert!(read.legacy().is_some());
    assert_matches!(
        page.open(MODEL).await.map(drop),
        Err(OpenPageError::Copy(CopyError::NotEditable(
            ReadError::NotVersion6
        )))
    );
    let mut read = read;
    assert_matches!(
        read.edit_as(library.install()).map(drop),
        Err(EditError::ReadOnly)
    );
}

#[tokio::test]
async fn a_page_file_that_is_no_page_is_damaged_to_read_and_not_editable_to_open() {
    let cloud = FakeCloud::default();
    let garbage = b"not a page at all, however long it goes on for".to_vec();
    let hash = FileHash::of(&garbage);
    let doc = insert_notebook(&cloud, "notes", &[("p0", Some(garbage))]);
    let library = library(&cloud);
    synced(&library).await;
    let document = library.document(doc).unwrap();
    let page = document.page(PageId::named("p0")).await.unwrap().unwrap();

    assert_matches!(
        page.read().await,
        Err(PageError::Copy(CopyError::Damaged(named))) if named == hash
    );
    assert_matches!(
        page.open(MODEL).await.map(drop),
        Err(OpenPageError::Copy(CopyError::NotEditable(
            ReadError::NotVersion6
        )))
    );
}

#[tokio::test]
async fn a_page_added_where_no_index_fits_between_its_neighbors_is_refused() {
    let cloud = FakeCloud::default();
    let doc = insert_notebook(&cloud, "notes", &[("p0", None), ("p1", None)]);
    cloud.edit_content(doc.text().as_str(), |content| {
        content["cPages"]["pages"][0]["idx"]["value"] = serde_json::json!("b");
        content["cPages"]["pages"][1]["idx"]["value"] = serde_json::json!("ba");
    });
    let library = library(&cloud);
    synced(&library).await;
    let document = library.document(doc).unwrap();
    let first = document.page(PageId::named("p0")).await.unwrap().unwrap();

    let refused = first.add_page_after().await;
    assert_matches!(
        refused.map(drop),
        Err(ContentError::Edit(ContentEditError::NoRoom))
    );
    assert_eq!(library.unsent(), 0);
    assert_eq!(document.pages().await.unwrap().len(), 2);
    document.add_page(PagePosition::End).await.unwrap();
}

#[tokio::test]
async fn a_saved_page_edit_cut_short_is_refused_when_the_library_is_loaded() {
    let (cloud, doc) = account();
    let mut saved_state = SavedState::default();
    let library = reopen(
        &cloud,
        Arc::new(MemoryStore::new()),
        &saved_state,
        &LibraryOptions::default(),
        this_install(),
    );
    synced(&library).await;
    saved_state = saved_now(&library);
    let mut copy = open(&library, doc).await;
    draw(&mut copy);
    drop(copy);
    let mut records = saved_state.records().to_vec();
    for record in save_new(&library) {
        if record.first() == Some(&1) {
            records.push(record.slice(..record.len() / 2));
        } else {
            records.push(record);
        }
    }

    let loaded = super::load_from(&cloud, &SavedState::new(None, records));
    assert_matches!(
        loaded.map(drop).map_err(|failed| failed.into_parts().0),
        Err(LoadError::Malformed(_))
    );
}

#[tokio::test]
async fn a_content_the_account_turned_into_another_kind_keeps_the_local_edits_and_says_why() {
    let cloud = FakeCloud::default();
    let doc = insert_notebook(&cloud, "notes", &[("p0", Some(tablet_page()))]);
    let store = Arc::new(MemoryStore::new());
    let saved_state = SavedState::default();
    let library = reopen(
        &cloud,
        Arc::clone(&store),
        &saved_state,
        &LibraryOptions::default(),
        this_install(),
    );
    synced(&library).await;
    save_now(&library);
    let document = library.document(doc).unwrap();
    document.add_page(PagePosition::End).await.unwrap();
    save_now(&library);

    cloud.put_file(
        doc.text().as_str(),
        &format!("{doc}.content"),
        br#"{"templateVersion":"1.0.0"}"#.to_vec(),
        9_000,
    );
    let outcome = synced(&library).await;
    assert_matches!(
        outcome.report().conflicts.as_slice(),
        [crate::library::FileConflict {
            reason: ConflictReason::Content(ContentConflict::Kinds),
            ..
        }],
        "{outcome:?}"
    );
    assert_eq!(library.conflicts().len(), 1);
}

#[test]
fn a_conflict_hands_its_cause_out_through_source_rather_than_its_message() {
    use std::error::Error as _;
    let reason = ConflictReason::Content(ContentConflict::Kinds);
    assert_eq!(reason.to_string(), "the .content does not merge");
    let cause = reason
        .source()
        .and_then(|cause| cause.downcast_ref::<ContentConflict>());
    assert_eq!(cause, Some(&ContentConflict::Kinds));

    let unreadable = ConflictReason::Unreadable(CopyError::Damaged(FileHash::of(b"")));
    assert!(
        unreadable
            .source()
            .is_some_and(<dyn std::error::Error>::is::<CopyError>)
    );
    assert!(ConflictReason::Purged.source().is_none());
}
