//! tests of a page fetched, edited and put through a client

use super::{assert_sound, client, document_with_a_page, named_client};
use crate::ClientFiles as _;
use crate::entities::{ItemRef, PageId};
use crate::error::{AllPagesError, AlreadyOpen, OpenPageError, PutPageError};
use crate::fake::{FakeCloud, TestEnv};
use crate::files::page::TextOffset;
use crate::files::page::{
    At, Color, DeviceModel, DrawnId, EditError, EncodedStroke, MergeSide, Page, PageChanges, Pen,
    PointBytes, TextWidth,
};
use crate::kind::Document;
use crate::{Client, ClientPage};
use std::assert_matches;

const MODEL: DeviceModel = DeviceModel::Rm110;

/// one point at `x`, as a stroke holds it
fn point(x: f32) -> Vec<u8> {
    let mut bytes = Vec::with_capacity(14);
    bytes.extend_from_slice(&x.to_le_bytes());
    bytes.extend_from_slice(&1.0f32.to_le_bytes());
    bytes.extend_from_slice(&[40, 0, 16, 0, 128, 204]);
    bytes
}

fn draw(page: &mut ClientPage<&Client<TestEnv>>, x: f32) {
    let points = point(x);
    let line = EncodedStroke::new(
        Pen::Fineliner2,
        Color::Black,
        PointBytes::packed(&points).unwrap(),
    );
    page.edit()
        .unwrap()
        .drawing_layer()
        .unwrap()
        .add_stroke(At::End, &line)
        .unwrap();
}

/// where each stroke of the page starts, in the order the page shows them
fn starts(page: &Page) -> Vec<f32> {
    page.layers()
        .flat_map(|layer| layer.strokes())
        .map(|stroke| {
            let bytes = stroke.stroke().points.as_bytes();
            f32::from_le_bytes(bytes[..4].try_into().unwrap())
        })
        .collect()
}

/// the ids of the page's strokes, in the order the page shows them
fn stroke_ids(page: &Page) -> Vec<DrawnId> {
    page.layers()
        .flat_map(|layer| layer.strokes())
        .map(|stroke| stroke.id())
        .collect()
}

/// put `page`, merging with what the account holds each time the document has changed
async fn put_merging<'client>(
    api: &'client Client<TestEnv>,
    mut item: ItemRef<Document>,
    id: PageId,
    mut page: ClientPage<&'client Client<TestEnv>>,
) -> (
    ItemRef<Document>,
    ClientPage<&'client Client<TestEnv>>,
    usize,
) {
    let mut refused = 0;
    loop {
        match api.put_page(item, id, &page).await {
            Ok(written) => return (written, page, refused),
            Err(PutPageError::HashChanged { current }) => {
                refused += 1;
                item = current;
                if let Some(theirs) = api.account_page(item, id).await.unwrap() {
                    page.merge(&theirs).unwrap();
                }
            }
            Err(other) => panic!("{other:?}"),
        }
    }
}

#[tokio::test]
async fn a_page_is_fetched_drawn_and_typed_on_and_put_and_another_client_reads_the_same() {
    let cloud = FakeCloud::default();
    let api = named_client(&cloud, 7, "laptop", "notes");
    let (document, id) = document_with_a_page(&api).await;

    let read = api.page(document, id).await.unwrap();
    let mut page = match read {
        Some(read) => read,
        None => api.blank_page(document, id, MODEL).unwrap(),
    };
    draw(&mut page, 5.0);
    {
        let mut edit = page.edit().unwrap();
        let mut text = edit.text().or_create(MODEL).unwrap();
        text.insert(TextOffset::from_units(0), "typed here")
            .unwrap();
        text.set_width(TextWidth::Wide).unwrap();
    }
    let written = api.put_page(document, id, &page).await.unwrap();
    assert_ne!(written, document);
    assert_sound(&cloud);

    let other = named_client(&cloud, 8, "phone", "notes");
    let listed: Vec<ItemRef> = other.list_refs().await.unwrap().collect();
    assert_eq!(listed, [written.untyped()]);
    let seen = other.account_page(written, id).await.unwrap().unwrap();
    assert_eq!(seen.to_bytes(), page.to_bytes());
    assert_eq!(starts(&seen), [5.0]);
    let text = seen.text().unwrap();
    assert_eq!(text.to_string(), "typed here");
    assert_eq!(text.width_setting(), Some(TextWidth::Wide));
    let pages = other.all_pages(written).await.unwrap();
    assert_matches!(pages.as_slice(), [page] if page.id() == id);
}

#[tokio::test]
async fn a_put_of_a_document_another_client_changed_is_refused_and_lands_once_merged() {
    let cloud = FakeCloud::default();
    let ours = named_client(&cloud, 7, "laptop", "notes");
    let theirs = named_client(&cloud, 8, "phone", "notes");
    let (document, id) = document_with_a_page(&ours).await;
    let mut seed = ours.blank_page(document, id, MODEL).unwrap();
    draw(&mut seed, 1.0);
    let document = ours.put_page(document, id, &seed).await.unwrap();
    drop(seed);

    let mut here = ours.page(document, id).await.unwrap().unwrap();
    draw(&mut here, 2.0);
    let mut there = theirs.page(document, id).await.unwrap().unwrap();
    draw(&mut there, 3.0);
    let moved = theirs.put_page(document, id, &there).await.unwrap();

    let refused = ours.put_page(document, id, &here).await.unwrap_err();
    assert_matches!(&refused, PutPageError::HashChanged { current } if *current == moved);
    assert_eq!(
        starts(&ours.account_page(moved, id).await.unwrap().unwrap()),
        [1.0, 3.0],
        "a refused put writes nothing"
    );

    let ours_before = Page::clone(&here);
    let unmerged = here.version();
    let (written, mut merged, times) = put_merging(&ours, document, id, here).await;
    assert_eq!(times, 1);
    assert!(merged.version() != unmerged, "the merge moves the version");
    assert_matches!(merged.changes_since(unmerged), PageChanges::Reset(_));
    let mut held = starts(&merged);
    held.sort_by(f32::total_cmp);
    assert_eq!(held, [1.0, 2.0, 3.0]);
    let landed = theirs.account_page(written, id).await.unwrap().unwrap();
    assert_eq!(landed.to_bytes(), merged.to_bytes());
    assert_sound(&cloud);

    // the other client merges the same two copies to the same bytes
    there.merge(&ours_before).unwrap();
    assert_eq!(there.to_bytes(), merged.to_bytes());

    let authors = merged.authors().count();
    draw(&mut merged, 4.0);
    assert_eq!(
        merged.authors().count(),
        authors,
        "still edited as our install"
    );
}

#[tokio::test]
async fn a_stroke_keeps_its_id_through_a_merge_a_put_and_a_read_by_another_client() {
    let cloud = FakeCloud::default();
    let ours = named_client(&cloud, 7, "laptop", "notes");
    let theirs = named_client(&cloud, 8, "phone", "notes");
    let (document, id) = document_with_a_page(&ours).await;
    let mut seed = ours.blank_page(document, id, MODEL).unwrap();
    draw(&mut seed, 1.0);
    let document = ours.put_page(document, id, &seed).await.unwrap();
    drop(seed);

    let mut here = ours.page(document, id).await.unwrap().unwrap();
    draw(&mut here, 2.0);
    let ours_drew = stroke_ids(&here);
    let mut there = theirs.page(document, id).await.unwrap().unwrap();
    draw(&mut there, 3.0);
    let theirs_drew = stroke_ids(&there);
    let moved = theirs.put_page(document, id, &there).await.unwrap();

    let unmerged = here.version();
    let account = ours.account_page(moved, id).await.unwrap().unwrap();
    here.merge(&account).unwrap();
    assert_matches!(here.changes_since(unmerged), PageChanges::Reset(_));
    let merged = stroke_ids(&here);
    assert_eq!(merged.len(), 3);
    for drawn in ours_drew.iter().chain(&theirs_drew) {
        assert!(merged.contains(drawn), "{drawn} is on the merged page");
    }
    let written = ours.put_page(moved, id, &here).await.unwrap();
    let landed = theirs.account_page(written, id).await.unwrap().unwrap();
    assert_eq!(stroke_ids(&landed), merged);
}

#[tokio::test]
async fn a_put_of_a_document_that_changed_elsewhere_than_the_page_is_refused_too() {
    let cloud = FakeCloud::default();
    let api = client(&cloud);
    let (document, id) = document_with_a_page(&api).await;
    let mut page = api.blank_page(document, id, MODEL).unwrap();
    draw(&mut page, 1.0);
    let renamed = api.rename(document, "renamed").await.unwrap();

    let refused = api.put_page(document, id, &page).await.unwrap_err();
    assert_matches!(&refused, PutPageError::HashChanged { current } if *current == renamed);
    let (written, _, times) = put_merging(&api, document, id, page).await;
    assert_eq!(times, 1);
    assert_eq!(api.metadata(written).await.unwrap().name(), "renamed");
    assert_eq!(
        starts(&api.account_page(written, id).await.unwrap().unwrap()),
        [1.0]
    );

    // a held page checks only its own file
    let mut held = api.page(written, id).await.unwrap().unwrap();
    draw(&mut held, 2.0);
    let renamed = api.rename(written, "again").await.unwrap();
    assert_matches!(
        api.put_page(written, id, &held).await,
        Err(PutPageError::HashChanged { current }) if current == renamed
    );
    let pushed = held.push(crate::OnConflict::Fail).await.unwrap();
    assert_eq!(
        starts(&api.account_page(pushed, id).await.unwrap().unwrap()),
        [1.0, 2.0]
    );
}

#[tokio::test]
async fn a_put_of_a_document_the_account_no_longer_lists_is_not_found() {
    let cloud = FakeCloud::default();
    let api = client(&cloud);
    let (document, id) = document_with_a_page(&api).await;
    let page = Page::blank(MODEL);
    api.purge(document).await.unwrap();

    let refused = api.put_page(document, id, &page).await.unwrap_err();
    assert_matches!(refused, PutPageError::NotFound(item) if item == document.id());
}

#[tokio::test]
async fn two_pages_that_cannot_be_merged_say_which_side_and_why() {
    let cloud = FakeCloud::default();
    let api = client(&cloud);
    let mut legacy = format!("{:43}", "reMarkable .lines file, version=5").into_bytes();
    legacy.extend(0u32.to_le_bytes());
    let old = Page::read(&legacy).unwrap();
    let (document, id) = document_with_a_page(&api).await;
    let mut new = api.blank_page(document, id, MODEL).unwrap();
    draw(&mut new, 1.0);

    assert_matches!(
        new.merge(&old),
        Err(crate::files::page::MergeError::Unreadable {
            side: MergeSide::Theirs,
            ..
        })
    );
    drop(new);
    let mut old = api.adopt(document, id, old).unwrap();
    assert_matches!(old.edit().map(drop), Err(EditError::ReadOnly));
}

#[tokio::test]
async fn a_page_the_client_holds_is_refused_until_its_copy_is_dropped() {
    let cloud = FakeCloud::default();
    let api = client(&cloud);
    let (document, id) = document_with_a_page(&api).await;
    let mut held = api.blank_page(document, id, MODEL).unwrap();
    draw(&mut held, 1.0);
    let document = api.put_page(document, id, &held).await.unwrap();

    let refused = |error: OpenPageError<_>| {
        assert_matches!(error, OpenPageError::AlreadyOpen(AlreadyOpen { id: item, page }) if item == document.id() && page == id);
    };
    refused(api.page(document, id).await.unwrap_err());
    assert_matches!(
        api.all_pages(document).await,
        Err(AllPagesError::AlreadyOpen(AlreadyOpen { id: item, page })) if item == document.id() && page == id
    );
    refused(
        api.adopt(document, id, Page::blank(MODEL))
            .unwrap_err()
            .open
            .into(),
    );
    refused(api.blank_page(document, id, MODEL).unwrap_err().into());
    assert_eq!(
        starts(&api.account_page(document, id).await.unwrap().unwrap()),
        [1.0]
    );
    assert_eq!(
        api.all_pages(document).await.unwrap_err().to_string(),
        format!("page {id} of document {} is already open", document.id())
    );

    drop(held);
    let again = api.page(document, id).await.unwrap().unwrap();
    assert_eq!(starts(&again), [1.0]);
    let (_, _, plain) = again.into_inner();
    let pages = api.all_pages(document).await.unwrap();
    assert_eq!(pages.len(), 1);
    let bytes = plain.to_bytes();
    let given_back = api.adopt(document, id, plain).unwrap_err();
    assert_eq!(given_back.value.to_bytes(), bytes, "the page comes back");
    refused(given_back.open.into());
}

#[cfg(feature = "library")]
#[tokio::test]
async fn all_pages_holds_none_when_one_is_held() {
    let cloud = FakeCloud::default();
    let api = client(&cloud);
    let page = Page::blank(MODEL).to_bytes();
    let doc = crate::test_support::insert_notebook(
        &cloud,
        "notes",
        &[("p0", Some(page.clone())), ("p1", Some(page))],
    );
    let listed: Vec<ItemRef> = api.list_refs().await.unwrap().collect();
    let document: ItemRef<Document> =
        ItemRef::assume_of(*listed.iter().find(|item| item.id() == doc).unwrap());
    let (first, second) = (PageId::named("p0"), PageId::named("p1"));

    let held = api.page(document, second).await.unwrap().unwrap();
    assert_matches!(
        api.all_pages(document).await,
        Err(AllPagesError::AlreadyOpen(AlreadyOpen { page, .. })) if page == second
    );
    assert!(api.page(document, first).await.unwrap().is_some());
    drop(held);
    assert_eq!(api.all_pages(document).await.unwrap().len(), 2);
}

#[cfg(feature = "library")]
#[tokio::test]
async fn all_pages_reads_a_page_listed_twice_once() {
    let cloud = FakeCloud::default();
    let api = client(&cloud);
    let page = Page::blank(MODEL).to_bytes();
    let doc = crate::test_support::insert_notebook(
        &cloud,
        "notes",
        &[("p0", Some(page.clone())), ("p0", Some(page))],
    );
    let listed: Vec<ItemRef> = api.list_refs().await.unwrap().collect();
    let document: ItemRef<Document> =
        ItemRef::assume_of(*listed.iter().find(|item| item.id() == doc).unwrap());
    let pages = api.all_pages(document).await.unwrap();
    assert_matches!(pages.as_slice(), [page] if page.id() == PageId::named("p0"));
}
