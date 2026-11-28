//! tests that a client's writes keep the index lines it has no name for, byte for byte

use super::{client, document_with_a_page, named_client};
use crate::ClientFiles as _;
use crate::entities::{Destination, ItemRef};
use crate::fake::FakeCloud;
use crate::kind::Kind;
use crate::raw::SchemaVersion;

/// the lines an edit must leave as they are: two of the document's index and one of the root's
struct Unknown {
    of_the_item: Vec<String>,
    of_the_root: String,
}

impl Unknown {
    /// add two files of no known name to the document and such a line to the root index
    fn insert<K: Kind>(cloud: &FakeCloud, document: &ItemRef<K>) -> Self {
        let id = document.id().text();
        let names = [
            format!("{}.mystery", document.id()),
            "of no shape".to_owned(),
        ];
        for name in &names {
            cloud.put_file(&id, name, name.as_bytes().to_vec(), 2_000);
        }
        let of_the_item: Vec<String> = cloud
            .item_lines(&id)
            .into_iter()
            .filter(|line| names.iter().any(|name| line.contains(name.as_str())))
            .collect();
        assert_eq!(of_the_item.len(), 2, "{of_the_item:?}");
        let of_the_root = cloud.insert_root_line("zz not an id", b"not an item".to_vec());
        assert!(cloud.root_lines().contains(&of_the_root));
        Self {
            of_the_item,
            of_the_root,
        }
    }

    /// assert the account still holds each line as it was
    fn assert_kept<K: Kind>(&self, cloud: &FakeCloud, document: &ItemRef<K>, after: &str) {
        let lines = cloud.item_lines(&document.id().text());
        for line in &self.of_the_item {
            assert!(
                lines.contains(line),
                "after {after}: {line} not in {lines:?}"
            );
        }
        let root = cloud.root_lines();
        assert!(
            root.contains(&self.of_the_root),
            "after {after}: {} not in {root:?}",
            self.of_the_root
        );
    }
}

#[tokio::test]
async fn every_edit_of_an_item_keeps_the_index_lines_the_client_has_no_name_for() {
    for schema in [SchemaVersion::V3, SchemaVersion::V4] {
        let cloud = FakeCloud::with_schema(schema);
        let api = client(&cloud);
        let (made, page) = document_with_a_page(&api).await;
        let folder = api.create_folder("shelf", Destination::Root).await.unwrap();
        let unknown = Unknown::insert(&cloud, &made);

        // a second client, seeded apart so that the ids it mints are its own
        let api = named_client(&cloud, 99, "laptop", "notes");
        let listed: Vec<ItemRef> = api.list_refs().await.unwrap().collect();
        assert_eq!(listed.len(), 2, "the line that names no item is not one");
        let listed = *listed.iter().find(|item| item.id() == made.id()).unwrap();
        let mut document = ItemRef::<crate::kind::Document>::assume_of(listed);
        assert_ne!(document, made);

        document = api.rename(document, "renamed").await.unwrap();
        unknown.assert_kept(&cloud, &document, "a rename");
        document = api.star(document, true).await.unwrap();
        unknown.assert_kept(&cloud, &document, "a star");
        document = api
            .move_to(document, Destination::Folder(folder))
            .await
            .unwrap();
        unknown.assert_kept(&cloud, &document, "a move");
        let mut metadata = api.metadata(document).await.unwrap();
        metadata.set_last_modified(7);
        document = api.put_metadata(document, &mut metadata).await.unwrap();
        unknown.assert_kept(&cloud, &document, "a metadata edit");
        let (_, _, mut layers) = api
            .page_metadata(document, page)
            .await
            .unwrap()
            .into_inner();
        layers.set_layers(vec![crate::files::PageLayer::new("ink")]);
        document = api
            .put_page_metadata(document, page, &mut layers)
            .await
            .unwrap();
        unknown.assert_kept(&cloud, &document, "a new file");
        document = api.trash(document).await.unwrap();
        unknown.assert_kept(&cloud, &document, "a trash");
        let moved = api.move_many(&[document], Destination::Root).await.unwrap();
        document = moved.done[0];
        unknown.assert_kept(&cloud, &document, "a bulk move");

        let new = api
            .create_folder("another", Destination::Root)
            .await
            .unwrap();
        unknown.assert_kept(&cloud, &document, "a new item");
        api.purge(new).await.unwrap();
        unknown.assert_kept(&cloud, &document, "a purge of another item");
        assert_eq!(
            api.metadata(document).await.unwrap().name(),
            "renamed",
            "{schema:?}"
        );
    }
}

#[tokio::test]
async fn a_page_put_keeps_the_index_lines_the_client_has_no_name_for() {
    use crate::files::page::DeviceModel;

    let cloud = FakeCloud::default();
    let api = client(&cloud);
    let (made, page) = document_with_a_page(&api).await;
    let unknown = Unknown::insert(&cloud, &made);
    let api = named_client(&cloud, 99, "laptop", "notes");
    let listed: Vec<ItemRef> = api.list_refs().await.unwrap().collect();
    let document = ItemRef::<crate::kind::Document>::assume_of(
        *listed.iter().find(|item| item.id() == made.id()).unwrap(),
    );

    let mut drawn = api.blank_page(document, page, DeviceModel::Rm110).unwrap();
    drawn.edit().unwrap().add_layer("notes").unwrap();
    let written = api.put_page(document, page, &drawn).await.unwrap();
    unknown.assert_kept(&cloud, &written, "a page put");
    drawn.edit().unwrap().add_layer("more").unwrap();
    let rewritten = api.put_page(written, page, &drawn).await.unwrap();
    unknown.assert_kept(&cloud, &rewritten, "a page put over a page");
}
