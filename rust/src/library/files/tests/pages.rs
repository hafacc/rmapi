use super::{TABLET, insert_notebook};
use crate::entities::InstallId;
use crate::entities::{ItemId, PageId};
use crate::fake::Unreachable;
use crate::fake::{FakeCloud, TestEnv, options};
use crate::files::page::At;
use crate::files::page::blocks::CrdtId;
use crate::files::page::blocks::Points;
use crate::files::page::blocks::{Block, BlockBody, Unparsed};
use crate::files::page::blocks::{BlocksPage, Stroke};
use crate::files::page::tests::{drawn, edited};
use crate::files::page::{MergeError, MergePart};
use crate::library::Handles as _;
use crate::library::tests::{assert_sound, library, synced};
use crate::library::tests::{compacted_now, reopen, save_now, saved_by, saved_now, this_install};
use crate::library::{
    ConflictReason, DocumentFile, EditableFile, Library, LibraryOptions, SyncOutcome,
};
use crate::platform::Platform as _;
use crate::platform::SavedState;
use crate::platform::{MemoryStore, Store};
pub(super) use crate::test_support::{block_on, stroke};
use proptest::prelude::*;
use std::assert_matches;
use std::path::Path;

/// a real page from `testdata/private`, or a one-layer page with one tablet stroke
pub(super) fn seed() -> Vec<u8> {
    let pages = Path::new(concat!(
        env!("CARGO_MANIFEST_DIR"),
        "/../testdata/private/pages"
    ));
    let real = std::fs::read_dir(pages)
        .into_iter()
        .flatten()
        .flatten()
        .flat_map(|document| std::fs::read_dir(document.path()).into_iter().flatten())
        .flatten()
        .map(|page| page.path())
        .filter(|path| path.extension().is_some_and(|extension| extension == "rm"))
        .min()
        .and_then(|path| std::fs::read(path).ok())
        .filter(|bytes| {
            BlocksPage::read(bytes)
                .is_ok_and(|page| page.resolve().is_ok_and(|scene| scene.layers().count() > 0))
        });
    real.unwrap_or_else(|| {
        let mut page = BlocksPage::read(&crate::files::page::Page::empty().to_bytes()).unwrap();
        edited(&mut page, TABLET, |edit| {
            let mut layer = edit.add_layer("Layer 1").unwrap();
            layer.add_stroke_from(At::End, &stroke(0.0)).unwrap();
        });
        page.to_bytes()
    })
}

pub(super) fn scene(bytes: &[u8]) -> BlocksPage {
    BlocksPage::read(bytes).expect("a version 6 page")
}

pub(super) fn layer(bytes: &[u8]) -> CrdtId {
    scene(bytes).resolve().unwrap().layers().next().unwrap().id
}

pub(super) fn strokes(page: &BlocksPage) -> Vec<CrdtId> {
    page.resolve()
        .unwrap()
        .strokes()
        .map(|(id, _)| id)
        .collect()
}

pub(super) fn account_page(cloud: &FakeCloud, doc: &ItemId, page: PageId) -> BlocksPage {
    scene(
        &cloud
            .file(doc.text().as_str(), &format!("{doc}/{page}.rm"))
            .unwrap(),
    )
}

async fn shown<B: Store<Error = Unreachable>>(
    library: &Library<TestEnv<B>>,
    doc: &ItemId,
    page: PageId,
) -> BlocksPage {
    match library.page(*doc, page).await.unwrap() {
        Some(shown) if shown.legacy().is_none() => shown.to_blocks(),
        other => panic!("not a version 6 page: {other:?}"),
    }
}

/// draw on the account's copy of a page as the tablet, under its own author slot
pub(super) fn tablet_draws(
    cloud: &FakeCloud,
    doc: &ItemId,
    page: PageId,
    x: f32,
    at: u64,
) -> CrdtId {
    let mut scene = account_page(cloud, doc, page);
    let layer = layer(&scene.to_bytes());
    let drawn = edited(&mut scene, TABLET, |edit| {
        drawn(edit, layer, At::End, &stroke(x))
    });
    cloud.put_file(
        doc.text().as_str(),
        &format!("{doc}/{page}.rm"),
        scene.to_bytes(),
        at,
    );
    drawn
}

#[tokio::test]
async fn a_stroke_drawn_offline_lands_in_the_account_and_parses() {
    let cloud = FakeCloud::default();
    let seed = seed();
    let doc = insert_notebook(&cloud, "notes", &[("p0", Some(seed.clone()))]);
    let library = library(&cloud);
    synced(&library).await;
    let before = strokes(&scene(&seed));

    let traffic = cloud.traffic();
    let drawn = library
        .add_stroke(&doc, PageId::named("p0"), layer(&seed), None, stroke(5.0))
        .await
        .unwrap();
    assert_eq!(cloud.traffic(), traffic, "drawing needs no network");
    let local = shown(&library, &doc, PageId::named("p0")).await;
    assert_eq!(strokes(&local).last(), Some(&drawn), "shown at once");
    assert_eq!(library.unsent(), 1);

    let outcome = synced(&library).await;
    assert_matches!(outcome, SyncOutcome::Synced { sent: 1, .. });
    assert_eq!(
        outcome.report().merged,
        [DocumentFile {
            id: doc,
            file: EditableFile::Page(PageId::named("p0"))
        }]
    );
    assert_sound(&cloud);
    let landed = account_page(&cloud, &doc, PageId::named("p0"));
    let mut expected = before;
    expected.push(drawn);
    assert_eq!(strokes(&landed), expected);
    assert_eq!(
        landed.to_bytes(),
        local.to_bytes(),
        "the account holds what was shown"
    );
    assert_eq!(library.unsent(), 0);
    assert_eq!(shown(&library, &doc, PageId::named("p0")).await, landed);
}

#[tokio::test]
async fn with_mirroring_off_a_page_is_fetched_when_first_read() {
    let cloud = FakeCloud::default();
    let seed = seed();
    let doc = insert_notebook(&cloud, "notes", &[("p0", Some(seed.clone()))]);
    let blobs = MemoryStore::new();
    let options = LibraryOptions { fetch_pages: false };
    let library = reopen(
        &cloud,
        &blobs,
        &SavedState::default(),
        &options,
        this_install(),
    );
    synced(&library).await;
    let hash = library
        .tree()
        .get(doc)
        .unwrap()
        .page(PageId::named("p0"))
        .unwrap();
    assert!(blobs.get_now(hash).is_none(), "the sync left the page");

    let reads = cloud.traffic().blob_reads;
    assert_eq!(
        shown(&library, &doc, PageId::named("p0")).await,
        scene(&seed)
    );
    assert_eq!(cloud.traffic().blob_reads, reads + 1);
    assert!(blobs.get_now(hash).is_some(), "kept once read");

    let drawn = library
        .add_stroke(&doc, PageId::named("p0"), layer(&seed), None, stroke(5.0))
        .await
        .unwrap();
    synced(&library).await;
    assert_eq!(
        strokes(&account_page(&cloud, &doc, PageId::named("p0"))).last(),
        Some(&drawn)
    );
}

#[tokio::test]
async fn a_page_nothing_was_drawn_on_starts_empty() {
    let cloud = FakeCloud::default();
    let doc = insert_notebook(&cloud, "notes", &[("p0", None)]);
    let library = library(&cloud);
    synced(&library).await;
    assert!(
        library
            .page(doc, PageId::named("p0"))
            .await
            .unwrap()
            .is_none()
    );

    let layer = library
        .drawing_layer(&doc, PageId::named("p0"))
        .await
        .unwrap();
    let pending = library.unsent();
    assert_eq!(
        library
            .drawing_layer(&doc, PageId::named("p0"))
            .await
            .unwrap(),
        layer
    );
    assert_eq!(library.unsent(), pending, "the layer is made once");
    let drawn = library
        .add_stroke(&doc, PageId::named("p0"), layer, None, stroke(1.0))
        .await
        .unwrap();
    synced(&library).await;
    let landed = account_page(&cloud, &doc, PageId::named("p0"));
    assert_eq!(strokes(&landed), [drawn]);
    let labels: Vec<Option<String>> = landed
        .resolve()
        .unwrap()
        .layers()
        .map(|layer| layer.label.map(str::to_owned))
        .collect();
    assert_eq!(
        labels,
        [Some(crate::files::page::FIRST_LAYER_NAME.to_owned())]
    );
}

#[tokio::test]
async fn a_page_the_document_does_not_list_is_refused() {
    let cloud = FakeCloud::default();
    let seed = seed();
    let doc = insert_notebook(&cloud, "notes", &[("p0", Some(seed.clone()))]);
    let library = library(&cloud);
    synced(&library).await;
    let refused = library
        .add_stroke(
            &doc,
            PageId::named("elsewhere"),
            layer(&seed),
            None,
            stroke(1.0),
        )
        .await;
    assert!(
        matches!(
            refused,
            Err(crate::library::OpenPageError::PageNotFound { .. })
        ),
        "{refused:?}"
    );

    // one this device added is listed
    let added = library
        .document(doc)
        .unwrap()
        .add_page(crate::files::PagePosition::End)
        .await
        .unwrap()
        .listed_id();
    let layer = library.add_layer(&doc, added, "Layer 1").await.unwrap();
    library
        .add_stroke(&doc, added, layer, None, stroke(1.0))
        .await
        .unwrap();
    synced(&library).await;
    assert_eq!(strokes(&account_page(&cloud, &doc, added)).len(), 1);
}

#[tokio::test]
async fn page_order_shows_pages_added_and_deleted_here() {
    let cloud = FakeCloud::default();
    let doc = insert_notebook(&cloud, "notes", &[("p0", None), ("p1", None)]);
    let library = library(&cloud);
    synced(&library).await;
    let first = library
        .document(doc)
        .unwrap()
        .add_page(crate::files::PagePosition::Start)
        .await
        .unwrap()
        .listed_id();
    library.delete_page(doc, PageId::named("p1")).await.unwrap();
    assert_eq!(
        library.page_order(doc).await.unwrap(),
        [first, PageId::named("p0")]
    );
}

#[tokio::test]
async fn strokes_drawn_apart_on_the_tablet_and_here_both_survive() {
    let cloud = FakeCloud::default();
    let seed = seed();
    let doc = insert_notebook(&cloud, "notes", &[("p0", Some(seed.clone()))]);
    let library = library(&cloud);
    synced(&library).await;

    let ours = library
        .add_stroke(&doc, PageId::named("p0"), layer(&seed), None, stroke(5.0))
        .await
        .unwrap();
    let theirs = tablet_draws(&cloud, &doc, PageId::named("p0"), 9.0, 2_000);

    let outcome = synced(&library).await;
    assert_eq!(outcome.report().conflicts, []);
    assert_sound(&cloud);
    let landed = strokes(&account_page(&cloud, &doc, PageId::named("p0")));
    assert!(
        landed.contains(&ours) && landed.contains(&theirs),
        "{landed:?}"
    );
    assert_eq!(landed.len(), strokes(&scene(&seed)).len() + 2);
    assert_eq!(
        strokes(&shown(&library, &doc, PageId::named("p0")).await),
        landed
    );
}

#[tokio::test]
async fn an_edit_after_the_tablet_moved_sees_its_strokes() {
    let cloud = FakeCloud::default();
    let seed = seed();
    let doc = insert_notebook(&cloud, "notes", &[("p0", Some(seed.clone()))]);
    let library = library(&cloud);
    synced(&library).await;
    library
        .add_stroke(&doc, PageId::named("p0"), layer(&seed), None, stroke(5.0))
        .await
        .unwrap();
    let theirs = tablet_draws(&cloud, &doc, PageId::named("p0"), 9.0, 2_000);
    // a fetch that never got to send
    cloud.steal_races(super::super::super::MAX_ATTEMPTS.into());
    let outcome = synced(&library).await;
    assert_matches!(outcome, SyncOutcome::Contended { .. });
    assert!(strokes(&shown(&library, &doc, PageId::named("p0")).await).contains(&theirs));

    // erasing the tablet's stroke needs the anchor to hold it
    library
        .erase_item(&doc, PageId::named("p0"), layer(&seed), theirs)
        .await
        .unwrap();
    synced(&library).await;
    assert!(!strokes(&account_page(&cloud, &doc, PageId::named("p0"))).contains(&theirs));
}

#[tokio::test]
async fn a_lost_race_is_recomputed_rather_than_resent() {
    let cloud = FakeCloud::default();
    let seed = seed();
    let doc = insert_notebook(&cloud, "notes", &[("p0", Some(seed.clone()))]);
    let library = library(&cloud);
    synced(&library).await;
    let ours = library
        .add_stroke(&doc, PageId::named("p0"), layer(&seed), None, stroke(5.0))
        .await
        .unwrap();

    cloud.steal_races(1);
    let outcome = synced(&library).await;
    assert!(
        matches!(outcome, SyncOutcome::Synced { retries: 1, .. }),
        "{outcome:?}"
    );
    assert_sound(&cloud);
    assert!(strokes(&account_page(&cloud, &doc, PageId::named("p0"))).contains(&ours));
    assert_eq!(library.unsent(), 0);
}

/// write a block this crate cannot read into the account's copy of a page
pub(super) fn tablet_writes_an_unknown_block(cloud: &FakeCloud, doc: &ItemId, page: PageId) {
    let mut scene = account_page(cloud, doc, page);
    scene.blocks.push(Block {
        reserved: 0,
        min_version: 1,
        current_version: 1,
        body: BlockBody::Unparsed(Unparsed {
            block_type: 0x0b,
            data: vec![1, 2, 3],
            declared_length: None,
        }),
        tail: Vec::new(),
    });
    cloud.put_file(
        doc.text().as_str(),
        &format!("{doc}/{page}.rm"),
        scene.to_bytes(),
        2_000,
    );
}

#[tokio::test]
async fn a_page_the_account_holds_unreadable_is_kept_as_the_accounts() {
    let cloud = FakeCloud::default();
    let seed = seed();
    let doc = insert_notebook(&cloud, "notes", &[("p0", Some(seed.clone()))]);
    let library = library(&cloud);
    synced(&library).await;
    library
        .add_stroke(&doc, PageId::named("p0"), layer(&seed), None, stroke(5.0))
        .await
        .unwrap();
    cloud.put_file(
        doc.text().as_str(),
        &format!("{doc}/{}.rm", PageId::named("p0")),
        b"not a page".to_vec(),
        2_000,
    );

    let outcome = synced(&library).await;
    assert_eq!(outcome.report().conflicts.len(), 1);
    assert_eq!(
        outcome.report().conflicts[0].reason,
        ConflictReason::AccountUnreadable
    );
}

#[tokio::test]
async fn a_page_that_does_not_merge_is_kept_and_reported_not_sent() {
    let cloud = FakeCloud::default();
    let seed = seed();
    let doc = insert_notebook(&cloud, "notes", &[("p0", Some(seed.clone()))]);
    let library = library(&cloud);
    synced(&library).await;
    let ours = library
        .add_stroke(&doc, PageId::named("p0"), layer(&seed), None, stroke(5.0))
        .await
        .unwrap();
    tablet_writes_an_unknown_block(&cloud, &doc, PageId::named("p0"));
    let theirs = cloud
        .file(
            doc.text().as_str(),
            &format!("{doc}/{}.rm", PageId::named("p0")),
        )
        .unwrap();

    let outcome = synced(&library).await;
    assert_eq!(outcome.report().conflicts.len(), 1);
    let conflict = &outcome.report().conflicts[0];
    assert_eq!(conflict.file, EditableFile::Page(PageId::named("p0")));
    assert_eq!(
        conflict.reason,
        ConflictReason::Page(MergeError::Differs(MergePart::Unknown))
    );
    assert_eq!(
        cloud
            .file(
                doc.text().as_str(),
                &format!("{doc}/{}.rm", PageId::named("p0"))
            )
            .unwrap(),
        theirs,
        "not sent"
    );
    assert_eq!(library.unsent(), 0);
    assert_eq!(
        shown(&library, &doc, PageId::named("p0")).await.to_bytes(),
        theirs
    );

    let kept = library.kept_conflicts();
    assert_eq!(kept.len(), 1);
    assert_eq!(kept[0].reason.to_string(), conflict.reason.to_string());
    let copy = scene(&library.conflict_bytes(&kept[0]).await.unwrap());
    assert!(strokes(&copy).contains(&ours), "nothing drawn is lost");

    // the copy outlives a sweep of the store and a restart
    library.prune_store().await.unwrap();
    compacted_now(&library);
    assert_eq!(
        library.conflict_bytes(&kept[0]).await.unwrap(),
        copy.to_bytes()
    );
    assert!(library.discard_conflict(&kept[0]));
    assert_eq!(library.kept_conflicts(), []);
}

/// the account's page was replaced by a copy that orders two items the other way
#[tokio::test]
async fn a_page_whose_merge_orders_items_both_ways_is_kept_and_reported() {
    let (first, replaced) = crate::files::page::tests::merge::contradicting_pages();
    let cloud = FakeCloud::default();
    let page = PageId::named("p0");
    let doc = insert_notebook(&cloud, "notes", &[("p0", Some(first.clone()))]);
    let library = library(&cloud);
    synced(&library).await;
    library
        .add_stroke(&doc, page, layer(&first), None, stroke(5.0))
        .await
        .unwrap();
    cloud.put_file(
        doc.text().as_str(),
        &format!("{doc}/{page}.rm"),
        replaced.clone(),
        2_000,
    );

    let outcome = synced(&library).await;
    let [conflict] = outcome.report().conflicts.as_slice() else {
        panic!("{:?}", outcome.report().conflicts)
    };
    assert_eq!(conflict.file, EditableFile::Page(page));
    assert_matches!(conflict.reason, ConflictReason::Unresolved(_));
    assert_eq!(
        account_page(&cloud, &doc, page).to_bytes(),
        replaced,
        "not sent"
    );
}

#[tokio::test]
async fn a_restart_after_a_sync_never_lets_a_stroke_reuse_a_sent_id() {
    let cloud = FakeCloud::default();
    let seed = seed();
    let doc = insert_notebook(&cloud, "notes", &[("p0", Some(seed.clone()))]);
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
    compacted_now(&library);

    // drawn and synced, and then the process ends
    let sent = library
        .add_stroke(&doc, PageId::named("p0"), layer(&seed), None, stroke(5.0))
        .await
        .unwrap();
    synced(&library).await;
    saved_state = saved_by(&library);
    drop(library);

    // reopened, it draws again before fetching
    let reopened = reopen(
        &cloud,
        &blobs,
        &saved_state,
        &LibraryOptions::default(),
        this_install(),
    );
    let drawn = reopened
        .add_stroke(&doc, PageId::named("p0"), layer(&seed), None, stroke(6.0))
        .await
        .unwrap();
    assert_ne!(drawn, sent);
    synced(&reopened).await;

    assert!(reopened.kept_conflicts().is_empty(), "nothing set aside");
    let landed = account_page(&cloud, &doc, PageId::named("p0"));
    assert!(strokes(&landed).contains(&drawn) && strokes(&landed).contains(&sent));
    let starts: Vec<f32> = landed
        .resolve()
        .unwrap()
        .strokes()
        .filter_map(|(_, line)| match &line.points {
            Points::Packed(points) => points.first().map(|point| point.x),
            Points::Float(_) => None,
        })
        .collect();
    assert!(starts.contains(&5.0) && starts.contains(&6.0));
}

#[tokio::test]
async fn a_page_read_while_the_account_copy_is_newer_shows_the_same_merge_each_time() {
    let cloud = FakeCloud::default();
    let seed = seed();
    let doc = insert_notebook(&cloud, "notes", &[("p0", Some(seed.clone()))]);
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
    library
        .add_stroke(&doc, PageId::named("p0"), layer(&seed), None, stroke(5.0))
        .await
        .unwrap();
    tablet_draws(&cloud, &doc, PageId::named("p0"), 7.0, 2_000);
    // every write is outrun, so the sync fetches the tablet's copy and sends nothing
    cloud.steal_races(crate::library::MAX_ATTEMPTS.into());
    synced(&library).await;
    assert_eq!(library.unsent(), 1);

    let first = shown(&library, &doc, PageId::named("p0")).await;
    assert_eq!(strokes(&first).len(), strokes(&scene(&seed)).len() + 2);
    let again = shown(&library, &doc, PageId::named("p0")).await;
    assert_eq!(again.to_bytes(), first.to_bytes());

    synced(&library).await;
    assert_eq!(
        account_page(&cloud, &doc, PageId::named("p0")).to_bytes(),
        first.to_bytes()
    );
}

#[tokio::test]
async fn a_document_edit_that_cannot_be_saved_is_not_sent() {
    let cloud = FakeCloud::default();
    let seed = seed();
    let doc = insert_notebook(&cloud, "notes", &[("p0", Some(seed.clone()))]);
    let saved_state = SavedState::default();
    let library = reopen(
        &cloud,
        MemoryStore::new(),
        &saved_state,
        &LibraryOptions::default(),
        this_install(),
    );
    synced(&library).await;
    let before = account_page(&cloud, &doc, PageId::named("p0")).to_bytes();

    library
        .add_stroke(&doc, PageId::named("p0"), layer(&seed), None, stroke(5.0))
        .await
        .unwrap();
    let state = library.client().platform().state();
    state.fail_writes(true);
    assert!(
        library
            .sync(&crate::library::SyncOptions::default())
            .await
            .is_err()
    );
    assert_eq!(
        account_page(&cloud, &doc, PageId::named("p0")).to_bytes(),
        before
    );
    assert_eq!(library.unsent(), 1);

    state.fail_writes(false);
    synced(&library).await;
    assert_ne!(
        account_page(&cloud, &doc, PageId::named("p0")).to_bytes(),
        before
    );
    assert_eq!(library.unsent(), 0);
}

#[tokio::test]
async fn edits_taken_from_the_log_replay_after_a_restart() {
    let cloud = FakeCloud::default();
    let seed = seed();
    let doc = insert_notebook(&cloud, "notes", &[("p0", Some(seed.clone()))]);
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
    compacted_now(&library);
    let first = library
        .add_stroke(&doc, PageId::named("p0"), layer(&seed), None, stroke(5.0))
        .await
        .unwrap();
    let second = library
        .add_stroke(
            &doc,
            PageId::named("p0"),
            layer(&seed),
            Some(first),
            stroke(6.0),
        )
        .await
        .unwrap();
    library
        .erase_item(&doc, PageId::named("p0"), layer(&seed), first)
        .await
        .unwrap();
    let shown_before = shown(&library, &doc, PageId::named("p0")).await;
    saved_state = saved_now(&library);
    // a crash, so nothing taken after this is saved
    library
        .add_stroke(&doc, PageId::named("p0"), layer(&seed), None, stroke(7.0))
        .await
        .unwrap();
    drop(library);

    let reopened = reopen(
        &cloud,
        &blobs,
        &saved_state,
        &LibraryOptions::default(),
        this_install(),
    );
    let replayed = shown(&reopened, &doc, PageId::named("p0")).await;
    assert_eq!(replayed.to_bytes(), shown_before.to_bytes(), "ids and all");
    assert!(strokes(&replayed).contains(&second));
    assert!(!strokes(&replayed).contains(&first));
    assert_eq!(reopened.unsent(), 1, "one page with edits");

    // the replayed edits are the ones that land
    synced(&reopened).await;
    assert_eq!(
        account_page(&cloud, &doc, PageId::named("p0")).to_bytes(),
        shown_before.to_bytes()
    );
}

#[tokio::test]
async fn layers_are_added_renamed_and_hidden() {
    let cloud = FakeCloud::default();
    let seed = seed();
    let doc = insert_notebook(&cloud, "notes", &[("p0", Some(seed))]);
    let library = library(&cloud);
    synced(&library).await;
    let layer = library
        .add_layer(&doc, PageId::named("p0"), "second")
        .await
        .unwrap();
    library
        .rename_layer(&doc, PageId::named("p0"), layer, "renamed")
        .await
        .unwrap();
    library
        .set_layer_visible(&doc, PageId::named("p0"), layer, false)
        .await
        .unwrap();
    synced(&library).await;
    let landed = account_page(&cloud, &doc, PageId::named("p0"));
    let resolved = landed.resolve().unwrap();
    let added = resolved.layers().find(|found| found.id == layer).unwrap();
    assert_eq!(added.label, Some("renamed"));
    assert_eq!(added.visible, Some(false));
}

/// two installs that took one author slot apart lose nothing in a merge (docs/crdt.md §4)
#[tokio::test]
async fn installs_that_took_one_slot_apart_lose_nothing() {
    for first in [0, 1] {
        let cloud = FakeCloud::default();
        let seed = seed();
        let layer = layer(&seed);
        let doc = insert_notebook(&cloud, "notes", &[("p0", Some(seed.clone()))]);
        let replicas = [replica(&cloud, first), replica(&cloud, 1 - first)];
        for library in &replicas {
            synced(library).await;
        }
        let mut drawn = starts(&scene(&seed));
        let mut x = 10_000.0;
        let mut draw = async |library: &Library<TestEnv>| {
            x += 1.0;
            library
                .add_stroke(&doc, PageId::named("p0"), layer, None, stroke(x))
                .await
                .unwrap();
            drawn.push(x.to_bits());
        };
        draw(&replicas[0]).await;
        draw(&replicas[1]).await;
        synced(&replicas[0]).await;
        synced(&replicas[1]).await;
        draw(&replicas[0]).await;
        draw(&replicas[1]).await;
        for _ in 0..3 {
            for library in &replicas {
                synced(library).await;
                assert!(
                    account_page(&cloud, &doc, PageId::named("p0"))
                        .resolve()
                        .is_ok()
                );
            }
        }

        let mut kept = Vec::new();
        for library in &replicas {
            assert_eq!(library.unsent(), 0);
            for copy in library.kept_conflicts() {
                kept.extend(starts(&scene(
                    &library.conflict_bytes(&copy).await.unwrap(),
                )));
            }
        }
        let landed = starts(&account_page(&cloud, &doc, PageId::named("p0")));
        for stroke in drawn {
            assert!(landed.contains(&stroke) || kept.contains(&stroke));
        }
    }
}

/// one step of a history over one shared page
#[derive(Debug, Clone)]
enum Step {
    /// a replica draws at the end of the layer
    Draw(usize),
    /// a replica draws after one of the strokes it shows
    DrawAfter(usize, prop::sample::Index),
    /// a replica erases one of the strokes it shows
    Erase(usize, prop::sample::Index),
    /// a replica syncs
    Sync(usize),
    /// the tablet draws on the account's copy
    Tablet,
}

fn step(replicas: usize) -> impl Strategy<Value = Step> {
    prop_oneof![
        (0..replicas).prop_map(Step::Draw),
        (0..replicas, any::<prop::sample::Index>())
            .prop_map(|(at, after)| Step::DrawAfter(at, after)),
        (0..replicas, any::<prop::sample::Index>()).prop_map(|(at, item)| Step::Erase(at, item)),
        (0..replicas).prop_map(Step::Sync),
        (0..replicas).prop_map(Step::Sync),
        Just(Step::Tablet),
    ]
}

pub(super) fn replica(cloud: &FakeCloud, at: usize) -> Library<TestEnv> {
    let seed = u64::try_from(at).unwrap() * 1_000 + 7;
    let client = crate::fake::from_session(
        TestEnv::seeded(cloud.clone(), seed),
        crate::fake::given_session(),
        &options(),
    );
    crate::library::tests::empty_as(client, InstallId::named(&format!("replica {at}"))).unwrap()
}

/// a library for the install `install`, with its own randomness
fn installed(cloud: &FakeCloud, at: u64, install: InstallId) -> Library<TestEnv> {
    let client = crate::fake::from_session(
        TestEnv::seeded(cloud.clone(), at * 1_000 + 7),
        crate::fake::given_session(),
        &options(),
    );
    crate::library::tests::empty_as(client, install).unwrap()
}

/// two installs that ask for the same author slot, the one whose uuid sorts higher first
fn clashing_installs() -> (InstallId, InstallId) {
    let mut by_slot: std::collections::HashMap<u16, InstallId> = std::collections::HashMap::new();
    (0u32..100_000)
        .find_map(|number| {
            let install = InstallId::named(&format!("clashing {number}"));
            let slot = crate::crdt::preferred_slot(&install.to_string());
            let other = by_slot.insert(slot, install)?;
            Some((install.max(other), install.min(other)))
        })
        .expect("two of 255 installs share a slot")
}

/// each stroke the page shows, by id, as where it starts
fn starts_by_id(page: &BlocksPage) -> std::collections::BTreeMap<CrdtId, u32> {
    page.resolve()
        .unwrap()
        .strokes()
        .map(|(id, line)| (id, start(line)))
        .collect()
}

#[tokio::test]
async fn an_install_that_took_a_slot_the_account_gave_away_moves() {
    let cloud = FakeCloud::default();
    let seed = seed();
    let layer = layer(&seed);
    let doc = insert_notebook(&cloud, "notes", &[("p0", Some(seed.clone()))]);
    let page = PageId::named("p0");
    let (higher, lower) = clashing_installs();
    let first = installed(&cloud, 1, higher);
    let stale = installed(&cloud, 2, lower);
    let reader = replica(&cloud, 3);
    for library in [&first, &stale, &reader] {
        synced(library).await;
    }

    first
        .add_stroke(&doc, page, layer, None, stroke(20_001.0))
        .await
        .unwrap();
    synced(&first).await;
    let sent = starts_by_id(&account_page(&cloud, &doc, page));
    // another install reads that and draws
    synced(&reader).await;
    reader
        .add_stroke(&doc, page, layer, None, stroke(20_002.0))
        .await
        .unwrap();
    // an install that has not read it takes the same slot
    stale
        .add_stroke(&doc, page, layer, None, stroke(20_003.0))
        .await
        .unwrap();
    synced(&stale).await;

    let merged = starts_by_id(&account_page(&cloud, &doc, page));
    for (id, start) in &sent {
        assert_eq!(merged.get(id), Some(start), "{id} is the stroke it was");
    }
    let outcome = synced(&reader).await;
    assert_eq!(outcome.report().conflicts, []);
    for library in [&first, &stale, &reader] {
        synced(library).await;
    }
    let account = account_page(&cloud, &doc, page);
    for drawn in [20_001.0f32, 20_002.0, 20_003.0] {
        assert!(starts(&account).contains(&drawn.to_bits()), "{drawn}");
    }
    for library in [&first, &stale, &reader] {
        assert_eq!(library.kept_conflicts(), []);
        assert_eq!(
            shown(library, &doc, page).await.to_bytes(),
            account.to_bytes()
        );
    }
    assert_sound(&cloud);
}

/// the start of each stroke a page shows, which a moved author slot does not change
pub(super) fn starts(page: &BlocksPage) -> Vec<u32> {
    let mut starts: Vec<u32> = page
        .resolve()
        .unwrap()
        .strokes()
        .map(|(_, line)| start(line))
        .collect();
    starts.sort_unstable();
    starts
}

fn start(line: &Stroke) -> u32 {
    match &line.points {
        Points::Float(points) => points.first().map_or(0, |point| point.x.to_bits()),
        Points::Packed(points) => points.first().map_or(0, |point| point.x.to_bits()),
    }
}

async fn converges(replica_count: usize, history: Vec<Step>) {
    let cloud = FakeCloud::default();
    let seed = seed();
    let layer = layer(&seed);
    let doc = insert_notebook(&cloud, "notes", &[("p0", Some(seed.clone()))]);
    let replicas: Vec<Library<TestEnv>> =
        (0..replica_count).map(|at| replica(&cloud, at)).collect();
    let mut drawn = starts(&scene(&seed));
    let mut erased = Vec::new();
    // far from where a real page draws, so each stroke drawn here is told apart
    let mut x = 10_000.0;
    // each takes its own author slot first
    for library in &replicas {
        synced(library).await;
        x += 1.0;
        library
            .add_stroke(&doc, PageId::named("p0"), layer, None, stroke(x))
            .await
            .unwrap();
        drawn.push(x.to_bits());
        synced(library).await;
    }
    for library in &replicas {
        synced(library).await;
    }
    for step in &history {
        x += 1.0;
        match step {
            Step::Draw(at) => {
                replicas[*at]
                    .add_stroke(&doc, PageId::named("p0"), layer, None, stroke(x))
                    .await
                    .unwrap();
                drawn.push(x.to_bits());
            }
            Step::DrawAfter(at, after) => {
                let shown = strokes(&shown(&replicas[*at], &doc, PageId::named("p0")).await);
                let placement = if shown.is_empty() {
                    None
                } else {
                    Some(shown[after.index(shown.len())])
                };
                replicas[*at]
                    .add_stroke(&doc, PageId::named("p0"), layer, placement, stroke(x))
                    .await
                    .unwrap();
                drawn.push(x.to_bits());
            }
            Step::Erase(at, item) => {
                let page = shown(&replicas[*at], &doc, PageId::named("p0")).await;
                let scene = page.resolve().unwrap();
                let shown = scene.strokes().collect::<Vec<_>>();
                if !shown.is_empty() {
                    let (target, line) = shown[item.index(shown.len())];
                    replicas[*at]
                        .erase_item(&doc, PageId::named("p0"), layer, target)
                        .await
                        .unwrap();
                    erased.push(start(line));
                }
            }
            Step::Sync(at) => {
                let outcome = synced(&replicas[*at]).await;
                assert!(
                    outcome.report().conflicts.is_empty(),
                    "{:?}",
                    outcome.report().conflicts
                );
            }
            Step::Tablet => {
                tablet_draws(&cloud, &doc, PageId::named("p0"), x, 1_000);
                drawn.push(x.to_bits());
            }
        }
    }
    for _ in 0..3 {
        for library in &replicas {
            synced(library).await;
        }
    }

    assert_sound(&cloud);
    let account = account_page(&cloud, &doc, PageId::named("p0"));
    // an erase takes every stroke starting where the erased one did, only the seed's own
    let mut expected: Vec<u32> = drawn
        .into_iter()
        .filter(|start| !erased.contains(start))
        .collect();
    expected.sort_unstable();
    assert_eq!(
        starts(&account),
        expected,
        "every stroke drawn and not erased"
    );
    for (at, library) in replicas.iter().enumerate() {
        assert_eq!(library.unsent(), 0, "replica {at} still has edits");
        assert_eq!(library.kept_conflicts(), []);
        assert_eq!(
            shown(library, &doc, PageId::named("p0")).await.to_bytes(),
            account.to_bytes(),
            "replica {at} shows another page"
        );
    }
}

proptest! {
    #![proptest_config(crate::proptest_config(48))]

    #[test]
    fn two_replicas_and_a_tablet_drawing_on_one_page_converge(
        history in proptest::collection::vec(step(2), 0..30)
    ) {
        block_on(converges(2, history));
    }
}

#[tokio::test]
async fn a_sweep_during_an_edit_keeps_the_copy_the_edit_builds_on() {
    let cloud = FakeCloud::default();
    let doc = insert_notebook(&cloud, "notes", &[("p0", None)]);
    let stored = std::sync::Arc::new(std::sync::atomic::AtomicBool::new(false));
    let library = reopen(
        &cloud,
        crate::test_support::SlowStore::new(std::sync::Arc::clone(&stored), |blob| {
            let model = crate::files::page::DeviceModel::Rm110;
            blob.hash() == crate::FileHash::of(&crate::files::page::Page::blank(model).to_bytes())
        }),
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
    let page = PageId::named("p0");
    let (layer, swept) = tokio::join!(library.add_layer(&doc, page, "Layer 1"), sweep);
    layer.unwrap();
    swept.unwrap();
    assert!(
        library
            .page(doc, PageId::named("p0"))
            .await
            .unwrap()
            .is_some()
    );
}

#[tokio::test]
async fn a_page_closed_while_the_tablet_drew_still_merges_with_its_next_stroke() {
    use crate::files::page::{Color, DeviceModel, EncodedStroke, Pen, PointBytes};
    let (seed, _) = crate::files::page::tests::quirky_tablet_page();
    let cloud = FakeCloud::default();
    let doc = insert_notebook(&cloud, "notes", &[("p0", Some(seed))]);
    let library = library(&cloud);
    synced(&library).await;
    let page = PageId::named("p0");

    let document = library.document(doc).unwrap();
    let mut open = document
        .page(page)
        .await
        .unwrap()
        .unwrap()
        .open(DeviceModel::Rm110)
        .await
        .unwrap();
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
    // the tablet draws while the page is open, and a sync lists its copy
    tablet_draws(&cloud, &doc, page, 9.0, 2_000);
    synced(&library).await;
    open.close().await.unwrap();
    tablet_draws(&cloud, &doc, page, 11.0, 3_000);

    let outcome = synced(&library).await;
    assert_eq!(outcome.report().conflicts, []);
}
