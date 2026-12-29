//! edits to an item another device deleted, which put it back

use super::{assert_sound, library, synced};
use crate::entities::{FileHash, Parent};
use crate::fake::{FakeCloud, id};
use crate::library::Handles as _;
use crate::library::LibraryOptions;
use crate::library::Place as _;
use crate::library::Top;
use crate::library::tests::{reopen, saved_now, this_install};
use crate::library::{LostReason, RestoreError, SyncOutcome};
use crate::platform::MemoryStore;
use crate::platform::SavedState;
use std::assert_matches;

/// the number of times the account's root index lists `label`
fn listed(cloud: &FakeCloud, label: &str) -> usize {
    let wanted = id(label).text().as_str().to_owned();
    cloud
        .named_items()
        .into_iter()
        .filter(|(listed, _, _)| *listed == wanted)
        .count()
}

/// put a pdf document in the account, inside `parent`
fn insert_document(cloud: &FakeCloud, label: &str, parent: Parent) -> FileHash {
    let doc = id(label);
    let body = format!("{label} pdf bytes");
    cloud.insert_document(doc.text().as_str(), label, body.as_bytes());
    if parent != Parent::Root {
        cloud.edit_metadata(doc.text().as_str(), |metadata| metadata.parent = parent);
    }
    FileHash::of(body.as_bytes())
}

#[tokio::test]
async fn a_rename_of_a_document_deleted_elsewhere_puts_it_back() {
    let cloud = FakeCloud::default();
    insert_document(&cloud, "doc", Parent::Root);
    let library = library(&cloud);
    synced(&library).await;

    library.rename(id("doc"), "ours").unwrap();
    cloud.remove_item(id("doc").text().as_str());
    let outcome = synced(&library).await;

    assert_eq!(outcome.report().recovered, vec![id("doc")]);
    assert!(
        outcome.report().lost_edits.is_empty(),
        "{:?}",
        outcome.report()
    );
    assert_eq!(library.unsent(), 0);
    let metadata = cloud.metadata(id("doc").text().as_str()).unwrap();
    assert_eq!(metadata.name(), "ours");
    assert_eq!(metadata.parent(), Parent::Root);
    assert_ne!(metadata.deleted(), Some(true));
    assert_eq!(library.tree().get(id("doc")).unwrap().name.value, "ours");
    assert_sound(&cloud);

    // the account holds what this device shows, so nothing more is sent
    let writes = cloud.traffic().root_writes;
    synced(&library).await;
    assert_eq!(cloud.traffic().root_writes, writes);
}

#[tokio::test]
async fn a_pin_or_a_move_puts_it_back_too() {
    let cloud = FakeCloud::default();
    insert_document(&cloud, "pinned", Parent::Root);
    insert_document(&cloud, "moved", Parent::Root);
    cloud.insert_item(id("folder").text().as_str(), "folder", Parent::Root);
    let library = library(&cloud);
    synced(&library).await;

    library.star(id("pinned"), true).unwrap();
    library
        .move_to(id("moved"), Parent::Folder(id("folder")))
        .unwrap();
    cloud.remove_item(id("pinned").text().as_str());
    cloud.remove_item(id("moved").text().as_str());
    let outcome = synced(&library).await;

    let mut restored = outcome.report().recovered.clone();
    restored.sort();
    let mut expected = vec![id("pinned"), id("moved")];
    expected.sort();
    assert_eq!(restored, expected);
    assert!(
        cloud
            .metadata(id("pinned").text().as_str())
            .unwrap()
            .starred()
    );
    assert_eq!(
        cloud
            .metadata(id("moved").text().as_str())
            .unwrap()
            .parent(),
        Parent::Folder(id("folder"))
    );
    assert_sound(&cloud);
}

#[tokio::test]
async fn a_document_deleted_from_the_trash_comes_back_in_the_trash() {
    let cloud = FakeCloud::default();
    insert_document(&cloud, "doc", Parent::Trash);
    let library = library(&cloud);
    synced(&library).await;

    library.rename(id("doc"), "ours").unwrap();
    cloud.remove_item(id("doc").text().as_str());
    let outcome = synced(&library).await;

    assert_eq!(outcome.report().recovered, vec![id("doc")]);
    let metadata = cloud.metadata(id("doc").text().as_str()).unwrap();
    assert_eq!(metadata.parent(), Parent::Trash);
    assert_eq!(metadata.name(), "ours");
    assert_sound(&cloud);
}

#[tokio::test]
async fn an_item_marked_deleted_but_still_listed_is_put_back_in_place() {
    let cloud = FakeCloud::default();
    cloud.insert_item(id("folder").text().as_str(), "folder", Parent::Root);
    insert_document(&cloud, "doc", Parent::Folder(id("folder")));
    let library = library(&cloud);
    synced(&library).await;

    library.rename(id("doc"), "ours").unwrap();
    cloud.mark_deleted(id("doc").text().as_str());
    let outcome = synced(&library).await;

    assert_eq!(outcome.report().recovered, vec![id("doc")]);
    assert_eq!(listed(&cloud, "doc"), 1, "one line, not a second");
    let metadata = cloud.metadata(id("doc").text().as_str()).unwrap();
    assert_ne!(metadata.deleted(), Some(true));
    assert_eq!(metadata.parent(), Parent::Folder(id("folder")));
    assert_eq!(metadata.name(), "ours");
    assert_sound(&cloud);
}

#[tokio::test]
async fn a_file_the_account_lost_that_the_store_holds_is_sent_again() {
    let cloud = FakeCloud::default();
    let body = insert_document(&cloud, "doc", Parent::Root);
    let library = library(&cloud);
    synced(&library).await;
    library.store_body(id("doc"), None).await.unwrap();

    library.rename(id("doc"), "ours").unwrap();
    cloud.remove_item(id("doc").text().as_str());
    cloud.drop_blob(body);
    let outcome = synced(&library).await;

    assert_eq!(outcome.report().recovered, vec![id("doc")]);
    let sent = cloud
        .file(id("doc").text().as_str(), &format!("{}.pdf", id("doc")))
        .expect("the body is in the account again");
    assert_eq!(FileHash::of(&sent), body);
    assert_sound(&cloud);
}

#[tokio::test]
async fn a_file_lost_from_the_account_and_the_store_gives_the_restore_up() {
    let cloud = FakeCloud::default();
    let body = insert_document(&cloud, "doc", Parent::Root);
    insert_document(&cloud, "other", Parent::Root);
    let library = library(&cloud);
    synced(&library).await;

    library.rename(id("doc"), "ours").unwrap();
    library.rename(id("other"), "renamed").unwrap();
    cloud.remove_item(id("doc").text().as_str());
    cloud.drop_blob(body);
    let outcome = synced(&library).await;

    assert_matches!(outcome, SyncOutcome::Synced { .. }, "{outcome:?}");
    assert_eq!(outcome.report().recovered, []);
    let causes: Vec<LostReason> = outcome
        .report()
        .lost_edits
        .iter()
        .map(super::super::LostEdit::reason)
        .collect();
    assert_eq!(causes, vec![LostReason::Unrecoverable]);
    assert_eq!(listed(&cloud, "doc"), 0);
    assert!(library.tree().get(id("doc")).is_none());
    assert_eq!(
        cloud.metadata(id("other").text().as_str()).unwrap().name(),
        "renamed",
        "the rest of the queue still goes"
    );
    assert_eq!(library.unsent(), 0);
    assert_sound(&cloud);
}

#[tokio::test]
async fn an_edit_inside_a_deleted_folder_brings_back_only_the_item() {
    let cloud = FakeCloud::default();
    cloud.insert_item(id("folder").text().as_str(), "folder", Parent::Root);
    insert_document(&cloud, "doc", Parent::Folder(id("folder")));
    insert_document(&cloud, "untouched", Parent::Folder(id("folder")));
    let library = library(&cloud);
    synced(&library).await;

    library.rename(id("doc"), "ours").unwrap();
    for label in ["folder", "doc", "untouched"] {
        cloud.remove_item(id(label).text().as_str());
    }
    let outcome = synced(&library).await;

    assert_eq!(outcome.report().recovered, vec![id("doc")]);
    assert_eq!(listed(&cloud, "folder"), 0);
    assert_eq!(listed(&cloud, "untouched"), 0, "nothing edited it");
    assert_eq!(
        cloud.metadata(id("doc").text().as_str()).unwrap().parent(),
        Parent::Folder(id("folder"))
    );
    let tree = library.tree();
    assert!(!tree.in_root(id("doc")) && tree.stray(id("doc")));
}

#[tokio::test]
async fn two_installs_editing_a_deleted_document_put_back_one_copy() {
    let cloud = FakeCloud::default();
    insert_document(&cloud, "doc", Parent::Root);
    let first = library(&cloud);
    let second = library(&cloud);
    synced(&first).await;
    synced(&second).await;

    first.rename(id("doc"), "first").unwrap();
    second.star(id("doc"), true).unwrap();
    cloud.remove_item(id("doc").text().as_str());
    let one = synced(&first).await;
    let other = synced(&second).await;

    assert_eq!(one.report().recovered, vec![id("doc")]);
    assert!(other.report().recovered.is_empty(), "already back");
    assert_eq!(listed(&cloud, "doc"), 1);
    let metadata = cloud.metadata(id("doc").text().as_str()).unwrap();
    assert_eq!(metadata.name(), "first");
    assert!(metadata.starred());
    synced(&first).await;
    synced(&second).await;
    for install in [&first, &second] {
        let tree = install.tree();
        let shown = tree.get(id("doc")).unwrap();
        assert_eq!(shown.name.value, "first");
        assert!(shown.starred.value);
    }
    assert_sound(&cloud);
}

#[tokio::test]
async fn two_installs_racing_to_put_back_one_document_write_one_copy() {
    let cloud = FakeCloud::default();
    insert_document(&cloud, "doc", Parent::Root);
    let first = library(&cloud);
    let second = library(&cloud);
    synced(&first).await;
    synced(&second).await;

    first.rename(id("doc"), "first").unwrap();
    second.rename(id("doc"), "second").unwrap();
    cloud.remove_item(id("doc").text().as_str());
    // the second reads the account without the document, then loses its write to the first
    let (one, other) = futures_util::future::join(synced(&second), synced(&first)).await;
    let retries = |outcome: &SyncOutcome| match outcome {
        SyncOutcome::Synced { retries, .. } | SyncOutcome::Contended { retries, .. } => *retries,
        SyncOutcome::UpToDate { .. } => 0,
    };
    assert_eq!(retries(&one) + retries(&other), 1, "{one:?} {other:?}");
    assert_eq!(
        one.report().recovered.len() + other.report().recovered.len(),
        1,
        "one of them puts it back, and the other's rename lands on it"
    );
    assert_eq!(listed(&cloud, "doc"), 1);
    synced(&first).await;
    synced(&second).await;
    assert_eq!(listed(&cloud, "doc"), 1);
    assert_eq!(
        first.tree().get(id("doc")).unwrap().name.value,
        second.tree().get(id("doc")).unwrap().name.value
    );
    assert_eq!(first.unsent() + second.unsent(), 0);
    assert_sound(&cloud);
}

#[tokio::test]
async fn a_restore_that_loses_its_race_is_sent_again() {
    let cloud = FakeCloud::default();
    insert_document(&cloud, "doc", Parent::Root);
    let library = library(&cloud);
    synced(&library).await;

    library.rename(id("doc"), "ours").unwrap();
    cloud.remove_item(id("doc").text().as_str());
    cloud.steal_races(1);
    let outcome = synced(&library).await;

    assert!(
        matches!(outcome, SyncOutcome::Synced { retries: 1, .. }),
        "{outcome:?}"
    );
    assert_eq!(outcome.report().recovered, vec![id("doc")]);
    assert_eq!(listed(&cloud, "doc"), 1);
    assert_sound(&cloud);
}

#[tokio::test]
async fn a_delete_after_the_restore_landed_stands() {
    let cloud = FakeCloud::default();
    insert_document(&cloud, "doc", Parent::Root);
    let library = library(&cloud);
    synced(&library).await;

    library.rename(id("doc"), "ours").unwrap();
    cloud.remove_item(id("doc").text().as_str());
    synced(&library).await;
    cloud.remove_item(id("doc").text().as_str());
    let outcome = synced(&library).await;

    assert_eq!(outcome.report().recovered, []);
    assert_eq!(outcome.report().lost_edits, []);
    assert_eq!(listed(&cloud, "doc"), 0);
    assert!(library.tree().get(id("doc")).is_none());
}

#[tokio::test]
async fn a_delete_queued_here_too_leaves_it_gone() {
    let cloud = FakeCloud::default();
    insert_document(&cloud, "doc", Parent::Root);
    let library = library(&cloud);
    synced(&library).await;

    library.rename(id("doc"), "ours").unwrap();
    library.trash_item(id("doc")).unwrap();
    library.purge(id("doc")).unwrap();
    cloud.remove_item(id("doc").text().as_str());
    let outcome = synced(&library).await;

    assert_eq!(outcome.report().recovered, []);
    assert_eq!(listed(&cloud, "doc"), 0);
    assert_eq!(library.unsent(), 0);
}

/// a library that renamed a document another device deleted and put it back, unheard, with the
/// root the account was at before that
async fn put_back_unheard(
    cloud: &FakeCloud,
) -> (
    crate::library::Library<crate::fake::TestEnv>,
    (FileHash, u64),
) {
    insert_document(cloud, "doc", Parent::Root);
    let library = library(cloud);
    synced(&library).await;
    library.rename(id("doc"), "ours").unwrap();
    cloud.remove_item(id("doc").text().as_str());
    let before = (cloud.root_hash(), cloud.generation());
    cloud.lose_root_write_answers(1);
    let unheard = library.sync(&crate::library::SyncOptions::default()).await;
    assert!(unheard.is_err(), "{unheard:?}");
    assert_eq!(listed(cloud, "doc"), 1, "it landed");
    (library, before)
}

#[tokio::test]
async fn a_purge_after_an_unheard_restore_stands_past_a_stale_root() {
    for restarted in [false, true] {
        let cloud = FakeCloud::default();
        let (mut library, before) = put_back_unheard(&cloud).await;
        library.purge(id("doc")).unwrap();
        if restarted {
            library = reopen(
                &cloud,
                MemoryStore::new(),
                &saved_now(&library),
                &LibraryOptions::default(),
                this_install(),
            );
        }
        cloud.answer_roots_with([before]);
        let _ = library.sync(&crate::library::SyncOptions::default()).await;

        synced(&library).await;
        assert_eq!(listed(&cloud, "doc"), 0, "restarted: {restarted}");
        assert!(library.tree().get(id("doc")).is_none());
        assert_eq!(library.unsent(), 0);
    }
}

#[tokio::test]
async fn an_item_put_back_by_an_unheard_write_is_reported_once() {
    for restarted in [false, true] {
        let cloud = FakeCloud::default();
        let (mut library, _) = put_back_unheard(&cloud).await;
        if restarted {
            library = reopen(
                &cloud,
                MemoryStore::new(),
                &saved_now(&library),
                &LibraryOptions::default(),
                this_install(),
            );
        }
        let outcome = synced(&library).await;
        assert_eq!(
            outcome.report().recovered,
            vec![id("doc")],
            "restarted: {restarted}"
        );
        assert_eq!(synced(&library).await.report().recovered, []);
    }
}

#[tokio::test]
async fn a_restore_under_way_survives_a_restart() {
    let cloud = FakeCloud::default();
    insert_document(&cloud, "doc", Parent::Root);
    let mut saved_state = SavedState::default();
    let library = reopen(
        &cloud,
        MemoryStore::new(),
        &saved_state,
        &LibraryOptions::default(),
        this_install(),
    );
    synced(&library).await;

    library.rename(id("doc"), "ours").unwrap();
    cloud.remove_item(id("doc").text().as_str());
    // the fetch folds the delete in, and the write fails
    cloud.refuse_races_with(500, "down");
    cloud.steal_races(1);
    let failed = library.sync(&crate::library::SyncOptions::default()).await;
    assert!(failed.is_err(), "{failed:?}");
    saved_state = saved_now(&library);
    drop(library);

    let reopened = reopen(
        &cloud,
        MemoryStore::new(),
        &saved_state,
        &LibraryOptions::default(),
        this_install(),
    );
    assert_eq!(reopened.tree().get(id("doc")).unwrap().name.value, "ours");
    let outcome = synced(&reopened).await;
    assert_eq!(outcome.report().recovered, vec![id("doc")]);
    assert_eq!(
        cloud.metadata(id("doc").text().as_str()).unwrap().name(),
        "ours"
    );
    assert_sound(&cloud);
}

#[tokio::test]
async fn pruning_keeps_the_files_of_a_document_being_put_back() {
    let cloud = FakeCloud::default();
    let body = insert_document(&cloud, "doc", Parent::Root);
    let library = library(&cloud);
    synced(&library).await;
    library.store_body(id("doc"), None).await.unwrap();

    library.rename(id("doc"), "ours").unwrap();
    cloud.remove_item(id("doc").text().as_str());
    // the fetch folds the delete in, and the write fails
    cloud.refuse_races_with(500, "down");
    cloud.steal_races(1);
    let failed = library.sync(&crate::library::SyncOptions::default()).await;
    assert!(failed.is_err(), "{failed:?}");

    library.prune_store().await.unwrap();
    cloud.drop_blob(body);
    let outcome = synced(&library).await;
    assert_eq!(outcome.report().recovered, vec![id("doc")]);
    assert_sound(&cloud);
}

#[tokio::test]
async fn a_restore_given_up_is_not_counted_as_a_lost_race() {
    let cloud = FakeCloud::default();
    let body = insert_document(&cloud, "doc", Parent::Root);
    insert_document(&cloud, "other", Parent::Root);
    let library = library(&cloud);
    synced(&library).await;

    library.rename(id("doc"), "ours").unwrap();
    library.rename(id("other"), "renamed").unwrap();
    cloud.remove_item(id("doc").text().as_str());
    cloud.drop_blob(body);
    // one fewer than gives a pass up
    cloud.steal_races(u64::from(crate::library::MAX_ATTEMPTS) - 1);
    let outcome = synced(&library).await;

    assert_matches!(
        outcome,
        SyncOutcome::Synced { retries, .. } if retries == crate::library::MAX_ATTEMPTS - 1,
        "{outcome:?}"
    );
    assert_eq!(library.unsent(), 0);
}

#[tokio::test]
async fn a_restore_into_a_folder_shown_at_the_root_in_a_cycle_is_allowed() {
    let cloud = FakeCloud::default();
    cloud.insert_item(id("a").text().as_str(), "a", Parent::Folder(id("b")));
    cloud.insert_item(id("b").text().as_str(), "b", Parent::Folder(id("a")));
    insert_document(&cloud, "doc", Parent::Trash);
    let library = library(&cloud);
    synced(&library).await;

    let folder = library.folder(id("a")).unwrap();
    assert_eq!(folder.top(), Top::Stray);
    let doc = library.document(id("doc")).unwrap();
    doc.restore_into(&folder).unwrap();
    assert_eq!(
        library.tree().get(id("doc")).unwrap().parent(),
        Parent::Folder(id("a"))
    );
}

#[tokio::test]
async fn a_restore_into_a_folder_below_a_missing_one_is_allowed() {
    let cloud = FakeCloud::default();
    cloud.insert_item(id("a").text().as_str(), "a", Parent::Folder(id("gone")));
    insert_document(&cloud, "doc", Parent::Trash);
    let library = library(&cloud);
    synced(&library).await;

    let folder = library.folder(id("a")).unwrap();
    assert_eq!(folder.top(), Top::Stray);
    let doc = library.document(id("doc")).unwrap();
    doc.restore_into(&folder).unwrap();
}

#[tokio::test]
async fn a_restore_into_a_folder_in_the_trash_is_refused() {
    let cloud = FakeCloud::default();
    cloud.insert_item(id("a").text().as_str(), "a", Parent::Trash);
    insert_document(&cloud, "doc", Parent::Trash);
    let library = library(&cloud);
    synced(&library).await;

    let folder = library.folder(id("a")).unwrap();
    let doc = library.document(id("doc")).unwrap();
    assert_matches!(
        doc.restore_into(&folder),
        Err(RestoreError::ParentInTrash { .. })
    );
}

#[test]
fn two_crossed_moves_at_once_never_queue_a_cycle() {
    let cloud = FakeCloud::default();
    let library = library(&cloud);
    for round in 0..200 {
        let first = library.root().create_folder(&format!("first {round}")).id();
        let second = library
            .root()
            .create_folder(&format!("second {round}"))
            .id();
        let start = std::sync::Barrier::new(2);
        std::thread::scope(|scope| {
            for (moved, into) in [(first, second), (second, first)] {
                let (library, start) = (&library, &start);
                scope.spawn(move || {
                    start.wait();
                    let _ = library.move_to(moved, Parent::Folder(into));
                });
            }
        });
        let tree = library.tree();
        assert!(
            !tree.stray(first) && !tree.stray(second),
            "round {round} queued a cycle"
        );
    }
}

#[tokio::test]
async fn an_item_never_read_stays_unreadable_across_a_restart_and_follows_its_metadata() {
    let cloud = FakeCloud::default();
    insert_document(&cloud, "doc", Parent::Root);
    cloud.edit_content(id("doc").text().as_str(), |content| {
        content["pages"] = serde_json::json!(["page one"]);
    });
    let library = reopen(
        &cloud,
        MemoryStore::new(),
        &SavedState::default(),
        &LibraryOptions::default(),
        this_install(),
    );
    synced(&library).await;
    assert!(library.document(id("doc")).unwrap().unreadable());
    let saved_state = saved_now(&library);
    drop(library);

    cloud.edit_metadata(id("doc").text().as_str(), |metadata| {
        metadata.name = "renamed".to_owned();
    });
    let reopened = reopen(
        &cloud,
        MemoryStore::new(),
        &saved_state,
        &LibraryOptions::default(),
        this_install(),
    );
    assert!(reopened.document(id("doc")).unwrap().unreadable());
    synced(&reopened).await;
    let document = reopened.document(id("doc")).unwrap();
    assert!(document.unreadable());
    assert_eq!(document.name(), "renamed");

    cloud.edit_content(id("doc").text().as_str(), |content| {
        content["pages"] = serde_json::json!([]);
    });
    synced(&reopened).await;
    let mended = reopened.document(id("doc")).unwrap();
    assert!(!mended.unreadable());
    assert!(!reopened.tree().get(id("doc")).unwrap().never_read);
}
