//! the documents, folders, root and trash a library hands out

use super::{library, synced};
use crate::client::DocumentOptions;
use crate::entities::{BodyKind, DocumentBody, DocumentKind, ItemId, Parent};
use crate::fake::{FakeCloud, TestEnv, id};
use crate::library::Handles as _;
use crate::library::Place as _;
use crate::library::Top;
use crate::library::{
    BodyError, Document, Entry, Folder, Library, Location, MoveError, NotHeld, RestoreError,
};
use bytes::Bytes;
use std::assert_matches;
use std::sync::Arc;

/// an account with a folder holding a document, a second folder, and a document at the root
async fn shelved() -> (FakeCloud, Library<TestEnv>) {
    let cloud = FakeCloud::default();
    cloud.insert_item(id("box").text().as_str(), "box", Parent::Root);
    cloud.insert_item(id("other").text().as_str(), "other", Parent::Root);
    cloud.insert_document(id("inside").text().as_str(), "inside", b"pdf");
    cloud.insert_document(id("loose").text().as_str(), "loose", b"pdf");
    let library = library(&cloud);
    synced(&library).await;
    library
        .move_to(id("inside"), Parent::Folder(id("box")))
        .unwrap();
    (cloud, library)
}

fn ids<R>(entries: impl Iterator<Item = Entry<R>>) -> Vec<ItemId> {
    entries.map(|entry| entry.id()).collect()
}

fn sorted(mut ids: Vec<ItemId>) -> Vec<ItemId> {
    ids.sort();
    ids
}

#[tokio::test]
async fn a_walk_from_the_root_reaches_each_item_as_its_kind() {
    let (_cloud, library) = shelved().await;
    let root = library.root();
    assert_eq!(
        ids(root.children()),
        sorted(vec![id("box"), id("other"), id("loose")])
    );
    let mut documents = Vec::new();
    let mut inside = Vec::new();
    for entry in root.children() {
        match entry {
            Entry::Document(document) => documents.push(document.name().to_owned()),
            Entry::Folder(folder) => inside.extend(folder.children().map(|entry| entry.id())),
            Entry::Template(_) => {}
        }
    }
    assert_eq!(documents, ["loose"]);
    assert_eq!(inside, [id("inside")]);
    assert_eq!(library.trash().children().count(), 0);
}

#[tokio::test]
async fn an_id_finds_a_document_or_a_folder_and_not_the_other_kind() {
    let (_cloud, library) = shelved().await;
    assert_eq!(library.document(id("loose")).unwrap().name(), "loose");
    assert_eq!(library.folder(id("box")).unwrap().name(), "box");
    assert!(library.document(id("box")).is_none());
    assert!(library.folder(id("loose")).is_none());
    assert!(library.entry(id("nothing")).is_none());
    assert_matches!(library.entry(id("box")), Some(Entry::Folder(_)));
    assert_matches!(library.entry(id("loose")), Some(Entry::Document(_)));
}

#[tokio::test]
async fn a_document_reads_its_fields_and_where_it_sits() {
    let (_cloud, library) = shelved().await;
    let document = library.document(id("inside")).unwrap();
    assert_eq!(document.id(), id("inside"));
    assert_eq!(document.kind(), DocumentKind::Pdf);
    assert!(!document.starred());
    assert_eq!(document.top(), Top::Root);
    assert!(document.body_file(None).is_some());
    assert!(document.body_file(Some(BodyKind::Epub)).is_none());
    assert_ne!(document.files().len(), 0);
    let Location::Folder(parent) = document.parent() else {
        panic!("the document is in a folder");
    };
    assert_eq!(parent.id(), id("box"));
    assert_eq!(parent.name(), "box");
    assert_matches!(parent.parent(), Location::Root(_));
    assert_eq!(ids(document.parent().children()), [id("inside")]);
    assert_eq!(
        ids(parent.parent().children()),
        ids(library.root().children())
    );
    assert_eq!(
        document.body(None).await.unwrap().1,
        Bytes::from_static(b"pdf")
    );
}

#[tokio::test]
async fn an_object_keeps_reading_the_library_it_was_got_from() {
    let (_cloud, library) = shelved().await;
    let document = library.document(id("loose")).unwrap();
    let before = library.entries();
    document.rename("renamed").unwrap();
    document.star(true).unwrap();
    assert_eq!(document.name(), "loose");
    assert!(!document.starred());
    let again = library.document(id("loose")).unwrap();
    assert_eq!(again.name(), "renamed");
    assert!(again.starred());
    assert!(before.iter().all(|entry| entry.name() != "renamed"));
    assert_ne!(before.version(), library.entries().version());
}

#[tokio::test]
async fn an_item_moves_to_a_folder_the_root_and_the_trash() {
    let (_cloud, library) = shelved().await;
    let document = library.document(id("loose")).unwrap();
    let folder = library.folder(id("box")).unwrap();
    document.move_to(&folder).unwrap();
    assert_eq!(
        ids(library.folder(id("box")).unwrap().children()),
        sorted(vec![id("inside"), id("loose")])
    );
    document.move_to(library.root()).unwrap();
    assert_matches!(
        library.document(id("loose")).unwrap().parent(),
        Location::Root(_)
    );
    document.move_to(library.trash()).unwrap();
    assert_matches!(
        library.document(id("loose")).unwrap().parent(),
        Location::Trash(_)
    );
    let Location::Folder(beside) = library.document(id("inside")).unwrap().parent() else {
        panic!("the item is in a folder");
    };
    document.move_to(beside).unwrap();
    assert_eq!(library.folder(id("box")).unwrap().children().count(), 2);
}

#[tokio::test]
async fn an_edit_returns_the_item_as_it_is_after_the_edit() {
    let (_cloud, library) = shelved().await;
    let document = library.document(id("loose")).unwrap();
    let renamed = document.rename("read me").unwrap().star(true).unwrap();
    assert_eq!((renamed.name(), renamed.starred()), ("read me", true));
    assert_eq!((document.name(), document.starred()), ("loose", false));

    let folder = library.folder(id("box")).unwrap();
    let moved = renamed.move_to(&folder).unwrap();
    assert_matches!(moved.parent(), Location::Folder(parent) if parent.id() == id("box"));
    let trashed = moved.trash().unwrap();
    assert_eq!(trashed.top(), Top::Trash);
    let restored = trashed.restore_into(&folder).unwrap();
    assert_eq!(restored.top(), Top::Root);
    assert_matches!(restored.parent(), Location::Folder(parent) if parent.id() == id("box"));

    let entry = library.entry(id("box")).unwrap();
    assert_matches!(entry.rename("crate").unwrap(), Entry::Folder(folder) if folder.name() == "crate");
    let tagged = document.add_tag("work").await.unwrap();
    assert_eq!(tagged.name(), "read me");
}

#[tokio::test]
async fn a_listing_is_walked_by_value() {
    let (_cloud, library) = shelved().await;
    let mut names: Vec<String> = Vec::new();
    for entry in library.entries() {
        names.push(entry.name().to_owned());
    }
    names.sort();
    assert_eq!(names, ["box", "inside", "loose", "other"]);
    let backward: Vec<ItemId> = library
        .entries()
        .into_iter()
        .rev()
        .map(|entry| entry.id())
        .collect();
    let mut forward = backward.clone();
    forward.reverse();
    assert_eq!(forward, ids(library.entries().iter()));

    library
        .document(id("loose"))
        .unwrap()
        .add_tag("work")
        .await
        .unwrap();
    let tags: Vec<Box<str>> = library.tags().await.unwrap().into_iter().collect();
    assert_eq!(tags, [Box::from("work")]);
}

#[tokio::test]
async fn a_trashed_folder_takes_what_it_holds_and_is_restored() {
    let (_cloud, library) = shelved().await;
    let folder = library.folder(id("box")).unwrap();
    folder.trash().unwrap();
    assert_eq!(ids(library.trash().children()), [id("box")]);
    let trashed = library.folder(id("box")).unwrap();
    assert_eq!(ids(trashed.parent().children()), [id("box")]);
    let inside = library.document(id("inside")).unwrap();
    assert!(inside.top() == Top::Trash && !matches!(inside.parent(), Location::Trash(_)));

    let other = library.folder(id("other")).unwrap();
    let trashed = library.folder(id("box")).unwrap();
    assert_matches!(
        inside.restore_into(&trashed),
        Err(RestoreError::ParentInTrash { id: restored, parent })
            if restored == id("inside") && parent == id("box")
    );
    inside.restore_into(&other).unwrap();
    assert_eq!(library.document(id("inside")).unwrap().top(), Top::Root);
    folder.restore().unwrap();
    assert_matches!(
        library.folder(id("box")).unwrap().parent(),
        Location::Root(_)
    );
    assert_matches!(
        library.folder(id("box")).unwrap().restore(),
        Err(RestoreError::NotInTrash(kept)) if kept == id("box")
    );
    assert_matches!(
        library.document(id("loose")).unwrap().restore_into(&other),
        Err(RestoreError::NotInTrash(_))
    );
}

#[tokio::test]
async fn a_place_of_another_library_is_refused_and_the_trash_empties_from_its_object() {
    let (_cloud, library) = shelved().await;
    let (_, other) = shelved().await;
    let document = library.document(id("loose")).unwrap();
    let elsewhere = other.folder(id("other")).unwrap();
    assert_matches!(
        document.move_to(&elsewhere),
        Err(MoveError::ParentInOtherLibrary { id: moved, parent })
            if moved == document.id() && parent == elsewhere.id()
    );
    document.trash().unwrap();
    assert_matches!(
        document.restore_into(&elsewhere),
        Err(RestoreError::ParentInOtherLibrary { .. })
    );

    let inner = library.folder(id("box")).unwrap().create_folder("inner");
    assert_matches!(inner.parent(), Location::Folder(parent) if parent.id() == id("box"));
    inner.trash().unwrap();
    let mut purged: Vec<ItemId> = library.trash().purge().collect();
    purged.sort();
    let mut expected = vec![id("loose"), inner.id()];
    expected.sort();
    assert_eq!(purged, expected);
    assert!(library.document(id("loose")).is_none());
}

#[tokio::test]
async fn a_folder_cannot_go_inside_itself() {
    let (_cloud, library) = shelved().await;
    let outer = library.folder(id("box")).unwrap();
    let inner = outer.create_folder("inner");
    assert_matches!(
        outer.move_to(&inner),
        Err(MoveError::ParentInsideItem { .. })
    );
    assert_matches!(
        outer.move_to(&outer),
        Err(MoveError::ParentInsideItem { .. })
    );
}

#[tokio::test]
async fn a_folder_stored_under_a_document_is_not_inside_the_document_s_folder() {
    let (cloud, library) = shelved().await;
    let outer = library.folder(id("box")).unwrap();
    cloud.insert_item(
        id("under").text().as_str(),
        "under",
        Parent::Folder(id("inside")),
    );
    synced(&library).await;
    let under = library.folder(id("under")).unwrap();
    assert_eq!(under.top(), Top::Stray);
    let moved = outer.move_to(&under).unwrap();
    assert_matches!(moved.parent(), Location::Folder(parent) if parent.id() == id("under"));
}

#[tokio::test]
async fn a_document_moves_into_a_folder_stored_under_it() {
    let (cloud, library) = shelved().await;
    cloud.insert_item(
        id("under").text().as_str(),
        "under",
        Parent::Folder(id("loose")),
    );
    synced(&library).await;
    let under = library.folder(id("under")).unwrap();
    assert_eq!(under.top(), Top::Stray);
    let document = library.document(id("loose")).unwrap();
    let moved = document.move_to(&under).unwrap();
    assert_matches!(moved.parent(), Location::Folder(parent) if parent.id() == id("under"));
    let trashed = moved.trash().unwrap();
    let restored = trashed.restore_into(&under).unwrap();
    assert_matches!(restored.parent(), Location::Folder(parent) if parent.id() == id("under"));
}

#[tokio::test]
async fn an_item_purged_since_it_was_got_is_not_found() {
    let (_cloud, library) = shelved().await;
    let document = library.document(id("loose")).unwrap();
    let folder = library.folder(id("other")).unwrap();
    document.purge().unwrap();
    folder.purge().unwrap();
    assert!(library.document(id("loose")).is_none());
    assert_matches!(document.rename("late"), Err(NotHeld(gone)) if gone == id("loose"));
    assert_matches!(document.star(true), Err(NotHeld(_)));
    assert_matches!(document.trash(), Err(NotHeld(_)));
    assert_matches!(document.body(None).await, Err(BodyError::NotHeld(_)));
    let inside = library.document(id("inside")).unwrap();
    let moved = inside.move_to(&folder).unwrap();
    assert_eq!(
        moved.top(),
        Top::Stray,
        "a purged folder takes a move, which shows stray"
    );
    let trashed = moved.trash().unwrap();
    assert_eq!(trashed.restore_into(&folder).unwrap().top(), Top::Stray);
}

#[tokio::test]
async fn a_new_folder_and_a_new_document_come_back_as_objects() {
    let (_cloud, library) = shelved().await;
    let folder = library.root().create_folder("new");
    assert_eq!(folder.name(), "new");
    assert_matches!(folder.parent(), Location::Root(_));
    let options = DocumentOptions {
        starred: true,
        ..DocumentOptions::default()
    };
    let document = folder
        .create_document(
            "a book",
            DocumentBody::Given {
                body: &Bytes::from_static(b"the epub"),
                kind: BodyKind::Epub,
            },
            &options,
        )
        .await
        .unwrap();
    assert_eq!(document.name(), "a book");
    assert_eq!(document.kind(), DocumentKind::Epub);
    assert!(document.starred());
    assert_eq!(document.body_file(Some(BodyKind::Epub)).unwrap().size(), 8);
    assert_eq!(document.local_size_bytes().await.unwrap(), 8);
    assert_eq!(
        ids(library.folder(folder.id()).unwrap().children()),
        [document.id()]
    );
    assert_eq!(
        document.store_body(None).await.unwrap().size(),
        8,
        "held in the store until it is sent"
    );
}

#[tokio::test]
async fn an_item_in_a_folder_the_library_does_not_hold_is_listed_stray() {
    let cloud = FakeCloud::default();
    cloud.insert_item(
        id("lost").text().as_str(),
        "lost",
        Parent::Folder(id("nowhere")),
    );
    cloud.insert_item(id("kept").text().as_str(), "kept", Parent::Root);
    let library = library(&cloud);
    synced(&library).await;

    let entries = library.entries();
    assert_eq!(entries.len(), 2);
    assert!(!entries.is_empty());
    assert_eq!(ids(entries.iter()), sorted(vec![id("lost"), id("kept")]));
    let mut backward: Vec<ItemId> = Vec::new();
    for entry in &entries {
        backward.insert(0, entry.id());
    }
    assert_eq!(ids(entries.iter().rev()), backward);
    assert_eq!(ids(library.root().children()), [id("kept")]);
    assert_eq!(ids(library.stray().children()), [id("lost")]);
    let lost = library.folder(id("lost")).unwrap();
    assert_eq!(lost.top(), Top::Stray);
    assert_matches!(lost.parent(), Location::Missing(missing) if missing == id("nowhere"));
    assert_eq!(lost.parent().children().count(), 0);
    lost.move_to(library.root()).unwrap();
    assert_eq!(library.folder(id("lost")).unwrap().top(), Top::Root);
    assert_eq!(library.stray().children().count(), 0);
}

#[tokio::test]
async fn the_changes_after_a_version_come_as_objects_and_removed_ids() {
    let (_cloud, library) = shelved().await;
    let seen = library.entries().version();
    library
        .document(id("loose"))
        .unwrap()
        .rename("new")
        .unwrap();
    library.folder(id("other")).unwrap().purge().unwrap();
    let changes = library.changes_since(seen).unwrap();
    assert_eq!(changes.version(), library.version());
    let renamed: Vec<(ItemId, String)> = changes
        .changed()
        .map(|entry| (entry.id(), entry.name().to_owned()))
        .collect();
    assert_eq!(renamed, [(id("loose"), "new".to_owned())]);
    assert_eq!(changes.removed().collect::<Vec<_>>(), [id("other")]);
    assert!(library.changes_since(changes.version() + 1).is_none());
}

#[tokio::test]
async fn an_object_can_keep_a_shared_library() {
    let (_cloud, library) = shelved().await;
    let library = Arc::new(library);
    let document: Document<Arc<Library<TestEnv>>> = library.document(id("loose")).unwrap();
    let folder: Folder<Arc<Library<TestEnv>>> = library.folder(id("box")).unwrap();
    let borrowed: Option<Document<&Library<TestEnv>>> = (*library).document(id("loose"));
    assert!(borrowed.is_some());
    assert_eq!(library.stray().children().count(), 0);
    assert_eq!(library.conflicts().len(), 0);
    assert!(library.folder(id("loose")).is_none());
    document.move_to(&folder).unwrap();
    assert_eq!(folder.children().count(), 1, "as it was when got");
    assert_eq!(library.root().children().count(), 2);
    assert_eq!(library.trash().children().count(), 0);
    let entries = library.entries();
    assert_eq!(entries.len(), 4);
    let changes = library.changes_since(entries.version()).unwrap();
    assert_eq!(changes.changed().count(), 0);
    assert_matches!(library.entry(id("box")), Some(Entry::Folder(_)));
    drop((document, folder, entries, changes));
    assert_eq!(Arc::strong_count(&library), 1);
}
