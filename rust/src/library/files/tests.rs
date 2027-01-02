use crate::entities::{FileHash, PageId, Parent};
use crate::fake::{FakeCloud, TestEnv, Unreachable, id};
use crate::library::LibraryOptions;
use crate::library::tests::saved_by;
use crate::library::tests::{compacted_now, reopen, save_now, saved_now, this_install};
use crate::platform::SavedState;

use crate::files::Content;
use crate::files::edit::PageSlot;
use crate::library::Handles as _;
use crate::library::tests::{assert_sound, library, synced};
use crate::library::{EditableFile, Library, SyncOutcome};
use crate::platform::MemoryStore;
use crate::test_support::{insert_notebook, notebook};
use serde_json::json;
use std::assert_matches;

const TABLET: &str = "495ba59f-c943-2b5c-b455-3682f6948906";

pub(super) use crate::library::tests::account_content;

fn shown(content: &Content) -> Vec<PageId> {
    content
        .as_document()
        .unwrap()
        .page_list()
        .as_ref()
        .unwrap()
        .ordered()
        .map(|page| page.id)
        .collect()
}

#[tokio::test]
async fn page_list_edits_show_at_once_and_land_in_the_account() {
    let cloud = FakeCloud::default();
    let doc = insert_notebook(&cloud, "notes", &[("p0", None), ("p1", None)]);
    let library = library(&cloud);
    synced(&library).await;

    let reads = cloud.traffic();
    let before = library.version();
    let added = library
        .document(doc)
        .unwrap()
        .page_of(PageId::named("p0"))
        .add_page_after()
        .await
        .unwrap()
        .listed_id();
    assert!(library.version() != before, "a document edit is a change");
    assert_eq!(
        crate::library::tests::changed_ids(&library, before),
        Some(vec![doc])
    );
    library.delete_page(doc, PageId::named("p1")).await.unwrap();
    library
        .set_content_field(doc, &crate::files::ContentField::TextScale(1.5))
        .await
        .unwrap();
    assert_eq!(cloud.traffic(), reads, "an edit needs no network");
    let content = library.content(doc).await.unwrap().unwrap();
    assert_eq!(shown(&content), [PageId::named("p0"), added]);
    assert_eq!(library.unsent(), 3);

    let outcome = synced(&library).await;
    assert_matches!(outcome, SyncOutcome::Synced { sent: 1, .. });
    assert_eq!(
        outcome.report().merged,
        [crate::library::DocumentFile {
            id: doc,
            file: EditableFile::Content
        }]
    );
    assert_sound(&cloud);
    let landed = account_content(&cloud, &doc);
    assert_eq!(shown(&landed), [PageId::named("p0"), added]);
    assert!((landed.as_document().unwrap().text_scale() - 1.5).abs() < f64::EPSILON);
    assert_eq!(landed.as_document().unwrap().page_count(), 2);
    assert_eq!(library.unsent(), 0);
    assert_eq!(*library.content(doc).await.unwrap().unwrap(), landed);

    let writes = cloud.traffic().root_writes;
    synced(&library).await;
    assert_eq!(
        cloud.traffic().root_writes,
        writes,
        "and nothing is sent twice"
    );
}

#[tokio::test]
async fn a_field_both_sides_changed_keeps_the_later_and_is_reported() {
    let cloud = FakeCloud::default();
    let doc = insert_notebook(&cloud, "notes", &[("p0", None)]);
    let library = library(&cloud);
    synced(&library).await;
    library.client().platform().advance(5_000);
    library
        .set_content_field(doc, &crate::files::ContentField::TextScale(2.0))
        .await
        .unwrap();
    library
        .document(doc)
        .unwrap()
        .add_page(crate::files::PagePosition::End)
        .await
        .unwrap();

    // the tablet sets the same field, and adds a page of its own, earlier than our edit
    let mut theirs = notebook(&["p0", "tablet"]);
    theirs["textScale"] = json!(3);
    let bytes = serde_json::to_vec(&theirs).unwrap();
    cloud.put_file(doc.text().as_str(), &format!("{doc}.content"), bytes, 2_000);

    let outcome = synced(&library).await;
    assert_eq!(outcome.report().overwritten.len(), 1);
    let fields: Vec<&str> = outcome.report().overwritten[0].fields().iter().collect();
    assert_eq!(fields, ["textScale"]);
    let landed = account_content(&cloud, &doc);
    assert!((landed.as_document().unwrap().text_scale() - 2.0).abs() < f64::EPSILON);
    assert_eq!(shown(&landed).len(), 3, "both new pages");
    assert_eq!(landed.as_document().unwrap().page_count(), 3);
}

#[tokio::test]
async fn a_field_that_lost_to_the_tablet_is_reported_after_a_later_edit() {
    let cloud = FakeCloud::default();
    let doc = insert_notebook(&cloud, "notes", &[("p0", None)]);
    let library = library(&cloud);
    synced(&library).await;
    library
        .set_content_field(doc, &crate::files::ContentField::TextScale(2.0))
        .await
        .unwrap();
    library.add_tag(doc, "first").await.unwrap();
    let mut theirs = notebook(&["p0"]);
    theirs["textScale"] = json!(3);
    let bytes = serde_json::to_vec(&theirs).unwrap();
    let later = crate::now_millis() + 5_000;
    cloud.put_file(doc.text().as_str(), &format!("{doc}.content"), bytes, later);

    // a sync that reads the tablet's change and fails to write, then an edit on top of it
    cloud.refuse_races_with(400, "no");
    cloud.steal_races(1);
    let failed = library.sync(&crate::library::SyncOptions::default()).await;
    assert!(failed.is_err(), "{failed:?}");
    library.add_tag(doc, "later").await.unwrap();

    let outcome = synced(&library).await;
    let landed = account_content(&cloud, &doc);
    assert!((landed.as_document().unwrap().text_scale() - 3.0).abs() < f64::EPSILON);
    assert_eq!(overwritten(&outcome), ["textScale"]);
}

/// a sync dropped after `polls` polls, or whether it ended before
async fn dropped_after(library: &Library<TestEnv>, polls: usize) -> bool {
    let options = crate::library::SyncOptions::default();
    let mut sync = Box::pin(library.sync(&options));
    for _ in 0..polls {
        let ended = std::future::poll_fn(|context| {
            std::task::Poll::Ready(sync.as_mut().poll(context).is_ready())
        })
        .await;
        if ended {
            return true;
        }
        crate::coalesce::YieldNow::new().await;
    }
    false
}

#[tokio::test]
async fn a_field_that_lost_to_the_tablet_is_reported_wherever_a_sync_before_an_edit_was_dropped() {
    for polls in 1.. {
        let cloud = FakeCloud::default();
        let doc = insert_notebook(&cloud, "notes", &[("p0", None)]);
        let library = library(&cloud);
        synced(&library).await;
        let size = crate::files::ContentField::TextScale(2.0);
        library.set_content_field(doc, &size).await.unwrap();
        let mut theirs = notebook(&["p0"]);
        theirs["textScale"] = json!(3);
        let bytes = serde_json::to_vec(&theirs).unwrap();
        let later = crate::now_millis() + 5_000;
        cloud.put_file(doc.text().as_str(), &format!("{doc}.content"), bytes, later);

        if dropped_after(&library, polls).await {
            assert!(polls > 3, "the sync was never dropped on its way");
            break;
        }
        library.add_tag(doc, "later").await.unwrap();
        let outcome = synced(&library).await;
        assert_eq!(overwritten(&outcome), ["textScale"], "after {polls} polls");
    }
}

/// the fields the report of `outcome` lists as overwritten
fn overwritten(outcome: &SyncOutcome) -> Vec<&str> {
    let reported = outcome.report().overwritten.iter();
    reported.flat_map(|item| item.fields().iter()).collect()
}

/// a library over `blobs` that set a field the tablet set earlier, and has not synced since
async fn with_a_clash<'blobs>(
    cloud: &FakeCloud,
    blobs: &'blobs MemoryStore<Unreachable>,
) -> Library<TestEnv<&'blobs MemoryStore<Unreachable>>> {
    let doc = insert_notebook(cloud, "notes", &[("p0", None)]);
    let library = reopen(
        cloud,
        blobs,
        &SavedState::default(),
        &LibraryOptions::default(),
        this_install(),
    );
    synced(&library).await;
    library.client().platform().advance(5_000);
    library
        .set_content_field(doc, &crate::files::ContentField::TextScale(2.0))
        .await
        .unwrap();
    let mut theirs = notebook(&["p0"]);
    theirs["textScale"] = json!(3);
    let bytes = serde_json::to_vec(&theirs).unwrap();
    cloud.put_file(doc.text().as_str(), &format!("{doc}.content"), bytes, 2_000);
    library
}

#[tokio::test]
async fn a_field_overwritten_by_a_write_whose_answer_is_lost_is_reported() {
    for restarted in [false, true] {
        let (cloud, blobs) = (FakeCloud::default(), &MemoryStore::new());
        let mut library = with_a_clash(&cloud, blobs).await;
        cloud.lose_root_write_answers(1);
        let failed = library.sync(&crate::library::SyncOptions::default()).await;
        assert!(failed.is_err(), "{failed:?}");
        if restarted {
            library = reopen(
                &cloud,
                blobs,
                &saved_by(&library),
                &LibraryOptions::default(),
                this_install(),
            );
        }
        let outcome = synced(&library).await;
        assert_eq!(overwritten(&outcome), ["textScale"], "{restarted}");
        let again = synced(&library).await;
        assert_eq!(overwritten(&again), [""; 0], "once");
    }
}

#[tokio::test]
async fn a_report_that_was_returned_and_not_saved_as_returned_comes_again() {
    let (cloud, blobs) = (FakeCloud::default(), &MemoryStore::new());
    let library = with_a_clash(&cloud, blobs).await;
    let restart = |saved: &SavedState| {
        let options = LibraryOptions::default();
        reopen(&cloud, blobs, saved, &options, this_install())
    };
    assert_eq!(overwritten(&synced(&library).await), ["textScale"]);

    let killed = restart(&saved_by(&library));
    assert_eq!(overwritten(&synced(&killed).await), ["textScale"]);
    let quit = restart(&saved_now(&killed));
    assert_eq!(overwritten(&synced(&quit).await), [""; 0]);
}

#[tokio::test]
async fn a_page_the_account_lost_skips_its_document() {
    let cloud = FakeCloud::default();
    let page = b"a page the account lost".to_vec();
    let doc = insert_notebook(&cloud, "notes", &[("p0", Some(page.clone()))]);
    let whole = insert_notebook(&cloud, "whole", &[("p0", None)]);
    cloud.drop_blob(FileHash::of(&page));

    let library = library(&cloud);
    for _ in 0..2 {
        let outcome = library
            .sync(&crate::library::SyncOptions::default())
            .await
            .expect("one lost page failed the sync");
        assert_eq!(outcome.report().skipped, vec![doc]);
        assert!(library.tree().get(whole).is_some());
        assert!(library.document(doc).unwrap().unreadable());
        assert!(!library.document(whole).unwrap().unreadable());
    }
}

#[tokio::test]
async fn page_list_edits_wait_while_the_account_copy_cannot_be_read() {
    let cloud = FakeCloud::default();
    let doc = insert_notebook(&cloud, "notes", &[("p0", None)]);
    let library = library(&cloud);
    synced(&library).await;
    let added = library
        .document(doc)
        .unwrap()
        .add_page(crate::files::PagePosition::End)
        .await
        .unwrap()
        .listed_id();

    let mut theirs = notebook(&["p0", "tablet"]);
    theirs["cPages"]["pages"][1]["id"] = json!("page one");
    let unreadable = serde_json::to_vec(&theirs).unwrap();
    let name = format!("{doc}.content");
    cloud.put_file(doc.text().as_str(), &name, unreadable.clone(), 2_000);

    let outcome = synced(&library).await;
    assert_eq!(outcome.report().skipped, vec![doc]);
    assert_eq!(outcome.report().recovered, []);
    assert_eq!(outcome.report().conflicts, []);
    assert_eq!(cloud.file(doc.text().as_str(), &name), Some(unreadable));
    assert_eq!(library.unsent(), 1);

    let mended = serde_json::to_vec(&notebook(&["p0", "tablet"])).unwrap();
    cloud.put_file(doc.text().as_str(), &name, mended, 3_000);
    let outcome = synced(&library).await;
    assert_eq!(outcome.report().skipped, []);
    assert_eq!(library.unsent(), 0);
    let landed = shown(&account_content(&cloud, &doc));
    assert_eq!(landed.len(), 3, "{landed:?}");
    assert!(landed.contains(&added));
    assert_sound(&cloud);
}

#[tokio::test]
async fn page_list_edits_to_a_document_the_account_deleted_put_it_back() {
    let cloud = FakeCloud::default();
    let doc = insert_notebook(&cloud, "notes", &[("p0", None)]);
    let library = library(&cloud);
    synced(&library).await;
    let added = library
        .document(doc)
        .unwrap()
        .add_page(crate::files::PagePosition::End)
        .await
        .unwrap()
        .listed_id();
    cloud.remove_item(doc.text().as_str());

    let outcome = synced(&library).await;
    assert_eq!(outcome.report().recovered, vec![doc]);
    assert_eq!(outcome.report().conflicts, []);
    assert_eq!(library.unsent(), 0);
    assert!(shown(&account_content(&cloud, &doc)).contains(&added));
    assert_sound(&cloud);
}

#[tokio::test]
async fn edits_to_a_document_that_cannot_be_put_back_are_kept_and_reported() {
    let cloud = FakeCloud::default();
    let doc = insert_notebook(&cloud, "notes", &[("p0", None)]);
    let pagedata = b"Blank\n".to_vec();
    cloud.put_file(
        doc.text().as_str(),
        &format!("{doc}.pagedata"),
        pagedata.clone(),
        1_000,
    );
    let library = library(&cloud);
    synced(&library).await;
    let added = library
        .document(doc)
        .unwrap()
        .add_page(crate::files::PagePosition::End)
        .await
        .unwrap()
        .listed_id();
    cloud.remove_item(doc.text().as_str());
    cloud.drop_blob(FileHash::of(&pagedata));

    let outcome = synced(&library).await;
    assert_eq!(outcome.report().recovered, []);
    assert_eq!(outcome.report().conflicts.len(), 1);
    assert_eq!(
        outcome.report().conflicts[0].reason,
        crate::library::ConflictReason::Unrecoverable
    );
    assert_eq!(library.unsent(), 0);
    let kept = library.kept_conflicts();
    assert_eq!(kept.len(), 1);
    let copy = Content::from_file(&library.conflict_bytes(&kept[0]).await.unwrap()).unwrap();
    assert!(shown(&copy).contains(&added), "the copy holds our edit");
    assert!(library.discard_conflict(&kept[0]));
    assert_eq!(library.kept_conflicts(), []);
    assert!(!library.discard_conflict(&kept[0]));
}

#[tokio::test]
async fn a_folder_is_not_a_document() {
    let cloud = FakeCloud::default();
    cloud.insert_item(id("folder").text().as_str(), "folder", Parent::Root);
    let library = library(&cloud);
    synced(&library).await;
    assert!(library.document(id("folder")).is_none());
    let refused = library.add_page_shown(id("folder"), PageSlot::End).await;
    assert!(
        matches!(
            refused,
            Err(crate::library::ContentError::WrongContent { .. })
        ),
        "{refused:?}"
    );
}

#[tokio::test]
async fn content_edits_survive_a_restart_from_the_log_or_a_snapshot() {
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
    save_now(&library);
    let added = library
        .document(doc)
        .unwrap()
        .add_page(crate::files::PagePosition::Start)
        .await
        .unwrap()
        .listed_id();
    saved_state = saved_now(&library);
    drop(library);

    let reopened = reopen(
        &cloud,
        &blobs,
        &saved_state,
        &LibraryOptions::default(),
        this_install(),
    );
    let content = reopened.content(doc).await.unwrap().unwrap();
    assert_eq!(shown(&content), [added, PageId::named("p0")]);
    let second = reopened
        .document(doc)
        .unwrap()
        .add_page(crate::files::PagePosition::End)
        .await
        .unwrap()
        .listed_id();
    saved_state = compacted_now(&reopened);
    drop(reopened);

    let compacted = reopen(
        &cloud,
        &blobs,
        &saved_state,
        &LibraryOptions::default(),
        this_install(),
    );
    synced(&compacted).await;
    assert_eq!(
        shown(&account_content(&cloud, &doc)),
        [added, PageId::named("p0"), second]
    );
}

#[tokio::test]
async fn syncing_until_sent_asks_for_unsaved_document_edits_to_be_saved_first() {
    let cloud = FakeCloud::default();
    let doc = insert_notebook(&cloud, "notes", &[("p0", None)]);
    let saved_state = SavedState::default();
    let library = reopen(
        &cloud,
        MemoryStore::new(),
        &saved_state,
        &LibraryOptions::default(),
        this_install(),
    );
    synced(&library).await;
    save_now(&library);
    let added = library
        .document(doc)
        .unwrap()
        .add_page(crate::files::PagePosition::End)
        .await
        .unwrap()
        .listed_id();

    assert_eq!(shown(&account_content(&cloud, &doc)), ["p0"]);
    library
        .sync_until_sent(std::time::Duration::from_secs(3_600))
        .await
        .unwrap();
    assert_eq!(
        shown(&account_content(&cloud, &doc)),
        [PageId::named("p0"), added]
    );
}

#[tokio::test]
async fn edits_whose_last_merged_copy_the_store_lost_are_kept_rather_than_failing_the_sync() {
    let cloud = FakeCloud::default();
    let doc = insert_notebook(&cloud, "notes", &[("p0", None)]);
    cloud.insert_item(id("folder").text().as_str(), "folder", Parent::Root);
    let store = MemoryStore::new();
    let library = reopen(
        &cloud,
        &store,
        &SavedState::default(),
        &LibraryOptions::default(),
        this_install(),
    );
    synced(&library).await;
    library
        .document(doc)
        .unwrap()
        .add_page(crate::files::PagePosition::End)
        .await
        .unwrap();

    // the tablet writes, and this device reads that before making its own edit
    let name = format!("{doc}.content");
    let theirs = serde_json::to_vec(&notebook(&["p0", "tablet"])).unwrap();
    cloud.put_file(doc.text().as_str(), &name, theirs, 2_000);
    cloud.steal_races(5);
    assert_matches!(synced(&library).await, SyncOutcome::Contended { .. });
    let taken_in = FileHash::of(&crate::library::document::content_bytes(
        library.tree().get(doc).unwrap().content.as_deref().unwrap(),
    ));
    // an edit merges the tablet's copy in, and then the tablet writes again
    library
        .document(doc)
        .unwrap()
        .add_page(crate::files::PagePosition::End)
        .await
        .unwrap();
    let again = serde_json::to_vec(&notebook(&["p0", "tablet", "more"])).unwrap();
    cloud.put_file(doc.text().as_str(), &name, again, 3_000);
    library.rename(id("folder"), "renamed").unwrap();
    cloud.steal_races(5);
    assert_matches!(synced(&library).await, SyncOutcome::Contended { .. });
    assert!(store.get_now(taken_in).is_some());
    store.lose(taken_in);
    // still editable
    library
        .set_content_field(doc, &crate::files::ContentField::TextScale(1.5))
        .await
        .unwrap();

    let outcome = synced(&library).await;
    assert!(
        matches!(
            outcome.report().conflicts.as_slice(),
            [crate::library::FileConflict {
                reason: crate::library::ConflictReason::Unreadable(_),
                ..
            }]
        ),
        "{outcome:?}"
    );
    assert_eq!(
        cloud.metadata(id("folder").text().as_str()).unwrap().name(),
        "renamed",
        "the rest of the queue went"
    );
    assert_eq!(library.kept_conflicts().len(), 1);
}

mod copies;
mod in_flight;
mod objects;
mod open;
mod pages;
mod replays;
mod rollback;
mod tags;

#[test]
fn an_edit_after_an_interrupted_fetch_is_made() {
    let (sender, receiver) = std::sync::mpsc::channel();
    std::thread::spawn(move || {
        let runtime = tokio::runtime::Builder::new_current_thread()
            .build()
            .unwrap();
        runtime.block_on(async {
            let cloud = FakeCloud::default();
            // distinct pages as well as names, so the two reads share no request
            let one = insert_notebook(&cloud, "one", &[("p0", None)]);
            let two = insert_notebook(&cloud, "two", &[("p1", None)]);
            // the item read second fails partway through its read, after the first arrived
            let last = one.max(two);
            let metadata = cloud
                .file(last.text().as_str(), &format!("{last}.metadata"))
                .unwrap();
            cloud.refuse_reads_of(FileHash::of(&metadata));
            let library = library(&cloud);
            let interrupted = library.sync(&crate::library::SyncOptions::default()).await;
            assert!(interrupted.is_err());
            // the item the interrupted fetch read, which the base does not have yet
            let doc = library.tree().ids().next().unwrap();
            let added = library
                .document(doc)
                .unwrap()
                .add_page(crate::files::PagePosition::End)
                .await
                .unwrap()
                .listed_id();
            sender.send(added).unwrap();
        });
    });
    let added = receiver
        .recv_timeout(std::time::Duration::from_secs(20))
        .expect("the edit returns");
    assert_ne!(added, "");
}
