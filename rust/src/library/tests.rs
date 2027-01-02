use super::ItemEdit;
use super::{
    BodyError, FileError, Library, LibraryOptions, LoadError, LostChange, LostReason,
    SyncFailureKind, SyncOutcome, SyncReport, SyncStatus,
};
use crate::ClientFiles as _;
use crate::client::Client;
use crate::entities::InstallId;
use crate::entities::ItemKind;
use crate::entities::{BodyKind, ItemId, PageId, Parent};
use crate::fake::Unreachable;
use crate::fake::{FakeCloud, TestEnv, id, options};
use crate::files::Metadata;
use crate::files::{FileName, FileRole};
use crate::library::Handles as _;
use crate::library::Place as _;
use crate::library::Top;
use crate::platform::Platform as _;
use crate::platform::{MemoryStore, SavedState, Store};
use crate::test_support::FaultyStore;
use crate::test_support::assert_send;
use bytes::Bytes;
use futures_util::FutureExt as _;
use futures_util::future::{Either, select};
use std::assert_matches;

pub(super) fn cloud_client(cloud: &FakeCloud) -> Client<TestEnv> {
    crate::fake::from_session(
        TestEnv::new(cloud.clone()),
        crate::fake::given_session(),
        &options(),
    )
}

/// the folders a tree holds, in id order
pub(super) fn folders(tree: &super::Tree) -> Vec<ItemId> {
    tree.items()
        .filter(|(_, item)| item.is_folder())
        .map(|(id, _)| id)
        .collect()
}

/// the bytes of the `.content` the account holds for `doc`
fn account_bytes(cloud: &FakeCloud, doc: &ItemId) -> Vec<u8> {
    cloud
        .file(doc.text().as_str(), &format!("{doc}.content"))
        .expect("a `.content` in the account")
}

/// the `.content` the account holds for `doc`
pub(crate) fn account_content(cloud: &FakeCloud, doc: &ItemId) -> crate::files::Content {
    crate::files::Content::from_file(&account_bytes(cloud, doc)).expect("a `.content`")
}

/// the `.content` the account holds for `doc`, as json
pub(crate) fn account_json(cloud: &FakeCloud, doc: &ItemId) -> serde_json::Value {
    serde_json::from_slice(&account_bytes(cloud, doc)).expect("json")
}

pub(super) fn library(cloud: &FakeCloud) -> Library<TestEnv> {
    reopen(
        cloud,
        MemoryStore::new(),
        &SavedState::default(),
        &LibraryOptions::default(),
        this_install(),
    )
}

/// save `library` now, in memory
pub(crate) fn save_now<B: Store<Error = Unreachable>>(library: &Library<TestEnv<B>>) {
    library
        .save()
        .now_or_never()
        .expect("a save in memory is ready")
        .expect("a save in memory succeeds");
}

/// what `library` saved through its platform's state store
pub(crate) fn saved_by<B: Store<Error = Unreachable>>(library: &Library<TestEnv<B>>) -> SavedState {
    library.client().platform().state().saved()
}

/// save `library` now and return what it has saved
pub(crate) fn saved_now<B: Store<Error = Unreachable>>(
    library: &Library<TestEnv<B>>,
) -> SavedState {
    save_now(library);
    saved_by(library)
}

/// the ids of the items changed or removed after `version`, in id order, or `None` if the
/// library no longer remembers it
pub(crate) fn changed_ids<P: crate::platform::Platform>(
    library: &Library<P>,
    version: super::LibraryVersion,
) -> Option<Vec<ItemId>> {
    let changes = library.changes_since(version)?;
    let mut ids: Vec<ItemId> = changes.changed().map(|entry| entry.id()).collect();
    ids.extend(changes.removed());
    ids.sort();
    Some(ids)
}

/// save `library` now and return the records that save added
pub(crate) fn save_new<B: Store<Error = Unreachable>>(library: &Library<TestEnv<B>>) -> Vec<Bytes> {
    let before = saved_by(library).records().len();
    save_now(library);
    saved_by(library).records()[before..].to_vec()
}

/// replace what `library` saved with a snapshot now, and return it
pub(crate) fn compacted_now<B: Store<Error = Unreachable>>(
    library: &Library<TestEnv<B>>,
) -> SavedState {
    library
        .compact()
        .now_or_never()
        .expect("a save in memory is ready")
        .expect("a save in memory succeeds");
    saved_by(library)
}

/// a state store holding `saved`
pub(crate) fn state_holding(saved: &SavedState) -> std::sync::Arc<crate::fake::TestState> {
    std::sync::Arc::new(crate::fake::TestState::holding(saved.clone()))
}

/// a library loaded as the install `install` from `saved`, over `cloud` and `blobs`
pub(crate) fn reopen<B: Store<Error = Unreachable>>(
    cloud: &FakeCloud,
    blobs: B,
    saved: &SavedState,
    library_options: &LibraryOptions,
    install: InstallId,
) -> Library<TestEnv<B>> {
    let client = crate::fake::from_session(
        TestEnv::with_store(cloud.clone(), blobs).with_state(state_holding(saved)),
        crate::fake::given_session(),
        &options(),
    );
    client.raw().set_install(install);
    Library::load(client, library_options)
        .now_or_never()
        .expect("a load from memory is ready")
        .expect("what was saved opens")
}

/// a library with nothing saved, of `client`, editing as `install`
pub(crate) fn empty_as<P: crate::platform::Platform>(
    client: Client<P>,
    install: InstallId,
) -> Result<Library<P>, super::LoadFailed<P>> {
    client.raw().set_install(install);
    Library::load_saved(client, &SavedState::default(), &LibraryOptions::default())
}

/// a library of `cloud` loaded from `saved`, or why it did not load
pub(crate) fn load_from(
    cloud: &FakeCloud,
    saved: &SavedState,
) -> Result<Library<TestEnv>, super::LoadFailed<TestEnv>> {
    let client = cloud_client(cloud);
    client.raw().set_install(this_install());
    Library::load_saved(client, saved, &LibraryOptions::default())
}

/// the install a test's library edits as, unless it names another
pub(crate) fn this_install() -> InstallId {
    InstallId::named("this one")
}

/// assert the account's indexes are complete and its parents resolve
pub(super) fn assert_sound(cloud: &FakeCloud) {
    assert!(
        cloud.is_whole(),
        "an index named a blob the server never got"
    );
    assert!(
        cloud.has_no_dangling_parents(),
        "an item was left pointing at a folder that is not there"
    );
}

/// the outcome of a sync that sent nothing and found `discovered` new items
fn up_to_date(discovered: usize) -> SyncOutcome {
    SyncOutcome::UpToDate {
        report: SyncReport {
            discovered,
            ..SyncReport::default()
        },
    }
}

pub(super) async fn synced<B: Store<Error = Unreachable>>(
    library: &Library<TestEnv<B>>,
) -> SyncOutcome {
    library
        .sync(&crate::library::SyncOptions::default())
        .await
        .expect("a sync against the fake")
}

/// sync, and run `during` once the account has acted on the root write and before it answers,
/// or after a sync that writes nothing
pub(super) async fn sync_during<B: Store<Error = Unreachable>>(
    cloud: &FakeCloud,
    library: &Library<TestEnv<B>>,
    during: impl Future<Output = ()>,
) -> Result<SyncOutcome, super::SyncError<Unreachable>> {
    cloud.hold_root_answer();
    let options = crate::library::SyncOptions::default();
    let sync = std::pin::pin!(library.sync(&options));
    let waits = std::pin::pin!(cloud.root_write_waits());
    match select(sync, waits).await {
        Either::Left((outcome, _)) => {
            cloud.answer_root_write();
            during.await;
            outcome
        }
        Either::Right(((), sync)) => {
            during.await;
            cloud.answer_root_write();
            sync.await
        }
    }
}

#[tokio::test]
async fn a_first_sync_pulls_the_account_in() {
    let cloud = FakeCloud::default();
    cloud.insert_item(id("folder").text().as_str(), "notes", Parent::Root);
    cloud.insert_document(id("doc").text().as_str(), "a book", b"pdf bytes");

    let library = library(&cloud);
    assert_eq!(synced(&library).await, up_to_date(2));

    let tree = library.tree();
    assert_eq!(tree.len(), 2);
    assert_eq!(tree.get(id("folder")).unwrap().name.value, "notes");
    assert!(tree.get(id("folder")).unwrap().is_folder());
    assert!(tree.in_root(id("doc")));
    assert!(library.last_synced_at().is_some());
}

#[tokio::test]
async fn the_root_index_is_what_carries_each_item_size() {
    let cloud = FakeCloud::default();
    cloud.insert_document(id("doc").text().as_str(), "a book", &vec![0u8; 5_000]);
    let library = library(&cloud);
    synced(&library).await;
    let listed = cloud.entry(id("doc").text().as_str()).unwrap().size;
    assert!(listed > 5_000, "the body and the files beside it");
    // known before the document is downloaded
    assert_eq!(
        library.tree().get(id("doc")).unwrap().account_size_bytes,
        listed
    );
}

#[tokio::test]
async fn an_edit_shows_at_once_and_lands_on_the_next_sync() {
    let cloud = FakeCloud::default();
    cloud.insert_item(id("folder").text().as_str(), "before", Parent::Root);
    let library = library(&cloud);
    synced(&library).await;

    library.rename(id("folder"), "after").unwrap();
    assert_eq!(
        library.tree().get(id("folder")).unwrap().name.value,
        "after",
        "an edit is visible before it is sent"
    );
    assert_eq!(library.unsent(), 1);

    let outcome = synced(&library).await;
    assert_matches!(outcome, SyncOutcome::Synced { sent: 1, .. });
    assert_sound(&cloud);
    assert_eq!(
        cloud.metadata(id("folder").text().as_str()).unwrap().name(),
        "after"
    );
    assert_eq!(library.unsent(), 0);
}

#[tokio::test]
async fn a_second_sync_with_nothing_to_say_writes_nothing() {
    let cloud = FakeCloud::default();
    cloud.insert_item(id("folder").text().as_str(), "one", Parent::Root);
    let library = library(&cloud);
    synced(&library).await;

    let before = cloud.traffic().root_writes;
    assert_eq!(synced(&library).await, up_to_date(0));
    assert_eq!(cloud.traffic().root_writes, before);
}

#[tokio::test]
async fn a_rename_here_and_a_move_there_both_survive() {
    let cloud = FakeCloud::default();
    cloud.insert_item(id("doc").text().as_str(), "before", Parent::Root);
    let library = library(&cloud);
    synced(&library).await;

    library.rename(id("doc"), "renamed by us").unwrap();
    // the tablet trashes it while our rename is still queued
    cloud.edit_metadata(id("doc").text().as_str(), |metadata| {
        metadata.parent = Parent::Trash;
        metadata.last_modified = 9000;
    });

    synced(&library).await;
    assert_sound(&cloud);
    let landed = cloud.metadata(id("doc").text().as_str()).unwrap();
    assert_eq!(landed.name(), "renamed by us");
    assert_eq!(landed.parent(), Parent::Trash);
}

#[tokio::test]
async fn a_newer_remote_write_wins_the_same_field() {
    let cloud = FakeCloud::default();
    cloud.insert_item(id("doc").text().as_str(), "before", Parent::Root);
    let library = library(&cloud);
    synced(&library).await;

    library.rename(id("doc"), "ours").unwrap();
    cloud.edit_metadata(id("doc").text().as_str(), |metadata| {
        metadata.name = "theirs".to_owned();
        // far in the future, so the account's write is the later one
        metadata.last_modified = 99_000_000_000_000;
    });

    synced(&library).await;
    assert_eq!(library.tree().get(id("doc")).unwrap().name.value, "theirs");
}

#[tokio::test]
async fn an_item_whose_folder_another_device_purged_is_shown_stray_with_nothing_written() {
    let cloud = FakeCloud::default();
    cloud.insert_item(id("outer").text().as_str(), "outer", Parent::Root);
    cloud.insert_item(
        id("inner").text().as_str(),
        "inner",
        Parent::Folder(id("outer")),
    );
    cloud.insert_item(
        id("doc").text().as_str(),
        "doc",
        Parent::Folder(id("inner")),
    );
    let library = library(&cloud);
    synced(&library).await;

    cloud.remove_item(id("outer").text().as_str());
    assert_matches!(synced(&library).await, SyncOutcome::UpToDate { .. });
    let tree = library.tree();
    assert!(!tree.in_root(id("inner")) && tree.stray(id("inner")));
    assert!(
        !tree.in_root(id("doc")) && !tree.stray(id("doc")),
        "it stays in its folder"
    );

    cloud.remove_item(id("inner").text().as_str());
    assert_matches!(
        synced(&library).await,
        SyncOutcome::UpToDate { .. },
        "nothing is written"
    );
    let tree = library.tree();
    assert!(!tree.in_root(id("doc")) && tree.stray(id("doc")));
    assert_eq!(
        cloud.metadata(id("doc").text().as_str()).unwrap().parent(),
        Parent::Folder(id("inner"))
    );
}

#[tokio::test]
async fn a_create_and_a_move_into_a_purged_folder_are_sent_as_asked_and_shown_stray() {
    let cloud = FakeCloud::default();
    cloud.insert_item(id("gone").text().as_str(), "gone", Parent::Root);
    cloud.insert_document(id("doc").text().as_str(), "a book", b"pdf");
    let library = library(&cloud);
    synced(&library).await;

    let made = library
        .folder(id("gone"))
        .unwrap()
        .create_folder("made here")
        .id();
    library
        .move_to(id("doc"), Parent::Folder(id("gone")))
        .unwrap();
    cloud.remove_item(id("gone").text().as_str());

    synced(&library).await;
    for item in [made, id("doc")] {
        assert_eq!(
            cloud.metadata(item.text().as_str()).unwrap().parent(),
            Parent::Folder(id("gone"))
        );
        let tree = library.tree();
        assert!(!tree.in_root(item) && tree.stray(item));
    }
    assert_eq!(library.unsent(), 0);
}

#[tokio::test]
async fn a_document_restored_elsewhere_is_not_deleted_by_a_delete_already_queued() {
    let cloud = FakeCloud::default();
    cloud.insert_document(id("doc").text().as_str(), "a book", b"pdf");
    let library = library(&cloud);
    synced(&library).await;
    library.trash_item(id("doc")).unwrap();
    synced(&library).await;

    library.purge_trash();
    // the tablet takes it back out of the trash before the delete is sent
    cloud.edit_metadata(id("doc").text().as_str(), |metadata| {
        metadata.parent = Parent::Root;
        metadata.last_modified = 99_000_000_000_000;
    });

    let outcome = synced(&library).await;
    assert_sound(&cloud);
    assert!(cloud.metadata(id("doc").text().as_str()).is_some());
    assert!(library.tree().in_root(id("doc")));
    assert_eq!(library.unsent(), 0, "nothing is still waiting to delete it");
    assert_eq!(outcome.report().lost_edits.len(), 1);
    assert_eq!(
        outcome.report().lost_edits[0].reason(),
        LostReason::Restored
    );
}

#[tokio::test]
async fn a_folder_made_offline_is_created_once_and_can_be_filled_first() {
    let cloud = FakeCloud::default();
    cloud.insert_document(id("doc").text().as_str(), "a book", b"pdf");
    let library = library(&cloud);
    synced(&library).await;

    let folder = library.root().create_folder("new box").id();
    library.move_to(id("doc"), Parent::Folder(folder)).unwrap();

    synced(&library).await;
    assert_sound(&cloud);
    assert_eq!(
        cloud.metadata(id("doc").text().as_str()).unwrap().parent(),
        Parent::Folder(folder)
    );

    // syncing again does not make a second one
    let before = cloud.named_items().len();
    synced(&library).await;
    assert_eq!(cloud.named_items().len(), before);
    assert!(cloud.metadata(folder.text().as_str()).is_some());
}

#[tokio::test]
async fn a_lost_race_recomputes_rather_than_re_sending() {
    let cloud = FakeCloud::default();
    cloud.insert_item(id("ours").text().as_str(), "ours", Parent::Root);
    let library = library(&cloud);
    synced(&library).await;

    library.rename(id("ours"), "renamed").unwrap();
    cloud.steal_races(2);

    let outcome = synced(&library).await;
    assert_sound(&cloud);
    assert_matches!(outcome, SyncOutcome::Synced { retries: 2, .. });
    assert_eq!(
        cloud.metadata(id("ours").text().as_str()).unwrap().name(),
        "renamed"
    );
}

#[tokio::test]
async fn giving_up_after_repeated_races_keeps_the_queue() {
    let cloud = FakeCloud::default();
    cloud.insert_item(id("ours").text().as_str(), "ours", Parent::Root);
    let library = library(&cloud);
    synced(&library).await;

    library.rename(id("ours"), "renamed").unwrap();
    cloud.steal_races(100);

    assert_matches!(synced(&library).await, SyncOutcome::Contended { .. });
    assert_eq!(
        library.unsent(),
        1,
        "nothing is lost by giving up, only delayed"
    );
    assert_eq!(
        library.tree().get(id("ours")).unwrap().name.value,
        "renamed"
    );
}

#[tokio::test]
async fn a_write_whose_answer_was_lost_converges_without_being_told() {
    let cloud = FakeCloud::default();
    cloud.insert_item(id("ours").text().as_str(), "ours", Parent::Root);
    let library = library(&cloud);
    synced(&library).await;

    library.rename(id("ours"), "renamed").unwrap();
    // the account applies the write and the answer never arrives
    cloud.swallow_responses(1);

    let outcome = synced(&library).await;
    assert_sound(&cloud);
    // the next pass finds its own write in the account and has nothing to send
    assert_eq!(outcome, up_to_date(1));
    assert_eq!(
        cloud.metadata(id("ours").text().as_str()).unwrap().name(),
        "renamed"
    );
    assert_eq!(library.unsent(), 0);
}

#[tokio::test]
async fn an_earlier_rename_is_not_reported_lost_to_this_device_own_later_one() {
    let cloud = FakeCloud::default();
    cloud.insert_item(id("ours").text().as_str(), "ours", Parent::Root);
    let library = library(&cloud);
    synced(&library).await;

    library.rename(id("ours"), "first").unwrap();
    library.client().platform().advance(1_000);
    library.rename(id("ours"), "second").unwrap();
    // the account applies the write and the answer never arrives
    cloud.swallow_responses(1);

    let outcome = synced(&library).await;
    assert_eq!(outcome.report().lost_edits, []);
    assert_eq!(
        cloud.metadata(id("ours").text().as_str()).unwrap().name(),
        "second"
    );
    assert_eq!(library.unsent(), 0);
}

/// add an item marked deleted, as a device leaves one on its way out
pub(super) fn insert_tombstone(cloud: &FakeCloud, name: &str) {
    let mut tombstone = Metadata::new_item_at(name, Parent::Root, ItemKind::Document, 1);
    tombstone.fields_mut().deleted = Some(true);
    cloud.insert_raw(id(name).text().as_str(), &tombstone);
}

#[tokio::test]
async fn items_marked_deleted_are_not_part_of_the_library() {
    let cloud = FakeCloud::default();
    cloud.insert_item(id("real").text().as_str(), "real", Parent::Root);
    insert_tombstone(&cloud, "tombstone");

    let library = library(&cloud);
    synced(&library).await;

    let tree = library.tree();
    assert_eq!(tree.len(), 1);
    assert!(tree.get(id("real")).is_some());
}

#[tokio::test]
async fn a_reading_position_is_read_and_written() {
    let cloud = FakeCloud::default();
    cloud.insert_document(id("doc").text().as_str(), "a book", b"pdf");
    cloud.edit_metadata(id("doc").text().as_str(), |metadata| {
        metadata.last_opened_page = Some(12);
    });
    let library = library(&cloud);
    synced(&library).await;
    assert_eq!(
        library
            .tree()
            .get(id("doc"))
            .unwrap()
            .last_opened_page
            .value,
        Some(12)
    );

    library.set_last_opened_page(id("doc"), 40).unwrap();
    synced(&library).await;
    assert_eq!(
        cloud
            .metadata(id("doc").text().as_str())
            .unwrap()
            .last_opened_page(),
        Some(40)
    );
}

#[tokio::test]
async fn a_body_is_stored_once_and_read_from_disk_after() {
    let cloud = FakeCloud::default();
    cloud.insert_document(id("doc").text().as_str(), "a book", b"the pdf");
    let library = library(&cloud);
    synced(&library).await;

    assert_eq!(
        library.body(id("doc"), None).await.unwrap().1,
        &b"the pdf"[..]
    );
    library.client().raw().clear_cache();
    let before = cloud.traffic().blob_reads;
    assert_eq!(
        library.body(id("doc"), None).await.unwrap().1,
        &b"the pdf"[..]
    );
    assert_eq!(
        cloud.traffic().blob_reads,
        before,
        "the store answered without the account"
    );
}

#[tokio::test]
async fn a_notebook_has_no_body_to_store() {
    let cloud = FakeCloud::default();
    cloud.insert_item(id("folder").text().as_str(), "notes", Parent::Root);
    let library = library(&cloud);
    synced(&library).await;

    assert_matches!(
        library.body(id("folder"), None).await.unwrap_err(),
        BodyError::NoBody { kind: None, .. }
    );
    assert_matches!(
        library
            .body(id("folder"), Some(BodyKind::Pdf))
            .await
            .unwrap_err(),
        BodyError::NoBody {
            kind: Some(BodyKind::Pdf),
            ..
        }
    );
    assert_matches!(
        library.body(id("nothing"), None).await.unwrap_err(),
        BodyError::NotHeld(_)
    );
}

#[tokio::test]
async fn pruning_keeps_what_the_account_can_still_reach() {
    let cloud = FakeCloud::default();
    cloud.insert_document(id("kept").text().as_str(), "kept", b"one");
    cloud.insert_document(id("dropped").text().as_str(), "dropped", b"two");
    let library = library(&cloud);
    synced(&library).await;
    library.body(id("kept"), None).await.unwrap();
    library.body(id("dropped"), None).await.unwrap();

    cloud.remove_item(id("dropped").text().as_str());
    synced(&library).await;
    library.prune_store().await.unwrap();

    assert_eq!(library.body(id("kept"), None).await.unwrap().1, &b"one"[..]);
    assert_matches!(
        library.body(id("dropped"), None).await.unwrap_err(),
        BodyError::NotHeld(_)
    );
}

#[tokio::test]
async fn a_trashed_document_keeps_its_body() {
    let cloud = FakeCloud::default();
    cloud.insert_document(id("doc").text().as_str(), "a book", b"pdf");
    let library = library(&cloud);
    synced(&library).await;
    library.body(id("doc"), None).await.unwrap();

    library.trash_item(id("doc")).unwrap();
    synced(&library).await;
    library.prune_store().await.unwrap();

    // an item in the trash keeps its body
    library.client().raw().clear_cache();
    let before = cloud.traffic().blob_reads;
    library.body(id("doc"), None).await.unwrap();
    assert_eq!(cloud.traffic().blob_reads, before);
}

#[tokio::test]
async fn a_stray_document_keeps_its_body() {
    let cloud = FakeCloud::default();
    cloud.insert_item(id("shelf").text().as_str(), "shelf", Parent::Root);
    cloud.insert_document(id("doc").text().as_str(), "a book", b"pdf");
    cloud.edit_metadata(id("doc").text().as_str(), |metadata| {
        metadata.parent = Parent::Folder(id("shelf"));
    });
    let library = library(&cloud);
    synced(&library).await;
    library.body(id("doc"), None).await.unwrap();

    cloud.remove_item(id("shelf").text().as_str());
    synced(&library).await;
    assert_eq!(library.document(id("doc")).unwrap().top(), Top::Stray);
    library.prune_store().await.unwrap();

    library.client().raw().clear_cache();
    let before = cloud.traffic().blob_reads;
    library.body(id("doc"), None).await.unwrap();
    assert_eq!(cloud.traffic().blob_reads, before);
}

#[tokio::test]
async fn purging_a_folder_with_its_contents_stops_at_a_document() {
    let cloud = FakeCloud::default();
    cloud.insert_item(id("box").text().as_str(), "box", Parent::Root);
    cloud.insert_document(id("doc").text().as_str(), "a book", b"pdf");
    cloud.edit_metadata(id("doc").text().as_str(), |metadata| {
        metadata.parent = Parent::Folder(id("box"));
    });
    cloud.insert_item(
        id("under").text().as_str(),
        "under",
        Parent::Folder(id("doc")),
    );
    let library = library(&cloud);
    synced(&library).await;
    assert_eq!(library.folder(id("under")).unwrap().top(), Top::Stray);

    let mut purged: Vec<ItemId> = library
        .folder(id("box"))
        .unwrap()
        .purge_all()
        .unwrap()
        .collect();
    purged.sort();
    let mut expected = vec![id("box"), id("doc")];
    expected.sort();
    assert_eq!(purged, expected);
    synced(&library).await;
    assert!(cloud.metadata(id("under").text().as_str()).is_some());
    assert!(cloud.metadata(id("doc").text().as_str()).is_none());
}

#[tokio::test]
async fn pruning_straight_after_a_restart_keeps_the_store() {
    let cloud = FakeCloud::default();
    cloud.insert_document(id("doc").text().as_str(), "a book", b"the pdf");
    let mut saved_state = SavedState::default();
    let blobs = MemoryStore::new();
    {
        let library = reopen(
            &cloud,
            &blobs,
            &saved_state,
            &LibraryOptions::default(),
            this_install(),
        );
        synced(&library).await;
        library.body(id("doc"), None).await.unwrap();
        saved_state = saved_now(&library);
    }

    let restarted = reopen(
        &cloud,
        &blobs,
        &saved_state,
        &LibraryOptions::default(),
        this_install(),
    );
    restarted.prune_store().await.unwrap();
    assert_eq!(blobs.len(), 1, "a body the account still holds was swept");

    // offline and before any sync, so only the store answers
    restarted.client().raw().clear_cache();
    let before = cloud.traffic().blob_reads;
    assert_eq!(
        restarted.body(id("doc"), None).await.unwrap().1,
        &b"the pdf"[..]
    );
    assert_eq!(cloud.traffic().blob_reads, before);
}

#[tokio::test]
async fn an_item_the_account_has_not_changed_is_not_read_again() {
    let cloud = FakeCloud::default();
    cloud.insert_item(id("still").text().as_str(), "still", Parent::Root);
    cloud.insert_item(id("changed").text().as_str(), "changed", Parent::Root);
    cloud.insert_document(id("doc").text().as_str(), "a book", b"pdf");
    let library = library(&cloud);
    synced(&library).await;
    let held = library.tree().get(id("doc")).unwrap().clone();
    assert!(held.hash.is_some());
    assert_eq!(
        held.default_body().unwrap().name,
        FileRole::Body(BodyKind::Pdf).into()
    );

    cloud.edit_metadata(id("changed").text().as_str(), |metadata| {
        metadata.name = "renamed".to_owned();
        metadata.last_modified = 2000;
    });
    // cold, so every read the fetch still makes reaches the account
    library.client().raw().clear_cache();
    let before = cloud.traffic().blob_reads;
    synced(&library).await;
    assert_eq!(
        cloud.traffic().blob_reads - before,
        4,
        "the root index, then the changed item's index, metadata and content"
    );
    assert_eq!(
        library.tree().get(id("changed")).unwrap().name.value,
        "renamed"
    );
}

/// insert an epub the tablet has opened, which has a rendered pdf beside the source
fn insert_rendered_epub(cloud: &FakeCloud, doc: &ItemId) {
    insert_bodies(
        cloud,
        doc,
        crate::entities::DocumentKind::Epub,
        &[
            (BodyKind::Epub, b"the epub"),
            (BodyKind::Pdf, b"the rendered pdf"),
        ],
    );
}

/// insert a document whose `.content` says it is of `file_type`, with `bodies`
pub(super) fn insert_bodies(
    cloud: &FakeCloud,
    doc: &ItemId,
    file_type: crate::entities::DocumentKind,
    bodies: &[(BodyKind, &[u8])],
) {
    let metadata = Metadata::new_item_at("a book", Parent::Root, ItemKind::Document, 1_000);
    let content = crate::files::DocumentContent::from_fields(crate::files::DocumentFields {
        file_type,
        ..crate::fake::pdf_fields(8)
    });
    let mut files = vec![
        (format!("{doc}.metadata"), metadata.to_bytes()),
        (format!("{doc}.content"), content.to_bytes()),
    ];
    for (kind, bytes) in bodies {
        let name = FileName::from(FileRole::Body(*kind));
        files.push((name.display(*doc).to_string(), bytes.to_vec()));
    }
    cloud.insert_files(doc.text().as_str(), &files);
}

#[tokio::test]
async fn a_body_left_to_choose_is_of_the_document_s_own_type_or_else_the_other() {
    use crate::entities::DocumentKind;
    let cloud = FakeCloud::default();
    let both: &[(BodyKind, &[u8])] = &[(BodyKind::Epub, b"epub"), (BodyKind::Pdf, b"pdf")];
    insert_bodies(&cloud, &id("book"), DocumentKind::Epub, both);
    insert_bodies(&cloud, &id("paper"), DocumentKind::Pdf, both);
    insert_bodies(
        &cloud,
        &id("rendered"),
        DocumentKind::Epub,
        &[(BodyKind::Pdf, b"pdf")],
    );
    let library = library(&cloud);
    synced(&library).await;
    for (doc, kind, bytes) in [
        ("book", BodyKind::Epub, &b"epub"[..]),
        ("paper", BodyKind::Pdf, b"pdf"),
        ("rendered", BodyKind::Pdf, b"pdf"),
    ] {
        assert_eq!(
            library.body(id(doc), None).await.unwrap(),
            (kind, Bytes::copy_from_slice(bytes)),
            "{doc}"
        );
        let document = library.document(id(doc)).unwrap();
        assert_eq!(
            document.body_file(None).unwrap().name(),
            &FileRole::Body(kind).into()
        );
        assert_eq!(document.store_body(None).await.unwrap().kind(), kind);
    }
}

#[tokio::test]
async fn a_document_keeps_both_its_epub_and_the_pdf_rendered_from_it() {
    use super::BodyKind;
    let cloud = FakeCloud::default();
    let doc = id("doc");
    insert_rendered_epub(&cloud, &doc);
    let blobs = MemoryStore::new();
    let library = reopen(
        &cloud,
        &blobs,
        &SavedState::default(),
        &LibraryOptions::default(),
        this_install(),
    );
    synced(&library).await;

    let item = library.tree().get(doc).unwrap().clone();
    assert_eq!(
        item.body(BodyKind::Epub).unwrap().name,
        FileRole::Body(BodyKind::Epub).into()
    );
    assert_eq!(
        item.body(BodyKind::Pdf).unwrap().size,
        b"the rendered pdf".len() as u64
    );
    assert_eq!(
        library.body(doc, Some(BodyKind::Epub)).await.unwrap().1,
        &b"the epub"[..]
    );
    assert_eq!(
        library.body(doc, Some(BodyKind::Pdf)).await.unwrap().1,
        &b"the rendered pdf"[..]
    );
    assert_eq!(
        library.body(doc, None).await.unwrap(),
        (BodyKind::Epub, Bytes::from_static(b"the epub")),
        "the epub of an epub document, when it has both"
    );

    library.prune_store().await.unwrap();
    assert_eq!(blobs.len(), 2, "both bodies stay in the store");
}

#[tokio::test]
async fn a_document_lists_its_files_and_what_of_them_is_held_here() {
    use super::BodyKind;
    let cloud = FakeCloud::default();
    let doc = id("doc");
    insert_rendered_epub(&cloud, &doc);
    let library = library(&cloud);
    synced(&library).await;

    let item = library.tree().get(doc).unwrap().clone();
    let mut names: Vec<String> = item
        .files
        .iter()
        .map(|file| file.name.display(doc).to_string())
        .collect();
    names.sort_unstable();
    let expected = ["content", "epub", "metadata", "pdf"].map(|suffix| format!("{doc}.{suffix}"));
    assert_eq!(names, expected);
    let listed: u64 = item.files.iter().map(|file| file.size).sum();
    assert_eq!(item.account_size_bytes, listed, "the account's own figure");

    assert_eq!(library.local_size_bytes(doc, &item.files).await.unwrap(), 0);
    library.body(doc, Some(BodyKind::Epub)).await.unwrap();
    assert_eq!(
        library.local_size_bytes(doc, &item.files).await.unwrap(),
        b"the epub".len() as u64,
        "only what the store holds counts"
    );
    assert_matches!(
        library.local_size_bytes(id("nothing"), &[]).await,
        Err(FileError::NotHeld(_))
    );
}

#[tokio::test]
async fn any_file_an_item_lists_is_read_and_held_after() {
    let cloud = FakeCloud::default();
    let doc = id("doc");
    cloud.insert_document(doc.text().as_str(), "a book", b"the pdf");
    let pagedata = FileName::Role(FileRole::PageData);
    let highlights = FileName::Highlights(PageId::named("page"));
    cloud.put_file(
        doc.text().as_str(),
        &pagedata.display(doc).to_string(),
        b"Blank\nGrid\n".to_vec(),
        2_000,
    );
    cloud.put_file(
        doc.text().as_str(),
        &highlights.display(doc).to_string(),
        b"{\"highlights\":[]}".to_vec(),
        2_000,
    );
    let library = library(&cloud);
    synced(&library).await;
    let document = library.document(doc).unwrap();
    let listed = |name: &FileName| {
        let mut files = document.files();
        files.find(|file| file.name() == name).unwrap()
    };

    assert_eq!(
        listed(&pagedata).bytes().await.unwrap(),
        b"Blank\nGrid\n".as_slice()
    );
    assert_eq!(
        listed(&highlights).bytes().await.unwrap(),
        b"{\"highlights\":[]}".as_slice()
    );
    library.client().raw().clear_cache();
    let before = cloud.traffic().blob_reads;
    assert_eq!(
        listed(&pagedata).bytes().await.unwrap(),
        b"Blank\nGrid\n".as_slice()
    );
    assert_eq!(
        cloud.traffic().blob_reads,
        before,
        "the store answered without the account"
    );

    document.purge().unwrap();
    assert_matches!(listed(&pagedata).bytes().await, Err(FileError::NotHeld(_)));
}

#[tokio::test]
async fn pruning_keeps_every_file_an_item_lists() {
    let cloud = FakeCloud::default();
    let doc = id("doc");
    cloud.insert_document(doc.text().as_str(), "a book", b"the pdf");
    let pagedata = FileName::Role(FileRole::PageData);
    let highlights = FileName::Highlights(PageId::named("page"));
    cloud.put_file(
        doc.text().as_str(),
        &pagedata.display(doc).to_string(),
        b"Blank\n".to_vec(),
        2_000,
    );
    cloud.put_file(
        doc.text().as_str(),
        &highlights.display(doc).to_string(),
        b"{\"highlights\":[]}".to_vec(),
        2_000,
    );
    let library = library(&cloud);
    synced(&library).await;
    let document = library.document(doc).unwrap();
    for file in document.files() {
        file.bytes().await.unwrap();
    }

    synced(&library).await;
    library.prune_store().await.unwrap();
    library.client().raw().clear_cache();
    let before = cloud.traffic().blob_reads;
    for file in document.files() {
        file.bytes().await.unwrap();
    }
    assert_eq!(
        cloud.traffic().blob_reads,
        before,
        "the store kept every listed file"
    );
}

#[tokio::test]
async fn a_document_carries_its_content_as_the_account_wrote_it() {
    fn setting<B: Store<Error = Unreachable>>(
        library: &Library<TestEnv<B>>,
    ) -> (String, f64, Option<u32>) {
        let tree = library.tree();
        let content = tree.get(id("doc")).unwrap().content.clone().unwrap();
        let document = content.as_document().unwrap().clone();
        (
            document.font_name().to_owned(),
            document.text_scale(),
            document.line_height(),
        )
    }
    let cloud = FakeCloud::default();
    cloud.insert_document(id("doc").text().as_str(), "a book", b"pdf");
    let library = library(&cloud);
    synced(&library).await;
    // an unset line height reads as the device's own
    assert_eq!(setting(&library).2, None);

    // set again on the tablet, it reaches an item this device already holds
    cloud.edit_content(id("doc").text().as_str(), |content| {
        content["fontName"] = serde_json::json!("EB Garamond");
        content["textScale"] = serde_json::json!(1.5);
    });
    synced(&library).await;
    let (font, scale, _) = setting(&library);
    assert_eq!(font, "EB Garamond");
    assert!((scale - 1.5).abs() < f64::EPSILON);

    // it survives a restart, from the log and from a snapshot
    let mut saved_state = saved_now(&library);
    assert_eq!(
        setting(&reopen(
            &cloud,
            MemoryStore::new(),
            &saved_state,
            &LibraryOptions::default(),
            this_install()
        ))
        .0,
        "EB Garamond"
    );
    saved_state = compacted_now(&library);
    let restarted = reopen(
        &cloud,
        MemoryStore::new(),
        &saved_state,
        &LibraryOptions::default(),
        this_install(),
    );
    assert_eq!(setting(&restarted).0, "EB Garamond");
    let item_ref = restarted.tree().item_ref(id("doc")).unwrap();
    assert!(restarted.client().metadata(item_ref).await.is_ok());
}

#[tokio::test]
async fn pruning_before_any_sync_keeps_the_store() {
    let cloud = FakeCloud::default();
    let blobs = MemoryStore::new();
    blobs.put_now(
        crate::entities::FileHash::of(b"held"),
        Bytes::from_static(b"held"),
    );
    let library = reopen(
        &cloud,
        &blobs,
        &SavedState::default(),
        &LibraryOptions::default(),
        this_install(),
    );
    // no fetch has said where bodies live
    library.prune_store().await.unwrap();
    assert_eq!(blobs.len(), 1);
}

#[tokio::test]
async fn a_queued_edit_survives_a_restart() {
    let cloud = FakeCloud::default();
    cloud.insert_item(id("folder").text().as_str(), "before", Parent::Root);
    let mut saved_state = SavedState::default();
    {
        let library = reopen(
            &cloud,
            MemoryStore::new(),
            &saved_state,
            &LibraryOptions::default(),
            this_install(),
        );
        synced(&library).await;
        library.rename(id("folder"), "after").unwrap();
        assert!(library.has_unsaved());
        saved_state = saved_now(&library);
        assert!(!library.has_unsaved());
    }

    let restarted = reopen(
        &cloud,
        MemoryStore::new(),
        &saved_state,
        &LibraryOptions::default(),
        this_install(),
    );
    assert_eq!(restarted.unsent(), 1);
    assert_eq!(
        restarted.tree().get(id("folder")).unwrap().name.value,
        "after"
    );

    synced(&restarted).await;
    assert_eq!(
        cloud.metadata(id("folder").text().as_str()).unwrap().name(),
        "after"
    );
}

#[tokio::test]
async fn a_restart_from_a_snapshot_starts_warm() {
    let cloud = FakeCloud::default();
    cloud.insert_item(id("folder").text().as_str(), "one", Parent::Root);
    let mut saved_state = SavedState::default();
    {
        let library = reopen(
            &cloud,
            MemoryStore::new(),
            &saved_state,
            &LibraryOptions::default(),
            this_install(),
        );
        synced(&library).await;
        saved_state = compacted_now(&library);
    }

    let restarted = reopen(
        &cloud,
        MemoryStore::new(),
        &saved_state,
        &LibraryOptions::default(),
        this_install(),
    );
    let before = cloud.traffic().blob_reads;
    synced(&restarted).await;
    assert_eq!(
        cloud.traffic().blob_reads,
        before,
        "the snapshot carries the blob cache, so nothing is read twice"
    );
}

#[tokio::test]
async fn saved_state_of_another_version_is_refused() {
    let cloud = FakeCloud::default();
    let library = library(&cloud);
    let folder = library.root().create_folder("queued").id();
    compacted_now(&library);
    library.rename(folder, "queued again").unwrap();
    let saved = saved_now(&library);

    let versioned = |bytes: &[u8], version: u32| {
        let mut value: serde_json::Value = serde_json::from_slice(bytes).unwrap();
        value["version"] = serde_json::json!(version);
        Bytes::from(serde_json::to_vec(&value).unwrap())
    };
    let open = |snapshot: Bytes, log: Vec<Bytes>| {
        load_from(&cloud, &SavedState::new(Some(snapshot), log))
            .err()
            .map(super::LoadFailed::into_parts)
            .map(|(error, _)| error)
    };
    let snapshot = saved.snapshot().unwrap().clone();
    assert!(open(snapshot.clone(), saved.records().to_vec()).is_none());
    for other in [0, 2, 5, 99] {
        assert_matches!(
            open(versioned(&snapshot, other), Vec::new()),
            Some(LoadError::Version { found, expected: 1 }) if found == other
        );
        assert_matches!(
            open(snapshot.clone(), vec![versioned(&saved.records()[0], other)]),
            Some(LoadError::Version { found, expected: 1 }) if found == other
        );
    }
    assert_matches!(
        open(Bytes::from_static(b"not json"), Vec::new()),
        Some(LoadError::Malformed(_))
    );
}

#[tokio::test]
async fn a_write_leaves_the_writer_holding_what_it_wrote() {
    let cloud = FakeCloud::default();
    cloud.insert_document(id("doc").text().as_str(), "a book", b"pdf");
    let library = library(&cloud);
    synced(&library).await;

    library.rename(id("doc"), "renamed").unwrap();
    let made = library.root().create_folder("new").id();
    synced(&library).await;
    let tree = library.tree();
    for item in [id("doc"), made] {
        let entry = cloud.entry(item.text().as_str()).unwrap();
        let item_ref = tree.item_ref(item).expect("the hash the write made");
        assert_eq!(item_ref.hash(), entry.hash);
        assert_eq!(tree.get(item).unwrap().account_size_bytes, entry.size);
        assert!(library.client().metadata(item_ref).await.is_ok());
        let listed: u64 = tree
            .get(item)
            .unwrap()
            .files
            .iter()
            .map(|file| file.size)
            .sum();
        assert_eq!(listed, entry.size, "and the files it lists");
    }

    // the next fetch reads what was written again
    let before = cloud.traffic().blob_reads;
    library.client().raw().clear_cache();
    let outcome = synced(&library).await;
    assert_eq!(outcome.report().discovered, 0, "nothing new");
    assert!(cloud.traffic().blob_reads - before > 1);
    library.client().raw().clear_cache();
    let before = cloud.traffic().blob_reads;
    synced(&library).await;
    assert_eq!(
        cloud.traffic().blob_reads - before,
        0,
        "and after that nothing, since the client holds the root index it wrote"
    );
}

#[tokio::test]
async fn syncs_that_wait_behind_one_pass_share_the_next() {
    let cloud = FakeCloud::default();
    cloud.insert_item(id("folder").text().as_str(), "one", Parent::Root);
    let library = library(&cloud);

    let (first, second, third) = futures_util::future::join3(
        library.sync(&crate::library::SyncOptions::default()),
        library.sync(&crate::library::SyncOptions::default()),
        library.sync(&crate::library::SyncOptions::default()),
    )
    .await;
    assert_eq!(first.unwrap(), up_to_date(1));
    assert_eq!(second.unwrap(), up_to_date(0));
    assert_eq!(third.unwrap(), up_to_date(0));
    assert_eq!(
        cloud.traffic().root_reads,
        2,
        "the third caller's question was answered by the second's pass"
    );
}

#[tokio::test]
async fn a_sync_behind_a_pass_that_read_the_root_earlier_reads_it_again() {
    let cloud = FakeCloud::default();
    cloud.insert_item(id("folder").text().as_str(), "one", Parent::Root);
    let library = library(&cloud);

    let reads = cloud.traffic().root_reads;
    let notified = async {
        // another device writes after the running pass read the root
        while cloud.traffic().root_reads == reads {
            tokio::task::yield_now().await;
        }
        cloud.insert_item(id("late").text().as_str(), "late", Parent::Root);
        library.sync(&crate::library::SyncOptions::default()).await
    };
    let (first, second) = futures_util::future::join(
        library.sync(&crate::library::SyncOptions::default()),
        notified,
    )
    .await;
    first.unwrap();
    second.unwrap();
    assert!(
        library.tree().get(id("late")).is_some(),
        "the call was answered by a pass that read the account before it"
    );
}

#[tokio::test]
async fn a_caller_that_waited_still_sends_what_was_queued_meanwhile() {
    let cloud = FakeCloud::default();
    cloud.insert_item(id("first").text().as_str(), "first", Parent::Root);
    cloud.insert_item(id("second").text().as_str(), "second", Parent::Root);
    let library = library(&cloud);
    synced(&library).await;

    library.rename(id("first"), "first renamed").unwrap();
    let later = async {
        // the first pass is uploading, so it staged before this edit existed
        while cloud.traffic().blob_writes == 0 {
            tokio::task::yield_now().await;
        }
        library.rename(id("second"), "second renamed").unwrap();
        library.sync(&crate::library::SyncOptions::default()).await
    };
    let (first, second) =
        futures_util::future::join(library.sync(&crate::library::SyncOptions::default()), later)
            .await;
    first.unwrap();
    second.unwrap();

    assert_eq!(
        cloud.metadata(id("second").text().as_str()).unwrap().name(),
        "second renamed",
        "an edit made while waiting was answered by a pass that never saw it"
    );
    assert_eq!(library.unsent(), 0);
}

#[tokio::test]
async fn progress_reports_every_item_and_reaches_the_total() {
    let cloud = FakeCloud::default();
    for index in 0..5 {
        cloud.insert_item(
            id(&format!("f{index}")).text().as_str(),
            "one",
            Parent::Root,
        );
    }
    let library = library(&cloud);

    let mut seen = Vec::new();
    library
        .sync_with_progress(&crate::library::SyncOptions::default(), |progress| {
            let super::SyncProgress::Fetching(progress) = progress else {
                panic!("nothing to send");
            };
            assert_eq!(progress.last.is_some(), progress.loaded > 0);
            seen.push((progress.loaded, progress.total, progress.discovered));
            assert!(library.status().is_running());
            assert_eq!(library.status().fetching, Some(progress));
        })
        .await
        .unwrap();
    assert_eq!(seen.len(), 6);
    assert_eq!(
        seen[0],
        (0, 5, 5),
        "the whole account is discovered before an item of it arrives"
    );
    assert_eq!(*seen.last().unwrap(), (5, 5, 5));
    assert_eq!(
        library.status(),
        SyncStatus::default(),
        "and the count goes when the sync does"
    );
}

#[tokio::test]
async fn progress_counts_only_the_items_that_need_reading() {
    let cloud = FakeCloud::default();
    for index in 0..50 {
        let name = format!("f{index}");
        cloud.insert_item(id(&name).text().as_str(), &name, Parent::Root);
    }
    let library = library(&cloud);
    synced(&library).await;
    let fetched = async || {
        let mut seen = Vec::new();
        library
            .sync_with_progress(&crate::library::SyncOptions::default(), |progress| {
                if let super::SyncProgress::Fetching(progress) = progress {
                    seen.push((progress.loaded, progress.total));
                }
            })
            .await
            .unwrap();
        seen
    };
    assert_eq!(fetched().await, [], "nothing to read");

    for name in ["f3", "f7"] {
        cloud.edit_metadata(id(name).text().as_str(), |metadata| metadata.starred = true);
    }
    assert_eq!(fetched().await, [(0, 2), (1, 2), (2, 2)]);
}

#[tokio::test]
async fn a_second_sync_of_an_unchanged_account_discovers_nothing() {
    let cloud = FakeCloud::default();
    cloud.insert_item(id("one").text().as_str(), "one", Parent::Root);
    let library = library(&cloud);
    synced(&library).await;
    // an entry the library does not keep is not new under an unchanged root
    insert_tombstone(&cloud, "tombstone");
    synced(&library).await;

    let mut first = None;
    let outcome = library
        .sync_with_progress(&crate::library::SyncOptions::default(), |progress| {
            if let super::SyncProgress::Fetching(progress) = progress {
                first.get_or_insert(progress.discovered);
            }
        })
        .await
        .unwrap();
    assert_eq!(first, Some(0));
    assert_eq!(outcome.report().discovered, 0);

    // a changed root is counted entry by entry, which finds the moved item and the tombstone
    cloud.edit_metadata(id("one").text().as_str(), |metadata| {
        metadata.name = "renamed".to_owned();
    });
    assert_eq!(synced(&library).await.report().discovered, 2);
}

#[tokio::test]
async fn the_library_fills_while_the_fetch_is_still_running() {
    let cloud = FakeCloud::default();
    for index in 0..300 {
        cloud.insert_item(
            id(&format!("g{index}")).text().as_str(),
            "one",
            Parent::Root,
        );
    }
    let library = library(&cloud);

    let mut sizes = Vec::new();
    library
        .sync_with_progress(&crate::library::SyncOptions::default(), |_| {
            sizes.push(library.tree().len());
        })
        .await
        .unwrap();
    assert_eq!(sizes.len(), 301, "progress still comes per item");
    assert_eq!(
        sizes.last(),
        Some(&300),
        "the whole account by the last report"
    );
    assert_eq!(
        sizes.iter().position(|size| *size > 0),
        Some(32),
        "a reader sees the first items arrive before the rest"
    );
    assert!(sizes.is_sorted());
    let mut steps = sizes.clone();
    steps.dedup();
    // each batch is a quarter of what is shown
    assert!(steps.len() < 15, "shown in {} steps", steps.len());
}

#[tokio::test]
async fn a_transport_failure_leaves_the_library_untouched() {
    let cloud = FakeCloud::default();
    cloud.insert_item(id("folder").text().as_str(), "one", Parent::Root);
    let library = library(&cloud);
    synced(&library).await;
    library.rename(id("folder"), "queued").unwrap();

    cloud.fail_requests(1);
    assert_matches!(
        library
            .sync(&crate::library::SyncOptions::default())
            .await
            .unwrap_err(),
        crate::library::SyncError::Account(_)
    );
    assert_eq!(library.unsent(), 1);
    assert_eq!(
        library.tree().get(id("folder")).unwrap().name.value,
        "queued"
    );

    synced(&library).await;
    assert_eq!(
        cloud.metadata(id("folder").text().as_str()).unwrap().name(),
        "queued"
    );
}

#[tokio::test]
async fn an_item_the_account_dropped_leaves_the_library() {
    let cloud = FakeCloud::default();
    cloud.insert_item(id("doomed").text().as_str(), "one", Parent::Root);
    let library = library(&cloud);
    synced(&library).await;
    assert_eq!(library.tree().len(), 1);

    cloud.remove_item(id("doomed").text().as_str());

    synced(&library).await;
    assert!(library.tree().is_empty());
    assert_eq!(library.unsent(), 0);
}

#[tokio::test]
async fn undoing_a_trash_immediately_is_not_swallowed() {
    let cloud = FakeCloud::default();
    cloud.insert_item(id("doc").text().as_str(), "one", Parent::Root);
    let library = library(&cloud);
    synced(&library).await;

    // both inside one clock millisecond
    library.trash_item(id("doc")).unwrap();
    library.restore_to(id("doc"), Parent::Root).unwrap();
    assert_eq!(
        library.tree().get(id("doc")).unwrap().parent.value,
        Parent::Root
    );

    synced(&library).await;
    assert_eq!(
        cloud.metadata(id("doc").text().as_str()).unwrap().parent(),
        Parent::Root
    );
}

/// no interleaving of local and remote edits leaves an item under a folder that is not there
#[tokio::test]
async fn a_dangling_parent_the_account_already_had_is_shown_stray_and_left_alone() {
    let cloud = FakeCloud::default();
    cloud.insert_item(id("doc").text().as_str(), "one", Parent::Root);
    let elsewhere = ItemId::parse("dddddddd-dddd-4ddd-8ddd-dddddddddddd").unwrap();
    cloud.edit_metadata(id("doc").text().as_str(), |metadata| {
        metadata.parent = Parent::Folder(elsewhere);
    });
    let library = library(&cloud);
    synced(&library).await;

    let tree = library.tree();
    assert!(!tree.in_root(id("doc")) && tree.stray(id("doc")));

    library.rename(id("doc"), "renamed").unwrap();
    synced(&library).await;
    assert_eq!(
        cloud.metadata(id("doc").text().as_str()).unwrap().parent(),
        Parent::Folder(elsewhere),
        "a rename does not silently relocate what it renames"
    );
}

#[tokio::test]
async fn an_offline_edit_to_a_folder_made_offline_needs_no_network_at_all() {
    let cloud = FakeCloud::default();
    let library = library(&cloud);
    let folder = library.root().create_folder("offline").id();
    library.rename(folder, "renamed offline").unwrap();
    library.star(folder, true).unwrap();

    let tree = library.tree();
    assert_eq!(tree.get(folder).unwrap().name.value, "renamed offline");
    assert!(tree.in_root(folder));

    synced(&library).await;
    assert_sound(&cloud);
    let landed = cloud.metadata(folder.text().as_str()).unwrap();
    assert_eq!(landed.name(), "renamed offline");
    assert!(landed.starred());
}

#[tokio::test]
async fn a_starred_item_stays_starred_through_a_first_sync() {
    let cloud = FakeCloud::default();
    cloud.insert_item(id("doc").text().as_str(), "one", Parent::Root);
    cloud.edit_metadata(id("doc").text().as_str(), |metadata| {
        metadata.starred = true;
    });
    let library = library(&cloud);
    synced(&library).await;

    // only a create sets this
    assert!(library.tree().get(id("doc")).unwrap().starred.value);
    library.rename(id("doc"), "renamed").unwrap();
    synced(&library).await;
    assert!(cloud.metadata(id("doc").text().as_str()).unwrap().starred());
}

#[tokio::test]
async fn a_folder_starred_before_it_was_ever_sent_arrives_starred() {
    let cloud = FakeCloud::default();
    let library = library(&cloud);
    let folder = library.root().create_folder("offline").id();
    library.star(folder, true).unwrap();
    synced(&library).await;
    assert!(cloud.metadata(folder.text().as_str()).unwrap().starred());
}

#[tokio::test]
async fn an_unreadable_item_is_skipped_rather_than_failing_the_sync() {
    let cloud = FakeCloud::default();
    cloud.insert_item(id("folder").text().as_str(), "fine", Parent::Root);
    cloud.insert_document(id("no content").text().as_str(), "a book", b"pdf");
    cloud.remove_file_ending(id("no content").text().as_str(), ".content");
    cloud.insert_document(id("no metadata").text().as_str(), "a book", b"pdf");
    cloud.remove_file_ending(id("no metadata").text().as_str(), ".metadata");

    let library = library(&cloud);
    let outcome = library.sync(&crate::library::SyncOptions::default()).await;
    assert!(outcome.is_ok(), "one broken item failed the whole sync");
    assert!(library.tree().get(id("folder")).is_some());
    let SyncOutcome::UpToDate { report } = outcome.unwrap() else {
        panic!("expected nothing to send");
    };
    let mut skipped = report.skipped;
    skipped.sort();
    let mut expected = vec![id("no content"), id("no metadata")];
    expected.sort();
    assert_eq!(skipped, expected);
    // the one whose `.metadata` reads shows what it says, flagged
    assert_eq!(library.tree().len(), 2);
    let shown = library.document(id("no content")).unwrap();
    assert!(shown.unreadable());
    assert_eq!(shown.name(), "a book");
    assert!(!library.folder(id("folder")).unwrap().unreadable());

    // once mended, it reads
    cloud.insert_document(id("no content").text().as_str(), "a book", b"pdf");
    synced(&library).await;
    assert!(!library.document(id("no content")).unwrap().unreadable());
}

#[tokio::test]
async fn an_item_that_stops_reading_shows_as_it_was_last_read_flagged() {
    let cloud = FakeCloud::default();
    cloud.insert_document(id("book").text().as_str(), "a book", b"pdf");
    let library = library(&cloud);
    synced(&library).await;
    cloud.edit_metadata(id("book").text().as_str(), |metadata| {
        metadata.name = "renamed".to_owned();
    });
    cloud.remove_file_ending(id("book").text().as_str(), ".content");

    let outcome = synced(&library).await;
    assert_eq!(outcome.report().skipped(), [id("book")]);
    let shown = library.document(id("book")).unwrap();
    assert!(shown.unreadable());
    assert_eq!(shown.name(), "a book");
    assert!(shown.content().await.is_ok());
}

#[tokio::test]
async fn an_item_never_read_shows_what_its_metadata_says_now() {
    let cloud = FakeCloud::default();
    cloud.insert_document(id("book").text().as_str(), "a book", b"pdf");
    cloud.remove_file_ending(id("book").text().as_str(), ".content");
    let library = library(&cloud);
    synced(&library).await;
    assert_eq!(library.document(id("book")).unwrap().name(), "a book");

    cloud.edit_metadata(id("book").text().as_str(), |metadata| {
        metadata.name = "renamed".to_owned();
    });
    synced(&library).await;
    let shown = library.document(id("book")).unwrap();
    assert!(shown.unreadable());
    assert_eq!(shown.name(), "renamed");
}

#[tokio::test]
async fn a_document_whose_page_id_is_not_a_uuid_is_skipped_and_its_content_says_why() {
    use std::error::Error as _;
    let cloud = FakeCloud::default();
    cloud.insert_item(id("folder").text().as_str(), "fine", Parent::Root);
    cloud.insert_document(id("odd").text().as_str(), "a book", b"pdf");
    cloud.edit_content(id("odd").text().as_str(), |content| {
        content["pages"] = serde_json::json!(["page one"]);
    });

    let library = library(&cloud);
    let SyncOutcome::UpToDate { report } = library
        .sync(&crate::library::SyncOptions::default())
        .await
        .unwrap()
    else {
        panic!("expected nothing to send");
    };
    assert_eq!(report.skipped, vec![id("odd")]);
    assert!(library.tree().get(id("folder")).is_some());
    assert!(library.document(id("odd")).unwrap().unreadable());

    let client = library.client();
    let listed = client.list_refs().await.unwrap().collect::<Vec<_>>();
    let odd = listed.iter().find(|item| item.id() == id("odd")).unwrap();
    let error = client.content(*odd).await.unwrap_err();
    let mut chain = vec![error.to_string()];
    let mut cause = error.source();
    while let Some(inner) = cause {
        chain.push(inner.to_string());
        cause = inner.source();
    }
    let chain = chain.join(": ");
    assert!(
        chain.contains("expected a page id that is a lower-case uuid"),
        "{chain}"
    );
    assert!(chain.contains("page one"), "{chain}");
}

#[tokio::test]
async fn a_tag_added_on_the_tablet_reaches_an_item_already_known() {
    let cloud = FakeCloud::default();
    cloud.insert_document(id("doc").text().as_str(), "a book", b"pdf");
    let library = library(&cloud);
    synced(&library).await;
    assert_eq!(library.tree().get(id("doc")).unwrap().tags().count(), 0);

    cloud.edit_content(id("doc").text().as_str(), |content| {
        content["tags"] = serde_json::json!([{ "name": "to read", "timestamp": 1.0 }]);
    });
    synced(&library).await;
    assert!(
        library
            .tree()
            .get(id("doc"))
            .unwrap()
            .tags()
            .eq(["to read"])
    );
}

#[tokio::test]
async fn an_item_skipped_on_a_push_is_still_reported() {
    let cloud = FakeCloud::default();
    cloud.insert_item(id("folder").text().as_str(), "fine", Parent::Root);
    let library = library(&cloud);
    synced(&library).await;

    library.rename(id("folder"), "renamed").unwrap();
    cloud.insert_document(id("broken").text().as_str(), "a book", b"pdf");
    cloud.remove_file_ending(id("broken").text().as_str(), ".content");
    let SyncOutcome::Synced { sent, report, .. } = synced(&library).await else {
        panic!("expected the rename to be sent");
    };
    assert_eq!(sent, 1);
    assert_eq!(report.skipped, vec![id("broken")]);
}

#[tokio::test]
async fn emptying_the_trash_takes_what_is_in_it_out_of_the_account() {
    let cloud = FakeCloud::default();
    cloud.insert_item(id("kept").text().as_str(), "kept", Parent::Root);
    cloud.insert_document(id("binned").text().as_str(), "binned", b"pdf");
    let library = library(&cloud);
    synced(&library).await;
    library.trash_item(id("binned")).unwrap();
    synced(&library).await;

    assert_eq!(library.purge_trash(), vec![id("binned")]);
    assert!(library.tree().get(id("binned")).is_none(), "gone at once");
    let outcome = synced(&library).await;
    assert_sound(&cloud);
    assert_matches!(outcome, SyncOutcome::Synced { sent: 1, .. });
    assert!(cloud.metadata(id("binned").text().as_str()).is_none());
    assert_eq!(
        cloud.metadata(id("kept").text().as_str()).unwrap().name(),
        "kept",
        "and nothing else went with it"
    );
    assert_eq!(library.unsent(), 0);
}

#[tokio::test]
async fn a_folder_in_the_trash_takes_its_contents_with_it() {
    let cloud = FakeCloud::default();
    cloud.insert_item(id("folder").text().as_str(), "folder", Parent::Root);
    cloud.insert_item(id("inside").text().as_str(), "inside", Parent::Root);
    let library = library(&cloud);
    synced(&library).await;
    library
        .move_to(id("inside"), Parent::Folder(id("folder")))
        .unwrap();
    library.trash_item(id("folder")).unwrap();
    synced(&library).await;

    library.purge_trash();
    synced(&library).await;
    assert_sound(&cloud);
    assert!(cloud.metadata(id("folder").text().as_str()).is_none());
    assert!(cloud.metadata(id("inside").text().as_str()).is_none());
}

#[tokio::test]
async fn a_purge_removes_an_item_outside_the_trash_and_refuses_an_unknown_one() {
    let cloud = FakeCloud::default();
    cloud.insert_item(id("kept").text().as_str(), "kept", Parent::Root);
    let library = library(&cloud);
    synced(&library).await;

    assert_matches!(
        library.purge(id("unknown")),
        Err(crate::library::NotHeld(unknown)) if unknown == id("unknown")
    );
    assert_eq!(library.unsent(), 0);
    let before = cloud.traffic().root_writes;
    synced(&library).await;
    assert_eq!(
        cloud.traffic().root_writes,
        before,
        "a refused purge sends nothing"
    );

    library.purge(id("kept")).unwrap();
    assert!(library.tree().get(id("kept")).is_none());
    synced(&library).await;
    assert_sound(&cloud);
    assert!(cloud.metadata(id("kept").text().as_str()).is_none());
}

/// put an item into `folder` from another device
fn put_late_arrival(cloud: &FakeCloud, folder: &ItemId) {
    cloud.insert_item(
        id("late").text().as_str(),
        "late arrival",
        Parent::Folder(*folder),
    );
}

/// an account with `folder` at the root holding `inner`, which holds `doc`
fn nested(cloud: &FakeCloud) {
    cloud.insert_item(id("folder").text().as_str(), "folder", Parent::Root);
    cloud.insert_item(
        id("inner").text().as_str(),
        "inner",
        Parent::Folder(id("folder")),
    );
    cloud.insert_item(
        id("doc").text().as_str(),
        "doc",
        Parent::Folder(id("inner")),
    );
}

#[tokio::test]
async fn a_purge_of_a_folder_leaves_what_is_inside_stray() {
    let cloud = FakeCloud::default();
    nested(&cloud);
    let library = library(&cloud);
    synced(&library).await;

    library.purge(id("folder")).unwrap();
    assert!(
        library.tree().stray(id("inner")),
        "shown stray before the sync"
    );
    synced(&library).await;
    assert!(cloud.metadata(id("folder").text().as_str()).is_none());
    assert_eq!(
        cloud
            .metadata(id("inner").text().as_str())
            .unwrap()
            .parent(),
        Parent::Folder(id("folder"))
    );
    let tree = library.tree();
    assert!(!tree.in_root(id("inner")) && tree.stray(id("inner")));
    assert!(!tree.in_root(id("doc")) && !tree.stray(id("doc")));
}

#[tokio::test]
async fn a_purge_all_purges_a_nested_folder() {
    let cloud = FakeCloud::default();
    nested(&cloud);
    cloud.insert_item(id("aside").text().as_str(), "aside", Parent::Root);
    let library = library(&cloud);
    synced(&library).await;

    library.purge_all(id("folder")).unwrap();
    assert!(library.tree().get(id("doc")).is_none());
    synced(&library).await;
    assert_sound(&cloud);
    for gone in ["folder", "inner", "doc"] {
        assert!(cloud.metadata(id(gone).text().as_str()).is_none());
    }
    assert!(cloud.metadata(id("aside").text().as_str()).is_some());
    assert_eq!(library.unsent(), 0);
}

#[tokio::test]
async fn a_purge_all_keeps_an_item_another_device_moved_out_before_the_send() {
    let cloud = FakeCloud::default();
    nested(&cloud);
    let library = library(&cloud);
    synced(&library).await;

    library.purge_all(id("folder")).unwrap();
    cloud.edit_metadata(id("doc").text().as_str(), |metadata| {
        metadata.parent = Parent::Root;
        metadata.last_modified = 9000;
    });
    let outcome = synced(&library).await;
    assert_sound(&cloud);
    let lost = outcome.report().lost_edits();
    assert_eq!(lost.len(), 1);
    assert_eq!(lost[0].id(), id("doc"));
    assert_eq!(lost[0].reason(), LostReason::MovedOut);
    assert!(cloud.metadata(id("inner").text().as_str()).is_none());
    assert_eq!(
        cloud.metadata(id("doc").text().as_str()).unwrap().parent(),
        Parent::Root
    );
    let tree = library.tree();
    assert!(tree.in_root(id("doc")) && !tree.stray(id("doc")));
    assert_eq!(library.unsent(), 0);
}

#[tokio::test]
async fn a_purge_all_keeps_an_item_another_device_moved_under_a_document() {
    let cloud = FakeCloud::default();
    nested(&cloud);
    cloud.insert_document(id("book").text().as_str(), "book", b"pdf");
    cloud.edit_metadata(id("book").text().as_str(), |metadata| {
        metadata.parent = Parent::Folder(id("folder"));
    });
    let library = library(&cloud);
    synced(&library).await;

    library.purge_all(id("folder")).unwrap();
    cloud.edit_metadata(id("doc").text().as_str(), |metadata| {
        metadata.parent = Parent::Folder(id("book"));
        metadata.last_modified = 9000;
    });
    let outcome = synced(&library).await;
    assert!(cloud.is_whole());
    let lost = outcome.report().lost_edits();
    assert_eq!(lost.len(), 1);
    assert_eq!(lost[0].id(), id("doc"));
    assert_eq!(lost[0].reason(), LostReason::MovedOut);
    assert!(cloud.metadata(id("book").text().as_str()).is_none());
    assert!(cloud.metadata(id("doc").text().as_str()).is_some());
    let tree = library.tree();
    assert!(!tree.in_root(id("doc")) && tree.stray(id("doc")));
    assert_eq!(library.unsent(), 0);
}

#[tokio::test]
async fn a_purge_all_keeps_an_item_whose_folder_another_device_purged() {
    let cloud = FakeCloud::default();
    nested(&cloud);
    let library = library(&cloud);
    synced(&library).await;

    library.purge_all(id("folder")).unwrap();
    cloud.remove_item(id("inner").text().as_str());
    let outcome = synced(&library).await;
    assert!(cloud.is_whole());
    let lost = outcome.report().lost_edits();
    assert_eq!(lost.len(), 1);
    assert_eq!(lost[0].id(), id("doc"));
    assert_eq!(lost[0].reason(), LostReason::FolderPurged);
    assert!(cloud.metadata(id("folder").text().as_str()).is_none());
    assert!(cloud.metadata(id("doc").text().as_str()).is_some());
    let tree = library.tree();
    assert!(!tree.in_root(id("doc")) && tree.stray(id("doc")));
    assert_eq!(library.unsent(), 0);
}

#[tokio::test]
async fn a_trash_purge_keeps_an_item_whose_folder_another_device_purged() {
    let cloud = FakeCloud::default();
    cloud.insert_item(id("binned").text().as_str(), "binned", Parent::Trash);
    cloud.insert_item(
        id("doc").text().as_str(),
        "doc",
        Parent::Folder(id("binned")),
    );
    let library = library(&cloud);
    synced(&library).await;

    library.purge_trash();
    cloud.remove_item(id("binned").text().as_str());
    let outcome = synced(&library).await;
    assert!(cloud.is_whole());
    let lost = outcome.report().lost_edits();
    assert_eq!(lost.len(), 1);
    assert_eq!(lost[0].id(), id("doc"));
    assert_eq!(lost[0].reason(), LostReason::FolderPurged);
    assert!(cloud.metadata(id("doc").text().as_str()).is_some());
    let tree = library.tree();
    assert!(!tree.in_root(id("doc")) && tree.stray(id("doc")));
    assert_eq!(library.unsent(), 0);
}

#[tokio::test]
async fn a_purge_of_trashed_items_takes_exactly_them_in_one_write() {
    let cloud = FakeCloud::default();
    cloud.insert_item(id("binned").text().as_str(), "binned", Parent::Trash);
    cloud.insert_item(
        id("inside").text().as_str(),
        "inside",
        Parent::Folder(id("binned")),
    );
    cloud.insert_item(id("also").text().as_str(), "also", Parent::Trash);
    cloud.insert_item(id("kept").text().as_str(), "kept", Parent::Trash);
    cloud.insert_item(id("out").text().as_str(), "out", Parent::Root);
    let library = library(&cloud);
    synced(&library).await;
    let trash = library.trash();

    assert_eq!(
        trash.purge_items(&[id("also"), id("out")]),
        Err(crate::library::PurgeError::NotInTrash(id("out")))
    );
    assert_eq!(
        trash.purge_items(&[id("unknown")]),
        Err(crate::library::PurgeError::NotHeld(id("unknown")))
    );
    assert_eq!(library.unsent(), 0, "a refused purge queues nothing");

    trash
        .purge_items(&[id("inside"), id("also"), id("also")])
        .unwrap();
    let before = cloud.traffic().root_writes;
    synced(&library).await;
    assert_eq!(cloud.traffic().root_writes, before + 1);
    assert_sound(&cloud);
    for gone in ["inside", "also"] {
        assert!(cloud.metadata(id(gone).text().as_str()).is_none(), "{gone}");
    }
    for kept in ["binned", "kept", "out"] {
        assert!(cloud.metadata(id(kept).text().as_str()).is_some(), "{kept}");
    }
}

#[tokio::test]
async fn a_purge_all_does_not_purge_an_item_another_device_moved_in() {
    let cloud = FakeCloud::default();
    nested(&cloud);
    let library = library(&cloud);
    synced(&library).await;

    library.purge_all(id("folder")).unwrap();
    put_late_arrival(&cloud, &id("inner"));
    synced(&library).await;
    assert!(cloud.metadata(id("inner").text().as_str()).is_none());
    assert!(cloud.metadata(id("late").text().as_str()).is_some());
    let tree = library.tree();
    assert!(!tree.in_root(id("late")) && tree.stray(id("late")));
}

#[tokio::test]
async fn a_purge_all_ends_in_a_parent_cycle() {
    let cloud = FakeCloud::default();
    cloud.insert_item(id("a").text().as_str(), "a", Parent::Folder(id("b")));
    cloud.insert_item(id("b").text().as_str(), "b", Parent::Folder(id("a")));
    cloud.insert_item(id("c").text().as_str(), "c", Parent::Folder(id("a")));
    let library = library(&cloud);
    synced(&library).await;

    library.purge_all(id("a")).unwrap();
    synced(&library).await;
    assert!(cloud.named_items().is_empty(), "the cycle is taken along");
}

#[tokio::test]
async fn a_folder_emptied_in_the_same_push_still_goes() {
    let cloud = FakeCloud::default();
    cloud.insert_item(id("folder").text().as_str(), "folder", Parent::Root);
    cloud.insert_item(id("doc").text().as_str(), "doc", Parent::Root);
    let library = library(&cloud);
    synced(&library).await;
    library
        .move_to(id("doc"), Parent::Folder(id("folder")))
        .unwrap();
    library.trash_item(id("folder")).unwrap();
    synced(&library).await;

    library.restore_to(id("doc"), Parent::Root).unwrap();
    library.purge_trash();
    synced(&library).await;
    assert_sound(&cloud);
    assert!(cloud.metadata(id("folder").text().as_str()).is_none());
    assert_eq!(
        cloud.metadata(id("doc").text().as_str()).unwrap().parent(),
        Parent::Root
    );
}

#[tokio::test]
async fn a_delete_writes_down_the_root_it_replaced() {
    let cloud = FakeCloud::default();
    cloud.insert_item(id("binned").text().as_str(), "binned", Parent::Trash);
    cloud.insert_item(id("kept").text().as_str(), "kept", Parent::Root);
    let library = library(&cloud);
    synced(&library).await;
    let before = library.client().refresh().await.unwrap();

    library.purge_trash();
    let outcome = synced(&library).await;
    let backup = outcome.report().replaced_root.unwrap();
    assert_eq!(backup.hash, before.hash);
    assert_eq!(backup.generation, before.generation);
    assert!(library.root_history().eq([backup]));

    // a push that deletes nothing leaves the history alone
    library.rename(id("kept"), "renamed").unwrap();
    synced(&library).await;
    assert_eq!(library.root_history().len(), 1);
}

#[tokio::test]
async fn signing_out_empties_the_store() {
    let cloud = FakeCloud::default();
    for index in 0..4 {
        cloud.insert_document(id(&format!("d{index}")).text().as_str(), "a book", b"pdf");
    }
    let blobs = MemoryStore::new();
    let library = reopen(
        &cloud,
        &blobs,
        &SavedState::default(),
        &LibraryOptions::default(),
        this_install(),
    );
    synced(&library).await;
    library.body(id("d0"), None).await.unwrap();
    library.rename(id("d1"), "queued").unwrap();
    assert!(!blobs.is_empty());
    let client = std::sync::Arc::clone(library.client());
    assert_ne!(client.platform().state().saved(), SavedState::default());

    library.sign_out().await.unwrap();
    assert!(blobs.is_empty());
    assert_eq!(client.platform().state().saved(), SavedState::default());
}

#[tokio::test]
async fn a_shared_library_signs_out_once_nothing_else_holds_it() {
    let cloud = FakeCloud::default();
    cloud.insert_document(id("doc").text().as_str(), "a book", b"pdf");
    let blobs = MemoryStore::new();
    let shared = std::sync::Arc::new(reopen(
        &cloud,
        &blobs,
        &SavedState::default(),
        &LibraryOptions::default(),
        this_install(),
    ));
    synced(&shared).await;
    let document = shared.document(id("doc")).unwrap();
    document.body(None).await.unwrap();

    let shared = std::sync::Arc::try_unwrap(shared).expect_err("the document holds the library");
    drop(document);
    let library = std::sync::Arc::into_inner(shared).unwrap();
    library.sign_out().await.unwrap();
    assert!(blobs.is_empty());
}

#[tokio::test]
async fn files_read_through_the_client_write_nothing_after_signing_out() {
    let cloud = FakeCloud::default();
    let listed = cloud.insert_document(id("doc").text().as_str(), "a book", b"pdf");
    let library = reopen(
        &cloud,
        MemoryStore::new(),
        &SavedState::default(),
        &LibraryOptions::default(),
        this_install(),
    );
    synced(&library).await;
    let client = std::sync::Arc::clone(library.client());
    let document: crate::DocumentRef = crate::ItemRef::assume(id("doc"), listed);
    let mut content = client.content(document).await.unwrap();
    let mut metadata = client.metadata(document).await.unwrap();
    content.add_tag("kept");
    metadata.set_starred(true);
    let before = cloud.traffic();

    library.sign_out().await.unwrap();
    let pushed = content.push(crate::OnConflict::Merge).await.unwrap_err();
    assert!(pushed.is_unauthorized(), "{pushed:?}");
    let pulled = content.pull().await.unwrap_err();
    assert!(pulled.is_unauthorized(), "{pulled:?}");
    let mut batch = client.batch();
    batch.add(&mut metadata).unwrap();
    let batched = batch.push(crate::OnConflict::Merge).await.unwrap_err();
    assert!(batched.is_unauthorized(), "{batched:?}");
    assert!(content.has_edits() && metadata.has_edits());
    let after = cloud.traffic();
    assert_eq!(
        (after.root_reads, after.root_writes, after.blob_writes),
        (before.root_reads, before.root_writes, before.blob_writes),
    );
    assert_eq!(cloud.entry(id("doc").text().as_str()).unwrap().hash, listed);
}

#[tokio::test]
async fn a_download_in_flight_at_sign_out_stores_nothing() {
    let cloud = FakeCloud::default();
    let listed = cloud.insert_document(id("doc").text().as_str(), "a book", b"pdf");
    let blobs = MemoryStore::new();
    let library = reopen(
        &cloud,
        &blobs,
        &SavedState::default(),
        &LibraryOptions::default(),
        this_install(),
    );
    synced(&library).await;
    let client = std::sync::Arc::clone(library.client());
    let document: crate::DocumentRef = crate::ItemRef::assume(id("doc"), listed);
    let body = crate::FileHash::of(b"pdf");
    cloud.stall_reads_of(body);

    let signing_out = async {
        library.sign_out().await.unwrap();
        cloud.let_go(body);
    };
    let (stored, ()) = tokio::join!(client.store_body(document, None), signing_out);
    assert!(blobs.is_empty());
    assert!(stored.unwrap_err().is_unauthorized());
}

#[tokio::test]
async fn a_read_in_flight_at_sign_out_is_not_kept_for_later_reads() {
    let cloud = FakeCloud::default();
    let listed = cloud.insert_document(id("doc").text().as_str(), "a book", b"pdf");
    let library = reopen(
        &cloud,
        MemoryStore::new(),
        &SavedState::default(),
        &LibraryOptions::default(),
        this_install(),
    );
    synced(&library).await;
    let client = std::sync::Arc::clone(library.client());
    let document: crate::DocumentRef = crate::ItemRef::assume(id("doc"), listed);
    let held = client.raw().item_index(document).await.unwrap();
    let file = held
        .get(&FileName::Role(FileRole::Metadata))
        .unwrap()
        .clone();
    client.raw().clear_cache();
    cloud.stall_reads_of(file.hash);

    let signing_out = async {
        library.sign_out().await.unwrap();
        cloud.let_go(file.hash);
    };
    let (read, ()) = tokio::join!(client.raw().blob(&file), signing_out);
    read.unwrap();
    let again = client.raw().blob(&file).await.unwrap_err();
    assert!(again.is_unauthorized(), "{again:?}");
}

#[tokio::test]
async fn a_folder_cannot_be_moved_inside_itself() {
    let cloud = FakeCloud::default();
    cloud.insert_item(id("outer").text().as_str(), "outer", Parent::Root);
    cloud.insert_item(id("inner").text().as_str(), "inner", Parent::Root);
    let library = library(&cloud);
    synced(&library).await;
    assert!(
        library
            .move_to(id("inner"), Parent::Folder(id("outer")))
            .is_ok()
    );

    assert!(
        library
            .move_to(id("outer"), Parent::Folder(id("inner")))
            .is_err()
    );
    assert!(
        library
            .move_to(id("outer"), Parent::Folder(id("outer")))
            .is_err()
    );
    let tree = library.tree();
    assert!(tree.in_root(id("outer")));
    assert!(tree.in_root(id("inner")));
    assert_eq!(library.unsent(), 1);
}

#[tokio::test]
async fn an_undo_restores_into_a_folder_unless_it_is_in_the_trash() {
    let cloud = FakeCloud::default();
    cloud.insert_item(id("folder").text().as_str(), "folder", Parent::Root);
    cloud.insert_item(id("binned").text().as_str(), "binned", Parent::Trash);
    cloud.insert_item(id("doc").text().as_str(), "doc", Parent::Trash);
    let library = library(&cloud);
    synced(&library).await;

    library
        .restore_to(id("doc"), Parent::Folder(id("folder")))
        .unwrap();
    assert_eq!(
        library.tree().get(id("doc")).unwrap().parent.value,
        Parent::Folder(id("folder"))
    );
    library.trash_item(id("doc")).unwrap();
    assert_matches!(
        library.restore_to(id("doc"), Parent::Folder(id("binned"))),
        Err(crate::library::RestoreError::ParentInTrash { .. }),
        "a folder in the trash is not somewhere to restore to"
    );
    assert_eq!(
        library.tree().get(id("doc")).unwrap().parent.value,
        Parent::Trash
    );
}

#[tokio::test]
async fn a_sync_somebody_asked_for_runs_its_own_pass() {
    let cloud = FakeCloud::default();
    cloud.insert_item(id("folder").text().as_str(), "one", Parent::Root);
    let library = library(&cloud);

    let (first, second) = futures_util::future::join(
        library.sync(&crate::library::SyncOptions::default()),
        library.sync(&crate::library::SyncOptions {
            join_running: false,
        }),
    )
    .await;
    first.unwrap();
    second.unwrap();
    assert_eq!(cloud.traffic().root_reads, 2);
}

#[tokio::test]
async fn a_page_turn_moves_a_document_up_without_touching_its_name() {
    let cloud = FakeCloud::default();
    cloud.insert_document(id("doc").text().as_str(), "a book", b"pdf");
    let library = library(&cloud);
    synced(&library).await;
    let before = library.tree().get(id("doc")).unwrap().clone();

    library.set_last_opened_page(id("doc"), 3).unwrap();
    let after = library.tree().get(id("doc")).unwrap().clone();
    assert!(after.modified_at() > before.modified_at());
    assert_eq!(after.name, before.name);
}

/// a library with a fetched account, a push, a delete and edits still queued
async fn busy_library(cloud: &FakeCloud) -> Library<TestEnv> {
    cloud.insert_item(id("folder").text().as_str(), "folder", Parent::Root);
    cloud.insert_document(id("doc").text().as_str(), "a book", b"pdf");
    cloud.insert_item(id("binned").text().as_str(), "binned", Parent::Trash);
    let library = library(cloud);
    synced(&library).await;
    library.rename(id("doc"), "renamed").unwrap();
    library.purge(id("binned")).unwrap();
    synced(&library).await;
    library
        .move_to(id("doc"), Parent::Folder(id("folder")))
        .unwrap();
    library.star(id("folder"), true).unwrap();
    library.root().create_folder("made here");
    library
}

/// assert a reopened library agrees with the live one
fn assert_same_library<B: Store<Error = Unreachable>, C: Store<Error = Unreachable>>(
    live: &Library<TestEnv<B>>,
    reopened: &Library<TestEnv<C>>,
) {
    assert_eq!(*reopened.tree(), *live.tree());
    assert_eq!(reopened.unsent(), live.unsent());
    assert_eq!(reopened.last_synced_at(), live.last_synced_at());
    assert!(reopened.root_history().eq(live.root_history()));
}

/// a library of a client of `device`, loaded from `saved`
fn loaded_from(
    device: &str,
    saved: SavedState,
) -> Result<Library<TestEnv>, super::LoadFailed<TestEnv>> {
    let env = TestEnv::new(FakeCloud::default())
        .with_state(std::sync::Arc::new(crate::fake::TestState::holding(saved)));
    let client = crate::fake::from_session(env, crate::fake::session_of(device), &options());
    Library::load(client, &LibraryOptions::default())
        .now_or_never()
        .expect("a load from memory is ready")
}

#[tokio::test]
async fn state_saved_under_another_device_is_cleared_and_the_library_starts_empty() {
    let library = loaded_from("phone", SavedState::default()).unwrap();
    library.compact().await.unwrap();
    let snapshot_only = saved_by(&library);
    assert!(snapshot_only.snapshot().is_some());
    let fresh = loaded_from("a-device", snapshot_only).unwrap();
    assert_eq!(fresh.tree().items().count(), 0);
    assert!(saved_by(&fresh).is_empty());

    let library = loaded_from("phone", SavedState::default()).unwrap();
    library.root().create_folder("made");
    library.save().await.unwrap();
    let log_only = saved_by(&library);
    let held = MemoryStore::new();
    let blob =
        crate::platform::Blob::new(crate::FileHash::of(b"kept"), Bytes::from_static(b"kept"));
    held.put(&[blob]).await.unwrap();
    let env = TestEnv::with_store(FakeCloud::default(), held).with_state(state_holding(&log_only));
    let client = crate::fake::from_session(env, crate::fake::session_of("a-device"), &options());
    let fresh = Library::load(client, &LibraryOptions::default())
        .await
        .unwrap();
    assert_eq!(fresh.tree().items().count(), 0);
    assert!(saved_by(&fresh).is_empty());
    assert_eq!(
        fresh
            .store()
            .has(&[crate::FileHash::of(b"kept")])
            .await
            .unwrap(),
        [true],
        "the blobs stay"
    );
    fresh.root().create_folder("mine");
    fresh.save().await.unwrap();
    let reopened = loaded_from("a-device", saved_by(&fresh)).unwrap();
    assert_eq!(reopened.tree().items().count(), 1);
    let reopened = loaded_from("phone", log_only).unwrap();
    assert_eq!(reopened.tree().items().count(), 1);
}

/// a library of `account` on the device `a-device`, loaded from `saved`
fn loaded_for(account: &str, saved: SavedState) -> Library<TestEnv> {
    let env = TestEnv::new(FakeCloud::default())
        .with_state(std::sync::Arc::new(crate::fake::TestState::holding(saved)));
    let session = crate::fake::session_for("a-device", account);
    let client = crate::fake::from_session(env, session, &options());
    Library::load(client, &LibraryOptions::default())
        .now_or_never()
        .expect("a load from memory is ready")
        .unwrap()
}

#[tokio::test]
async fn state_saved_for_another_account_on_the_same_device_is_cleared() {
    let library = loaded_for("auth0|one", SavedState::default());
    library.root().create_folder("made");
    library.save().await.unwrap();
    let log_only = saved_by(&library);
    library.compact().await.unwrap();
    let snapshot_only = saved_by(&library);
    assert!(snapshot_only.snapshot().is_some() && log_only.snapshot().is_none());
    for saved in [log_only, snapshot_only] {
        let other = loaded_for("auth0|two", saved.clone());
        assert_eq!(other.tree().items().count(), 0);
        assert!(saved_by(&other).is_empty());
        let same = loaded_for("auth0|one", saved.clone());
        assert_eq!(same.tree().items().count(), 1);
        // a client whose account is not known is told by its device alone, and what it saves
        // stays the account's
        let unknown = loaded_from("a-device", saved).unwrap();
        assert_eq!(unknown.tree().items().count(), 1);
        unknown.compact().await.unwrap();
        let other = loaded_for("auth0|two", saved_by(&unknown));
        assert_eq!(other.tree().items().count(), 0);
    }
}

#[tokio::test]
async fn state_that_names_no_account_loads_and_is_the_accounts_from_its_next_edit_on() {
    let earlier = loaded_from("a-device", SavedState::default()).unwrap();
    earlier.root().create_folder("made");
    earlier.save().await.unwrap();
    let log_only = saved_by(&earlier);
    earlier.compact().await.unwrap();
    for saved in [log_only, saved_by(&earlier)] {
        let library = loaded_for("auth0|one", saved);
        assert_eq!(library.tree().items().count(), 1);
        library.root().create_folder("another");
        library.save().await.unwrap();
        let same = loaded_for("auth0|one", saved_by(&library));
        assert_eq!(same.tree().items().count(), 2);
        let other = loaded_for("auth0|two", saved_by(&library));
        assert_eq!(other.tree().items().count(), 0);
    }
}

#[tokio::test]
async fn a_session_of_another_account_than_the_loaded_state_names_is_refused() {
    let library = loaded_for("auth0|one", SavedState::default());
    library.root().create_folder("made");
    library.save().await.unwrap();
    let library = loaded_from("a-device", saved_by(&library)).unwrap();
    let error = library
        .client()
        .set_session(crate::fake::session_for("a-device", "auth0|two"))
        .unwrap_err();
    assert_matches!(error, crate::SetSessionError::OtherAccount(_));
    library
        .client()
        .set_session(crate::fake::session_for("a-device", "auth0|one"))
        .unwrap();
}

#[tokio::test]
async fn state_is_an_accounts_once_a_later_session_names_it() {
    for compacted in [false, true] {
        let library = loaded_from("a-device", SavedState::default()).unwrap();
        library.root().create_folder("made");
        library.save().await.unwrap();
        let session = crate::fake::session_for("a-device", "auth0|one");
        library.client().set_session(session).unwrap();
        library.save().await.unwrap();
        library.root().create_folder("another");
        library.save().await.unwrap();
        if compacted {
            library.compact().await.unwrap();
        }
        let same = loaded_for("auth0|one", saved_by(&library));
        assert_eq!(same.tree().items().count(), 2);
        let other = loaded_for("auth0|two", saved_by(&library));
        assert_eq!(other.tree().items().count(), 0);
    }
}

#[tokio::test]
async fn a_load_that_cannot_clear_another_devices_state_gives_the_client_back() {
    let library = loaded_from("phone", SavedState::default()).unwrap();
    library.root().create_folder("made");
    library.save().await.unwrap();
    let state = state_holding(&saved_by(&library));
    state.fail_writes(true);
    let env = TestEnv::new(FakeCloud::default()).with_state(state);
    let client = crate::fake::from_session(env, crate::fake::session_of("a-device"), &options());
    let failed = Library::load(client, &LibraryOptions::default())
        .await
        .unwrap_err();
    assert_matches!(failed.error(), LoadError::State(_));
}

#[test]
fn a_log_that_does_not_start_with_its_device_is_refused() {
    let unnamed = |seq| {
        let entry = super::journal::Entry::CopyClosed {
            id: id("doc"),
            file: super::document::EditableFile::Page(PageId::named("page")),
            counter: None,
        };
        let record = super::journal::Record {
            version: super::journal::FORMAT_VERSION,
            seq,
            entry,
        };
        Bytes::from(record.write())
    };
    let loaded = loaded_from("a-device", SavedState::new(None, vec![unnamed(1)]));
    assert_matches!(
        loaded,
        Err(failed) if matches!(failed.error(), LoadError::Malformed(_))
    );
    // an entry of earlier builds that reads as nothing does not name the device either
    let saving = Bytes::from_static(br#"{"version":1,"seq":1,"entry":"Saving"}"#);
    let loaded = loaded_from("a-device", SavedState::new(None, vec![saving, unnamed(2)]));
    assert_matches!(
        loaded,
        Err(failed) if matches!(failed.error(), LoadError::Malformed(_))
    );
}

#[tokio::test]
async fn a_library_saves_itself_and_loads_from_what_it_saved() {
    let cloud = FakeCloud::default();
    let _saved_state = SavedState::default();
    let library = busy_library(&cloud).await;
    let reopen = |saved: SavedState| {
        let env = TestEnv::new(cloud.clone())
            .with_state(std::sync::Arc::new(crate::fake::TestState::holding(saved)));
        let client = crate::fake::from_session(env, crate::fake::given_session(), &options());
        Library::load(client, &LibraryOptions::default())
            .now_or_never()
            .unwrap()
            .unwrap()
    };
    library.save().await.unwrap();
    assert!(!library.has_unsaved());
    assert_same_library(&library, &reopen(saved_by(&library)));

    library.compact().await.unwrap();
    let compacted = saved_by(&library);
    assert!(compacted.snapshot().is_some() && compacted.records().is_empty());
    library.rename(id("folder"), "after").unwrap();
    library.save().await.unwrap();
    assert_eq!(saved_by(&library).records().len(), 1);
    assert_same_library(&library, &reopen(saved_by(&library)));
}

#[tokio::test]
async fn a_saved_library_loads_offline_into_a_client_of_a_device_token() {
    let cloud = FakeCloud::default();
    cloud.insert_item(id("folder").text().as_str(), "notes", Parent::Root);
    let library = library(&cloud);
    synced(&library).await;
    let saved = saved_now(&library);
    drop(library);

    cloud.revoke_device();
    cloud.fail_requests(u64::MAX);
    let device = crate::auth::DeviceToken::parse(crate::fake::DEVICE_TOKEN).unwrap();
    let env = TestEnv::new(cloud.clone()).with_state(state_holding(&saved));
    let client = crate::fake::of_device(env, &device, &options());
    client.raw().set_install(this_install());
    let reopened = Library::load(client, &LibraryOptions::default())
        .now_or_never()
        .expect("a load from memory is ready")
        .expect("what was saved opens");
    assert_eq!(
        reopened.tree().get(id("folder")).unwrap().name.value,
        "notes"
    );
    assert_eq!(cloud.traffic().session_fetches, 0);
}

#[tokio::test]
async fn a_sync_saves_before_it_sends_and_after_it_lands() {
    let cloud = FakeCloud::default();
    cloud.insert_item(id("folder").text().as_str(), "before", Parent::Root);
    let library = library(&cloud);
    synced(&library).await;
    let state = std::sync::Arc::clone(library.client().platform().state());
    let writes = state.writes();
    library.rename(id("folder"), "renamed").unwrap();
    synced(&library).await;
    assert_eq!(
        state.writes(),
        writes + 2,
        "the rename, then what the sync landed"
    );
    assert!(!library.has_unsaved());
    let reopened = load_from(
        &cloud,
        &SavedState::new(None, state.saved().records().to_vec()),
    )
    .unwrap();
    assert_eq!(reopened.tree().get(id("folder")).unwrap().name(), "renamed");
}

#[tokio::test]
async fn an_edit_that_cannot_be_saved_is_not_sent() {
    let cloud = FakeCloud::default();
    cloud.insert_item(id("folder").text().as_str(), "before", Parent::Root);
    let library = library(&cloud);
    synced(&library).await;
    let state = std::sync::Arc::clone(library.client().platform().state());
    state.fail_writes(true);
    library.rename(id("folder"), "renamed").unwrap();
    let root_writes = cloud.traffic().root_writes;
    assert_matches!(
        library.sync(&crate::library::SyncOptions::default()).await,
        Err(super::SyncError::Save(Unreachable))
    );
    assert_matches!(
        library
            .sync_until_sent(std::time::Duration::from_secs(1))
            .await,
        Err(super::UntilSentError::Sync(super::SyncError::Save(
            Unreachable
        )))
    );
    assert_matches!(library.save().await, Err(Unreachable));
    assert_eq!(cloud.traffic().root_writes, root_writes, "nothing was sent");
    assert_eq!(
        cloud.metadata(id("folder").text().as_str()).unwrap().name(),
        "before"
    );
    assert_eq!(
        library.status().last_failure.map(|failure| failure.kind),
        Some(SyncFailureKind::Other)
    );

    state.fail_writes(false);
    synced(&library).await;
    assert_eq!(
        cloud.metadata(id("folder").text().as_str()).unwrap().name(),
        "renamed"
    );
    let reopened = load_from(&cloud, &state.saved()).unwrap();
    assert_eq!(reopened.tree().get(id("folder")).unwrap().name(), "renamed");
}

#[tokio::test]
async fn a_sync_replaces_a_long_log_with_a_snapshot() {
    let cloud = FakeCloud::default();
    cloud.insert_item(id("folder").text().as_str(), "before", Parent::Root);
    let library = library(&cloud);
    synced(&library).await;
    let long = "a long name ".repeat(100);
    for round in 0..1000 {
        library
            .rename(id("folder"), &format!("{long}{round}"))
            .unwrap();
    }
    library.save().await.unwrap();
    let state = std::sync::Arc::clone(library.client().platform().state());
    assert!(state.saved().snapshot().is_none());
    synced(&library).await;
    let saved = state.saved();
    assert!(saved.snapshot().is_some() && saved.records().is_empty());
    library.rename(id("folder"), "short").unwrap();
    synced(&library).await;
    assert!(
        !state.saved().records().is_empty(),
        "a short log stays a log"
    );
}

#[tokio::test]
async fn a_save_that_cannot_add_records_saves_a_snapshot_instead() {
    let cloud = FakeCloud::default();
    cloud.insert_item(id("folder").text().as_str(), "before", Parent::Root);
    let library = library(&cloud);
    synced(&library).await;
    let state = std::sync::Arc::clone(library.client().platform().state());
    state.fail_appends(1);
    library.rename(id("folder"), "renamed").unwrap();
    library.save().await.unwrap();
    let saved = state.saved();
    assert!(saved.snapshot().is_some() && saved.records().is_empty());
    assert!(!library.has_unsaved());
    let reopened = load_from(&cloud, &saved).unwrap();
    assert_eq!(reopened.tree().get(id("folder")).unwrap().name(), "renamed");

    // the save before a sync sends falls back the same way
    state.fail_appends(1);
    library.rename(id("folder"), "again").unwrap();
    synced(&library).await;
    assert_eq!(
        cloud.metadata(id("folder").text().as_str()).unwrap().name(),
        "again"
    );
    let reopened = load_from(&cloud, &state.saved()).unwrap();
    assert_eq!(reopened.tree().get(id("folder")).unwrap().name(), "again");
}

#[tokio::test]
async fn a_failed_sync_still_replaces_a_long_log_with_a_snapshot() {
    let cloud = FakeCloud::default();
    cloud.insert_item(id("folder").text().as_str(), "before", Parent::Root);
    let library = library(&cloud);
    synced(&library).await;
    let long = "a long name ".repeat(100);
    for round in 0..1000 {
        library
            .rename(id("folder"), &format!("{long}{round}"))
            .unwrap();
    }
    library.save().await.unwrap();
    let state = std::sync::Arc::clone(library.client().platform().state());
    assert!(state.saved().snapshot().is_none());
    cloud.fail_requests(u64::MAX);
    assert!(
        library
            .sync(&crate::library::SyncOptions::default())
            .await
            .is_err()
    );
    let saved = state.saved();
    assert!(saved.snapshot().is_some() && saved.records().is_empty());
}

#[test]
fn a_load_that_cannot_read_the_state_and_a_sync_that_cannot_save_say_so() {
    use std::error::Error as _;
    let error: LoadError<std::io::Error> = LoadError::State(std::io::Error::other("disk"));
    assert_eq!(
        error.to_string(),
        "the saved state could not be read from the platform"
    );
    assert!(error.source().is_some());
    let error: super::SyncError<std::io::Error> =
        super::SyncError::Save(std::io::Error::other("disk"));
    assert_eq!(error.to_string(), "the library could not be saved");
    assert!(error.source().is_some() && !error.is_transient());
}

#[tokio::test]
async fn a_sync_saves_what_it_changed() {
    let cloud = FakeCloud::default();
    cloud.insert_item(id("folder").text().as_str(), "folder", Parent::Root);
    let library = library(&cloud);
    assert!(!library.has_unsaved(), "a new library has nothing to save");
    assert!(saved_by(&library).is_empty());
    synced(&library).await;
    assert!(!library.has_unsaved());
    assert!(
        !saved_by(&library).records().is_empty(),
        "a new base is a change like any edit"
    );
    assert!(save_new(&library).is_empty(), "the sync saved it");
}

#[tokio::test]
async fn a_crash_after_saving_loses_nothing_that_was_saved() {
    let cloud = FakeCloud::default();
    let library = busy_library(&cloud).await;
    let saved_state = saved_now(&library);
    let saved_tree = library.tree();
    let saved_pending = library.unsent();

    // edited after the save, then crashed before the next one
    library.rename(id("folder"), "never saved").unwrap();
    drop(library);

    let reopened = reopen(
        &cloud,
        MemoryStore::new(),
        &saved_state,
        &LibraryOptions::default(),
        this_install(),
    );
    assert_eq!(*reopened.tree(), *saved_tree);
    assert_eq!(reopened.unsent(), saved_pending);
    synced(&reopened).await;
    assert_sound(&cloud);
    assert_eq!(
        cloud.metadata(id("doc").text().as_str()).unwrap().parent(),
        Parent::Folder(id("folder")),
        "what was saved still reaches the account"
    );
}

#[tokio::test]
async fn a_snapshot_and_the_log_after_it_rebuild_the_same_library() {
    let cloud = FakeCloud::default();
    let library = busy_library(&cloud).await;
    let mut saved_state = saved_now(&library);
    assert_same_library(
        &library,
        &reopen(
            &cloud,
            MemoryStore::new(),
            &saved_state,
            &LibraryOptions::default(),
            this_install(),
        ),
    );

    saved_state = compacted_now(&library);
    assert_eq!(saved_state.records().len(), 0);
    library.rename(id("folder"), "after the snapshot").unwrap();
    cloud.insert_item(id("new").text().as_str(), "arrived", Parent::Root);
    synced(&library).await;
    library.trash_item(id("new")).unwrap();
    saved_state = saved_now(&library);

    assert_same_library(
        &library,
        &reopen(
            &cloud,
            MemoryStore::new(),
            &saved_state,
            &LibraryOptions::default(),
            this_install(),
        ),
    );
}

#[tokio::test]
async fn entries_a_snapshot_covers_are_skipped_however_they_arrive() {
    let cloud = FakeCloud::default();
    let library = busy_library(&cloud).await;
    let before = saved_now(&library);
    library.rename(id("folder"), "covered").unwrap();

    // the snapshot covers the unsaved rename, whose record the store then holds twice
    let snapshot = Bytes::from(library.snapshot().bytes);
    let covered = save_new(&library);
    library.rename(id("doc"), "after").unwrap();
    let later = save_new(&library);
    let records = [before.records(), &covered, &covered, &later, &later].concat();
    let saved_state = SavedState::new(Some(snapshot), records);

    assert_same_library(
        &library,
        &reopen(
            &cloud,
            MemoryStore::new(),
            &saved_state,
            &LibraryOptions::default(),
            this_install(),
        ),
    );
}

#[tokio::test]
async fn a_log_with_a_hole_in_it_is_refused() {
    let cloud = FakeCloud::default();
    let library = busy_library(&cloud).await;
    let mut records = saved_now(&library).records().to_vec();
    records.remove(1);

    let reopened = load_from(&cloud, &SavedState::new(None, records));
    assert_matches!(
        reopened.err().map(|failed| failed.into_parts().0),
        Some(LoadError::Gap {
            expected: 2,
            found: 3
        })
    );
}

/// an edit made after a restart in the same millisecond as one before it must be later
#[tokio::test]
async fn a_stamp_after_a_restart_still_beats_one_from_before() {
    let cloud = FakeCloud::default();
    cloud.insert_item(id("folder").text().as_str(), "before", Parent::Root);
    let mut saved_state = SavedState::default();
    {
        let library = reopen(
            &cloud,
            MemoryStore::new(),
            &saved_state,
            &LibraryOptions::default(),
            this_install(),
        );
        synced(&library).await;
        library.rename(id("folder"), "first").unwrap();
        library.rename(id("folder"), "second").unwrap();
        saved_state = saved_now(&library);
    }
    // the clock reading from before the restart, as after a quick relaunch
    let restarted = reopen(
        &cloud,
        MemoryStore::new(),
        &saved_state,
        &LibraryOptions::default(),
        this_install(),
    );
    restarted.rename(id("folder"), "after the restart").unwrap();
    assert_eq!(
        restarted.tree().get(id("folder")).unwrap().name.value,
        "after the restart"
    );
    synced(&restarted).await;
    assert_eq!(
        cloud.metadata(id("folder").text().as_str()).unwrap().name(),
        "after the restart"
    );
}

/// a stamp is later than anything this device has read from the account (docs/crdt.md §4)
#[tokio::test]
async fn a_local_edit_is_stamped_after_anything_the_account_showed() {
    let cloud = FakeCloud::default();
    cloud.insert_item(id("folder").text().as_str(), "before", Parent::Root);
    cloud.edit_metadata(id("folder").text().as_str(), |metadata| {
        metadata.last_modified = 99_000_000_000_000;
    });
    let mut saved_state = SavedState::default();
    let library = reopen(
        &cloud,
        MemoryStore::new(),
        &saved_state,
        &LibraryOptions::default(),
        this_install(),
    );
    synced(&library).await;
    saved_state = saved_now(&library);

    library.rename(id("folder"), "ours").unwrap();
    let stamp = library.tree().get(id("folder")).unwrap().name.stamp.millis;
    assert!(stamp > 99_000_000_000_000, "stamped {stamp}");

    // a restart remembers what was seen
    let restarted = reopen(
        &cloud,
        MemoryStore::new(),
        &saved_state,
        &LibraryOptions::default(),
        this_install(),
    );
    restarted.star(id("folder"), true).unwrap();
    let stamp = restarted
        .tree()
        .get(id("folder"))
        .unwrap()
        .starred
        .stamp
        .millis;
    assert!(
        stamp > 99_000_000_000_000,
        "stamped {stamp} after a restart"
    );
}

/// a tablet edit stamped earlier than our last edit to that field still becomes the base
#[tokio::test]
async fn a_tablet_edit_stamped_before_ours_still_becomes_the_base() {
    let cloud = FakeCloud::default();
    cloud.insert_item(id("doc").text().as_str(), "before", Parent::Root);
    let library = library(&cloud);
    synced(&library).await;
    library.rename(id("doc"), "ours").unwrap();
    synced(&library).await;

    // the tablet renames it afterward, on a clock that runs far behind ours
    cloud.edit_metadata(id("doc").text().as_str(), |metadata| {
        metadata.name = "theirs".to_owned();
        metadata.last_modified = 2000;
    });
    let outcome = synced(&library).await;
    assert_eq!(
        library.tree().get(id("doc")).unwrap().name.value,
        "theirs",
        "the account's value, whatever its stamp, since nothing of ours was queued"
    );
    assert_matches!(outcome, SyncOutcome::UpToDate { .. });
    assert_eq!(
        cloud.metadata(id("doc").text().as_str()).unwrap().name(),
        "theirs"
    );
}

#[tokio::test]
async fn a_queued_edit_the_account_overrules_is_reported_lost() {
    let cloud = FakeCloud::default();
    cloud.insert_item(id("doc").text().as_str(), "before", Parent::Root);
    let library = library(&cloud);
    synced(&library).await;

    library.rename(id("doc"), "ours").unwrap();
    cloud.edit_metadata(id("doc").text().as_str(), |metadata| {
        metadata.name = "theirs".to_owned();
        metadata.last_modified = 99_000_000_000_000;
    });
    let outcome = synced(&library).await;
    assert_eq!(library.tree().get(id("doc")).unwrap().name.value, "theirs");
    assert_eq!(library.unsent(), 0);
    let lost = &outcome.report().lost_edits;
    assert_eq!(lost.len(), 1);
    assert_eq!(lost[0].id(), id("doc"));
    assert_eq!(lost[0].change(), LostChange::Renamed("ours"));
    assert_eq!(lost[0].reason(), LostReason::Overruled);
    assert_eq!(lost[0].overruled_by(), Some(LostChange::Renamed("theirs")));
    assert_matches!(
        &lost[0].lost,
        super::report::Lost::Overruled(ItemEdit::SetName { stamp, .. })
            if stamp.millis == 99_000_000_000_000
    );
}

#[tokio::test]
async fn a_queued_edit_to_a_field_the_account_left_alone_survives_a_newer_item() {
    let cloud = FakeCloud::default();
    cloud.insert_item(id("doc").text().as_str(), "before", Parent::Root);
    let library = library(&cloud);
    synced(&library).await;

    library.rename(id("doc"), "ours").unwrap();
    // moved on the tablet, dated long after our rename; the name is untouched
    cloud.edit_metadata(id("doc").text().as_str(), |metadata| {
        metadata.parent = Parent::Trash;
        metadata.last_modified = 99_000_000_000_000;
    });
    let outcome = synced(&library).await;
    assert_eq!(outcome.report().lost_edits, []);
    let landed = cloud.metadata(id("doc").text().as_str()).unwrap();
    assert_eq!(landed.name(), "ours");
    assert_eq!(landed.parent(), Parent::Trash);
}

/// a parent cycle is shown stray, and is not repaired (docs/crdt.md §5.3)
#[tokio::test]
async fn a_cycle_is_shown_stray_rather_than_repaired() {
    let cloud = FakeCloud::default();
    cloud.insert_item(id("a").text().as_str(), "a", Parent::Root);
    cloud.insert_item(id("b").text().as_str(), "b", Parent::Root);
    cloud.insert_item(id("inside").text().as_str(), "inside", Parent::Root);
    let library = library(&cloud);
    synced(&library).await;
    library
        .move_to(id("inside"), Parent::Folder(id("a")))
        .unwrap();
    synced(&library).await;

    // A into B here, B into A on the tablet
    library.move_to(id("a"), Parent::Folder(id("b"))).unwrap();
    cloud.edit_metadata(id("b").text().as_str(), |metadata| {
        metadata.parent = Parent::Folder(id("a"));
    });
    synced(&library).await;
    let writes = cloud.traffic().root_writes;

    let tree = library.tree();
    for (member, other) in [(id("a"), id("b")), (id("b"), id("a"))] {
        assert_eq!(
            tree.get(member).unwrap().parent.value,
            Parent::Folder(other)
        );
        assert!(!tree.in_root(member));
        assert!(tree.stray(member));
    }
    assert!(
        !tree.in_root(id("inside")) && !tree.stray(id("inside")),
        "and what is inside stays inside"
    );
    assert_eq!(
        cloud.metadata(id("a").text().as_str()).unwrap().parent(),
        Parent::Folder(id("b")),
        "the account keeps what was written"
    );
    synced(&library).await;
    assert_eq!(
        cloud.traffic().root_writes,
        writes,
        "and nothing repairs it"
    );

    // until one of them is moved
    library.move_to(id("b"), Parent::Root).unwrap();
    let tree = library.tree();
    assert_eq!(
        tree.get(id("a")).unwrap().parent.value,
        Parent::Folder(id("b"))
    );
    assert!(!tree.stray(id("a")));
    assert!(tree.in_root(id("inside")));
}

/// trashing and then purging offline must not read as a delete of an item restored elsewhere
#[tokio::test]
async fn trashing_and_emptying_the_trash_offline_deletes_the_item() {
    let cloud = FakeCloud::default();
    cloud.insert_document(id("doc").text().as_str(), "a book", b"pdf");
    let library = library(&cloud);
    synced(&library).await;

    library.trash_item(id("doc")).unwrap();
    library.purge_trash();
    let outcome = synced(&library).await;
    assert!(
        outcome.report().lost_edits.is_empty(),
        "{:?}",
        outcome.report()
    );
    assert!(cloud.metadata(id("doc").text().as_str()).is_none());
    assert!(library.tree().get(id("doc")).is_none());
}

/// a reading position set on a folder before it was sent must reach the account
#[tokio::test]
async fn a_folder_made_here_is_sent_with_everything_set_on_it() {
    let cloud = FakeCloud::default();
    let library = library(&cloud);
    let made = library.root().create_folder("made").id();
    library.set_last_opened_page(made, 6).unwrap();
    library.star(made, true).unwrap();
    synced(&library).await;
    let landed = cloud.metadata(made.text().as_str()).unwrap();
    assert_eq!(landed.last_opened_page(), Some(6));
    assert!(landed.starred());
}

/// a folder made, trashed and purged offline, with the folder it was made in
#[tokio::test]
async fn a_folder_made_trashed_and_purged_offline_never_reaches_the_account() {
    let cloud = FakeCloud::default();
    cloud.insert_item(id("f0").text().as_str(), "f0", Parent::Root);
    cloud.insert_document(id("d0").text().as_str(), "d0", b"one");
    let library = library(&cloud);
    synced(&library).await;

    let made = library.folder(id("f0")).unwrap().create_folder("made").id();
    library.trash_item(id("f0")).unwrap();
    let purged = library.purge_trash();
    assert_eq!(purged.len(), 2, "{purged:?}");
    let before = library.tree();
    let outcome = synced(&library).await;
    assert_sound(&cloud);
    assert!(
        outcome.report().lost_edits.is_empty(),
        "{:?}",
        outcome.report()
    );
    assert_eq!(*library.tree(), *before);
    assert!(cloud.metadata(made.text().as_str()).is_none());
    assert!(cloud.metadata(id("f0").text().as_str()).is_none());
}

#[test]
fn every_sync_error_renders_its_message() {
    type Failure = crate::library::PageError<std::io::Error>;
    let unreachable = || std::io::Error::other("unreachable");
    let cases: [(Failure, String); 3] = [
        (
            Failure::Account(crate::Error::GenerationConflict {
                sent: crate::raw::Generation(3),
            }),
            "root generation 3 is out of date, read the root and try again".to_owned(),
        ),
        (
            Failure::Store(unreachable()),
            "the platform's store could not be read or written".to_owned(),
        ),
        (
            Failure::NotHeld(id("gone")),
            format!("the library has no item {}", id("gone")),
        ),
    ];
    for (error, text) in cases {
        assert_eq!(error.to_string(), text);
    }
    let bodies: [(BodyError<std::io::Error>, String); 3] = [
        (
            BodyError::NoBody {
                id: id("drawn"),
                kind: None,
            },
            format!("item {} has no pdf or epub", id("drawn")),
        ),
        (
            BodyError::NoBody {
                id: id("drawn"),
                kind: Some(BodyKind::Epub),
            },
            format!("item {} has no epub", id("drawn")),
        ),
        (
            BodyError::Unavailable(crate::entities::FileHash::of(b"")),
            format!(
                "the store does not hold blob {}",
                crate::entities::FileHash::of(b"")
            ),
        ),
    ];
    for (error, text) in bodies {
        assert_eq!(error.to_string(), text);
    }
}

#[tokio::test]
async fn a_push_never_dates_an_item_before_the_accounts_last_write_to_it() {
    let cloud = FakeCloud::default();
    cloud.insert_item(id("doc").text().as_str(), "doc", Parent::Root);
    cloud.insert_item(id("box").text().as_str(), "box", Parent::Root);
    let renamer = library(&cloud);
    let mover = library(&cloud);
    synced(&renamer).await;
    synced(&mover).await;

    renamer.rename(id("doc"), "renamed").unwrap();
    mover.move_to(id("doc"), Parent::Folder(id("box"))).unwrap();
    // the tablet trashes it after both edits were made
    let later = cloud
        .metadata(id("doc").text().as_str())
        .unwrap()
        .last_modified();
    let tablet_time = 1_700_000_010_000u64.max(later + 10_000);
    cloud.edit_metadata(id("doc").text().as_str(), |metadata| {
        metadata.parent = Parent::Trash;
        metadata.last_modified = tablet_time;
    });

    synced(&renamer).await;
    let dated = cloud
        .metadata(id("doc").text().as_str())
        .unwrap()
        .last_modified();
    assert!(dated >= tablet_time, "{dated} < {tablet_time}");

    let outcome = synced(&mover).await;
    let metadata = cloud.metadata(id("doc").text().as_str()).unwrap();
    assert_eq!(
        metadata.parent(),
        Parent::Trash,
        "the tablet's later move stands"
    );
    assert_eq!(metadata.name(), "renamed");
    assert_eq!(outcome.report().lost_edits.len(), 1);
}

/// the library's futures are `Send` when the platform's are
#[test]
fn every_library_future_is_send_over_a_send_transport() {
    let cloud = FakeCloud::default();
    let library = library(&cloud);
    let item = id("item");
    assert_send(&library.sync(&crate::library::SyncOptions::default()));
    assert_send(&library.sync_with_progress(
        &crate::library::SyncOptions {
            join_running: false,
        },
        |_| {},
    ));
    assert_send(&library.sync_until_sent(std::time::Duration::from_secs(1)));
    assert_send(&library.sync_until_sent_with_progress(std::time::Duration::from_secs(1), |_| {}));
    assert_send(&library.save());
    assert_send(&library.body(item, None));
    assert_send(&library.prune_store());
    assert_send(&library.content(item));
    assert_send(&async {
        let document = library.document(item)?;
        document
            .add_page(crate::files::PagePosition::End)
            .await
            .ok()
    });
    assert_send(&library.page(item, PageId::named("page")));
    assert_send(&library.add_layer(&item, PageId::named("page"), "layer"));
    assert_send(&async {
        let document = library.document(item)?;
        let page = document.page(PageId::named("page")).await.ok()??;
        page.open(crate::files::page::DeviceModel::Rm110).await.ok()
    });
    let bytes = Bytes::from_static(b"%PDF-1.7");
    let body = || crate::DocumentBody::Given {
        body: &bytes,
        kind: BodyKind::Pdf,
    };
    let options = crate::DocumentOptions::default();
    assert_send(&library.root().create_document("made", body(), &options));
    assert_send(&library.trash().create_document("made", body(), &options));
    let shared = std::sync::Arc::new(library);
    assert_send(&super::OpenPage::open(
        std::sync::Arc::clone(&shared),
        item,
        PageId::named("page"),
        crate::files::page::DeviceModel::Rm110,
    ));
    if let Some(document) = shared.document(item) {
        let page = document.page_of(PageId::named("page"));
        assert_send(&document.page(PageId::named("page")));
        assert_send(&document.pages());
        assert_send(&document.add_page(crate::files::PagePosition::End));
        assert_send(&page.add_page_after());
        assert_send(&document.content());
        assert_send(&page.set_last_opened());
        assert_send(&document.last_opened_page());
        assert_send(&document.set_field(&crate::files::ContentField::TextScale(1.0)));
        assert_send(&page.read());
        assert_send(&page.open(crate::files::page::DeviceModel::Rm110));
        assert_send(&page.move_to(crate::files::PagePosition::Start));
        assert_send(&page.move_after(&page));
        assert_send(&page.delete());
    }
    if let Some(folder) = shared.folder(item) {
        assert_send(&folder.create_document("made", body(), &options));
    }
    if let Some(library) = std::sync::Arc::into_inner(shared) {
        assert_send(&library.sign_out());
    }
}

/// a native library and the futures of its handles can be spawned on a threaded runtime
#[cfg(feature = "native")]
#[test]
fn a_native_library_yields_futures_that_can_be_spawned() {
    use crate::platform::native::NativePlatform;
    use std::sync::Arc;
    fn spawnable<T: Send>(_: &T) {}
    fn shared<T: Send + Sync>() {}
    shared::<Library<NativePlatform>>();
    shared::<super::Document<Arc<Library<NativePlatform>>>>();
    shared::<super::OpenPage<Arc<Library<NativePlatform>>>>();
    shared::<crate::library::OpenPageError<<NativePlatform as crate::platform::Platform>::Error>>();

    let client = Client::from_session(
        NativePlatform::default(),
        crate::fake::given_session(),
        &options(),
    );
    let library = Arc::new(
        Library::load_saved(client, &SavedState::default(), &LibraryOptions::default()).unwrap(),
    );
    let item = id("item");
    spawnable(&library.sync(&crate::library::SyncOptions::default()));
    spawnable(&library.sync_until_sent(std::time::Duration::from_secs(1)));
    spawnable(&library.prune_store());
    spawnable(&library.wait_for_change(library.version()));
    let file = crate::platform::native::NativeBody::from_file("made.pdf");
    let body = || crate::DocumentBody::Given {
        body: &file,
        kind: BodyKind::Pdf,
    };
    let options = crate::DocumentOptions::default();
    spawnable(&library.root().create_document("made", body(), &options));
    spawnable(&library.trash().create_document("made", body(), &options));
    if let Some(folder) = library.folder(item) {
        spawnable(&folder.create_document("made", body(), &options));
    }
    spawnable(&super::OpenPage::open(
        Arc::clone(&library),
        item,
        PageId::named("page"),
        crate::files::page::DeviceModel::Rm110,
    ));
    if let Some(document) = library.document(item) {
        let page = document.page_of(PageId::named("page"));
        spawnable(&document.pages());
        spawnable(&document.content());
        spawnable(&page.read());
        spawnable(&page.open(crate::files::page::DeviceModel::Rm110));
    }
}

#[tokio::test]
async fn the_library_version_moves_on_every_change_and_says_what_changed() {
    let cloud = FakeCloud::default();
    cloud.insert_item(id("folder").text().as_str(), "one", Parent::Root);
    cloud.insert_item(id("other").text().as_str(), "two", Parent::Root);
    let library = library(&cloud);
    let start = library.version();
    synced(&library).await;
    let fetched = library.version();
    assert!(
        fetched != start,
        "a fetch that brought the account in is a change"
    );
    let mut arrived = changed_ids(&library, start).unwrap();
    arrived.sort();
    let mut expected = vec![id("folder"), id("other")];
    expected.sort();
    assert_eq!(arrived, expected);

    library.rename(id("folder"), "renamed").unwrap();
    assert_eq!(library.version(), fetched + 1);
    assert_eq!(changed_ids(&library, fetched), Some(vec![id("folder")]));

    let sent = library.version();
    synced(&library).await;
    synced(&library).await;
    let idle = library.version();
    synced(&library).await;
    assert_eq!(library.version(), idle, "an idle sync changes nothing");
    assert_ne!(idle, sent, "a sync that sent the rename is a change");

    // a waiter wakes on the next change
    let now = library.version();
    let later = async {
        crate::coalesce::YieldNow::new().await;
        library.rename(id("folder"), "woken").unwrap();
    };
    let (woke, ()) = futures_util::future::join(library.wait_for_change(now), later).await;
    assert_eq!(woke, now + 1);
    assert_eq!(
        library
            .wait_for_change(crate::library::LibraryVersion::default())
            .await,
        library.version(),
        "another library's version is already past"
    );
    assert_eq!(
        library.wait_for_change(start).await,
        library.version(),
        "already past"
    );

    for turn in 0..300 {
        library.star(id("folder"), turn % 2 == 0).unwrap();
    }
    assert_eq!(changed_ids(&library, start), None, "too far behind to say");
}

#[tokio::test]
async fn a_delta_carries_each_changed_item_with_its_files_and_place() {
    let cloud = FakeCloud::default();
    cloud.insert_item(id("folder").text().as_str(), "box", Parent::Root);
    cloud.insert_document(id("doc").text().as_str(), "a book", b"pdf");
    let library = library(&cloud);
    assert!(
        library
            .changes_since(crate::library::LibraryVersion::default())
            .is_none(),
        "another library's version is not remembered"
    );
    let start = library.version();
    let first = library.changes_since(start).unwrap();
    assert!(first.changed().next().is_none() && first.removed().next().is_none());
    synced(&library).await;
    let fetched = library.changes_since(start).unwrap();
    assert_eq!(fetched.version(), library.version());
    assert_eq!(fetched.changed().count(), 2);
    let doc = fetched
        .changed()
        .find(|entry| entry.id() == id("doc"))
        .unwrap();
    let super::Entry::Document(doc) = doc else {
        panic!("the document came as a folder");
    };
    assert!(doc.body_file(None).is_some(), "with its files");
    assert_eq!(doc.top(), Top::Root);

    library
        .move_to(id("doc"), Parent::Folder(id("folder")))
        .unwrap();
    library.trash_item(id("folder")).unwrap();
    let delta = library.changes_since(fetched.version()).unwrap();
    let places: Vec<(ItemId, bool)> = delta
        .changed()
        .map(|entry| (entry.id(), entry.top() == Top::Trash))
        .collect();
    let mut expected = vec![(id("doc"), true), (id("folder"), true)];
    expected.sort_by_key(|(id, _)| *id);
    assert_eq!(places, expected, "the document went with its folder");

    let made = library.root().create_folder("new").id();
    let to = library.version();
    library.purge(id("doc")).unwrap();
    library.purge(id("folder")).unwrap();
    let delta = library.changes_since(to).unwrap();
    let mut gone = vec![id("doc"), id("folder")];
    gone.sort();
    assert_eq!(delta.removed().collect::<Vec<_>>(), gone);
    let before = library.changes_since(to - 1).unwrap();
    assert_eq!(before.changed().next().map(|entry| entry.id()), Some(made));
}

#[tokio::test]
async fn a_failed_sync_is_in_the_status_until_one_succeeds() {
    let cloud = FakeCloud::default();
    cloud.insert_item(id("folder").text().as_str(), "one", Parent::Root);
    let library = library(&cloud);
    cloud.fail_requests(1);
    let error = library
        .sync(&crate::library::SyncOptions::default())
        .await
        .unwrap_err();
    let failure = library.status().last_failure.unwrap();
    assert!(failure.message.starts_with(&format!("{error}: ")));
    assert_eq!(failure.kind, SyncFailureKind::Offline);
    assert!(failure.is_transient());
    assert!(failure.at > 0);
    synced(&library).await;
    assert_eq!(library.status().last_failure, None);
}

#[tokio::test]
async fn a_sync_reports_each_file_it_sends() {
    let cloud = FakeCloud::default();
    cloud.insert_item(id("folder").text().as_str(), "one", Parent::Root);
    let library = library(&cloud);
    synced(&library).await;
    library.rename(id("folder"), "renamed").unwrap();
    library.root().create_folder("new");

    let mut sending = Vec::new();
    let mut bytes = Vec::new();
    library
        .sync_with_progress(&crate::library::SyncOptions::default(), |progress| {
            if let super::SyncProgress::Sending(progress) = progress {
                assert_eq!(library.status().sending, Some(progress.clone()));
                sending.push((progress.sent, progress.total));
                bytes.push((progress.sent_bytes, progress.total_bytes));
            }
        })
        .await
        .unwrap();
    let (sent, total) = *bytes.last().unwrap();
    assert!(total > 0);
    assert_eq!(sent, total);
    assert!(bytes.iter().all(|(_, each)| *each == total));
    assert!(bytes.is_sorted_by(|earlier, later| earlier.0 < later.0));
    // the rename sends metadata and index, the folder metadata, content and index, then the root
    assert_eq!(sending.first(), Some(&(0, 6)));
    assert_eq!(sending.last(), Some(&(6, 6)));
    assert_eq!(sending.len(), 7);
    assert_eq!(library.status().sending, None);
}

#[tokio::test(start_paused = true)]
async fn a_first_sync_leaves_a_short_queue_at_the_platform() {
    let cloud = FakeCloud::default();
    for at in 0..200 {
        let name = format!("f{at}");
        cloud.insert_item(id(&name).text().as_str(), &name, Parent::Root);
    }
    let library = library(&cloud);
    let pace = std::time::Duration::from_millis(80);
    cloud.pace(pace, pace);

    let options = super::SyncOptions::default();
    let sync = library.sync(&options);
    let half_way = tokio::time::sleep(pace * 5 / 2);
    tokio::select! {
        _ = sync => panic!("the sync ended before its item reads did"),
        () = half_way => {}
    }
    // the root, its index, and then the reads of the items
    let asked: usize = cloud.paced()[2..]
        .iter()
        .map(|batch| {
            let count = batch
                .trim_start_matches("batch of ")
                .trim_end_matches(" out");
            count.parse::<usize>().unwrap()
        })
        .sum();
    assert_eq!(asked, super::FETCH_CONCURRENCY);
    assert!(
        asked <= 96,
        "three rounds of a platform with 32 requests at once"
    );
}

mod app_reads;
mod creating;
mod errors;
mod index_lines;
mod legacy_pages;
mod objects;
mod page_objects;
mod recovery;
mod restoring;
mod skipping;
mod streaming;
mod templates;
mod until_sent;

#[tokio::test]
async fn a_version_the_library_has_not_reached_says_nothing_of_what_changed() {
    let cloud = FakeCloud::default();
    cloud.insert_item(id("folder").text().as_str(), "folder", Parent::Root);
    let library = library(&cloud);
    synced(&library).await;
    let now = library.version();
    assert_eq!(changed_ids(&library, now), Some(Vec::new()));
    assert_eq!(changed_ids(&library, now + 1), None);
    assert!(library.changes_since(now + 1).is_none());
}

#[tokio::test]
async fn a_caller_that_waited_out_a_sync_that_failed_runs_its_own() {
    let cloud = FakeCloud::default();
    cloud.insert_item(id("folder").text().as_str(), "one", Parent::Root);
    let library = library(&cloud);

    cloud.fail_requests(1);
    let (first, second) = futures_util::future::join(
        library.sync(&crate::library::SyncOptions::default()),
        library.sync(&crate::library::SyncOptions::default()),
    )
    .await;
    assert_matches!(
        first,
        Err(crate::library::SyncError::Account(_)),
        "{first:?}"
    );
    assert_eq!(
        second.unwrap(),
        up_to_date(1),
        "it was not answered by a failure"
    );
    assert_eq!(library.tree().len(), 1);
}

#[tokio::test]
async fn waiting_for_a_version_is_woken_once_however_often_it_is_polled() {
    use std::sync::atomic::{AtomicUsize, Ordering};
    use std::task::{Context, Poll, Wake};

    struct Counting(AtomicUsize);
    impl Wake for Counting {
        fn wake(self: std::sync::Arc<Self>) {
            self.0.fetch_add(1, Ordering::SeqCst);
        }
    }

    let cloud = FakeCloud::default();
    let library = library(&cloud);
    let counted = std::sync::Arc::new(Counting(AtomicUsize::new(0)));
    let waker = std::sync::Arc::clone(&counted).into();
    let mut context = Context::from_waker(&waker);
    let mut waiting = std::pin::pin!(library.wait_for_change(library.version()));
    for _ in 0..100 {
        assert!(waiting.as_mut().poll(&mut context).is_pending());
    }
    let folder = library.root().create_folder("made").id();
    assert_eq!(counted.0.load(Ordering::SeqCst), 1);
    assert_eq!(
        waiting.as_mut().poll(&mut context),
        Poll::Ready(library.version())
    );
    assert!(library.tree().get(folder).is_some());
}

/// the number of `entries` that are a sync's
fn sync_entries(entries: &[Vec<u8>]) -> usize {
    entries
        .iter()
        .filter_map(|entry| serde_json::from_slice::<serde_json::Value>(entry).ok())
        .filter(|entry| entry["entry"].get("Synced").is_some())
        .count()
}

#[tokio::test]
async fn a_sync_with_nothing_to_say_writes_no_log_entry_and_one_with_something_writes_one() {
    let cloud = FakeCloud::default();
    cloud.insert_item(id("folder").text().as_str(), "folder", Parent::Root);
    cloud.insert_item(id("other").text().as_str(), "other", Parent::Root);
    let mut saved_state = SavedState::default();
    let library = reopen(
        &cloud,
        MemoryStore::new(),
        &saved_state,
        &LibraryOptions::default(),
        this_install(),
    );
    let mut kept = 0;
    let mut take = || {
        let records: Vec<Vec<u8>> = saved_by(&library)
            .records()
            .iter()
            .map(|record| record.to_vec())
            .collect();
        let entries = records[kept..].to_vec();
        kept = records.len();
        entries
    };
    synced(&library).await;
    assert_eq!(sync_entries(&take()), 1);
    for _ in 0..3 {
        synced(&library).await;
        assert_eq!(take(), Vec::<Vec<u8>>::new(), "nothing moved but the time");
    }

    // the account changed and there is an edit to send, which is one pass and one entry
    library.rename(id("folder"), "renamed").unwrap();
    cloud.edit_metadata(id("other").text().as_str(), |metadata| {
        metadata.name = "theirs".to_owned();
    });
    let outcome = synced(&library).await;
    assert_matches!(outcome, SyncOutcome::Synced { sent: 1, .. });
    let entries = take();
    assert_eq!(sync_entries(&entries), 1, "{} entries", entries.len());
    saved_state = saved_by(&library);
    assert_same_library(
        &library,
        &reopen(
            &cloud,
            MemoryStore::new(),
            &saved_state,
            &LibraryOptions::default(),
            this_install(),
        ),
    );
}

#[tokio::test]
async fn a_sync_that_fails_after_taking_the_account_in_still_writes_what_it_took_in() {
    let cloud = FakeCloud::default();
    cloud.insert_item(id("folder").text().as_str(), "folder", Parent::Root);
    let mut saved_state = SavedState::default();
    let library = reopen(
        &cloud,
        MemoryStore::new(),
        &saved_state,
        &LibraryOptions::default(),
        this_install(),
    );
    synced(&library).await;
    save_now(&library);

    cloud.insert_item(id("new").text().as_str(), "arrived", Parent::Root);
    library.rename(id("folder"), "renamed").unwrap();
    cloud.steal_races(crate::library::MAX_ATTEMPTS.into());
    assert_matches!(synced(&library).await, SyncOutcome::Contended { .. });
    assert!(!library.has_unsaved());
    saved_state = saved_by(&library);
    assert_same_library(
        &library,
        &reopen(
            &cloud,
            MemoryStore::new(),
            &saved_state,
            &LibraryOptions::default(),
            this_install(),
        ),
    );
}

#[tokio::test]
async fn only_the_newest_replaced_roots_are_kept() {
    let cloud = FakeCloud::default();
    let library = library(&cloud);
    synced(&library).await;
    let rounds = super::ledger::ROOT_HISTORY_KEPT + 3;
    let mut replaced = Vec::new();
    for _ in 0..rounds {
        let folder = library.root().create_folder("doomed").id();
        synced(&library).await;
        library.trash_item(folder).unwrap();
        library.purge(folder).unwrap();
        let outcome = synced(&library).await;
        replaced.extend(outcome.report().replaced_root);
    }
    assert_eq!(replaced.len(), rounds);
    assert!(
        library.root_history().eq(replaced[3..].iter().copied()),
        "the oldest three have gone"
    );
}

/// a store that records how many blobs each call asked about or stored
#[derive(Debug, Default)]
struct Counted {
    blobs: MemoryStore<Unreachable>,
    asked: std::sync::Mutex<Vec<usize>>,
    stored: std::sync::Mutex<Vec<usize>>,
}

impl Store for Counted {
    type Error = Unreachable;

    async fn has(&self, hashes: &[crate::FileHash]) -> Result<Vec<bool>, Unreachable> {
        self.asked.lock().unwrap().push(hashes.len());
        self.blobs.has(hashes).await
    }

    async fn get(&self, hash: crate::FileHash) -> Result<Option<Bytes>, Unreachable> {
        self.blobs.get(hash).await
    }

    async fn put(&self, blobs: &[crate::platform::Blob]) -> Result<(), Unreachable> {
        self.stored.lock().unwrap().push(blobs.len());
        self.blobs.put(blobs).await
    }

    async fn retain(
        &self,
        keep: &std::collections::HashSet<crate::FileHash>,
    ) -> Result<(), Unreachable> {
        self.blobs.retain(keep).await
    }

    async fn clear(&self) -> Result<(), Unreachable> {
        self.blobs.clear().await
    }
}

#[tokio::test]
async fn a_store_gets_no_more_blobs_in_a_call_than_its_platform_says_it_takes() {
    let cloud = FakeCloud::default();
    let library = empty_as(
        crate::fake::from_session(
            TestEnv::with_store(cloud.clone(), Counted::default()).with_max_batch(100),
            crate::fake::given_session(),
            &options(),
        ),
        this_install(),
    )
    .unwrap();
    let blobs: Vec<(crate::FileHash, Bytes)> = (0..5_000u32)
        .map(|index| {
            let bytes = Bytes::copy_from_slice(&index.to_be_bytes());
            (crate::FileHash::of(&bytes), bytes)
        })
        .collect();
    let kept = futures_util::future::join_all(
        blobs
            .iter()
            .map(|(hash, bytes)| library.keep(*hash, bytes.clone())),
    )
    .await;
    assert!(kept.iter().all(Result::is_ok));
    let held =
        futures_util::future::join_all(blobs.iter().map(|(hash, _)| library.holds(*hash))).await;
    assert!(held.iter().all(|held| matches!(held, Ok(true))));
    let store = library.store();
    assert_eq!(*store.stored.lock().unwrap(), [100; 50]);
    assert_eq!(*store.asked.lock().unwrap(), [100; 50]);
}

#[tokio::test]
async fn every_caller_of_a_store_call_that_fails_gets_the_stores_error() {
    let cloud = FakeCloud::default();
    let library = empty_as(
        crate::fake::from_session(
            TestEnv::with_store(cloud.clone(), FaultyStore::broken()).with_max_batch(100),
            crate::fake::given_session(),
            &options(),
        ),
        this_install(),
    )
    .unwrap();
    let blobs: Vec<(crate::FileHash, Bytes)> = (0..250u32)
        .map(|index| {
            let bytes = Bytes::copy_from_slice(&index.to_be_bytes());
            (crate::FileHash::of(&bytes), bytes)
        })
        .collect();
    let held =
        futures_util::future::join_all(blobs.iter().map(|(hash, _)| library.holds(*hash))).await;
    assert_eq!(held.len(), 250);
    for held in held {
        assert_matches!(held, Err(crate::library::StoreFailure(Unreachable)));
    }
    let asked = library
        .store()
        .calls
        .swap(0, std::sync::atomic::Ordering::SeqCst);
    assert_eq!(
        asked, 250,
        "one caller of each failed call is answered by it"
    );
    let kept = futures_util::future::join_all(
        blobs
            .iter()
            .map(|(hash, bytes)| library.keep(*hash, bytes.clone())),
    )
    .await;
    for kept in kept {
        assert_matches!(kept, Err(crate::library::StoreFailure(Unreachable)));
    }
}

#[test]
fn saved_state_shows_its_size_not_its_bytes() {
    let saved = SavedState::new(Some(Bytes::from(vec![7; 4096])), vec![Bytes::new()]);
    let shown = format!("{saved:?}");
    assert!(shown.starts_with("SavedState { snapshot: Some("), "{shown}");
    assert!(shown.len() < 100, "{shown}");
}
