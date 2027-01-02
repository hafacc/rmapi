//! tests of the tags a library adds to and removes from documents, folders and pages

use super::{account_content, insert_notebook};
use crate::entities::{InstallId, ItemId, PageId, Parent};
use crate::fake::{FakeCloud, TestEnv, Unreachable, id};
use crate::files::{Content, Tags};
use crate::library::Handles as _;
use crate::library::Place as _;
use crate::library::tests::{library, synced};
use crate::library::tests::{reopen, saved_now, this_install};
use crate::library::{ContentError, Library, LibraryOptions, SyncOptions};
use crate::platform::MemoryStore;
use crate::platform::SavedState;
use serde_json::json;
use std::assert_matches;

/// the names and stamps of a `.content`'s tags, in its order
fn stamped(content: &Content) -> Vec<(String, u64)> {
    match content.tags() {
        Some(Tags::Structured(tags)) => tags
            .iter()
            .map(|tag| (tag.name.clone(), tag.timestamp.as_u64().unwrap()))
            .collect(),
        other => panic!("tags with stamps: {other:?}"),
    }
}

fn names(content: &Content) -> Vec<&str> {
    content.tags().into_iter().flat_map(Tags::names).collect()
}

fn tag_names(tags: Option<&Tags>) -> Vec<&str> {
    tags.into_iter().flat_map(Tags::names).collect()
}

async fn in_use(library: &Library<TestEnv>) -> Vec<String> {
    let tags = library.tags().await.unwrap();
    tags.iter().map(str::to_owned).collect()
}

/// a second library of the account, as another install
fn other_library(cloud: &FakeCloud) -> Library<TestEnv> {
    reopen(
        cloud,
        MemoryStore::new(),
        &SavedState::default(),
        &LibraryOptions::default(),
        InstallId::named("another one"),
    )
}

/// a notebook of one page `p0` whose `.content` has the tag `kept`, added at 1
fn tagged_notebook(cloud: &FakeCloud) -> ItemId {
    let doc = insert_notebook(cloud, "notes", &[("p0", None)]);
    cloud.edit_content(doc.text().as_str(), |content| {
        content["tags"] = json!([{"name": "kept", "timestamp": 1}]);
    });
    doc
}

#[tokio::test]
async fn tags_are_added_and_removed_by_name_and_sent() {
    let cloud = FakeCloud::default();
    let doc = insert_notebook(&cloud, "notes", &[("p0", None)]);
    cloud.insert_item(id("folder").text().as_str(), "folder", Parent::Root);
    let library = library(&cloud);
    synced(&library).await;
    let document = library.document(doc).unwrap();
    let folder = library.folder(id("folder")).unwrap();

    document.add_tag("work").await.unwrap();
    let unsent = library.unsent();
    document.add_tag("work").await.unwrap();
    document.remove_tag("absent").await.unwrap();
    assert_eq!(
        library.unsent(),
        unsent,
        "an edit that changes nothing is not queued"
    );
    folder.add_tag("shelf").await.unwrap();
    folder.add_tag("gone").await.unwrap();
    folder.remove_tag("gone").await.unwrap();

    assert_eq!(
        tag_names(document.content().await.unwrap().tags()),
        ["work"]
    );
    assert_eq!(tag_names(folder.content().await.unwrap().tags()), ["shelf"]);
    assert_eq!(
        document.account_tags().count(),
        0,
        "the account's listing has no edits"
    );
    assert_eq!(in_use(&library).await, ["shelf", "work"]);
    let tags = library.tags().await.unwrap();
    assert_eq!((tags.len(), tags.is_empty()), (2, false));
    assert!(tags.contains("work") && !tags.contains("gone"));
    let mut walked = Vec::new();
    for name in &tags {
        walked.push(name);
    }
    assert_eq!(walked, ["shelf", "work"]);

    synced(&library).await;
    assert_eq!(names(&account_content(&cloud, &doc)), ["work"]);
    assert_eq!(names(&account_content(&cloud, &id("folder"))), ["shelf"]);
    assert!(library.document(doc).unwrap().account_tags().eq(["work"]));
    assert_eq!(library.unsent(), 0);
}

#[tokio::test]
async fn a_folder_made_here_takes_tags_without_a_content_of_its_own() {
    let cloud = FakeCloud::default();
    let library = library(&cloud);
    synced(&library).await;
    let folder = library.root().create_folder("new");
    assert_eq!(tag_names(folder.content().await.unwrap().tags()).len(), 0);
    folder.add_tag("fresh").await.unwrap();
    synced(&library).await;
    assert_eq!(names(&account_content(&cloud, &folder.id())), ["fresh"]);
}

#[tokio::test]
async fn adding_to_bare_names_writes_stamped_tags() {
    let cloud = FakeCloud::default();
    let doc = insert_notebook(&cloud, "notes", &[("p0", None)]);
    cloud.edit_content(doc.text().as_str(), |content| {
        content["tags"] = json!(["old", "older"]);
    });
    let library = library(&cloud);
    synced(&library).await;
    let document = library.document(doc).unwrap();

    document.remove_tag("older").await.unwrap();
    let content = document.content().await.unwrap();
    assert_matches!(content.tags(), Some(Tags::Legacy(names)) if names == &["old"]);

    document.add_tag("new").await.unwrap();
    synced(&library).await;
    let tags = stamped(&account_content(&cloud, &doc));
    assert_eq!(
        tags[0],
        ("old".to_owned(), 0),
        "a bare name is stamped as a merge stamps it"
    );
    assert_eq!(tags[1].0, "new");
    assert!(tags[1].1 > 0);
}

#[tokio::test]
async fn a_tag_removed_and_added_again_is_sent_with_a_later_stamp() {
    let cloud = FakeCloud::default();
    let doc = tagged_notebook(&cloud);
    let library = library(&cloud);
    synced(&library).await;
    let document = library.document(doc).unwrap();

    document.remove_tag("kept").await.unwrap();
    synced(&library).await;
    assert_eq!(names(&account_content(&cloud, &doc)).len(), 0);

    document.add_tag("kept").await.unwrap();
    synced(&library).await;
    let tags = stamped(&account_content(&cloud, &doc));
    assert_eq!(tags.len(), 1);
    assert!(tags[0].1 > 1, "{tags:?}");
}

#[tokio::test]
async fn a_tag_added_again_beats_a_removal_on_another_device() {
    let cloud = FakeCloud::default();
    let doc = tagged_notebook(&cloud);
    let library = library(&cloud);
    synced(&library).await;
    let document = library.document(doc).unwrap();

    cloud.edit_content(doc.text().as_str(), |content| {
        content["tags"] = json!([]);
    });
    document.remove_tag("kept").await.unwrap();
    document.add_tag("kept").await.unwrap();
    synced(&library).await;
    assert_eq!(names(&account_content(&cloud, &doc)), ["kept"]);
}

#[tokio::test]
async fn an_add_and_a_concurrent_removal_keep_the_tag() {
    let cloud = FakeCloud::default();
    let doc = tagged_notebook(&cloud);
    let (removing, adding) = (library(&cloud), other_library(&cloud));
    synced(&removing).await;
    synced(&adding).await;

    removing
        .document(doc)
        .unwrap()
        .remove_tag("kept")
        .await
        .unwrap();
    let readding = adding.document(doc).unwrap();
    readding.remove_tag("kept").await.unwrap();
    readding.add_tag("kept").await.unwrap();
    readding.add_tag("theirs").await.unwrap();
    synced(&removing).await;
    synced(&adding).await;
    synced(&removing).await;

    assert_eq!(names(&account_content(&cloud, &doc)), ["kept", "theirs"]);
    for library in [&removing, &adding] {
        let content = library.document(doc).unwrap().content().await.unwrap();
        assert_eq!(tag_names(content.tags()), ["kept", "theirs"]);
    }
}

#[tokio::test]
async fn a_concurrent_removal_of_an_unchanged_tag_removes_it() {
    let cloud = FakeCloud::default();
    let doc = tagged_notebook(&cloud);
    let (removing, other) = (library(&cloud), other_library(&cloud));
    synced(&removing).await;
    synced(&other).await;

    removing
        .document(doc)
        .unwrap()
        .remove_tag("kept")
        .await
        .unwrap();
    other.document(doc).unwrap().add_tag("new").await.unwrap();
    synced(&removing).await;
    synced(&other).await;
    assert_eq!(names(&account_content(&cloud, &doc)), ["new"]);
}

#[tokio::test]
async fn page_tags_are_kept_with_a_deleted_page_and_no_longer_in_use() {
    let cloud = FakeCloud::default();
    let doc = insert_notebook(&cloud, "notes", &[("p0", None), ("p1", None)]);
    let library = library(&cloud);
    synced(&library).await;
    let document = library.document(doc).unwrap();
    let (first, second) = (
        document.page(PageId::named("p0")).await.unwrap().unwrap(),
        document.page(PageId::named("p1")).await.unwrap().unwrap(),
    );

    first.add_tag("figure").await.unwrap();
    second.add_tag("table").await.unwrap();
    let unsent = library.unsent();
    first.add_tag("figure").await.unwrap();
    first.remove_tag("absent").await.unwrap();
    assert_eq!(library.unsent(), unsent);
    assert_eq!(in_use(&library).await, ["figure", "table"]);

    second.delete().await.unwrap();
    assert_eq!(in_use(&library).await, ["figure"]);
    assert_matches!(
        second.add_tag("late").await,
        Err(ContentError::PageNotFound { page, .. }) if page == second.listed_id()
    );
    assert_matches!(
        second.remove_tag("table").await,
        Err(ContentError::PageNotFound { .. })
    );

    synced(&library).await;
    let account = account_content(&cloud, &doc);
    let tagged: Vec<(PageId, &str)> = account
        .as_document()
        .unwrap()
        .page_tags()
        .into_iter()
        .flatten()
        .map(|tag| (tag.page_id, tag.name.as_str()))
        .collect();
    assert_eq!(
        tagged,
        [(first.listed_id(), "figure"), (second.listed_id(), "table")],
        "a deleted page keeps its tags, as it keeps the rest of its entry"
    );
    assert_eq!(in_use(&library).await, ["figure"]);
}

#[tokio::test]
async fn tag_edits_replay_after_a_restart() {
    let cloud = FakeCloud::default();
    let doc = tagged_notebook(&cloud);
    let blobs = std::sync::Arc::new(MemoryStore::new());
    let mut saved_state = SavedState::default();
    let library = reopen(
        &cloud,
        std::sync::Arc::clone(&blobs),
        &saved_state,
        &LibraryOptions::default(),
        this_install(),
    );
    synced(&library).await;
    let document = library.document(doc).unwrap();
    document.remove_tag("kept").await.unwrap();
    document.add_tag("kept").await.unwrap();
    document.add_tag("new").await.unwrap();
    let page = document.page(PageId::named("p0")).await.unwrap().unwrap();
    page.add_tag("figure").await.unwrap();
    let shown = document.content().await.unwrap();
    saved_state = saved_now(&library);
    drop(document);
    drop(page);
    drop(library);

    let reopened = reopen(
        &cloud,
        blobs,
        &saved_state,
        &LibraryOptions::default(),
        this_install(),
    );
    let replayed = reopened.document(doc).unwrap().content().await.unwrap();
    assert_eq!(
        *replayed, *shown,
        "a replay stamps each tag as the edit did"
    );
    synced(&reopened).await;
    assert_eq!(
        account_content(&cloud, &doc),
        Content::Document(shown.into_owned())
    );
}

#[tokio::test]
async fn a_folder_takes_no_page_edit() {
    let cloud = FakeCloud::default();
    cloud.insert_item(id("folder").text().as_str(), "folder", Parent::Root);
    let library = library(&cloud);
    synced(&library).await;
    let refused = library
        .set_content_field(id("folder"), &crate::files::ContentField::TextScale(2.0))
        .await;
    assert_matches!(refused, Err(ContentError::WrongContent { .. }));
    assert_eq!(library.unsent(), 0);
}

#[tokio::test]
async fn a_folder_whose_content_is_a_documents_says_folder() {
    let cloud = FakeCloud::default();
    let folder_id = id("odd");
    cloud.give_folder_content(
        folder_id.text().as_str(),
        "odd",
        &serde_json::from_slice(&crate::fake::pdf_content(3).to_bytes()).unwrap(),
    );
    let library = library(&cloud);
    synced(&library).await;
    let folder = library.folder(folder_id).unwrap();
    let folder_kind = crate::entities::ItemKind::Folder;
    assert_matches!(
        folder.content().await,
        Err(ContentError::WrongContent { id, kind }) if id == folder_id && kind == folder_kind
    );
    assert_matches!(
        folder.add_tag("x").await,
        Err(ContentError::WrongContent { id, kind }) if id == folder_id && kind == folder_kind
    );
    assert_eq!(library.unsent(), 0);
}

#[tokio::test]
async fn a_folder_the_account_holds_no_content_for_takes_a_tag() {
    let cloud = FakeCloud::default();
    cloud.insert_bare_folder(id("folder").text().as_str(), "bare");
    let library = library(&cloud);
    synced(&library).await;
    let folder = library.folder(id("folder")).unwrap();
    folder.add_tag("fresh").await.unwrap();
    assert_eq!(in_use(&library).await, ["fresh"]);
    synced(&library).await;
    assert_eq!(library.unsent(), 0);
    assert_eq!(names(&account_content(&cloud, &id("folder"))), ["fresh"]);
    let other = other_library(&cloud);
    synced(&other).await;
    other
        .folder(id("folder"))
        .unwrap()
        .add_tag("second")
        .await
        .unwrap();
    library
        .folder(id("folder"))
        .unwrap()
        .add_tag("third")
        .await
        .unwrap();
    synced(&other).await;
    synced(&library).await;
    assert_eq!(
        names(&account_content(&cloud, &id("folder"))),
        ["fresh", "second", "third"]
    );
}

#[tokio::test]
async fn two_installs_tag_a_bare_folder_at_once() {
    let cloud = FakeCloud::default();
    cloud.insert_bare_folder(id("folder").text().as_str(), "bare");
    let library = library(&cloud);
    let other = other_library(&cloud);
    synced(&library).await;
    synced(&other).await;
    library
        .folder(id("folder"))
        .unwrap()
        .add_tag("mine")
        .await
        .unwrap();
    other
        .folder(id("folder"))
        .unwrap()
        .add_tag("theirs")
        .await
        .unwrap();
    synced(&other).await;
    synced(&library).await;
    assert_eq!(library.conflicts().count(), 0);
    assert_eq!(
        names(&account_content(&cloud, &id("folder"))),
        ["mine", "theirs"]
    );
}

#[tokio::test]
async fn a_tagged_folder_made_in_a_folder_purged_elsewhere_is_sent() {
    let cloud = FakeCloud::default();
    cloud.insert_item(id("folder").text().as_str(), "folder", Parent::Root);
    let library = library(&cloud);
    synced(&library).await;
    let stale = library.folder(id("folder")).unwrap();
    cloud.remove_item(id("folder").text().as_str());
    synced(&library).await;
    let made = stale.create_folder("orphan");
    made.add_tag("t").await.unwrap();
    synced(&library).await;
    assert_eq!(library.unsent(), 0);
    assert!(
        cloud
            .file(
                made.id().text().as_str(),
                &format!("{}.metadata", made.id())
            )
            .is_some()
    );
}

#[tokio::test]
async fn a_bare_folder_tagged_here_merges_a_content_the_tablet_gave_it() {
    let cloud = FakeCloud::default();
    cloud.insert_bare_folder(id("folder").text().as_str(), "bare");
    let library = library(&cloud);
    synced(&library).await;
    library
        .folder(id("folder"))
        .unwrap()
        .add_tag("mine")
        .await
        .unwrap();
    cloud.give_folder_content(
        id("folder").text().as_str(),
        "bare",
        &json!({"tags": [{"name": "tablet", "timestamp": 5}], "someKey": 1}),
    );
    library.sync(&SyncOptions::default()).await.unwrap();
    assert_eq!(library.conflicts().count(), 0);
    let content = account_content(&cloud, &id("folder"));
    assert_eq!(names(&content), ["tablet", "mine"]);
    let text: serde_json::Value = serde_json::from_slice(&content.to_bytes()).unwrap();
    assert_eq!(
        text["someKey"],
        json!(1),
        "a key only the tablet wrote is kept: {text}"
    );
}

#[tokio::test]
async fn a_tag_edit_whose_stored_copy_does_not_read_is_kept_and_not_sent() {
    let cloud = FakeCloud::default();
    cloud.insert_bare_folder(id("folder").text().as_str(), "bare");
    let library = library(&cloud);
    synced(&library).await;
    library
        .folder(id("folder"))
        .unwrap()
        .add_tag("shelf")
        .await
        .unwrap();
    // the edits rest on a stored copy that is no `.content`, with nothing after it
    let damaged = bytes::Bytes::from_static(b"not json");
    let anchor = crate::entities::FileHash::of(&damaged);
    library.store().put_now(anchor, damaged);
    crate::poison::lock(&library.state)
        .ledger
        .anchor(crate::library::document::Pending {
            id: id("folder"),
            file: crate::library::EditableFile::Content,
            edits: crate::library::document::FileEdits {
                anchor,
                merged_with: None,
                changed_at: 0,
                ops: crate::library::document::Ops::new(),
                sent: Vec::new(),
                list: 0,
            },
        });

    synced(&library).await;
    let sent = cloud.file(
        id("folder").text().as_str(),
        &format!("{}.content", id("folder")),
    );
    assert_eq!(sent, None, "nothing unreadable is sent");
    assert_matches!(
        &library.kept_conflicts()[..],
        [conflict] if matches!(conflict.reason(), crate::library::ConflictReason::Unreadable(_))
    );
}

#[tokio::test]
async fn an_edited_item_whose_content_no_longer_reads_shows_the_account_s_tags() {
    let cloud = FakeCloud::default();
    let doc = tagged_notebook(&cloud);
    let library = library(&cloud);
    synced(&library).await;
    library
        .document(doc)
        .unwrap()
        .add_tag("unsent")
        .await
        .unwrap();
    assert_eq!(in_use(&library).await, ["kept", "unsent"]);
    // the edits now rest on a stored copy that is no `.content`
    let damaged = bytes::Bytes::from_static(b"not json");
    let anchor = crate::entities::FileHash::of(&damaged);
    library.store().put_now(anchor, damaged);
    crate::poison::lock(&library.state)
        .ledger
        .anchor(crate::library::document::Pending {
            id: doc,
            file: crate::library::EditableFile::Content,
            edits: crate::library::document::FileEdits {
                anchor,
                merged_with: None,
                changed_at: 0,
                ops: crate::library::document::Ops::new(),
                sent: Vec::new(),
                list: 0,
            },
        });

    assert_eq!(in_use(&library).await, ["kept"]);
}

#[tokio::test]
async fn a_document_purged_here_takes_its_unsent_edits_with_it() {
    let cloud = FakeCloud::default();
    let doc = tagged_notebook(&cloud);
    let other = insert_notebook(&cloud, "other", &[("p0", None)]);
    let library = library(&cloud);
    synced(&library).await;
    let document = library.document(doc).unwrap();
    document.add_tag("work").await.unwrap();
    document.purge().unwrap();
    library
        .document(other)
        .unwrap()
        .add_tag("work")
        .await
        .unwrap();
    // edits that rest on an unreadable copy would be kept as a conflict
    let damaged = bytes::Bytes::from_static(b"not json");
    let anchor = crate::entities::FileHash::of(&damaged);
    library.store().put_now(anchor, damaged);
    crate::poison::lock(&library.state)
        .ledger
        .anchor(crate::library::document::Pending {
            id: other,
            file: crate::library::EditableFile::Content,
            edits: crate::library::document::FileEdits {
                anchor,
                merged_with: None,
                changed_at: 0,
                ops: crate::library::document::Ops::new(),
                sent: Vec::new(),
                list: 0,
            },
        });
    library.document(other).unwrap().purge().unwrap();

    let outcome = synced(&library).await;
    assert_eq!(
        cloud.metadata(doc.text().as_str()),
        None,
        "the purge is sent"
    );
    assert!(
        outcome.report().merged().is_empty(),
        "no edit of it is sent"
    );
    assert_eq!(outcome.report().conflicts(), []);
    let again = synced(&library).await;
    assert_eq!(again.report().conflicts(), []);
    assert!(
        library.kept_conflicts().is_empty(),
        "no copy is kept for it"
    );
    assert_eq!(library.unsent(), 0);
}

fn listed<'item>(tags: impl Iterator<Item = &'item str>) -> Vec<&'item str> {
    let mut names: Vec<&str> = tags.collect();
    names.sort_unstable();
    names
}

#[tokio::test]
async fn an_item_shows_its_unsent_tag_edits_at_once() {
    let cloud = FakeCloud::default();
    let doc = tagged_notebook(&cloud);
    cloud.insert_item(id("folder").text().as_str(), "folder", Parent::Root);
    let library = library(&cloud);
    synced(&library).await;

    let document = library
        .document(doc)
        .unwrap()
        .add_tag("work")
        .await
        .unwrap();
    assert_eq!(listed(document.tags()), ["kept", "work"]);
    assert_eq!(listed(document.account_tags()), ["kept"]);
    let folder = library
        .folder(id("folder"))
        .unwrap()
        .add_tag("shelf")
        .await
        .unwrap();
    assert_eq!(listed(folder.tags()), ["shelf"]);
    let page = document
        .page(PageId::named("p0"))
        .await
        .unwrap()
        .unwrap()
        .add_tag("starred")
        .await
        .unwrap();
    assert_eq!(listed(page.tags()), ["starred"]);
    let found = library.document(doc).unwrap();
    assert_eq!(listed(found.tags()), ["kept", "work"]);
    assert_eq!(
        listed(
            found
                .page(PageId::named("p0"))
                .await
                .unwrap()
                .unwrap()
                .tags()
        ),
        ["starred"]
    );
    let document = found.remove_tag("kept").await.unwrap();
    assert_eq!(listed(document.tags()), ["work"]);

    synced(&library).await;
    let sent = library.document(doc).unwrap();
    assert_eq!(listed(sent.tags()), ["work"]);
    assert_eq!(listed(sent.account_tags()), ["work"]);
}

#[tokio::test]
async fn unsent_tag_edits_show_with_the_account_s_after_a_sync_and_a_load() {
    let cloud = FakeCloud::default();
    let doc = tagged_notebook(&cloud);
    let store = std::sync::Arc::new(MemoryStore::new());
    let library = reopen(
        &cloud,
        std::sync::Arc::clone(&store),
        &SavedState::default(),
        &LibraryOptions::default(),
        this_install(),
    );
    synced(&library).await;
    library
        .document(doc)
        .unwrap()
        .add_tag("mine")
        .await
        .unwrap();

    let other = other_library(&cloud);
    synced(&other).await;
    other
        .document(doc)
        .unwrap()
        .add_tag("theirs")
        .await
        .unwrap();
    synced(&other).await;
    // the account's newer copy comes in while this library's edit waits
    cloud.steal_races(u64::MAX);
    let _ = library.sync(&SyncOptions::default()).await;
    cloud.steal_races(0);
    assert_eq!(
        listed(library.document(doc).unwrap().tags()),
        ["kept", "mine", "theirs"]
    );

    let saved = saved_now(&library);
    let reopened = reopen(
        &cloud,
        store,
        &saved,
        &LibraryOptions::default(),
        this_install(),
    );
    assert_eq!(
        listed(reopened.document(doc).unwrap().tags()),
        ["kept", "mine", "theirs"]
    );
}

#[tokio::test]
async fn a_trashed_item_leaves_its_tags_out_until_it_is_restored() {
    let cloud = FakeCloud::default();
    let doc = tagged_notebook(&cloud);
    cloud.insert_item(id("folder").text().as_str(), "folder", Parent::Root);
    let library = library(&cloud);
    synced(&library).await;
    // one tag synced, one still unsent
    let folder = library
        .folder(id("folder"))
        .unwrap()
        .add_tag("unsent")
        .await
        .unwrap();
    assert_eq!(in_use(&library).await, ["kept", "unsent"]);

    let document = library.document(doc).unwrap().trash().unwrap();
    let folder = folder.trash().unwrap();
    assert_eq!(in_use(&library).await, Vec::<String>::new());

    document.restore().unwrap();
    folder.restore().unwrap();
    assert_eq!(in_use(&library).await, ["kept", "unsent"]);
}

/// the platform of a library whose blobs outlive it
type OnBlobs<'blobs> = TestEnv<&'blobs MemoryStore<Unreachable>>;

/// what of the document `doc` an edit sets and sets back
#[derive(Debug, Clone, Copy)]
enum SetBack {
    Tag,
    Field,
    Name,
    Place,
    Star,
}

/// change what `edit` names of the document `doc` in `library`, or set it back
async fn set(library: &Library<OnBlobs<'_>>, doc: ItemId, edit: SetBack, back: bool) {
    match edit {
        SetBack::Tag if back => {
            library.remove_tag(doc, "mine").await.unwrap();
        }
        SetBack::Tag => {
            library.add_tag(doc, "mine").await.unwrap();
        }
        SetBack::Field => {
            let scale = crate::files::ContentField::TextScale(if back { 1.0 } else { 2.0 });
            library.set_content_field(doc, &scale).await.unwrap();
        }
        SetBack::Name => {
            let name = if back { "notes" } else { "mine" };
            library.rename(doc, name).unwrap();
        }
        SetBack::Place if back => {
            library.move_to(doc, Parent::Root).unwrap();
        }
        SetBack::Place => {
            let folder = Parent::Folder(id("folder"));
            library.move_to(doc, folder).unwrap();
        }
        SetBack::Star => {
            library.star(doc, !back).unwrap();
        }
    }
}

/// what the account holds of `doc` that a [`SetBack`] changes
fn held(cloud: &FakeCloud, doc: ItemId) -> (Vec<String>, String, String, Parent, bool) {
    let content = account_content(cloud, &doc);
    let metadata = cloud.metadata(doc.text().as_str()).unwrap();
    (
        names(&content).iter().map(ToString::to_string).collect(),
        content.as_document().unwrap().text_scale().to_string(),
        metadata.name().to_owned(),
        metadata.parent(),
        metadata.starred(),
    )
}

#[tokio::test]
async fn what_is_set_back_after_an_unheard_write_stays_so_past_a_stale_root() {
    let edits = [
        SetBack::Tag,
        SetBack::Field,
        SetBack::Name,
        SetBack::Place,
        SetBack::Star,
    ];
    for (edit, restarted) in edits
        .into_iter()
        .flat_map(|edit| [(edit, false), (edit, true)])
    {
        let cloud = FakeCloud::default();
        cloud.insert_item(id("folder").text().as_str(), "folder", Parent::Root);
        let doc = tagged_notebook(&cloud);
        let blobs = &MemoryStore::new();
        let restart = |saved: &SavedState| {
            let options = LibraryOptions::default();
            reopen(&cloud, blobs, saved, &options, this_install())
        };
        let mut library = restart(&SavedState::default());
        synced(&library).await;
        let set_back = held(&cloud, doc);
        let before = (cloud.root_hash(), cloud.generation());

        set(&library, doc, edit, false).await;
        cloud.lose_root_write_answers(1);
        let unheard = library.sync(&SyncOptions::default()).await;
        assert!(unheard.is_err(), "{unheard:?}");
        assert_ne!(held(&cloud, doc), set_back, "{edit:?} landed");
        set(&library, doc, edit, true).await;
        if restarted {
            library = restart(&saved_now(&library));
        }
        cloud.answer_roots_with([before]);
        let _ = library.sync(&SyncOptions::default()).await;

        synced(&library).await;
        assert_eq!(
            held(&cloud, doc),
            set_back,
            "{edit:?} comes back, {restarted}"
        );
    }
}

#[tokio::test]
async fn a_name_given_as_the_tablet_did_stays_past_a_root_from_before_an_unheard_write() {
    let cloud = FakeCloud::default();
    let doc = tagged_notebook(&cloud);
    let blobs = &MemoryStore::new();
    let restart = |saved: &SavedState| {
        let options = LibraryOptions::default();
        reopen(&cloud, blobs, saved, &options, this_install())
    };
    let library = restart(&SavedState::default());
    synced(&library).await;
    library.rename(doc, "mine").unwrap();
    cloud.edit_metadata(doc.text().as_str(), |fields| {
        "tablet".clone_into(&mut fields.name);
    });
    let tablets = (cloud.root_hash(), cloud.generation());

    // killed once its write lands, before it saves what it read
    let saved = saved_now(&library);
    cloud.lose_root_write_answers(1);
    let unheard = library.sync(&SyncOptions::default()).await;
    assert!(unheard.is_err(), "{unheard:?}");
    let library = restart(&saved);
    library.rename(doc, "tablet").unwrap();
    cloud.answer_roots_with([tablets]);
    let _ = library.sync(&SyncOptions::default()).await;

    synced(&library).await;
    let metadata = cloud.metadata(doc.text().as_str()).unwrap();
    assert_eq!(metadata.name(), "tablet");
}
