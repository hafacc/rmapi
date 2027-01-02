//! stress tests of many replicas, a tablet and a faulty account
//!
//! The long runs are `#[ignore]`d and run weekly in CI (`rust-long.yml`). `PROPTEST_CASES`
//! sets how many histories each tries.

use super::tests::folders;
use super::tree::Tree;
use super::{ConflictReason, ContentError, EditableFile, Library};
use crate::entities::InstallId;
use crate::entities::{FileHash, ItemId, PageId, Parent};
use crate::fake::Unreachable;
use crate::fake::{FakeCloud, TestEnv, TestState, id, options};
use crate::files::Content;
use crate::files::edit::PageSlot;
use crate::library::Handles as _;
use crate::library::Place as _;

use crate::entities::ItemKind;

use crate::files::page::At;
use crate::files::page::blocks::CrdtId;
use crate::files::page::blocks::Points;
use crate::files::page::blocks::{BlocksPage, Stroke};
use crate::files::page::merge_pages;
use crate::files::page::tests::{drawn, edited};
use crate::files::{Metadata, Template};
use crate::platform::{MemoryStore, Store};
use crate::test_support::{block_on, register, stroke};
use futures_util::FutureExt as _;
use proptest::prelude::*;
use proptest::sample::Index;
use serde_json::{Value, json};
use std::collections::{BTreeSet, HashSet};
use std::sync::Arc;

const TABLET: &str = "495ba59f-c943-2b5c-b455-3682f6948906";

/// one step of a history
#[derive(Debug, Clone)]
enum Step {
    Rename(usize, Index, u8),
    Move(usize, Index, Index),
    Trash(usize, Index),
    Restore(usize, Index),
    Pin(usize, Index, bool),
    Create(usize, Index),
    Purge(usize),
    /// a replica draws on the shared page, at the end or after a stroke it shows
    Draw(usize, Option<Index>),
    /// a replica erases a stroke it shows on the shared page
    Erase(usize, Index),
    /// a replica draws on another page of the notebook, adding a layer first if it has none
    DrawElsewhere(usize, Index),
    AddPage(usize, Index),
    /// a replica deletes a page other than the shared one
    DeletePage(usize, Index),
    MovePage(usize, Index, Index),
    SetField(usize, u8),
    /// a replica sets the author of the template's definition
    Define(usize, u8),
    Sync(usize),
    /// a replica saves its library
    Save(usize),
    /// a replica replaces its saved log with a snapshot
    Compact(usize),
    /// a replica's process dies, losing whatever it had not saved, and restarts
    Crash(usize),
    Advance(usize, u16),
    TabletDraws,
    TabletRename(Index, u8, bool),
    TabletField(u8),
    /// the tablet sets the author of the template's definition
    TabletDefine(u8),
    Fault(Fault, u8),
}

/// the next fault of the account
#[derive(Debug, Clone, Copy)]
enum Fault {
    Fail,
    ServerError,
    LoseAnswer,
    Truncate,
    StealRace,
    Swallow,
    Stale,
}

fn fault() -> impl Strategy<Value = Fault> {
    prop_oneof![
        Just(Fault::Fail),
        Just(Fault::ServerError),
        Just(Fault::LoseAnswer),
        Just(Fault::Truncate),
        Just(Fault::StealRace),
        Just(Fault::Swallow),
        Just(Fault::Stale),
    ]
}

fn step(replicas: usize, faults: bool) -> impl Strategy<Value = Step> {
    let at = 0..replicas;
    let index = any::<Index>;
    let fault_weight = if faults { 3 } else { 1 };
    prop_oneof![
        2 => (at.clone(), index(), any::<u8>()).prop_map(|(at, item, name)| Step::Rename(at, item, name % 4)),
        2 => (at.clone(), index(), index()).prop_map(|(at, item, into)| Step::Move(at, item, into)),
        1 => (at.clone(), index()).prop_map(|(at, item)| Step::Trash(at, item)),
        1 => (at.clone(), index()).prop_map(|(at, item)| Step::Restore(at, item)),
        1 => (at.clone(), index(), any::<bool>()).prop_map(|(at, item, starred)| Step::Pin(at, item, starred)),
        1 => (at.clone(), index()).prop_map(|(at, item)| Step::Create(at, item)),
        1 => at.clone().prop_map(Step::Purge),
        5 => (at.clone(), proptest::option::of(index())).prop_map(|(at, after)| Step::Draw(at, after)),
        2 => (at.clone(), index()).prop_map(|(at, item)| Step::Erase(at, item)),
        2 => (at.clone(), index()).prop_map(|(at, page)| Step::DrawElsewhere(at, page)),
        1 => (at.clone(), index()).prop_map(|(at, position)| Step::AddPage(at, position)),
        1 => (at.clone(), index()).prop_map(|(at, page)| Step::DeletePage(at, page)),
        1 => (at.clone(), index(), index()).prop_map(|(at, page, position)| Step::MovePage(at, page, position)),
        1 => (at.clone(), any::<u8>()).prop_map(|(at, value)| Step::SetField(at, value % 4)),
        1 => (at.clone(), any::<u8>()).prop_map(|(at, author)| Step::Define(at, author % 4)),
        6 => at.clone().prop_map(Step::Sync),
        3 => at.clone().prop_map(Step::Save),
        1 => at.clone().prop_map(Step::Compact),
        1 => at.clone().prop_map(Step::Crash),
        1 => (at, any::<u16>()).prop_map(|(at, millis)| Step::Advance(at, millis)),
        2 => Just(Step::TabletDraws),
        1 => (index(), any::<u8>(), any::<bool>()).prop_map(|(item, name, ahead)| Step::TabletRename(item, name % 4, ahead)),
        1 => any::<u8>().prop_map(|value| Step::TabletField(value % 4)),
        1 => any::<u8>().prop_map(|author| Step::TabletDefine(author % 4)),
        fault_weight => (fault(), 1..4u8).prop_map(move |(fault, count)| Step::Fault(fault, if faults { count } else { 0 })),
    ]
}

/// a store that outlives the process holding it
#[derive(Debug, Clone, Default)]
struct Disk(Arc<MemoryStore<Unreachable>>);

impl Store for Disk {
    type Error = Unreachable;

    async fn has(&self, hashes: &[FileHash]) -> Result<Vec<bool>, Self::Error> {
        self.0.has(hashes).await
    }

    async fn get(&self, hash: FileHash) -> Result<Option<bytes::Bytes>, Self::Error> {
        self.0.get(hash).await
    }

    async fn put(&self, blobs: &[crate::platform::Blob]) -> Result<(), Self::Error> {
        self.0.put(blobs).await
    }

    async fn retain(&self, keep: &HashSet<FileHash>) -> Result<(), Self::Error> {
        self.0.retain(keep).await
    }

    async fn clear(&self) -> Result<(), Self::Error> {
        self.0.clear().await
    }
}

/// one install, with its process and what it saved
struct Replica {
    at: usize,
    library: Library<TestEnv<Disk>>,
    disk: Disk,
    /// what the library saved, which outlives its process
    state: Arc<TestState>,
    /// the number of times it has started, so a restart mints new ids
    starts: u64,
    /// strokes drawn on the shared page and saved
    saved_draws: Vec<u32>,
    /// strokes drawn since the last save, which a crash loses
    unsaved_draws: Vec<u32>,
    saved_erases: Vec<u32>,
    unsaved_erases: Vec<u32>,
}

impl Replica {
    fn start(cloud: &FakeCloud, at: usize) -> Self {
        let disk = Disk::default();
        let state = Arc::new(TestState::default());
        let library = open(cloud, at, 0, &disk, &state);
        Self {
            at,
            library,
            disk,
            state,
            starts: 0,
            saved_draws: Vec::new(),
            unsaved_draws: Vec::new(),
            saved_erases: Vec::new(),
            unsaved_erases: Vec::new(),
        }
    }

    fn save(&mut self) {
        self.library
            .save()
            .now_or_never()
            .expect("a save in memory is ready")
            .expect("a save in memory succeeds");
        self.saved();
    }

    /// note that what was drawn and erased so far is saved
    fn saved(&mut self) {
        self.saved_draws.append(&mut self.unsaved_draws);
        self.saved_erases.append(&mut self.unsaved_erases);
    }

    fn compact(&mut self) {
        self.library
            .compact()
            .now_or_never()
            .expect("a save in memory is ready")
            .expect("a save in memory succeeds");
        self.saved();
    }

    /// restart, and return whether the crash lost edits that were not saved
    fn crash(&mut self, cloud: &FakeCloud) -> bool {
        let lost = self.library.has_unsaved();
        self.starts += 1;
        self.unsaved_draws.clear();
        self.unsaved_erases.clear();
        self.library = open(cloud, self.at, self.starts, &self.disk, &self.state);
        lost
    }
}

fn open(
    cloud: &FakeCloud,
    at: usize,
    starts: u64,
    disk: &Disk,
    state: &Arc<TestState>,
) -> Library<TestEnv<Disk>> {
    let seed = (u64::try_from(at).expect("a small index") << 40) | (starts << 32);
    let client = crate::fake::from_session(
        TestEnv::with_store(cloud.clone(), disk.clone())
            .minting_from(seed, true)
            .with_state(Arc::clone(state)),
        crate::fake::given_session(),
        &options(),
    );
    client
        .raw()
        .set_install(InstallId::named(&format!("replica {at}")));
    Library::load_saved(client, &state.saved(), &super::LibraryOptions::default())
        .expect("what was saved opens")
}

fn start(line: &Stroke) -> u32 {
    match &line.points {
        Points::Float(points) => points.first().map_or(0, |point| point.x.to_bits()),
        Points::Packed(points) => points.first().map_or(0, |point| point.x.to_bits()),
    }
}

fn starts(page: &BlocksPage) -> Vec<u32> {
    let mut starts: Vec<u32> = page
        .resolve()
        .expect("a page resolves")
        .strokes()
        .map(|(_, line)| start(line))
        .collect();
    starts.sort_unstable();
    starts
}

/// a page the tablet drew, with one layer and a few strokes
fn seed_page() -> Vec<u8> {
    let mut page =
        BlocksPage::read(&crate::files::page::Page::empty().to_bytes()).expect("a blank page");
    edited(&mut page, TABLET, |edit| {
        let mut layer = edit.add_layer("Layer 1").expect("a layer");
        for x in 0..3u8 {
            layer
                .add_stroke_from(At::End, &stroke(f32::from(x)))
                .expect("a stroke");
        }
    });
    page.to_bytes()
}

/// a notebook with pages `p0` (drawn on) and `p1` (blank)
fn insert_notebook(cloud: &FakeCloud, page: &[u8]) -> ItemId {
    let doc = id("notebook");
    let listed: Vec<Value> = ["p0", "p1"]
        .iter()
        .zip(["ba", "bb"])
        .zip(2..)
        .map(|((page, idx), counter)| {
            let stamp = format!("1:{counter}");
            json!({
                "id": PageId::named(page),
                "idx": register(&stamp, &json!(idx)),
                "template": register(&stamp, &json!("Blank")),
            })
        })
        .collect();
    let content = json!({
        "coverPageNumber": -1,
        "documentMetadata": {},
        "extraMetadata": {},
        "fileType": "notebook",
        "fontName": "",
        "lineHeight": -1,
        "orientation": "portrait",
        "pageCount": 2,
        "textAlignment": "justify",
        "textScale": 1,
        "cPages": {
            "lastOpened": register("1:1", &json!("p0")),
            "original": register("0:0", &json!(-1)),
            "pages": listed,
            "uuids": [{"first": TABLET, "second": 1}],
        },
    });
    let metadata = Metadata::new_item_at("notebook", Parent::Root, ItemKind::Document, 1_000);
    cloud.insert_files(
        doc.text().as_str(),
        &[
            (format!("{doc}.metadata"), metadata.to_bytes()),
            (
                format!("{doc}.content"),
                serde_json::to_vec(&content).expect("content"),
            ),
            (format!("{doc}/{}.rm", PageId::named("p0")), page.to_vec()),
        ],
    );
    doc
}

/// the state every replica runs a history against
struct World {
    cloud: FakeCloud,
    doc: ItemId,
    layer: CrdtId,
    replicas: Vec<Replica>,
    /// strokes the tablet drew on the shared page
    tablet_draws: Vec<u32>,
    /// strokes any replica erased, saved or not
    erased: HashSet<u32>,
    /// the x of the next stroke, which tells strokes apart
    next_x: f32,
}

/// the items a replica may pick for a library edit, which excludes the notebook
fn ids(tree: &Tree, doc: &ItemId) -> Vec<ItemId> {
    tree.ids().filter(|id| id != doc).collect()
}

/// assert a document edit failed for want of the account or of a sync that a crash lost
fn tolerated<V: std::fmt::Debug, E: Tolerable>(result: &Result<V, E>) {
    match result {
        Ok(_) => {}
        Err(error) if error.tolerable() => {}
        Err(other) => panic!("a document edit failed: {other:?}"),
    }
}

/// an error a document edit may meet for want of the account or of a sync that a crash lost
trait Tolerable: std::fmt::Debug {
    /// whether the edit failed for want of the account or of the item
    fn tolerable(&self) -> bool;
}

impl<T: std::fmt::Debug> Tolerable for ContentError<T> {
    fn tolerable(&self) -> bool {
        matches!(self, Self::NotHeld(_))
    }
}

impl<T: std::fmt::Debug> Tolerable for super::OpenPageError<T> {
    fn tolerable(&self) -> bool {
        matches!(self, Self::Account(_) | Self::NotHeld(_))
    }
}

impl<T: std::fmt::Debug> Tolerable for super::DefinitionError<T> {
    fn tolerable(&self) -> bool {
        matches!(self, Self::Account(_) | Self::NotHeld(_))
    }
}

async fn page_list<P: crate::platform::Platform>(
    library: &Library<P>,
    doc: &ItemId,
) -> Option<Vec<PageId>> {
    let content = library.content(*doc).await.ok()??;
    let page_list = content.as_document()?.page_list()?;
    Some(page_list.ordered().map(|page| page.id).collect())
}

async fn shown_page<P: crate::platform::Platform>(
    library: &Library<P>,
    doc: &ItemId,
    page: PageId,
) -> Option<BlocksPage> {
    match library.page(*doc, page).await {
        Ok(Some(shown)) if shown.legacy().is_none() => Some(shown.to_blocks()),
        _ => None,
    }
}

impl World {
    async fn new(replica_count: usize) -> Self {
        let cloud = FakeCloud::default();
        cloud.insert_item(id("f0").text().as_str(), "f0", Parent::Root);
        cloud.insert_item(id("f1").text().as_str(), "f1", Parent::Folder(id("f0")));
        cloud.insert_document(id("d0").text().as_str(), "d0", b"one");
        let template = Metadata::new_item_at("t0", Parent::Root, ItemKind::Template, 1);
        cloud.insert_raw(id("t0").text().as_str(), &template);
        let page = seed_page();
        let layer = BlocksPage::read(&page)
            .expect("the seed")
            .resolve()
            .expect("the seed resolves")
            .layers()
            .next()
            .expect("a layer")
            .id;
        let doc = insert_notebook(&cloud, &page);
        let replicas: Vec<Replica> = (0..replica_count)
            .map(|at| Replica::start(&cloud, at))
            .collect();
        for replica in &replicas {
            replica
                .library
                .sync(&crate::library::SyncOptions::default())
                .await
                .expect("a first sync");
        }
        Self {
            cloud,
            doc,
            layer,
            replicas,
            tablet_draws: Vec::new(),
            erased: HashSet::new(),
            next_x: 10_000.0,
        }
    }

    fn mint_x(&mut self) -> f32 {
        self.next_x += 1.0;
        self.next_x
    }

    fn pick(&self, at: usize, index: Index) -> Option<ItemId> {
        let ids = ids(&self.replicas[at].library.tree(), &self.doc);
        (!ids.is_empty()).then(|| ids[index.index(ids.len())])
    }

    #[expect(
        clippy::too_many_lines,
        reason = "a match with one arm for each kind of step"
    )]
    async fn run(&mut self, step: &Step) {
        let names = ["one", "two", "three", "four"];
        let doc = self.doc;
        match step {
            Step::Rename(at, item, name) => {
                if let Some(item) = self.pick(*at, *item) {
                    let _ = self.replicas[*at]
                        .library
                        .rename(item, names[usize::from(*name)]);
                }
            }
            Step::Move(at, item, into) => {
                if let Some(item) = self.pick(*at, *item) {
                    let library = &self.replicas[*at].library;
                    let folders = folders(&library.tree());
                    let parent = if folders.is_empty() || into.index(folders.len() + 1) == 0 {
                        Parent::Root
                    } else {
                        Parent::Folder(folders[into.index(folders.len())])
                    };
                    let _ = library.move_to(item, parent);
                }
            }
            Step::Trash(at, item) => {
                if let Some(item) = self.pick(*at, *item) {
                    let _ = self.replicas[*at].library.trash_item(item);
                }
            }
            Step::Restore(at, item) => {
                if let Some(item) = self.pick(*at, *item) {
                    let _ = self.replicas[*at].library.restore_to(item, Parent::Root);
                }
            }
            Step::Pin(at, item, starred) => {
                if let Some(item) = self.pick(*at, *item) {
                    let _ = self.replicas[*at].library.star(item, *starred);
                }
            }
            Step::Create(at, into) => {
                let library = &self.replicas[*at].library;
                let folders = folders(&library.tree());
                if folders.is_empty() {
                    library.root().create_folder("made");
                } else {
                    let folder = library.folder(folders[into.index(folders.len())]);
                    folder
                        .expect("a folder the tree lists")
                        .create_folder("made");
                }
            }
            Step::Purge(at) => {
                let library = &self.replicas[*at].library;
                let trashed: Vec<ItemId> =
                    library.tree().trash_ids().filter(|id| *id != doc).collect();
                for id in trashed {
                    let _ = library.purge(id);
                }
            }
            Step::Draw(at, after) => {
                let x = self.mint_x();
                let replica = &mut self.replicas[*at];
                let placement = match (
                    after,
                    shown_page(&replica.library, &doc, PageId::named("p0")).await,
                ) {
                    (Some(after), Some(page)) => {
                        let shown: Vec<CrdtId> = page
                            .resolve()
                            .expect("a shown page resolves")
                            .strokes()
                            .map(|(id, _)| id)
                            .collect();
                        if shown.is_empty() {
                            None
                        } else {
                            Some(shown[after.index(shown.len())])
                        }
                    }
                    _ => None,
                };
                let drawn = replica
                    .library
                    .add_stroke(&doc, PageId::named("p0"), self.layer, placement, stroke(x))
                    .await;
                tolerated(&drawn);
                if drawn.is_ok() {
                    replica.unsaved_draws.push(x.to_bits());
                }
            }
            Step::Erase(at, item) => {
                let replica = &mut self.replicas[*at];
                if let Some(page) = shown_page(&replica.library, &doc, PageId::named("p0")).await {
                    let target = {
                        let scene = page.resolve().expect("a shown page resolves");
                        let shown = scene.strokes().collect::<Vec<_>>();
                        (!shown.is_empty()).then(|| {
                            let (target, line) = shown[item.index(shown.len())];
                            (target, start(line))
                        })
                    };
                    if let Some((target, x)) = target {
                        let erased = replica
                            .library
                            .erase_item(&doc, PageId::named("p0"), self.layer, target)
                            .await;
                        tolerated(&erased);
                        if erased.is_ok() {
                            replica.unsaved_erases.push(x);
                            self.erased.insert(x);
                        }
                    }
                }
            }
            Step::DrawElsewhere(at, page) => {
                let x = self.mint_x();
                let library = &self.replicas[*at].library;
                let Some(pages) = page_list(library, &doc).await else {
                    return;
                };
                let others: Vec<&PageId> = pages.iter().filter(|page| **page != "p0").collect();
                if others.is_empty() {
                    return;
                }
                let page = *others[page.index(others.len())];
                let layer = match shown_page(library, &doc, page).await {
                    Some(scene) => scene
                        .resolve()
                        .ok()
                        .and_then(|scene| scene.layers().next().map(|layer| layer.id)),
                    None => None,
                };
                let layer = if let Some(layer) = layer {
                    layer
                } else {
                    let added = library.add_layer(&doc, page, "Layer 1").await;
                    tolerated(&added);
                    let Ok(layer) = added else {
                        return;
                    };
                    layer
                };
                let drawn = library.add_stroke(&doc, page, layer, None, stroke(x)).await;
                tolerated(&drawn);
            }
            Step::AddPage(at, position) => {
                let library = &self.replicas[*at].library;
                let Some(pages) = page_list(library, &doc).await else {
                    return;
                };
                let at = match position.index(pages.len() + 2) {
                    0 => PageSlot::Start,
                    1 => PageSlot::End,
                    after => PageSlot::After(pages[after - 2]),
                };
                tolerated(&library.add_page_shown(doc, at).await);
            }
            Step::DeletePage(at, page) => {
                let library = &self.replicas[*at].library;
                let Some(pages) = page_list(library, &doc).await else {
                    return;
                };
                let others: Vec<&PageId> = pages.iter().filter(|page| **page != "p0").collect();
                if !others.is_empty() {
                    let page = others[page.index(others.len())];
                    tolerated(&library.delete_page(doc, *page).await);
                }
            }
            Step::MovePage(at, page, position) => {
                let library = &self.replicas[*at].library;
                let Some(pages) = page_list(library, &doc).await else {
                    return;
                };
                let page = &pages[page.index(pages.len())];
                let at = match position.index(pages.len() + 1) {
                    0 => PageSlot::Start,
                    after => PageSlot::After(pages[after - 1]),
                };
                let moved = library.move_page(doc, *page, at).await;
                // moving a page after itself is refused
                if !matches!(
                    moved,
                    Err(ContentError::PageNotFound { .. } | ContentError::Edit(_))
                ) {
                    tolerated(&moved);
                }
            }
            Step::SetField(at, value) => {
                let library = &self.replicas[*at].library;
                tolerated(
                    &library
                        .set_content_field(
                            doc,
                            &crate::files::ContentField::TextScale(f64::from(*value) / 2.0 + 1.0),
                        )
                        .await,
                );
            }
            Step::Define(at, author) => {
                let library = &self.replicas[*at].library;
                if let Some(template) = library.template(id("t0")) {
                    let edited = match template.definition().await {
                        Ok(mut definition) => {
                            definition.set_author(names[usize::from(*author)]);
                            template.put_definition(&mut definition).await.map(drop)
                        }
                        Err(error) => Err(error),
                    };
                    tolerated(&edited);
                }
            }
            Step::Sync(at) => {
                let replica = &mut self.replicas[*at];
                match replica
                    .library
                    .sync(&crate::library::SyncOptions::default())
                    .await
                {
                    Ok(_) => {}
                    Err(error) => assert!(
                        matches!(error, crate::library::SyncError::Account(_)),
                        "a sync failed other than at the account: {error:?}"
                    ),
                }
                if !replica.library.has_unsaved() {
                    replica.saved();
                }
            }
            Step::Save(at) => self.replicas[*at].save(),
            Step::Compact(at) => self.replicas[*at].compact(),
            Step::Crash(at) => {
                let cloud = self.cloud.clone();
                self.replicas[*at].crash(&cloud);
            }
            Step::Advance(at, millis) => {
                self.replicas[*at]
                    .library
                    .client()
                    .raw()
                    .platform()
                    .advance(u64::from(*millis));
            }
            Step::TabletDraws => {
                let x = self.mint_x();
                let Some(bytes) = self.cloud.file(
                    doc.text().as_str(),
                    &format!("{doc}/{}.rm", PageId::named("p0")),
                ) else {
                    return;
                };
                let mut page = BlocksPage::read(&bytes).expect("the account's page reads");
                let layer = self.layer;
                edited(&mut page, TABLET, |edit| {
                    drawn(edit, layer, At::End, &stroke(x))
                });
                self.cloud.put_file(
                    doc.text().as_str(),
                    &format!("{doc}/{}.rm", PageId::named("p0")),
                    page.to_bytes(),
                    1_700_000_000_000,
                );
                self.tablet_draws.push(x.to_bits());
            }
            Step::TabletRename(item, name, ahead) => {
                let mut items: Vec<String> = self
                    .cloud
                    .named_items()
                    .into_iter()
                    .map(|(id, _, _)| id)
                    .collect();
                items.sort();
                if !items.is_empty() {
                    let item = &items[item.index(items.len())];
                    let stamp = if *ahead { 99_000_000_000_000 } else { 2000 };
                    self.cloud.edit_metadata(item, |metadata| {
                        metadata.name = names[usize::from(*name)].to_owned();
                        metadata.last_modified = stamp;
                    });
                }
            }
            Step::TabletField(value) => {
                self.cloud.edit_content(doc.text().as_str(), |content| {
                    content["textScale"] = json!(f64::from(*value) + 1.5);
                });
            }
            Step::TabletDefine(author) => {
                let name = id("t0").text();
                let file = format!("{name}.template");
                if let Some(bytes) = self.cloud.file(name.as_str(), &file) {
                    let mut definition = Template::parse(&bytes, 0).expect("a definition");
                    definition.set_author(names[usize::from(*author)]);
                    self.cloud.put_file(
                        name.as_str(),
                        &file,
                        definition.to_bytes(),
                        1_700_000_000_000,
                    );
                }
            }
            Step::Fault(fault, count) => {
                let count = u64::from(*count);
                match fault {
                    Fault::Fail => self.cloud.fail_requests(count),
                    Fault::ServerError => self.cloud.server_errors(count),
                    Fault::LoseAnswer => self.cloud.lose_answers(count),
                    Fault::Truncate => self.cloud.truncate_reads(count),
                    Fault::StealRace => self.cloud.steal_races(count),
                    Fault::Swallow => self.cloud.swallow_responses(count),
                    Fault::Stale => self.cloud.serve_stale_roots(count),
                }
            }
        }
    }

    fn calm(&self) {
        self.cloud.fail_requests(0);
        self.cloud.server_errors(0);
        self.cloud.lose_answers(0);
        self.cloud.truncate_reads(0);
        self.cloud.steal_races(0);
        self.cloud.swallow_responses(0);
        self.cloud.serve_stale_roots(0);
    }

    #[expect(
        clippy::too_many_lines,
        reason = "a list of checks that share the settled state"
    )]
    async fn settle_and_check(&mut self) {
        self.calm();
        for replica in &mut self.replicas {
            replica.save();
        }
        for _ in 0..3 {
            for replica in &self.replicas {
                replica
                    .library
                    .sync(&crate::library::SyncOptions::default())
                    .await
                    .expect("a quiet sync");
            }
        }
        for replica in &mut self.replicas {
            replica.save();
        }

        assert!(
            self.cloud.is_whole(),
            "an index named a blob the server never got"
        );
        let doc = self.doc;
        let account_items = {
            let mut items: Vec<(String, String)> = self
                .cloud
                .named_items()
                .into_iter()
                .map(|(id, name, _)| (id, name))
                .collect();
            items.sort();
            items
        };
        let fields = |tree: &Tree| {
            let mut fields: Vec<(String, String, Parent, bool, bool)> = tree
                .items()
                .map(|(id, item)| {
                    (
                        id.text().as_str().to_owned(),
                        item.name.value.clone(),
                        item.parent.value,
                        item.starred.value,
                        tree.stray(id),
                    )
                })
                .collect();
            fields.sort_by(|left, right| left.0.cmp(&right.0));
            fields
        };
        let agreed = fields(&self.replicas[0].library.tree());
        let shown: Vec<(String, String)> = agreed
            .iter()
            .map(|(id, name, ..)| (id.clone(), name.clone()))
            .collect();
        assert_eq!(
            shown, account_items,
            "a replica shows what the account holds"
        );

        let account_content = Content::from_file(
            &self
                .cloud
                .file(doc.text().as_str(), &format!("{doc}.content"))
                .expect("the notebook's content"),
        )
        .expect("a content");
        let account_page = |page: PageId| {
            self.cloud
                .file(doc.text().as_str(), &format!("{doc}/{page}.rm"))
                .map(|bytes| BlocksPage::read(&bytes).expect("an account page reads"))
        };
        let pages: Vec<PageId> = account_content
            .as_document()
            .and_then(|document| document.page_list())
            .expect("a page list")
            .ordered()
            .map(|page| page.id)
            .collect();
        for page in &pages {
            if let Some(scene) = account_page(*page) {
                let bytes = scene.to_bytes();
                scene
                    .resolve()
                    .unwrap_or_else(|error| panic!("page {page} does not resolve: {error}"));
                assert_eq!(
                    BlocksPage::read(&bytes).expect("reads").to_bytes(),
                    bytes,
                    "page {page} does not write back"
                );
                assert_eq!(
                    merge_pages(&bytes, &bytes).expect("merges").to_bytes(),
                    bytes,
                    "page {page} changes merging with itself"
                );
            }
        }

        let template = id("t0").text();
        let account_definition = self
            .cloud
            .file(template.as_str(), &format!("{template}.template"))
            .map(|bytes| {
                let mut definition = Template::parse(&bytes, 0).expect("a definition");
                // a tablet renames only the `.metadata`, and the library names it as the item
                if let Some(metadata) = self.cloud.metadata(template.as_str()) {
                    definition.named_as_read(metadata.name());
                }
                definition
            });

        let mut kept: BTreeSet<u32> = BTreeSet::new();
        let mut kept_pages: Vec<BTreeSet<u32>> = Vec::new();
        for replica in &self.replicas {
            let library = &replica.library;
            assert_eq!(
                library.unsent(),
                0,
                "replica {} has edits queued",
                replica.at
            );
            assert_eq!(
                fields(&library.tree()),
                agreed,
                "replica {} disagrees",
                replica.at
            );
            let content = library.content(doc).await.expect("content").expect("some");
            assert_eq!(*content, account_content, "replica {} content", replica.at);
            let shown = match library.template(id("t0")) {
                Some(template) => Some(template.definition().await.expect("a definition")),
                None => None,
            };
            assert_eq!(
                shown, account_definition,
                "replica {} shows another definition",
                replica.at
            );
            for page in &pages {
                let shown = shown_page(library, &doc, *page)
                    .await
                    .map(|page| page.to_bytes());
                let account = account_page(*page).map(|page| page.to_bytes());
                assert_eq!(shown, account, "replica {} shows page {page}", replica.at);
            }
            for copy in library.kept_conflicts() {
                let deleted = matches!(copy.reason, ConflictReason::PageDeleted)
                    && copy.file.page().is_some_and(|page| !pages.contains(&page));
                // beside ink on a page another replica deleted, two known limits are a
                // contradictory merge order and a renumbered install
                assert!(
                    deleted
                        || copy
                            .reason
                            .to_string()
                            .starts_with("the merged page does not resolve")
                        || copy
                            .reason
                            .to_string()
                            .contains("has a different slot on each side"),
                    "replica {} kept a copy of {:?}: {}",
                    replica.at,
                    copy.file,
                    copy.reason
                );
                if copy.file == EditableFile::Page(PageId::named("p0")) {
                    let bytes = library
                        .conflict_bytes(&copy)
                        .await
                        .expect("a conflict copy");
                    let page: BTreeSet<u32> = starts(&BlocksPage::read(&bytes).expect("reads"))
                        .into_iter()
                        .collect();
                    kept.extend(&page);
                    kept_pages.push(page);
                }
            }
        }

        let landed: BTreeSet<u32> =
            starts(&account_page(PageId::named("p0")).expect("the shared page"))
                .into_iter()
                .collect();
        let saved_erases: HashSet<u32> = self
            .replicas
            .iter()
            .flat_map(|replica| replica.saved_erases.iter().copied())
            .collect();
        for drawn in self
            .replicas
            .iter()
            .flat_map(|replica| replica.saved_draws.iter())
            .chain(&self.tablet_draws)
        {
            if !self.erased.contains(drawn) {
                assert!(
                    landed.contains(drawn) || kept.contains(drawn),
                    "stroke {} was lost",
                    f32::from_bits(*drawn)
                );
            }
        }
        #[expect(
            clippy::iter_over_hash_type,
            reason = "each is checked alone, in any order"
        )]
        for erased in &saved_erases {
            // an erase held in a conflict copy was not sent
            let kept_back = kept_pages.iter().any(|page| !page.contains(erased));
            assert!(
                !landed.contains(erased) || kept_back,
                "stroke {} came back",
                f32::from_bits(*erased)
            );
        }

        // what was saved reopens to the same library and pages
        for at in 0..self.replicas.len() {
            let before = fields(&self.replicas[at].library.tree());
            let page = shown_page(&self.replicas[at].library, &doc, PageId::named("p0"))
                .await
                .map(|page| page.to_bytes());
            let cloud = self.cloud.clone();
            assert!(!self.replicas[at].crash(&cloud), "everything was saved");
            let library = &self.replicas[at].library;
            assert_eq!(
                fields(&library.tree()),
                before,
                "replica {at} reopened changed"
            );
            assert_eq!(
                shown_page(library, &doc, PageId::named("p0"))
                    .await
                    .map(|page| page.to_bytes()),
                page
            );
        }

        let writes = self.cloud.traffic().root_writes;
        for replica in &self.replicas {
            replica
                .library
                .sync(&crate::library::SyncOptions::default())
                .await
                .expect("an idle sync");
        }
        assert_eq!(
            self.cloud.traffic().root_writes,
            writes,
            "an idle sync wrote"
        );
    }
}

async fn history(replica_count: usize, steps: Vec<Step>) {
    let mut world = World::new(replica_count).await;
    for step in &steps {
        world.run(step).await;
    }
    world.settle_and_check().await;
}

proptest! {
    #![proptest_config(crate::proptest_config(8))]

    #[test]
    fn three_replicas_with_faults_converge(
        steps in proptest::collection::vec(step(3, true), 0..60)
    ) {
        block_on(history(3, steps));
    }
}

proptest! {
    #![proptest_config(crate::proptest_config(64))]

    #[test]
    #[ignore = "long; run weekly by rust-long.yml"]
    fn many_replicas_converge_over_long_histories(
        replicas in 5..=8usize,
        steps in proptest::collection::vec(step(8, false), 100..400)
    ) {
        let steps = steps.into_iter().map(|step| retarget(step, replicas)).collect();
        block_on(history(replicas, steps));
    }

    #[test]
    #[ignore = "long; run weekly by rust-long.yml"]
    fn many_replicas_converge_through_faults(
        replicas in 5..=8usize,
        steps in proptest::collection::vec(step(8, true), 100..400)
    ) {
        let steps = steps.into_iter().map(|step| retarget(step, replicas)).collect();
        block_on(history(replicas, steps));
    }
}

/// retarget a step for one of eight replicas onto one of `count`
fn retarget(step: Step, count: usize) -> Step {
    let on = |at: usize| at % count;
    match step {
        Step::Rename(at, item, name) => Step::Rename(on(at), item, name),
        Step::Move(at, item, into) => Step::Move(on(at), item, into),
        Step::Trash(at, item) => Step::Trash(on(at), item),
        Step::Restore(at, item) => Step::Restore(on(at), item),
        Step::Pin(at, item, starred) => Step::Pin(on(at), item, starred),
        Step::Create(at, into) => Step::Create(on(at), into),
        Step::Purge(at) => Step::Purge(on(at)),
        Step::Draw(at, after) => Step::Draw(on(at), after),
        Step::Erase(at, item) => Step::Erase(on(at), item),
        Step::DrawElsewhere(at, page) => Step::DrawElsewhere(on(at), page),
        Step::AddPage(at, position) => Step::AddPage(on(at), position),
        Step::DeletePage(at, page) => Step::DeletePage(on(at), page),
        Step::MovePage(at, page, position) => Step::MovePage(on(at), page, position),
        Step::SetField(at, value) => Step::SetField(on(at), value),
        Step::Define(at, author) => Step::Define(on(at), author),
        Step::Sync(at) => Step::Sync(on(at)),
        Step::Save(at) => Step::Save(on(at)),
        Step::Compact(at) => Step::Compact(on(at)),
        Step::Crash(at) => Step::Crash(on(at)),
        Step::Advance(at, millis) => Step::Advance(on(at), millis),
        other => other,
    }
}
