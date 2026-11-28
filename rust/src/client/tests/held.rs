//! tests of files read through a client and pushed or pulled back

use super::{assert_sound, client, document_with_a_page, insert_template, named_client};
use crate::ClientFiles as _;
use crate::entities::{Destination, PageId};
use crate::error::{AddError, PullAllError, PushAllError, PushError};
use crate::fake::{FakeCloud, TestEnv, from_session, given_session, options};
use crate::files::PagePosition;
use crate::files::page::DeviceModel;
use crate::{Client, ClientContent, ClientOptions, OnConflict};
use std::sync::Arc;

/// the names of a folder's tags
fn tags(content: &crate::files::FolderContent) -> Vec<String> {
    content
        .tags()
        .into_iter()
        .flat_map(crate::files::Tags::names)
        .map(str::to_owned)
        .collect()
}

#[tokio::test]
async fn a_push_that_fails_on_a_newer_copy_leaves_the_file_and_its_reference() {
    let cloud = FakeCloud::default();
    let api = client(&cloud);
    let folder = api.create_folder("shelf", Destination::Root).await.unwrap();
    let mut metadata = api.metadata(folder).await.unwrap();
    metadata.set_starred(true);
    let renamed = api.rename(folder, "theirs").await.unwrap();

    let error = metadata.push(OnConflict::default()).await.unwrap_err();
    assert!(
        matches!(error, PushError::HashChanged { current } if current == renamed),
        "{error:?}"
    );
    assert_eq!(metadata.item(), folder);
    assert!(metadata.has_edits() && metadata.starred());
    assert_eq!(metadata.name(), "shelf");
}

#[tokio::test]
async fn an_unedited_definition_moves_on_with_the_rename_a_batch_wrote() {
    let cloud = FakeCloud::default();
    let api = client(&cloud);
    let template = insert_template(&cloud, "grid");
    let mut definition = api.template(template).await.unwrap();
    let mut metadata = api.metadata(template).await.unwrap();
    metadata.set_name("lines");
    let mut batch = api.batch();
    batch
        .add(&mut metadata)
        .unwrap()
        .add(&mut definition)
        .unwrap();
    batch.push(OnConflict::Fail).await.unwrap();
    assert_eq!(definition.name(), "lines");
    assert!(!definition.has_edits());
    let written = definition.item();
    api.star(written, true).await.unwrap();

    definition.set_author("me");
    let pushed = definition.push(OnConflict::Fail).await;
    assert!(pushed.is_ok(), "{pushed:?}");
    let read = api.template(definition.item()).await.unwrap();
    assert_eq!((read.name(), read.author()), ("lines", "me"));
}

#[tokio::test]
async fn a_push_after_another_client_wrote_sends_each_file_once() {
    let cloud = FakeCloud::default();
    let api = client(&cloud);
    let other = named_client(&cloud, 1_000, "tablet", "elsewhere");
    let folder = api.create_folder("shelf", Destination::Root).await.unwrap();
    let mut content = api.content(folder).await.unwrap();
    content.add_tag("ours");
    other
        .create_folder("theirs", Destination::Root)
        .await
        .unwrap();

    let before = cloud.traffic();
    content.push(OnConflict::Fail).await.unwrap();
    let after = cloud.traffic();
    assert_eq!(after.root_writes - before.root_writes, 1);
    // the `.content`, the `.metadata`, the item's index and the root index
    assert_eq!(after.blob_writes - before.blob_writes, 4);
    assert_sound(&cloud);
}

#[tokio::test]
async fn a_cache_dump_gives_back_the_bytes_uploaded() {
    let cloud = FakeCloud::default();
    let api = client(&cloud);
    let folder = api.create_folder("shelf", Destination::Root).await.unwrap();
    let staged = api.raw().stage_text(
        folder.id(),
        crate::files::FileName::from(crate::files::FileRole::PageData),
        vec![0xffu8, 0xfe],
    );
    let file = staged.item_file().unwrap();
    api.raw().upload(staged).await.unwrap();
    let dump = api.raw().dump_cache();
    let other = client(&cloud);
    assert!(other.raw().load_cache(&dump));
    let read = other.raw().blob(&file).await.unwrap();
    assert_eq!(&read[..], &[0xffu8, 0xfe]);
}

#[tokio::test]
async fn a_push_that_merges_keeps_the_edits_made_on_both_sides() {
    let cloud = FakeCloud::default();
    let api = client(&cloud);
    let other = named_client(&cloud, 1_000, "tablet", "elsewhere");
    let folder = api.create_folder("shelf", Destination::Root).await.unwrap();
    let mut ours = api.content(folder).await.unwrap();
    ours.add_tag("ours");
    let mut theirs = other.content(folder).await.unwrap();
    theirs.add_tag("theirs");
    theirs.push(OnConflict::Fail).await.unwrap();

    let written = ours.push(OnConflict::Merge).await.unwrap();
    assert_sound(&cloud);
    assert_eq!(ours.item(), written);
    assert!(!ours.has_edits());
    let read = tags(&api.content(written).await.unwrap());
    assert_eq!(read.len(), 2, "{read:?}");
    assert!(read.contains(&"ours".to_owned()) && read.contains(&"theirs".to_owned()));
}

#[tokio::test]
async fn a_push_with_no_merges_left_fails_and_leaves_the_file_as_it_was() {
    let cloud = FakeCloud::default();
    let options = ClientOptions {
        max_generation_retries: 0,
        ..options()
    };
    let api = from_session(TestEnv::new(cloud.clone()), given_session(), &options);
    let folder = api.create_folder("shelf", Destination::Root).await.unwrap();
    let mut content = api.content(folder).await.unwrap();
    content.add_tag("ours");
    let mut theirs = api.content(folder).await.unwrap();
    theirs.add_tag("theirs");
    theirs.push(OnConflict::Fail).await.unwrap();

    let error = content.push(OnConflict::Merge).await.unwrap_err();
    assert!(matches!(error, PushError::HashChanged { .. }), "{error:?}");
    assert_eq!(content.item(), folder);
    assert_eq!(tags(&content), ["ours"]);
}

#[tokio::test]
async fn a_pull_merges_the_account_s_copy_and_moves_the_reference_on() {
    let cloud = FakeCloud::default();
    let api = client(&cloud);
    let folder = api.create_folder("shelf", Destination::Root).await.unwrap();
    let mut metadata = api.metadata(folder).await.unwrap();
    api.platform().advance(1_000);
    metadata.set_starred(true);
    api.platform().advance(1_000);
    let renamed = api.rename(folder, "theirs").await.unwrap();

    metadata.pull().await.unwrap();
    assert_eq!(metadata.item(), renamed);
    assert_eq!((metadata.name(), metadata.starred()), ("theirs", true));
    let written = metadata.push(OnConflict::Fail).await.unwrap();
    let read = api.metadata(written).await.unwrap();
    assert_eq!((read.name(), read.starred()), ("theirs", true));
}

#[tokio::test]
async fn a_template_s_definition_pushes_its_edits_merged_onto_a_rename() {
    let cloud = FakeCloud::default();
    let api = client(&cloud);
    let template = insert_template(&cloud, "grid");
    let mut definition = api.template(template).await.unwrap();
    definition.set_author("me");
    api.rename(template, "lines").await.unwrap();

    let written = definition.push(OnConflict::Merge).await.unwrap();
    assert_sound(&cloud);
    let read = api.template(written).await.unwrap();
    assert_eq!((read.author(), read.name()), ("me", "lines"));
}

#[tokio::test]
async fn a_file_given_back_puts_through_the_client() {
    let cloud = FakeCloud::default();
    let api = client(&cloud);
    let folder = api.create_folder("shelf", Destination::Root).await.unwrap();
    let (item, mut content) = api.content(folder).await.unwrap().into_inner();
    assert_eq!(item, folder);
    let written = api
        .put_content(item, content.add_tag("kept"))
        .await
        .unwrap();
    assert_eq!(tags(&api.content(written).await.unwrap()), ["kept"]);
}

#[tokio::test]
async fn a_file_read_through_an_arc_holds_it_and_pushes_from_another_task() {
    let cloud = FakeCloud::default();
    let api = Arc::new(client(&cloud));
    let folder = api.create_folder("shelf", Destination::Root).await.unwrap();
    let mut content: ClientContent<Arc<Client<TestEnv>>, crate::kind::Folder> =
        (&api).content(folder).await.unwrap();
    content.add_tag("shared");
    let written = tokio::spawn(async move { content.push(OnConflict::Fail).await.unwrap() })
        .await
        .unwrap();
    assert_eq!(tags(&api.content(written).await.unwrap()), ["shared"]);
}

#[tokio::test]
async fn a_new_page_and_the_content_that_adds_it_land_in_one_root_write() {
    let cloud = FakeCloud::default();
    let api = client(&cloud);
    let (document, _) = document_with_a_page(&api).await;
    let mut content = api.content(document).await.unwrap();
    let added = content.add_page(PagePosition::End).unwrap();
    let mut page = api.blank_page(document, added, DeviceModel::Rm110).unwrap();
    page.edit().unwrap().add_layer("notes").unwrap();
    let mut layers = api.page_data(document).await.unwrap();
    layers.set_templates(["", "P Grid"]).unwrap();

    let before = cloud.traffic().root_writes;
    let mut batch = api.batch();
    batch
        .add(&mut content)
        .unwrap()
        .add(&mut page)
        .unwrap()
        .add(&mut layers)
        .unwrap();
    batch.push(OnConflict::Fail).await.unwrap();
    assert_eq!(cloud.traffic().root_writes, before + 1);
    assert_sound(&cloud);
    assert_eq!(content.item(), page.item());
    assert!(!content.has_edits());
    let read = api.content(page.item()).await.unwrap();
    assert!(read.page_order().any(|id| id == added));
    let drawn = api.account_page(page.item(), added).await.unwrap().unwrap();
    assert_eq!(drawn.layers().count(), 2);
}

#[tokio::test]
async fn a_push_of_many_that_meets_one_newer_copy_writes_none() {
    let cloud = FakeCloud::default();
    let api = client(&cloud);
    let other = named_client(&cloud, 1_000, "tablet", "elsewhere");
    let shelf = api.create_folder("shelf", Destination::Root).await.unwrap();
    let box_ = api.create_folder("box", Destination::Root).await.unwrap();
    let mut first = api.content(shelf).await.unwrap();
    first.add_tag("first");
    let mut second = api.metadata(box_).await.unwrap();
    second.set_starred(true);
    other.rename(box_, "crate").await.unwrap();

    let error = api
        .push_all((&mut first, &mut second), OnConflict::Fail)
        .await
        .unwrap_err();
    assert!(
        matches!(error, PushAllError::Push(PushError::HashChanged { .. })),
        "{error:?}"
    );
    assert!(
        tags(&api.content(shelf).await.unwrap()).is_empty(),
        "the shelf was not written"
    );
    assert_eq!((first.item(), second.item()), (shelf, box_));
    assert!(first.has_edits() && second.has_edits());

    api.push_all((&mut first, &mut second), OnConflict::Merge)
        .await
        .unwrap();
    assert_sound(&cloud);
    let read = api.metadata(second.item()).await.unwrap();
    assert_eq!((read.name(), read.starred()), ("crate", true));
    assert_eq!(tags(&api.content(first.item()).await.unwrap()), ["first"]);
}

#[tokio::test]
async fn a_merging_push_that_fails_after_a_merge_leaves_every_file_as_it_was() {
    let cloud = FakeCloud::default();
    let api = client(&cloud);
    let other = named_client(&cloud, 1_000, "tablet", "elsewhere");
    let (document, _) = document_with_a_page(&api).await;
    let mut content = api.content(document).await.unwrap();
    content.add_tag("ours");
    let unlisted = PageId::named("not-listed");
    let mut page = api
        .blank_page(document, unlisted, DeviceModel::Rm110)
        .unwrap();
    page.edit().unwrap().add_layer("notes").unwrap();
    let mut theirs = other.content(document).await.unwrap();
    theirs.add_tag("theirs");
    theirs.push(OnConflict::Fail).await.unwrap();

    let error = api
        .push_all((&mut content, &mut page), OnConflict::Merge)
        .await
        .unwrap_err();
    assert!(
        matches!(error, PushAllError::Push(PushError::PageNotFound { page, .. }) if page == unlisted),
        "{error:?}"
    );
    assert_eq!(content.item(), document);
    let refused = content.push(OnConflict::Fail).await.unwrap_err();
    assert!(
        matches!(refused, PushError::HashChanged { .. }),
        "the merge was not kept: {refused:?}"
    );
}

#[tokio::test]
async fn a_pull_of_many_reads_the_root_once_and_merges_each() {
    let cloud = FakeCloud::default();
    let api = client(&cloud);
    let shelf = api.create_folder("shelf", Destination::Root).await.unwrap();
    let box_ = api.create_folder("box", Destination::Root).await.unwrap();
    let mut first = api.metadata(shelf).await.unwrap();
    let mut second = api.metadata(box_).await.unwrap();
    api.platform().advance(1_000);
    first.set_starred(true);
    api.platform().advance(1_000);
    let renamed = api.rename(box_, "crate").await.unwrap();

    api.pull_all((&mut first, &mut second)).await.unwrap();
    assert_eq!(first.item(), shelf);
    assert_eq!(second.item(), renamed);
    assert_eq!(second.name(), "crate");
    assert!(first.starred());
}

#[tokio::test]
async fn a_page_pushed_after_another_client_drew_on_it_keeps_both_sides() {
    let cloud = FakeCloud::default();
    let ours = named_client(&cloud, 7, "laptop", "notes");
    let theirs = named_client(&cloud, 8, "phone", "notes");
    let (document, id) = document_with_a_page(&ours).await;
    let mut page = ours.blank_page(document, id, DeviceModel::Rm110).unwrap();
    page.edit().unwrap().add_layer("ours").unwrap();
    let mut other = theirs.blank_page(document, id, DeviceModel::Rm110).unwrap();
    other.edit().unwrap().add_layer("theirs").unwrap();
    other.push(OnConflict::Fail).await.unwrap();

    let refused = page.push(OnConflict::Fail).await.unwrap_err();
    assert!(
        matches!(refused, PushError::HashChanged { .. }),
        "{refused:?}"
    );
    assert_eq!(page.layers().count(), 2);
    let written = page.push(OnConflict::Merge).await.unwrap();
    assert_sound(&cloud);
    let read = ours.account_page(written, id).await.unwrap().unwrap();
    assert_eq!(read.layers().count(), 3);
    assert_eq!(read.to_bytes(), page.to_bytes());
}

#[tokio::test]
async fn a_page_data_push_keeps_a_page_set_on_each_client() {
    let cloud = FakeCloud::default();
    let api = client(&cloud);
    let other = named_client(&cloud, 1_000, "tablet", "elsewhere");
    let (document, _) = document_with_a_page(&api).await;
    let mut unedited = api.page_data(document).await.unwrap();
    let mut edited = api.page_data(document).await.unwrap();
    edited.set_template(1, "P Dots").unwrap();
    let mut theirs = other.page_data(document).await.unwrap();
    theirs.set_template(0, "P Grid").unwrap();
    theirs.push(OnConflict::Fail).await.unwrap();

    unedited.pull().await.unwrap();
    assert_eq!(unedited.templates().collect::<Vec<_>>(), ["P Grid"]);
    let written = edited.push(OnConflict::Merge).await.unwrap();
    assert_sound(&cloud);
    let read = api.page_data(written).await.unwrap();
    assert_eq!(read.templates().collect::<Vec<_>>(), ["P Grid", "P Dots"]);
}

#[tokio::test]
async fn a_batch_refuses_a_second_copy_of_a_file_and_a_file_of_another_client() {
    let cloud = FakeCloud::default();
    let api = client(&cloud);
    let other = named_client(&cloud, 1_000, "tablet", "elsewhere");
    let folder = api.create_folder("shelf", Destination::Root).await.unwrap();
    let kept = api.create_folder("box", Destination::Root).await.unwrap();
    let mut first = api.metadata(folder).await.unwrap();
    first.set_starred(true);
    let mut second = api.metadata(folder).await.unwrap();
    let mut starred = api.metadata(kept).await.unwrap();
    starred.set_starred(true);
    let mut theirs = other.content(folder).await.unwrap();

    let mut batch = api.batch();
    batch.add(&mut starred).unwrap();
    let error = batch.extend([&mut first, &mut second]).unwrap_err();
    assert!(
        matches!(&error, AddError::FileTwice { id, .. } if *id == folder.id()),
        "{error:?}"
    );
    assert_eq!(batch.add(&mut theirs).unwrap_err(), AddError::OtherClient);
    batch.push(OnConflict::Fail).await.unwrap();
    assert!(api.metadata(starred.item()).await.unwrap().starred());
    assert!(!api.metadata(folder).await.unwrap().starred());
    assert!(first.has_edits());

    let before = cloud.traffic();
    let error = api.pull_all((&mut first, &mut theirs)).await.unwrap_err();
    assert!(
        matches!(error, PullAllError::Refused(AddError::OtherClient)),
        "{error:?}"
    );
    assert_eq!(cloud.traffic(), before, "nothing was read");
    assert!(first.has_edits());
    assert_eq!(first.item(), folder);
}

#[tokio::test]
async fn highlights_added_on_two_clients_both_stay() {
    use crate::files::{HighlightFragment, HighlightRect};

    let cloud = FakeCloud::default();
    let api = client(&cloud);
    let other = named_client(&cloud, 1_000, "tablet", "elsewhere");
    let (document, page) = document_with_a_page(&api).await;
    let passage = |text: &str| {
        vec![HighlightFragment::new(
            text,
            crate::files::Color::Yellow,
            0,
            1,
            vec![HighlightRect::new(0.0, 0.0, 1.0, 1.0)],
        )]
    };
    let mut ours = api.highlights(document, page).await.unwrap();
    ours.add_highlight(passage("ours"));
    let mut theirs = other.highlights(document, page).await.unwrap();
    theirs.add_highlight(passage("theirs"));
    theirs.push(OnConflict::Fail).await.unwrap();

    let written = ours.push(OnConflict::Merge).await.unwrap();
    assert_sound(&cloud);
    let read = api.highlights(written, page).await.unwrap();
    assert_eq!(read.highlights().len(), 2);
}

#[tokio::test]
async fn a_batch_takes_the_files_of_an_iterator_beside_others() {
    let cloud = FakeCloud::default();
    let api = client(&cloud);
    let (document, page) = document_with_a_page(&api).await;
    let (_, _, mut first) = api
        .page_metadata(document, page)
        .await
        .unwrap()
        .into_inner();
    first.set_layers(vec![crate::files::PageLayer::new("first")]);
    let document = api
        .put_page_metadata(document, page, &mut first)
        .await
        .unwrap();
    let mut all = api.all_page_metadata(document).await.unwrap();
    for metadata in &mut all {
        metadata.set_layers(vec![crate::files::PageLayer::new("ink")]);
    }
    let mut content = api.content(document).await.unwrap();
    content.add_tag("batched");
    let before = cloud.traffic().root_writes;
    let mut batch = api.batch();
    batch
        .extend(all.iter_mut())
        .unwrap()
        .add(&mut content)
        .unwrap();
    batch.push(OnConflict::Fail).await.unwrap();
    assert_eq!(cloud.traffic().root_writes, before + 1);
    assert_sound(&cloud);
    let read = api.page_metadata(content.item(), page).await.unwrap();
    assert_eq!(read.layers()[0].name, "ink");
}

#[tokio::test]
async fn a_push_with_no_edits_writes_nothing_and_succeeds_on_a_newer_copy() {
    let cloud = FakeCloud::default();
    let api = client(&cloud);
    let folder = api.create_folder("shelf", Destination::Root).await.unwrap();
    let mut metadata = api.metadata(folder).await.unwrap();
    let mut content = api.content(folder).await.unwrap();
    content.add_tag("kept");
    let renamed = api.rename(folder, "theirs").await.unwrap();
    let before = cloud.traffic().root_writes;

    for on_conflict in [OnConflict::Fail, OnConflict::Merge] {
        assert_eq!(metadata.push(on_conflict).await.unwrap(), folder);
    }
    assert_eq!(cloud.traffic().root_writes, before);
    assert_eq!((metadata.item(), metadata.name()), (folder, "shelf"));

    // beside an edited file of the same item, it is left as it was too
    api.push_all((&mut metadata, &mut content), OnConflict::Fail)
        .await
        .unwrap();
    assert_ne!(content.item(), renamed);
    assert_eq!(tags(&api.content(content.item()).await.unwrap()), ["kept"]);
    assert_eq!((metadata.item(), metadata.name()), (folder, "shelf"));
    assert_sound(&cloud);
}

#[tokio::test]
async fn a_pulled_page_with_no_edits_writes_nothing_and_is_not_checked() {
    let cloud = FakeCloud::default();
    let ours = named_client(&cloud, 7, "laptop", "notes");
    let theirs = named_client(&cloud, 8, "phone", "notes");
    let (document, id) = document_with_a_page(&ours).await;
    let mut seed = theirs.blank_page(document, id, DeviceModel::Rm110).unwrap();
    seed.edit().unwrap().add_layer("first").unwrap();
    seed.push(OnConflict::Fail).await.unwrap();
    let document = seed.item();
    drop(seed);
    let mut page = ours.page(document, id).await.unwrap().unwrap();
    let mut other = theirs.page(document, id).await.unwrap().unwrap();
    other.edit().unwrap().add_layer("theirs").unwrap();
    other.push(OnConflict::Fail).await.unwrap();
    page.pull().await.unwrap();
    page.push(OnConflict::Fail).await.unwrap();
    other.edit().unwrap().add_layer("again").unwrap();
    other.push(OnConflict::Fail).await.unwrap();
    let before = cloud.traffic().root_writes;
    let pushed = page.push(OnConflict::Fail).await;
    assert!(pushed.is_ok(), "{pushed:?}");
    assert_eq!(cloud.traffic().root_writes, before);
}

#[tokio::test]
async fn a_page_merged_by_hand_with_the_account_s_copy_pushes_onto_it() {
    let cloud = FakeCloud::default();
    let ours = named_client(&cloud, 7, "laptop", "notes");
    let theirs = named_client(&cloud, 8, "phone", "notes");
    let (document, id) = document_with_a_page(&ours).await;
    let mut page = ours.blank_page(document, id, DeviceModel::Rm110).unwrap();
    page.edit().unwrap().add_layer("ours").unwrap();
    let mut other = theirs.blank_page(document, id, DeviceModel::Rm110).unwrap();
    other.edit().unwrap().add_layer("theirs").unwrap();
    let pushed = other.push(OnConflict::Fail).await.unwrap();

    let account = ours.account_page(pushed, id).await.unwrap().unwrap();
    page.merge(&account).unwrap();
    let written = page.push(OnConflict::Fail).await.unwrap();
    assert_sound(&cloud);
    let read = ours.account_page(written, id).await.unwrap().unwrap();
    assert_eq!(read.layers().count(), 3);
    assert_eq!(read.to_bytes(), page.to_bytes());
}

#[tokio::test]
async fn a_batch_giving_a_template_two_new_names_is_refused() {
    let cloud = FakeCloud::default();
    let api = client(&cloud);
    let template = insert_template(&cloud, "grid");
    let mut definition = api.template(template).await.unwrap();
    let mut metadata = api.metadata(template).await.unwrap();
    metadata.set_name("from metadata");
    definition.set_name("from definition");
    let writes = cloud.traffic().root_writes;

    let error = api
        .push_all((&mut metadata, &mut definition), OnConflict::Fail)
        .await
        .unwrap_err();
    assert!(
        matches!(error, PushAllError::Push(PushError::TwoNames { id }) if id == template.id()),
        "{error:?}"
    );
    assert_eq!(cloud.traffic().root_writes, writes);
    assert!(metadata.has_edits() && definition.has_edits());
    assert_eq!(metadata.item(), template);

    definition.set_name("from metadata");
    api.push_all((&mut metadata, &mut definition), OnConflict::Fail)
        .await
        .unwrap();
    let read = api.template(definition.item()).await.unwrap();
    assert_eq!(read.name(), "from metadata");
}
