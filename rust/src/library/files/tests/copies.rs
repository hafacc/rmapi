//! tests of pages copied from one document into another

use super::pages::seed;
use crate::entities::{FileHash, ItemId, ItemKind, PageId, Parent};
use crate::fake::{FakeCloud, TestEnv, Unreachable, id};
use crate::files::edit::PageSlot;
use crate::files::page::{DeviceModel, Page};
use crate::files::{
    Content, ContentEditError, CopyRefused, DocumentEditError, Metadata, PagePosition,
};
use crate::library::Handles as _;
use crate::library::tests::{
    account_content, account_json, assert_sound, compacted_now, library, reopen, save_now,
    saved_now, synced, this_install,
};
use crate::library::{
    ConflictReason, CopyPagesError, DocumentPage, EditableFile, FileConflict, Library,
    LibraryOptions, SyncOptions,
};
use crate::platform::{MemoryStore, Platform as _, SavedState, Store};
use crate::poison::lock;
use crate::test_support::{insert_notebook, notebook, register};
use futures_util::future::{Either, select};
use serde_json::{Value, json};
use std::collections::HashSet;
use std::pin::pin;

/// put a document of `content` in the account, with a `.rm` file for each of `drawn`
fn insert_document(
    cloud: &FakeCloud,
    label: &str,
    content: &Value,
    drawn: &[(&str, &[u8])],
) -> ItemId {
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
        let page = PageId::named(page);
        files.push((format!("{doc}/{page}.rm"), bytes.to_vec()));
    }
    cloud.insert_files(doc.text().as_str(), &files);
    doc
}

/// a notebook of `pages` whose first page has a grid, a scroll, a key this crate does not
/// name, and the tag `kept`
fn styled_notebook(pages: &[&str]) -> Value {
    let mut content = notebook(pages);
    let first = &mut content["cPages"]["pages"][0];
    first["template"] = register("1:2", &json!("P Grid small"));
    first["verticalScroll"] = register("1:2", &json!(2400));
    first["zoomed"] = register("1:2", &json!(true));
    content["pageTags"] = json!([
        {"name": "kept", "pageId": PageId::named(pages[0]), "timestamp": 5},
    ]);
    content
}

/// a page with one layer named `name`
fn drawn(name: &str) -> Vec<u8> {
    let mut page = Page::blank(DeviceModel::Rm110);
    page.edit_as(this_install())
        .unwrap()
        .add_layer(name)
        .unwrap();
    page.to_bytes()
}

/// the ids of a document's pages in the account, in order
fn account_pages(cloud: &FakeCloud, doc: &ItemId) -> Vec<PageId> {
    account_content(cloud, doc)
        .as_document()
        .unwrap()
        .page_order()
        .collect()
}

/// the `cPages` entry of `page` in the account's `.content` of `doc`
fn account_entry(cloud: &FakeCloud, doc: &ItemId, page: PageId) -> Value {
    let content = account_json(cloud, doc);
    content["cPages"]["pages"]
        .as_array()
        .unwrap()
        .iter()
        .find(|entry| entry["id"] == json!(page))
        .cloned()
        .unwrap()
}

#[tokio::test]
async fn a_copied_page_lands_with_its_ink_settings_and_tags_in_one_root_write() {
    let cloud = FakeCloud::default();
    let ink = seed();
    let source = insert_document(
        &cloud,
        "source",
        &styled_notebook(&["s0", "s1"]),
        &[("s0", &ink)],
    );
    let target = insert_notebook(&cloud, "target", &[("t0", None)]);
    let library = library(&cloud);
    synced(&library).await;
    let from = library.document(source).unwrap();
    let to = library.document(target).unwrap();
    let pages: Vec<_> = from.pages().await.unwrap().collect();

    let copies: Vec<_> = to
        .copy_pages(&pages, PagePosition::End)
        .await
        .unwrap()
        .collect();
    let ids: Vec<PageId> = copies.iter().map(DocumentPage::listed_id).collect();
    assert_eq!(copies.len(), 2);
    assert!(!ids.contains(&PageId::named("s0")) && !ids.contains(&PageId::named("s1")));
    let shown: Vec<_> = library
        .document(target)
        .unwrap()
        .pages()
        .await
        .unwrap()
        .filter_map(|page| page.id())
        .collect();
    assert_eq!(shown, [PageId::named("t0"), ids[0], ids[1]]);
    assert_eq!(copies[0].tags().collect::<Vec<_>>(), ["kept"]);
    let read = copies[0].read().await.unwrap().unwrap();
    assert_eq!(read.to_bytes(), ink);
    assert!(copies[1].read().await.unwrap().is_none());

    let before = cloud.traffic().root_writes;
    synced(&library).await;
    assert_eq!(cloud.traffic().root_writes, before + 1);
    assert_sound(&cloud);
    assert_eq!(
        account_pages(&cloud, &target),
        [PageId::named("t0"), ids[0], ids[1]]
    );
    let landed_ink = cloud
        .file(target.text().as_str(), &format!("{target}/{}.rm", ids[0]))
        .unwrap();
    assert_eq!(landed_ink, ink);
    let entry = account_entry(&cloud, &target, ids[0]);
    assert_eq!(entry["template"]["value"], json!("P Grid small"));
    assert_eq!(entry["verticalScroll"]["value"], json!(2400));
    assert_eq!(entry["zoomed"]["value"], json!(true));
    assert_eq!(entry["zoomed"]["timestamp"], entry["idx"]["timestamp"]);
    let tags = account_content(&cloud, &target);
    let tags = tags.as_document().unwrap().page_tags().unwrap();
    assert!(
        tags.iter()
            .any(|tag| tag.page_id == ids[0] && tag.name == "kept")
    );
    assert_eq!(
        account_entry(&cloud, &target, ids[1])["template"]["value"],
        json!("Blank")
    );
    assert_eq!(
        account_pages(&cloud, &source),
        [PageId::named("s0"), PageId::named("s1")],
        "the source is left as it was"
    );
}

#[tokio::test]
async fn pages_copied_after_a_page_keep_their_order_and_a_cut_deletes_the_source() {
    let cloud = FakeCloud::default();
    let ink = seed();
    let doc = insert_notebook(
        &cloud,
        "notes",
        &[("p0", Some(ink.clone())), ("p1", None), ("p2", None)],
    );
    let library = library(&cloud);
    synced(&library).await;
    let document = library.document(doc).unwrap();
    let pages: Vec<_> = document.pages().await.unwrap().collect();
    let moved = [pages[2].clone(), pages[0].clone()];

    let copies: Vec<_> = pages[0]
        .copy_pages_after(&moved)
        .await
        .unwrap()
        .map(|page| page.listed_id())
        .collect();
    for page in &moved {
        page.delete().await.unwrap();
    }
    synced(&library).await;
    assert_eq!(
        account_pages(&cloud, &doc),
        [copies[0], copies[1], PageId::named("p1")]
    );
    let landed_ink = cloud
        .file(doc.text().as_str(), &format!("{doc}/{}.rm", copies[1]))
        .unwrap();
    assert_eq!(landed_ink, ink);
}

#[tokio::test]
async fn a_page_of_a_pdf_is_refused_and_nothing_is_copied() {
    let cloud = FakeCloud::default();
    let mut content = notebook(&["shown", "own"]);
    content["fileType"] = json!("pdf");
    content["cPages"]["pages"][0]["redir"] = register("1:2", &json!(0));
    let pdf = insert_document(&cloud, "paper", &content, &[]);
    let target = insert_notebook(&cloud, "target", &[("t0", None)]);
    let library = library(&cloud);
    synced(&library).await;
    let from: Vec<_> = library
        .document(pdf)
        .unwrap()
        .pages()
        .await
        .unwrap()
        .collect();
    let to = library.document(target).unwrap();

    let refused = to
        .copy_pages(&from, PagePosition::Start)
        .await
        .err()
        .unwrap();
    assert!(
        matches!(
            refused,
            CopyPagesError::Refused(CopyRefused::FileBacked { id, page, index: 0 })
                if id == pdf && page == Some(PageId::named("shown"))
        ),
        "{refused:?}"
    );
    assert_eq!(library.document(target).unwrap().page_count(), 1);
    let own = to
        .copy_pages(&from[1..], PagePosition::Start)
        .await
        .unwrap();
    assert_eq!(own.len(), 1);
}

#[tokio::test]
async fn a_page_of_a_pdf_never_laid_out_is_refused_as_any_page_of_its_file() {
    let cloud = FakeCloud::default();
    let pdf = id("paper");
    cloud.insert_document(pdf.text().as_str(), "paper", b"pdf");
    let target = insert_notebook(&cloud, "target", &[("t0", None)]);
    let library = library(&cloud);
    synced(&library).await;
    let paper = library.document(pdf).unwrap();
    let unlisted: Vec<_> = paper.pages().await.unwrap().collect();
    assert_eq!(unlisted[0].id(), None);
    let to = library.document(target).unwrap();
    let own: Vec<_> = to.pages().await.unwrap().collect();

    let at_end = to
        .copy_pages(&unlisted, PagePosition::End)
        .await
        .err()
        .unwrap();
    let after = own[0].copy_pages_after(&unlisted).await.err().unwrap();
    for refused in [at_end, after] {
        assert!(
            matches!(
                refused,
                CopyPagesError::Refused(CopyRefused::FileBacked { id, page: None, index: 0 })
                    if id == pdf
            ),
            "{refused:?}"
        );
    }
    assert_eq!(library.document(target).unwrap().page_count(), 1);

    let no_ids = unlisted[0].copy_pages_after(&own).await.err().unwrap();
    assert!(
        matches!(
            no_ids,
            CopyPagesError::Refused(CopyRefused::Target {
                id,
                error: DocumentEditError::PageList(ContentEditError::NoPageList)
            }) if id == pdf
        ),
        "{no_ids:?}"
    );
    assert_eq!(library.unsent(), 0);
}

#[tokio::test]
async fn copying_no_pages_logs_no_edit() {
    let cloud = FakeCloud::default();
    let doc = insert_notebook(&cloud, "notes", &[("p0", None)]);
    let library = library(&cloud);
    synced(&library).await;
    let document = library.document(doc).unwrap();
    let pages: Vec<_> = document.pages().await.unwrap().collect();

    let none: [DocumentPage<&Library<_>>; 0] = [];
    let copies = document.copy_pages(&none, PagePosition::End).await.unwrap();
    assert_eq!(copies.len(), 0);
    let after = pages[0].copy_pages_after(&none).await.unwrap();
    assert_eq!(after.len(), 0);
    assert_eq!(library.unsent(), 0);
}

#[tokio::test]
async fn a_copy_after_a_page_the_target_lacks_is_refused() {
    let cloud = FakeCloud::default();
    let doc = insert_notebook(&cloud, "notes", &[("p0", None), ("p1", None)]);
    let library = library(&cloud);
    synced(&library).await;
    let document = library.document(doc).unwrap();
    let pages: Vec<_> = document.pages().await.unwrap().collect();
    pages[1].delete().await.unwrap();

    let refused = pages[1].copy_pages_after(&pages[..1]).await.err().unwrap();
    assert!(
        matches!(
            refused,
            CopyPagesError::Refused(CopyRefused::Target { id, error: DocumentEditError::PageNotFound(page) })
                if id == doc && page == PageId::named("p1")
        ),
        "{refused:?}"
    );
    let gone = document
        .copy_pages(&pages[1..], PagePosition::End)
        .await
        .err()
        .unwrap();
    assert!(
        matches!(
            gone,
            CopyPagesError::Refused(CopyRefused::PageNotFound { id, page })
                if id == doc && page == PageId::named("p1")
        ),
        "{gone:?}"
    );
}

#[tokio::test]
async fn a_copy_survives_a_restart_from_the_log_or_a_snapshot() {
    let cloud = FakeCloud::default();
    let ink = seed();
    let source = insert_notebook(&cloud, "source", &[("s0", Some(ink.clone()))]);
    let target = insert_notebook(&cloud, "target", &[("t0", None)]);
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
    save_now(&library);
    let from: Vec<_> = library
        .document(source)
        .unwrap()
        .pages()
        .await
        .unwrap()
        .collect();
    let first = library
        .document(target)
        .unwrap()
        .copy_pages(&from, PagePosition::Start)
        .await
        .unwrap()
        .next()
        .unwrap()
        .listed_id();
    saved_state = saved_now(&library);
    drop(library);

    let reopened = reopen(
        &cloud,
        &blobs,
        &saved_state,
        &LibraryOptions::default(),
        this_install(),
    );
    let shown = reopened
        .document(target)
        .unwrap()
        .page(first)
        .await
        .unwrap()
        .unwrap();
    assert_eq!(shown.read().await.unwrap().unwrap().to_bytes(), ink);
    let from: Vec<_> = reopened
        .document(source)
        .unwrap()
        .pages()
        .await
        .unwrap()
        .collect();
    let second = reopened
        .document(target)
        .unwrap()
        .copy_pages(&from, PagePosition::End)
        .await
        .unwrap()
        .next()
        .unwrap()
        .listed_id();
    saved_state = compacted_now(&reopened);
    drop(reopened);

    let compacted = reopen(
        &cloud,
        &blobs,
        &saved_state,
        &LibraryOptions::default(),
        this_install(),
    );
    synced(&compacted).await;
    assert_sound(&cloud);
    assert_eq!(
        account_pages(&cloud, &target),
        [first, PageId::named("t0"), second]
    );
    for page in [first, second] {
        let landed_ink = cloud
            .file(target.text().as_str(), &format!("{target}/{page}.rm"))
            .unwrap();
        assert_eq!(landed_ink, ink);
    }
    let content = account_content(&cloud, &target);
    assert!(matches!(content, Content::Document(_)));
}

#[tokio::test]
async fn a_copy_takes_the_edits_not_yet_sent_and_lands_in_another_library() {
    let cloud = FakeCloud::default();
    let doc = insert_notebook(&cloud, "notes", &[("p0", Some(seed()))]);
    let library = library(&cloud);
    synced(&library).await;
    let document = library.document(doc).unwrap();
    let page = document.pages().await.unwrap().next().unwrap();
    let mut open = page.open(DeviceModel::Rm110).await.unwrap();
    open.edit().unwrap().add_layer("added").unwrap();
    open.close().await.unwrap();
    let edited = page.read().await.unwrap().unwrap().to_bytes();

    let copy = document
        .copy_pages(std::slice::from_ref(&page), PagePosition::End)
        .await
        .unwrap()
        .next()
        .unwrap();
    assert_eq!(copy.read().await.unwrap().unwrap().to_bytes(), edited);
    synced(&library).await;
    let other = crate::library::tests::library(&cloud);
    synced(&other).await;
    let landed = other
        .document(doc)
        .unwrap()
        .page(copy.listed_id())
        .await
        .unwrap()
        .unwrap();
    let layers = landed.read().await.unwrap().unwrap();
    assert!(layers.layers().any(|layer| layer.name() == "added"));
}

#[tokio::test]
async fn a_page_of_an_old_version_is_refused_and_nothing_is_logged() {
    let cloud = FakeCloud::default();
    let mut old = format!("{:43}", "reMarkable .lines file, version=5").into_bytes();
    old.extend(0u32.to_le_bytes());
    let source = insert_notebook(&cloud, "source", &[("s0", Some(old))]);
    let target = insert_notebook(&cloud, "target", &[("t0", None)]);
    let library = library(&cloud);
    synced(&library).await;
    let from: Vec<_> = library
        .document(source)
        .unwrap()
        .pages()
        .await
        .unwrap()
        .collect();

    let refused = library
        .document(target)
        .unwrap()
        .copy_pages(&from, PagePosition::End)
        .await
        .err()
        .unwrap();
    assert!(
        matches!(
            refused,
            CopyPagesError::NotVersion6 { id, page } if id == source && page == PageId::named("s0")
        ),
        "{refused:?}"
    );
    assert_eq!(library.unsent(), 0);
    assert_eq!(library.document(target).unwrap().page_count(), 1);
}

/// a notebook the tablet never laid out, whose page ids are a `pages` list
fn listed_notebook(pages: &[&str]) -> Value {
    let mut content = notebook(&[]);
    let object = content.as_object_mut().unwrap();
    object.remove("cPages");
    let ids: Vec<PageId> = pages.iter().map(|page| PageId::named(page)).collect();
    object.insert("pages".to_owned(), json!(ids));
    object.insert("pageCount".to_owned(), json!(pages.len()));
    content
}

#[tokio::test]
async fn a_copy_after_a_page_another_device_dropped_from_a_pages_list_is_kept_back() {
    let cloud = FakeCloud::default();
    let source = insert_notebook(&cloud, "source", &[("s0", Some(seed()))]);
    let target = insert_document(&cloud, "target", &listed_notebook(&["t0", "t1"]), &[]);
    let library = library(&cloud);
    synced(&library).await;
    let from: Vec<_> = library
        .document(source)
        .unwrap()
        .pages()
        .await
        .unwrap()
        .collect();
    let anchor = library
        .document(target)
        .unwrap()
        .page(PageId::named("t1"))
        .await
        .unwrap()
        .unwrap();
    let copy = anchor
        .copy_pages_after(&from)
        .await
        .unwrap()
        .next()
        .unwrap()
        .listed_id();
    cloud.edit_content(target.text().as_str(), |content| {
        content["pages"] = json!([PageId::named("t0")]);
        content["pageCount"] = json!(1);
    });

    let outcome = synced(&library).await;
    assert_sound(&cloud);
    assert_eq!(
        account_json(&cloud, &target)["pages"],
        json!([PageId::named("t0")])
    );
    assert_eq!(
        cloud.file(target.text().as_str(), &format!("{target}/{copy}.rm")),
        None,
        "the copy's page is not sent without a .content that lists it"
    );
    let conflicts = outcome.report().conflicts();
    assert!(
        conflicts.iter().any(|conflict| conflict.id() == target
            && conflict.file() == EditableFile::Page(copy)
            && *conflict.reason() == ConflictReason::PageDeleted),
        "{conflicts:?}"
    );
}

#[tokio::test]
async fn a_copy_deleted_before_the_sync_leaves_no_file_and_no_conflict() {
    let cloud = FakeCloud::default();
    let source = insert_notebook(&cloud, "source", &[("s0", Some(seed()))]);
    let target = insert_notebook(&cloud, "target", &[("t0", None)]);
    let library = library(&cloud);
    synced(&library).await;
    let from = pages_of(&library, source).await;
    let copy = library
        .document(target)
        .unwrap()
        .copy_pages(&from, PagePosition::End)
        .await
        .unwrap()
        .next()
        .unwrap();
    let page = copy.listed_id();
    copy.delete().await.unwrap();

    let outcome = synced(&library).await;
    assert_eq!(outcome.report().conflicts(), []);
    assert_eq!(library.conflicts().len(), 0);
    assert_eq!(library.unsent(), 0);
    assert_eq!(account_pages(&cloud, &target), [PageId::named("t0")]);
    assert_eq!(
        cloud.file(target.text().as_str(), &format!("{target}/{page}.rm")),
        None
    );
}

#[tokio::test]
async fn a_copy_is_kept_back_with_a_content_that_is_kept_back() {
    let cloud = FakeCloud::default();
    let ink = seed();
    let source = insert_notebook(&cloud, "source", &[("s0", Some(ink.clone()))]);
    let target = insert_notebook(&cloud, "target", &[("t0", None)]);
    let blobs = MemoryStore::new();
    let library = reopen(
        &cloud,
        &blobs,
        &SavedState::default(),
        &LibraryOptions::default(),
        this_install(),
    );
    synced(&library).await;
    let from = pages_of(&library, source).await;
    let copy = library
        .document(target)
        .unwrap()
        .copy_pages(&from, PagePosition::End)
        .await
        .unwrap()
        .next()
        .unwrap()
        .listed_id();
    // the store loses the copy the `.content` edits build on
    blobs.retain(&[FileHash::of(&ink)].into()).await.unwrap();

    let outcome = synced(&library).await;
    let kept: Vec<_> = outcome
        .report()
        .conflicts()
        .iter()
        .map(FileConflict::file)
        .collect();
    assert_eq!(kept.len(), 2, "{kept:?}");
    assert!(kept.contains(&EditableFile::Content) && kept.contains(&EditableFile::Page(copy)));
    assert_eq!(account_pages(&cloud, &target), [PageId::named("t0")]);
    assert_eq!(
        cloud.file(target.text().as_str(), &format!("{target}/{copy}.rm")),
        None,
        "no page is sent that no .content lists"
    );
}

#[tokio::test]
async fn a_copy_merged_into_a_new_content_is_kept_back_with_it_too() {
    let cloud = FakeCloud::default();
    let ink = seed();
    let source = insert_notebook(&cloud, "source", &[("s0", Some(ink.clone()))]);
    let target = insert_notebook(&cloud, "target", &[("t0", None)]);
    let blobs = MemoryStore::new();
    let library = reopen(
        &cloud,
        &blobs,
        &SavedState::default(),
        &LibraryOptions::default(),
        this_install(),
    );
    synced(&library).await;
    let from = pages_of(&library, source).await;
    let copy = library
        .document(target)
        .unwrap()
        .copy_pages(&from, PagePosition::End)
        .await
        .unwrap()
        .next()
        .unwrap()
        .listed_id();
    // a sync that reads another device's change and fails to write, then an edit onto it
    cloud.edit_content(target.text().as_str(), |content| {
        content["coverPageNumber"] = json!(0);
    });
    cloud.refuse_races_with(400, "no");
    cloud.steal_races(1);
    library.sync(&SyncOptions::default()).await.unwrap_err();
    library.add_tag(target, "later").await.unwrap();
    // the store loses the copy the `.content` edits build on
    blobs.retain(&[FileHash::of(&ink)].into()).await.unwrap();

    let outcome = synced(&library).await;
    let kept: Vec<_> = outcome
        .report()
        .conflicts()
        .iter()
        .map(FileConflict::file)
        .collect();
    assert!(kept.contains(&EditableFile::Content), "{kept:?}");
    assert_eq!(account_pages(&cloud, &target), [PageId::named("t0")]);
    assert_eq!(
        cloud.file(target.text().as_str(), &format!("{target}/{copy}.rm")),
        None,
        "no page is sent that no .content lists"
    );
    assert!(kept.contains(&EditableFile::Page(copy)), "{kept:?}");
}

/// a library with a page of ink copied into a target document, over the store `blobs`
async fn with_a_copy<'blobs>(
    cloud: &FakeCloud,
    blobs: &'blobs MemoryStore<Unreachable>,
) -> (
    Library<TestEnv<&'blobs MemoryStore<Unreachable>>>,
    ItemId,
    PageId,
) {
    let source = insert_notebook(cloud, "source", &[("s0", Some(seed()))]);
    let target = insert_notebook(cloud, "target", &[("t0", None)]);
    let library = reopen(
        cloud,
        blobs,
        &SavedState::default(),
        &LibraryOptions::default(),
        this_install(),
    );
    synced(&library).await;
    let from = pages_of(&library, source).await;
    let copy = library
        .document(target)
        .unwrap()
        .copy_pages(&from, PagePosition::End)
        .await
        .unwrap()
        .next()
        .unwrap()
        .listed_id();
    (library, target, copy)
}

/// sync `library`, making `edit` once the sync has saved and is reading the account
async fn synced_editing<B: Store<Error = Unreachable>>(
    cloud: &FakeCloud,
    library: &Library<TestEnv<B>>,
    edit: impl Future<Output = ()>,
) {
    let folder = cloud.insert_item(id("folder").text().as_str(), "papers", Parent::Root);
    cloud.stall_reads_of(folder);
    let options = SyncOptions::default();
    let sync = pin!(library.sync(&options));
    let reading = pin!(async {
        for _ in 0..200 {
            tokio::task::yield_now().await;
        }
    });
    let Either::Right(((), sync)) = select(sync, reading).await else {
        panic!("a sync still reading");
    };
    edit.await;
    cloud.let_go(folder);
    sync.await.unwrap();
}

/// the ink of `page` that the account holds in `document`
fn account_ink(cloud: &FakeCloud, document: ItemId, page: PageId) -> Option<Vec<u8>> {
    cloud.file(document.text().as_str(), &format!("{document}/{page}.rm"))
}

#[tokio::test]
async fn a_copy_drawn_on_while_a_sync_reads_is_not_listed_before_its_ink_is_sent() {
    let cloud = FakeCloud::default();
    let blobs = MemoryStore::new();
    let (library, target, copy) = with_a_copy(&cloud, &blobs).await;
    library.rename(target, "renamed").unwrap();
    synced_editing(&cloud, &library, async {
        let document = library.document(target).unwrap();
        let page = document.page(copy).await.unwrap().unwrap();
        let mut open = page.open(DeviceModel::Rm110).await.unwrap();
        open.edit().unwrap().add_layer("added").unwrap();
        open.close().await.unwrap();
    })
    .await;
    assert_eq!(account_pages(&cloud, &target), [PageId::named("t0")]);
    assert_eq!(account_ink(&cloud, target, copy), None);
    let metadata = cloud.metadata(target.text().as_str()).unwrap();
    assert_eq!(metadata.name(), "renamed", "every other edit goes");
    assert!(library.unsent() > 0);

    let outcome = synced(&library).await;
    assert_eq!(outcome.report().conflicts(), []);
    assert_eq!(library.unsent(), 0);
    assert_eq!(account_pages(&cloud, &target), [PageId::named("t0"), copy]);
    let ink = account_ink(&cloud, target, copy).expect("the ink of the copy");
    let read = Page::read(&ink).unwrap();
    assert!(read.layers().any(|layer| layer.name() == "added"));
}

#[tokio::test]
async fn the_ink_of_a_copy_waits_for_a_content_edited_while_a_sync_reads() {
    let cloud = FakeCloud::default();
    let blobs = MemoryStore::new();
    let (library, target, copy) = with_a_copy(&cloud, &blobs).await;
    // a sync that reads another device's change and fails to write, then an edit onto it
    cloud.edit_content(target.text().as_str(), |content| {
        content["coverPageNumber"] = json!(0);
    });
    cloud.refuse_races_with(400, "no");
    cloud.steal_races(1);
    library.sync(&SyncOptions::default()).await.unwrap_err();
    synced_editing(&cloud, &library, async {
        library.add_tag(target, "later").await.unwrap();
    })
    .await;
    assert_eq!(account_pages(&cloud, &target), [PageId::named("t0")]);
    assert_eq!(account_ink(&cloud, target, copy), None);
    assert!(library.unsent() > 0);

    synced(&library).await;
    assert_eq!(library.unsent(), 0);
    assert_eq!(account_pages(&cloud, &target), [PageId::named("t0"), copy]);
    assert!(account_ink(&cloud, target, copy).is_some());
}

#[tokio::test]
async fn the_ink_of_an_added_page_waits_for_a_content_edited_while_a_sync_reads() {
    let cloud = FakeCloud::default();
    let target = insert_notebook(&cloud, "target", &[("t0", None)]);
    let library = library(&cloud);
    synced(&library).await;
    let document = library.document(target).unwrap();
    let page = document.add_page(PagePosition::End).await.unwrap();
    let added = page.listed_id();
    let mut open = page.open(DeviceModel::Rm110).await.unwrap();
    open.edit().unwrap().add_layer("added").unwrap();
    open.close().await.unwrap();
    // a sync that reads another device's change and fails to write, then an edit onto it
    cloud.edit_content(target.text().as_str(), |content| {
        content["coverPageNumber"] = json!(0);
    });
    cloud.refuse_races_with(400, "no");
    cloud.steal_races(1);
    library.sync(&SyncOptions::default()).await.unwrap_err();
    synced_editing(&cloud, &library, async {
        library.add_tag(target, "later").await.unwrap();
    })
    .await;
    assert_eq!(account_pages(&cloud, &target), [PageId::named("t0")]);
    assert_eq!(account_ink(&cloud, target, added), None);

    synced(&library).await;
    assert_eq!(library.unsent(), 0);
    assert_eq!(account_pages(&cloud, &target), [PageId::named("t0"), added]);
    assert!(account_ink(&cloud, target, added).is_some());
}

#[tokio::test]
async fn syncing_until_sent_goes_on_to_send_a_copy_that_a_pass_held_back() {
    let cloud = FakeCloud::default();
    let blobs = MemoryStore::new();
    let (library, target, copy) = with_a_copy(&cloud, &blobs).await;
    let folder = cloud.insert_item(id("folder").text().as_str(), "papers", Parent::Root);
    cloud.stall_reads_of(folder);
    let editing = async {
        for _ in 0..200 {
            tokio::task::yield_now().await;
        }
        let document = library.document(target).unwrap();
        let page = document.page(copy).await.unwrap().unwrap();
        let mut open = page.open(DeviceModel::Rm110).await.unwrap();
        open.edit().unwrap().add_layer("added").unwrap();
        open.close().await.unwrap();
        cloud.let_go(folder);
    };
    let sending = library.sync_until_sent(std::time::Duration::from_secs(60));
    let (sent, ()) = futures_util::future::join(sending, editing).await;
    sent.unwrap();
    assert_eq!(account_pages(&cloud, &target), [PageId::named("t0"), copy]);
    assert!(account_ink(&cloud, target, copy).is_some());
}

#[tokio::test]
async fn a_content_is_kept_back_with_a_copy_whose_ink_is_lost() {
    let cloud = FakeCloud::default();
    let blobs = MemoryStore::new();
    let (library, target, copy) = with_a_copy(&cloud, &blobs).await;
    library.rename(target, "renamed").unwrap();
    // every blob but the ink of the copy
    let content = lock(&library.state).ledger.documents[&(target, EditableFile::Content)].anchor;
    blobs.retain(&[content].into()).await.unwrap();

    let outcome = synced(&library).await;
    let conflicts = outcome.report().conflicts();
    let kept: Vec<_> = conflicts.iter().map(FileConflict::file).collect();
    assert_eq!(kept.len(), 2, "{kept:?}");
    assert!(kept.contains(&EditableFile::Content) && kept.contains(&EditableFile::Page(copy)));
    assert_eq!(account_pages(&cloud, &target), [PageId::named("t0")]);
    assert_eq!(account_ink(&cloud, target, copy), None);
    let metadata = cloud.metadata(target.text().as_str()).unwrap();
    assert_eq!(metadata.name(), "renamed", "every other edit goes");
    assert_eq!(library.unsent(), 0);
}

/// the pages of the document `id` of `library`
async fn pages_of<B: Store<Error = Unreachable>>(
    library: &Library<TestEnv<B>>,
    id: ItemId,
) -> Vec<DocumentPage<&Library<TestEnv<B>>>> {
    library
        .document(id)
        .unwrap()
        .pages()
        .await
        .unwrap()
        .collect()
}

#[tokio::test]
async fn copied_pages_are_fetched_together_and_a_failed_fetch_copies_nothing() {
    let cloud = FakeCloud::default();
    let labels: Vec<String> = (0..40).map(|at| format!("s{at}")).collect();
    let inks: Vec<Vec<u8>> = (0..40).map(|at| drawn(&format!("n{at}"))).collect();
    let pages: Vec<(&str, Option<Vec<u8>>)> = labels
        .iter()
        .zip(&inks)
        .map(|(label, ink)| (label.as_str(), Some(ink.clone())))
        .collect();
    let source = insert_notebook(&cloud, "source", &pages);
    let target = insert_notebook(&cloud, "target", &[("t0", None)]);
    let options = LibraryOptions { fetch_pages: false };
    let library = std::sync::Arc::new(reopen(
        &cloud,
        MemoryStore::new(),
        &SavedState::default(),
        &options,
        this_install(),
    ));
    synced(&library).await;
    let from = pages_of(&*library, source).await;
    // handed out by another kind of handle than the source pages
    let to = library.document(target).unwrap();

    let lost = FileHash::of(&inks[39]);
    cloud.drop_blob(lost);
    let failed = to.copy_pages(&from, PagePosition::End).await.err().unwrap();
    assert!(matches!(failed, CopyPagesError::Account(_)), "{failed:?}");
    assert_eq!(library.document(target).unwrap().page_count(), 1);
    assert_eq!(library.unsent(), 0);

    library
        .client()
        .platform()
        .store()
        .retain(&HashSet::new())
        .await
        .unwrap();
    let before = cloud.calls().batches.len();
    let copies = to.copy_pages(&from[..39], PagePosition::End).await.unwrap();
    assert_eq!(copies.len(), 39);
    let sent = cloud.calls().batches[before..].to_vec();
    assert_eq!(sent.iter().sum::<usize>(), 39);
    assert!(sent.len() <= 2, "{sent:?}");
}

#[tokio::test]
async fn a_copy_leaves_out_the_edits_of_a_page_held_open() {
    let cloud = FakeCloud::default();
    let doc = insert_notebook(&cloud, "notes", &[("p0", Some(seed()))]);
    let library = library(&cloud);
    synced(&library).await;
    let document = library.document(doc).unwrap();
    let page = document.pages().await.unwrap().next().unwrap();
    let mut open = page.open(DeviceModel::Rm110).await.unwrap();
    let copied = async || {
        let mut copies = document
            .copy_pages([&page], PagePosition::End)
            .await
            .unwrap();
        let read = copies.next().unwrap().read().await.unwrap().unwrap();
        read.layers().any(|layer| layer.name() == "added")
    };
    {
        let mut edit = open.edit().unwrap();
        edit.add_layer("added").unwrap();
        assert!(!copied().await, "an edit in progress");
        edit.flush();
        assert!(!copied().await, "an edit flushed");
    }
    drop(open);
    assert!(copied().await, "a page dropped");
}

#[tokio::test]
async fn a_copy_takes_the_edits_of_a_page_closed() {
    let cloud = FakeCloud::default();
    let doc = insert_notebook(&cloud, "notes", &[("p0", Some(seed()))]);
    let library = library(&cloud);
    synced(&library).await;
    let document = library.document(doc).unwrap();
    let page = document.pages().await.unwrap().next().unwrap();
    let mut open = page.open(DeviceModel::Rm110).await.unwrap();
    open.edit().unwrap().add_layer("added").unwrap();
    open.close().await.unwrap();
    let mut copies = document
        .copy_pages([&page], PagePosition::End)
        .await
        .unwrap();
    let read = copies.next().unwrap().read().await.unwrap().unwrap();
    assert!(read.layers().any(|layer| layer.name() == "added"));
}

#[tokio::test]
async fn the_ink_of_an_added_page_that_a_list_changed_elsewhere_leaves_out_is_kept() {
    let cloud = FakeCloud::default();
    let mut content = notebook(&[]);
    let fields = content.as_object_mut().unwrap();
    fields.remove("cPages");
    fields.insert(
        "pages".to_owned(),
        json!([PageId::named("t0"), PageId::named("t1")]),
    );
    fields.insert("pageCount".to_owned(), json!(2));
    let doc = insert_document(&cloud, "listed", &content, &[]);
    let library = library(&cloud);
    synced(&library).await;

    let document = library.document(doc).unwrap();
    let after = PageSlot::After(PageId::named("t1"));
    let (added, _) = library.add_page_shown(doc, after).await.unwrap();
    let page = document.page(added).await.unwrap().unwrap();
    let mut open = page.open(DeviceModel::Rm110).await.unwrap();
    open.edit().unwrap().add_layer("ink").unwrap();
    open.close().await.unwrap();
    cloud.edit_content(doc.text().as_str(), |content| {
        content["pages"] = json!([PageId::named("t0")]);
        content["pageCount"] = json!(1);
    });

    synced(&library).await;
    assert_sound(&cloud);
    let listed = account_pages(&cloud, &doc).contains(&added);
    let kept = library.kept_conflicts();
    assert!(
        listed
            || kept
                .iter()
                .any(|kept| kept.file() == EditableFile::Page(added)),
        "the ink is neither listed nor kept"
    );
}

#[tokio::test]
async fn a_conflict_of_a_page_and_of_a_writers_copy_of_it_each_give_their_ink() {
    let cloud = FakeCloud::default();
    let mut content = notebook(&[]);
    let fields = content.as_object_mut().unwrap();
    fields.remove("cPages");
    let listed = json!([PageId::named("t0"), PageId::named("t1")]);
    fields.insert("pages".to_owned(), listed);
    fields.insert("pageCount".to_owned(), json!(2));
    let doc = insert_document(&cloud, "listed", &content, &[("t0", &seed())]);
    let blobs = &MemoryStore::new();
    let restart = |saved: &SavedState| {
        let options = LibraryOptions::default();
        reopen(&cloud, blobs, saved, &options, this_install())
    };
    let library = restart(&SavedState::default());
    synced(&library).await;

    let document = library.document(doc).unwrap();
    let page = document.page(PageId::named("t0")).await.unwrap().unwrap();
    let mut copies = document
        .copy_pages(&[page], PagePosition::End)
        .await
        .unwrap();
    let copy = copies.next().unwrap();
    let mut open = copy.open(DeviceModel::Rm110).await.unwrap();
    open.edit().unwrap().add_layer("late").unwrap();
    content["pages"] = json!([PageId::named("t1"), PageId::named("t0")]);
    let bytes = serde_json::to_vec(&content).unwrap();
    let later = crate::now_millis() + 5_000;
    cloud.put_file(doc.text().as_str(), &format!("{doc}.content"), bytes, later);
    synced(&library).await;
    open.close().await.unwrap();
    synced(&library).await;

    let library = restart(&saved_now(&library));
    let mut kept = library.kept_conflicts();
    assert_eq!(kept.len(), 2, "the copy has no place in the list");
    let mut drawn: Vec<bool> = Vec::new();
    for conflict in &kept {
        let bytes = library.conflict_bytes(conflict).await.unwrap();
        let page = Page::read(&bytes).unwrap();
        drawn.push(page.layers().any(|layer| layer.name() == "late"));
    }
    assert_eq!(drawn, [false, true], "each gives its own ink");

    // the copy with less ink goes, and stays gone, and what the writer drew does not
    assert!(library.discard_conflict(&kept.remove(0)));
    assert_eq!(library.kept_conflicts(), kept);
    let again = restart(&saved_now(&library));
    assert_eq!(again.kept_conflicts(), kept);
}

#[tokio::test]
async fn ink_on_a_page_another_device_deletes_before_it_is_sent_is_kept() {
    for plain in [false, true] {
        let cloud = FakeCloud::default();
        let mut content = notebook(&["p0", "p1"]);
        if plain {
            let fields = content.as_object_mut().unwrap();
            fields.remove("cPages");
            let listed = json!([PageId::named("p0"), PageId::named("p1")]);
            fields.insert("pages".to_owned(), listed);
            fields.insert("pageCount".to_owned(), json!(2));
        }
        let doc = insert_document(&cloud, "notes", &content, &[("p1", &seed())]);
        let library = library(&cloud);
        synced(&library).await;
        let page = PageId::named("p1");
        let document = library.document(doc).unwrap();
        let drawn = document.page(page).await.unwrap().unwrap();
        let mut open = drawn.open(DeviceModel::Rm110).await.unwrap();
        open.edit().unwrap().add_layer("ink").unwrap();
        open.close().await.unwrap();
        cloud.edit_content(doc.text().as_str(), |content| {
            if plain {
                content["pages"] = json!([PageId::named("p0")]);
                content["pageCount"] = json!(1);
            } else {
                let deleted = json!({ "timestamp": "2:9", "value": 1 });
                content["cPages"]["pages"][1]["deleted"] = deleted;
            }
        });

        let outcome = synced(&library).await;
        let [conflict] = outcome.report().conflicts.as_slice() else {
            panic!("{plain}: {outcome:?}")
        };
        assert_eq!(conflict.file(), EditableFile::Page(page));
        assert_eq!(*conflict.reason(), ConflictReason::PageDeleted);
        let bytes = library.conflict_bytes(conflict).await.unwrap();
        let kept = Page::read(&bytes).unwrap();
        assert!(kept.layers().any(|layer| layer.name() == "ink"));
        assert_eq!(
            cloud
                .file(doc.text().as_str(), &format!("{doc}/{page}.rm"))
                .unwrap(),
            seed()
        );
    }
}

#[tokio::test]
async fn ink_on_a_page_another_device_deletes_is_kept_though_a_page_is_copied_in_meanwhile() {
    let cloud = FakeCloud::default();
    let blobs = MemoryStore::new();
    let source = insert_notebook(&cloud, "source", &[("s0", Some(seed()))]);
    let doc = insert_notebook(&cloud, "notes", &[("p0", None), ("p1", Some(seed()))]);
    let library = reopen(
        &cloud,
        &blobs,
        &SavedState::default(),
        &LibraryOptions::default(),
        this_install(),
    );
    synced(&library).await;
    let page = PageId::named("p1");
    let document = library.document(doc).unwrap();
    let drawn = document.page(page).await.unwrap().unwrap();
    let mut open = drawn.open(DeviceModel::Rm110).await.unwrap();
    open.edit().unwrap().add_layer("ink").unwrap();
    open.close().await.unwrap();
    cloud.edit_content(doc.text().as_str(), |content| {
        content["cPages"]["pages"][1]["deleted"] = json!({ "timestamp": "2:9", "value": 1 });
    });

    let from = pages_of(&library, source).await;
    synced_editing(&cloud, &library, async {
        let copied = document.copy_pages(&from, PagePosition::End).await;
        assert_eq!(copied.unwrap().count(), 1);
    })
    .await;
    assert_eq!(account_ink(&cloud, doc, page), Some(seed()));

    let outcome = synced(&library).await;
    let [conflict] = outcome.report().conflicts() else {
        panic!("{outcome:?}")
    };
    assert_eq!(conflict.file(), EditableFile::Page(page));
    assert_eq!(*conflict.reason(), ConflictReason::PageDeleted);
    assert_eq!(account_ink(&cloud, doc, page), Some(seed()));
    assert_eq!(library.unsent(), 0);
    assert_eq!(account_pages(&cloud, &doc).len(), 2);
}

#[tokio::test]
async fn ink_on_a_page_taken_out_and_put_back_while_a_sync_reads_is_sent() {
    for until_sent in [false, true] {
        let cloud = FakeCloud::default();
        let mut content = notebook(&[]);
        let both = [PageId::named("p0"), PageId::named("p1")];
        let fields = content.as_object_mut().unwrap();
        fields.remove("cPages");
        fields.insert("pages".to_owned(), json!(both));
        fields.insert("pageCount".to_owned(), json!(2));
        let doc = insert_document(&cloud, "notes", &content, &[("p1", &seed())]);
        let library = library(&cloud);
        synced(&library).await;
        let [kept, page] = both;
        let document = library.document(doc).unwrap();
        let drawn = document.page(page).await.unwrap().unwrap();
        let mut open = drawn.open(DeviceModel::Rm110).await.unwrap();
        open.edit().unwrap().add_layer("ink").unwrap();
        open.close().await.unwrap();
        library.set_pages(doc, &[kept]).await.unwrap();

        let put_back = async {
            library.set_pages(doc, &both).await.unwrap();
        };
        if until_sent {
            let folder = cloud.insert_item(id("folder").text().as_str(), "papers", Parent::Root);
            cloud.stall_reads_of(folder);
            let editing = async {
                for _ in 0..200 {
                    tokio::task::yield_now().await;
                }
                put_back.await;
                cloud.let_go(folder);
            };
            let sending = library.sync_until_sent(std::time::Duration::from_secs(60));
            let (sent, ()) = futures_util::future::join(sending, editing).await;
            sent.unwrap();
        } else {
            synced_editing(&cloud, &library, put_back).await;
            assert_eq!(account_pages(&cloud, &doc), [kept], "the page is out first");
            assert!(library.unsent() > 0);
            synced(&library).await;
        }

        let ink = Page::read(&account_ink(&cloud, doc, page).unwrap()).unwrap();
        assert!(
            ink.layers().any(|layer| layer.name() == "ink"),
            "the ink is lost, until sent: {until_sent}"
        );
        synced(&library).await;
        assert_eq!(account_pages(&cloud, &doc), both);
        assert_eq!(library.kept_conflicts(), []);
        assert_eq!(library.unsent(), 0);
        assert_sound(&cloud);
    }
}

#[tokio::test]
async fn ink_waits_for_its_list_though_the_account_holds_an_unlisted_page_of_its_id() {
    let cloud = FakeCloud::default();
    let target = insert_notebook(&cloud, "target", &[("t0", None)]);
    let library = library(&cloud);
    synced(&library).await;
    let document = library.document(target).unwrap();
    let page = document.add_page(PagePosition::End).await.unwrap();
    let added = page.listed_id();
    let mut open = page.open(DeviceModel::Rm110).await.unwrap();
    open.edit().unwrap().add_layer("added").unwrap();
    open.close().await.unwrap();
    // the ink an earlier version sent before the list
    let file = format!("{target}/{added}.rm");
    let blank = Page::empty().to_bytes();
    cloud.put_file(target.text().as_str(), &file, blank.clone(), 1);
    // a sync that reads another device's change and fails to write, then an edit onto it
    cloud.edit_content(target.text().as_str(), |content| {
        content["coverPageNumber"] = json!(0);
    });
    cloud.refuse_races_with(400, "no");
    cloud.steal_races(1);
    library.sync(&SyncOptions::default()).await.unwrap_err();
    synced_editing(&cloud, &library, async {
        library.add_tag(target, "later").await.unwrap();
    })
    .await;
    assert_eq!(account_ink(&cloud, target, added), Some(blank));
    assert_eq!(library.kept_conflicts(), []);

    synced(&library).await;
    assert_eq!(library.unsent(), 0);
    assert_eq!(library.kept_conflicts(), []);
    assert_eq!(account_pages(&cloud, &target), [PageId::named("t0"), added]);
    let ink = Page::read(&account_ink(&cloud, target, added).unwrap()).unwrap();
    assert!(ink.layers().any(|layer| layer.name() == "added"));
}

#[tokio::test]
async fn a_conflict_discarded_before_a_sync_reported_it_is_not_reported() {
    for restarted in [false, true] {
        let cloud = FakeCloud::default();
        let blobs = &MemoryStore::new();
        let doc = insert_notebook(&cloud, "notes", &[("p0", None), ("p1", Some(seed()))]);
        let restart = |saved: &SavedState| {
            let options = LibraryOptions::default();
            reopen(&cloud, blobs, saved, &options, this_install())
        };
        let mut library = restart(&SavedState::default());
        synced(&library).await;
        let document = library.document(doc).unwrap();
        let drawn = document.page(PageId::named("p1")).await.unwrap().unwrap();
        let mut open = drawn.open(DeviceModel::Rm110).await.unwrap();
        open.edit().unwrap().add_layer("ink").unwrap();
        cloud.edit_content(doc.text().as_str(), |content| {
            let deleted = json!({ "timestamp": "2:9", "value": 1 });
            content["cPages"]["pages"][1]["deleted"] = deleted;
        });
        synced(&library).await;
        open.close().await.unwrap();
        save_now(&library);
        let [conflict] = library.kept_conflicts().try_into().unwrap();
        assert!(library.discard_conflict(&conflict));
        if restarted {
            library = restart(&saved_now(&library));
        }

        let outcome = synced(&library).await;
        assert_eq!(outcome.report().conflicts(), [], "restarted: {restarted}");
        assert_eq!(library.kept_conflicts(), []);
    }
}

#[tokio::test]
async fn the_ink_drawn_on_an_added_page_while_a_sync_leaves_it_out_is_kept() {
    let cloud = FakeCloud::default();
    let mut content = notebook(&[]);
    let fields = content.as_object_mut().unwrap();
    fields.remove("cPages");
    fields.insert("pages".to_owned(), json!([PageId::named("t0")]));
    fields.insert("pageCount".to_owned(), json!(1));
    let doc = insert_document(&cloud, "listed", &content, &[]);
    let library = library(&cloud);
    synced(&library).await;

    let document = library.document(doc).unwrap();
    let after = PageSlot::After(PageId::named("t0"));
    let (added, _) = library.add_page_shown(doc, after).await.unwrap();
    content["pages"] = json!([PageId::named("t1"), PageId::named("t0")]);
    let bytes = serde_json::to_vec(&content).unwrap();
    let later = crate::now_millis() + 5_000;
    cloud.put_file(doc.text().as_str(), &format!("{doc}.content"), bytes, later);
    synced_editing(&cloud, &library, async {
        let page = document.page(added).await.unwrap().unwrap();
        let mut open = page.open(DeviceModel::Rm110).await.unwrap();
        open.edit().unwrap().add_layer("ink").unwrap();
        open.close().await.unwrap();
    })
    .await;

    synced(&library).await;
    assert_sound(&cloud);
    let listed = account_pages(&cloud, &doc).contains(&added);
    let mut kept = library.kept_conflicts().into_iter();
    assert!(
        listed || kept.any(|kept| kept.file() == EditableFile::Page(added)),
        "the ink is neither listed nor kept"
    );
}
