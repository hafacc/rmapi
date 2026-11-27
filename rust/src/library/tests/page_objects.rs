//! tests of a page edited through the objects one library hands out and read on another

use super::recovery::{MODEL, account, strokes};
use super::synced;
use crate::entities::InstallId;
use crate::fake::{FakeCloud, TestEnv, options};
use crate::files::page::TextOffset;
use crate::files::page::tests::at_units;
use crate::files::page::{
    At, Color, DrawnId, EncodedStroke, InlineFormat, Page, Pen, PointBytes, TextFormat, TextWidth,
};
use crate::library::Handles as _;
use crate::library::tests::{reopen, save_now, saved_now, this_install};
use crate::library::{Library, LibraryOptions};
use crate::platform::SavedState;
use std::sync::Arc;

/// a library of its own install, minting ids of its own
fn install(cloud: &FakeCloud, seed: u64, name: &str) -> Library<TestEnv> {
    let client = crate::fake::from_session(
        TestEnv::seeded(cloud.clone(), seed),
        crate::fake::given_session(),
        &options(),
    );
    client.raw().set_install(InstallId::named(name));
    Library::load_saved(client, &SavedState::default(), &LibraryOptions::default()).unwrap()
}

/// save the library, and return how many records that save added
fn save(library: &Library<TestEnv>) -> usize {
    crate::library::tests::save_new(library).len()
}

fn typed(page: &Page) -> String {
    page.text().map_or_default(|text| text.to_string())
}

#[tokio::test]
async fn every_kind_of_edit_left_in_the_log_by_a_dropped_page_is_replayed_after_a_restart() {
    use super::recovery::{account_strokes, open, settle};
    use crate::files::page::{Highlight, ParagraphStyle};

    let (cloud, doc) = account();
    let store = Arc::new(crate::platform::MemoryStore::new());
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
    let points = [0u8; 14];
    let line = EncodedStroke::new(
        Pen::Fineliner2,
        Color::Black,
        PointBytes::packed(&points).unwrap(),
    );

    let mut copy = open(&library, doc).await;
    {
        let mut edit = copy.edit().unwrap();
        let mut first = edit.drawing_layer().unwrap();
        let stroke = first.add_stroke(At::End, &line).unwrap();
        let marked = Highlight::new(Color::Yellow, "word", Vec::new());
        first.add_highlight(At::After(stroke), marked).unwrap();
        first.erase([stroke]).unwrap();
        let mut second = edit.add_layer("second").unwrap();
        second.rename("ink").unwrap();
        second.set_visible(false).unwrap();
        second.make_current().unwrap();
        second.add_stroke(At::Start, &line).unwrap();
        let mut text = edit.text().or_create(MODEL).unwrap();
        text.insert(TextOffset::from_units(0), "one\ntwo").unwrap();
        text.insert_format(TextOffset::from_units(3), InlineFormat::BoldOn)
            .unwrap();
        text.set_paragraph_style(TextOffset::from_units(4), ParagraphStyle::Heading)
            .unwrap();
        text.set_width(TextWidth::Narrow).unwrap();
        text.replace(TextOffset::from_units(0)..TextOffset::from_units(3), "uno")
            .unwrap();
        text.erase(TextOffset::from_units(4)..TextOffset::from_units(5))
            .unwrap();
        text.insert_formatted(TextOffset::from_units(6), " slanted", TextFormat::Italic)
            .unwrap();
    }
    let shown = copy.to_bytes();
    drop(copy);
    saved_state = saved_now(&library);
    drop(library);

    let restarted = reopen(
        &cloud,
        Arc::clone(&store),
        &saved_state,
        &LibraryOptions::default(),
        this_install(),
    );
    let document = restarted.document(doc).unwrap();
    let page = document.pages().await.unwrap().next().unwrap();
    let replayed = page.read().await.unwrap().unwrap();
    assert_eq!(replayed.to_bytes(), shown, "ids and all");
    let layers: Vec<_> = replayed.layers().collect();
    assert_eq!(layers.len(), 2);
    assert_eq!(layers[0].highlights().count(), 1);
    assert_eq!(
        (layers[1].name(), layers[1].is_visible()),
        ("ink", false),
        "the second layer"
    );
    assert!(layers[1].is_current());
    assert_eq!(typed(&replayed), "uno\nwo slanted");
    assert_eq!(
        replayed
            .text()
            .unwrap()
            .formats()
            .map(at_units)
            .collect::<Vec<_>>(),
        [
            (0, InlineFormat::BoldOn),
            (6, InlineFormat::ItalicOn),
            (14, InlineFormat::ItalicOff),
        ]
    );

    settle(&mut saved_state, &restarted).await;
    assert_eq!(restarted.unsent(), 0);
    assert_eq!(account_strokes(&cloud, &doc), 2);
    let sent = cloud
        .file(
            doc.text().as_str(),
            &format!("{doc}/{}.rm", page.listed_id()),
        )
        .unwrap();
    assert_eq!(sent, shown);
}

#[tokio::test]
async fn a_page_drawn_typed_and_sized_on_one_library_reads_the_same_on_another() {
    let (cloud, doc) = account();
    let first = Arc::new(install(&cloud, 1, "first"));
    let second = install(&cloud, 2, "second");
    synced(&first).await;
    synced(&second).await;
    save(&first);
    save(&second);
    let points = [0u8; 14];
    let line = EncodedStroke::new(
        Pen::Fineliner2,
        Color::Black,
        PointBytes::packed(&points).unwrap(),
    );

    let document = first.document(doc).unwrap();
    let page = document.pages().await.unwrap().next().unwrap();
    let mut open = page.open(MODEL).await.unwrap();
    assert_eq!(strokes(&open), 1, "what the tablet drew");
    let drawn = {
        let mut edit = open.edit().unwrap();
        let drawn = edit
            .drawing_layer()
            .unwrap()
            .add_stroke(At::End, &line)
            .unwrap();
        assert_eq!(save(&first), 0, "an edit is logged when it is flushed");
        edit.flush();
        assert!(save(&first) > 0);
        let mut text = edit.text().or_create(MODEL).unwrap();
        text.insert(TextOffset::from_units(0), "typed here")
            .unwrap();
        text.insert_format(TextOffset::from_units(5), InlineFormat::BoldOn)
            .unwrap();
        text.set_width(TextWidth::Narrow).unwrap();
        drop(edit);
        drawn
    };
    assert!(save(&first) > 0, "finishing logs the rest");
    assert!(open.stroke(drawn).is_some());
    let shown = open.to_bytes();
    assert!(
        page.read()
            .await
            .unwrap()
            .is_some_and(|held| strokes(&held) == 1),
        "the library's page is as it was until the copy is closed"
    );
    open.close().await.unwrap();
    save(&first);
    assert_eq!(page.read().await.unwrap().unwrap().to_bytes(), shown);
    synced(&first).await;
    assert_eq!(first.unsent(), 0);

    synced(&second).await;
    let document = second.document(doc).unwrap();
    let page = document.page(page.listed_id()).await.unwrap().unwrap();
    let seen = page.read().await.unwrap().unwrap();
    assert_eq!(seen.to_bytes(), shown, "the same page, byte for byte");
    let mut open = page.open(MODEL).await.unwrap();
    assert_eq!(open.to_bytes(), shown);
    assert_eq!(strokes(&open), 2);
    assert_eq!(typed(&open), "typed here");
    let text = open.text().unwrap();
    assert_eq!(text.width_setting(), Some(TextWidth::Narrow));
    assert_eq!(
        text.formats().map(at_units).collect::<Vec<_>>(),
        [(5, InlineFormat::BoldOn)]
    );

    {
        let mut edit = open.edit().unwrap();
        edit.drawing_layer()
            .unwrap()
            .add_stroke(At::Start, &line)
            .unwrap();
        let mut text = edit.text().or_create(MODEL).unwrap();
        text.insert(TextOffset::from_units(10), ", and there")
            .unwrap();
        text.set_width(TextWidth::Wide).unwrap();
    }
    let reshown = open.to_bytes();
    open.close().await.unwrap();
    save(&second);
    synced(&second).await;
    assert_eq!(second.unsent(), 0);

    synced(&first).await;
    let document = first.document(doc).unwrap();
    let back = document
        .page(page.listed_id())
        .await
        .unwrap()
        .unwrap()
        .read()
        .await
        .unwrap()
        .unwrap();
    assert_eq!(back.to_bytes(), reshown);
    assert_eq!(strokes(&back), 3);
    assert_eq!(typed(&back), "typed here, and there");
    assert_eq!(back.text().unwrap().width_setting(), Some(TextWidth::Wide));
    assert_eq!(first.conflicts().len() + second.conflicts().len(), 0);
}

#[tokio::test]
async fn two_libraries_editing_one_page_apart_both_keep_what_each_drew_and_typed() {
    let (cloud, doc) = account();
    let libraries = [install(&cloud, 1, "first"), install(&cloud, 2, "second")];
    let points = [0u8; 14];
    let line = EncodedStroke::new(
        Pen::Fineliner2,
        Color::Black,
        PointBytes::packed(&points).unwrap(),
    );
    for library in &libraries {
        synced(library).await;
        save(library);
    }
    for (library, word) in libraries.iter().zip(["one", "two"]) {
        let document = library.document(doc).unwrap();
        let page = document.pages().await.unwrap().next().unwrap();
        let mut open = page.open(MODEL).await.unwrap();
        {
            let mut edit = open.edit().unwrap();
            edit.drawing_layer()
                .unwrap()
                .add_stroke(At::End, &line)
                .unwrap();
            let mut text = edit.text().or_create(MODEL).unwrap();
            text.insert(TextOffset::from_units(0), word).unwrap();
        }
        open.close().await.unwrap();
        save(library);
    }
    for _ in 0..2 {
        for library in &libraries {
            synced(library).await;
            save(library);
        }
    }

    let mut held = Vec::new();
    for library in &libraries {
        assert_eq!(library.unsent(), 0);
        assert_eq!(library.conflicts().len(), 0);
        let document = library.document(doc).unwrap();
        let page = document.pages().await.unwrap().next().unwrap();
        held.push(page.read().await.unwrap().unwrap());
    }
    assert_eq!(held[0].to_bytes(), held[1].to_bytes());
    assert_eq!(strokes(&held[0]), 3);
    let text = typed(&held[0]);
    assert!(text == "onetwo" || text == "twoone", "{text:?}");
}

/// the ids of the page's strokes, in the order the page shows them
fn stroke_ids(page: &Page) -> Vec<DrawnId> {
    page.layers()
        .flat_map(|layer| layer.strokes())
        .map(|stroke| stroke.id())
        .collect()
}

#[tokio::test]
async fn a_stroke_drawn_on_a_library_keeps_its_id_through_a_reopen_a_sync_and_a_read() {
    let (cloud, doc) = account();
    let libraries = [install(&cloud, 1, "first"), install(&cloud, 2, "second")];
    let points = [0u8; 14];
    let line = EncodedStroke::new(
        Pen::Fineliner2,
        Color::Black,
        PointBytes::packed(&points).unwrap(),
    );
    for library in &libraries {
        synced(library).await;
        save(library);
    }
    let mut drawn = Vec::new();
    for library in &libraries {
        let document = library.document(doc).unwrap();
        let page = document.pages().await.unwrap().next().unwrap();
        let mut open = page.open(MODEL).await.unwrap();
        let slot = open
            .edit()
            .unwrap()
            .drawing_layer()
            .unwrap()
            .add_stroke(At::End, &line)
            .unwrap();
        let added = open.stroke(slot).unwrap().id();
        assert!(added.install().is_some(), "the author is listed at once");
        let held = stroke_ids(&open);
        assert!(held.contains(&added));
        open.close().await.unwrap();
        save(library);
        let read = page.read().await.unwrap().unwrap();
        assert_eq!(stroke_ids(&read), held, "a fresh read");
        let reopened = page.open(MODEL).await.unwrap();
        assert_eq!(stroke_ids(&reopened), held, "a reopened page");
        reopened.close().await.unwrap();
        drawn.push(added);
    }
    for _ in 0..2 {
        for library in &libraries {
            synced(library).await;
            save(library);
        }
    }

    let mut held = Vec::new();
    for library in &libraries {
        let document = library.document(doc).unwrap();
        let page = document.pages().await.unwrap().next().unwrap();
        held.push(stroke_ids(&page.read().await.unwrap().unwrap()));
    }
    assert_eq!(held[0], held[1]);
    assert_eq!(held[0].len(), 3);
    for added in &drawn {
        assert!(held[0].contains(added), "{added} is on the synced page");
    }
}

#[tokio::test]
async fn a_page_download_does_not_hold_up_an_edit_of_another_document() {
    use super::recovery::{account, open, tablet_page};
    use crate::entities::FileHash;
    use crate::files::PagePosition;
    use crate::platform::Store as _;
    use crate::test_support::insert_notebook;

    let (cloud, doc) = account();
    let other = insert_notebook(&cloud, "other", &[("q0", None)]);
    let store = Arc::new(crate::platform::MemoryStore::new());
    let library = reopen(
        &cloud,
        Arc::clone(&store),
        &SavedState::default(),
        &LibraryOptions::default(),
        this_install(),
    );
    synced(&library).await;
    let drawn = FileHash::of(&tablet_page());
    // a store that lost the page, so opening it downloads it
    store
        .retain(&std::collections::HashSet::new())
        .await
        .unwrap();
    cloud.stall_reads_of(drawn);

    let editing = async {
        let added = library
            .document(other)
            .unwrap()
            .add_page(PagePosition::End)
            .await;
        cloud.let_go(drawn);
        added
    };
    let both = async { tokio::join!(open(&library, doc), editing) };
    let (opened, added) = tokio::time::timeout(std::time::Duration::from_secs(2), both)
        .await
        .expect("the edit waited for the page's download");
    added.unwrap();
    assert_eq!(strokes(&opened), 1);
}
