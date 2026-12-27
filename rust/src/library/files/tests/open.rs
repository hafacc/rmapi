//! tests of pages opened for writing

use super::insert_notebook;
use super::pages::{
    account_page, block_on, layer, replica, seed, starts, tablet_draws,
    tablet_writes_an_unknown_block,
};
use crate::ClientFiles as _;
use crate::entities::{InstallId, ItemId, PageId};
use crate::error::{AllPagesError, AlreadyOpen, OpenPageError};
use crate::fake::{FakeCloud, TestEnv, Unreachable};
use crate::files::page::TextOffset;
use crate::files::page::blocks::BlocksPage;
use crate::files::page::blocks::CrdtId;
use crate::files::page::blocks::Points;
use crate::files::page::tests::at_units;
use crate::files::page::tests::live_edit::Reader;
use crate::files::page::{
    At, Color, EncodedStroke, LayerError, Page, PageChange, PageChanges, Pen, PointBytes, Slot,
};
use crate::library::Handles as _;
use crate::library::Place as _;
use crate::library::tests::{assert_sound, library, synced};
use crate::library::tests::{
    compacted_now, reopen, save_new, save_now, saved_by, saved_now, this_install,
};
use crate::library::{
    ConflictReason, EditableFile, Library, LibraryOptions, LibraryRef, OpenPage, PageEdit,
};
use crate::platform::{MemoryStore, SavedState, Store};
use bytes::Bytes;
use proptest::prelude::*;
use std::assert_matches;
use std::sync::Arc;

type Handle<'library, S = MemoryStore<Unreachable>> = OpenPage<&'library Library<TestEnv<S>>>;

/// one point as a version 2 stroke block holds it
fn point(x: f32, speed: u16, width: u16, pressure: u8) -> Vec<u8> {
    let mut bytes = Vec::with_capacity(14);
    bytes.extend_from_slice(&x.to_le_bytes());
    bytes.extend_from_slice(&1.0f32.to_le_bytes());
    bytes.extend_from_slice(&speed.to_le_bytes());
    bytes.extend_from_slice(&width.to_le_bytes());
    bytes.extend_from_slice(&[128, pressure]);
    bytes
}

fn stroke_of(points: &[u8]) -> EncodedStroke<'_> {
    EncodedStroke {
        pen: Pen::from_code(17),
        color: Color::from_code(0),
        color_rgba: None,
        thickness_scale: 2.0,
        starting_length: 0.0,
        points: PointBytes::packed(points).unwrap(),
    }
}

/// an open page being edited, and the place of one of its layers
struct On<'open, R: LibraryRef> {
    edit: PageEdit<'open, R>,
    layer: crate::files::page::LayerId,
}

impl<R: LibraryRef> On<'_, R> {
    fn layer(&mut self) -> crate::files::page::LayerMut<'_> {
        self.edit.layer(self.layer).unwrap()
    }
}

/// the layer of the page with an id, to edit
fn on<R: LibraryRef>(page: &mut OpenPage<R>, layer: CrdtId) -> On<'_, R> {
    let edit = page.edit().unwrap();
    let layer = edit.page().layer_id(layer);
    On { edit, layer }
}

fn draw<R: LibraryRef>(page: &mut OpenPage<R>, layer: CrdtId, x: f32) -> Slot {
    on(page, layer)
        .layer()
        .add_stroke(At::End, &stroke_of(&point(x, 40, 16, 204)))
        .unwrap()
}

/// a reader that holds only the page
fn fresh(live: &Page) -> Reader {
    let mut reader = Reader::default();
    reader.apply_all(&live.changes_since(crate::files::page::PageVersion::default()));
    reader
}

/// the strokes a layer of the page shows
fn shown(live: &Page, layer: CrdtId) -> Vec<Slot> {
    live.layers()
        .filter(|held| held.node() == layer)
        .flat_map(|held| held.strokes())
        .map(|stroke| stroke.slot())
        .collect()
}

/// the blocks of the page as the library shows it
async fn library_page<S: Store<Error = Unreachable>>(
    library: &Library<TestEnv<S>>,
    doc: &ItemId,
    page: PageId,
) -> BlocksPage {
    match library.page(*doc, page).await.unwrap() {
        Some(shown) if shown.legacy().is_none() => shown.to_blocks(),
        other => panic!("{other:?}"),
    }
}

/// a writer that shows only the changes it is given, starting from nothing
struct Writer<'library> {
    page: Handle<'library>,
    reader: Reader,
    version: crate::files::page::PageVersion,
    resets: usize,
}

impl<'library> Writer<'library> {
    async fn open(library: &'library Library<TestEnv>, doc: &ItemId, page: PageId) -> Self {
        let mut writer = Writer {
            page: library
                .document(*doc)
                .unwrap()
                .page_of(page)
                .open(crate::files::page::DeviceModel::Rm110)
                .await
                .unwrap(),
            reader: Reader::default(),
            version: crate::files::page::PageVersion::default(),
            resets: 0,
        };
        assert!(
            matches!(writer.catch_up(), PageChanges::Reset(_)),
            "the page whole"
        );
        writer.resets = 0;
        writer
    }

    /// take the changes and assert the reader shows what the copy does
    fn catch_up(&mut self) -> PageChanges<'_> {
        let changes = self.page.changes_since(self.version);
        if matches!(changes, PageChanges::Reset(_)) {
            self.resets += 1;
        }
        self.reader.apply_all(&changes);
        self.version = self.page.version();
        assert_eq!(self.reader, fresh(&self.page));
        changes
    }

    fn bytes(&self) -> Vec<u8> {
        self.page.to_bytes()
    }
}

#[tokio::test]
async fn an_edit_shows_on_the_copy_at_once_and_lands_once_closed() {
    let cloud = FakeCloud::default();
    let seed = seed();
    let layer = layer(&seed);
    let doc = insert_notebook(&cloud, "notes", &[("p0", Some(seed.clone()))]);
    let library = library(&cloud);
    synced(&library).await;
    let mut writer = Writer::open(&library, &doc, PageId::named("p0")).await;

    let traffic = cloud.traffic();
    let before = library.version();
    let mut points = point(5.0, 11, 22, 33);
    points.extend(point(6.0, 44, 55, 66));
    let slot = on(&mut writer.page, layer)
        .layer()
        .add_stroke(At::End, &stroke_of(&points))
        .unwrap();
    assert_eq!(cloud.traffic(), traffic, "drawing needs no network");
    assert_eq!(library.version(), before, "the library is as it was");
    let drawn_on = writer.page.layer_id(layer);
    let PageChanges::Delta(changes) = writer.catch_up() else {
        panic!("an edit is a change, not a reload");
    };
    assert_matches!(
        changes.collect::<Vec<_>>()[..],
        [PageChange::StrokeAdd { node, slot: added, .. }] if *node == drawn_on && *added == slot
    );
    assert_eq!(
        writer.page.stroke(slot).unwrap().stroke().points.as_bytes(),
        points
    );
    let second = draw(&mut writer.page, layer, 7.0);
    on(&mut writer.page, layer).layer().erase([second]).unwrap();
    writer.catch_up();
    assert_eq!(
        library.unsent(),
        0,
        "nothing is sent while the page is open"
    );
    synced(&library).await;
    assert_eq!(
        account_page(&cloud, &doc, PageId::named("p0")).to_bytes(),
        seed
    );

    let shown = writer.bytes();
    writer.page.close().await.unwrap();
    assert!(library.version() != before, "closing changes the page");
    assert_eq!(library.unsent(), 1);
    assert_eq!(
        library_page(&library, &doc, PageId::named("p0"))
            .await
            .to_bytes(),
        shown
    );
    synced(&library).await;
    assert_sound(&cloud);
    let landed = account_page(&cloud, &doc, PageId::named("p0"));
    assert_eq!(landed.to_bytes(), shown, "the account holds what was drawn");
    let drawn = landed.resolve().unwrap();
    let (_, line) = drawn.strokes().last().unwrap();
    let Points::Packed(packed) = &line.points else {
        panic!("packed points");
    };
    let set: Vec<(u16, u16, u8)> = packed
        .iter()
        .map(|point| (point.speed, point.width, point.pressure))
        .collect();
    assert_eq!(set, [(11, 22, 33), (44, 55, 66)], "as the caller set them");
    assert_eq!(library.unsent(), 0);
}

#[tokio::test]
async fn text_is_typed_and_erased_on_the_copy() {
    let cloud = FakeCloud::default();
    let doc = insert_notebook(&cloud, "notes", &[("p0", None)]);
    let library = library(&cloud);
    synced(&library).await;
    let mut writer = Writer::open(&library, &doc, PageId::named("p0")).await;
    writer.page.edit().unwrap().add_layer("Layer 1").unwrap();
    assert!(writer.page.text().is_none());
    assert_matches!(
        writer.page.edit().unwrap().text(),
        crate::files::page::TextEntry::Vacant(_)
    );
    assert!(writer.page.text().is_none(), "looking adds nothing");
    let mut edit = writer.page.edit().unwrap();
    let mut typed = edit
        .text()
        .or_create(crate::files::page::DeviceModel::Rm02a)
        .unwrap();
    typed
        .insert(TextOffset::from_units(0), "hello world")
        .unwrap();
    typed
        .erase(TextOffset::from_units(0)..TextOffset::from_units(6))
        .unwrap();
    typed
        .replace(TextOffset::from_units(5)..TextOffset::from_units(5), "s")
        .unwrap();
    assert_eq!(
        typed.text().text_box(),
        crate::files::page::TextBox {
            x: -468.0,
            y: 234.0,
            width: 936.0,
        }
    );
    drop(edit);
    assert_matches!(writer.catch_up(), PageChanges::Delta(_));
    let text = |live: &Page| live.text().unwrap().to_string();
    assert_eq!(text(&writer.page), "worlds");
    let shown = writer.bytes();
    writer.page.close().await.unwrap();

    synced(&library).await;
    let landed = account_page(&cloud, &doc, PageId::named("p0"));
    assert_eq!(text(&Page::read(&landed.to_bytes()).unwrap()), "worlds");
    assert_eq!(landed.to_bytes(), shown);
}

#[tokio::test]
async fn every_edit_through_a_layer_or_the_text_is_logged_and_sent() {
    let cloud = FakeCloud::default();
    let doc = insert_notebook(&cloud, "notes", &[("p0", None)]);
    let library = library(&cloud);
    synced(&library).await;
    save_now(&library);
    let mut writer = Writer::open(&library, &doc, PageId::named("p0")).await;
    assert_eq!(writer.page.layers().count(), 1, "the tablet's first layer");

    let mut edit = writer.page.edit().unwrap();
    let mut first = edit.drawing_layer().unwrap();
    let stroke = first
        .add_stroke(At::End, &stroke_of(&point(1.0, 40, 16, 204)))
        .unwrap();
    let marked = first
        .add_highlight(
            At::After(stroke),
            crate::files::page::Highlight::new(Color::Yellow, "word", Vec::new()),
        )
        .unwrap();
    first.erase([stroke]).unwrap();
    assert!(first.layer().contains(marked));
    let mut second = edit.add_layer("second").unwrap();
    second.rename("ink").unwrap();
    second.set_visible(false).unwrap();
    second.make_current().unwrap();
    let second = second.id();
    let mut text = edit
        .text()
        .or_create(crate::files::page::DeviceModel::Rm110)
        .unwrap();
    text.insert(TextOffset::from_units(0), "one\ntwo").unwrap();
    text.insert_format(
        TextOffset::from_units(3),
        crate::files::page::InlineFormat::BoldOff,
    )
    .unwrap();
    text.set_paragraph_style(
        TextOffset::from_units(4),
        crate::files::page::ParagraphStyle::Heading,
    )
    .unwrap();
    text.set_width(crate::files::page::TextWidth::Narrow)
        .unwrap();
    drop(edit);
    writer.catch_up();

    assert_eq!(save_new(&library).len(), 14, "the author, then each edit");
    let layers: Vec<_> = writer.page.layers().collect();
    assert_eq!(layers.len(), 2);
    assert_eq!(layers[0].strokes().count(), 0);
    assert_eq!(layers[0].highlights().count(), 1);
    assert_eq!((layers[1].id(), layers[1].name()), (second, "ink"));
    assert!(layers[1].is_current() && !layers[1].is_visible());
    let text = writer.page.text().unwrap();
    assert_eq!(text.to_string(), "one\ntwo");
    assert_eq!(
        text.formats().map(at_units).collect::<Vec<_>>(),
        [(3, crate::files::page::InlineFormat::BoldOff)]
    );
    assert_eq!(
        text.width_setting(),
        Some(crate::files::page::TextWidth::Narrow)
    );
    assert_eq!(text.text_box().width, 740.0);
    assert_eq!(writer.page.paper_size(), Some((1404, 1872)));

    let shown = writer.bytes();
    writer.page.close().await.unwrap();
    assert_eq!(
        library_page(&library, &doc, PageId::named("p0"))
            .await
            .to_bytes(),
        shown
    );
    save_now(&library);
    synced(&library).await;
    assert_eq!(
        account_page(&cloud, &doc, PageId::named("p0")).to_bytes(),
        shown
    );
}

#[tokio::test]
async fn an_edit_the_page_refuses_changes_and_logs_nothing() {
    let cloud = FakeCloud::default();
    let seed = seed();
    let doc = insert_notebook(&cloud, "notes", &[("p0", Some(seed.clone()))]);
    let library = library(&cloud);
    synced(&library).await;
    let mut page = library
        .document(doc)
        .unwrap()
        .page_of(PageId::named("p0"))
        .open(crate::files::page::DeviceModel::Rm110)
        .await
        .unwrap();
    let root = crate::files::page::LayerId::ROOT;
    assert!(page.edit().unwrap().layer(root).is_none());
    let mut held = on(&mut page, layer(&seed));
    let mut drawn = held.layer();
    let refused = drawn.add_stroke(
        At::After(Slot {
            page: 0,
            index: 9_999,
        }),
        &stroke_of(&[]),
    );
    assert_matches!(refused, Err(LayerError::SlotNotFound(_)));
    assert_matches!(
        drawn.erase([Slot {
            page: 0,
            index: 9_999
        }]),
        Err(LayerError::SlotNotFound(_))
    );
    drop(held);
    assert!(
        save_new(&library)
            .iter()
            .all(|entry| !matches!(entry.first(), Some(0 | 1))),
        "no page edit is logged"
    );
    page.close().await.unwrap();
    assert_eq!(library.unsent(), 0, "an unedited copy closes to nothing");
    assert_matches!(
        library
            .document(doc)
            .unwrap()
            .page_of(PageId::named("elsewhere"))
            .open(crate::files::page::DeviceModel::Rm110)
            .await,
        Err(crate::library::OpenPageError::PageNotFound { .. })
    );
}

#[tokio::test]
async fn flushing_logs_the_edits_so_far_and_finishing_logs_the_rest() {
    let cloud = FakeCloud::default();
    let seed = seed();
    let doc = insert_notebook(&cloud, "notes", &[("p0", Some(seed.clone()))]);
    let library = library(&cloud);
    synced(&library).await;
    let mut page = library
        .document(doc)
        .unwrap()
        .page_of(PageId::named("p0"))
        .open(crate::files::page::DeviceModel::Rm110)
        .await
        .unwrap();
    save_now(&library);
    let line = point(1.0, 40, 16, 204);
    let On { mut edit, layer } = on(&mut page, layer(&seed));
    let draw = |edit: &mut PageEdit<'_, _>| {
        let mut layer = edit.layer(layer).unwrap();
        layer.add_stroke(At::End, &stroke_of(&line)).unwrap();
    };
    draw(&mut edit);
    assert!(save_new(&library).is_empty(), "not yet saved");
    edit.flush();
    let flushed = save_new(&library).len();
    assert!(flushed > 0, "a flush logs the stroke");
    edit.flush();
    assert!(save_new(&library).is_empty(), "and logs it once");
    draw(&mut edit);
    drop(edit);
    assert_eq!(save_new(&library).len(), 1, "the second stroke");
    page.close().await.unwrap();
}

#[tokio::test]
async fn a_sync_while_the_page_is_open_leaves_the_copy_and_close_merges_both() {
    let cloud = FakeCloud::default();
    let seed = seed();
    let layer = layer(&seed);
    let doc = insert_notebook(&cloud, "notes", &[("p0", Some(seed.clone()))]);
    let replicas = [replica(&cloud, 0), replica(&cloud, 1)];
    for library in &replicas {
        synced(library).await;
    }
    let mut writer = Writer::open(&replicas[0], &doc, PageId::named("p0")).await;
    draw(&mut writer.page, layer, 20_001.0);
    writer.catch_up();
    let copy = writer.bytes();

    // the other install and the tablet draw on the same page, and a sync brings it in
    replicas[1]
        .add_stroke(
            &doc,
            PageId::named("p0"),
            layer,
            None,
            super::pages::stroke(20_002.0),
        )
        .await
        .unwrap();
    synced(&replicas[1]).await;
    tablet_draws(&cloud, &doc, PageId::named("p0"), 20_003.0, 5_000);
    synced(&replicas[0]).await;
    assert_eq!(writer.bytes(), copy, "a sync leaves the copy as it was");
    assert_matches!(writer.catch_up(), PageChanges::Delta(changes) if changes.len() == 0);
    let held = library_page(&replicas[0], &doc, PageId::named("p0")).await;
    assert_eq!(
        held.to_bytes(),
        account_page(&cloud, &doc, PageId::named("p0")).to_bytes()
    );

    writer.page.close().await.unwrap();
    let merged = starts(&library_page(&replicas[0], &doc, PageId::named("p0")).await);
    for drawn in [20_001.0f32, 20_002.0, 20_003.0] {
        assert!(merged.contains(&drawn.to_bits()), "{drawn} is on the page");
    }
    for _ in 0..2 {
        for library in &replicas {
            synced(library).await;
        }
    }
    assert_sound(&cloud);
    let account = account_page(&cloud, &doc, PageId::named("p0")).to_bytes();
    for library in &replicas {
        assert_eq!(
            library_page(library, &doc, PageId::named("p0"))
                .await
                .to_bytes(),
            account
        );
        assert_eq!(library.unsent(), 0);
        assert_eq!(library.kept_conflicts(), []);
    }
    assert_eq!(
        starts(&BlocksPage::read(&account).unwrap()).len(),
        starts(&BlocksPage::read(&seed).unwrap()).len() + 3
    );
}

#[tokio::test]
async fn a_copy_left_open_and_reloaded_as_another_install_keeps_the_install_that_drew() {
    let cloud = FakeCloud::default();
    let seed = seed();
    let layer = layer(&seed);
    let doc = insert_notebook(&cloud, "notes", &[("p0", Some(seed.clone()))]);
    let blobs = Arc::new(MemoryStore::new());
    let mut saved_state = SavedState::default();
    let library = reopen(
        &cloud,
        Arc::clone(&blobs),
        &saved_state,
        &LibraryOptions::default(),
        this_install(),
    );
    synced(&library).await;
    compacted_now(&library);
    let mut page = library
        .document(doc)
        .unwrap()
        .page_of(PageId::named("p0"))
        .open(crate::files::page::DeviceModel::Rm110)
        .await
        .unwrap();
    draw(&mut page, layer, 6.0);
    saved_state = saved_now(&library);
    drop(page);
    drop(library);

    let other = InstallId::named("another one");
    let reopened = reopen(
        &cloud,
        Arc::clone(&blobs),
        &saved_state,
        &LibraryOptions::default(),
        other,
    );
    library_page(&reopened, &doc, PageId::named("p0")).await;
    save_now(&reopened);
    synced(&reopened).await;
    let account = account_page(&cloud, &doc, PageId::named("p0"));
    assert!(starts(&account).contains(&6.0f32.to_bits()));
    let account = Page::read(&account.to_bytes()).unwrap();
    assert!(
        account
            .authors()
            .any(|author| author == InstallId::named("this one")),
        "the stroke's slot is the install's that drew it"
    );
    assert!(account.authors().all(|author| author != other));
}

#[tokio::test]
async fn a_restart_closes_a_copy_left_open() {
    let cloud = FakeCloud::default();
    let seed = seed();
    let layer = layer(&seed);
    let doc = insert_notebook(&cloud, "notes", &[("p0", Some(seed.clone()))]);
    let blobs = Arc::new(MemoryStore::new());
    let restart = |saved: &SavedState| {
        reopen(
            &cloud,
            Arc::clone(&blobs),
            saved,
            &LibraryOptions::default(),
            this_install(),
        )
    };
    let library = restart(&SavedState::default());
    synced(&library).await;
    compacted_now(&library);

    let mut page = library
        .document(doc)
        .unwrap()
        .page_of(PageId::named("p0"))
        .open(crate::files::page::DeviceModel::Rm110)
        .await
        .unwrap();
    let mut points = Vec::new();
    for step in 0..100u16 {
        points.extend(point(100.0 + f32::from(step), step, 16, 204));
    }
    let mut held = on(&mut page, layer);
    let mut drawn = held.layer();
    let first = drawn.add_stroke(At::End, &stroke_of(&points)).unwrap();
    drawn
        .add_stroke(At::After(first), &stroke_of(&point(6.0, 1, 2, 3)))
        .unwrap();
    drawn.erase([first]).unwrap();
    drop(held);
    page.edit()
        .unwrap()
        .text()
        .or_create(crate::files::page::DeviceModel::Rm110)
        .unwrap()
        .insert(TextOffset::from_units(0), "typed")
        .unwrap();
    let drawn = page.to_bytes();
    let entries = save_new(&library);
    let edits: Vec<&Bytes> = entries
        .iter()
        .filter(|entry| entry.first() == Some(&1))
        .collect();
    assert_eq!(edits.len(), 6, "the author, then an entry an edit");
    assert!(
        edits[1].len() < points.len() + 160,
        "{} bytes for {} of points",
        edits[1].len(),
        points.len()
    );
    assert!(
        edits[3].len() < 120,
        "{} bytes for an erase",
        edits[3].len()
    );
    let saved_state = saved_by(&library);
    // a crash with the page open loses what was drawn after the last save
    draw(&mut page, layer, 7.0);
    let covering = compacted_now(&library);
    drop(page);
    drop(library);

    let reopened = restart(&saved_state);
    assert_eq!(reopened.unsent(), 0, "not yet taken in");
    assert_eq!(
        library_page(&reopened, &doc, PageId::named("p0"))
            .await
            .to_bytes(),
        drawn,
        "ids and all"
    );
    assert_eq!(reopened.unsent(), 1);
    let mut page = reopened
        .document(doc)
        .unwrap()
        .page_of(PageId::named("p0"))
        .open(crate::files::page::DeviceModel::Rm110)
        .await
        .unwrap();
    assert_eq!(page.to_bytes(), drawn);
    let after = draw(&mut page, layer, 8.0);
    assert!(page.stroke(after).is_some());
    drop(page);

    // from a snapshot taken while open, a sync merges the copy in and sends it
    let restarted = restart(&covering);
    synced(&restarted).await;
    let account = starts(&account_page(&cloud, &doc, PageId::named("p0")));
    for drawn in [6.0f32, 7.0] {
        assert!(account.contains(&drawn.to_bits()), "{drawn} is sent");
    }
    assert!(
        !account.contains(&100.0f32.to_bits()),
        "the erased stroke is not"
    );
    assert_eq!(restarted.unsent(), 0);
}

#[tokio::test]
async fn syncing_until_sent_sends_a_page_whose_handle_was_dropped() {
    let cloud = FakeCloud::default();
    let seed = seed();
    let layer = layer(&seed);
    let doc = insert_notebook(&cloud, "notes", &[("p0", Some(seed))]);
    let library = library(&cloud);
    synced(&library).await;

    let mut page = library
        .document(doc)
        .unwrap()
        .page_of(PageId::named("p0"))
        .open(crate::files::page::DeviceModel::Rm110)
        .await
        .unwrap();
    draw(&mut page, layer, 7.0);
    drop(page);
    library
        .sync_until_sent(std::time::Duration::from_secs(60))
        .await
        .unwrap();
    let account = starts(&account_page(&cloud, &doc, PageId::named("p0")));
    assert!(account.contains(&7.0f32.to_bits()), "the stroke is sent");
    assert_eq!(library.unsent(), 0);
}

#[tokio::test]
async fn syncing_until_sent_reports_a_dropped_page_whose_close_is_not_saved() {
    let cloud = FakeCloud::default();
    let seed = seed();
    let layer = layer(&seed);
    let doc = insert_notebook(&cloud, "notes", &[("p0", Some(seed))]);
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

    let mut page = library
        .document(doc)
        .unwrap()
        .page_of(PageId::named("p0"))
        .open(crate::files::page::DeviceModel::Rm110)
        .await
        .unwrap();
    draw(&mut page, layer, 7.0);
    drop(page);
    let minute = std::time::Duration::from_secs(60);
    library.sync_until_sent(minute).await.unwrap();
    let account = starts(&account_page(&cloud, &doc, PageId::named("p0")));
    assert!(account.contains(&7.0f32.to_bits()), "the stroke is sent");
    assert_eq!(library.unsent(), 0);
}

#[tokio::test]
async fn a_page_open_in_the_library_or_held_by_its_client_is_refused_by_the_other() {
    let cloud = FakeCloud::default();
    let seed = seed();
    let doc = insert_notebook(&cloud, "notes", &[("p1", Some(seed))]);
    let library = library(&cloud);
    synced(&library).await;
    let client = library.client();
    let item = listed_ref(&library, doc).await;

    let beside = library
        .document(doc)
        .unwrap()
        .page_of(PageId::named("p1"))
        .open(crate::files::page::DeviceModel::Rm110)
        .await
        .unwrap();
    assert_matches!(
        client.page(item, PageId::named("p1")).await,
        Err(OpenPageError::AlreadyOpen(AlreadyOpen { page, .. })) if page == PageId::named("p1")
    );
    drop(beside);
    let copy = client
        .page(item, PageId::named("p1"))
        .await
        .unwrap()
        .unwrap();
    assert_matches!(
        library
            .document(doc)
            .unwrap()
            .page_of(PageId::named("p1"))
            .open(crate::files::page::DeviceModel::Rm110)
            .await,
        Err(crate::library::OpenPageError::AlreadyOpen(open)) if open.page == PageId::named("p1")
    );
    drop(copy);
}

#[tokio::test]
async fn a_second_writer_is_refused_while_a_reader_goes_on() {
    let cloud = FakeCloud::default();
    let seed = seed();
    let layer = layer(&seed);
    let doc = insert_notebook(
        &cloud,
        "notes",
        &[("p0", Some(seed.clone())), ("p1", Some(seed.clone()))],
    );
    let other = insert_notebook(&cloud, "other", &[("p0", Some(seed.clone()))]);
    let library = Arc::new(library(&cloud));
    synced(&library).await;
    let mut writer = OpenPage::open(
        Arc::clone(&library),
        doc,
        PageId::named("p0"),
        crate::files::page::DeviceModel::Rm110,
    )
    .await
    .unwrap();
    draw(&mut writer, layer, 20_001.0);

    let client = library.client();
    let item = listed_ref(&library, doc).await;
    let traffic = cloud.traffic();
    let held = |error| {
        assert_matches!(
            error,
            OpenPageError::AlreadyOpen(AlreadyOpen { id, page }) if id == doc && page == PageId::named("p0")
        );
    };
    assert_matches!(
        library
            .document(doc)
            .unwrap()
            .page_of(PageId::named("p0"))
            .open(crate::files::page::DeviceModel::Rm110)
            .await,
        Err(crate::library::OpenPageError::AlreadyOpen(open)) if open.page == PageId::named("p0"),
        "a second writer of the page is refused"
    );
    held(client.page(item, PageId::named("p0")).await.unwrap_err());
    assert_matches!(
        client.all_pages(item).await,
        Err(AllPagesError::AlreadyOpen(AlreadyOpen { id, page })) if id == doc && page == PageId::named("p0")
    );
    assert_eq!(cloud.traffic(), traffic, "refused at once");

    // another page of the document opens beside it
    let beside = library
        .document(doc)
        .unwrap()
        .page_of(PageId::named("p1"))
        .open(crate::files::page::DeviceModel::Rm110)
        .await
        .unwrap();
    drop(beside);

    assert_eq!(
        library_page(&library, &doc, PageId::named("p0"))
            .await
            .to_bytes(),
        seed,
        "a reader sees the page without the open copy's edits"
    );
    let mut elsewhere = library
        .document(other)
        .unwrap()
        .page_of(PageId::named("p0"))
        .open(crate::files::page::DeviceModel::Rm110)
        .await
        .unwrap();
    draw(&mut elsewhere, layer, 20_002.0);
    elsewhere.close().await.unwrap();

    drop(writer);
    let again = library
        .document(doc)
        .unwrap()
        .page_of(PageId::named("p1"))
        .open(crate::files::page::DeviceModel::Rm110)
        .await
        .unwrap();
    assert!(
        starts(&library_page(&library, &doc, PageId::named("p0")).await)
            .contains(&20_001.0f32.to_bits()),
        "the dropped copy was merged before the next open"
    );
    drop(again);
    assert_eq!(library.unsent(), 2);
}

#[tokio::test]
async fn a_copy_drawn_on_when_its_document_went_puts_it_back() {
    let cloud = FakeCloud::default();
    let seed = seed();
    let layer = layer(&seed);
    let doc = insert_notebook(&cloud, "notes", &[("p0", Some(seed.clone()))]);
    let library = library(&cloud);
    synced(&library).await;
    let mut page = library
        .document(doc)
        .unwrap()
        .page_of(PageId::named("p0"))
        .open(crate::files::page::DeviceModel::Rm110)
        .await
        .unwrap();
    draw(&mut page, layer, 20_001.0);

    cloud.remove_item(doc.text().as_str());
    let outcome = synced(&library).await;
    assert_eq!(outcome.report().recovered, vec![doc]);
    draw(&mut page, layer, 20_002.0);
    page.close().await.unwrap();
    assert_eq!(library.kept_conflicts(), []);
    synced(&library).await;
    assert_eq!(library.unsent(), 0);
    let landed = account_page(&cloud, &doc, PageId::named("p0"));
    for drawn in [20_001.0f32, 20_002.0] {
        assert!(starts(&landed).contains(&drawn.to_bits()));
    }
    assert_sound(&cloud);
}

#[tokio::test]
async fn a_copy_first_drawn_on_after_its_document_went_puts_it_back_on_close() {
    let cloud = FakeCloud::default();
    let seed = seed();
    let layer = layer(&seed);
    let doc = insert_notebook(&cloud, "notes", &[("p0", Some(seed.clone()))]);
    let library = library(&cloud);
    synced(&library).await;
    let mut page = library
        .document(doc)
        .unwrap()
        .page_of(PageId::named("p0"))
        .open(crate::files::page::DeviceModel::Rm110)
        .await
        .unwrap();

    cloud.remove_item(doc.text().as_str());
    let outcome = synced(&library).await;
    assert!(
        outcome.report().recovered.is_empty(),
        "nothing edited it yet"
    );
    assert!(library.tree().get(doc).is_none());
    draw(&mut page, layer, 20_002.0);
    page.close().await.unwrap();
    assert_eq!(library.kept_conflicts(), []);
    assert!(library.tree().get(doc).is_some());

    let outcome = synced(&library).await;
    assert_eq!(outcome.report().recovered, vec![doc]);
    assert_eq!(library.unsent(), 0);
    assert!(
        starts(&account_page(&cloud, &doc, PageId::named("p0"))).contains(&20_002.0f32.to_bits())
    );
    assert_sound(&cloud);
}

#[tokio::test]
async fn drawing_on_a_closed_page_of_a_deleted_document_puts_it_back() {
    let cloud = FakeCloud::default();
    let seed = seed();
    let layer = layer(&seed);
    let doc = insert_notebook(&cloud, "notes", &[("p0", Some(seed.clone()))]);
    let library = library(&cloud);
    synced(&library).await;
    let mut page = library
        .document(doc)
        .unwrap()
        .page_of(PageId::named("p0"))
        .open(crate::files::page::DeviceModel::Rm110)
        .await
        .unwrap();
    draw(&mut page, layer, 20_001.0);
    page.close().await.unwrap();

    cloud.remove_item(doc.text().as_str());
    let outcome = synced(&library).await;
    assert_eq!(outcome.report().recovered, vec![doc]);
    assert_eq!(outcome.report().conflicts, []);
    assert!(
        starts(&account_page(&cloud, &doc, PageId::named("p0"))).contains(&20_001.0f32.to_bits())
    );
    assert_sound(&cloud);
}

#[tokio::test]
async fn a_copy_of_a_document_that_cannot_come_back_is_kept() {
    let cloud = FakeCloud::default();
    let seed = seed();
    let layer = layer(&seed);
    let doc = insert_notebook(&cloud, "notes", &[("p0", Some(seed.clone()))]);
    let library = library(&cloud);
    synced(&library).await;
    let content = cloud
        .file(doc.text().as_str(), &format!("{doc}.content"))
        .unwrap();
    let mut page = library
        .document(doc)
        .unwrap()
        .page_of(PageId::named("p0"))
        .open(crate::files::page::DeviceModel::Rm110)
        .await
        .unwrap();
    draw(&mut page, layer, 20_001.0);

    cloud.remove_item(doc.text().as_str());
    cloud.drop_blob(crate::entities::FileHash::of(&content));
    let outcome = synced(&library).await;
    assert_eq!(outcome.report().recovered, []);
    draw(&mut page, layer, 20_002.0);
    page.close().await.unwrap();
    let kept = library.kept_conflicts();
    assert_eq!(kept.len(), 1);
    assert_eq!(kept[0].file, EditableFile::Page(PageId::named("p0")));
    assert_eq!(
        kept[0].reason.to_string(),
        ConflictReason::Purged.to_string()
    );
    let copy = BlocksPage::read(&library.conflict_bytes(&kept[0]).await.unwrap()).unwrap();
    for drawn in [20_001.0f32, 20_002.0] {
        assert!(starts(&copy).contains(&drawn.to_bits()));
    }
    let outcome = synced(&library).await;
    assert_eq!(outcome.report().conflicts.len(), 1);
    assert_eq!(library.unsent(), 0);
}

#[tokio::test]
async fn a_dropped_copy_is_kept_when_the_content_edits_cannot_be_read() {
    let cloud = FakeCloud::default();
    let seed = seed();
    let layer = layer(&seed);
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
    library
        .document(doc)
        .unwrap()
        .add_page(crate::files::PagePosition::End)
        .await
        .unwrap();
    cloud.edit_content(doc.text().as_str(), |content| {
        content["textScale"] = serde_json::json!(2);
    });
    // every write is outrun, so the edit stays on the copy it was made on
    cloud.steal_races(crate::library::MAX_ATTEMPTS.into());
    synced(&library).await;
    let mut page = library
        .document(doc)
        .unwrap()
        .page_of(PageId::named("p0"))
        .open(crate::files::page::DeviceModel::Rm110)
        .await
        .unwrap();
    draw(&mut page, layer, 20_001.0);
    drop(page);

    // the store loses the copy the `.content` edit builds on
    let mut keep: std::collections::HashSet<crate::entities::FileHash> =
        crate::poison::lock(&library.state)
            .ledger
            .copies
            .values()
            .map(|copy| copy.anchor)
            .collect();
    keep.insert(crate::entities::FileHash::of(&seed));
    library.store().retain(&keep).await.unwrap();

    library
        .sync(&crate::library::SyncOptions::default())
        .await
        .expect("the copy blocked the sync");
    let kept: Vec<EditableFile> = library
        .kept_conflicts()
        .iter()
        .map(|conflict| conflict.file)
        .collect();
    assert_eq!(
        kept,
        [
            EditableFile::Page(PageId::named("p0")),
            EditableFile::Content
        ],
        "and the content edits are kept too, as their copy is gone"
    );
    library.prune_store().await.unwrap();
}

#[tokio::test]
async fn a_copy_that_does_not_merge_is_kept() {
    let cloud = FakeCloud::default();
    let seed = seed();
    let layer = layer(&seed);
    let doc = insert_notebook(&cloud, "notes", &[("p0", Some(seed.clone()))]);
    let library = library(&cloud);
    synced(&library).await;
    let mut page = library
        .document(doc)
        .unwrap()
        .page_of(PageId::named("p0"))
        .open(crate::files::page::DeviceModel::Rm110)
        .await
        .unwrap();
    draw(&mut page, layer, 20_001.0);
    tablet_writes_an_unknown_block(&cloud, &doc, PageId::named("p0"));
    synced(&library).await;

    page.close().await.unwrap();
    assert_eq!(library.kept_conflicts().len(), 1);
    #[cfg(feature = "bindings")]
    assert_eq!(
        library.kept_conflicts()[0].reason().kind(),
        crate::library::ConflictKind::Page,
        "kept with its kind"
    );
    // the typed reason, as the report gave it, and again once the library is loaded
    let reason = library.kept_conflicts()[0].reason().clone();
    assert_matches!(reason, ConflictReason::Page(_));
    let saved_state = compacted_now(&library);
    let loaded = reopen(
        &cloud,
        MemoryStore::new(),
        &saved_state,
        &LibraryOptions::default(),
        this_install(),
    );
    assert_eq!(*loaded.kept_conflicts()[0].reason(), reason);
    assert_eq!(
        library_page(&library, &doc, PageId::named("p0"))
            .await
            .to_bytes(),
        account_page(&cloud, &doc, PageId::named("p0")).to_bytes()
    );
    assert_eq!(synced(&library).await.report().conflicts.len(), 1);
    assert_eq!(library.unsent(), 0);
}

#[tokio::test]
async fn a_copy_closed_over_an_unreadable_account_page_is_kept_as_the_accounts() {
    let cloud = FakeCloud::default();
    let seed = seed();
    let layer = layer(&seed);
    let doc = insert_notebook(&cloud, "notes", &[("p0", Some(seed.clone()))]);
    let library = library(&cloud);
    synced(&library).await;
    let mut page = library
        .document(doc)
        .unwrap()
        .page_of(PageId::named("p0"))
        .open(crate::files::page::DeviceModel::Rm110)
        .await
        .unwrap();
    draw(&mut page, layer, 20_001.0);
    cloud.put_file(
        doc.text().as_str(),
        &format!("{doc}/{}.rm", PageId::named("p0")),
        b"not a page".to_vec(),
        2_000,
    );
    synced(&library).await;

    page.close().await.unwrap();
    assert_matches!(
        &library.kept_conflicts()[..],
        [conflict] if *conflict.reason() == ConflictReason::AccountUnreadable
    );
}

#[tokio::test]
async fn strokes_drawn_in_one_call_go_in_order_and_stop_at_one_refused() {
    let cloud = FakeCloud::default();
    let seed = seed();
    let layer = layer(&seed);
    let doc = insert_notebook(&cloud, "notes", &[("p0", Some(seed.clone()))]);
    let library = library(&cloud);
    synced(&library).await;
    let mut writer = Writer::open(&library, &doc, PageId::named("p0")).await;
    let before = shown(&writer.page, layer);

    let points: Vec<Vec<u8>> = (0..3u8)
        .map(|index| point(f32::from(index), 40, 16, 204))
        .collect();
    let strokes: Vec<EncodedStroke<'_>> = points.iter().map(|points| stroke_of(points)).collect();
    let slots: Vec<Slot> = on(&mut writer.page, layer)
        .layer()
        .add_strokes(At::Start, &strokes)
        .unwrap()
        .collect();
    assert_eq!(slots.len(), 3);
    assert_matches!(
        writer.catch_up(),
        PageChanges::Delta(changes) if changes.len() == 3
    );
    assert_eq!(shown(&writer.page, layer), [slots.clone(), before].concat());

    // a run placed after a handle that names nothing is refused
    let good = point(9.0, 40, 16, 204);
    let run = [stroke_of(&good), stroke_of(&good)];
    assert_matches!(
        on(&mut writer.page, layer).layer().add_strokes(
            At::After(Slot {
                page: 0,
                index: 9_999
            }),
            run
        ),
        Err(LayerError::SlotNotFound(_))
    );
    assert_matches!(
        writer.catch_up(),
        PageChanges::Delta(changes) if changes.len() == 0
    );
    assert_eq!(
        on(&mut writer.page, layer)
            .layer()
            .add_strokes(At::End, <&[EncodedStroke<'_>]>::default())
            .unwrap()
            .len(),
        0
    );
    let bytes = writer.bytes();
    drop(writer);

    // every stroke drawn was logged, including the one before the refusal
    let again = Writer::open(&library, &doc, PageId::named("p0")).await;
    assert_eq!(again.bytes(), bytes);
}

/// one step of a history of several installs over one page
#[derive(Debug, Clone)]
enum Step {
    Open(usize),
    Draw(usize),
    Erase(usize, prop::sample::Index),
    Close(usize),
    Drop(usize),
    Sync(usize),
    Tablet,
}

fn step(replicas: usize) -> impl Strategy<Value = Step> {
    prop_oneof![
        (0..replicas).prop_map(Step::Open),
        (0..replicas).prop_map(Step::Draw),
        (0..replicas).prop_map(Step::Draw),
        (0..replicas, any::<prop::sample::Index>()).prop_map(|(at, item)| Step::Erase(at, item)),
        (0..replicas).prop_map(Step::Close),
        (0..replicas).prop_map(Step::Drop),
        (0..replicas).prop_map(Step::Sync),
        (0..replicas).prop_map(Step::Sync),
        Just(Step::Tablet),
    ]
}

async fn converges(history: Vec<Step>) {
    let cloud = FakeCloud::default();
    let seed = seed();
    let layer = layer(&seed);
    let doc = insert_notebook(&cloud, "notes", &[("p0", Some(seed.clone()))]);
    let replicas = [replica(&cloud, 0), replica(&cloud, 1), replica(&cloud, 2)];
    for library in &replicas {
        synced(library).await;
    }
    let mut x = 20_000.0;
    let mut open: Vec<Option<Handle<'_>>> = replicas.iter().map(|_| None).collect();
    for step in &history {
        x += 1.0;
        match step {
            Step::Open(at) => {
                if open[*at].is_none() {
                    open[*at] = Some(
                        replicas[*at]
                            .document(doc)
                            .unwrap()
                            .page_of(PageId::named("p0"))
                            .open(crate::files::page::DeviceModel::Rm110)
                            .await
                            .unwrap(),
                    );
                }
            }
            Step::Draw(at) => {
                if let Some(page) = &mut open[*at] {
                    draw(page, layer, x);
                }
            }
            Step::Erase(at, item) => {
                if let Some(page) = &mut open[*at] {
                    let strokes = shown(page, layer);
                    if !strokes.is_empty() {
                        on(page, layer)
                            .layer()
                            .erase([strokes[item.index(strokes.len())]])
                            .unwrap();
                    }
                }
            }
            Step::Close(at) => {
                if let Some(page) = open[*at].take() {
                    page.close().await.unwrap();
                }
            }
            Step::Drop(at) => drop(open[*at].take()),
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
            }
        }
    }
    for (at, page) in open.iter_mut().enumerate() {
        if at % 2 == 0 {
            if let Some(page) = page.take() {
                page.close().await.unwrap();
            }
        } else {
            drop(page.take());
        }
    }
    for _ in 0..2 {
        for library in &replicas {
            synced(library).await;
        }
    }

    assert_sound(&cloud);
    let account = account_page(&cloud, &doc, PageId::named("p0"));
    assert!(account.resolve().is_ok());
    for (at, library) in replicas.iter().enumerate() {
        assert_eq!(library.unsent(), 0, "replica {at} still has edits");
        assert_eq!(library.kept_conflicts(), []);
        assert_eq!(
            library_page(library, &doc, PageId::named("p0"))
                .await
                .to_bytes(),
            account.to_bytes(),
            "replica {at} shows another page"
        );
    }
}

proptest! {
    #![proptest_config(crate::proptest_config(48))]

    #[test]
    fn installs_opening_drawing_closing_and_syncing_converge(
        history in proptest::collection::vec(step(3), 0..30)
    ) {
        block_on(converges(history));
    }
}

#[tokio::test]
async fn pruning_keeps_a_copy_whose_handle_was_dropped() {
    let cloud = FakeCloud::default();
    let doc = insert_notebook(&cloud, "notes", &[("p0", None)]);
    let library = library(&cloud);
    synced(&library).await;
    let mut page = library
        .document(doc)
        .unwrap()
        .page_of(PageId::named("p0"))
        .open(crate::files::page::DeviceModel::Rm110)
        .await
        .unwrap();
    let layer = page.edit().unwrap().drawing_layer().unwrap().node();
    draw(&mut page, layer, 7.0);
    drop(page);

    library.prune_store().await.unwrap();
    let page = library.page(doc, PageId::named("p0")).await.unwrap();
    assert_eq!(library.kept_conflicts(), []);
    assert_matches!(
        page,
        Some(page) if starts(&page.to_blocks()).contains(&7.0f32.to_bits())
    );
}

#[tokio::test]
async fn pruning_keeps_what_the_saved_log_still_builds_on() {
    let cloud = FakeCloud::default();
    let seed = seed();
    let layer = layer(&seed);
    let doc = insert_notebook(&cloud, "notes", &[("p0", Some(seed))]);
    let blobs = Arc::new(MemoryStore::new());
    let mut saved_state = SavedState::default();
    let library = reopen(
        &cloud,
        Arc::clone(&blobs),
        &saved_state,
        &LibraryOptions::default(),
        this_install(),
    );
    synced(&library).await;
    let mut page = library
        .document(doc)
        .unwrap()
        .page_of(PageId::named("p0"))
        .open(crate::files::page::DeviceModel::Rm110)
        .await
        .unwrap();
    draw(&mut page, layer, 20_001.0);
    page.close().await.unwrap();
    let mut page = library
        .document(doc)
        .unwrap()
        .page_of(PageId::named("p0"))
        .open(crate::files::page::DeviceModel::Rm110)
        .await
        .unwrap();
    draw(&mut page, layer, 20_002.0);
    saved_state = saved_now(&library);
    drop(page);

    // the prune closes the copy, and the process dies before that is saved
    library.prune_store().await.unwrap();
    drop(library);

    let reopened = reopen(
        &cloud,
        Arc::clone(&blobs),
        &saved_state,
        &LibraryOptions::default(),
        this_install(),
    );
    let shown = starts(&library_page(&reopened, &doc, PageId::named("p0")).await);
    for drawn in [20_001.0f32, 20_002.0] {
        assert!(shown.contains(&drawn.to_bits()), "{drawn} was lost");
    }
    assert_eq!(reopened.kept_conflicts(), []);

    // once the close is saved, the copy it replaced goes
    let held = blobs.len();
    save_now(&reopened);
    reopened.prune_store().await.unwrap();
    assert!(blobs.len() < held);
}

#[tokio::test]
async fn pruning_keeps_the_files_of_a_deleted_document_a_writer_holds() {
    let cloud = FakeCloud::default();
    let seed = seed();
    let layer = layer(&seed);
    let doc = insert_notebook(
        &cloud,
        "notes",
        &[("p0", Some(seed.clone())), ("p1", Some(seed.clone()))],
    );
    tablet_draws(&cloud, &doc, PageId::named("p1"), 5.0, 2_000);
    let other = account_page(&cloud, &doc, PageId::named("p1")).to_bytes();
    let library = library(&cloud);
    synced(&library).await;
    let mut page = library
        .document(doc)
        .unwrap()
        .page_of(PageId::named("p0"))
        .open(crate::files::page::DeviceModel::Rm110)
        .await
        .unwrap();

    cloud.remove_item(doc.text().as_str());
    synced(&library).await;
    library.prune_store().await.unwrap();
    cloud.drop_blob(crate::entities::FileHash::of(&other));

    draw(&mut page, layer, 20_002.0);
    page.close().await.unwrap();
    let outcome = synced(&library).await;
    assert_eq!(outcome.report().recovered, vec![doc]);
    assert_sound(&cloud);
}

/// a notebook in the trash with one page a writer has drawn on
async fn trashed_with_a_writer(cloud: &FakeCloud) -> (Library<TestEnv>, ItemId) {
    let seed = seed();
    let doc = insert_notebook(cloud, "notes", &[("p0", Some(seed))]);
    let library = library(cloud);
    synced(&library).await;
    library.trash_item(doc).unwrap();
    synced(&library).await;
    (library, doc)
}

#[tokio::test]
async fn a_document_purged_here_and_elsewhere_stays_gone_when_its_writer_closes() {
    let cloud = FakeCloud::default();
    let (library, doc) = trashed_with_a_writer(&cloud).await;
    let layer = layer(&seed());
    let mut page = library
        .document(doc)
        .unwrap()
        .page_of(PageId::named("p0"))
        .open(crate::files::page::DeviceModel::Rm110)
        .await
        .unwrap();
    draw(&mut page, layer, 20_001.0);

    library.purge(doc).unwrap();
    cloud.remove_item(doc.text().as_str());
    let outcome = synced(&library).await;
    assert_eq!(outcome.report().recovered, []);
    draw(&mut page, layer, 20_002.0);
    page.close().await.unwrap();

    assert!(library.tree().get(doc).is_none());
    assert_eq!(library.kept_conflicts(), []);
    let outcome = synced(&library).await;
    assert_eq!(outcome.report().recovered, []);
    assert_eq!(outcome.report().conflicts, []);
    assert!(cloud.entry(doc.text().as_str()).is_none());
    assert_eq!(library.unsent(), 0);
}

#[tokio::test]
async fn a_purge_that_lands_drops_the_copy_its_writer_holds() {
    let cloud = FakeCloud::default();
    let (library, doc) = trashed_with_a_writer(&cloud).await;
    let layer = layer(&seed());
    compacted_now(&library);
    let mut page = library
        .document(doc)
        .unwrap()
        .page_of(PageId::named("p0"))
        .open(crate::files::page::DeviceModel::Rm110)
        .await
        .unwrap();
    draw(&mut page, layer, 20_001.0);

    library.purge(doc).unwrap();
    synced(&library).await;
    assert!(cloud.entry(doc.text().as_str()).is_none());
    page.close().await.unwrap();
    assert_eq!(library.kept_conflicts(), []);
    let outcome = synced(&library).await;
    assert_eq!(outcome.report().conflicts, []);
    assert!(cloud.entry(doc.text().as_str()).is_none());

    // the log drops the copy too
    let saved_state = saved_now(&library);
    let reopened = reopen(
        &cloud,
        MemoryStore::new(),
        &saved_state,
        &LibraryOptions::default(),
        this_install(),
    );
    synced(&reopened).await;
    assert_eq!(reopened.kept_conflicts(), []);
}

#[tokio::test]
async fn installs_drawing_on_one_blank_page_apart_make_one_layer() {
    let cloud = FakeCloud::default();
    let doc = insert_notebook(&cloud, "notes", &[("p0", None)]);
    let page = PageId::named("p0");
    let replicas = [replica(&cloud, 0), replica(&cloud, 1), replica(&cloud, 2)];
    for library in &replicas {
        synced(library).await;
    }
    for (library, x) in replicas.iter().zip([1.0f32, 2.0, 3.0]) {
        let mut open = library
            .document(doc)
            .unwrap()
            .page_of(page)
            .open(crate::files::page::DeviceModel::Rm110)
            .await
            .unwrap();
        let layer = open.edit().unwrap().drawing_layer().unwrap().node();
        draw(&mut open, layer, x);
        open.close().await.unwrap();
    }
    for _ in 0..2 {
        for library in &replicas {
            let outcome = synced(library).await;
            assert_eq!(outcome.report().conflicts, []);
        }
    }
    let account = account_page(&cloud, &doc, page);
    let scene = account.resolve().unwrap();
    assert_eq!(scene.layers().count(), 1);
    assert_eq!(scene.strokes().count(), 3);
    for library in &replicas {
        assert_eq!(
            library_page(library, &doc, page).await.to_bytes(),
            account.to_bytes()
        );
    }
    assert_sound(&cloud);
}

/// a library loaded from `saved`, with randomness of its own and a client of this name
fn started(cloud: &FakeCloud, seed: u64, name: &str, saved: &SavedState) -> Library<TestEnv> {
    let client = crate::fake::from_session(
        TestEnv::seeded(cloud.clone(), seed),
        crate::fake::given_session(),
        &crate::ClientOptions {
            name: name.to_owned().into(),
            ..crate::fake::options()
        },
    );
    Library::load_saved(client, saved, &LibraryOptions::default()).unwrap()
}

/// the reference the client of `library` lists `doc` at
async fn listed_ref(
    library: &Library<TestEnv>,
    doc: ItemId,
) -> crate::ItemRef<crate::kind::Document> {
    let listed = library
        .client()
        .list_refs()
        .await
        .unwrap()
        .find(|item| item.id() == doc)
        .unwrap();
    crate::ItemRef::assume_of(listed)
}

/// draw a stroke at `x` through the library's client and put the page
async fn client_draws(library: &Library<TestEnv>, doc: ItemId, page: PageId, x: f32) {
    let client = library.client();
    let item = listed_ref(library, doc).await;
    let mut held = client.page(item, page).await.unwrap().unwrap();
    held.edit()
        .unwrap()
        .drawing_layer()
        .unwrap()
        .add_stroke(At::End, &stroke_of(&point(x, 40, 16, 204)))
        .unwrap();
    client.put_page(item, page, &held).await.unwrap();
}

/// draw a stroke at `x` through an open page of the library and close it
async fn library_draws(
    library: &Library<TestEnv>,
    doc: ItemId,
    page: PageId,
    layer: CrdtId,
    x: f32,
) {
    let mut open = library
        .document(doc)
        .unwrap()
        .page_of(page)
        .open(crate::files::page::DeviceModel::Rm110)
        .await
        .unwrap();
    draw(&mut open, layer, x);
    open.close().await.unwrap();
}

#[tokio::test]
async fn a_page_the_client_wrote_and_the_library_then_drew_on_keeps_both_strokes() {
    let cloud = FakeCloud::default();
    let seed = seed();
    let layer = layer(&seed);
    let doc = insert_notebook(&cloud, "notes", &[("p0", Some(seed))]);
    let page = PageId::named("p0");
    let library = started(&cloud, 7, "notes", &SavedState::default());
    synced(&library).await;

    client_draws(&library, doc, page, 6.0).await;
    // not synced since, so the library draws on the copy from before the client's write
    library_draws(&library, doc, page, layer, 7.0).await;
    let outcome = synced(&library).await;
    assert_eq!(outcome.report().conflicts, []);
    let account = starts(&account_page(&cloud, &doc, page));
    for drawn in [6.0f32, 7.0] {
        assert!(account.contains(&drawn.to_bits()), "{drawn} is kept");
    }
}

#[tokio::test]
async fn a_page_the_library_drew_on_and_the_client_then_wrote_keeps_both_strokes() {
    let cloud = FakeCloud::default();
    let seed = seed();
    let layer = layer(&seed);
    let doc = insert_notebook(&cloud, "notes", &[("p0", Some(seed))]);
    let page = PageId::named("p0");
    let library = started(&cloud, 7, "notes", &SavedState::default());
    synced(&library).await;
    // saved, so the closed copy waits unsent
    save_now(&library);

    library_draws(&library, doc, page, layer, 6.0).await;
    client_draws(&library, doc, page, 7.0).await;
    save_now(&library);
    let outcome = synced(&library).await;
    assert_eq!(outcome.report().conflicts, []);
    let account = starts(&account_page(&cloud, &doc, page));
    for drawn in [6.0f32, 7.0] {
        assert!(account.contains(&drawn.to_bits()), "{drawn} is kept");
    }
}

#[tokio::test]
async fn a_library_edits_under_an_id_of_its_own_that_it_saves_with_its_first_edit() {
    let cloud = FakeCloud::default();
    let library = started(&cloud, 7, "notes", &SavedState::default());
    let install = library.install();
    assert_ne!(library.client().raw().install(), install);
    assert!(
        !library.has_unsaved(),
        "an id nothing was made under is not saved"
    );
    library.root().create_folder("kept");
    let saved = SavedState::new(None, save_new(&library));

    // other randomness, so an id made from it would differ
    let reopened = started(&cloud, 1_007, "notes", &saved);
    assert_eq!(reopened.install(), install);
    let snapshot = reopened.snapshot();
    let compacted = SavedState::new(Some(Bytes::from(snapshot.bytes)), Vec::new());
    assert_eq!(
        started(&cloud, 2_007, "notes", &compacted).install(),
        install
    );
    let wiped = started(&cloud, 3_007, "notes", &SavedState::default());
    assert_ne!(wiped.install(), install, "a new library has a new id");
}

#[tokio::test]
async fn two_libraries_on_one_device_token_with_two_names_draw_on_one_page_without_colliding() {
    let cloud = FakeCloud::default();
    let doc = insert_notebook(&cloud, "notes", &[("p0", None)]);
    let page = PageId::named("p0");
    // both hold the session of one device token
    let libraries = [
        started(&cloud, 7, "one", &SavedState::default()),
        started(&cloud, 1_007, "other", &SavedState::default()),
    ];
    assert_ne!(libraries[0].install(), libraries[1].install());
    for library in &libraries {
        synced(library).await;
    }
    for (library, x) in libraries.iter().zip([1.0f32, 2.0]) {
        let mut open = library
            .document(doc)
            .unwrap()
            .page_of(page)
            .open(crate::files::page::DeviceModel::Rm110)
            .await
            .unwrap();
        let layer = open.edit().unwrap().drawing_layer().unwrap().node();
        draw(&mut open, layer, x);
        draw(&mut open, layer, x + 10.0);
        open.close().await.unwrap();
    }
    for _ in 0..2 {
        for library in &libraries {
            let outcome = synced(library).await;
            assert_eq!(outcome.report().conflicts, []);
        }
    }
    let account = account_page(&cloud, &doc, page);
    let scene = account.resolve().unwrap();
    assert_eq!(scene.layers().count(), 1);
    assert_eq!(scene.strokes().count(), 4);
    for library in &libraries {
        assert_eq!(
            library_page(library, &doc, page).await.to_bytes(),
            account.to_bytes()
        );
    }
    assert_sound(&cloud);
}
