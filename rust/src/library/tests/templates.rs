//! templates, listed, read offline, edited, made, moved and purged like other items

use super::{
    assert_sound, compacted_now, library, reopen, saved_by, saved_now, synced, this_install,
};
use crate::entities::{FileHash, ItemId, ItemKind, Parent};
use crate::fake::{FakeCloud, TestEnv, Unreachable, id};
use crate::files::{FileName, FileRole, Metadata, Orientation, Template};
use crate::library::{
    EditableFile, Entry, Handles as _, Library, LibraryOptions, LostReason, Place as _,
    SyncOptions, SyncOutcome,
};
use crate::link::test_platform;
use crate::platform::{MemoryStore, SavedState, Store};
use futures_util::future::{Either, select};
use std::assert_matches;
use std::pin::pin;

/// add a template `name` to the account, its definition named `name` too
fn insert_template(cloud: &FakeCloud, name: &str) {
    let metadata = Metadata::new_item_at(name, Parent::Root, ItemKind::Template, 1);
    cloud.insert_raw(id(name).text().as_str(), &metadata);
}

/// the account's definition of the template `item`
fn account_definition(cloud: &FakeCloud, item: ItemId) -> Template {
    let bytes = cloud
        .file(item.text().as_str(), &format!("{item}.template"))
        .expect("a .template");
    Template::parse(&bytes, 0).expect("a template definition")
}

/// write the account's definition of `item` as another device would, `edit`ed, dated `at`
fn edit_on_account(cloud: &FakeCloud, item: ItemId, at: u64, edit: impl FnOnce(&mut Template)) {
    let mut definition = account_definition(cloud, item);
    edit(&mut definition);
    cloud.put_file(
        item.text().as_str(),
        &format!("{item}.template"),
        definition.to_bytes(),
        at,
    );
}

/// the library's definition of the template `item`
async fn definition<B: Store<Error = Unreachable>>(
    library: &Library<TestEnv<B>>,
    item: ItemId,
) -> Template {
    library
        .template(item)
        .expect("a template")
        .definition()
        .await
        .expect("a readable definition")
}

#[tokio::test]
async fn templates_are_listed_and_handed_out_as_templates() {
    let cloud = FakeCloud::default();
    insert_template(&cloud, "grid");
    cloud.insert_item(id("folder").text().as_str(), "notes", Parent::Root);
    let library = library(&cloud);
    synced(&library).await;

    assert_eq!(library.entries().len(), 2);
    let template = library.template(id("grid")).expect("the template");
    assert_eq!(template.name(), "grid");
    assert!(
        template
            .parent()
            .children()
            .any(|entry| entry.id() == id("grid"))
    );
    assert_matches!(library.entry(id("grid")), Some(Entry::Template(_)));
    assert!(library.document(id("grid")).is_none());
    assert!(library.folder(id("grid")).is_none());
    assert!(library.template(id("folder")).is_none());
    assert!(
        library
            .root()
            .children()
            .any(|entry| matches!(entry, Entry::Template(_)))
    );
    assert!(
        template
            .files()
            .any(|file| *file.name() == FileName::Role(FileRole::Template))
    );
}

#[tokio::test]
async fn a_definition_is_read_offline_once_synced() {
    let cloud = FakeCloud::default();
    insert_template(&cloud, "grid");
    let library = library(&cloud);
    synced(&library).await;

    library.client().raw().clear_cache();
    let before = cloud.traffic().blob_reads;
    assert_eq!(definition(&library, id("grid")).await.name(), "grid");
    assert_eq!(
        cloud.traffic().blob_reads,
        before,
        "the sync stored the definition"
    );
    assert!(
        library
            .template(id("grid"))
            .unwrap()
            .local_size_bytes()
            .await
            .unwrap()
            > 0
    );
}

#[tokio::test]
async fn a_template_without_a_definition_is_skipped() {
    let cloud = FakeCloud::default();
    insert_template(&cloud, "grid");
    cloud.remove_file_ending(id("grid").text().as_str(), ".template");
    let library = library(&cloud);

    let outcome = synced(&library).await;
    assert_eq!(outcome.report().skipped(), [id("grid")]);
    assert!(library.template(id("grid")).unwrap().unreadable());
}

#[tokio::test]
async fn a_template_whose_definition_does_not_read_is_skipped() {
    let cloud = FakeCloud::default();
    insert_template(&cloud, "grid");
    let name = id("grid").text();
    cloud.put_file(
        name.as_str(),
        &format!("{name}.template"),
        b"[1]".to_vec(),
        2,
    );
    let library = library(&cloud);

    let outcome = synced(&library).await;
    assert_eq!(outcome.report().skipped(), [id("grid")]);
    assert!(library.template(id("grid")).unwrap().unreadable());
}

#[tokio::test]
async fn a_definition_is_read_again_only_when_the_account_changes_it() {
    let cloud = FakeCloud::default();
    insert_template(&cloud, "grid");
    let library = library(&cloud);
    synced(&library).await;

    library.client().raw().clear_cache();
    let before = cloud.traffic().blob_reads;
    synced(&library).await;
    assert_eq!(cloud.traffic().blob_reads, before, "nothing changed");

    edit_on_account(
        &cloud,
        id("grid"),
        crate::now_millis() + 1_000,
        |definition| {
            definition.set_author("tablet");
        },
    );
    let before = cloud.traffic().blob_reads;
    synced(&library).await;
    assert!(cloud.traffic().blob_reads > before);
    assert_eq!(definition(&library, id("grid")).await.author(), "tablet");
}

#[tokio::test]
async fn a_definition_edit_is_dated_when_its_setter_ran_not_when_it_was_put() {
    let cloud = FakeCloud::default();
    insert_template(&cloud, "grid");
    let library = library(&cloud);
    synced(&library).await;

    let template = library.template(id("grid")).unwrap();
    let mut edited = template.definition().await.unwrap();
    edited.set_author("here");
    // the account's change comes after the setter ran but before the put
    edit_on_account(
        &cloud,
        id("grid"),
        crate::now_millis() + 5_000,
        |definition| {
            definition.set_author("tablet");
        },
    );
    library.client().platform().advance(10_000);
    template.put_definition(&mut edited).await.unwrap();

    let outcome = synced(&library).await;
    assert_eq!(account_definition(&cloud, id("grid")).author(), "tablet");
    assert_eq!(definition(&library, id("grid")).await.author(), "tablet");
    let overwritten: Vec<&str> = outcome
        .report()
        .overwritten()
        .iter()
        .flat_map(crate::library::OverwrittenFields::fields)
        .collect();
    assert_eq!(overwritten, ["author"]);
}

#[tokio::test]
async fn a_definition_edit_shows_at_once_and_lands_on_the_next_sync() {
    let cloud = FakeCloud::default();
    insert_template(&cloud, "grid");
    let library = library(&cloud);
    synced(&library).await;

    let template = library.template(id("grid")).unwrap();
    let mut edited = template.definition().await.unwrap();
    edited
        .set_author("me")
        .set_items(vec![serde_json::json!({"type": "group"})]);
    template.put_definition(&mut edited).await.unwrap();
    assert!(!edited.has_edits(), "a put takes the edits as made");
    assert_eq!(definition(&library, id("grid")).await.author(), "me");
    assert_eq!(library.unsent(), 2);
    let before = account_definition(&cloud, id("grid"));
    assert_eq!(before.author(), "");

    assert_matches!(synced(&library).await, SyncOutcome::Synced { .. });
    assert_sound(&cloud);
    let landed = account_definition(&cloud, id("grid"));
    assert_eq!(landed.author(), "me");
    assert_eq!(landed.items(), [serde_json::json!({"type": "group"})]);
    assert_eq!(library.unsent(), 0);
    assert_eq!(definition(&library, id("grid")).await.author(), "me");

    // a put with nothing new queues nothing
    template.put_definition(&mut edited).await.unwrap();
    assert_eq!(library.unsent(), 0);
}

#[tokio::test]
async fn definition_edits_merge_with_the_account_s_field_by_field() {
    let cloud = FakeCloud::default();
    insert_template(&cloud, "grid");
    let library = library(&cloud);
    synced(&library).await;

    let template = library.template(id("grid")).unwrap();
    let mut edited = template.definition().await.unwrap();
    edited.set_author("me").set_template_version("1.1.0");
    template.put_definition(&mut edited).await.unwrap();
    // another device files it under lines, and sets the version later than here
    let later = crate::now_millis() + 10_000;
    edit_on_account(&cloud, id("grid"), later, |definition| {
        definition
            .set_categories(vec!["Lines".to_owned()])
            .set_template_version("2.0.0");
    });

    let outcome = synced(&library).await;
    let landed = account_definition(&cloud, id("grid"));
    assert_eq!(landed.author(), "me");
    assert_eq!(landed.categories(), ["Lines".to_owned()]);
    assert_eq!(
        landed.template_version(),
        "2.0.0",
        "of a field both changed, the later change wins"
    );
    let overwritten: Vec<&str> = outcome
        .report()
        .overwritten()
        .iter()
        .flat_map(crate::library::OverwrittenFields::fields)
        .collect();
    assert_eq!(overwritten, ["templateVersion"]);
    assert_eq!(definition(&library, id("grid")).await, landed);
}

#[tokio::test]
async fn a_definition_read_merges_in_a_newer_account_copy() {
    let cloud = FakeCloud::default();
    insert_template(&cloud, "grid");
    let library = library(&cloud);
    synced(&library).await;
    let template = library.template(id("grid")).unwrap();
    let mut edited = template.definition().await.unwrap();
    template
        .put_definition(edited.set_author("me"))
        .await
        .unwrap();
    // the account changes, and a sync that does not send yet reads it in
    let later = crate::now_millis() + 10_000;
    edit_on_account(&cloud, id("grid"), later, |definition| {
        definition.set_categories(vec!["Lines".to_owned()]);
    });
    cloud.steal_races(super::super::MAX_ATTEMPTS.into());
    assert_matches!(synced(&library).await, SyncOutcome::Contended { .. });

    let shown = definition(&library, id("grid")).await;
    assert_eq!(
        (shown.categories(), shown.author()),
        (&["Lines".to_owned()][..], "me")
    );
}

#[tokio::test]
async fn a_template_made_offline_is_sent_with_its_definition() {
    let cloud = FakeCloud::default();
    cloud.insert_item(id("folder").text().as_str(), "papers", Parent::Root);
    let library = library(&cloud);
    synced(&library).await;

    let folder = library.folder(id("folder")).unwrap();
    let mut made = Template::new("dots", Orientation::Landscape);
    made.set_author("me");
    let template = folder.create_template(&made).await.unwrap();
    assert_eq!(template.name(), "dots");
    assert_eq!(template.hash(), None);
    assert_eq!(definition(&library, template.id()).await.author(), "me");
    let mut edited = template.definition().await.unwrap();
    template
        .put_definition(edited.set_categories(vec!["Grids".to_owned()]))
        .await
        .unwrap();

    synced(&library).await;
    assert_sound(&cloud);
    let item = template.id();
    let metadata = cloud.metadata(item.text().as_str()).unwrap();
    assert_eq!(metadata.kind(), ItemKind::Template);
    assert_eq!(metadata.name(), "dots");
    assert_eq!(metadata.parent(), Parent::Folder(id("folder")));
    let landed = account_definition(&cloud, item);
    assert_eq!(
        (landed.author(), landed.categories()),
        ("me", &["Grids".to_owned()][..])
    );
    assert_eq!(
        cloud.file(item.text().as_str(), &format!("{item}.content")),
        Some(b"null".to_vec())
    );
    assert_eq!(library.unsent(), 0);
    let held = library.template(item).unwrap();
    assert!(held.hash().is_some());
    assert_eq!(definition(&library, item).await, landed);

    // a second library reads it as a template
    let other = super::library(&cloud);
    synced(&other).await;
    assert_eq!(definition(&other, item).await, landed);
}

#[tokio::test]
async fn a_template_is_renamed_starred_trashed_restored_and_purged() {
    let cloud = FakeCloud::default();
    insert_template(&cloud, "grid");
    let library = library(&cloud);
    synced(&library).await;
    let item = id("grid");
    let template = library.template(item).unwrap();

    let template = template.rename("my grid").unwrap().star(true).unwrap();
    synced(&library).await;
    let metadata = cloud.metadata(item.text().as_str()).unwrap();
    assert_eq!((metadata.name(), metadata.starred()), ("my grid", true));

    let template = template.trash().unwrap();
    assert!(library.trash().children().any(|entry| entry.id() == item));
    synced(&library).await;
    assert_eq!(
        cloud.metadata(item.text().as_str()).unwrap().parent(),
        Parent::Trash
    );

    template.restore().unwrap();
    synced(&library).await;
    assert_eq!(
        cloud.metadata(item.text().as_str()).unwrap().parent(),
        Parent::Root
    );

    library.template(item).unwrap().purge().unwrap();
    assert!(library.template(item).is_none());
    synced(&library).await;
    assert!(cloud.entry(item.text().as_str()).is_none());
    assert_sound(&cloud);
}

#[tokio::test]
async fn a_folder_purged_with_what_is_inside_takes_its_templates() {
    let cloud = FakeCloud::default();
    cloud.insert_item(id("folder").text().as_str(), "papers", Parent::Root);
    let library = library(&cloud);
    synced(&library).await;
    let folder = library.folder(id("folder")).unwrap();
    let made = Template::new("dots", Orientation::Portrait);
    let template = folder.create_template(&made).await.unwrap();
    synced(&library).await;

    let mut purged = folder.purge_all().unwrap();
    assert!(purged.any(|purged| purged == template.id()));
    synced(&library).await;
    assert_eq!(cloud.named_items().len(), 0);
}

#[tokio::test]
async fn templates_and_their_edits_survive_a_save_and_load() {
    let cloud = FakeCloud::default();
    insert_template(&cloud, "grid");
    let blobs = MemoryStore::new();
    let saved: SavedState;
    let made_id;
    {
        let library = reopen(
            &cloud,
            &blobs,
            &SavedState::default(),
            &LibraryOptions::default(),
            this_install(),
        );
        synced(&library).await;
        let template = library.template(id("grid")).unwrap();
        let mut edited = template.definition().await.unwrap();
        template
            .put_definition(edited.set_author("me"))
            .await
            .unwrap();
        let made = Template::new("dots", Orientation::Portrait);
        made_id = library.root().create_template(&made).await.unwrap().id();
        saved = saved_now(&library);
    }

    let reopened = reopen(
        &cloud,
        &blobs,
        &saved,
        &LibraryOptions::default(),
        this_install(),
    );
    assert!(reopened.template(id("grid")).is_some());
    assert!(reopened.template(made_id).is_some());
    assert_eq!(definition(&reopened, id("grid")).await.author(), "me");
    assert_eq!(definition(&reopened, made_id).await.name(), "dots");

    synced(&reopened).await;
    assert_sound(&cloud);
    assert_eq!(account_definition(&cloud, id("grid")).author(), "me");
    assert_eq!(account_definition(&cloud, made_id).name(), "dots");

    let compacted = reopen(
        &cloud,
        &blobs,
        &compacted_now(&reopened),
        &LibraryOptions::default(),
        this_install(),
    );
    assert!(compacted.template(made_id).is_some());
    assert_eq!(definition(&compacted, id("grid")).await.author(), "me");
}

#[tokio::test]
async fn a_pruned_store_keeps_each_template_s_definition() {
    let cloud = FakeCloud::default();
    insert_template(&cloud, "grid");
    let library = library(&cloud);
    synced(&library).await;

    library.prune_store().await.unwrap();
    library.client().raw().clear_cache();
    let before = cloud.traffic().blob_reads;
    assert_eq!(definition(&library, id("grid")).await.name(), "grid");
    assert_eq!(cloud.traffic().blob_reads, before);
}

#[tokio::test]
async fn a_later_definition_edit_here_wins_over_an_earlier_one_there() {
    let cloud = FakeCloud::default();
    insert_template(&cloud, "grid");
    let library = library(&cloud);
    synced(&library).await;
    let earlier = crate::now_millis();
    library.client().platform().advance(10_000);

    let template = library.template(id("grid")).unwrap();
    let mut edited = template.definition().await.unwrap();
    template
        .put_definition(edited.set_author("here"))
        .await
        .unwrap();
    edit_on_account(&cloud, id("grid"), earlier, |definition| {
        definition.set_author("there");
    });

    let outcome = synced(&library).await;
    assert_eq!(account_definition(&cloud, id("grid")).author(), "here");
    assert_eq!(outcome.report().overwritten().len(), 1);
}

#[tokio::test]
async fn a_template_deleted_elsewhere_with_edits_here_is_put_back() {
    let cloud = FakeCloud::default();
    insert_template(&cloud, "grid");
    let library = library(&cloud);
    synced(&library).await;
    let template = library.template(id("grid")).unwrap();
    let mut edited = template.definition().await.unwrap();
    template
        .put_definition(edited.set_author("me"))
        .await
        .unwrap();
    cloud.remove_item(id("grid").text().as_str());

    let outcome = synced(&library).await;
    assert_eq!(outcome.report().recovered(), [id("grid")]);
    assert_sound(&cloud);
    let metadata = cloud.metadata(id("grid").text().as_str()).unwrap();
    assert_eq!(metadata.kind(), ItemKind::Template);
    assert_eq!(account_definition(&cloud, id("grid")).author(), "me");
    assert!(library.template(id("grid")).is_some());
}

#[tokio::test]
async fn a_definition_reads_and_edits_with_the_account_out_of_reach() {
    let cloud = FakeCloud::default();
    insert_template(&cloud, "grid");
    let library = library(&cloud);
    synced(&library).await;
    library.client().raw().clear_cache();
    cloud.fail_requests(u64::MAX);

    let template = library.template(id("grid")).unwrap();
    let mut edited = template.definition().await.unwrap();
    assert_eq!(edited.name(), "grid");
    let template = template
        .put_definition(edited.set_author("me"))
        .await
        .unwrap();
    assert_eq!(template.definition().await.unwrap().author(), "me");

    cloud.fail_requests(0);
    synced(&library).await;
    assert_eq!(account_definition(&cloud, id("grid")).author(), "me");
}

#[tokio::test]
async fn definition_edits_wait_while_the_account_s_copy_does_not_read() {
    let cloud = FakeCloud::default();
    insert_template(&cloud, "grid");
    let library = library(&cloud);
    synced(&library).await;
    let template = library.template(id("grid")).unwrap();
    let mut edited = template.definition().await.unwrap();
    template
        .put_definition(edited.set_author("me"))
        .await
        .unwrap();
    let name = id("grid").text();
    let good = account_definition(&cloud, id("grid"));
    let file = format!("{name}.template");
    cloud.put_file(name.as_str(), &file, b"[1]".to_vec(), crate::now_millis());

    let outcome = synced(&library).await;
    assert_eq!(outcome.report().skipped(), [id("grid")]);
    assert_eq!(library.unsent(), 1);

    cloud.put_file(name.as_str(), &file, good.to_bytes(), crate::now_millis());
    synced(&library).await;
    assert_eq!(library.unsent(), 0);
    assert_eq!(account_definition(&cloud, id("grid")).author(), "me");
}

#[tokio::test]
async fn definition_edits_on_a_copy_that_does_not_read_are_kept_as_a_conflict() {
    let cloud = FakeCloud::default();
    insert_template(&cloud, "grid");
    let library = library(&cloud);
    synced(&library).await;
    let template = library.template(id("grid")).unwrap();
    let mut edited = template.definition().await.unwrap();
    template
        .put_definition(edited.set_author("me"))
        .await
        .unwrap();
    // the edits rest on a stored copy that is no `.template`
    let damaged = bytes::Bytes::from_static(b"not json");
    let anchor = FileHash::of(&damaged);
    library.store().put_now(anchor, damaged);
    crate::poison::lock(&library.state)
        .ledger
        .anchor(crate::library::document::Pending {
            id: id("grid"),
            file: EditableFile::Template,
            edits: crate::library::document::FileEdits {
                anchor,
                merged_with: None,
                changed_at: 0,
                ops: crate::library::document::Ops::new(),
                sent: Vec::new(),
                list: 0,
            },
        });

    let outcome = synced(&library).await;
    assert_eq!(outcome.report().conflicts.len(), 1);
    assert_eq!(account_definition(&cloud, id("grid")).author(), "");
    let kept = library.conflicts().next().unwrap();
    assert_eq!(kept.file().id, id("grid"));
    assert_eq!(kept.file().file, EditableFile::Template);
    assert!(kept.discard());
    assert_eq!(library.conflicts().len(), 0);
    assert_eq!(library.unsent(), 0);
}

#[tokio::test]
async fn a_rename_sent_while_definition_edits_are_held_back_names_the_account_s_definition() {
    let cloud = FakeCloud::default();
    insert_template(&cloud, "grid");
    let library = library(&cloud);
    synced(&library).await;
    // the edits rest on a stored copy that is no `.template`
    let damaged = bytes::Bytes::from_static(b"not json");
    let anchor = FileHash::of(&damaged);
    library.store().put_now(anchor, damaged);
    crate::poison::lock(&library.state)
        .ledger
        .anchor(crate::library::document::Pending {
            id: id("grid"),
            file: EditableFile::Template,
            edits: crate::library::document::FileEdits {
                anchor,
                merged_with: None,
                changed_at: 0,
                ops: crate::library::document::Ops::new(),
                sent: Vec::new(),
                list: 0,
            },
        });
    library
        .template(id("grid"))
        .unwrap()
        .rename("lines")
        .unwrap();

    let outcome = synced(&library).await;
    assert_eq!(outcome.report().conflicts.len(), 1);
    assert_sound(&cloud);
    let metadata = cloud.metadata(id("grid").text().as_str()).unwrap();
    assert_eq!(metadata.name(), "lines");
    assert_eq!(account_definition(&cloud, id("grid")).name(), "lines");
    library.client().raw().clear_cache();
    let before = cloud.traffic().blob_reads;
    synced(&library).await;
    // the indexes, and not the `.template` the rename wrote, which the library already holds
    assert_eq!(cloud.traffic().blob_reads - before, 2);
    let before = cloud.traffic().blob_reads;
    assert_eq!(definition(&library, id("grid")).await.name(), "lines");
    assert_eq!(cloud.traffic().blob_reads, before, "the store holds it");
}

/// the fields the report of `outcome` lists as overwritten
fn overwritten(outcome: &SyncOutcome) -> Vec<&str> {
    outcome
        .report()
        .overwritten()
        .iter()
        .flat_map(crate::library::OverwrittenFields::fields)
        .collect()
}

#[tokio::test]
async fn a_put_keeps_a_later_account_edit_a_sync_brought_in() {
    let cloud = FakeCloud::default();
    insert_template(&cloud, "grid");
    let library = library(&cloud);
    synced(&library).await;
    let template = library.template(id("grid")).unwrap();
    let mut edited = template.definition().await.unwrap();
    edited.set_author("here");
    library.client().platform().advance(50);
    edit_on_account(&cloud, id("grid"), crate::now_millis(), |definition| {
        definition.set_author("tablet");
    });
    library.client().platform().advance(10);
    synced(&library).await;
    library.client().platform().advance(40);

    template.put_definition(&mut edited).await.unwrap();
    assert_eq!(
        edited.author(),
        "tablet",
        "the put shows what the library has"
    );
    assert!(!edited.has_edits());
    assert_eq!(library.unsent(), 0, "the losing edit is not queued");
    assert_eq!(definition(&library, id("grid")).await.author(), "tablet");

    let outcome = synced(&library).await;
    assert_eq!(account_definition(&cloud, id("grid")).author(), "tablet");
    assert_eq!(overwritten(&outcome), ["author"]);
}

#[tokio::test]
async fn fields_a_put_found_overwritten_are_reported_after_a_restart() {
    for compacted in [false, true] {
        let cloud = FakeCloud::default();
        insert_template(&cloud, "grid");
        let blobs = MemoryStore::new();
        let options = LibraryOptions::default();
        let library = reopen(
            &cloud,
            &blobs,
            &SavedState::default(),
            &options,
            this_install(),
        );
        synced(&library).await;
        let template = library.template(id("grid")).unwrap();
        let mut edited = template.definition().await.unwrap();
        edited.set_author("here");
        library.client().platform().advance(50);
        edit_on_account(&cloud, id("grid"), crate::now_millis(), |definition| {
            definition.set_author("tablet");
        });
        library.client().platform().advance(10);
        synced(&library).await;
        template.put_definition(&mut edited).await.unwrap();
        let saved = if compacted {
            compacted_now(&library)
        } else {
            saved_now(&library)
        };
        drop(library);

        let reopened = reopen(&cloud, &blobs, &saved, &options, this_install());
        let outcome = synced(&reopened).await;
        assert_eq!(overwritten(&outcome), ["author"], "compacted: {compacted}");
        let outcome = synced(&reopened).await;
        assert!(overwritten(&outcome).is_empty(), "reported once");
        let again = reopen(
            &cloud,
            &blobs,
            &saved_now(&reopened),
            &options,
            this_install(),
        );
        let outcome = synced(&again).await;
        assert!(
            overwritten(&outcome).is_empty(),
            "the report is saved as given"
        );
    }
}

#[tokio::test]
async fn a_put_of_an_edit_made_after_the_account_s_wins() {
    let cloud = FakeCloud::default();
    insert_template(&cloud, "grid");
    let library = library(&cloud);
    synced(&library).await;
    let template = library.template(id("grid")).unwrap();
    let mut edited = template.definition().await.unwrap();
    library.client().platform().advance(50);
    edit_on_account(&cloud, id("grid"), crate::now_millis(), |definition| {
        definition.set_author("tablet");
    });
    library.client().platform().advance(10);
    synced(&library).await;
    library.client().platform().advance(40);

    template
        .put_definition(edited.set_author("here"))
        .await
        .unwrap();
    let outcome = synced(&library).await;
    assert_eq!(account_definition(&cloud, id("grid")).author(), "here");
    assert_eq!(overwritten(&outcome), ["author"], "both changed it");
}

#[tokio::test]
async fn a_definition_s_clock_ahead_does_not_date_the_library_s_edits() {
    let cloud = FakeCloud::default();
    insert_template(&cloud, "grid");
    let library = library(&cloud);
    synced(&library).await;
    let ahead = crate::now_millis() + 1_000_000_000;
    let template = library.template(id("grid")).unwrap();
    let mut edited = template.definition().await.unwrap();
    let before = crate::now_millis();
    test_platform::set_now(ahead);
    edited.set_author("here");
    test_platform::set_now(before);

    template.put_definition(&mut edited).await.unwrap();
    library.root().create_folder("later");
    synced(&library).await;
    let metadata = cloud.metadata(id("grid").text().as_str()).unwrap();
    assert_eq!(account_definition(&cloud, id("grid")).author(), "here");
    assert!(metadata.last_modified() < ahead);
    let folder = library
        .root()
        .children()
        .find(|entry| entry.name() == "later")
        .unwrap();
    let folder = cloud.metadata(folder.id().text().as_str()).unwrap();
    assert!(
        folder.last_modified() < ahead,
        "later stamps follow the clock"
    );
}

#[tokio::test]
async fn a_definition_s_clock_ahead_does_not_win_over_a_later_account_edit() {
    let cloud = FakeCloud::default();
    insert_template(&cloud, "grid");
    let library = library(&cloud);
    synced(&library).await;
    let ahead = crate::now_millis() + 1_000_000_000;
    let template = library.template(id("grid")).unwrap();
    let mut edited = template.definition().await.unwrap();
    let before = crate::now_millis();
    test_platform::set_now(ahead);
    edited.set_author("here");
    test_platform::set_now(before);
    // the tablet's clock runs ahead of the library's too, but not as far
    edit_on_account(
        &cloud,
        id("grid"),
        crate::now_millis() + 5_000,
        |definition| {
            definition.set_author("tablet");
        },
    );
    synced(&library).await;
    library.client().platform().advance(1_000);

    template.put_definition(&mut edited).await.unwrap();
    assert_eq!(edited.author(), "tablet", "the edit counts as made now");
    assert_eq!(library.unsent(), 0);
    let outcome = synced(&library).await;
    assert_eq!(account_definition(&cloud, id("grid")).author(), "tablet");
    assert_eq!(overwritten(&outcome), ["author"]);
}

#[tokio::test]
async fn a_put_breaks_a_tie_in_time_as_a_sync_does() {
    let cloud = FakeCloud::default();
    insert_template(&cloud, "grid");
    let library = library(&cloud);
    synced(&library).await;
    let at = crate::now_millis() + 1_000;
    let template = library.template(id("grid")).unwrap();
    let mut edited = template.definition().await.unwrap();
    let before = crate::now_millis();
    test_platform::set_now(at);
    edited.set_author("zed");
    test_platform::set_now(before);
    edit_on_account(&cloud, id("grid"), at, |definition| {
        definition.set_author("tablet");
    });
    library.client().platform().advance(2_000);
    synced(&library).await;

    template.put_definition(&mut edited).await.unwrap();
    assert_eq!(edited.author(), "zed", "the greater json text wins a tie");
    synced(&library).await;
    assert_eq!(account_definition(&cloud, id("grid")).author(), "zed");
}

#[tokio::test]
async fn renaming_a_template_names_its_definition() {
    let cloud = FakeCloud::default();
    insert_template(&cloud, "grid");
    let library = library(&cloud);
    synced(&library).await;

    let template = library
        .template(id("grid"))
        .unwrap()
        .rename("lines")
        .unwrap();
    assert_eq!(template.definition().await.unwrap().name(), "lines");
    synced(&library).await;
    assert_sound(&cloud);
    let metadata = cloud.metadata(id("grid").text().as_str()).unwrap();
    assert_eq!(metadata.name(), "lines");
    assert_eq!(account_definition(&cloud, id("grid")).name(), "lines");
    library.client().raw().clear_cache();
    let before = cloud.traffic().blob_reads;
    assert_eq!(definition(&library, id("grid")).await.name(), "lines");
    assert_eq!(cloud.traffic().blob_reads, before, "the store holds it");
}

#[tokio::test]
async fn a_definition_put_with_a_new_name_renames_the_template() {
    let cloud = FakeCloud::default();
    insert_template(&cloud, "grid");
    let library = library(&cloud);
    synced(&library).await;

    let template = library.template(id("grid")).unwrap();
    let mut edited = template.definition().await.unwrap();
    let template = template
        .put_definition(edited.set_name("lines").set_author("me"))
        .await
        .unwrap();
    assert_eq!(template.name(), "lines");
    synced(&library).await;
    let metadata = cloud.metadata(id("grid").text().as_str()).unwrap();
    assert_eq!(metadata.name(), "lines");
    let landed = account_definition(&cloud, id("grid"));
    assert_eq!((landed.name(), landed.author()), ("lines", "me"));
}

#[tokio::test]
async fn a_rename_elsewhere_names_the_definition_here() {
    let cloud = FakeCloud::default();
    insert_template(&cloud, "grid");
    let library = library(&cloud);
    synced(&library).await;
    // as the tablet renames: the `.metadata` alone
    let later = crate::now_millis() + 1_000;
    cloud.edit_metadata(id("grid").text().as_str(), |metadata| {
        metadata.name = "lines".to_owned();
        metadata.last_modified = later;
    });

    synced(&library).await;
    assert_eq!(definition(&library, id("grid")).await.name(), "lines");
    library.client().platform().advance(10_000);
    let template = library.template(id("grid")).unwrap();
    let mut edited = template.definition().await.unwrap();
    template
        .put_definition(edited.set_author("me"))
        .await
        .unwrap();
    synced(&library).await;
    let landed = account_definition(&cloud, id("grid"));
    assert_eq!((landed.name(), landed.author()), ("lines", "me"));
    let metadata = cloud.metadata(id("grid").text().as_str()).unwrap();
    assert_eq!(metadata.name(), "lines");
}

#[tokio::test]
async fn a_rename_here_and_a_later_one_there_settle_on_the_later() {
    let cloud = FakeCloud::default();
    insert_template(&cloud, "grid");
    let library = library(&cloud);
    synced(&library).await;
    let template = library.template(id("grid")).unwrap();
    let mut edited = template.definition().await.unwrap();
    edited.set_name("here");
    let later = crate::now_millis() + 1_000;
    cloud.edit_metadata(id("grid").text().as_str(), |metadata| {
        metadata.name = "there".to_owned();
        metadata.last_modified = later;
    });
    library.client().platform().advance(2_000);
    synced(&library).await;

    let template = template.put_definition(&mut edited).await.unwrap();
    assert_eq!(template.name(), "there");
    assert_eq!(edited.name(), "there");
    assert_eq!(library.unsent(), 0);
    let outcome = synced(&library).await;
    assert_eq!(overwritten(&outcome), ["name"]);
    let metadata = cloud.metadata(id("grid").text().as_str()).unwrap();
    assert_eq!(metadata.name(), "there");
    assert_eq!(definition(&library, id("grid")).await.name(), "there");
}

#[tokio::test]
async fn a_changed_template_s_content_stub_is_not_read() {
    let cloud = FakeCloud::default();
    insert_template(&cloud, "grid");
    let library = library(&cloud);
    synced(&library).await;
    edit_on_account(
        &cloud,
        id("grid"),
        crate::now_millis() + 1_000,
        |definition| {
            definition.set_author("tablet");
        },
    );
    library.client().raw().clear_cache();

    let before = cloud.traffic().blob_reads;
    synced(&library).await;
    // the root index, the item's index, its `.metadata` and its `.template`
    assert_eq!(cloud.traffic().blob_reads - before, 4);
    assert_eq!(definition(&library, id("grid")).await.author(), "tablet");
}

/// a library with a template made while a sync read the account, before it was saved, once the
/// sync's write is answered, or is not if `killed`
async fn made_while_reading<'blobs>(
    cloud: &FakeCloud,
    blobs: &'blobs MemoryStore<Unreachable>,
    killed: bool,
) -> (Library<TestEnv<&'blobs MemoryStore<Unreachable>>>, ItemId) {
    let library = reopen(
        cloud,
        blobs,
        &SavedState::default(),
        &LibraryOptions::default(),
        this_install(),
    );
    synced(&library).await;
    let folder = cloud.insert_item(id("folder").text().as_str(), "papers", Parent::Root);
    cloud.stall_reads_of(folder);
    library.root().create_folder("mine");
    let item;
    {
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
        let made = Template::new("dots", Orientation::Landscape);
        item = library
            .create_template_in(&made, Parent::Root)
            .await
            .unwrap()
            .0;
        cloud.let_go(folder);
        if killed {
            cloud.hold_root_answer();
            let waits = pin!(cloud.root_write_waits());
            assert!(matches!(select(sync, waits).await, Either::Right(_)));
        } else {
            sync.await.unwrap();
        }
    }
    (library, item)
}

#[tokio::test]
async fn a_template_made_while_a_sync_reads_is_sent_whole_by_the_next() {
    let cloud = FakeCloud::default();
    let blobs = MemoryStore::new();
    let (library, item) = made_while_reading(&cloud, &blobs, false).await;
    assert_eq!(cloud.entry(item.text().as_str()), None);
    assert_eq!(library.unsent(), 2);

    let sent = synced(&library).await;
    assert_eq!(sent.report().skipped(), []);
    assert_eq!(account_definition(&cloud, item).name(), "dots");
    assert_eq!(library.unsent(), 0);
}

#[tokio::test]
async fn a_kill_after_a_sync_leaves_no_template_without_its_definition() {
    let cloud = FakeCloud::default();
    let blobs = MemoryStore::new();
    let (library, item) = made_while_reading(&cloud, &blobs, true).await;
    assert_eq!(cloud.entry(item.text().as_str()), None);
    let saved = saved_by(&library);
    drop(library);
    cloud.answer_root_write();

    let again = reopen(
        &cloud,
        &blobs,
        &saved,
        &LibraryOptions::default(),
        this_install(),
    );
    let report = synced(&again).await.report().clone();
    assert_eq!(report.skipped(), []);
}

#[tokio::test]
async fn a_template_sent_without_its_definition_gets_it_from_the_device_that_made_it() {
    let cloud = FakeCloud::default();
    let library = library(&cloud);
    synced(&library).await;
    let made = Template::new("dots", Orientation::Landscape);
    let item = library
        .create_template_in(&made, Parent::Root)
        .await
        .unwrap()
        .0;
    // as an earlier version sent it
    let metadata = Metadata::new_item_at("dots", Parent::Root, ItemKind::Template, 1);
    let name = item.text();
    cloud.insert_raw(name.as_str(), &metadata);
    cloud.remove_file_ending(name.as_str(), ".template");

    let sent = synced(&library).await;
    assert_eq!(sent.report().skipped(), []);
    assert_eq!(account_definition(&cloud, item).name(), "dots");
    assert_eq!(library.unsent(), 0);
    synced(&library).await;
    assert_eq!(definition(&library, item).await.name(), "dots");
}

#[tokio::test]
async fn a_template_whose_definition_the_store_lost_is_given_up() {
    let cloud = FakeCloud::default();
    let blobs = MemoryStore::new();
    let library = reopen(
        &cloud,
        &blobs,
        &SavedState::default(),
        &LibraryOptions::default(),
        this_install(),
    );
    synced(&library).await;
    let made = Template::new("dots", Orientation::Landscape);
    let item = library
        .create_template_in(&made, Parent::Root)
        .await
        .unwrap()
        .0;
    library.root().create_folder("mine");
    blobs.clear().await.unwrap();

    let sent = synced(&library).await;
    assert_eq!(cloud.entry(item.text().as_str()), None);
    let lost: Vec<_> = sent.report().lost_edits().iter().collect();
    assert_eq!(lost.len(), 1, "{lost:?}");
    assert_eq!((lost[0].id(), lost[0].reason()), (item, LostReason::NoBody));
    assert_eq!(sent.report().skipped(), []);
    assert!(library.template(item).is_none());
    assert_eq!(library.unsent(), 0);
    let names: Vec<_> = cloud
        .named_items()
        .into_iter()
        .map(|named| named.1)
        .collect();
    assert_eq!(names, ["mine"], "every other edit goes");
    assert_eq!(synced(&library).await.report().skipped(), []);
}
