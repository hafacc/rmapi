//! tests that a failed push or pull of held files leaves each file exactly as it was

use super::{assert_sound, client, document_with_a_page, named_client};
use crate::ClientFiles as _;
use crate::entities::{BodyKind, Destination, DocumentBody, DocumentKind, ItemRef, PageId};
use crate::error::{Error, FileMergeError, PageCountError, PullError, PushError};
use crate::fake::FakeCloud;
use crate::files::page::DeviceModel;
use crate::files::{ContentEditError, FileName, FileRole};
use crate::kind::Kind;
use crate::{DocumentOptions, OnConflict};
use bytes::Bytes;

/// the item and the whole of a file as held, with when and from which bytes it was read
///
/// A `.content`'s count of page ids drawn is left out, since a copy draws its seed from it,
/// and so is a copy with no edits made in it.
fn state<K: Kind>(item: ItemRef<K>, file: &impl serde::Serialize) -> (ItemRef, serde_json::Value) {
    let mut value = serde_json::to_value(file).unwrap();
    if let Some(object) = value.as_object_mut() {
        object.remove("page_ids");
    }
    let recorded = if value.get("file").is_some() {
        &mut value["file"]
    } else {
        &mut value
    };
    if recorded
        .get("edits")
        .and_then(serde_json::Value::as_array)
        .is_some_and(Vec::is_empty)
    {
        recorded["edited"] = serde_json::Value::Null;
    }
    (item.untyped(), value)
}

/// the bytes of a version 5 page, which a version 6 page cannot be merged with
fn legacy_page() -> Vec<u8> {
    let mut bytes = format!("{:43}", "reMarkable .lines file, version=5").into_bytes();
    bytes.extend(0u32.to_le_bytes());
    bytes
}

/// write `bytes` as page `page` of `document`, as another device would
fn put_page_file(
    cloud: &FakeCloud,
    document: ItemRef<crate::kind::Document>,
    page: PageId,
    bytes: Vec<u8>,
) {
    let name = FileName::Page(page).display(document.id()).to_string();
    cloud.put_file(&document.id().text(), &name, bytes, 5_000);
}

#[tokio::test]
async fn a_push_or_pull_of_an_item_gone_from_the_account_is_not_found() {
    let cloud = FakeCloud::default();
    let api = client(&cloud);
    let folder = api.create_folder("shelf", Destination::Root).await.unwrap();
    let mut content = api.content(folder).await.unwrap();
    content.add_tag("ours");
    let mut metadata = api.metadata(folder).await.unwrap();
    metadata.set_starred(true);
    let before = (
        state(content.item(), &*content),
        state(metadata.item(), &*metadata),
    );
    api.purge(folder).await.unwrap();

    let gone = |error: PushError<_>| matches!(error, PushError::NotFound(id) if id == folder.id());
    let pull_gone =
        |error: PullError<_>| matches!(error, PullError::NotFound(id) if id == folder.id());
    assert!(gone(
        content.push(OnConflict::Merge).await.unwrap_err().retyped()
    ));
    assert!(pull_gone(metadata.pull().await.unwrap_err()));
    let mut batch = api.batch();
    batch.add(&mut content).unwrap().add(&mut metadata).unwrap();
    assert!(gone(batch.push(OnConflict::Merge).await.unwrap_err()));
    let mut batch = api.batch();
    batch.add(&mut content).unwrap().add(&mut metadata).unwrap();
    assert!(pull_gone(batch.pull().await.unwrap_err()));
    let after = (
        state(content.item(), &*content),
        state(metadata.item(), &*metadata),
    );
    assert_eq!(after, before);
}

#[tokio::test]
async fn a_merge_that_fails_leaves_every_file_of_the_push_as_it_was() {
    let cloud = FakeCloud::default();
    let api = client(&cloud);
    let (document, id) = document_with_a_page(&api).await;
    let mut content = api.content(document).await.unwrap();
    content.add_tag("ours");
    let mut page = api.blank_page(document, id, DeviceModel::Rm110).unwrap();
    page.edit().unwrap().add_layer("notes").unwrap();
    let before = (
        state(content.item(), &*content),
        page.item(),
        page.to_bytes(),
        page.version(),
    );
    put_page_file(&cloud, document, id, legacy_page());

    let mut batch = api.batch();
    batch.add(&mut content).unwrap().add(&mut page).unwrap();
    let error = batch.push(OnConflict::Merge).await.unwrap_err();
    assert!(
        matches!(error, PushError::Merge(FileMergeError::Page(_))),
        "{error:?}"
    );
    let after = (
        state(content.item(), &*content),
        page.item(),
        page.to_bytes(),
        page.version(),
    );
    assert_eq!(after, before);
}

#[tokio::test]
async fn a_pull_whose_second_file_fails_to_merge_leaves_the_first_unmerged() {
    let cloud = FakeCloud::default();
    let api = client(&cloud);
    let other = named_client(&cloud, 1_000, "tablet", "elsewhere");
    let (document, id) = document_with_a_page(&api).await;
    let mut content = api.content(document).await.unwrap();
    content.add_tag("ours");
    let mut page = api.blank_page(document, id, DeviceModel::Rm110).unwrap();
    page.edit().unwrap().add_layer("notes").unwrap();
    let mut theirs = other.content(document).await.unwrap();
    theirs.add_tag("theirs");
    theirs.push(OnConflict::Fail).await.unwrap();
    put_page_file(&cloud, document, id, legacy_page());
    let before = (state(content.item(), &*content), page.to_bytes());

    let mut batch = api.batch();
    batch.add(&mut content).unwrap().add(&mut page).unwrap();
    let error = batch.pull().await.unwrap_err();
    assert!(matches!(error, PullError::Merge(_)), "{error:?}");
    assert_eq!((state(content.item(), &*content), page.to_bytes()), before);
    assert_eq!(page.item(), document);
}

#[tokio::test]
async fn a_pull_whose_read_fails_leaves_the_file() {
    let cloud = FakeCloud::default();
    let api = client(&cloud);
    let folder = api.create_folder("shelf", Destination::Root).await.unwrap();
    let mut metadata = api.metadata(folder).await.unwrap();
    metadata.set_starred(true);
    api.rename(folder, "theirs").await.unwrap();
    let before = state(metadata.item(), &*metadata);

    cloud.fail_requests(1);
    let error = metadata.pull().await.unwrap_err();
    assert!(
        matches!(error, PullError::Account(Error::Transport(_))),
        "{error:?}"
    );
    assert_eq!(state(metadata.item(), &*metadata), before);
}

#[tokio::test]
async fn a_push_whose_read_fails_partway_leaves_the_file_and_the_next_writes_once() {
    let cloud = FakeCloud::default();
    let api = client(&cloud);
    let other = named_client(&cloud, 1_000, "tablet", "elsewhere");
    let folder = api.create_folder("shelf", Destination::Root).await.unwrap();
    let mut content = api.content(folder).await.unwrap();
    content.add_tag("ours");
    let before = state(content.item(), &*content);
    // a rename elsewhere, so the push reads the item's new index after the root
    let renamed = other.rename(folder, "theirs").await.unwrap();
    cloud.refuse_reads_of(renamed.hash());

    let error = content.push(OnConflict::Fail).await.unwrap_err();
    assert_eq!(error.status(), Some(503), "{error:?}");
    assert_eq!(state(content.item(), &*content), before);

    cloud.allow_reads_of(renamed.hash());
    let writes = cloud.traffic().root_writes;
    let written = content.push(OnConflict::Fail).await.unwrap();
    assert_eq!(cloud.traffic().root_writes, writes + 1);
    assert_sound(&cloud);
    let read = api.content(written).await.unwrap();
    let tags: Vec<&str> = read
        .tags()
        .into_iter()
        .flat_map(crate::files::Tags::names)
        .collect();
    assert_eq!(tags, ["ours"]);
}

#[tokio::test]
async fn a_push_whose_root_write_answer_is_lost_leaves_the_file_and_is_not_written_again() {
    let cloud = FakeCloud::default();
    let api = client(&cloud);
    let folder = api.create_folder("shelf", Destination::Root).await.unwrap();
    let mut content = api.content(folder).await.unwrap();
    content.add_tag("ours");
    let before = state(content.item(), &*content);

    cloud.lose_root_write_answers(1);
    let error = content.push(OnConflict::Fail).await.unwrap_err();
    assert!(error.is_offline(), "{error:?}");
    assert_eq!(state(content.item(), &*content), before);

    // the account holds the write the answer was lost for, which the edits merge onto
    let writes = cloud.traffic().root_writes;
    let written = content.push(OnConflict::Merge).await.unwrap();
    assert_eq!(cloud.traffic().root_writes, writes);
    assert!(!content.has_edits());
    assert_sound(&cloud);
    let read = api.content(written).await.unwrap();
    let tags: Vec<&str> = read
        .tags()
        .into_iter()
        .flat_map(crate::files::Tags::names)
        .collect();
    assert_eq!(tags, ["ours"]);
}

/// a document `name` of the type `kind` holding the bodies `bodies`, written as another
/// device would
fn insert_document(
    cloud: &FakeCloud,
    name: &str,
    kind: DocumentKind,
    bodies: &[BodyKind],
) -> ItemRef<crate::kind::Document> {
    let item = crate::fake::id(name);
    let metadata = crate::files::Metadata::new_item_at(
        name,
        crate::entities::Parent::Root,
        crate::entities::ItemKind::Document,
        1_000,
    );
    let content = crate::files::DocumentContent::from_fields(crate::files::DocumentFields {
        file_type: kind,
        ..crate::fake::pdf_fields(8)
    });
    let mut files = vec![
        (format!("{item}.metadata"), metadata.to_bytes()),
        (format!("{item}.content"), content.to_bytes()),
    ];
    for body in bodies {
        let name = FileName::from(FileRole::Body(*body));
        files.push((name.display(item).to_string(), b"body".to_vec()));
    }
    let hash = cloud.insert_files(item.text().as_str(), &files);
    ItemRef::assume(item, hash)
}

#[tokio::test]
async fn a_page_count_is_refused_for_an_epub_with_a_pdf_a_notebook_and_a_page_list() {
    let cloud = FakeCloud::default();
    let api = client(&cloud);
    let rendered = insert_document(
        &cloud,
        "rendered",
        DocumentKind::Epub,
        &[BodyKind::Epub, BodyKind::Pdf],
    );
    let notes = insert_document(&cloud, "notes", DocumentKind::Notebook, &[]);
    let paged = api
        .create_document(
            "paged",
            DocumentBody::Given {
                body: &Bytes::from_static(b"epub"),
                kind: BodyKind::Epub,
            },
            Destination::Root,
            &DocumentOptions::default(),
        )
        .await
        .unwrap();
    cloud.edit_content(&paged.id().text(), |content| {
        content["cPages"] = serde_json::json!({
            "lastOpened": {"timestamp": "1:1", "value": "p"},
            "original": {"timestamp": "0:0", "value": -1},
            "pages": [{
                "id": "11111111-1111-4111-8111-111111111111",
                "idx": {"timestamp": "1:2", "value": "ba"},
            }],
        });
    });
    let paged = crate::DocumentRef::assume_of(
        api.root_index()
            .await
            .unwrap()
            .get(paged.id())
            .unwrap()
            .item(),
    );

    for (document, refusal) in [
        (rendered, ContentEditError::HasPdf),
        (notes, ContentEditError::NotEpub),
        (paged, ContentEditError::HasPageList),
    ] {
        let mut content = api.content(document).await.unwrap();
        let before = state(content.item(), &*content);
        let refused = content.set_page_count(3).await.map(|_| ());
        assert!(
            matches!(&refused, Err(PageCountError::Edit(error)) if *error == refusal),
            "{refused:?}"
        );
        assert!(!content.has_edits());
        assert_eq!(state(content.item(), &*content), before);
    }
}

#[tokio::test]
async fn a_page_push_refused_for_a_newer_copy_leaves_the_page_as_it_was() {
    let cloud = FakeCloud::default();
    let api = named_client(&cloud, 7, "laptop", "notes");
    let other = named_client(&cloud, 8, "phone", "notes");
    let (document, id) = document_with_a_page(&api).await;
    let mut page = api.blank_page(document, id, DeviceModel::Rm110).unwrap();
    page.edit().unwrap().add_layer("ours").unwrap();
    let before = (page.item(), page.to_bytes(), page.version());
    let mut theirs = other.blank_page(document, id, DeviceModel::Rm110).unwrap();
    theirs.edit().unwrap().add_layer("theirs").unwrap();
    let current = theirs.push(OnConflict::Fail).await.unwrap();

    let error = page.push(OnConflict::Fail).await.unwrap_err();
    assert!(
        matches!(error, PushError::HashChanged { current: changed } if changed == current),
        "{error:?}"
    );
    assert_eq!((page.item(), page.to_bytes(), page.version()), before);
}
