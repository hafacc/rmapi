//! tests that a library's syncs keep the index lines it has no name for, byte for byte

use super::recovery::{account, account_strokes, draw, open, settle, tablet_draws};
use super::synced;
use crate::entities::ItemId;
use crate::fake::{FakeCloud, id};
use crate::files::ContentField;
use crate::files::PagePosition;
use crate::library::Handles as _;
use crate::library::LibraryOptions;
use crate::library::tests::{reopen, saved_now, this_install};
use crate::platform::MemoryStore;
use crate::platform::SavedState;
use std::sync::Arc;

/// the lines a sync must leave as they are: two of the document's index and one of the root's
struct Unknown {
    of_the_item: Vec<String>,
    of_the_root: String,
}

impl Unknown {
    /// add two unnamed files to the document, and a line that names no item to the root index
    fn insert(cloud: &FakeCloud, doc: &ItemId) -> Self {
        let names = [format!("{doc}.mystery"), "of no shape".to_owned()];
        for name in &names {
            cloud.put_file(&doc.text(), name, name.as_bytes().to_vec(), 2_000);
        }
        let of_the_item: Vec<String> = cloud
            .item_lines(&doc.text())
            .into_iter()
            .filter(|line| names.iter().any(|name| line.contains(name.as_str())))
            .collect();
        assert_eq!(of_the_item.len(), 2, "{of_the_item:?}");
        let of_the_root = cloud.insert_root_line("zz not an id", b"not an item".to_vec());
        Self {
            of_the_item,
            of_the_root,
        }
    }

    /// assert the account still holds each line as it was
    fn assert_kept(&self, cloud: &FakeCloud, doc: &ItemId, after: &str) {
        let lines = cloud.item_lines(&doc.text());
        for line in &self.of_the_item {
            assert!(
                lines.contains(line),
                "after {after}: {line} not in {lines:?}"
            );
        }
        let root = cloud.root_lines();
        assert!(
            root.contains(&self.of_the_root),
            "after {after}: {} not in {root:?}",
            self.of_the_root
        );
    }
}

#[tokio::test]
async fn every_edit_a_sync_sends_keeps_the_index_lines_the_library_has_no_name_for() {
    let (cloud, doc) = account();
    let unknown = Unknown::insert(&cloud, &doc);
    let store = Arc::new(MemoryStore::new());
    let mut saved_state = SavedState::default();
    let library = reopen(
        &cloud,
        Arc::clone(&store),
        &saved_state,
        &LibraryOptions::default(),
        this_install(),
    );
    synced(&library).await;
    saved_state = saved_now(&library);
    assert_eq!(
        library.entries().iter().count(),
        2,
        "the line that names no item is not one"
    );
    let document = library.document(doc).unwrap();
    let writes = || cloud.traffic().root_writes;

    let before = writes();
    document.rename("renamed").unwrap();
    document.star(true).unwrap();
    settle(&mut saved_state, &library).await;
    assert!(writes() > before);
    unknown.assert_kept(&cloud, &doc, "a rename and a star");

    let before = writes();
    document
        .move_to(library.folder(id("folder")).unwrap())
        .unwrap();
    settle(&mut saved_state, &library).await;
    assert!(writes() > before);
    unknown.assert_kept(&cloud, &doc, "a move");

    let before = writes();
    let mut copy = open(&library, doc).await;
    draw(&mut copy);
    copy.close().await.unwrap();
    settle(&mut saved_state, &library).await;
    assert!(writes() > before);
    assert_eq!(account_strokes(&cloud, &doc), 2);
    unknown.assert_kept(&cloud, &doc, "a drawn page");

    let before = writes();
    let document = library.document(doc).unwrap();
    document.add_page(PagePosition::End).await.unwrap();
    document
        .set_field(&ContentField::Margins(50))
        .await
        .unwrap();
    settle(&mut saved_state, &library).await;
    assert!(writes() > before);
    unknown.assert_kept(&cloud, &doc, "a new page and a setting");

    // a merge with what the tablet drew writes the page again
    let before = writes();
    tablet_draws(&cloud, &doc, 9_000);
    let mut copy = open(&library, doc).await;
    draw(&mut copy);
    copy.close().await.unwrap();
    settle(&mut saved_state, &library).await;
    assert!(writes() > before);
    assert_eq!(account_strokes(&cloud, &doc), 4);
    unknown.assert_kept(&cloud, &doc, "a merged page");

    let before = writes();
    drop(library);
    let restarted = reopen(
        &cloud,
        Arc::clone(&store),
        &saved_state,
        &LibraryOptions::default(),
        this_install(),
    );
    restarted.document(doc).unwrap().trash().unwrap();
    settle(&mut saved_state, &restarted).await;
    assert!(writes() > before);
    unknown.assert_kept(&cloud, &doc, "a trash after a restart");
    assert_eq!(restarted.unsent(), 0);
}
