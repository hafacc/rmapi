//! tests of pages copied from one document's `.content` into another's through a client

use super::assert_sound;
use crate::ClientFiles as _;
use crate::OnConflict;
use crate::entities::{DocumentRef, ItemKind, ItemRef, PageId, Parent};
use crate::error::{CopyPagesError, PushError};
use crate::fake::{FakeCloud, client, id};
use crate::files::page::{DeviceModel, Page};
use crate::files::{CopyRefused, DocumentEditError, Metadata, PagePosition};
use crate::test_support::register;
use serde_json::{Value, json};

/// a notebook's `.content` listing `pages` in order, the first with a grid and the tag `kept`
fn notebook(pages: &[&str]) -> Value {
    let listed: Vec<Value> = pages
        .iter()
        .zip(b'a'..)
        .zip(2..)
        .map(|((page, letter), counter)| {
            let stamp = format!("1:{counter}");
            json!({
                "id": PageId::named(page),
                "idx": register(&stamp, &json!(format!("b{}", char::from(letter)))),
                "template": register(&stamp, &json!(if counter == 2 { "P Grid small" } else { "Blank" })),
            })
        })
        .collect();
    json!({
        "fileType": "notebook",
        "pageCount": pages.len(),
        "pageTags": [{"name": "kept", "pageId": PageId::named(pages[0]), "timestamp": 5}],
        "cPages": {
            "lastOpened": register("1:1", &json!(pages.first())),
            "original": register("0:0", &json!(-1)),
            "pages": listed,
            "uuids": [{"first": "495ba59f-c943-2b5c-b455-3682f6948906", "second": 1}],
        },
    })
}

/// a page with one layer named `name`
fn drawn(name: &str) -> Vec<u8> {
    let mut page = Page::blank(DeviceModel::Rm110);
    page.edit_as(crate::files::page::InstallId::named("tablet"))
        .unwrap()
        .add_layer(name)
        .unwrap();
    page.to_bytes()
}

/// put a document of `content` in the account, with a `.rm` file for each of `drawn`
fn insert_document(
    cloud: &FakeCloud,
    label: &str,
    content: &Value,
    drawn: &[(&str, Vec<u8>)],
) -> DocumentRef {
    let doc = id(label);
    let metadata = Metadata::new_item_at(label, Parent::Root, ItemKind::Document, 1_000);
    let mut files = vec![
        (format!("{doc}.metadata"), metadata.to_bytes()),
        (
            format!("{doc}.content"),
            serde_json::to_vec(content).unwrap(),
        ),
    ];
    for (page, bytes) in drawn {
        files.push((format!("{doc}/{}.rm", PageId::named(page)), bytes.clone()));
    }
    ItemRef::assume(doc, cloud.insert_files(doc.text().as_str(), &files))
}

#[tokio::test]
async fn copies_land_with_their_pages_in_one_root_write() {
    let cloud = FakeCloud::default();
    let api = client(&cloud);
    let ink = drawn("notes");
    let from = insert_document(
        &cloud,
        "source",
        &notebook(&["s0", "s1"]),
        &[("s0", ink.clone())],
    );
    let to = insert_document(&cloud, "target", &notebook(&["t0"]), &[]);
    let source = api.content(from).await.unwrap();
    let mut target = api.content(to).await.unwrap();
    let pages = [PageId::named("s0"), PageId::named("s1")];

    let mut copies = target
        .copy_pages_after(&source, &pages, PageId::named("t0"))
        .await
        .unwrap();
    let ids = copies.ids.to_vec();
    let before = cloud.traffic().root_writes;
    api.push_all((&mut target, &mut copies), OnConflict::Fail)
        .await
        .unwrap();
    assert_eq!(*copies.ids, ids);
    assert_eq!(copies.pages.len(), 1, "only a drawn page has a .rm file");
    assert_eq!(cloud.traffic().root_writes, before + 1);
    assert_sound(&cloud);

    let written = api.content(target.item()).await.unwrap();
    let order: Vec<PageId> = written.page_order().collect();
    assert_eq!(order, [PageId::named("t0"), ids[0], ids[1]]);
    let entry = |page| {
        written
            .page_list()
            .unwrap()
            .pages
            .iter()
            .find(|entry| entry.id == page)
            .cloned()
            .unwrap()
    };
    assert_eq!(entry(ids[0]).template.unwrap().value, "P Grid small");
    assert_eq!(entry(ids[1]).template.unwrap().value, "Blank");
    assert!(
        written
            .page_tags()
            .unwrap()
            .iter()
            .any(|tag| tag.page_id == ids[0] && tag.name == "kept")
    );
    let landed_ink = cloud
        .file(
            to.id().text().as_str(),
            &format!("{}/{}.rm", to.id(), ids[0]),
        )
        .unwrap();
    assert_eq!(landed_ink, ink);
    let unchanged = api.content(from).await.unwrap();
    assert_eq!(unchanged.page_order().collect::<Vec<_>>(), pages);
}

#[tokio::test]
async fn a_version_5_page_is_copied_with_its_layer_names() {
    let cloud = FakeCloud::default();
    let api = client(&cloud);
    let doc = id("old");
    let page = PageId::named("v0");
    let metadata = Metadata::new_item_at("old", Parent::Root, ItemKind::Document, 1_000);
    let mut old = format!("{:43}", "reMarkable .lines file, version=5").into_bytes();
    old.extend(0u32.to_le_bytes());
    let layers = br#"{"layers":[{"name":"Sketch"}],"kept":true}"#.to_vec();
    let files = vec![
        (format!("{doc}.metadata"), metadata.to_bytes()),
        (
            format!("{doc}.content"),
            serde_json::to_vec(&notebook(&["v0"])).unwrap(),
        ),
        (format!("{doc}/{page}.rm"), old.clone()),
        (format!("{doc}/{page}-metadata.json"), layers),
    ];
    let from = ItemRef::assume(doc, cloud.insert_files(doc.text().as_str(), &files));
    let to = insert_document(&cloud, "target", &notebook(&["t0"]), &[]);
    let source = api.content(from).await.unwrap();
    let mut target = api.content(to).await.unwrap();

    let mut copies = target
        .copy_pages(&source, [page], PagePosition::End)
        .await
        .unwrap();
    let new = copies.ids[0];
    let before = cloud.traffic().root_writes;
    let mut batch = api.batch();
    batch.add(&mut target).unwrap().add(&mut copies).unwrap();
    batch.push(OnConflict::Fail).await.unwrap();
    assert_eq!(copies.page_metadata.len(), 1);
    assert_eq!(cloud.traffic().root_writes, before + 1);
    assert_sound(&cloud);

    let item = to.id().text();
    let landed = |name: String| cloud.file(item.as_str(), &name).unwrap();
    assert_eq!(landed(format!("{}/{new}.rm", to.id())), old);
    let names: Value =
        serde_json::from_slice(&landed(format!("{}/{new}-metadata.json", to.id()))).unwrap();
    assert_eq!(names["layers"][0]["name"], "Sketch");
    assert_eq!(names["kept"], true);
}

#[tokio::test]
async fn a_cut_within_one_document_deletes_on_the_target() {
    let cloud = FakeCloud::default();
    let api = client(&cloud);
    let doc = insert_document(
        &cloud,
        "notes",
        &notebook(&["p0"]),
        &[("p0", drawn("notes"))],
    );
    let source = api.content(doc).await.unwrap();
    let mut target = api.content(doc).await.unwrap();
    let mut copies = target
        .copy_pages(&source, &[PageId::named("p0")], PagePosition::Start)
        .await
        .unwrap();
    // a cut within one document deletes on the target, as a batch takes one copy of a file
    target.delete_page(PageId::named("p0")).unwrap();
    api.push_all((&mut target, &mut copies), OnConflict::Merge)
        .await
        .unwrap();
    let written = api.content(target.item()).await.unwrap();
    assert_eq!(written.page_order().collect::<Vec<_>>(), [copies.ids[0]]);
}

#[tokio::test]
async fn a_copy_s_page_without_its_content_is_refused() {
    let cloud = FakeCloud::default();
    let api = client(&cloud);
    let doc = insert_document(
        &cloud,
        "notes",
        &notebook(&["p0"]),
        &[("p0", drawn("notes"))],
    );
    let source = api.content(doc).await.unwrap();
    let mut target = api.content(doc).await.unwrap();
    let copies = target
        .copy_pages(&source, &[PageId::named("p0")], PagePosition::End)
        .await
        .unwrap();
    let new = copies.ids[0];
    let mut pages = copies.pages;
    let refused = pages[0].push(OnConflict::Fail).await.unwrap_err();
    assert!(
        matches!(refused, PushError::PageNotFound { page, .. } if page == new),
        "{refused:?}"
    );
}

#[tokio::test]
async fn a_page_shown_from_the_pdf_or_a_missing_one_is_refused_and_changes_nothing() {
    let cloud = FakeCloud::default();
    let api = client(&cloud);
    let mut content = notebook(&["shown", "own"]);
    content["fileType"] = json!("pdf");
    content["cPages"]["pages"][0]["redir"] = register("1:2", &json!(0));
    let pdf = insert_document(&cloud, "paper", &content, &[]);
    let to = insert_document(&cloud, "target", &notebook(&["t0"]), &[]);
    let source = api.content(pdf).await.unwrap();
    let mut target = api.content(to).await.unwrap();

    let refused = target
        .copy_pages(
            &source,
            &[PageId::named("own"), PageId::named("shown")],
            PagePosition::End,
        )
        .await
        .err()
        .unwrap();
    assert!(
        matches!(
            refused,
            CopyPagesError::Refused(CopyRefused::FileBacked { id, page, index: 0 })
                if id == pdf.id() && page == Some(PageId::named("shown"))
        ),
        "{refused:?}"
    );
    let missing = target
        .copy_pages_after(&source, &[PageId::named("own")], PageId::named("gone"))
        .await
        .err()
        .unwrap();
    assert!(
        matches!(
            missing,
            CopyPagesError::Refused(CopyRefused::Target { id, error: DocumentEditError::PageNotFound(page) })
                if id == to.id() && page == PageId::named("gone")
        ),
        "{missing:?}"
    );
    assert!(!target.has_edits());
}

#[tokio::test]
async fn a_batch_refuses_every_copy_when_it_refuses_one() {
    let cloud = FakeCloud::default();
    let api = client(&cloud);
    let doc = insert_document(
        &cloud,
        "notes",
        &notebook(&["p0", "p1"]),
        &[("p0", drawn("first")), ("p1", drawn("second"))],
    );
    let source = api.content(doc).await.unwrap();
    let mut target = api.content(doc).await.unwrap();
    let mut copies = target
        .copy_pages(
            &source,
            [PageId::named("p0"), PageId::named("p1")],
            PagePosition::End,
        )
        .await
        .unwrap();
    let other = client(&cloud);
    let mut batch = other.batch();
    assert_eq!(
        batch.add(&mut copies).err(),
        Some(crate::AddError::OtherClient)
    );
    let mut own = other.content(doc).await.unwrap();
    batch.add(&mut own).unwrap();
    assert_eq!(format!("{batch:?}").matches("item:").count(), 1);
}

#[tokio::test]
async fn a_copy_of_many_pages_reads_a_bounded_number_at_once() {
    let cloud = FakeCloud::default();
    let env = crate::fake::TestEnv::wide(cloud.clone(), 7).with_max_batch(1_000);
    let api = crate::fake::from_session(env, crate::fake::given_session(), &crate::fake::options());
    let labels: Vec<String> = (0..300).map(|at| format!("s{at}")).collect();
    let pages: Vec<(&str, Vec<u8>)> = labels
        .iter()
        .map(|label| (label.as_str(), drawn(label)))
        .collect();
    let mut content = notebook(&["s0"]);
    let listed: Vec<PageId> = labels.iter().map(|label| PageId::named(label)).collect();
    let object = content.as_object_mut().unwrap();
    object.remove("cPages");
    object.insert("pages".to_owned(), json!(listed));
    let from = insert_document(&cloud, "source", &content, &pages);
    let to = insert_document(&cloud, "target", &notebook(&["t0"]), &[]);
    let source = api.content(from).await.unwrap();
    let mut target = api.content(to).await.unwrap();

    let before = cloud.calls().batches.len();
    let copies = target
        .copy_pages(&source, &listed, PagePosition::End)
        .await
        .unwrap();
    assert_eq!(copies.pages.len(), 300);
    let largest = cloud.calls().batches[before..].iter().copied().max();
    assert_eq!(largest, Some(crate::client::READ_CONCURRENCY));
}

#[tokio::test]
async fn a_content_pushed_without_its_copies_ink_is_refused_until_they_go_too() {
    let cloud = FakeCloud::default();
    let api = client(&cloud);
    let from = insert_document(
        &cloud,
        "source",
        &notebook(&["s0", "s1"]),
        &[("s0", drawn("first")), ("s1", drawn("second"))],
    );
    let to = insert_document(&cloud, "target", &notebook(&["t0"]), &[]);
    let source = api.content(from).await.unwrap();
    let mut target = api.content(to).await.unwrap();
    let pages = [PageId::named("s0"), PageId::named("s1")];
    let copies = target
        .copy_pages(&source, pages, PagePosition::End)
        .await
        .unwrap();
    let ids = copies.ids.to_vec();
    let mut inks = copies.pages;
    let writes = cloud.traffic().root_writes;

    let alone = target.push(OnConflict::Merge).await.unwrap_err();
    assert!(
        matches!(alone, PushError::CopyNotPushed { id, page } if id == to.id() && page == ids[0]),
        "{alone:?}"
    );
    let mut batch = api.batch();
    batch.add(&mut target).unwrap().add(&mut inks[0]).unwrap();
    let part = batch.push(OnConflict::Fail).await.unwrap_err();
    assert!(
        matches!(part, PushError::CopyNotPushed { page, .. } if page == ids[1]),
        "{part:?}"
    );
    assert_eq!(cloud.traffic().root_writes, writes);

    // a copy taken out again needs no ink
    target.delete_page(ids[1]).unwrap();
    api.push_all((&mut target, &mut inks[0]), OnConflict::Fail)
        .await
        .unwrap();
    target.set_last_opened_page(Some(0));
    target.push(OnConflict::Fail).await.unwrap();
    assert_sound(&cloud);
}

#[tokio::test]
async fn a_refused_place_is_found_before_a_page_is_read() {
    let cloud = FakeCloud::default();
    let api = client(&cloud);
    let from = insert_document(
        &cloud,
        "source",
        &notebook(&["s0"]),
        &[("s0", drawn("notes"))],
    );
    let to = insert_document(&cloud, "target", &notebook(&["t0"]), &[]);
    let source = api.content(from).await.unwrap();
    let mut target = api.content(to).await.unwrap();
    let before = cloud.calls().batches.len();
    let refused = target
        .copy_pages_after(&source, [PageId::named("s0")], PageId::named("gone"))
        .await;
    assert!(refused.is_err());
    assert_eq!(cloud.calls().batches.len(), before);
}
