use super::{Client, ClientOptions, DocumentOptions, Edit, Mutation, OnConflict};
use crate::ClientFiles as _;
use crate::auth::{DeviceId, OtherDevice, SessionToken, SetSessionError};
use crate::entities::ItemKind;
use crate::entities::{BodyKind, FileHash, FolderRef, ItemId, ItemRef, PageId, Parent};
use crate::entities::{Destination, DocumentBody};
use crate::error::{
    BodyError, CreateDocumentError, CreateError, Error, ItemError, KindError, MoveError,
    MoveManyError, OpenPageError, PageError, PutPageError, RestoreError, ValidationErrorKind,
};
use crate::fake::{FakeCloud, TestEnv, client, given_session, id, options, session_of};
use crate::files::Metadata;
use crate::files::PageData;
use crate::files::PageIdSeed;
use crate::files::{FileName, FileRole};
use crate::files::{PageHighlights, PageMetadata};
use crate::kind::{Document, Folder, Kind, Template};
use crate::platform::Body;
use crate::platform::{Method, Request};
use crate::raw::{SchemaVersion, SendBodyError};
use bytes::Bytes;
use std::assert_matches;
use std::time::Duration;

fn pdf_name() -> FileName {
    FileName::Role(FileRole::Body(BodyKind::Pdf))
}

/// assert that indexes name only blobs that exist and every parent resolves
fn assert_sound(cloud: &FakeCloud) {
    assert!(
        cloud.is_whole(),
        "an index named a blob the server never got"
    );
    assert!(
        cloud.has_no_dangling_parents(),
        "an item was left pointing at a folder that is not there"
    );
}

#[test]
fn a_session_of_another_device_is_refused() {
    let api = client(&FakeCloud::default());
    assert_eq!(api.device_id().as_str(), "a-device");
    // a jwt whose payload is {"device-id":"5bd526e8-a264-4e7b-ac82-78fbd72960b8"}
    let other = SessionToken::parse(
        "header.eyJkZXZpY2UtaWQiOiI1YmQ1MjZlOC1hMjY0LTRlN2ItYWM4Mi03OGZiZDcyOTYwYjgifQ.sig",
    )
    .unwrap();
    assert_eq!(
        api.set_session(other),
        Err(SetSessionError::OtherDevice(OtherDevice {
            expected: DeviceId::new("a-device"),
            found: DeviceId::new("5bd526e8-a264-4e7b-ac82-78fbd72960b8"),
        }))
    );
    assert_eq!(api.device_id().as_str(), "a-device");
    assert_eq!(
        &*api.raw().bearer(),
        format!("Bearer {}", crate::fake::GIVEN_SESSION)
    );

    let same = SessionToken::parse("a.eyJkZXZpY2UtaWQiOiJhLWRldmljZSJ9.later").unwrap();
    assert_eq!(api.set_session(same), Ok(()));
    assert_eq!(
        &*api.raw().bearer(),
        "Bearer a.eyJkZXZpY2UtaWQiOiJhLWRldmljZSJ9.later"
    );
}

#[test]
fn a_session_of_another_account_is_refused_once_one_is_known() {
    let session = |account| crate::fake::session_for("a-device", account);
    // the device token names the account
    let device = crate::auth::DeviceToken::parse(crate::fake::DEVICE_TOKEN).unwrap();
    let env = TestEnv::new(FakeCloud::default());
    let api = crate::fake::of_device(env, &device, &options());
    let error = api.set_session(session("auth0|another")).unwrap_err();
    assert_eq!(
        error.to_string(),
        "the session token is for account auth0|another, not this client's account auth0|an-account"
    );
    assert_matches!(error, SetSessionError::OtherAccount(_));
    assert_eq!(&*api.raw().bearer(), "", "the old token stays");
    api.set_session(session("auth0|an-account")).unwrap();
    // one that names no account cannot be told apart
    api.set_session(given_session()).unwrap();

    // a client of a session that names none takes the first account a session names
    let api = client(&FakeCloud::default());
    api.set_session(session("auth0|another")).unwrap();
    assert_matches!(
        api.set_session(session("auth0|an-account")),
        Err(SetSessionError::OtherAccount(other)) if other.expected.as_str() == "auth0|another"
    );
    let elsewhere = crate::fake::session_for("phone", "auth0|an-account");
    assert_matches!(
        api.set_session(elsewhere),
        Err(SetSessionError::OtherDevice(_))
    );
}

/// a session fetched with the fake's device token, as a caller renews a client made from a
/// session
async fn fetched_session(api: &Client<TestEnv>) -> crate::error::Result<SessionToken, TestEnv> {
    let device = crate::auth::DeviceToken::parse(crate::fake::DEVICE_TOKEN).unwrap();
    SessionToken::fetch(api.platform(), &device, &options()).await
}

#[tokio::test]
async fn a_session_of_another_device_keeps_the_session_it_had() {
    let api = client(&FakeCloud::default());
    // a jwt whose payload is {"device-id":"phone"}
    api.platform()
        .cloud()
        .answer_auth_with("a.eyJkZXZpY2UtaWQiOiJwaG9uZSJ9.session");
    let fetched = fetched_session(&api).await.unwrap();
    let error = api.set_session(fetched).unwrap_err();
    assert_matches!(
        error,
        SetSessionError::OtherDevice(other) if other.found.as_str() == "phone"
    );
    assert_eq!(api.device_id().as_str(), "a-device");
    assert_eq!(
        &*api.raw().bearer(),
        format!("Bearer {}", crate::fake::GIVEN_SESSION)
    );
}

#[tokio::test]
async fn a_fetched_session_is_used_from_then_on() {
    let api = client(&FakeCloud::default());
    assert_eq!(
        &*api.raw().bearer(),
        format!("Bearer {}", crate::fake::GIVEN_SESSION)
    );
    api.set_session(fetched_session(&api).await.unwrap())
        .unwrap();
    assert_eq!(
        &*api.raw().bearer(),
        format!("Bearer {}", crate::fake::SESSION)
    );
}

#[tokio::test]
async fn lists_an_empty_account() {
    let cloud = FakeCloud::default();
    assert_eq!(
        client(&cloud)
            .list_refs()
            .await
            .unwrap()
            .collect::<Vec<_>>(),
        []
    );
}

#[tokio::test]
async fn puts_a_folder_and_finds_it_again() {
    let cloud = FakeCloud::default();
    let api = client(&cloud);
    let folder = api.create_folder("notes", Destination::Root).await.unwrap();
    assert_sound(&cloud);

    let refs = api.list_refs().await.unwrap().collect::<Vec<_>>();
    assert_eq!(refs, vec![folder.untyped()]);
    let metadata = api.metadata(folder).await.unwrap();
    assert_eq!(metadata.name(), "notes");
    assert_eq!(metadata.parent(), Parent::Root);
    // a folder without its .content reads as damaged on the device
    assert!(api.content(folder).await.is_ok());
}

#[tokio::test]
async fn puts_a_document_with_its_body() {
    let cloud = FakeCloud::default();
    let api = client(&cloud);
    let document = api
        .create_document(
            "a book",
            DocumentBody::Given {
                body: &Bytes::from_static(b"epub bytes"),
                kind: BodyKind::Epub,
            },
            Destination::Root,
            &DocumentOptions::default(),
        )
        .await
        .unwrap();
    assert_sound(&cloud);

    assert_eq!(
        api.body(document, Some(BodyKind::Epub)).await.unwrap().1,
        &b"epub bytes"[..]
    );
    let content = api.content(document).await.unwrap();
    assert_eq!(content.page_count(), 1);

    cloud.edit_content(document.id().text().as_str(), |content| {
        content.as_object_mut().unwrap().remove("fileType");
    });
    let listed = api
        .list_refs()
        .await
        .unwrap()
        .find(|listed| listed.id() == document.id())
        .unwrap();
    let untyped = api.check_kind::<Document>(listed).await.unwrap();
    assert_eq!(
        api.content(untyped).await.unwrap().file_type(),
        crate::entities::DocumentKind::Epub,
        "a `.content` without `fileType` takes the kind of the body"
    );
    assert!(matches!(
        api.body(document, Some(BodyKind::Pdf)).await.unwrap_err(),
        BodyError::NoBody {
            kind: Some(BodyKind::Pdf),
            ..
        }
    ));
}

#[tokio::test]
async fn renames_moves_and_stars() {
    let cloud = FakeCloud::default();
    let api = client(&cloud);
    let folder = api.create_folder("box", Destination::Root).await.unwrap();
    let document = api
        .create_document(
            "draft",
            DocumentBody::Given {
                body: &Bytes::from_static(b"pdf"),
                kind: BodyKind::Pdf,
            },
            Destination::Root,
            &DocumentOptions::default(),
        )
        .await
        .unwrap();

    let renamed = api.rename(document, "final").await.unwrap();
    assert_ne!(renamed.hash(), document.hash(), "an edit changes the hash");
    let moved = api
        .move_to(renamed, Destination::Folder(folder))
        .await
        .unwrap();
    let starred = api.star(moved, true).await.unwrap();
    assert_sound(&cloud);

    let metadata = api.metadata(starred).await.unwrap();
    assert_eq!(metadata.name(), "final");
    assert_eq!(metadata.parent(), Parent::Folder(folder.id()));
    assert!(metadata.starred());
    // the wire's own signal that this write did not come from the tablet
    assert_eq!(metadata.metadata_modified(), Some(true));
    assert_eq!(metadata.version(), Some(3));
}

#[tokio::test]
async fn an_item_can_be_created_straight_into_the_trash() {
    let cloud = FakeCloud::default();
    let api = client(&cloud);
    let folder = api
        .create_folder("binned", Destination::Trash)
        .await
        .unwrap();
    let document = api
        .create_document(
            "discarded",
            DocumentBody::Given {
                body: &Bytes::from_static(b"pdf"),
                kind: BodyKind::Pdf,
            },
            Destination::Trash,
            &DocumentOptions::default(),
        )
        .await
        .unwrap();
    assert_sound(&cloud);

    let listing = api.list_items().await.unwrap();
    let mut trashed: Vec<(ItemId, Parent)> = listing
        .items()
        .iter()
        .map(|item| (item.item().id(), item.metadata().parent()))
        .collect();
    trashed.sort_unstable();
    let mut expected = [(folder.id(), Parent::Trash), (document.id(), Parent::Trash)];
    expected.sort_unstable();
    assert_eq!(trashed, expected);
}

#[tokio::test]
async fn trashing_is_a_move() {
    let cloud = FakeCloud::default();
    let api = client(&cloud);
    let document = api
        .create_document(
            "gone",
            DocumentBody::Given {
                body: &Bytes::from_static(b"pdf"),
                kind: BodyKind::Pdf,
            },
            Destination::Root,
            &DocumentOptions::default(),
        )
        .await
        .unwrap();
    let trashed = api.trash(document).await.unwrap();
    assert_sound(&cloud);

    assert_eq!(api.metadata(trashed).await.unwrap().parent(), Parent::Trash);
    // still listed, so restoring is an ordinary move
    assert_eq!(api.list_refs().await.unwrap().count(), 1);
    let restored = api.restore(trashed).await.unwrap();
    assert_eq!(api.metadata(restored).await.unwrap().parent(), Parent::Root);
    assert!(matches!(
        api.restore(restored).await.unwrap_err(),
        RestoreError::NotInTrash(id) if id == restored.id()
    ));
}

#[tokio::test]
async fn restoring_into_a_folder_checks_the_folder() {
    let cloud = FakeCloud::default();
    let api = client(&cloud);
    let shelf = api.create_folder("shelf", Destination::Root).await.unwrap();
    let crate_folder = api.create_folder("crate", Destination::Root).await.unwrap();
    let inner = api.create_folder("inner", crate_folder).await.unwrap();
    let crate_folder = api.trash(crate_folder).await.unwrap();

    let inside = api.restore_into(crate_folder, inner).await.unwrap_err();
    assert!(matches!(
        inside,
        RestoreError::ParentInsideItem { id, parent }
            if id == crate_folder.id() && parent == inner.id()
    ));
    let bin = api.create_folder("bin", Destination::Root).await.unwrap();
    let bin = api.trash(bin).await.unwrap();
    let trashed = api.restore_into(crate_folder, bin).await.unwrap_err();
    assert!(matches!(
        trashed,
        RestoreError::ParentInTrash { parent, .. } if parent == bin.id()
    ));
    let gone = api.create_folder("gone", Destination::Root).await.unwrap();
    api.purge(gone).await.unwrap();
    let missing = api.restore_into(crate_folder, gone).await.unwrap_err();
    assert!(matches!(
        missing,
        RestoreError::ParentNotFound { parent, .. } if parent == gone.id()
    ));

    let restored = api.restore_into(crate_folder, shelf).await.unwrap();
    assert_sound(&cloud);
    assert_eq!(
        api.metadata(restored).await.unwrap().parent(),
        Parent::Folder(shelf.id())
    );
    assert!(matches!(
        api.restore_into(restored, shelf).await.unwrap_err(),
        RestoreError::NotInTrash(_)
    ));
}

#[tokio::test]
async fn a_ref_another_client_wrote_is_found() {
    let cloud = FakeCloud::default();
    let api = client(&cloud);
    let other = crate::fake::from_session(
        TestEnv::seeded(cloud.clone(), 1_000),
        given_session(),
        &options(),
    );
    let document = api
        .create_document(
            "notes",
            DocumentBody::Given {
                body: &Bytes::from_static(b"pdf"),
                kind: BodyKind::Pdf,
            },
            Destination::Root,
            &DocumentOptions::default(),
        )
        .await
        .unwrap();
    assert_eq!(api.list_refs().await.unwrap().count(), 1);

    let folder = other
        .create_folder("shelf", Destination::Root)
        .await
        .unwrap();
    let inner = api.create_folder("inner", folder).await.unwrap();
    let renamed = other.rename(document, "renamed").await.unwrap();
    let moved = api.move_to(renamed, folder).await.unwrap();
    let edited = other.star(moved, true).await.unwrap();
    assert!(api.metadata(edited).await.unwrap().starred());
    let gone = other.rename(inner, "gone").await.unwrap();
    api.purge(gone).await.unwrap();
    assert_sound(&cloud);

    let stale = api.purge(document).await.unwrap_err();
    assert!(matches!(
        stale,
        ItemError::HashChanged { current } if current.hash() != document.hash()
    ));
}

#[tokio::test]
async fn an_edit_checks_what_is_above_the_item_as_the_account_has_it_now() {
    let cloud = FakeCloud::default();
    let api = client(&cloud);
    let other = crate::fake::from_session(
        TestEnv::seeded(cloud.clone(), 1_000),
        given_session(),
        &options(),
    );
    let folder = api.create_folder("box", Destination::Root).await.unwrap();
    let inner = api.create_folder("inner", folder).await.unwrap();
    let shelf = api.create_folder("shelf", Destination::Root).await.unwrap();
    let trashed = other.trash(folder).await.unwrap();

    let restored = api.restore(inner).await.unwrap();
    assert!(matches!(
        api.restore_into(shelf, folder).await.unwrap_err(),
        RestoreError::NotInTrash(_)
    ));
    other.trash(shelf).await.unwrap();
    other.restore(trashed).await.unwrap();
    let shelf = api
        .list_refs()
        .await
        .unwrap()
        .find(|item| item.id() == shelf.id());
    let shelf = api.check_kind::<Folder>(shelf.unwrap()).await.unwrap();
    let in_box = api.restore_into(shelf, folder).await.unwrap();
    assert_eq!(api.metadata(restored).await.unwrap().parent(), Parent::Root);
    assert_eq!(
        api.metadata(in_box).await.unwrap().parent(),
        Parent::Folder(folder.id())
    );
}

#[tokio::test]
async fn purge_trash_purges_an_item_another_client_trashed() {
    let cloud = FakeCloud::default();
    let api = client(&cloud);
    let other = crate::fake::from_session(
        TestEnv::seeded(cloud.clone(), 1_000),
        given_session(),
        &options(),
    );
    let folder = api.create_folder("box", Destination::Root).await.unwrap();
    let trashed = other.trash(folder).await.unwrap();

    assert_eq!(api.purge_trash().await.unwrap(), vec![trashed.id()]);
    assert_eq!(api.list_refs().await.unwrap().count(), 0);
}

/// a document named `name` in `parent`, and a folder stored under it
async fn folder_under_a_document(
    api: &Client<TestEnv>,
    cloud: &FakeCloud,
    name: &str,
    parent: Destination,
) -> (ItemRef<Document>, ItemRef<Folder>) {
    let book = api
        .create_document(
            name,
            DocumentBody::Given {
                body: &Bytes::from_static(b"pdf"),
                kind: BodyKind::Pdf,
            },
            parent,
            &DocumentOptions::default(),
        )
        .await
        .unwrap();
    let inner = api.create_folder("inner", Destination::Root).await.unwrap();
    cloud.edit_metadata(inner.id().text().as_str(), |metadata| {
        metadata.parent = Parent::Folder(book.id());
    });
    let mut current = api.list_refs().await.unwrap();
    let inner = current.find(|item| item.id() == inner.id()).unwrap();
    (book, api.check_kind::<Folder>(inner).await.unwrap())
}

#[tokio::test]
async fn an_item_stored_under_a_trashed_document_is_not_in_the_trash() {
    let cloud = FakeCloud::default();
    let api = client(&cloud);
    let (book, inner) = folder_under_a_document(&api, &cloud, "book", Destination::Root).await;
    let trashed = api.trash(book).await.unwrap();

    assert!(matches!(
        api.restore(inner).await.unwrap_err(),
        RestoreError::NotInTrash(_)
    ));
    assert_eq!(api.purge_trash().await.unwrap(), vec![trashed.id()]);
    assert_eq!(
        api.list_refs().await.unwrap().collect::<Vec<_>>(),
        vec![inner.untyped()]
    );
}

#[tokio::test]
async fn a_folder_stored_under_a_document_is_not_inside_the_document_s_folder() {
    let cloud = FakeCloud::default();
    let api = client(&cloud);
    let outer = api.create_folder("outer", Destination::Root).await.unwrap();
    let (_, inner) = folder_under_a_document(&api, &cloud, "book", outer.into()).await;

    let moved = api.move_to(outer, inner).await.unwrap();
    assert_eq!(
        api.metadata(moved).await.unwrap().parent(),
        Parent::Folder(inner.id())
    );
}

/// a template definition named `name`
fn template_definition(name: &str) -> crate::files::Template {
    crate::files::Template::parse(
        serde_json::json!({
            "name": name,
            "author": "reMarkable",
            "iconData": "",
            "categories": ["Lines"],
            "orientation": "portrait",
            "templateVersion": "1.0.0",
            "items": []
        })
        .to_string()
        .as_bytes(),
        0,
    )
    .unwrap()
}

mod batches;
mod copies;
mod errors;
mod held;
mod held_failures;
mod index_lines;
mod pages;
mod renewal;
#[cfg(feature = "library")]
mod signing_out;

/// a document and the id of its one page
async fn document_with_a_page(api: &Client<TestEnv>) -> (ItemRef<Document>, PageId) {
    let document = api
        .create_document(
            "paged",
            DocumentBody::Given {
                body: &Bytes::from_static(b"pdf"),
                kind: BodyKind::Pdf,
            },
            Destination::Root,
            &DocumentOptions::default(),
        )
        .await
        .unwrap();
    let content = api.content(document).await.unwrap();
    let page = content.page_order().next().unwrap();
    (document, page)
}

#[tokio::test]
async fn a_template_without_a_template_file_has_no_definition() {
    let cloud = FakeCloud::default();
    let api = client(&cloud);
    let template = insert_template(&cloud, "grid");
    cloud.remove_file_ending(id("grid").text().as_str(), ".template");
    let template: ItemRef<Template> = ItemRef::assume_of(listed_ref(&api, template).await);
    let missing = api.template(template).await.unwrap_err();
    assert!(
        matches!(
            &missing,
            Error::Validation(error) if matches!(
                error.kind(),
                ValidationErrorKind::MissingFile {
                    file: FileRole::Template,
                    ..
                }
            )
        ),
        "{missing:?}"
    );
}

/// the reference the account lists `item` at now
async fn listed_ref<K: Kind>(api: &Client<TestEnv>, item: ItemRef<K>) -> ItemRef {
    let index = api.root_index().await.unwrap();
    let entry = index.get(item.id()).unwrap();
    ItemRef::assume(entry.id, entry.hash)
}

/// a template item `name`, as the account holds one: a `.content` stub and its definition in
/// its `.template`
fn insert_template(cloud: &FakeCloud, name: &str) -> ItemRef<Template> {
    let metadata = Metadata::new_item_at(name, Parent::Root, ItemKind::Template, 1_000);
    let files = vec![
        (format!("{}.metadata", id(name)), metadata.to_bytes()),
        (
            format!("{}.content", id(name)),
            crate::fake::TEMPLATE_STUB.to_vec(),
        ),
        (
            format!("{}.template", id(name)),
            template_definition(name).to_bytes(),
        ),
    ];
    ItemRef::assume(
        id(name),
        cloud.insert_files(id(name).text().as_str(), &files),
    )
}

#[tokio::test]
async fn a_template_s_definition_is_put_to_its_template_file_alone() {
    let cloud = FakeCloud::default();
    let api = client(&cloud);
    let template = insert_template(&cloud, "grid");
    let stub = cloud.file(
        id("grid").text().as_str(),
        &format!("{}.content", id("grid")),
    );

    let mut definition = api.template(template).await.unwrap();
    let edited = api
        .put_template(template, definition.set_author("me"))
        .await
        .unwrap();
    assert!(!definition.has_edits(), "the put moves the definition on");
    assert_sound(&cloud);
    assert_eq!(api.template(edited).await.unwrap().author(), "me");
    assert_eq!(
        cloud.file(
            id("grid").text().as_str(),
            &format!("{}.content", id("grid"))
        ),
        stub,
        "the `.content` stub is left as it was"
    );
    assert_eq!(api.raw().item_index(edited).await.unwrap().files.len(), 3);
    let again = api
        .put_template(edited, definition.set_name("lines"))
        .await
        .unwrap();
    assert_eq!(api.template(again).await.unwrap().name(), "lines");
    assert_eq!(
        api.metadata(again).await.unwrap().name(),
        "lines",
        "a new name in the definition renames the item"
    );
}

#[tokio::test]
async fn a_definition_put_without_a_name_edit_keeps_a_rename_made_since_it_was_read() {
    let cloud = FakeCloud::default();
    let api = client(&cloud);
    let template = insert_template(&cloud, "grid");
    let mut definition = api.template(template).await.unwrap();
    // as the tablet renames: the `.metadata` alone
    cloud.edit_metadata(id("grid").text().as_str(), |metadata| {
        metadata.name = "lines".to_owned();
    });
    let template: ItemRef<Template> = ItemRef::assume_of(listed_ref(&api, template).await);

    let edited = api
        .put_template(template, definition.set_author("me"))
        .await
        .unwrap();
    assert_sound(&cloud);
    assert_eq!(api.metadata(edited).await.unwrap().name(), "lines");
    let written = api.template(edited).await.unwrap();
    assert_eq!((written.name(), written.author()), ("lines", "me"));
    assert_eq!(definition.name(), "lines", "the put shows the item's name");
    assert!(!definition.has_edits());
}

#[tokio::test]
async fn renaming_a_template_names_its_definition() {
    let cloud = FakeCloud::default();
    let api = client(&cloud);
    let template = insert_template(&cloud, "grid");

    let renamed = api.rename(template, "lines").await.unwrap();
    assert_sound(&cloud);
    assert_eq!(api.metadata(renamed).await.unwrap().name(), "lines");
    let definition = api.template(renamed).await.unwrap();
    assert_eq!(definition.name(), "lines");
    assert_eq!(definition.author(), "reMarkable", "the rest is as it was");
    assert!(!definition.has_edits());
}

#[tokio::test]
async fn a_template_s_definition_reads_with_the_item_s_name() {
    let cloud = FakeCloud::default();
    let api = client(&cloud);
    let template = insert_template(&cloud, "grid");
    // as the tablet renames: the `.metadata` alone
    cloud.edit_metadata(id("grid").text().as_str(), |metadata| {
        metadata.name = "lines".to_owned();
    });
    let template: ItemRef<Template> = ItemRef::assume_of(listed_ref(&api, template).await);

    let mut definition = api.template(template).await.unwrap();
    assert_eq!(definition.name(), "lines");
    let edited = api
        .put_template(template, definition.set_author("me"))
        .await
        .unwrap();
    let bytes = cloud
        .file(
            id("grid").text().as_str(),
            &format!("{}.template", id("grid")),
        )
        .unwrap();
    let written = crate::files::Template::parse(&bytes, 0).unwrap();
    assert_eq!((written.name(), written.author()), ("lines", "me"));
    assert_eq!(api.metadata(edited).await.unwrap().name(), "lines");
}

#[tokio::test]
async fn a_template_is_created_from_its_definition() {
    let cloud = FakeCloud::default();
    let api = client(&cloud);
    let folder = api
        .create_folder("papers", Destination::Root)
        .await
        .unwrap();

    let made = api
        .create_template(&template_definition("dots"), folder)
        .await
        .unwrap();
    assert_sound(&cloud);
    let metadata = api.metadata(made).await.unwrap();
    assert_eq!(metadata.kind(), ItemKind::Template);
    assert_eq!(metadata.name(), "dots", "named as its definition names it");
    assert_eq!(metadata.parent(), Parent::Folder(folder.id()));
    assert_eq!(api.template(made).await.unwrap().name(), "dots");
    assert_eq!(
        cloud.file(made.id().text().as_str(), &format!("{}.content", made.id())),
        Some(crate::fake::TEMPLATE_STUB.to_vec()),
        "its `.content` is the stub a template's is"
    );
    assert!(api.content(made).await.unwrap().extra().is_empty());

    cloud.remove_item(folder.id().text().as_str());
    std::assert_matches!(
        api.create_template(&template_definition("gone"), folder)
            .await,
        Err(CreateError::ParentNotFound { .. })
    );
}

#[tokio::test]
async fn a_template_s_content_is_the_stub_and_keeps_its_keys() {
    let cloud = FakeCloud::default();
    let api = client(&cloud);
    let template = insert_template(&cloud, "grid");

    let mut content = api.content(template).await.unwrap();
    assert!(content.extra().is_empty());
    let edited = api
        .put_content(
            template,
            content.set_extra("kept", serde_json::json!(1)).unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(api.content(edited).await.unwrap().extra()["kept"], 1);
    assert_eq!(api.template(edited).await.unwrap().name(), "grid");
}

#[tokio::test]
async fn a_template_put_over_a_newer_definition_is_refused() {
    let cloud = FakeCloud::default();
    let api = client(&cloud);
    let template = insert_template(&cloud, "grid");
    let mut stale = api.template(template).await.unwrap();
    let mut fresh = api.template(template).await.unwrap();
    api.put_template(template, fresh.set_author("first"))
        .await
        .unwrap();
    let refused = api
        .put_template(template, stale.set_author("second"))
        .await
        .unwrap_err();
    assert!(
        matches!(refused, ItemError::HashChanged { .. }),
        "{refused:?}"
    );
}

#[tokio::test]
async fn page_data_round_trips_one_name_per_page() {
    let cloud = FakeCloud::default();
    let api = client(&cloud);
    let (document, _) = document_with_a_page(&api).await;
    // a fresh document's is one page with no template
    let templates =
        |data: &PageData| -> Vec<String> { data.templates().map(str::to_owned).collect() };
    assert_eq!(
        templates(&api.page_data(document).await.unwrap()),
        vec![String::new()]
    );

    let names = ["P Lines small", ""];
    let (_, mut data) = api.page_data(document).await.unwrap().into_inner();
    data.set_templates(names).unwrap();
    let written = api.put_page_data(document, &mut data).await.unwrap();
    assert_sound(&cloud);
    assert!(!data.has_edits());
    let read = api.page_data(written).await.unwrap();
    assert_eq!(read.templates().collect::<Vec<_>>(), names);
    assert_eq!(read.to_bytes(), b"P Lines small\n\n");

    data.set_templates([""; 0]).unwrap();
    let emptied = api.put_page_data(written, &mut data).await.unwrap();
    assert_eq!(
        templates(&api.page_data(emptied).await.unwrap()),
        Vec::<String>::new()
    );
    assert_eq!(
        PageData::new(["two\nlines"]),
        Err(crate::files::NewlineInName)
    );
}

#[tokio::test]
async fn a_page_file_made_new_is_put_onto_a_document_that_lacks_that_file() {
    let cloud = FakeCloud::default();
    let api = client(&cloud);
    let (document, page) = document_with_a_page(&api).await;
    let fragment =
        crate::files::HighlightFragment::new("text", crate::files::Color::Yellow, 0, 4, Vec::new());

    let mut layers = PageMetadata::new(vec![crate::files::PageLayer::new("ink")]);
    assert!(layers.has_edits());
    let document = api
        .put_page_metadata(document, page, &mut layers)
        .await
        .unwrap();
    let mut highlights = PageHighlights::default();
    highlights.add_highlight(vec![fragment.clone()]);
    let document = api
        .put_highlights(document, page, &mut highlights)
        .await
        .unwrap();
    assert_eq!(
        api.page_metadata(document, page).await.unwrap().layers(),
        [crate::files::PageLayer::new("ink")]
    );
    assert_eq!(
        api.highlights(document, page).await.unwrap().highlights(),
        [vec![fragment]]
    );

    // once the account has the file, one made new is refused as changed
    let mut again = PageMetadata::new(vec![crate::files::PageLayer::new("pen")]);
    assert!(matches!(
        api.put_page_metadata(document, page, &mut again).await,
        Err(PutPageError::HashChanged { current }) if current == document
    ));
    let mut data = PageData::new(["P Grid"]).unwrap();
    assert!(matches!(
        api.put_page_data(document, &mut data).await,
        Err(ItemError::HashChanged { current }) if current == document
    ));
    cloud.remove_file_ending(document.id().text().as_str(), ".pagedata");
    let document = ItemRef::assume_of(listed_ref(&api, document).await);
    let document = api.put_page_data(document, &mut data).await.unwrap();
    assert_eq!(
        api.page_data(document)
            .await
            .unwrap()
            .templates()
            .collect::<Vec<_>>(),
        ["P Grid"]
    );
    assert_sound(&cloud);
}

#[tokio::test]
async fn page_metadata_is_written_beside_the_page_and_read_back() {
    let cloud = FakeCloud::default();
    let api = client(&cloud);
    let (document, page) = document_with_a_page(&api).await;
    assert_eq!(
        api.page_metadata(document, page).await.unwrap().layers(),
        []
    );

    let (_, _, mut layers) = api
        .page_metadata(document, page)
        .await
        .unwrap()
        .into_inner();
    layers.set_layers(vec![crate::files::PageLayer::new("ink")]);
    let written = api
        .put_page_metadata(document, page, &mut layers)
        .await
        .unwrap();
    assert_sound(&cloud);
    assert!(!layers.has_edits());

    assert_eq!(
        api.page_metadata(written, page).await.unwrap().to_bytes(),
        layers.to_bytes()
    );
    let all: Vec<(PageId, Vec<u8>)> = api
        .all_page_metadata(written)
        .await
        .unwrap()
        .into_iter()
        .map(|held| (held.id(), held.to_bytes()))
        .collect();
    assert_eq!(all, vec![(page, layers.to_bytes())]);
    assert!(
        api.raw()
            .item_index(written)
            .await
            .unwrap()
            .get(&FileName::PageMetadata(page))
            .is_some()
    );
}

#[tokio::test]
async fn highlights_keep_what_this_crate_does_not_model() {
    let cloud = FakeCloud::default();
    let api = client(&cloud);
    let (document, page) = document_with_a_page(&api).await;
    assert!(api.all_highlights(document).await.unwrap().is_empty());

    let bytes = serde_json::to_vec(&serde_json::json!({
        "highlights": [[{
            "text": "a passage", "color": 3, "start": 1, "length": 9,
            "rects": [{"x": 1.0, "y": 2.0, "width": 3.0, "height": 4.0}]
        }]],
        "somethingNew": true
    }))
    .unwrap();
    let name = FileName::Highlights(page)
        .display(document.id())
        .to_string();
    cloud.put_file(&document.id().text(), &name, bytes, 2_000);
    let listed = api.root_index().await.unwrap();
    let document = crate::DocumentRef::assume_of(listed.get(document.id()).unwrap().item());
    let (_, _, mut highlights) = api.highlights(document, page).await.unwrap().into_inner();
    highlights.add_highlight(vec![crate::files::HighlightFragment::new(
        "another",
        crate::files::Color::Gray,
        20,
        7,
        Vec::new(),
    )]);
    let written = api
        .put_highlights(document, page, &mut highlights)
        .await
        .unwrap();
    assert_sound(&cloud);

    let read = api.highlights(written, page).await.unwrap();
    assert_eq!(read.to_bytes(), highlights.to_bytes());
    assert_eq!(read.extra()["somethingNew"], true);
    let all: Vec<(PageId, Vec<u8>)> = api
        .all_highlights(written)
        .await
        .unwrap()
        .into_iter()
        .map(|held| (held.id(), held.to_bytes()))
        .collect();
    assert_eq!(all, vec![(page, highlights.to_bytes())]);
}

#[tokio::test]
async fn a_page_is_written_and_read_back() {
    use crate::files::page::{DeviceModel, Page};

    let cloud = FakeCloud::default();
    let api = client(&cloud);
    let (document, page) = document_with_a_page(&api).await;
    assert!(api.page(document, page).await.unwrap().is_none());
    assert!(api.all_pages(document).await.unwrap().is_empty());

    let mut drawn = api.blank_page(document, page, DeviceModel::Rm110).unwrap();
    drawn.edit().unwrap().add_layer("notes").unwrap();
    let written = api.put_page(document, page, &drawn).await.unwrap();
    assert_sound(&cloud);
    let (written_to, drawn_id, drawn) = drawn.into_inner();
    assert_eq!((written_to, drawn_id), (document, page));
    let read = api.account_page(written, page).await.unwrap().unwrap();
    assert_eq!(read.to_bytes(), drawn.to_bytes());
    assert_eq!(read.layers().count(), 2);

    // writing back what was read uploads no page again, whether it is held by the client
    let pages = api.all_pages(written).await.unwrap();
    assert_eq!(pages.len(), 1);
    let plain: Vec<(PageId, Page)> = pages
        .iter()
        .map(|held| (held.id(), Page::clone(held)))
        .collect();
    let before = cloud.traffic();
    assert_eq!(api.put_many_pages(written, &plain).await.unwrap(), written);
    assert_eq!(
        api.put_many_pages(written, [(page, &read)]).await.unwrap(),
        written
    );
    let (_, alone) = plain.into_iter().next().unwrap();
    assert_eq!(api.put_page(written, page, &alone).await.unwrap(), written);
    let after = cloud.traffic();
    assert_eq!(
        (after.blob_writes, after.root_writes),
        (before.blob_writes, before.root_writes),
        "nothing sent and no generation burned"
    );

    assert!(matches!(
        api.put_page(written, PageId::named("no-such-page"), &drawn)
            .await
            .unwrap_err(),
        PutPageError::PagesNotFound { .. }
    ));
}

/// a session token that names a device
fn named_client(cloud: &FakeCloud, seed: u64, device: &str, name: &str) -> Client<TestEnv> {
    crate::fake::from_session(
        TestEnv::seeded(cloud.clone(), seed),
        session_of(device),
        &ClientOptions {
            name: name.to_owned().into(),
            ..options()
        },
    )
}

#[test]
fn the_install_id_follows_from_the_device_and_the_name() {
    let cloud = FakeCloud::default();
    let first = named_client(&cloud, 7, "tablet", "notes");
    let install = first.raw().install();
    assert_eq!(
        named_client(&cloud, 1_007, "tablet", "notes")
            .raw()
            .install(),
        install
    );
    assert_ne!(
        named_client(&cloud, 7, "tablet", "other").raw().install(),
        install
    );
    assert_ne!(
        named_client(&cloud, 7, "phone", "notes").raw().install(),
        install
    );
    assert_ne!(
        named_client(&cloud, 7, "tablet", "").raw().install(),
        install
    );

    // a renewed session of the same device keeps the id, and another device's is refused
    first.set_session(session_of("tablet")).unwrap();
    assert_eq!(first.raw().install(), install);
    first.set_session(session_of("phone")).unwrap_err();
    assert_eq!(first.raw().install(), install);
}

#[tokio::test]
async fn a_second_run_editing_the_same_page_adds_no_author() {
    use crate::files::page::blocks::BlockBody;
    use crate::files::page::{DeviceModel, Page};

    fn authors(page: &Page) -> usize {
        page.to_blocks()
            .blocks
            .iter()
            .map(|block| match &block.body {
                BlockBody::AuthorIds(rows) => rows.len(),
                _ => 0,
            })
            .sum()
    }

    let cloud = FakeCloud::default();
    let first = named_client(&cloud, 7, "tablet", "notes");
    let (document, id) = document_with_a_page(&first).await;
    let mut page = first.blank_page(document, id, DeviceModel::Rm110).unwrap();
    page.edit().unwrap().add_layer("one").unwrap();
    let written = first.put_page(document, id, &page).await.unwrap();
    let before = authors(&page);
    assert_eq!(page.authors().count(), before);

    let second = named_client(&cloud, 1_007, "tablet", "notes");
    let mut again = second.page(written, id).await.unwrap().unwrap();
    again.edit().unwrap().add_layer("two").unwrap();
    assert_eq!(authors(&again), before);

    let other = named_client(&cloud, 7, "tablet", "other");
    let mut again = other.adopt(written, id, again.into_inner().2).unwrap();
    again.edit().unwrap().add_layer("three").unwrap();
    assert_eq!(authors(&again), before + 1);
    assert_eq!(again.authors().count(), before + 1);
}

#[tokio::test]
async fn an_item_gone_from_the_account_is_not_found() {
    let cloud = FakeCloud::default();
    let api = client(&cloud);
    let folder = api.create_folder("gone", Destination::Root).await.unwrap();
    api.purge(folder).await.unwrap();
    for error in [
        api.rename(folder, "again").await.unwrap_err(),
        api.purge(folder).await.unwrap_err(),
    ] {
        assert!(matches!(error, ItemError::NotFound(id) if id == folder.id()));
    }
}

#[tokio::test]
async fn a_page_file_that_is_not_a_page_is_refused_and_an_old_page_is_read_only() {
    let cloud = FakeCloud::default();
    let api = client(&cloud);
    let (document, page) = document_with_a_page(&api).await;
    let garbled = api
        .put_many_page_bytes(document, &[(page, Bytes::from_static(b"not a page"))])
        .await
        .unwrap();
    let error = api.page(garbled, page).await.unwrap_err();
    assert!(matches!(
        error,
        OpenPageError::Account(Error::Validation(error))
            if matches!(error.kind(), ValidationErrorKind::Page { .. })
    ));

    let mut old = format!("{:43}", "reMarkable .lines file, version=5").into_bytes();
    old.extend(0u32.to_le_bytes());
    let written = api
        .put_many_page_bytes(garbled, &[(page, Bytes::from(old.clone()))])
        .await
        .unwrap();
    let mut read = api.page(written, page).await.unwrap().unwrap();
    assert_eq!(read.to_bytes(), old);
    assert!(read.legacy().is_some_and(|legacy| legacy.layers.is_empty()));
    assert!(read.is_read_only());
    assert_eq!(
        read.edit().err(),
        Some(crate::files::page::EditError::ReadOnly)
    );
}

#[tokio::test]
async fn a_page_the_document_does_not_list_is_refused() {
    let cloud = FakeCloud::default();
    let api = client(&cloud);
    let (document, _) = document_with_a_page(&api).await;

    assert!(matches!(
        api.highlights(document, PageId::named("no-such-page"))
            .await
            .unwrap_err(),
        PageError::PageNotFound { .. }
    ));
    let before = cloud.traffic().root_writes;
    let error = api
        .put_highlights(
            document,
            PageId::named("no-such-page"),
            &mut PageHighlights::default(),
        )
        .await
        .unwrap_err();
    assert!(matches!(
        &error,
        PutPageError::PagesNotFound { id, pages }
            if *id == document.id() && pages == &["no-such-page"]
    ));
    assert_eq!(cloud.traffic().root_writes, before);
}

#[tokio::test]
async fn writing_no_pages_writes_nothing() {
    let cloud = FakeCloud::default();
    let api = client(&cloud);
    let (document, _) = document_with_a_page(&api).await;

    let before = cloud.traffic().root_writes;
    assert_eq!(
        api.put_many_highlights(document, Vec::<(PageId, &mut PageHighlights)>::new())
            .await
            .unwrap(),
        document
    );
    assert_eq!(
        api.put_many_page_metadata(document, Vec::<(PageId, &mut PageMetadata)>::new())
            .await
            .unwrap(),
        document
    );
    assert_eq!(cloud.traffic().root_writes, before);
}

#[tokio::test]
async fn a_page_given_twice_is_refused_and_both_files_keep_their_edits() {
    let cloud = FakeCloud::default();
    let api = client(&cloud);
    let (document, page) = document_with_a_page(&api).await;
    let mut ink = PageMetadata::new(vec![crate::files::PageLayer::new("ink")]);
    let mut pen = PageMetadata::new(vec![crate::files::PageLayer::new("pen")]);

    let before = cloud.traffic();
    let error = api
        .put_many_page_metadata(document, [(page, &mut ink), (page, &mut pen)])
        .await
        .unwrap_err();
    assert!(matches!(
        &error,
        PutPageError::PageTwice { id, page: twice } if *id == document.id() && *twice == page
    ));
    assert!(ink.has_edits() && pen.has_edits());
    let after = cloud.traffic();
    assert_eq!(
        (after.root_reads, after.root_writes),
        (before.root_reads, before.root_writes)
    );
}

#[tokio::test]
async fn a_drawn_page_given_twice_is_refused_and_neither_is_written() {
    let cloud = FakeCloud::default();
    let api = client(&cloud);
    let (document, page) = document_with_a_page(&api).await;
    let blank = || crate::files::page::Page::blank(crate::files::page::DeviceModel::Rm110);

    let before = cloud.traffic();
    let error = api
        .put_many_pages(document, [(page, blank()), (page, blank())])
        .await
        .unwrap_err();
    assert!(matches!(
        &error,
        PutPageError::PageTwice { id, page: twice } if *id == document.id() && *twice == page
    ));
    let after = cloud.traffic();
    assert_eq!(
        (after.root_reads, after.root_writes),
        (before.root_reads, before.root_writes)
    );
}

#[tokio::test]
async fn a_sidecar_write_that_loses_its_race_is_re_applied() {
    let cloud = FakeCloud::default();
    let api = client(&cloud);
    let (document, page) = document_with_a_page(&api).await;

    let fragment = || {
        vec![crate::files::HighlightFragment::new(
            "a",
            crate::files::Color::Gray,
            0,
            1,
            Vec::new(),
        )]
    };
    let (_, _, mut highlights) = api.highlights(document, page).await.unwrap().into_inner();
    let mut stale = highlights.clone();
    highlights.add_highlight(fragment());
    cloud.steal_races(1);
    let written = api
        .put_highlights(document, page, &mut highlights)
        .await
        .unwrap();
    assert_sound(&cloud);
    assert_eq!(
        api.highlights(written, page).await.unwrap().to_bytes(),
        highlights.to_bytes()
    );
    stale.add_highlight(fragment());
    assert!(matches!(
        api.put_highlights(written, page, &mut stale)
            .await
            .unwrap_err(),
        PutPageError::HashChanged { .. }
    ));
}

#[tokio::test]
async fn purge_drops_an_item_rather_than_moving_it() {
    let cloud = FakeCloud::default();
    let api = client(&cloud);
    let doomed = api
        .create_document(
            "doomed",
            DocumentBody::Given {
                body: &Bytes::from_static(b"one"),
                kind: BodyKind::Pdf,
            },
            Destination::Root,
            &DocumentOptions::default(),
        )
        .await
        .unwrap();
    let kept = api
        .create_document(
            "kept",
            DocumentBody::Given {
                body: &Bytes::from_static(b"two"),
                kind: BodyKind::Pdf,
            },
            Destination::Root,
            &DocumentOptions::default(),
        )
        .await
        .unwrap();

    let before = cloud.traffic();
    api.purge(doomed).await.unwrap();
    assert_sound(&cloud);

    assert_eq!(
        api.list_refs().await.unwrap().collect::<Vec<_>>(),
        vec![kept.untyped()]
    );
    let after = cloud.traffic();
    assert_eq!(
        after.blob_writes - before.blob_writes,
        1,
        "only the root index is written; the item is dropped, not marked as anything"
    );
    assert_eq!(after.root_writes - before.root_writes, 1);
}

#[tokio::test]
async fn purge_refuses_a_ref_the_root_does_not_list() {
    let cloud = FakeCloud::default();
    let api = client(&cloud);
    let kept = api
        .create_document(
            "kept",
            DocumentBody::Given {
                body: &Bytes::from_static(b"one"),
                kind: BodyKind::Pdf,
            },
            Destination::Root,
            &DocumentOptions::default(),
        )
        .await
        .unwrap();
    let stale = ItemRef::new(kept.id(), FileHash::of(b"an older state"));

    let error = api.purge(stale).await.unwrap_err();
    assert!(matches!(error, ItemError::HashChanged { current } if current == kept.untyped()));
    assert_eq!(
        api.list_refs().await.unwrap().collect::<Vec<_>>(),
        vec![kept.untyped()]
    );
}

#[tokio::test]
async fn purge_trash_removes_a_trashed_folder_and_everything_inside_it() {
    let cloud = FakeCloud::default();
    let api = client(&cloud);
    let folder = api.create_folder("box", Destination::Root).await.unwrap();
    let within = api
        .create_document(
            "inside",
            DocumentBody::Given {
                body: &Bytes::from_static(b"one"),
                kind: BodyKind::Pdf,
            },
            Destination::Folder(folder),
            &DocumentOptions::default(),
        )
        .await
        .unwrap();
    let nested = api
        .create_folder("inner box", Destination::Folder(folder))
        .await
        .unwrap();
    let deeper = api
        .create_document(
            "deeper",
            DocumentBody::Given {
                body: &Bytes::from_static(b"two"),
                kind: BodyKind::Pdf,
            },
            Destination::Folder(nested),
            &DocumentOptions::default(),
        )
        .await
        .unwrap();
    let kept = api
        .create_document(
            "kept",
            DocumentBody::Given {
                body: &Bytes::from_static(b"three"),
                kind: BodyKind::Pdf,
            },
            Destination::Root,
            &DocumentOptions::default(),
        )
        .await
        .unwrap();
    // only the folder moves; its contents keep naming it, as the device leaves them
    let trashed = api.trash(folder).await.unwrap();

    let before = cloud.traffic().root_writes;
    let mut purged = api.purge_trash().await.unwrap();
    assert_sound(&cloud);

    purged.sort();
    let mut expected = vec![trashed.id(), within.id(), nested.id(), deeper.id()];
    expected.sort();
    assert_eq!(purged, expected);
    assert_eq!(
        api.list_refs().await.unwrap().collect::<Vec<_>>(),
        vec![kept.untyped()]
    );
    assert_eq!(
        cloud.traffic().root_writes - before,
        1,
        "one root write for the whole tree"
    );
}

#[tokio::test]
async fn purge_leaves_a_folders_contents_and_purge_all_takes_them() {
    let cloud = FakeCloud::default();
    let api = client(&cloud);
    let alone = api.create_folder("alone", Destination::Root).await.unwrap();
    let left = api
        .create_folder("left", Destination::Folder(alone))
        .await
        .unwrap();
    api.purge(alone).await.unwrap();
    assert!(cloud.metadata(left.id().text().as_str()).is_some());

    let folder = api.create_folder("box", Destination::Root).await.unwrap();
    let nested = api
        .create_folder("inner box", Destination::Folder(folder))
        .await
        .unwrap();
    let deeper = api
        .create_folder("deeper", Destination::Folder(nested))
        .await
        .unwrap();
    let mut purged = api.purge_all(folder).await.unwrap();
    purged.sort();
    let mut expected = vec![folder.id(), nested.id(), deeper.id()];
    expected.sort();
    assert_eq!(purged, expected);
    assert_eq!(
        api.list_refs().await.unwrap().collect::<Vec<_>>(),
        vec![left.untyped()]
    );
}

#[tokio::test]
async fn purge_all_stops_at_a_document() {
    let cloud = FakeCloud::default();
    let api = client(&cloud);
    let hash = cloud.insert_item(id("box").text().as_str(), "box", Parent::Root);
    cloud.insert_document(id("doc").text().as_str(), "a book", b"pdf");
    cloud.edit_metadata(id("doc").text().as_str(), |metadata| {
        metadata.parent = Parent::Folder(id("box"));
    });
    cloud.insert_item(
        id("under").text().as_str(),
        "under",
        Parent::Folder(id("doc")),
    );

    let mut purged: Vec<ItemId> = api
        .purge_all(ItemRef::assume(id("box"), hash))
        .await
        .unwrap();
    purged.sort();
    let mut expected = vec![id("box"), id("doc")];
    expected.sort();
    assert_eq!(purged, expected);
    assert!(cloud.metadata(id("under").text().as_str()).is_some());
}

#[tokio::test]
async fn purge_all_ends_in_a_parent_cycle() {
    let cloud = FakeCloud::default();
    let api = client(&cloud);
    cloud.insert_item(id("a").text().as_str(), "a", Parent::Folder(id("b")));
    let hash = cloud.insert_item(id("b").text().as_str(), "b", Parent::Folder(id("a")));

    let purged = api.purge_all(ItemRef::assume(id("b"), hash)).await.unwrap();
    assert_eq!(purged.len(), 2);
    assert_eq!(api.list_refs().await.unwrap().count(), 0);
}

#[tokio::test]
async fn purge_trash_leaves_out_an_item_with_no_metadata() {
    let cloud = FakeCloud::default();
    let api = client(&cloud);
    let folder = api.create_folder("box", Destination::Root).await.unwrap();
    let trashed = api.trash(folder).await.unwrap();
    cloud.insert_document(id("broken").text().as_str(), "a book", b"pdf");
    cloud.remove_file_ending(id("broken").text().as_str(), ".metadata");

    assert_eq!(api.purge_trash().await.unwrap(), vec![trashed.id()]);
    let left: Vec<ItemId> = api
        .list_refs()
        .await
        .unwrap()
        .map(|item| item.id())
        .collect();
    assert_eq!(left, vec![id("broken")]);
}

#[tokio::test]
async fn purge_trash_leaves_the_contents_of_a_folder_that_is_not_in_the_trash() {
    let cloud = FakeCloud::default();
    let api = client(&cloud);
    let folder = api.create_folder("box", Destination::Root).await.unwrap();
    let within = api
        .create_document(
            "inside",
            DocumentBody::Given {
                body: &Bytes::from_static(b"one"),
                kind: BodyKind::Pdf,
            },
            Destination::Folder(folder),
            &DocumentOptions::default(),
        )
        .await
        .unwrap();
    let elsewhere = api
        .create_document(
            "elsewhere",
            DocumentBody::Given {
                body: &Bytes::from_static(b"two"),
                kind: BodyKind::Pdf,
            },
            Destination::Root,
            &DocumentOptions::default(),
        )
        .await
        .unwrap();
    let trashed = api.trash(elsewhere).await.unwrap();

    assert_eq!(api.purge_trash().await.unwrap(), vec![trashed.id()]);
    assert_sound(&cloud);
    let mut left = api.list_refs().await.unwrap().collect::<Vec<_>>();
    left.sort_by_key(ItemRef::id);
    let mut expected = vec![folder.untyped(), within.untyped()];
    expected.sort_by_key(ItemRef::id);
    assert_eq!(left, expected);
}

#[tokio::test]
async fn purge_trash_leaves_a_parent_cycle_outside_the_trash_alone() {
    let cloud = FakeCloud::default();
    let api = client(&cloud);
    cloud.insert_item(id("a").text().as_str(), "a", Parent::Folder(id("b")));
    cloud.insert_item(id("b").text().as_str(), "b", Parent::Folder(id("a")));
    cloud.insert_item(id("c").text().as_str(), "c", Parent::Trash);

    let purged = api.purge_trash().await.unwrap();
    assert_eq!(purged, vec![id("c")]);
    assert_eq!(api.list_refs().await.unwrap().count(), 2);
}

#[tokio::test]
async fn purging_trashed_items_takes_exactly_them_in_one_write() {
    let cloud = FakeCloud::default();
    let api = client(&cloud);
    cloud.insert_item(id("binned").text().as_str(), "binned", Parent::Trash);
    cloud.insert_item(
        id("inside").text().as_str(),
        "inside",
        Parent::Folder(id("binned")),
    );
    cloud.insert_item(id("also").text().as_str(), "also", Parent::Trash);
    cloud.insert_item(id("out").text().as_str(), "out", Parent::Root);

    let before = cloud.traffic().root_writes;
    assert!(matches!(
        api.purge_trash_items(&[id("also"), id("out")]).await,
        Err(crate::PurgeItemsError::NotInTrash(out)) if out == id("out")
    ));
    assert!(matches!(
        api.purge_trash_items(&[id("missing")]).await,
        Err(crate::PurgeItemsError::NotFound(missing)) if missing == id("missing")
    ));
    assert_eq!(
        cloud.traffic().root_writes,
        before,
        "a refused purge writes nothing"
    );

    api.purge_trash_items(&[id("inside"), id("also")])
        .await
        .unwrap();
    assert_eq!(cloud.traffic().root_writes, before + 1);
    let mut left: Vec<ItemId> = api
        .list_refs()
        .await
        .unwrap()
        .map(|item| item.id())
        .collect();
    left.sort();
    let mut expected = vec![id("binned"), id("out")];
    expected.sort();
    assert_eq!(left, expected);
}

#[tokio::test]
async fn purge_trash_with_an_empty_trash_writes_nothing() {
    let cloud = FakeCloud::default();
    let api = client(&cloud);
    let kept = api
        .create_document(
            "kept",
            DocumentBody::Given {
                body: &Bytes::from_static(b"one"),
                kind: BodyKind::Pdf,
            },
            Destination::Root,
            &DocumentOptions::default(),
        )
        .await
        .unwrap();

    let before = cloud.traffic().root_writes;
    assert_eq!(api.purge_trash().await.unwrap(), []);
    assert_eq!(
        cloud.traffic().root_writes,
        before,
        "an unchanged root would burn a generation"
    );
    assert_eq!(
        api.list_refs().await.unwrap().collect::<Vec<_>>(),
        vec![kept.untyped()]
    );
}

#[tokio::test]
async fn bulk_purge_is_one_root_write() {
    let cloud = FakeCloud::default();
    let api = client(&cloud);
    let first = api
        .create_document(
            "one",
            DocumentBody::Given {
                body: &Bytes::from_static(b"one"),
                kind: BodyKind::Pdf,
            },
            Destination::Root,
            &DocumentOptions::default(),
        )
        .await
        .unwrap();
    let second = api
        .create_document(
            "two",
            DocumentBody::Given {
                body: &Bytes::from_static(b"two"),
                kind: BodyKind::Pdf,
            },
            Destination::Root,
            &DocumentOptions::default(),
        )
        .await
        .unwrap();
    let kept = api
        .create_document(
            "three",
            DocumentBody::Given {
                body: &Bytes::from_static(b"three"),
                kind: BodyKind::Pdf,
            },
            Destination::Root,
            &DocumentOptions::default(),
        )
        .await
        .unwrap();

    let before = cloud.traffic().root_writes;
    let result = api.purge_many(&[first, second]).await.unwrap();
    assert_sound(&cloud);

    assert_eq!(result.done, vec![first, second]);
    assert_eq!(result.not_found, []);
    assert_eq!(
        api.list_refs().await.unwrap().collect::<Vec<_>>(),
        vec![kept.untyped()]
    );
    assert_eq!(cloud.traffic().root_writes - before, 1);
}

#[tokio::test]
async fn bulk_purge_reports_what_changed_or_is_gone_and_removes_nothing_by_id_alone() {
    let cloud = FakeCloud::default();
    let api = client(&cloud);
    let present = api
        .create_document(
            "one",
            DocumentBody::Given {
                body: &Bytes::from_static(b"one"),
                kind: BodyKind::Pdf,
            },
            Destination::Root,
            &DocumentOptions::default(),
        )
        .await
        .unwrap();
    let stale = ItemRef::new(present.id(), FileHash::of(b"an older state"));
    let absent = ItemRef::new(id("absent"), FileHash::of(b"never written"));

    let before = cloud.traffic().root_writes;
    let result = api.purge_many(&[stale, absent]).await.unwrap();

    assert_eq!(result.done, []);
    assert_eq!(result.changed, vec![present.untyped()]);
    assert_eq!(result.not_found, vec![absent]);
    assert_eq!(
        api.list_refs().await.unwrap().collect::<Vec<_>>(),
        vec![present.untyped()]
    );
    assert_eq!(cloud.traffic().root_writes, before);
}

#[tokio::test]
async fn commit_deletes_an_item() {
    let cloud = FakeCloud::default();
    let api = client(&cloud);
    let doomed = api
        .create_folder("doomed", Destination::Root)
        .await
        .unwrap();
    let kept = api.create_folder("kept", Destination::Root).await.unwrap();
    let generation = api.refresh().await.unwrap().generation;

    let outcome = api
        .commit(
            &[
                Mutation::new(doomed.id(), Edit::Rename("ignored".to_owned())),
                Mutation::new(doomed.id(), Edit::Delete),
                Mutation::new(id("ghost"), Edit::Delete),
            ],
            generation,
        )
        .await
        .unwrap();
    assert_sound(&cloud);

    assert_eq!(outcome.applied, vec![doomed.id()]);
    assert_eq!(outcome.not_found, vec![id("ghost")]);
    assert_eq!(
        api.list_refs().await.unwrap().collect::<Vec<_>>(),
        vec![kept.untyped()]
    );
}

#[tokio::test]
async fn commit_deletes_a_folder_the_same_batch_empties() {
    let cloud = FakeCloud::default();
    let api = client(&cloud);
    let folder = api.create_folder("box", Destination::Root).await.unwrap();
    let within = api
        .create_document(
            "inside",
            DocumentBody::Given {
                body: &Bytes::from_static(b"one"),
                kind: BodyKind::Pdf,
            },
            Destination::Folder(folder),
            &DocumentOptions::default(),
        )
        .await
        .unwrap();
    let generation = api.refresh().await.unwrap().generation;

    let outcome = api
        .commit(
            &[
                Mutation::new(within.id(), Edit::Move(Parent::Root)),
                Mutation::new(folder.id(), Edit::Delete),
            ],
            generation,
        )
        .await
        .unwrap();
    assert_sound(&cloud);

    assert!(outcome.applied.contains(&folder.id()));
    assert!(cloud.metadata(folder.id().text().as_str()).is_none());
    assert_eq!(
        cloud
            .metadata(within.id().text().as_str())
            .unwrap()
            .parent(),
        Parent::Root
    );
}

#[tokio::test]
async fn edits_document_content() {
    let cloud = FakeCloud::default();
    let api = client(&cloud);
    let document = api
        .create_document(
            "book",
            DocumentBody::Given {
                body: &Bytes::from_static(b"epub"),
                kind: BodyKind::Epub,
            },
            Destination::Root,
            &DocumentOptions::default(),
        )
        .await
        .unwrap();
    let install = api.raw().install().to_string();
    let mut content = api.content(document).await.unwrap();
    content.set_field(&crate::files::ContentField::LineHeight(Some(180)));
    content.set_field(&crate::files::ContentField::TextScale(1.5));
    content.add_tag("work");
    content.add_tag("work");
    content.add_tag("later");
    content.remove_tag("later");
    let shown = format!("{content:?}");
    assert!(shown.contains("DocumentContent") && !shown.contains(&install));
    let edited = api.put_content(document, &mut content).await.unwrap();
    assert_sound(&cloud);

    let content = api.content(edited).await.unwrap();
    let document = &content;
    assert_eq!(document.line_height(), Some(180));
    assert!((document.text_scale() - 1.5).abs() < f64::EPSILON);
    let Some(crate::files::Tags::Structured(tags)) = document.tags() else {
        panic!("a tag added is stamped: {:?}", document.tags());
    };
    assert_eq!(tags.len(), 1, "a tag added twice is there once");
    assert_eq!(tags[0].name, "work");
    assert!(tags[0].timestamp.as_u64().unwrap() > 0);
}

/// a notebook with the page list the tablet writes, of one page `p0`
#[cfg(feature = "library")]
fn notebook_with_a_page(cloud: &FakeCloud) -> (ItemRef<Document>, PageId) {
    let doc = id("notebook");
    let metadata = Metadata::new_item_at("notebook", Parent::Root, ItemKind::Document, 1_000);
    let content = crate::test_support::notebook(&["p0"]);
    let hash = cloud.insert_files(
        doc.text().as_str(),
        &[
            (format!("{doc}.metadata"), metadata.to_bytes()),
            (
                format!("{doc}.content"),
                serde_json::to_vec(&content).unwrap(),
            ),
        ],
    );
    (ItemRef::assume(doc, hash), PageId::named("p0"))
}

#[cfg(feature = "library")]
#[tokio::test]
async fn edits_a_documents_pages_and_page_tags_in_one_write() {
    let cloud = FakeCloud::default();
    let api = client(&cloud);
    let (document, first) = notebook_with_a_page(&cloud);
    let before = cloud.traffic().root_writes;
    let mut content = api.content(document).await.unwrap();
    let second = content.add_page(crate::files::PagePosition::End).unwrap();
    let third = content.add_page_after(first).unwrap();
    assert_ne!(second, third, "each page added gets its own id");
    content
        .move_page(first, crate::files::PagePosition::End)
        .unwrap();
    content.move_page_after(third, third).unwrap();
    content.add_page_tag(second, "figure").unwrap();
    content.add_page_tag(third, "figure").unwrap();
    content.remove_page_tag(third, "figure").unwrap();
    content.delete_page(third).unwrap();
    content.set_extra("kept", true.into()).unwrap();
    let edited = api.put_content(document, &mut content).await.unwrap();
    assert_eq!(cloud.traffic().root_writes - before, 1);
    assert_sound(&cloud);

    let content = api.content(edited).await.unwrap();
    let document_content = &content;
    assert_eq!(
        document_content.page_order().collect::<Vec<_>>(),
        [second, first]
    );
    assert_eq!(document_content.extra().get("kept"), Some(&true.into()));
    let tagged: Vec<(PageId, &str)> = document_content
        .page_tags()
        .into_iter()
        .flatten()
        .map(|tag| (tag.page_id, tag.name.as_str()))
        .collect();
    assert_eq!(tagged, [(second, "figure")]);
}

#[cfg(feature = "library")]
#[tokio::test]
async fn a_refused_document_edit_changes_nothing() {
    use crate::files::{ContentEditError, DocumentEditError, PageNotFound};
    let cloud = FakeCloud::default();
    let api = client(&cloud);
    let (document, first) = notebook_with_a_page(&cloud);
    let missing = PageId::named("missing");
    let before = cloud.traffic().root_writes;
    let mut content = api.content(document).await.unwrap();
    let read = content.clone();
    assert_eq!(
        content.add_page_tag(missing, "figure"),
        Err(PageNotFound(missing))
    );
    assert_eq!(
        content.move_page_after(first, missing),
        Err(DocumentEditError::PageNotFound(missing))
    );
    assert_eq!(*content, read, "a refused call changes nothing");
    assert!(!content.has_edits());
    assert_eq!(
        api.put_content(document, &mut content).await.unwrap(),
        document
    );
    assert_eq!(
        cloud.traffic().root_writes,
        before,
        "a file with no edits is never written"
    );

    assert!(content.move_page_after(first, missing).is_err());
    content.add_tag("after");
    let edited = api.put_content(document, &mut content).await.unwrap();
    let content = api.content(edited).await.unwrap();
    assert!(content.tags().unwrap().names().eq(["after"]));

    let (pdf, page) = document_with_a_page(&api).await;
    let mut content = api.content(pdf).await.unwrap();
    content.set_raw_pages(None);
    assert_eq!(
        content.delete_page(page),
        Err(DocumentEditError::PageList(ContentEditError::NoPageList)),
        "a document that lists no page ids yet has none to edit"
    );
    assert_eq!(
        content.add_page(crate::files::PagePosition::End),
        Err(ContentEditError::NoPageList)
    );
}

#[tokio::test]
async fn a_folders_tags_are_added_and_removed_by_name() {
    let cloud = FakeCloud::default();
    let api = client(&cloud);
    let folder = api.create_folder("shelf", Destination::Root).await.unwrap();
    let mut content = api.content(folder).await.unwrap();
    content.add_tag("one");
    content.add_tag("two");
    content.remove_tag("one");
    let edited = api.put_content(folder, &mut content).await.unwrap();
    let content = api.content(edited).await.unwrap();
    assert!(content.tags().unwrap().names().eq(["two"]));
}

#[tokio::test]
async fn a_file_put_after_its_item_changed_is_refused() {
    let cloud = FakeCloud::default();
    let api = client(&cloud);
    let folder = api.create_folder("shelf", Destination::Root).await.unwrap();
    let mut metadata = api.metadata(folder).await.unwrap();
    metadata.set_name("mine");
    let renamed = api.rename(folder, "theirs").await.unwrap();
    let before = cloud.traffic().root_writes;
    let error = api.put_metadata(folder, &mut metadata).await.unwrap_err();
    assert!(
        matches!(error, ItemError::HashChanged { current } if current == renamed),
        "{error}"
    );
    assert_eq!(cloud.traffic().root_writes, before);
    assert_eq!(api.metadata(renamed).await.unwrap().name(), "theirs");
}

#[tokio::test]
async fn a_failed_put_keeps_the_file_and_a_put_moves_it_on() {
    let cloud = FakeCloud::default();
    let api = client(&cloud);
    let folder = api.create_folder("shelf", Destination::Root).await.unwrap();
    let mut content = api.content(folder).await.unwrap();
    content.add_tag("one");
    let mut other = api.content(folder).await.unwrap();
    let moved = api
        .put_content(folder, other.add_tag("elsewhere"))
        .await
        .unwrap();
    assert!(api.put_content(folder, &mut content).await.is_err());
    assert!(content.tags().unwrap().names().eq(["one"]));
    assert!(content.has_edits(), "a refused put leaves the edits");

    let mut content = api.content(moved).await.unwrap();
    content.add_tag("one");
    let first = api.put_content(moved, &mut content).await.unwrap();
    content.add_tag("two");
    let second = api.put_content(first, &mut content).await.unwrap();
    let content = api.content(second).await.unwrap();
    assert!(
        content
            .tags()
            .unwrap()
            .names()
            .eq(["elsewhere", "one", "two"])
    );
    assert_sound(&cloud);
}

#[tokio::test]
async fn a_content_put_dates_the_item_and_counts_its_version_up() {
    let cloud = FakeCloud::default();
    let api = client(&cloud);
    let folder = api.create_folder("shelf", Destination::Root).await.unwrap();
    let before = api.metadata(folder).await.unwrap();
    api.platform().advance(60_000);
    let mut content = api.content(folder).await.unwrap();
    content.add_tag("one");
    let edited = api.put_content(folder, &mut content).await.unwrap();
    let after = api.metadata(edited).await.unwrap();
    assert!(after.last_modified() > before.last_modified());
    assert_eq!(after.version(), Some(before.version().unwrap_or(0) + 1));
    assert_eq!(after.metadata_modified(), Some(true));
}

#[tokio::test]
#[expect(
    clippy::panic_in_result_fn,
    reason = "the test returns a result so the line it checks can use `?`"
)]
async fn a_metadata_is_read_set_and_put_in_one_line() -> Result<(), Box<dyn std::error::Error>> {
    let cloud = FakeCloud::default();
    let client = client(&cloud);
    let item = client
        .create_folder("shelf", Destination::Root)
        .await
        .unwrap();
    let item = client
        .put_metadata(item, client.metadata(item).await?.set_starred(true))
        .await?;
    assert!(client.metadata(item).await?.starred());
    Ok(())
}

#[tokio::test]
async fn a_put_moves_the_file_on_so_its_next_edit_puts_too() {
    let cloud = FakeCloud::default();
    let api = client(&cloud);
    let folder = api.create_folder("shelf", Destination::Root).await.unwrap();
    let mut metadata = api.metadata(folder).await.unwrap();
    let renamed = api
        .put_metadata(folder, metadata.set_name("one"))
        .await
        .unwrap();
    assert!(!metadata.has_edits());
    let starred = api
        .put_metadata(renamed, metadata.set_starred(true))
        .await
        .unwrap();
    let read = api.metadata(starred).await.unwrap();
    assert_eq!((read.name(), read.starred()), ("one", true));
    assert_eq!(read.version(), metadata.version());
    assert_eq!(read.to_bytes(), metadata.to_bytes());
}

#[tokio::test]
async fn a_metadata_put_goes_through_after_the_item_s_other_files_change() {
    let cloud = FakeCloud::default();
    let api = client(&cloud);
    let folder = api.create_folder("shelf", Destination::Root).await.unwrap();
    let mut metadata = api.metadata(folder).await.unwrap();
    let mut content = api.content(folder).await.unwrap();
    let tagged = api
        .put_content(folder, content.add_tag("one"))
        .await
        .unwrap();
    let refused = api
        .put_metadata(folder, metadata.set_name("two"))
        .await
        .unwrap_err();
    assert!(
        matches!(refused, ItemError::HashChanged { current } if current == tagged),
        "the content put wrote the `.metadata` too: {refused:?}"
    );
    let mut metadata = api.metadata(tagged).await.unwrap();
    let mut content = api.content(tagged).await.unwrap();
    let renamed = api
        .put_metadata(tagged, metadata.set_name("two"))
        .await
        .unwrap();
    let retagged = api
        .put_content(tagged, content.add_tag("three"))
        .await
        .unwrap();
    assert_ne!(renamed, retagged);
    assert_eq!(api.metadata(retagged).await.unwrap().name(), "two");
    assert!(
        api.content(retagged)
            .await
            .unwrap()
            .tags()
            .unwrap()
            .names()
            .eq(["one", "three"])
    );
}

#[tokio::test]
async fn a_content_made_from_a_seed_adds_pages_and_is_put() {
    let cloud = FakeCloud::default();
    let api = client(&cloud);
    let doc = id("fresh");
    let content = crate::files::DocumentContent::new(
        crate::entities::DocumentKind::Notebook,
        PageIdSeed::random(),
    );
    let metadata = Metadata::new_item_at("fresh", Parent::Root, ItemKind::Document, 1_000);
    let hash = cloud.insert_files(
        doc.text().as_str(),
        &[
            (format!("{doc}.metadata"), metadata.to_bytes()),
            (format!("{doc}.content"), content.to_bytes()),
        ],
    );
    let document: ItemRef<Document> = ItemRef::assume(doc, hash);
    let mut content = content;
    let first = content.add_page(crate::files::PagePosition::End).unwrap();
    let second = content.add_page(crate::files::PagePosition::End).unwrap();
    assert_ne!(first, second);
    let written = api.put_content(document, &mut content).await.unwrap();
    assert_sound(&cloud);
    let read = api.content(written).await.unwrap();
    assert_eq!(read.page_order().collect::<Vec<_>>(), [first, second]);
    let authors = read.page_list().unwrap().authors.as_ref().unwrap();
    assert_eq!(
        authors.len(),
        1,
        "the pages are signed as this install: {authors:?}"
    );
    assert!(!authors[0].uuid.names(crate::files::edit::UNSIGNED_AUTHOR));
    assert_eq!(
        read.to_bytes(),
        content.to_bytes(),
        "the put moved the file on"
    );
}

#[test]
fn a_copy_of_a_content_draws_page_ids_of_its_own() {
    let mut original = crate::files::DocumentContent::new(
        crate::entities::DocumentKind::Notebook,
        PageIdSeed::random(),
    );
    let mut copy = original.clone();
    let from_original = original.add_page(crate::files::PagePosition::End).unwrap();
    let from_copy = copy.add_page(crate::files::PagePosition::End).unwrap();
    assert_ne!(from_original, from_copy);
}

#[test]
fn serde_saves_a_content_with_its_edits_and_reads_it_back() {
    let mut content = crate::files::DocumentContent::new(
        crate::entities::DocumentKind::Notebook,
        PageIdSeed::random(),
    );
    content.add_tag("kept");
    content.add_page(crate::files::PagePosition::End).unwrap();
    let saved = serde_json::to_string(&content).unwrap();
    let read: crate::files::DocumentContent = serde_json::from_str(&saved).unwrap();
    assert_eq!(read, content);
    assert!(read.has_edits());
    assert_eq!(read.to_bytes(), content.to_bytes());

    // each load draws its own page ids
    let mut again: crate::files::DocumentContent = serde_json::from_str(&saved).unwrap();
    let mut read = read;
    assert_ne!(
        read.add_page(crate::files::PagePosition::End).unwrap(),
        again.add_page(crate::files::PagePosition::End).unwrap()
    );
}

#[tokio::test]
async fn a_put_with_no_change_makes_no_write() {
    let cloud = FakeCloud::default();
    let api = client(&cloud);
    let folder = api.create_folder("shelf", Destination::Root).await.unwrap();
    let before = cloud.traffic().root_writes;
    let mut unchanged = api.content(folder).await.unwrap();
    let mut metadata = api.metadata(folder).await.unwrap();
    assert_eq!(
        api.put_content(folder, &mut unchanged).await.unwrap(),
        folder
    );
    assert_eq!(
        api.put_metadata(folder, &mut metadata).await.unwrap(),
        folder
    );
    assert_eq!(cloud.traffic().root_writes, before);
}

#[tokio::test]
async fn a_folder_without_a_content_takes_a_tag() {
    let cloud = FakeCloud::default();
    let hash = cloud.insert_bare_folder(id("bare").text().as_str(), "bare");
    let api = client(&cloud);
    let folder = ItemRef::<Folder>::assume(id("bare"), hash);
    let mut content = api.content(folder).await.unwrap();
    content.add_tag("one");
    let edited = api.put_content(folder, &mut content).await.unwrap();
    assert_sound(&cloud);
    let content = api.content(edited).await.unwrap();
    assert!(content.tags().unwrap().names().eq(["one"]));
    let template = api.check_kind::<Template>(edited.untyped()).await;
    assert!(
        matches!(
            template,
            Err(KindError::WrongKind {
                expected: ItemKind::Template,
                ..
            })
        ),
        "{template:?}"
    );
}

#[tokio::test]
async fn bulk_move_is_one_root_write_and_reports_what_it_missed() {
    let cloud = FakeCloud::default();
    let api = client(&cloud);
    let first = api.create_folder("one", Destination::Root).await.unwrap();
    let second = api.create_folder("two", Destination::Root).await.unwrap();
    let phantom = ItemRef::assume(id("dead"), first.hash());

    let before = cloud.traffic().root_writes;
    let result = api
        .move_many(&[first, second, phantom], Destination::Trash)
        .await
        .unwrap();
    assert_sound(&cloud);

    assert_eq!(result.done.len(), 2);
    assert_eq!(result.not_found, vec![phantom]);
    assert_eq!(
        cloud.traffic().root_writes - before,
        1,
        "a bulk edit is one write, not one per item"
    );
}

/// a schema 3 account with two identical folders, and the one a lookup by hash would miss
async fn twins() -> (FakeCloud, ItemRef<Folder>) {
    let cloud = FakeCloud::with_schema(SchemaVersion::V3);
    let first = cloud.insert_item(id("first").text().as_str(), "twin", Parent::Root);
    let second = cloud.insert_item(id("second").text().as_str(), "twin", Parent::Root);
    assert_eq!(first, second, "the fixture needs a shared hash");
    let listed = client(&cloud)
        .list_refs()
        .await
        .unwrap()
        .collect::<Vec<_>>();
    (cloud, ItemRef::assume_of(listed[1]))
}

/// whether only `edited` of the two twins changed
fn only_edited<K: Kind>(cloud: &FakeCloud, edited: &ItemRef<K>) -> bool {
    let edited_id = edited.id().text();
    let other = if edited.id() == id("first") {
        id("second")
    } else {
        id("first")
    };
    let untouched = Metadata::new_item_at("twin", Parent::Root, ItemKind::Folder, 1_000);
    cloud.metadata(&edited_id) != Some(untouched.clone())
        && cloud.metadata(other.text().as_str()) == Some(untouched)
}

#[tokio::test]
async fn an_edit_finds_its_item_by_id_as_well_as_hash() {
    let (cloud, later) = twins().await;
    client(&cloud).rename(later, "renamed").await.unwrap();
    assert!(only_edited(&cloud, &later));

    let (cloud, later) = twins().await;
    let api = client(&cloud);
    let mut content = api.content(later).await.unwrap();
    content.add_tag("twin");
    api.put_content(later, &mut content).await.unwrap();
    let unchanged: Vec<ItemRef> = client(&cloud)
        .list_refs()
        .await
        .unwrap()
        .collect::<Vec<_>>()
        .into_iter()
        .filter(|item| item.hash() == later.hash())
        .collect();
    assert_eq!(unchanged.len(), 1);
    assert_ne!(
        unchanged[0].id(),
        later.id(),
        "the edit landed on the other twin"
    );

    let (cloud, later) = twins().await;
    let result = client(&cloud)
        .move_many(std::slice::from_ref(&later), Destination::Trash)
        .await
        .unwrap();
    assert_eq!(result.done.len(), 1);
    assert!(only_edited(&cloud, &later));
    assert_sound(&cloud);
}

#[tokio::test]
async fn a_reference_assembled_from_two_items_is_refused() {
    let cloud = FakeCloud::default();
    let api = client(&cloud);
    let one = api.create_folder("one", Destination::Root).await.unwrap();
    let two = api.create_folder("two", Destination::Root).await.unwrap();
    let crossed = ItemRef::new(one.id(), two.hash());

    let renamed = api.rename(crossed, "either").await.unwrap_err();
    assert!(
        matches!(renamed, ItemError::HashChanged { current } if current == one.untyped()),
        "{renamed:?}"
    );
    let moved = api
        .move_many(std::slice::from_ref(&crossed), Destination::Trash)
        .await;
    assert_eq!(moved.unwrap().changed, vec![one.untyped()]);
    assert_eq!(
        cloud.metadata(two.id().text().as_str()).unwrap().name(),
        "two"
    );
}

#[tokio::test]
async fn a_lost_race_is_re_applied_against_the_new_root() {
    let cloud = FakeCloud::default();
    let api = client(&cloud);
    let folder = api
        .create_folder("shared", Destination::Root)
        .await
        .unwrap();

    // another client writes twice while ours is mid-edit
    cloud.steal_races(2);
    let renamed = api.rename(folder, "mine").await.unwrap();
    assert_sound(&cloud);
    assert_eq!(api.metadata(renamed).await.unwrap().name(), "mine");
}

#[tokio::test]
async fn a_many_item_edit_that_loses_its_race_is_re_applied_in_full() {
    let cloud = FakeCloud::default();
    let api = client(&cloud);
    let folder = api
        .create_folder("folder", Destination::Root)
        .await
        .unwrap();
    let names = ["one", "two", "three"];
    let mut items = Vec::new();
    for name in names {
        items.push(api.create_folder(name, Destination::Root).await.unwrap());
    }
    let phantom = ItemRef::assume(id("dead"), folder.hash());
    let asked = || items.iter().copied().chain([phantom]);

    cloud.steal_races(1);
    let moved = api
        .move_many(asked(), Destination::Folder(folder))
        .await
        .unwrap();
    assert_eq!(moved.done().len(), 3);
    assert_eq!(moved.not_found(), [phantom]);
    let stale = api.trash_many(items.iter().copied()).await.unwrap();
    assert_eq!(stale.done(), []);
    assert_eq!(
        stale.changed(),
        moved.done(),
        "a stale reference is not lost"
    );
    assert_eq!(stale.not_found(), []);
    let inside = cloud
        .named_items()
        .into_iter()
        .filter(|(_, _, parent)| *parent == Parent::Folder(folder.id()))
        .count();
    assert_eq!(inside, 3);

    cloud.steal_races(1);
    let trashed = api.trash_many(moved.done().iter().copied()).await.unwrap();
    assert_eq!(trashed.done().len(), 3);
    assert_eq!(trashed.not_found(), []);
    let in_trash = cloud
        .named_items()
        .into_iter()
        .filter(|(_, _, parent)| *parent == Parent::Trash)
        .count();
    assert_eq!(in_trash, 3);

    cloud.steal_races(1);
    let purged = api
        .purge_many(trashed.done().iter().copied().chain([phantom]))
        .await
        .unwrap();
    assert_eq!(purged.done().len(), 3);
    assert_eq!(purged.not_found(), [phantom]);
    assert_eq!(cloud.named_items().len(), 1);
    assert_sound(&cloud);

    let (document, _) = document_with_a_page(&api).await;
    let mut content = api.content(document).await.unwrap();
    content.set_field(&crate::files::ContentField::LineHeight(Some(200)));
    cloud.steal_races(1);
    let edited = api.put_content(document, &mut content).await.unwrap();
    let content = api.content(edited).await.unwrap();
    assert_eq!(content.line_height(), Some(200));
}

#[tokio::test]
async fn a_lost_race_waits_longer_before_each_retry() {
    let cloud = FakeCloud::default();
    let env = TestEnv::new(cloud.clone());
    let api = crate::fake::from_session(env.clone(), given_session(), &options());
    let folder = api
        .create_folder("shared", Destination::Root)
        .await
        .unwrap();
    assert!(env.slept().is_empty(), "nothing waits without a race");

    // the first loss, against the held root, reads the root anew without a wait
    cloud.steal_races(4);
    api.rename(folder, "mine").await.unwrap();
    let slept = env.slept();
    assert_eq!(slept.len(), 3, "one wait per retry");
    for (attempt, wait) in slept.into_iter().enumerate() {
        assert!(wait <= Duration::from_millis(25 << attempt));
    }
}

#[cfg(feature = "native")]
#[tokio::test]
async fn a_native_platform_waits_on_the_tokio_timer() {
    use crate::platform::Platform as _;
    let platform = crate::platform::native::NativePlatform::default();
    let started = std::time::Instant::now();
    platform.sleep(Duration::from_millis(5)).await;
    assert!(started.elapsed() >= Duration::from_millis(5));
}

#[cfg(feature = "native")]
#[test]
fn a_native_client_yields_edits_that_can_be_spawned() {
    fn spawnable<T: Send>(_: &T) {}
    let api = Client::from_session(
        crate::platform::native::NativePlatform::default(),
        given_session(),
        &options(),
    );
    let folder = ItemRef::new(id("f"), FileHash::of(b"f"));
    spawnable(&api.rename(folder, "name"));
    spawnable(&api.purge_many(&[folder]));
    spawnable(&api.create_folder("name", Destination::Root));
}

#[tokio::test]
async fn a_stale_root_read_does_not_rewind_the_client() {
    let cloud = FakeCloud::default();
    let api = client(&cloud);
    let folder = api.create_folder("first", Destination::Root).await.unwrap();
    let current = api.refresh().await.unwrap();

    cloud.serve_stale_roots(1);
    assert_eq!(
        api.refresh().await.unwrap(),
        current,
        "the older read is refused"
    );

    // and the held root is still usable: the edit commits against the generation kept
    let before = cloud.traffic().root_writes;
    let renamed = api.rename(folder, "renamed").await.unwrap();
    assert_eq!(
        cloud.traffic().root_writes - before,
        1,
        "without a conflict"
    );
    assert_eq!(api.metadata(renamed).await.unwrap().name(), "renamed");
}

#[tokio::test]
async fn an_account_that_went_back_takes_the_client_with_it() {
    let cloud = FakeCloud::default();
    let api = client(&cloud);
    let kept = api.create_folder("kept", Destination::Root).await.unwrap();
    api.create_folder("gone", Destination::Root).await.unwrap();
    cloud.rewind();

    let listed: Vec<_> = api.list_refs().await.unwrap().collect();
    assert_eq!(listed, [kept.untyped()]);
    api.rename(kept, "renamed").await.unwrap();
    api.create_folder("new", Destination::Root).await.unwrap();
    assert_eq!(cloud.named_items().len(), 2);
}

#[tokio::test]
async fn a_late_answer_about_an_older_root_does_not_rewind_the_client() {
    let cloud = FakeCloud::default();
    let api = client(&cloud);
    api.create_folder("kept", Destination::Root).await.unwrap();
    api.create_folder("gone", Destination::Root).await.unwrap();
    cloud.rewind();
    cloud.hold_root_answer();

    let edits = async {
        cloud.root_write_waits().await;
        // the first finds the root this client holds gone, and the account's own
        api.create_folder("one", Destination::Root).await.unwrap();
        api.create_folder("two", Destination::Root).await.unwrap();
        let held = api.held_root().unwrap();
        cloud.answer_root_write();
        held
    };
    let (refreshed, held) = tokio::join!(api.refresh(), edits);
    assert_eq!(api.held_root(), Some(held));
    assert_eq!(refreshed.unwrap(), held);
}

#[tokio::test]
async fn an_older_root_is_refused_when_the_account_cannot_be_asked_about_it() {
    let cloud = FakeCloud::default();
    let api = client(&cloud);
    api.create_folder("first", Destination::Root).await.unwrap();
    let current = api.refresh().await.unwrap();
    cloud.serve_stale_roots(1);
    cloud.lose_root_write_answers(1);
    assert_eq!(api.refresh().await.unwrap(), current);
    assert_eq!(api.refresh().await.unwrap(), current);
}

#[tokio::test]
async fn a_lost_race_gives_up_when_retries_are_off() {
    let cloud = FakeCloud::default();
    let api = crate::fake::from_session(
        TestEnv::new(cloud.clone()),
        given_session(),
        &ClientOptions {
            max_generation_retries: 0,
            ..options()
        },
    );
    let folder = api
        .create_folder("shared", Destination::Root)
        .await
        .unwrap();
    // the first loss, against the held root, is not a retry
    cloud.steal_races(2);
    assert!(
        api.rename(folder, "mine")
            .await
            .unwrap_err()
            .is_generation_conflict()
    );
}

#[tokio::test]
async fn a_transport_failure_is_reported_as_itself() {
    let cloud = FakeCloud::default();
    let api = client(&cloud);
    cloud.fail_requests(1);
    assert!(matches!(
        api.list_refs().await.unwrap_err(),
        Error::Transport(_)
    ));
}

/// a body cut short and answered 200 must not be cached under the hash asked for
#[tokio::test]
async fn a_blob_cut_short_is_refused_rather_than_cached() {
    for schema in [SchemaVersion::V3, SchemaVersion::V4] {
        let cloud = FakeCloud::with_schema(schema);
        let folder = client(&cloud)
            .create_folder("notes", Destination::Root)
            .await
            .unwrap();
        let api = client(&cloud);
        cloud.truncate_reads(1);
        let error = api.list_refs().await.unwrap_err();
        assert!(
            matches!(
                &error,
                Error::Validation(error)
                    if matches!(error.kind(), ValidationErrorKind::HashMismatch { .. })
            ),
            "{error:?}"
        );
        assert_eq!(
            api.list_refs().await.unwrap().collect::<Vec<_>>(),
            [folder.untyped()]
        );
        cloud.truncate_reads(1);
        let cut = api.metadata(folder).await.unwrap_err();
        assert!(
            matches!(
                &cut,
                Error::Validation(error)
                    if matches!(error.kind(), ValidationErrorKind::HashMismatch { .. })
            ),
            "{cut:?}"
        );
        assert_eq!(api.metadata(folder).await.unwrap().name(), "notes");
    }
}

#[tokio::test]
async fn uploads_through_the_ingestion_endpoint() {
    let cloud = FakeCloud::default();
    let api = client(&cloud);
    let document = api
        .raw()
        .ingest(
            "simple",
            BodyKind::Pdf,
            Body::Given(&Bytes::from_static(b"pdf bytes")),
        )
        .await
        .unwrap();
    assert_sound(&cloud);
    assert_eq!(
        api.body(document, Some(BodyKind::Pdf)).await.unwrap().1,
        &b"pdf bytes"[..]
    );
}

#[tokio::test]
async fn commit_coalesces_edits_to_one_item() {
    let cloud = FakeCloud::default();
    let api = client(&cloud);
    let folder = api
        .create_folder("before", Destination::Root)
        .await
        .unwrap();
    let generation = api.refresh().await.unwrap().generation;

    let before = cloud.traffic().root_writes;
    let outcome = api
        .commit(
            &[
                Mutation::new(folder.id(), Edit::Rename("after".to_owned())).at(1_800_000_004_242),
                Mutation::new(folder.id(), Edit::SetStarred(true)).at(1_800_000_004_242),
            ],
            generation,
        )
        .await
        .unwrap();
    assert_sound(&cloud);

    assert_eq!(outcome.applied, vec![folder.id()]);
    assert_eq!(cloud.traffic().root_writes - before, 1);
    let metadata = cloud.metadata(folder.id().text().as_str()).unwrap();
    assert_eq!(metadata.name(), "after");
    assert!(metadata.starred());
    // the mutation's own time, so what the next read derives matches what was sent
    assert_eq!(metadata.last_modified(), 1_800_000_004_242);
}

#[tokio::test]
async fn a_reading_position_carries_when_it_was_reached() {
    let cloud = FakeCloud::default();
    let api = client(&cloud);
    let folder = api.create_folder("book", Destination::Root).await.unwrap();
    let generation = api.refresh().await.unwrap().generation;

    api.commit(
        &[Mutation::new(folder.id(), Edit::SetLastOpenedPage(12)).at(4_242)],
        generation,
    )
    .await
    .unwrap();
    let metadata = cloud.metadata(folder.id().text().as_str()).unwrap();
    assert_eq!(metadata.last_opened_page(), Some(12));
    assert_eq!(metadata.last_opened(), Some(4242));
}

#[tokio::test]
async fn commit_writes_files_beside_the_metadata_edit() {
    let cloud = FakeCloud::default();
    let api = client(&cloud);
    let book = api
        .create_document(
            "book",
            DocumentBody::Given {
                body: &Bytes::from_static(b"epub"),
                kind: BodyKind::Epub,
            },
            Destination::Root,
            &DocumentOptions::default(),
        )
        .await
        .unwrap();
    let generation = api.refresh().await.unwrap().generation;
    let held = api.raw().item_index(book).await.unwrap().files.len();
    let page = FileName::Page(PageId::named("p1"));
    let content = FileName::Role(FileRole::Content);

    let before = cloud.traffic().root_writes;
    let outcome = api
        .commit(
            &[
                Mutation::new(
                    book.id(),
                    Edit::PutFile {
                        name: page.clone(),
                        hash: FileHash::of(b"ink"),
                        bytes: Bytes::from_static(b"ink"),
                    },
                )
                .at(1_800_000_005_000),
                Mutation::new(
                    book.id(),
                    Edit::PutFile {
                        name: content.clone(),
                        hash: FileHash::of(b"{}"),
                        bytes: Bytes::from_static(b"{}"),
                    },
                ),
                Mutation::new(book.id(), Edit::Rename("renamed".to_owned())),
            ],
            generation,
        )
        .await
        .unwrap();
    assert_sound(&cloud);
    assert_eq!(outcome.applied, vec![book.id()]);
    assert_eq!(
        cloud.traffic().root_writes - before,
        1,
        "one write for all of it"
    );

    let current = api
        .list_refs()
        .await
        .unwrap()
        .collect::<Vec<_>>()
        .into_iter()
        .find(|item| item.id() == book.id())
        .unwrap();
    let files = api.raw().item_index(current).await.unwrap();
    let read = |name: &FileName| {
        let file = files.get(name).unwrap().clone();
        let api = &api;
        async move { api.raw().blob(&file).await.unwrap() }
    };
    assert_eq!(read(&page).await, &b"ink"[..], "a new file joins the item");
    assert_eq!(
        read(&content).await,
        &b"{}"[..],
        "an existing one is replaced"
    );
    assert_eq!(
        files.files.len(),
        held + 1,
        "and nothing else comes or goes"
    );
    let metadata = cloud.metadata(book.id().text().as_str()).unwrap();
    assert_eq!(metadata.name(), "renamed");
    assert_eq!(metadata.last_modified(), 1_800_000_005_000);
}

#[tokio::test]
async fn commit_creates_folders_with_the_id_it_was_given() {
    let cloud = FakeCloud::default();
    let api = client(&cloud);
    let generation = api.refresh().await.unwrap().generation;
    let folder = id("f1");

    api.commit(
        &[Mutation::new(
            folder,
            Edit::CreateFolder {
                name: "new".to_owned(),
                parent: Parent::Root,
            },
        )],
        generation,
    )
    .await
    .unwrap();
    assert_sound(&cloud);

    assert_eq!(
        cloud.named_items(),
        vec![(folder.to_string(), "new".to_owned(), Parent::Root)]
    );
}

#[tokio::test]
async fn commit_reports_a_vanished_item_rather_than_failing_the_batch() {
    let cloud = FakeCloud::default();
    let api = client(&cloud);
    let kept = api.create_folder("kept", Destination::Root).await.unwrap();
    cloud.insert_item(id("doomed").text().as_str(), "doomed", Parent::Root);
    cloud.remove_item(id("doomed").text().as_str());
    let generation = api.refresh().await.unwrap().generation;

    let outcome = api
        .commit(
            &[
                Mutation::new(kept.id(), Edit::Rename("still here".to_owned())),
                Mutation::new(id("doomed"), Edit::Rename("nowhere".to_owned())),
            ],
            generation,
        )
        .await
        .unwrap();
    assert_sound(&cloud);

    assert_eq!(outcome.applied, vec![kept.id()]);
    assert_eq!(outcome.not_found, vec![id("doomed")]);
}

#[tokio::test]
async fn commit_writes_nothing_when_every_target_is_gone() {
    let cloud = FakeCloud::default();
    let api = client(&cloud);
    let generation = api.refresh().await.unwrap().generation;

    let before = cloud.traffic().root_writes;
    let outcome = api
        .commit(
            &[Mutation::new(id("ghost"), Edit::Rename("x".to_owned()))],
            generation,
        )
        .await
        .unwrap();

    assert_eq!(outcome.applied, []);
    assert_eq!(outcome.not_found, vec![id("ghost")]);
    assert_eq!(
        cloud.traffic().root_writes - before,
        0,
        "an identical root index would burn a generation for nothing"
    );
    assert_eq!(outcome.generation, generation);
}

#[tokio::test]
async fn commit_judges_a_move_by_where_the_batch_leaves_the_item() {
    let cloud = FakeCloud::default();
    let api = client(&cloud);
    let document = api
        .create_document(
            "doc",
            DocumentBody::Given {
                body: &Bytes::from_static(b"pdf"),
                kind: BodyKind::Pdf,
            },
            Destination::Root,
            &DocumentOptions::default(),
        )
        .await
        .unwrap();
    let generation = api.refresh().await.unwrap().generation;

    let outcome = api
        .commit(
            &[
                Mutation::new(document.id(), Edit::Move(Parent::Folder(id("missing")))),
                Mutation::new(document.id(), Edit::Move(Parent::Trash)),
                Mutation::new(id("gone"), Edit::Move(Parent::Folder(id("missing")))),
            ],
            generation,
        )
        .await
        .unwrap();
    assert_eq!(outcome.applied, std::slice::from_ref(&document.id()));
    assert_eq!(outcome.not_found, [id("gone")]);
    assert_eq!(
        cloud
            .metadata(document.id().text().as_str())
            .unwrap()
            .parent(),
        Parent::Trash
    );
    assert_sound(&cloud);
}

#[tokio::test]
async fn commit_allows_a_move_into_a_folder_the_same_batch_creates() {
    let cloud = FakeCloud::default();
    let api = client(&cloud);
    let document = api
        .create_document(
            "doc",
            DocumentBody::Given {
                body: &Bytes::from_static(b"pdf"),
                kind: BodyKind::Pdf,
            },
            Destination::Root,
            &DocumentOptions::default(),
        )
        .await
        .unwrap();
    let generation = api.refresh().await.unwrap().generation;
    let folder = id("f2");

    api.commit(
        &[
            Mutation::new(
                folder,
                Edit::CreateFolder {
                    name: "box".to_owned(),
                    parent: Parent::Root,
                },
            ),
            Mutation::new(document.id(), Edit::Move(Parent::Folder(folder))),
        ],
        generation,
    )
    .await
    .unwrap();
    assert_sound(&cloud);

    assert_eq!(
        cloud
            .metadata(document.id().text().as_str())
            .unwrap()
            .parent(),
        Parent::Folder(folder)
    );
}

#[tokio::test]
async fn commit_never_retries_a_lost_race() {
    let cloud = FakeCloud::default();
    let api = client(&cloud);
    let folder = api.create_folder("one", Destination::Root).await.unwrap();
    let generation = api.refresh().await.unwrap().generation;
    cloud.insert_item(
        id("other").text().as_str(),
        "written by someone else",
        Parent::Root,
    );

    let error = api
        .commit(
            &[Mutation::new(folder.id(), Edit::Rename("two".to_owned()))],
            generation,
        )
        .await
        .unwrap_err();
    assert!(error.is_generation_conflict());
    // whoever raced us is untouched: the batch has to be recomputed, not re-sent
    assert!(
        cloud
            .named_items()
            .iter()
            .any(|(_, name, _)| name == "written by someone else")
    );
}

#[tokio::test]
async fn a_batch_commit_reads_a_root_it_holds_an_older_generation_of() {
    let cloud = FakeCloud::default();
    let api = client(&cloud);
    let folder = api.create_folder("one", Destination::Root).await.unwrap();
    cloud.insert_item(&id("theirs").text(), "theirs", Parent::Root);
    let generation = client(&cloud).refresh().await.unwrap().generation;

    let outcome = api
        .commit(
            &[Mutation::new(folder.id(), Edit::Rename("two".to_owned()))],
            generation,
        )
        .await
        .unwrap();
    assert_eq!(outcome.applied, [folder.id()]);
    assert!(cloud.named_items().iter().any(|(_, name, _)| name == "two"));
}

#[tokio::test]
async fn an_edit_starts_from_the_root_it_last_wrote() {
    let cloud = FakeCloud::default();
    let api = client(&cloud);
    let folder = api.create_folder("one", Destination::Root).await.unwrap();

    let before = cloud.traffic();
    let renamed = api.rename(folder, "two").await.unwrap();
    let after = cloud.traffic();
    assert_eq!(after.root_reads - before.root_reads, 0);
    assert_eq!(after.root_writes - before.root_writes, 1);
    assert_eq!(api.metadata(renamed).await.unwrap().name(), "two");
}

#[tokio::test]
async fn an_edit_after_another_device_wrote_reads_the_root_once() {
    let cloud = FakeCloud::default();
    let api = client(&cloud);
    let folder = api.create_folder("one", Destination::Root).await.unwrap();
    cloud.insert_item(&id("theirs").text(), "theirs", Parent::Root);

    let before = cloud.traffic();
    let renamed = api.rename(folder, "two").await.unwrap();
    let after = cloud.traffic();
    assert_eq!(after.root_reads - before.root_reads, 1);
    assert_eq!(
        after.root_writes - before.root_writes,
        2,
        "the refused one and the next"
    );
    assert_eq!(api.metadata(renamed).await.unwrap().name(), "two");
    assert_eq!(cloud.named_items().len(), 2);
}

#[tokio::test]
async fn a_folder_another_device_just_made_is_found_by_reading_the_root() {
    let cloud = FakeCloud::default();
    let api = client(&cloud);
    let item = api.create_folder("mine", Destination::Root).await.unwrap();
    let hash = cloud.insert_item(&id("theirs").text(), "theirs", Parent::Root);
    let theirs: FolderRef = ItemRef::assume(id("theirs"), hash);

    let before = cloud.traffic().root_reads;
    let moved = api.move_to(item, theirs).await.unwrap();
    assert_eq!(cloud.traffic().root_reads - before, 1);
    assert_eq!(
        api.metadata(moved).await.unwrap().parent(),
        Parent::Folder(theirs.id())
    );

    let hash = cloud.insert_item(&id("newer").text(), "newer", Parent::Root);
    let newer: FolderRef = ItemRef::assume(id("newer"), hash);
    api.create_folder("inside", newer).await.unwrap();
    assert!(
        cloud
            .named_items()
            .iter()
            .any(|(_, name, parent)| name == "inside" && *parent == Parent::Folder(newer.id()))
    );
    assert_sound(&cloud);
}

#[tokio::test]
async fn a_warm_cache_saves_the_reads_it_already_did() {
    let cloud = FakeCloud::default();
    let first = client(&cloud);
    let folder = first
        .create_folder("cached", Destination::Root)
        .await
        .unwrap();
    first.metadata(folder).await.unwrap();
    let dump = first.raw().dump_cache();

    let warm = crate::fake::from_session(TestEnv::new(cloud.clone()), given_session(), &options());
    assert!(warm.raw().load_cache(&dump));
    let before = cloud.traffic().blob_reads;
    assert_eq!(warm.metadata(folder).await.unwrap().name(), "cached");
    assert_eq!(
        cloud.traffic().blob_reads,
        before,
        "everything that read was already known"
    );
}

#[tokio::test]
async fn an_unreadable_cache_dump_is_refused_and_leaves_the_cache_as_it_was() {
    let cloud = FakeCloud::default();
    cloud.insert_item(&id("folder").text(), "notes", Parent::Root);
    let api = client(&cloud);
    assert!(!api.raw().load_cache("not a cache"));
    let before = cloud.traffic().blob_reads;
    let listed: Vec<ItemRef> = api.list_refs().await.unwrap().collect();
    assert_eq!(listed.len(), 1);
    assert_eq!(listed[0].id(), id("folder"));
    assert!(
        cloud.traffic().blob_reads > before,
        "the root index was read from the account"
    );
}

#[tokio::test]
async fn pruning_forgets_what_the_account_no_longer_refers_to() {
    let cloud = FakeCloud::default();
    let api = client(&cloud);
    let folder = api.create_folder("one", Destination::Root).await.unwrap();
    let renamed = api.rename(folder, "two").await.unwrap();

    let before = api.raw().cached_hashes().len();
    api.prune_cache().await.unwrap();
    let after = api.raw().cached_hashes();
    assert!(after.len() < before, "the pre-rename state is unreachable");
    assert!(after.contains(&renamed.hash()));
}

#[tokio::test]
async fn pruning_skips_an_item_whose_index_is_gone() {
    let cloud = FakeCloud::default();
    let api = client(&cloud);
    let kept = api.create_folder("kept", Destination::Root).await.unwrap();
    let lost = cloud.insert_item(id("lost").text().as_str(), "lost", Parent::Root);
    cloud.drop_blob(lost);
    api.raw().clear_cache();
    api.metadata(kept).await.unwrap();

    api.prune_cache().await.unwrap();
    let cached = api.raw().cached_hashes();
    assert!(cached.contains(&kept.hash()));
    assert!(!cached.contains(&lost));
}

#[tokio::test]
async fn a_schema_three_account_still_writes_a_schema_four_root() {
    let cloud = FakeCloud::with_schema(SchemaVersion::V3);
    let api = client(&cloud);
    let folder = api
        .create_folder("legacy", Destination::Root)
        .await
        .unwrap();
    assert_sound(&cloud);
    assert_eq!(api.metadata(folder).await.unwrap().name(), "legacy");
}

#[tokio::test]
async fn a_check_of_the_wrong_kind_of_item_is_refused_without_writing() {
    let cloud = FakeCloud::default();
    let api = client(&cloud);
    let folder = api.create_folder("box", Destination::Root).await.unwrap();
    let document = api
        .create_document(
            "a pdf",
            DocumentBody::Given {
                body: &Bytes::from_static(b"%PDF"),
                kind: BodyKind::Pdf,
            },
            Destination::Root,
            &DocumentOptions::default(),
        )
        .await
        .unwrap();

    let before = cloud.traffic().root_writes;
    assert_eq!(
        api.check_kind::<Folder>(folder.untyped()).await.unwrap(),
        folder
    );
    let refusals = [
        api.check_kind::<Document>(folder.untyped())
            .await
            .unwrap_err(),
        api.check_kind::<Folder>(document.untyped())
            .await
            .unwrap_err(),
        api.check_kind::<Template>(document.untyped())
            .await
            .unwrap_err(),
    ];
    for (error, (item, expected)) in refusals.iter().zip([
        (folder.id(), ItemKind::Document),
        (document.id(), ItemKind::Folder),
        (document.id(), ItemKind::Template),
    ]) {
        assert!(
            matches!(
                error,
                KindError::WrongKind { id: found, expected: wanted, actual }
                    if *found == item && *wanted == expected && *actual != expected
            ),
            "{error}"
        );
    }
    assert_eq!(cloud.traffic().root_writes, before);
}

#[tokio::test]
async fn nothing_is_put_or_moved_into_a_folder_the_account_lacks() {
    let cloud = FakeCloud::default();
    let api = client(&cloud);
    let document = api
        .create_document(
            "a pdf",
            DocumentBody::Given {
                body: &Bytes::from_static(b"%PDF"),
                kind: BodyKind::Pdf,
            },
            Destination::Root,
            &DocumentOptions::default(),
        )
        .await
        .unwrap();
    let missing = ItemRef::<Folder>::assume(id("missing"), FileHash::of(b"missing"));
    let new_in_missing = Destination::Folder(missing);
    let before = cloud.traffic().root_writes;

    let folder_refused = api.create_folder("box", new_in_missing).await.unwrap_err();
    assert!(
        matches!(&folder_refused, CreateError::ParentNotFound { parent } if *parent == id("missing")),
        "{folder_refused}"
    );
    let document_refused = api
        .create_document(
            "another",
            DocumentBody::Given {
                body: &Bytes::from_static(b"%PDF"),
                kind: BodyKind::Pdf,
            },
            new_in_missing,
            &DocumentOptions::default(),
        )
        .await
        .unwrap_err();
    assert!(
        matches!(&document_refused, CreateDocumentError::ParentNotFound { parent } if *parent == id("missing")),
        "{document_refused}"
    );
    let many = api
        .move_many(
            std::slice::from_ref(&document),
            Destination::Folder(missing),
        )
        .await
        .unwrap_err();
    assert!(
        matches!(&many, MoveManyError::ParentNotFound { parent, .. } if *parent == id("missing")),
        "{many}"
    );
    let moved = api
        .move_to(document, Destination::Folder(missing))
        .await
        .unwrap_err();
    assert!(
        matches!(&moved, MoveError::ParentNotFound { parent, .. } if *parent == id("missing")),
        "{moved}"
    );
    assert_eq!(cloud.traffic().root_writes, before);
    assert_sound(&cloud);
}

#[tokio::test]
async fn a_bulk_edit_naming_an_item_twice_moves_it_once() {
    let cloud = FakeCloud::default();
    let api = client(&cloud);
    let document = api
        .create_document(
            "a pdf",
            DocumentBody::Given {
                body: &Bytes::from_static(b"%PDF"),
                kind: BodyKind::Pdf,
            },
            Destination::Root,
            &DocumentOptions::default(),
        )
        .await
        .unwrap();
    let result = api.trash_many(&[document, document]).await.unwrap();
    assert_eq!(result.done.len(), 1);
    assert!(result.not_found.is_empty(), "{:?}", result.not_found);
    assert_eq!(
        cloud
            .metadata(document.id().text().as_str())
            .unwrap()
            .parent(),
        Parent::Trash
    );
}

#[tokio::test]
async fn an_upload_is_never_re_sent_since_each_one_makes_a_document() {
    let cloud = FakeCloud::default();
    let api = client(&cloud);
    cloud.fail_requests(1);
    let failed = api
        .raw()
        .ingest(
            "a pdf",
            BodyKind::Pdf,
            Body::Given(&Bytes::from_static(b"%PDF")),
        )
        .await;
    assert!(
        matches!(failed, Err(SendBodyError::Account(Error::Transport(_)))),
        "{failed:?}"
    );
    let once = cloud.calls().once;
    assert_eq!(once.len(), 1, "sent once and not again: {once:?}");
    assert!(once[0].ends_with("/doc/v2/files"), "{once:?}");
    assert_eq!(api.platform().uploads(), 1);
}

#[tokio::test]
async fn every_edit_dates_the_item_to_when_it_was_made() {
    let cloud = FakeCloud::default();
    let api = client(&cloud);
    let folder = api.create_folder("box", Destination::Root).await.unwrap();
    let document = api
        .create_document(
            "a pdf",
            DocumentBody::Given {
                body: &Bytes::from_static(b"%PDF"),
                kind: BodyKind::Pdf,
            },
            Destination::Root,
            &DocumentOptions::default(),
        )
        .await
        .unwrap();
    let last_modified = |item: ItemId| {
        cloud
            .metadata(item.text().as_str())
            .unwrap()
            .last_modified()
    };
    let mut previous = last_modified(document.id());

    api.platform().advance(5_000);
    let document = api.rename(document, "renamed").await.unwrap();
    assert_ne!(last_modified(document.id()), previous);
    previous = last_modified(document.id());

    api.platform().advance(5_000);
    let document = api
        .move_to(document, Destination::Folder(folder))
        .await
        .unwrap();
    assert_ne!(last_modified(document.id()), previous);

    api.platform().advance(5_000);
    let mut metadata = api.metadata(document).await.unwrap();
    metadata.set_last_modified(7);
    let chosen = api.put_metadata(document, &mut metadata).await.unwrap();
    assert_eq!(last_modified(chosen.id()), 7, "a caller's own date is kept");
}

#[tokio::test]
async fn an_edit_never_dates_an_item_before_its_last_write() {
    let cloud = FakeCloud::default();
    let api = client(&cloud);
    let folder = api.create_folder("box", Destination::Root).await.unwrap();
    let ahead = 1_900_000_000_000;
    cloud.edit_metadata(folder.id().text().as_str(), |metadata| {
        metadata.last_modified = ahead;
    });
    api.refresh().await.unwrap();
    let folder = api.list_refs().await.unwrap().collect::<Vec<_>>().remove(0);
    let folder = api.rename(folder, "renamed").await.unwrap();
    assert_eq!(
        cloud
            .metadata(folder.id().text().as_str())
            .unwrap()
            .last_modified(),
        ahead
    );
    let generation = api.refresh().await.unwrap().generation;
    api.commit(
        &[Mutation::new(folder.id(), Edit::SetStarred(true)).at(1)],
        generation,
    )
    .await
    .unwrap();
    assert_eq!(
        cloud
            .metadata(folder.id().text().as_str())
            .unwrap()
            .last_modified(),
        ahead
    );
}

#[tokio::test]
async fn concurrent_reads_of_one_blob_share_one_request() {
    let cloud = FakeCloud::default();
    let hash = cloud.insert_document(id("book").text().as_str(), "a book", b"pdf bytes");
    let book = ItemRef::assume(id("book"), hash);
    let api = client(&cloud);

    let before = cloud.traffic().blob_reads;
    let (files, again) =
        futures_util::future::join(api.raw().item_index(book), api.raw().item_index(book)).await;
    assert_eq!(files.unwrap(), again.unwrap());
    assert_eq!(
        cloud.traffic().blob_reads - before,
        1,
        "one read of the index"
    );

    // a body is not cached whole, so only sharing the read keeps it to one
    let before = cloud.traffic().blob_reads;
    let (pdf, twice) = futures_util::future::join(
        api.body(book, Some(BodyKind::Pdf)),
        api.body(book, Some(BodyKind::Pdf)),
    )
    .await;
    assert_eq!(pdf.unwrap().1, &b"pdf bytes"[..]);
    assert_eq!(twice.unwrap().1, &b"pdf bytes"[..]);
    assert_eq!(
        cloud.traffic().blob_reads - before,
        1,
        "one read of the body"
    );
}

#[tokio::test]
async fn a_reader_waiting_on_a_failed_read_makes_its_own() {
    let cloud = FakeCloud::default();
    let hash = cloud.insert_document(id("book").text().as_str(), "a book", b"pdf bytes");
    let book = ItemRef::new(id("book"), hash);
    let api = client(&cloud);

    cloud.fail_requests(1);
    let (first, second) =
        futures_util::future::join(api.raw().item_index(book), api.raw().item_index(book)).await;
    assert!(first.is_err(), "the read that failed fails its own caller");
    assert!(second.is_ok(), "and the one waiting on it reads again");
}

#[tokio::test]
async fn a_folder_handed_to_the_ingestion_endpoint_is_made_once() {
    let cloud = FakeCloud::default();
    let api = client(&cloud);
    api.raw().ingest_folder("box").await.unwrap();
    assert_eq!(cloud.named_items().len(), 1);
    assert_eq!(cloud.calls().once.len(), 1);
    assert!(format!("{:?}", api.raw()).starts_with("RawClient"));
    assert!(format!("{:?}", api.notifications()).starts_with("Notifications"));
}

#[tokio::test]
async fn a_platform_that_answers_too_few_requests_is_refused() {
    use crate::platform::Platform as _;
    let cloud = FakeCloud::default();
    cloud.answer_short(2);
    let platform = TestEnv::new(cloud);
    let unanswered = |error: &Error<crate::fake::Unreachable>| {
        matches!(
            error,
            Error::Unanswered {
                asked: 1,
                answered: 0
            }
        )
    };
    let registered = SessionToken::fetch(
        &platform,
        &crate::auth::DeviceToken::parse(crate::fake::DEVICE_TOKEN).unwrap(),
        &options(),
    )
    .await
    .unwrap_err();
    assert!(unanswered(&registered));
    let api = Client::from_session(platform, given_session(), &options());
    assert!(unanswered(&api.refresh().await.unwrap_err()));
    let body = Bytes::from_static(b"%PDF");
    let platform = api.platform();
    let hashes = platform.hash(Body::Given(&body)).await.unwrap();
    assert_eq!(hashes.size, 4);
    let socket = Request::new(Method::Get, "wss://x", Vec::new(), None);
    assert!(platform.connect(&socket).await.is_ok());
    platform.sleep(Duration::ZERO).await;
    assert_eq!(platform.store().len(), 0);
    let url = format!("{}/sync/v3/files/{}", crate::fake::RAW_HOST, hashes.sha256);
    let session: (&'static str, std::sync::Arc<str>) = ("Authorization", "Bearer a-session".into());
    let named: (&'static str, std::sync::Arc<str>) = ("rm-filename", "a.pdf".into());

    let bare = Request::new(Method::Put, url.clone(), Vec::new(), None);
    let refused = platform.upload(&bare, Body::Given(&body)).await.unwrap();
    assert_eq!(refused.status, 401, "an upload that proves no session");
    let bare = Request::new(Method::Get, url.clone(), Vec::new(), None);
    std::assert_matches!(
        platform.download(&bare, &crate::platform::Received::default()).await.unwrap(),
        crate::platform::Downloaded::Refused(refused) if refused.status == 401
    );
    assert_eq!(platform.store().len(), 0, "a refused read stores nothing");

    let checksum = ("x-goog-hash", hashes.crc32c_header().into());
    let write = Request::new(
        Method::Put,
        url.clone(),
        vec![session.clone(), named.clone(), checksum],
        None,
    );
    let sent = platform.upload(&write, Body::Given(&body)).await.unwrap();
    assert!(sent.is_success(), "{sent:?}");
    let read = Request::new(Method::Get, url, vec![session, named], None);
    assert_eq!(
        platform
            .download(&read, &crate::platform::Received::default())
            .await
            .unwrap(),
        crate::platform::Downloaded::Stored {
            sha256: hashes.sha256,
            size: 4
        }
    );
    assert_eq!(platform.store().len(), 1);
}

#[tokio::test]
async fn a_request_that_fails_does_not_fail_the_others_of_its_batch() {
    let cloud = FakeCloud::default();
    let first = cloud.insert_item(&id("first").text(), "first", Parent::Root);
    let second = cloud.insert_item(&id("second").text(), "second", Parent::Root);
    let api = client(&cloud);

    cloud.fail_requests(1);
    let (failed, answered) = futures_util::future::join(
        api.raw().item_index(ItemRef::new(id("first"), first)),
        api.raw().item_index(ItemRef::new(id("second"), second)),
    )
    .await;
    assert_eq!(cloud.calls().batches, [2], "both went in one batch");
    assert!(matches!(failed, Err(Error::Transport(_))));
    assert!(answered.is_ok(), "the read beside it was answered");
}

#[tokio::test]
async fn a_root_write_goes_alone_and_is_not_sent_again_when_another_caller_leaves() {
    use futures_util::FutureExt as _;

    let cloud = FakeCloud::default();
    let folder = cloud.insert_item(&id("folder").text(), "folder", Parent::Root);
    let api = client(&cloud);
    let root = api.raw().root().await.unwrap();
    let before = cloud.calls().batches.len();

    let item = ItemRef::new(id("folder"), folder);
    let mut reading = Box::pin(api.raw().item_index(item));
    let mut writing = Box::pin(api.raw().put_root(
        root.hash,
        root.generation,
        crate::raw::Broadcast::Silent,
    ));
    let mut trailing = Box::pin(api.raw().root());
    assert!(reading.as_mut().now_or_never().is_none());
    let mut written = writing.as_mut().now_or_never();
    assert!(trailing.as_mut().now_or_never().is_none());
    // until the write has reached the account, with the read that led its moment still out
    for _ in 0..20 {
        if cloud.traffic().root_writes > 0 {
            break;
        }
        assert!(reading.as_mut().now_or_never().is_none());
        if written.is_none() {
            written = writing.as_mut().now_or_never();
        }
    }
    assert_eq!(cloud.traffic().root_writes, 1);
    drop(reading);

    let written = match written {
        Some(written) => written,
        None => writing.await,
    };
    assert_eq!(written.unwrap().generation, root.generation + 1);
    trailing.await.unwrap();
    let traffic = cloud.traffic();
    assert_eq!(traffic.root_writes, 1, "the write went once");
    assert!(
        cloud.calls().batches[before..].contains(&1),
        "and in a call of its own: {:?}",
        &cloud.calls().batches[before..]
    );
}

#[tokio::test]
async fn a_move_into_itself_or_below_itself_is_refused() {
    let cloud = FakeCloud::default();
    let api = client(&cloud);
    let outer = api.create_folder("outer", Destination::Root).await.unwrap();
    let inner = api
        .create_folder("inner", Destination::Folder(outer))
        .await
        .unwrap();
    let deepest = api
        .create_folder("deepest", Destination::Folder(inner))
        .await
        .unwrap();
    let document = api
        .create_document(
            "a pdf",
            DocumentBody::Given {
                body: &Bytes::from_static(b"%PDF"),
                kind: BodyKind::Pdf,
            },
            Destination::Root,
            &DocumentOptions::default(),
        )
        .await
        .unwrap();
    let writes = cloud.traffic().root_writes;

    for (item, into) in [(&outer, &outer), (&outer, &inner), (&outer, &deepest)] {
        let error = api
            .move_to(*item, Destination::Folder(*into))
            .await
            .unwrap_err();
        assert!(
            matches!(&error, MoveError::ParentInsideItem { id: item, parent }
                if *item == outer.id() && *parent == into.id()),
            "{error:?}"
        );
    }
    let error = api
        .move_many(
            &[document.untyped(), inner.untyped()],
            Destination::Folder(deepest),
        )
        .await
        .unwrap_err();
    assert!(
        matches!(&error, MoveManyError::ParentInsideItem { id: item, .. } if *item == inner.id()),
        "{error:?}"
    );
    assert_eq!(cloud.traffic().root_writes, writes, "nothing was written");
    assert_sound(&cloud);

    // a move the other way round is an ordinary one
    api.move_to(deepest, Destination::Folder(outer))
        .await
        .unwrap();
}

#[tokio::test]
async fn a_document_with_nowhere_to_go_is_refused_before_its_body_is_sent() {
    let cloud = FakeCloud::default();
    let api = client(&cloud);
    let before = cloud.traffic();
    let error = api
        .create_document(
            "a pdf",
            DocumentBody::Given {
                body: &Bytes::from_static(b"%PDF"),
                kind: BodyKind::Pdf,
            },
            Destination::Folder(ItemRef::assume(id("missing"), FileHash::of(b"missing"))),
            &DocumentOptions::default(),
        )
        .await
        .unwrap_err();
    assert!(
        matches!(error, CreateDocumentError::ParentNotFound { .. }),
        "{error:?}"
    );
    assert_eq!(api.platform().uploads(), 0, "the body stayed here");
    assert_eq!(cloud.traffic().blob_writes, before.blob_writes);
}

#[tokio::test]
async fn the_items_of_a_bulk_move_or_a_batch_are_read_together() {
    let cloud = FakeCloud::default();
    let folders: Vec<ItemRef> = (0..20)
        .map(|number| {
            let item = id(&format!("f{number}"));
            let name = format!("folder {number}");
            ItemRef::new(
                item,
                cloud.insert_item(item.text().as_str(), &name, Parent::Root),
            )
        })
        .collect();

    // batches large enough that what is read for the 20 items together is never split
    let wide = || {
        crate::fake::from_session(
            TestEnv::new(cloud.clone()).with_max_batch(1024),
            given_session(),
            &options(),
        )
    };
    let api = wide();
    let before = cloud.calls().batches.len();
    api.move_many(&folders, Destination::Trash).await.unwrap();
    let batches = cloud.calls().batches[before..].to_vec();
    assert!(
        batches.iter().all(|size| *size == 1 || size % 20 == 0),
        "what is read or written for each of the 20 items goes in one batch: {batches:?}"
    );
    assert!(batches.iter().sum::<usize>() >= 40, "{batches:?}");

    let api = wide();
    let generation = api.refresh().await.unwrap().generation;
    let renames: Vec<Mutation> = folders
        .iter()
        .map(|folder| Mutation::new(folder.id(), Edit::Rename("renamed".to_owned())))
        .collect();
    let before = cloud.calls().batches.len();
    api.commit(&renames, generation).await.unwrap();
    let batches = cloud.calls().batches[before..].to_vec();
    assert!(
        batches.iter().all(|size| *size == 1 || size % 20 == 0),
        "what is read or written for each of the 20 items goes in one batch: {batches:?}"
    );
    assert!(batches.iter().sum::<usize>() >= 40, "{batches:?}");
}

#[tokio::test]
async fn a_lost_race_is_recognized_however_the_refusal_is_written() {
    let cloud = FakeCloud::default();
    let api = client(&cloud);
    let root = api.raw().root().await.unwrap();
    for (status, body) in [
        (412, "{\"message\":\"precondition failed\"}\n"),
        (412, ""),
        (400, "{ \"message\": \"Precondition Failed\", \"code\": 9 }"),
    ] {
        cloud.refuse_races_with(status, body);
        cloud.steal_races(1);
        let refused = api
            .raw()
            .put_root(root.hash, root.generation, crate::raw::Broadcast::Silent)
            .await
            .unwrap_err();
        assert!(
            matches!(refused, Error::GenerationConflict { .. }),
            "{status} {body:?}: {refused:?}"
        );
    }
    cloud.refuse_races_with(400, "{\"message\":\"software must be updated\"}");
    cloud.steal_races(1);
    let refused = api
        .raw()
        .put_root(root.hash, root.generation, crate::raw::Broadcast::Silent)
        .await
        .unwrap_err();
    assert!(
        matches!(refused, Error::Status { status: 400, .. }),
        "{refused:?}"
    );
}

#[tokio::test]
async fn a_platform_gets_no_more_requests_in_a_call_than_it_says_it_takes() {
    use crate::platform::Platform as _;
    let cloud = FakeCloud::default();
    assert_eq!(TestEnv::new(cloud.clone()).max_batch().get(), 32);
    let api = crate::fake::from_session(
        TestEnv::new(cloud.clone()).with_max_batch(100),
        given_session(),
        &options(),
    );
    let before = cloud.calls().batches.len();
    let reads = futures_util::future::join_all((0..5_000u32).map(|index| {
        let hash = FileHash::of(&index.to_be_bytes());
        let raw = api.raw();
        let file = crate::entities::ItemFile::new(id("missing"), pdf_name(), hash, 0);
        async move { raw.blob(&file).await }
    }))
    .await;
    assert_eq!(reads.len(), 5_000);
    assert_eq!(cloud.calls().batches[before..], [100; 50]);
}

#[tokio::test]
async fn whether_a_blob_is_held_is_asked_by_status_without_reading_it() {
    let cloud = FakeCloud::default();
    let api = client(&cloud);
    let body = vec![7u8; 4096];
    cloud.insert_document("held", "held", &body);
    let held = FileHash::of(&body);
    let missing = FileHash::of(b"never sent");
    let before = cloud.traffic();
    let batches_before = cloud.calls().batches.len();

    let asked = [
        crate::entities::ItemFile::new(id("held"), pdf_name(), held, 0),
        crate::entities::ItemFile::new(id("gone"), pdf_name(), missing, 0),
    ];
    let lost = api.raw().missing(&asked).await.unwrap();

    assert_eq!(lost, [&asked[1]]);
    let after = cloud.traffic();
    assert_eq!(after.blob_reads - before.blob_reads, 2);
    assert_eq!(
        after.blob_bytes_read, before.blob_bytes_read,
        "no body was read"
    );
    assert_eq!(cloud.calls().batches.len() - batches_before, 1, "one batch");
}

#[tokio::test]
async fn a_blob_read_refused_for_anything_but_absence_is_an_error() {
    let cloud = FakeCloud::default();
    let api = client(&cloud);
    let body = b"%PDF".to_vec();
    cloud.insert_document("doc", "doc", &body);
    cloud.refuse_reads_of(FileHash::of(&body));

    let error = api
        .raw()
        .missing(&[crate::entities::ItemFile::new(
            id("doc"),
            pdf_name(),
            FileHash::of(&body),
            0,
        )])
        .await
        .unwrap_err();

    assert!(
        matches!(error, Error::Status { status: 503, .. }),
        "{error:?}"
    );
}

#[tokio::test]
async fn the_fake_store_refuses_a_range_whether_or_not_it_holds_the_blob() {
    let cloud = FakeCloud::default();
    let api = client(&cloud);
    let body = b"%PDF".to_vec();
    cloud.insert_document("doc", "doc", &body);
    for hash in [FileHash::of(&body), FileHash::of(b"never sent")] {
        let request = Request::new(
            Method::Get,
            format!("{}/sync/v3/files/{}", crate::fake::RAW_HOST, hash),
            vec![("Range", "bytes=0-0".into())],
            None,
        );
        let response = api.raw().send(request).await.unwrap();
        assert_eq!(response.status, 416);
    }
}

#[tokio::test]
async fn a_bulk_edit_lists_an_item_asked_for_twice_once() {
    let cloud = FakeCloud::default();
    let api = client(&cloud);
    let first = api.create_folder("one", Destination::Root).await.unwrap();
    let moved = api
        .move_many([first, first], Destination::Trash)
        .await
        .unwrap();
    assert_eq!(moved.done().len(), 1);
    let current = moved.done()[0];

    // asked for as it was and as it is: moved, and not also left as it was
    let back = api
        .move_many([first, current], Destination::Root)
        .await
        .unwrap();
    assert_eq!(back.done().len(), 1);
    assert!(back.changed().is_empty(), "{back:?}");
    let current = back.done()[0];

    let purged = api.purge_many([current, current]).await.unwrap();
    assert_eq!(purged.done(), [current]);
    assert_eq!(purged.changed(), []);
}

/// a folder read at one time, and the test thread's clock moved on so each edit after has a time
/// of its own
async fn read_then_wait(api: &Client<TestEnv>) -> (ItemRef<Folder>, Metadata) {
    let folder = api.create_folder("shelf", Destination::Root).await.unwrap();
    let (_, metadata) = api.metadata(folder).await.unwrap().into_inner();
    api.platform().advance(1_000);
    (folder, metadata)
}

/// put `ours` after the item changed, then merge it onto the account's and put that
async fn put_merged(
    api: &Client<TestEnv>,
    folder: ItemRef<Folder>,
    ours: &mut Metadata,
) -> (ItemRef<Folder>, Vec<String>) {
    let error = api.put_metadata(folder, ours).await.unwrap_err();
    let ItemError::HashChanged { current } = error else {
        panic!("a put after another change is refused: {error}");
    };
    let newer = api.metadata(current).await.unwrap();
    let overwritten = ours.merge(&newer);
    let written = api.put_metadata(current, ours).await.unwrap();
    (written, overwritten.iter().map(str::to_owned).collect())
}

#[tokio::test]
async fn a_metadata_edit_merged_onto_another_change_keeps_both() {
    let cloud = FakeCloud::default();
    let api = client(&cloud);
    let (folder, mut ours) = read_then_wait(&api).await;
    ours.set_starred(true);
    api.platform().advance(1_000);
    api.rename(folder, "theirs").await.unwrap();

    let (written, overwritten) = put_merged(&api, folder, &mut ours).await;
    assert_eq!(overwritten, Vec::<String>::new());
    let metadata = api.metadata(written).await.unwrap();
    assert_eq!((metadata.name(), metadata.starred()), ("theirs", true));
    assert_sound(&cloud);
}

#[tokio::test]
async fn of_two_edits_of_one_field_the_later_wins() {
    let cloud = FakeCloud::default();
    let api = client(&cloud);
    let (folder, mut ours) = read_then_wait(&api).await;
    ours.set_name("older");
    api.platform().advance(1_000);
    api.rename(folder, "newer").await.unwrap();
    let (written, overwritten) = put_merged(&api, folder, &mut ours).await;
    assert_eq!(overwritten, ["visibleName"]);
    assert_eq!(api.metadata(written).await.unwrap().name(), "newer");

    let (folder, mut ours) = read_then_wait(&api).await;
    api.rename(folder, "older").await.unwrap();
    api.platform().advance(1_000);
    ours.set_name("newer");
    let (written, overwritten) = put_merged(&api, folder, &mut ours).await;
    assert_eq!(overwritten, ["visibleName"]);
    assert_eq!(api.metadata(written).await.unwrap().name(), "newer");
}

#[tokio::test]
async fn an_extra_key_edit_merges_onto_another_change() {
    let cloud = FakeCloud::default();
    let api = client(&cloud);
    let (folder, mut ours) = read_then_wait(&api).await;
    ours.set_extra("shelvedBy", "me".into()).unwrap();
    api.platform().advance(1_000);
    api.rename(folder, "theirs").await.unwrap();
    let (written, overwritten) = put_merged(&api, folder, &mut ours).await;
    assert_eq!(overwritten, Vec::<String>::new());
    let metadata = api.metadata(written).await.unwrap();
    assert_eq!(metadata.name(), "theirs");
    assert_eq!(metadata.extra().get("shelvedBy"), Some(&"me".into()));
}

#[cfg(feature = "library")]
#[tokio::test]
async fn a_page_added_here_and_one_added_elsewhere_both_survive_a_merge() {
    let cloud = FakeCloud::default();
    let api = client(&cloud);
    let other = named_client(&cloud, 1_000, "tablet", "elsewhere");
    let (document, first) = notebook_with_a_page(&cloud);
    let mut ours = api.content(document).await.unwrap();
    let mine = ours.add_page(crate::files::PagePosition::End).unwrap();
    let mut theirs = other.content(document).await.unwrap();
    let elsewhere = theirs.add_page(crate::files::PagePosition::End).unwrap();
    other.put_content(document, &mut theirs).await.unwrap();

    let error = api.put_content(document, &mut ours).await.unwrap_err();
    let ItemError::HashChanged { current } = error else {
        panic!("a put after another change is refused: {error}");
    };
    let newer = api.content(current).await.unwrap();
    ours.merge(&newer).unwrap();
    let written = api.put_content(current, &mut ours).await.unwrap();
    assert_sound(&cloud);
    let pages: Vec<PageId> = api.content(written).await.unwrap().page_order().collect();
    assert_eq!(pages.len(), 3, "{pages:?}");
    for page in [first, mine, elsewhere] {
        assert!(pages.contains(&page), "{page} in {pages:?}");
    }
}

#[tokio::test]
async fn an_epub_s_page_count_is_set_once_its_files_show_no_pdf() {
    use crate::error::PageCountError;
    use crate::files::ContentEditError;
    let cloud = FakeCloud::default();
    let api = client(&cloud);
    let create = |kind| {
        let api = &api;
        async move {
            api.create_document(
                "book",
                DocumentBody::Given {
                    body: &Bytes::from_static(b"body"),
                    kind,
                },
                Destination::Root,
                &DocumentOptions::default(),
            )
            .await
            .unwrap()
        }
    };
    let book = create(BodyKind::Epub).await;
    let mut content = api.content(book).await.unwrap();
    let first = content.page_order().next().unwrap();
    content.set_page_count(3).await.unwrap();
    let written = content.push(OnConflict::Fail).await.unwrap();
    let content = api.content(written).await.unwrap();
    let pages: Vec<PageId> = content.page_order().collect();
    assert_eq!(pages.len(), 3);
    assert_eq!(pages[0], first, "the id the document listed stays");
    assert_eq!(
        content
            .redirection_page_map()
            .map(Iterator::collect::<Vec<_>>),
        Some(vec![Some(0), Some(1), Some(2)])
    );

    let paper = create(BodyKind::Pdf).await;
    let mut content = api.content(paper).await.unwrap();
    let refused = content.set_page_count(3).await.map(|_| ());
    assert!(
        matches!(refused, Err(PageCountError::Edit(ContentEditError::HasPdf))),
        "{refused:?}"
    );
    assert!(!content.has_edits());
}
