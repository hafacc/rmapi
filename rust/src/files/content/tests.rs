use super::{DocumentContent, PageIdSeed};
use crate::entities::{DocumentKind, PageId};
use crate::files::{ContentEditError, DocumentEditError, Nullable, PagePosition, Transform};
use crate::link::test_platform;
use serde_json::{Value, json};

/// a document of `kind` the tablet never opened, which lists the ids `pages` alone, as the
/// reMarkable Mac app leaves one, read as of `read_at`
fn legacy(kind: &str, pages: &[&str], read_at: u64) -> DocumentContent {
    let ids: Vec<PageId> = pages.iter().map(|name| PageId::named(name)).collect();
    let bytes = json!({
        "coverPageNumber": -1,
        "documentMetadata": {},
        "extraMetadata": {},
        "fileType": kind,
        "fontName": "",
        "lineHeight": -1,
        "orientation": "portrait",
        "pageCount": ids.len(),
        "originalPageCount": ids.len(),
        "pages": ids,
        "redirectionPageMap": (0..ids.len()).collect::<Vec<_>>(),
        "textAlignment": "justify",
        "textScale": 1,
    });
    DocumentContent::parse(
        &serde_json::to_vec(&bytes).unwrap(),
        read_at,
        PageIdSeed::random(),
    )
    .unwrap()
}

/// the ids the document lists in `pages`
fn ids(content: &DocumentContent) -> Vec<PageId> {
    content
        .pages()
        .and_then(Nullable::value)
        .cloned()
        .unwrap_or_default()
}

fn named(names: &[&str]) -> Vec<PageId> {
    names.iter().map(|name| PageId::named(name)).collect()
}

/// the json the document is written as
fn written(content: &DocumentContent) -> Value {
    serde_json::from_slice(&content.to_bytes()).unwrap()
}

#[test]
fn page_edits_work_on_the_pages_list_of_a_pdf_and_an_epub() {
    for kind in ["pdf", "epub"] {
        let mut content = legacy(kind, &["p0", "p1"], 0);
        let first = content.add_page(PagePosition::Start).unwrap();
        let after = content.add_page_after(PageId::named("p0")).unwrap();
        let last = content.add_page(PagePosition::End).unwrap();
        let mut expected = vec![first, PageId::named("p0"), after, PageId::named("p1"), last];
        assert_eq!(ids(&content), expected, "{kind}");
        assert_eq!(
            content
                .redirection_page_map()
                .map(Iterator::collect::<Vec<_>>),
            Some(vec![None, Some(0), None, Some(1), None]),
            "{kind}: an added page shows no page of the file"
        );
        assert_eq!(content.page_count(), 5, "{kind}");
        assert_eq!(content.original_page_count(), Some(2), "{kind}");

        content
            .move_page(PageId::named("p1"), PagePosition::Start)
            .unwrap();
        content.move_page_after(first, last).unwrap();
        expected = vec![PageId::named("p1"), PageId::named("p0"), after, last, first];
        assert_eq!(ids(&content), expected, "{kind}");
        assert_eq!(
            content
                .redirection_page_map()
                .map(Iterator::collect::<Vec<_>>),
            Some(vec![Some(1), Some(0), None, None, None]),
            "{kind}: a page moves with its map entry"
        );

        content.delete_page(PageId::named("p0")).unwrap();
        assert_eq!(
            ids(&content),
            vec![PageId::named("p1"), after, last, first],
            "{kind}"
        );
        assert_eq!(
            content
                .redirection_page_map()
                .map(Iterator::collect::<Vec<_>>),
            Some(vec![Some(1), None, None, None])
        );
        assert_eq!(content.page_count(), 4, "{kind}");
        assert!(
            content.page_list().is_none(),
            "{kind}: no cPages is written"
        );
        assert!(content.page_order().eq(ids(&content)), "{kind}");
    }
}

#[test]
fn a_refused_edit_of_the_pages_list_changes_nothing() {
    let mut content = legacy("pdf", &["p0"], 0);
    let missing = PageId::named("missing");
    let before = content.to_bytes();
    assert_eq!(
        content.delete_page(missing),
        Err(DocumentEditError::PageNotFound(missing))
    );
    assert_eq!(
        content.move_page_after(PageId::named("p0"), missing),
        Err(DocumentEditError::PageNotFound(missing))
    );
    assert_eq!(
        content.add_page_after(missing),
        Err(DocumentEditError::PageNotFound(missing))
    );
    assert_eq!(content.to_bytes(), before);
    assert!(!content.has_edits());
}

#[test]
fn a_document_that_lists_no_ids_refuses_page_edits_until_they_are_set() {
    let mut content = legacy("epub", &[], 0);
    assert_eq!(
        content.add_page(PagePosition::End),
        Err(ContentEditError::NoPageList)
    );
    content.set_pages(&named(&["p0"])).unwrap();
    let added = content.add_page(PagePosition::End).unwrap();
    assert_eq!(ids(&content), vec![PageId::named("p0"), added]);
}

#[test]
fn the_cpages_page_edits_add_a_page_that_shows_no_page_of_the_file_to_any_kind() {
    for kind in [
        DocumentKind::Pdf,
        DocumentKind::Epub,
        DocumentKind::Notebook,
    ] {
        let mut content = DocumentContent::new(kind, PageIdSeed::random());
        let page = content.add_page(PagePosition::End).unwrap();
        let entry = &content.page_list().unwrap().pages[0];
        assert_eq!(entry.id, page, "{kind:?}");
        assert!(entry.redir.is_none(), "{kind:?}");
        assert_eq!(content.page_count(), 1, "{kind:?}");
        assert!(
            content.pages().is_none(),
            "{kind:?}: no pages list is written"
        );
    }
}

#[test]
fn set_pages_writes_the_ids_as_the_mac_app_does() {
    let mut content = legacy("epub", &[], 0);
    let pages = named(&["a", "b", "c"]);
    content.set_pages(&pages).unwrap();
    assert_eq!(ids(&content), pages);
    assert_eq!(
        content
            .redirection_page_map()
            .map(Iterator::collect::<Vec<_>>),
        Some(vec![Some(0), Some(1), Some(2)])
    );
    assert_eq!(content.page_count(), 3);
    assert_eq!(content.original_page_count(), Some(3));

    let before = content.to_bytes();
    assert_eq!(
        content.set_pages(&named(&["a", "b", "a"])),
        Err(ContentEditError::DuplicatePage(PageId::named("a")))
    );
    assert_eq!(content.to_bytes(), before, "a refused call changes nothing");

    let mut notebook = DocumentContent::new(DocumentKind::Notebook, PageIdSeed::random());
    assert_eq!(
        notebook.set_pages(&pages),
        Err(ContentEditError::HasPageList)
    );
}

#[test]
fn set_page_count_keeps_the_ids_listed_and_adds_or_drops_from_the_end() {
    let mut content = legacy("epub", &["p0", "p1"], 0);
    content.set_page_count(4).unwrap();
    let grown = ids(&content);
    assert_eq!(grown.len(), 4);
    assert_eq!(grown[..2], named(&["p0", "p1"]));
    assert_eq!(
        content
            .redirection_page_map()
            .map(Iterator::collect::<Vec<_>>),
        Some(vec![Some(0), Some(1), Some(2), Some(3)])
    );
    assert_eq!(content.page_count(), 4);
    assert_eq!(content.original_page_count(), Some(4));

    content.set_page_count(1).unwrap();
    assert_eq!(ids(&content), named(&["p0"]));
    assert_eq!(
        content
            .redirection_page_map()
            .map(Iterator::collect::<Vec<_>>),
        Some(vec![Some(0)])
    );
    assert_eq!(content.page_count(), 1);

    let mut pdf = legacy("pdf", &["p0"], 0);
    assert_eq!(pdf.set_page_count(3), Err(ContentEditError::NotEpub));
    assert!(!pdf.has_edits());
    let mut paged = DocumentContent::new(DocumentKind::Epub, PageIdSeed::random());
    assert_eq!(paged.set_page_count(3), Err(ContentEditError::HasPageList));
}

#[test]
fn set_page_count_put_on_a_newer_copy_with_ids_keeps_them() {
    let theirs = || {
        let mut newer = legacy("epub", &[], 300);
        newer.fields_mut().pages = Some(Nullable::Value(named(&["d0", "d1"])));
        newer.fields_mut().redirection_page_map = Some(vec![0, 1]);
        newer.fields_mut().page_count = 2;
        newer
    };
    let mut later = legacy("epub", &[], 100);
    test_platform::set_now(500);
    later.set_page_count(3).unwrap();
    later.merge(&theirs()).unwrap();
    let merged = later;
    let pages = ids(&merged);
    assert_eq!(pages.len(), 3, "{pages:?}");
    assert_eq!(
        pages[..2],
        named(&["d0", "d1"]),
        "the ids the newer copy wrote stay"
    );
    assert_eq!(
        merged
            .redirection_page_map()
            .map(Iterator::collect::<Vec<_>>),
        Some(vec![Some(0), Some(1), Some(2)])
    );
    assert_eq!(merged.page_count(), 3);

    let mut earlier = legacy("epub", &[], 100);
    test_platform::set_now(200);
    earlier.set_page_count(3).unwrap();
    earlier.merge(&theirs()).unwrap();
    let merged = earlier;
    assert_eq!(ids(&merged), named(&["d0", "d1"]), "an earlier edit loses");
    assert_eq!(merged.page_count(), 2);
}

#[test]
fn a_page_added_to_the_pages_list_is_put_on_a_newer_copy_s_list() {
    let mut ours = legacy("pdf", &["p0", "p1"], 100);
    test_platform::set_now(500);
    let added = ours.add_page(PagePosition::End).unwrap();
    let mut newer = legacy("pdf", &["p0", "p1"], 300);
    newer.fields_mut().pages = Some(Nullable::Value(named(&["p0", "p1", "d2"])));
    newer.fields_mut().redirection_page_map = Some(vec![0, 1, -1]);
    newer.fields_mut().page_count = 3;
    ours.merge(&newer).unwrap();
    let merged = ours;
    assert_eq!(
        ids(&merged),
        vec![
            PageId::named("p0"),
            PageId::named("p1"),
            PageId::named("d2"),
            added
        ]
    );
    assert_eq!(
        merged
            .redirection_page_map()
            .map(Iterator::collect::<Vec<_>>),
        Some(vec![Some(0), Some(1), None, None])
    );
    assert_eq!(merged.page_count(), 4);
}

#[test]
fn set_extra_sets_a_field_this_crate_reads_and_keeps_any_other_key() {
    let mut content = legacy("pdf", &["p0"], 0);
    content.set_extra("pageCount", json!(9)).unwrap();
    assert_eq!(content.page_count(), 9);
    content.set_extra("mine", json!({"kept": true})).unwrap();
    assert_eq!(content.extra()["mine"], json!({"kept": true}));
    content.remove_extra("originalPageCount").unwrap();
    assert_eq!(content.original_page_count(), None);
    content
        .set_extra("templateVersion", json!("1.0.0"))
        .unwrap();

    let before = content.to_bytes();
    assert!(content.set_extra("pageCount", json!("many")).is_err());
    assert_eq!(content.to_bytes(), before, "a refused key changes nothing");
    content.remove_extra("lineHeight").unwrap();
    assert_eq!(
        content.line_height(),
        None,
        "a removed field reads as a file without it"
    );
    let json = written(&content);
    assert_eq!(json["pageCount"], 9);
    assert!(json.get("originalPageCount").is_none());
    assert!(
        json.get("templateVersion").is_none(),
        "a key of another kind is not written"
    );
}

#[test]
fn every_key_of_a_document_s_content_is_written_by_its_setter() {
    let mut content = legacy("pdf", &["p0"], 0);
    let transform = Transform {
        m11: Some(2.into()),
        ..Transform::default()
    };
    content
        .set_file_type(DocumentKind::Epub)
        .set_raw_page_count(4)
        .set_original_page_count(Some(5))
        .set_raw_pages(Some(Nullable::Null))
        .set_redirection_page_map(Some(vec![3]))
        .set_format_version(Some(2))
        .set_last_opened_page(Some(1))
        .set_size_in_bytes(Some("12"))
        .set_dummy_document(Some(true))
        .set_transform(Some(transform))
        .set_keyboard_metadata(None)
        .set_tags(None)
        .set_page_tags(None)
        .set_page_list(None);
    let json = written(&content);
    assert_eq!(json["fileType"], "epub");
    assert_eq!(json["pageCount"], 4);
    assert_eq!(json["originalPageCount"], 5);
    assert_eq!(json["pages"], Value::Null);
    assert_eq!(json["redirectionPageMap"], json!([3]));
    assert_eq!(json["formatVersion"], 2);
    assert_eq!(json["lastOpenedPage"], 1);
    assert_eq!(json["sizeInBytes"], "12");
    assert_eq!(json["dummyDocument"], true);
    assert_eq!(json["transform"], json!({"m11": 2}));
    assert!(json.get("cPages").is_none());
}

#[test]
fn a_key_set_here_and_another_set_on_a_newer_copy_are_both_kept() {
    let mut ours = legacy("pdf", &["p0"], 100);
    test_platform::set_now(200);
    ours.set_size_in_bytes(Some("12"));
    let mut newer = legacy("pdf", &["p0"], 300);
    test_platform::set_now(400);
    newer.set_format_version(Some(3));
    let overwritten = ours.merge(&newer).unwrap();
    assert_eq!(overwritten.len(), 0);
    let content = ours;
    assert_eq!(content.size_in_bytes(), Some("12"));
    assert_eq!(content.format_version(), Some(3));
}

#[test]
fn a_field_both_changed_goes_to_the_later_edit_of_it_whatever_else_the_newer_copy_changed() {
    let mut ours = legacy("pdf", &["p0"], 100);
    let mut newer = legacy("pdf", &["p0"], 100);
    test_platform::set_now(120);
    newer.set_size_in_bytes(Some("theirs"));
    test_platform::set_now(150);
    ours.set_size_in_bytes(Some("ours"));
    test_platform::set_now(200);
    newer.set_dummy_document(Some(true));
    ours.merge(&newer).unwrap();
    assert_eq!(ours.size_in_bytes(), Some("ours"));
    assert_eq!(ours.dummy_document(), Some(true));
    assert_eq!(written(&ours)["sizeInBytes"], "ours");
}

#[test]
fn a_page_added_later_is_put_on_a_newer_list_that_changed_another_field_after() {
    let mut ours = legacy("pdf", &["p0", "p1"], 100);
    let mut newer = legacy("pdf", &["p0", "p1"], 100);
    newer.fields_mut().pages = Some(Nullable::Value(named(&["p0", "p1", "d2"])));
    newer.fields_mut().redirection_page_map = Some(vec![0, 1, -1]);
    newer.fields_mut().page_count = 3;
    test_platform::set_now(150);
    let added = ours.add_page(PagePosition::End).unwrap();
    test_platform::set_now(200);
    newer.set_dummy_document(Some(true));
    ours.merge(&newer).unwrap();
    let mut expected = named(&["p0", "p1", "d2"]);
    expected.push(added);
    assert_eq!(ids(&ours), expected);
    assert_eq!(ours.page_count(), 4);
}

#[test]
fn a_raw_key_holding_a_slash_set_later_on_the_newer_copy_wins() {
    let mut ours = legacy("pdf", &["p0"], 100);
    let mut newer = legacy("pdf", &["p0"], 100);
    test_platform::set_now(150);
    ours.set_extra("a/b", json!("ours")).unwrap();
    test_platform::set_now(200);
    newer.set_extra("a/b", json!("theirs")).unwrap();
    ours.merge(&newer).unwrap();
    assert_eq!(ours.extra()["a/b"], "theirs");
    assert_eq!(written(&ours)["a/b"], "theirs");
}

#[test]
fn a_raw_page_count_loses_to_a_later_page_edit_on_the_newer_copy() {
    let mut ours = legacy("pdf", &["p0", "p1"], 100);
    let mut newer = legacy("pdf", &["p0", "p1"], 100);
    test_platform::set_now(150);
    ours.set_raw_page_count(9);
    test_platform::set_now(200);
    newer.add_page(PagePosition::End).unwrap();
    ours.merge(&newer).unwrap();
    assert_eq!(ours.page_count(), 3);
    assert_eq!(ids(&ours).len(), 3);
}

#[test]
fn a_raw_write_of_a_named_key_replaces_the_setter_s_edit() {
    let mut content = legacy("pdf", &["p0"], 100);
    content.set_size_in_bytes(Some("12"));
    content.set_extra("sizeInBytes", json!("13")).unwrap();
    assert_eq!(content.file.edits().len(), 1);
    assert_eq!(content.size_in_bytes(), Some("13"));
}

#[test]
fn a_page_added_to_pages_is_made_again_in_the_c_pages_a_newer_copy_gained() {
    use crate::test_support::register;
    let mut ours = legacy("pdf", &["p0", "p1"], 100);
    test_platform::set_now(500);
    let added = ours.add_page(PagePosition::End).unwrap();
    let moved = ours.clone();

    // the tablet opened the document and laid it out in `cPages`, keeping the two ids
    let mut laid_out = written(&legacy("pdf", &["p0", "p1"], 100));
    let entries: Vec<Value> = ["p0", "p1"]
        .iter()
        .enumerate()
        .map(|(at, name)| {
            let stamp = format!("1:{}", at + 2);
            json!({
                "id": PageId::named(name),
                "idx": register(&stamp, &json!(format!("b{}", ["a", "b"][at]))),
                "redir": register(&stamp, &json!(at)),
            })
        })
        .collect();
    laid_out["cPages"] = json!({
        "lastOpened": register("1:1", &json!(PageId::named("p0"))),
        "original": register("0:0", &json!(2)),
        "pages": entries,
        "uuids": [{"first": "495ba59f-c943-2b5c-b455-3682f6948906", "second": 1}],
    });
    let newer = DocumentContent::parse(
        &serde_json::to_vec(&laid_out).unwrap(),
        300,
        PageIdSeed::random(),
    )
    .unwrap();

    ours.merge(&newer).unwrap();
    let mut expected = named(&["p0", "p1"]);
    expected.push(added);
    assert_eq!(ours.page_order().collect::<Vec<_>>(), expected);
    assert_eq!(
        ids(&ours),
        named(&["p0", "p1"]),
        "`pages` stays as the tablet left it"
    );
    assert!(ours.has_edits());

    // merged again onto the same copy, the page is not added twice
    let mut again = moved;
    again.merge(&newer).unwrap();
    again.merge(&newer).unwrap();
    assert_eq!(again.page_order().collect::<Vec<_>>(), expected);
}

#[test]
fn page_list_edits_keep_only_the_newest_copy_and_merge_as_the_last_one() {
    let mut ours = DocumentContent::new(DocumentKind::Notebook, PageIdSeed::random());
    let read = ours.clone();
    let mut added = Vec::new();
    for at in [100, 200, 300] {
        test_platform::set_now(at);
        added.push(ours.add_page(PagePosition::End).unwrap());
    }
    let copies: Vec<_> = ours
        .file
        .edits()
        .iter()
        .filter_map(|edit| match &edit.change {
            super::DocumentChange::Pages(pages) => Some((edit.at, pages)),
            _ => None,
        })
        .collect();
    assert_eq!(copies.len(), 1);
    let (at, pages) = copies[0];
    assert_eq!(at, 300, "timed as the last edit");
    assert_eq!(pages.0, ours.fields().page_list);

    let mut newer = read;
    newer.set_extra("other", json!(1)).unwrap();
    ours.merge(&newer).unwrap();
    assert_eq!(ours.page_order().collect::<Vec<_>>(), added);
}

/// a notebook's `.content` laid out in `cPages`, with the pages `names` stamped one after
/// another
fn laid_out(names: &[&str]) -> Value {
    use crate::test_support::register;
    let mut laid_out = written(&legacy("notebook", &[], 100));
    laid_out.as_object_mut().unwrap().remove("pages");
    laid_out
        .as_object_mut()
        .unwrap()
        .remove("redirectionPageMap");
    laid_out["pageCount"] = json!(names.len());
    let entries: Vec<Value> = names
        .iter()
        .enumerate()
        .map(|(at, name)| {
            json!({
                "id": PageId::named(name),
                "idx": register(&format!("1:{}", at + 2), &json!(format!("b{at}"))),
            })
        })
        .collect();
    laid_out["cPages"] = json!({
        "lastOpened": register("1:1", &json!(PageId::named("p0"))),
        "original": register("0:0", &json!(-1)),
        "pages": entries,
        "uuids": [{"first": "495ba59f-c943-2b5c-b455-3682f6948906", "second": 1}],
    });
    laid_out
}

#[test]
fn a_raw_page_list_edit_merges_by_stamps_and_keeps_the_pages_another_copy_added() {
    let read = serde_json::to_vec(&laid_out(&["p0"])).unwrap();
    let newer = serde_json::to_vec(&laid_out(&["p0", "p1"])).unwrap();
    let newer = DocumentContent::parse(&newer, 120, PageIdSeed::random()).unwrap();

    let mut listed = DocumentContent::parse(&read, 100, PageIdSeed::random()).unwrap();
    test_platform::set_now(150);
    let mut list = listed.fields().page_list.clone().unwrap();
    list.extra.insert("mine".into(), json!(1));
    listed.set_page_list(Some(list));
    listed.merge(&newer).unwrap();
    assert_eq!(
        listed.page_order().collect::<Vec<_>>(),
        named(&["p0", "p1"])
    );

    let mut raw = DocumentContent::parse(&read, 100, PageIdSeed::random()).unwrap();
    let mut value = written(&raw)["cPages"].clone();
    value["mine"] = json!(1);
    raw.set_extra("cPages", value).unwrap();
    raw.merge(&newer).unwrap();
    assert_eq!(raw.page_order().collect::<Vec<_>>(), named(&["p0", "p1"]));
}

#[test]
fn edits_that_share_only_a_key_beside_their_own_overlap() {
    use crate::files::recorded::Change as _;
    let mut content = legacy("epub", &[], 100);
    content.set_page_count(3).unwrap();
    let legacy = content
        .file
        .edits()
        .iter()
        .map(|edit| edit.change.clone())
        .find(|change| matches!(change, super::DocumentChange::LegacyPages(_)))
        .unwrap();
    let pages = super::DocumentChange::Pages(Box::new((None, 3)));
    assert!(legacy.overlaps(&pages) && pages.overlaps(&legacy));
}

#[test]
fn an_epub_with_no_page_ids_and_no_pdf_needs_page_ids() {
    use crate::entities::BodyKind;
    let unlaid = legacy("epub", &[], 0);
    assert!(unlaid.lists_no_page_ids());
    assert!(unlaid.needs_page_ids(&[]));
    assert!(unlaid.needs_page_ids(&[BodyKind::Epub]));
    assert!(!unlaid.needs_page_ids(&[BodyKind::Epub, BodyKind::Pdf]));
    assert!(!legacy("pdf", &[], 0).needs_page_ids(&[BodyKind::Pdf]));
    assert!(!legacy("epub", &["p0"], 0).needs_page_ids(&[BodyKind::Epub]));
}
