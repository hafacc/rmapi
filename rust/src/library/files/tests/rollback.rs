//! a page drawn on after the account answers with a root older than the last one seen

use super::pages::{account_page, layer, scene, seed, starts};
use crate::entities::{ItemId, PageId, Parent};
use crate::fake::{FakeCloud, TestEnv, Unreachable, id};
use crate::files::page::Page;
use crate::files::page::blocks::CrdtId;
use crate::library::tests::{assert_sound, compacted_now, reopen, saved_now, synced, this_install};
use crate::library::{Library, LibraryOptions};
use crate::platform::{MemoryStore, SavedState};
use crate::test_support::{insert_notebook, stroke};
use bytes::Bytes;
use serde_json::Value;

/// how a library is saved before a restart
#[derive(Debug, Clone, Copy)]
enum Saved {
    Log,
    Snapshot,
}

/// a library over a store that outlives it
type Restarted<'store> = Library<TestEnv<&'store MemoryStore<Unreachable>>>;

fn started<'store>(
    cloud: &FakeCloud,
    blobs: &'store MemoryStore<Unreachable>,
    saved: &SavedState,
) -> Restarted<'store> {
    reopen(
        cloud,
        blobs,
        saved,
        &LibraryOptions::default(),
        this_install(),
    )
}

/// a library's account, store and saved state after it sent a stroke drawn at 5
struct Sent {
    cloud: FakeCloud,
    blobs: MemoryStore<Unreachable>,
    saved: SavedState,
    seed: Vec<u8>,
    doc: ItemId,
    stroke: CrdtId,
}

impl Sent {
    async fn new(how: Saved) -> Self {
        let cloud = FakeCloud::default();
        let seed = seed();
        let doc = insert_notebook(&cloud, "notes", &[("p0", Some(seed.clone()))]);
        let blobs = MemoryStore::new();
        let library = started(&cloud, &blobs, &SavedState::default());
        synced(&library).await;
        let stroke = draw(&library, &doc, &seed, 5.0).await;
        synced(&library).await;
        let saved = match how {
            Saved::Log => saved_now(&library),
            Saved::Snapshot => compacted_now(&library),
        };
        drop(library);
        Self {
            cloud,
            blobs,
            saved,
            seed,
            doc,
            stroke,
        }
    }

    fn restart(&self) -> Restarted<'_> {
        started(&self.cloud, &self.blobs, &self.saved)
    }

    async fn draw(&self, library: &Restarted<'_>, x: f32) -> CrdtId {
        draw(library, &self.doc, &self.seed, x).await
    }

    /// sync, and assert the account's page holds the seed's strokes and those drawn at `added`
    async fn lands(&self, library: &Restarted<'_>, added: &[f32]) {
        let outcome = synced(library).await;
        assert_eq!(outcome.report().conflicts, []);
        let mut expected = starts(&scene(&self.seed));
        expected.extend(added.iter().map(|x| x.to_bits()));
        expected.sort_unstable();
        let landed = account_page(&self.cloud, &self.doc, PageId::named("p0"));
        assert_eq!(starts(&landed), expected);
        assert_sound(&self.cloud);
    }
}

/// draw a stroke that starts at `x` on the page's first layer
async fn draw(library: &Restarted<'_>, doc: &ItemId, seed: &[u8], x: f32) -> CrdtId {
    library
        .add_stroke(doc, PageId::named("p0"), layer(seed), None, stroke(x))
        .await
        .unwrap()
}

#[tokio::test]
async fn a_stroke_drawn_after_a_restart_and_a_stale_root_lands_beside_the_one_sent_before() {
    for how in [Saved::Log, Saved::Snapshot] {
        let sent = Sent::new(how).await;
        let library = sent.restart();
        sent.cloud.serve_stale_roots(1);
        synced(&library).await;
        let next = sent.draw(&library, 6.0).await;
        assert_ne!(next, sent.stroke, "{how:?}");
        sent.lands(&library, &[5.0, 6.0]).await;
    }
}

#[tokio::test]
async fn erasing_a_stroke_drawn_after_a_restart_and_a_stale_root_leaves_the_one_sent_before() {
    let sent = Sent::new(Saved::Log).await;
    let library = sent.restart();
    sent.cloud.serve_stale_roots(1);
    synced(&library).await;
    let next = sent.draw(&library, 6.0).await;
    library
        .erase_item(&sent.doc, PageId::named("p0"), layer(&sent.seed), next)
        .await
        .unwrap();
    sent.lands(&library, &[5.0]).await;
}

#[tokio::test]
async fn a_stale_root_after_a_restart_does_not_take_the_library_back() {
    let sent = Sent::new(Saved::Log).await;
    let bytes = |page: Option<Page>| page.as_ref().map(Page::to_bytes);
    let library = sent.restart();
    let shown = bytes(library.page(sent.doc, PageId::named("p0")).await.unwrap());
    sent.cloud.serve_stale_roots(2);
    for _ in 0..3 {
        synced(&library).await;
        let after = library.page(sent.doc, PageId::named("p0")).await.unwrap();
        assert_eq!(bytes(after), shown);
    }
}

#[tokio::test]
async fn a_library_follows_an_account_that_went_back_and_mints_no_id_it_sent() {
    for how in [Saved::Log, Saved::Snapshot] {
        let sent = Sent::new(how).await;
        sent.cloud.rewind();
        let library = sent.restart();
        synced(&library).await;
        let next = sent.draw(&library, 6.0).await;
        assert!(next > sent.stroke, "{how:?}: {next} after {}", sent.stroke);
        sent.lands(&library, &[6.0]).await;
    }
}

#[tokio::test]
async fn a_page_put_back_to_an_older_copy_mints_no_id_it_sent() {
    let sent = Sent::new(Saved::Log).await;
    let library = sent.restart();
    sent.cloud.restore_previous_root();
    synced(&library).await;
    let next = sent.draw(&library, 6.0).await;
    assert!(next > sent.stroke, "{next} after {}", sent.stroke);
    sent.lands(&library, &[6.0]).await;
}

/// `saved` as a build that did not save the root's generation or the pages' counters wrote it
fn as_earlier_builds_saved(saved: &SavedState) -> SavedState {
    let strip = |bytes: &Bytes| match serde_json::from_slice::<Value>(bytes) {
        Ok(mut value) => {
            if value.pointer("/entry/Authors").is_some() {
                // an entry of that build in its place, which changes nothing
                value["entry"] = Value::from("Saving");
            }
            for holder in ["", "/entry/Synced", "/entry/CopyClosed"] {
                if let Some(Value::Object(fields)) = value.pointer_mut(holder) {
                    for added in ["root_generation", "page_counters", "counter", "authors"] {
                        fields.remove(added);
                    }
                }
            }
            Bytes::from(value.to_string())
        }
        // a page edit's entry is not json
        Err(_) => bytes.clone(),
    };
    SavedState::new(
        saved.snapshot().map(strip),
        saved.records().iter().map(strip).collect(),
    )
}

#[tokio::test]
async fn the_first_root_after_an_earlier_builds_state_is_refused_if_stale() {
    for how in [Saved::Log, Saved::Snapshot] {
        for stale in [1, 3] {
            let mut sent = Sent::new(how).await;
            sent.saved = as_earlier_builds_saved(&sent.saved);
            let library = sent.restart();
            sent.cloud.serve_stale_roots(stale);
            synced(&library).await;
            let next = sent.draw(&library, 6.0).await;
            library
                .erase_item(&sent.doc, PageId::named("p0"), layer(&sent.seed), next)
                .await
                .unwrap();
            sent.lands(&library, &[5.0]).await;
        }
    }
}

#[tokio::test]
async fn an_earlier_builds_state_follows_an_account_another_device_moved_on() {
    let mut sent = Sent::new(Saved::Log).await;
    sent.saved = as_earlier_builds_saved(&sent.saved);
    sent.cloud
        .insert_item(id("folder").text().as_str(), "new", Parent::Root);
    let library = sent.restart();
    synced(&library).await;
    assert!(library.tree().get(id("folder")).is_some());
    assert_sound(&sent.cloud);
}

#[tokio::test]
async fn what_an_earlier_build_saved_loads_and_refuses_a_stale_root_once_synced() {
    for how in [Saved::Log, Saved::Snapshot] {
        let mut sent = Sent::new(how).await;
        let earlier = as_earlier_builds_saved(&sent.saved);
        assert_ne!(earlier, sent.saved, "{how:?}");
        sent.saved = earlier;
        let library = sent.restart();
        synced(&library).await;
        let saved = saved_now(&library);
        drop(library);
        sent.saved = saved;

        let library = sent.restart();
        sent.cloud.serve_stale_roots(1);
        synced(&library).await;
        sent.draw(&library, 6.0).await;
        sent.lands(&library, &[5.0, 6.0]).await;
    }
}

/// a library of a new sign-in as the same device, with the authors it mints
fn signed_in<'store>(
    cloud: &FakeCloud,
    blobs: &'store MemoryStore<Unreachable>,
    saved: &SavedState,
) -> Restarted<'store> {
    let client = crate::fake::from_session(
        TestEnv::with_store(cloud.clone(), blobs)
            .with_state(crate::library::tests::state_holding(saved)),
        crate::fake::given_session(),
        &crate::fake::options(),
    );
    Library::load_saved(client, saved, &LibraryOptions::default()).unwrap()
}

#[tokio::test]
async fn a_new_sign_in_at_a_stale_root_never_gives_a_stroke_the_id_of_a_sent_one() {
    for erased in [false, true] {
        let cloud = FakeCloud::default();
        let seed = seed();
        let doc = insert_notebook(&cloud, "notes", &[("p0", Some(seed.clone()))]);
        let page = PageId::named("p0");
        let first = MemoryStore::new();
        let library = signed_in(&cloud, &first, &SavedState::default());
        synced(&library).await;
        draw(&library, &doc, &seed, 5.0).await;
        synced(&library).await;
        let device = library.client().device_id().clone();
        drop(library);

        let second = MemoryStore::new();
        let library = signed_in(&cloud, &second, &SavedState::default());
        assert_eq!(*library.client().device_id(), device);
        cloud.serve_stale_roots(1);
        synced(&library).await;
        let next = draw(&library, &doc, &seed, 6.0).await;
        let mut expected = starts(&scene(&seed));
        expected.push(5.0f32.to_bits());
        if erased {
            library
                .erase_item(&doc, page, layer(&seed), next)
                .await
                .unwrap();
        } else {
            expected.push(6.0f32.to_bits());
        }
        expected.sort_unstable();
        let outcome = synced(&library).await;
        assert_eq!(outcome.report().conflicts, []);
        assert_eq!(starts(&account_page(&cloud, &doc, page)), expected);
    }
}

#[tokio::test]
async fn an_earlier_builds_unsent_edits_keep_their_authors_and_later_strokes_get_a_new_one() {
    let cloud = FakeCloud::default();
    let seed = seed();
    let doc = insert_notebook(&cloud, "notes", &[("p0", Some(seed.clone()))]);
    let page = PageId::named("p0");
    let blobs = MemoryStore::new();
    let earlier = signed_in(&cloud, &blobs, &SavedState::default());
    synced(&earlier).await;
    drop(earlier);
    // as an earlier version's library, which signed as an id derived from the device and name
    let client = crate::fake::from_session(
        TestEnv::with_store(cloud.clone(), &blobs),
        crate::fake::given_session(),
        &crate::fake::options(),
    );
    let derived = client.raw().library_install();
    let earlier = reopen(
        &cloud,
        &blobs,
        &SavedState::default(),
        &LibraryOptions::default(),
        derived,
    );
    synced(&earlier).await;
    draw(&earlier, &doc, &seed, 5.0).await;
    earlier
        .add_page_shown(doc, crate::files::edit::PageSlot::End)
        .await
        .unwrap();
    let content = earlier.content(doc).await.unwrap().unwrap().hash();
    let saved = as_earlier_builds_saved(&saved_now(&earlier));
    drop(earlier);

    let library = signed_in(&cloud, &blobs, &saved);
    assert_ne!(library.install(), derived);
    assert_eq!(
        library.content(doc).await.unwrap().unwrap().hash(),
        content,
        "the saved page is made again as it was"
    );
    draw(&library, &doc, &seed, 6.0).await;
    let saved = saved_now(&library);
    let again = signed_in(&cloud, &blobs, &saved);
    assert_eq!(again.install(), library.install(), "the new id is saved");
    synced(&again).await;
    let shown = again.page(doc, page).await.unwrap().unwrap();
    let authors: Vec<_> = shown.authors().collect();
    assert!(authors.contains(&derived) && authors.contains(&library.install()));
    let landed = starts(&account_page(&cloud, &doc, page));
    for drawn in [5.0f32, 6.0] {
        assert!(landed.contains(&drawn.to_bits()));
    }
}
