//! items of the account that a fetch cannot read

use super::{account_json, assert_sound, library, synced};
use crate::entities::{FileHash, ItemKind, Parent};
use crate::fake::{FakeCloud, id};
use crate::files::Metadata;
use crate::library::UntilSentError;
use std::assert_matches;

/// the account's `.content` of `label`, as json
/// give `label` a `.content` the library refuses, as another device would write it
fn break_content(cloud: &FakeCloud, label: &str) {
    cloud.edit_content(id(label).text().as_str(), |content| {
        content["pages"] = serde_json::json!(["page one"]);
    });
}

#[tokio::test]
async fn an_edited_document_that_turns_unreadable_is_neither_restored_nor_dropped() {
    let cloud = FakeCloud::default();
    cloud.insert_document(id("doc").text().as_str(), "a book", b"pdf");
    let library = library(&cloud);
    synced(&library).await;

    library.rename(id("doc"), "ours").unwrap();
    break_content(&cloud, "doc");
    let outcome = synced(&library).await;

    assert_eq!(outcome.report().skipped, vec![id("doc")]);
    assert_eq!(outcome.report().recovered, []);
    assert_eq!(outcome.report().lost_edits, []);
    assert_eq!(
        account_json(&cloud, &id("doc"))["pages"],
        serde_json::json!(["page one"]),
        "the account's files were replaced by the ones last read"
    );
    assert_eq!(library.tree().get(id("doc")).unwrap().name.value, "ours");
    assert_eq!(library.unsent(), 1, "the rename waits for the item");

    // once mended, the rename goes
    cloud.edit_content(id("doc").text().as_str(), |content| {
        content["pages"] = serde_json::json!([]);
    });
    let outcome = synced(&library).await;
    assert_eq!(outcome.report().skipped, []);
    assert_eq!(library.unsent(), 0);
    assert_eq!(
        cloud.metadata(id("doc").text().as_str()).unwrap().name(),
        "ours"
    );
    assert_sound(&cloud);
}

#[tokio::test]
async fn a_content_read_cut_short_fails_the_sync_and_restores_nothing() {
    let cloud = FakeCloud::default();
    cloud.insert_document(id("doc").text().as_str(), "a book", b"pdf");
    let library = library(&cloud);
    synced(&library).await;

    library.rename(id("doc"), "ours").unwrap();
    cloud.edit_content(id("doc").text().as_str(), |content| {
        content["tags"] = serde_json::json!([{ "name": "theirs", "timestamp": 1.0 }]);
    });
    let theirs = account_json(&cloud, &id("doc"));
    let doc = id("doc");
    let bytes = cloud
        .file(doc.text().as_str(), &format!("{doc}.content"))
        .unwrap();
    cloud.truncate_next_read_of(FileHash::of(&bytes));

    let writes = cloud.traffic().root_writes;
    let error = library
        .sync(&crate::library::SyncOptions::default())
        .await
        .unwrap_err();
    assert_matches!(&error, crate::library::SyncError::Account(cloud) if cloud.is_transient());
    assert_eq!(cloud.traffic().root_writes, writes);
    assert_eq!(library.unsent(), 1);

    let outcome = synced(&library).await;
    assert_eq!(outcome.report().recovered, []);
    assert_eq!(account_json(&cloud, &id("doc")), theirs);
    assert_eq!(cloud.metadata(doc.text().as_str()).unwrap().name(), "ours");
    assert_sound(&cloud);
}

#[tokio::test]
async fn a_purge_of_a_document_that_turns_unreadable_stays_queued() {
    let cloud = FakeCloud::default();
    cloud.insert_document(id("doc").text().as_str(), "a book", b"pdf");
    let library = library(&cloud);
    synced(&library).await;

    library.purge(id("doc")).unwrap();
    break_content(&cloud, "doc");
    let outcome = synced(&library).await;

    assert_eq!(outcome.report().skipped, vec![id("doc")]);
    assert_eq!(library.unsent(), 1, "the purge was dropped");
    assert!(cloud.entry(id("doc").text().as_str()).is_some());

    cloud.edit_content(id("doc").text().as_str(), |content| {
        content["pages"] = serde_json::json!([]);
    });
    synced(&library).await;
    assert_eq!(library.unsent(), 0);
    assert!(cloud.entry(id("doc").text().as_str()).is_none());
}

#[tokio::test]
async fn an_unedited_document_that_turns_unreadable_stays_as_last_read() {
    let cloud = FakeCloud::default();
    cloud.insert_document(id("doc").text().as_str(), "a book", b"pdf");
    let library = library(&cloud);
    synced(&library).await;

    break_content(&cloud, "doc");
    let outcome = synced(&library).await;

    assert_eq!(outcome.report().skipped, vec![id("doc")]);
    assert_eq!(library.tree().get(id("doc")).unwrap().name.value, "a book");
}

/// sync a library on an account whose `broken` item cannot be read, twice
async fn assert_skipped(cloud: &FakeCloud, broken: &str) {
    cloud.insert_item(id("folder").text().as_str(), "fine", Parent::Root);
    let library = library(cloud);
    for _ in 0..2 {
        let outcome = library
            .sync(&crate::library::SyncOptions::default())
            .await
            .expect("one broken item failed the sync");
        assert_eq!(outcome.report().skipped, vec![id(broken)]);
        assert!(library.tree().get(id("folder")).is_some());
        assert!(library.tree().get(id(broken)).is_none());
    }
}

#[tokio::test]
async fn a_metadata_that_does_not_parse_skips_its_item() {
    let cloud = FakeCloud::default();
    let odd = id("odd");
    let metadata = Metadata::new_item_at("a book", Parent::Root, ItemKind::Document, 1_000);
    let mut metadata: serde_json::Value = serde_json::from_slice(&metadata.to_bytes()).unwrap();
    metadata["parent"] = serde_json::json!(id("folder").text().as_str().to_uppercase());
    let files = [
        (
            format!("{odd}.metadata"),
            serde_json::to_vec(&metadata).unwrap(),
        ),
        (format!("{odd}.content"), b"{}".to_vec()),
    ];
    cloud.insert_files(odd.text().as_str(), &files);
    assert_skipped(&cloud, "odd").await;
}

#[tokio::test]
async fn a_metadata_the_account_lost_skips_its_item() {
    let cloud = FakeCloud::default();
    let lost = id("lost");
    cloud.insert_document(lost.text().as_str(), "a book", b"pdf");
    let metadata = cloud
        .file(lost.text().as_str(), &format!("{lost}.metadata"))
        .unwrap();
    cloud.drop_blob(FileHash::of(&metadata));
    assert_skipped(&cloud, "lost").await;
}

#[tokio::test]
async fn an_item_index_the_account_lost_skips_its_item() {
    let cloud = FakeCloud::default();
    let index = cloud.insert_document(id("lost").text().as_str(), "a book", b"pdf");
    cloud.drop_blob(index);
    assert_skipped(&cloud, "lost").await;
}

#[tokio::test]
async fn a_purge_goes_while_another_item_has_no_metadata() {
    let cloud = FakeCloud::default();
    cloud.insert_item(id("folder").text().as_str(), "fine", Parent::Root);
    cloud.insert_document(id("broken").text().as_str(), "a book", b"pdf");
    cloud.remove_file_ending(id("broken").text().as_str(), ".metadata");
    let library = library(&cloud);
    synced(&library).await;

    library.purge(id("folder")).unwrap();
    library
        .sync(&crate::library::SyncOptions::default())
        .await
        .expect("a broken item failed the purge");
    assert_eq!(library.unsent(), 0);
    assert!(cloud.entry(id("folder").text().as_str()).is_none());
    assert!(cloud.entry(id("broken").text().as_str()).is_some());
}

#[tokio::test]
async fn a_purge_reads_no_metadata_again() {
    let cloud = FakeCloud::default();
    for label in ["one", "two", "three", "four"] {
        cloud.insert_document(id(label).text().as_str(), label, b"pdf");
    }
    let library = library(&cloud);
    synced(&library).await;
    library.client().raw().retain_cache(|_| false);

    library.purge(id("one")).unwrap();
    let reads = cloud.traffic().blob_reads;
    synced(&library).await;
    assert_eq!(
        cloud.traffic().blob_reads - reads,
        0,
        "an item was read again"
    );
}

#[tokio::test]
async fn sync_until_sent_reports_an_edit_of_an_unreadable_item_as_withheld() {
    let cloud = FakeCloud::default();
    cloud.insert_document(id("doc").text().as_str(), "a book", b"pdf");
    cloud.insert_document(id("other").text().as_str(), "another", b"pdf");
    let library = library(&cloud);
    synced(&library).await;

    library.rename(id("doc"), "ours").unwrap();
    library.rename(id("other"), "theirs").unwrap();
    break_content(&cloud, "doc");
    let outcome = library
        .sync_until_sent(std::time::Duration::from_secs(5))
        .await;

    assert_matches!(
        outcome,
        Err(UntilSentError::Withheld(items)) if *items == [id("doc")]
    );
    assert_eq!(library.unsent(), 1);
    assert_eq!(
        cloud.metadata(id("other").text().as_str()).unwrap().name(),
        "theirs"
    );
    assert_eq!(
        cloud.metadata(id("doc").text().as_str()).unwrap().name(),
        "a book"
    );
}

#[tokio::test]
async fn sync_until_sent_sends_everything_beside_an_unreadable_item_with_no_edits() {
    let cloud = FakeCloud::default();
    cloud.insert_document(id("doc").text().as_str(), "a book", b"pdf");
    cloud.insert_document(id("other").text().as_str(), "another", b"pdf");
    let library = library(&cloud);
    synced(&library).await;
    library.rename(id("doc"), "sent").unwrap();
    synced(&library).await;

    library.rename(id("other"), "theirs").unwrap();
    break_content(&cloud, "doc");
    library
        .sync_until_sent(std::time::Duration::from_secs(5))
        .await
        .unwrap();
    assert_eq!(library.unsent(), 0);
    assert_eq!(
        cloud.metadata(id("other").text().as_str()).unwrap().name(),
        "theirs"
    );
}
