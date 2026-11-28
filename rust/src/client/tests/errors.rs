//! tests that produce each error an account's damaged files give, through the client's calls

use super::client;
use crate::ClientFiles as _;
use crate::entities::{FileHash, ItemRef, Parent};
use crate::error::{Error, ValidationErrorKind};
use crate::fake::{FakeCloud, TestEnv, Unreachable, id};
use crate::files::FileRole;
use crate::raw::BlobName;
use std::assert_matches;

/// the kind of a validation error, or a panic that shows what came instead
fn kind(error: &Error<Unreachable>) -> &ValidationErrorKind {
    match error {
        Error::Validation(error) => error.kind(),
        other => panic!("not a validation error: {other:?}"),
    }
}

/// an account with one folder, whose index is then replaced by `index`
fn folder_with_index(index: &str) -> (crate::Client<TestEnv>, ItemRef) {
    let cloud = FakeCloud::default();
    cloud.insert_item(&id("folder").text(), "notes", Parent::Root);
    let hash = cloud.set_item_index(&id("folder").text(), index.as_bytes().to_vec());
    (client(&cloud), ItemRef::new(id("folder"), hash))
}

#[tokio::test]
async fn a_schema_four_index_with_a_damaged_info_line_says_what_is_wrong_with_it() {
    let (api, folder) = folder_with_index("4\n");
    let error = api.raw().item_index(folder).await.unwrap_err();
    assert_matches!(kind(&error), ValidationErrorKind::NoInfoLine);

    let (api, folder) = folder_with_index("4\n0:folder:0\n");
    let error = api.raw().item_index(folder).await.unwrap_err();
    assert_matches!(
        kind(&error),
        ValidationErrorKind::MalformedInfoLine { line } if line == "0:folder:0"
    );

    let (api, folder) = folder_with_index("4\n0:folder:many:0\n");
    let error = api.raw().item_index(folder).await.unwrap_err();
    assert_matches!(
        kind(&error),
        ValidationErrorKind::NotACount { text } if text == "many"
    );

    let (api, folder) = folder_with_index("4\n0:folder:0:large\n");
    let error = api.raw().item_index(folder).await.unwrap_err();
    assert_matches!(
        kind(&error),
        ValidationErrorKind::NotASize { text } if text == "large"
    );
    let Error::Validation(shown) = &error else {
        panic!("{error:?}");
    };
    assert_eq!(shown.text(), Some("4\n0:folder:0:large\n"));
}

#[tokio::test]
async fn an_index_with_a_damaged_entry_line_says_which_line() {
    let hash = FileHash::of(b"a file").to_string();
    let short = format!("{hash}:0:name:0");
    let (api, folder) = folder_with_index(&format!("3\n{short}\n"));
    let error = api.raw().item_index(folder).await.unwrap_err();
    assert_matches!(
        kind(&error),
        ValidationErrorKind::MalformedEntryLine { line } if *line == short
    );

    let (api, folder) = folder_with_index(&format!("3\n{hash}:7:name:0:5\n"));
    let error = api.raw().item_index(folder).await.unwrap_err();
    assert_matches!(
        kind(&error),
        ValidationErrorKind::UnsupportedEntryType { kind: 7 }
    );

    let (api, folder) = folder_with_index("3\nnot a hash:0:name:0:5\n");
    let error = api.raw().item_index(folder).await.unwrap_err();
    assert_matches!(
        kind(&error),
        ValidationErrorKind::NotAHash { text } if text == "not a hash"
    );
}

#[tokio::test]
async fn a_root_index_that_is_not_text_or_not_an_index_fails_the_listing() {
    let cloud = FakeCloud::default();
    cloud.set_root_index(vec![0xff, 0xfe, 0xfd]);
    let error = client(&cloud).list_refs().await.unwrap_err();
    assert_matches!(
        kind(&error),
        ValidationErrorKind::NotUtf8 {
            file: BlobName::RootIndex
        }
    );

    cloud.set_root_index(Vec::new());
    let error = client(&cloud).list_refs().await.unwrap_err();
    assert_matches!(kind(&error), ValidationErrorKind::EmptyIndex);

    cloud.set_root_index(b"5\n".to_vec());
    let error = client(&cloud).list_refs().await.unwrap_err();
    assert_matches!(
        kind(&error),
        ValidationErrorKind::UnsupportedIndexSchema { version } if version == "5"
    );

    cloud.set_root_index(b"4\n0:.:3:0\n".to_vec());
    let error = client(&cloud).list_refs().await.unwrap_err();
    assert_matches!(
        kind(&error),
        ValidationErrorKind::EntryCount {
            declared: 3,
            listed: 0
        }
    );
}

#[tokio::test]
async fn an_item_without_its_metadata_or_content_file_refuses_an_edit_of_that_file() {
    let cloud = FakeCloud::default();
    cloud.insert_item(&id("folder").text(), "notes", Parent::Root);
    cloud.remove_file_ending(&id("folder").text(), ".metadata");
    let api = client(&cloud);
    let folder = api.list_refs().await.unwrap().next().unwrap();
    let error = api.rename(folder, "renamed").await.unwrap_err();
    assert_matches!(
        kind(error.account().unwrap()),
        ValidationErrorKind::MissingFile { id: item, file: FileRole::Metadata } if *item == folder.id()
    );
    let error = api.metadata(folder).await.unwrap_err();
    assert_matches!(
        kind(&error),
        ValidationErrorKind::MissingFile {
            file: FileRole::Metadata,
            ..
        }
    );

    let cloud = FakeCloud::default();
    cloud.insert_document(&id("doc").text(), "notes", b"%PDF");
    cloud.remove_file_ending(&id("doc").text(), ".content");
    let api = client(&cloud);
    let listed = api.list_refs().await.unwrap().next().unwrap();
    let document = ItemRef::<crate::kind::Document>::assume_of(listed);
    let error = api.content(document).await.unwrap_err();
    assert_matches!(
        kind(&error),
        ValidationErrorKind::MissingFile { id: item, file: FileRole::Content } if *item == document.id()
    );
}

#[tokio::test]
async fn a_metadata_file_that_is_not_json_says_so_with_its_text() {
    let cloud = FakeCloud::default();
    cloud.insert_item(&id("folder").text(), "notes", Parent::Root);
    let name = format!("{}.metadata", id("folder"));
    let files = [
        (name, b"{ not json".to_vec()),
        (format!("{}.content", id("folder")), b"{}".to_vec()),
    ];
    let hash = cloud.insert_files(&id("folder").text(), &files);
    let api = client(&cloud);
    let error = api
        .metadata(ItemRef::new(id("folder"), hash))
        .await
        .unwrap_err();
    assert_matches!(kind(&error), ValidationErrorKind::Json(_));
    let Error::Validation(shown) = &error else {
        panic!("{error:?}");
    };
    assert_eq!(shown.text(), Some("{ not json"));
}
