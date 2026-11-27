use super::{ContentEditError, DocumentEditError, PageSlot, PagesEdit, edit_document_pages};
use crate::entities::PageId;
use crate::files::merge::{Edited, merge_content};
use crate::files::{Content, DocumentFields};
use crate::test_support::register;
use serde_json::{Value, json};

const TABLET: &str = "495ba59f-c943-2b5c-b455-3682f6948906";
const OURS: &str = "9f0e2c1a-5b3d-4e6f-8a7b-0c1d2e3f4a5b";
/// the slot [`OURS`] prefers
const OURS_SLOT: i64 = 236;

/// a notebook as the tablet writes it, with pages `ba`, `bb`, … by the tablet at slot 1
fn notebook(pages: usize) -> Content {
    let pages: Vec<Value> = (0..pages)
        .map(|at| {
            let idx = format!("b{}", char::from(b'a' + u8::try_from(at).unwrap()));
            let stamp = format!("1:{}", at + 2);
            json!({
                "id": PageId::named(&format!("p{at}")),
                "idx": register(&stamp, &json!(idx)),
                "template": register(&stamp, &json!("Blank")),
            })
        })
        .collect();
    Content::from_json(&json!({
        "coverPageNumber": -1,
        "documentMetadata": {},
        "extraMetadata": {},
        "fileType": "notebook",
        "fontName": "",
        "lineHeight": -1,
        "orientation": "portrait",
        "pageCount": pages.len(),
        "textAlignment": "justify",
        "textScale": 1,
        "cPages": {
            "lastOpened": register("1:1", &json!("p0")),
            "original": register("0:0", &json!(-1)),
            "pages": pages,
            "uuids": [{"first": TABLET, "second": 1}],
        },
    }))
}

fn shown(content: &Content) -> Vec<PageId> {
    content
        .as_document()
        .unwrap()
        .page_list()
        .as_ref()
        .unwrap()
        .ordered()
        .map(|page| page.id)
        .collect()
}

/// the document `content` is
fn document(content: &mut Content) -> &mut DocumentFields {
    let Content::Document(document) = content else {
        panic!("a notebook is a document");
    };
    document.fields_mut()
}

/// edit the page list of `content`, a document, as the install `uuid`
fn edit_pages(content: &mut Content, uuid: &str, edit: PagesEdit) -> Result<(), DocumentEditError> {
    edit_document_pages(document(content), uuid, edit).map(|_stamped| ())
}

fn edit(content: &mut Content, edit: PagesEdit) {
    edit_pages(content, OURS, edit).unwrap();
}

#[test]
fn a_page_list_whose_counters_are_used_up_is_refused_rather_than_wrapped() {
    let mut content = notebook(1);
    let mut value = content.to_json();
    value["cPages"]["pages"][0]["template"]["timestamp"] = json!(format!("1:{}", u64::MAX));
    content = Content::from_json(&value);
    let before = content.clone();
    assert_eq!(
        edit_pages(
            &mut content,
            OURS,
            PagesEdit::Add(PageId::named("new"), PageSlot::End)
        ),
        Err(DocumentEditError::PageList(
            ContentEditError::CountersUsedUp
        ))
    );
    assert_eq!(content, before, "a refused edit changes nothing");
    assert_eq!(
        ContentEditError::CountersUsedUp.to_string(),
        "the page list's counters are used up"
    );
}

#[test]
fn a_refused_page_edit_leaves_the_content_as_it_was() {
    let mut content = notebook(1);
    let before = content.clone();
    assert_eq!(
        edit_pages(
            &mut content,
            OURS,
            PagesEdit::Delete(PageId::named("missing"))
        ),
        Err(DocumentEditError::PageNotFound(PageId::named("missing")))
    );
    assert_eq!(content, before);
}

#[test]
fn a_page_goes_where_it_is_asked_and_the_count_follows() {
    let mut content = notebook(2);
    edit(
        &mut content,
        PagesEdit::Add(PageId::named("new"), PageSlot::After(PageId::named("p0"))),
    );
    edit(
        &mut content,
        PagesEdit::Add(PageId::named("first"), PageSlot::Start),
    );
    edit(
        &mut content,
        PagesEdit::Add(PageId::named("last"), PageSlot::End),
    );
    assert_eq!(shown(&content), ["first", "p0", "new", "p1", "last"]);
    assert_eq!(content.as_document().unwrap().page_count(), 5);
}

#[test]
fn edits_are_stamped_under_a_new_slot_after_everything_there() {
    let mut content = notebook(2);
    edit(
        &mut content,
        PagesEdit::Add(PageId::named("new"), PageSlot::End),
    );
    let page_list = content.as_document().unwrap().page_list().unwrap();
    let rows: Vec<(String, i64)> = page_list
        .authors
        .iter()
        .flatten()
        .map(|row| (row.uuid.to_string(), row.author))
        .collect();
    assert_eq!(
        rows,
        [(OURS.to_owned(), OURS_SLOT), (TABLET.to_owned(), 1)],
        "highest slot first, as the tablet writes it"
    );
    let new = page_list
        .pages
        .iter()
        .find(|page| page.id == "new")
        .unwrap();
    assert_eq!(new.idx.timestamp.to_string(), format!("{OURS_SLOT}:4"));
    assert_eq!(new.idx.value, "bc");

    edit(&mut content, PagesEdit::Delete(PageId::named("p0")));
    let page_list = content.as_document().unwrap().page_list().unwrap();
    let deleted = page_list.pages.last().unwrap();
    assert_eq!(deleted.id, "p0", "a deleted page is listed after the rest");
    assert_eq!(
        deleted.deleted.as_ref().unwrap().timestamp.to_string(),
        format!("{OURS_SLOT}:5")
    );
    assert_eq!(content.as_document().unwrap().page_count(), 2);
}

#[test]
fn a_move_writes_a_newer_index() {
    let mut content = notebook(3);
    edit(
        &mut content,
        PagesEdit::Reorder(PageId::named("p2"), PageSlot::Start),
    );
    assert_eq!(shown(&content), ["p2", "p0", "p1"]);
    edit(
        &mut content,
        PagesEdit::Reorder(PageId::named("p2"), PageSlot::After(PageId::named("p0"))),
    );
    assert_eq!(shown(&content), ["p0", "p2", "p1"]);
}

#[test]
fn deleting_twice_changes_nothing_and_unknown_pages_are_refused() {
    let mut content = notebook(2);
    edit(&mut content, PagesEdit::Delete(PageId::named("p1")));
    let once = content.clone();
    edit(&mut content, PagesEdit::Delete(PageId::named("p1")));
    assert_eq!(content, once);
    assert_eq!(
        edit_pages(&mut content, OURS, PagesEdit::Delete(PageId::named("nope"))),
        Err(DocumentEditError::PageNotFound(PageId::named("nope")))
    );
    assert_eq!(
        edit_pages(
            &mut content,
            OURS,
            PagesEdit::Reorder(PageId::named("p1"), PageSlot::Start)
        ),
        Err(DocumentEditError::PageNotFound(PageId::named("p1"))),
        "a deleted page is not moved"
    );
}

#[test]
fn a_document_without_a_page_list_is_refused() {
    let mut content = notebook(1);
    if let Content::Document(document) = &mut content {
        document.fields_mut().page_list = None;
    }
    assert_eq!(
        edit_pages(&mut content, OURS, PagesEdit::Delete(PageId::named("p0"))),
        Err(DocumentEditError::PageList(ContentEditError::NoPageList))
    );
}

/// the tablet's own concurrent edits merge with ours as with any other author's
#[test]
fn edits_merge_with_the_tablets() {
    let base = notebook(2);
    let mut ours = base.clone();
    edit(
        &mut ours,
        PagesEdit::Add(PageId::named("mine"), PageSlot::End),
    );
    let mut theirs = base.clone();
    edit_pages(&mut theirs, TABLET, PagesEdit::Delete(PageId::named("p0"))).unwrap();
    let merged = merge_content(
        Some(&base),
        Edited {
            content: &ours,
            changed_at: 2,
        },
        Edited {
            content: &theirs,
            changed_at: 1,
        },
    )
    .unwrap();
    assert!(merged.overwritten.is_empty(), "{:?}", merged.overwritten);
    assert_eq!(shown(&merged.content), ["p1", "mine"]);
    assert_eq!(merged.content.as_document().unwrap().page_count(), 2);
}

#[test]
fn a_refused_edit_leaves_pages_that_arrived_out_of_order_as_they_were() {
    let mut content = notebook(3);
    if let Content::Document(document) = &mut content {
        document
            .fields_mut()
            .page_list
            .as_mut()
            .unwrap()
            .pages
            .reverse();
    }
    let before = content.clone();
    let missing = PageId::named("missing");
    let refused = edit_pages(
        &mut content,
        OURS,
        PagesEdit::Add(PageId::named("new"), PageSlot::After(missing)),
    );
    assert_eq!(refused, Err(DocumentEditError::PageNotFound(missing)));
    assert_eq!(content, before);
}

/// the pages of `ids` with `page` put where `at` says
fn placed(ids: &mut Vec<PageId>, page: PageId, at: PageSlot) {
    let spot = match at {
        PageSlot::Start => 0,
        PageSlot::End => ids.len(),
        PageSlot::After(anchor) => ids.iter().position(|listed| *listed == anchor).unwrap() + 1,
    };
    ids.insert(spot, page);
}

proptest::proptest! {
    /// pages land where they are asked, and the file keeps them in the tablet's order with
    /// deleted pages last, even when it arrived in another order
    #[test]
    fn edits_keep_the_page_list_in_order(
        reversed in proptest::bool::ANY,
        edits in proptest::collection::vec((0..5u8, 0..12usize, 0..3u8), 1..24),
    ) {
        let mut content = notebook(4);
        if reversed && let Content::Document(document) = &mut content {
            document.fields_mut().page_list.as_mut().unwrap().pages.reverse();
        }
        let mut expected = shown(&content);
        let mut known = expected.clone();
        for (number, (kind, pick, place)) in edits.into_iter().enumerate() {
            let page = known[pick % known.len()];
            let at = match place {
                0 => PageSlot::Start,
                1 => PageSlot::End,
                _ => PageSlot::After(known[(pick + 1) % known.len()]),
            };
            let edit = match kind {
                0 | 1 => PagesEdit::Add(PageId::named(&format!("n{number}")), at),
                2 => PagesEdit::Delete(page),
                _ => PagesEdit::Reorder(page, at),
            };
            if edit_pages(&mut content, OURS, edit).is_err() {
                continue;
            }
            match edit {
                PagesEdit::Add(page, at) => {
                    placed(&mut expected, page, at);
                    known.push(page);
                }
                PagesEdit::Delete(page) => expected.retain(|listed| *listed != page),
                PagesEdit::Reorder(page, at) => {
                    expected.retain(|listed| *listed != page);
                    placed(&mut expected, page, at);
                }
            }
            proptest::prop_assert_eq!(shown(&content), expected.clone());
            let page_list = content.as_document().unwrap().page_list().unwrap();
            let live: Vec<PageId> = page_list
                .pages
                .iter()
                .take_while(|page| page.deleted.is_none())
                .map(|page| page.id)
                .collect();
            proptest::prop_assert_eq!(&live, &expected, "live pages come first, in order");
            proptest::prop_assert!(
                page_list.pages[live.len()..].iter().all(|page| page.deleted.is_some())
            );
        }
    }
}

#[test]
fn a_page_moved_after_itself_leaves_the_content_as_it_was() {
    let mut content = notebook(2);
    let before = content.clone();
    let page = PageId::named("p0");
    edit(
        &mut content,
        PagesEdit::Reorder(page, PageSlot::After(page)),
    );
    assert_eq!(content, before);
}

#[test]
fn deleting_a_deleted_page_leaves_the_content_as_it_was() {
    let mut content = notebook(2);
    let page = PageId::named("p0");
    edit_pages(&mut content, TABLET, PagesEdit::Delete(page)).unwrap();
    let before = content.clone();
    edit(&mut content, PagesEdit::Delete(page));
    assert_eq!(content, before);
}

#[test]
fn a_page_added_after_one_that_shares_its_idx_lands_right_after_it() {
    let mut content = notebook(3);
    let mut value = content.to_json();
    value["cPages"]["pages"][1]["idx"]["value"] = json!("ba");
    content = Content::from_json(&value);
    let before = shown(&content);
    let anchor = before[0];
    let new = PageId::named("new");
    edit(&mut content, PagesEdit::Add(new, PageSlot::After(anchor)));
    let after = shown(&content);
    let at = after.iter().position(|page| *page == anchor).unwrap();
    assert_eq!(after[at + 1], new, "{before:?} -> {after:?}");
}

#[test]
fn a_page_moved_after_one_that_shares_its_idx_lands_right_after_it() {
    let mut content = notebook(3);
    let mut value = content.to_json();
    value["cPages"]["pages"][1]["idx"]["value"] = json!("ba");
    content = Content::from_json(&value);
    let before = shown(&content);
    let (anchor, moving) = (before[0], before[2]);
    edit(
        &mut content,
        PagesEdit::Reorder(moving, PageSlot::After(anchor)),
    );
    let after = shown(&content);
    assert_eq!(
        after,
        [anchor, moving, before[1]],
        "{before:?} -> {after:?}"
    );
}

#[test]
fn a_merge_keeps_the_other_keys_of_an_author_row() {
    let mut value = notebook(2).to_json();
    value["orientation"] = json!("square");
    value["zoomMode"] = json!("fitToPage");
    value["tags"] = json!([{"name": "a", "timestamp": 1, "color": "red"}]);
    value["cPages"]["pages"][0]["idx"]["note"] = json!({"timestamp": "1:9"});
    value["cPages"]["uuids"][0]["since"] = json!(5);
    let ours = Content::from_json(&value);
    let mut theirs = ours.clone();
    edit_pages(
        &mut theirs,
        TABLET,
        PagesEdit::Add(PageId::named("t"), PageSlot::End),
    )
    .unwrap();
    let mut mine = ours.clone();
    edit(
        &mut mine,
        PagesEdit::Add(PageId::named("m"), PageSlot::Start),
    );
    let merged =
        merge_content(Some(&ours), Edited::new(&mine, 2), Edited::new(&theirs, 3)).unwrap();
    let written = merged.content.to_json();
    assert_eq!(written["orientation"], json!("square"));
    assert_eq!(written["zoomMode"], json!("fitToPage"));
    assert_eq!(written["tags"][0]["color"], json!("red"));
    let first = written["cPages"]["pages"]
        .as_array()
        .unwrap()
        .iter()
        .find(|page| page["id"] == json!(PageId::named("p0")))
        .unwrap();
    assert_eq!(first["idx"]["note"], json!({"timestamp": "1:9"}));
    assert_eq!(shown(&merged.content).len(), 4);
    let edited = mine.to_json();
    assert_eq!(
        edited["cPages"]["uuids"]
            .as_array()
            .unwrap()
            .iter()
            .filter(|row| row.get("since").is_some())
            .count(),
        1,
        "the editor keeps a row's other keys"
    );
    assert_eq!(
        written["cPages"]["uuids"]
            .as_array()
            .unwrap()
            .iter()
            .filter(|row| row.get("since").is_some())
            .count(),
        1,
        "a merge keeps a row's other keys: {}",
        written["cPages"]["uuids"]
    );
}

#[test]
fn a_page_add_refused_partway_through_its_tied_run_leaves_the_content_as_it_was() {
    let mut content = notebook(3);
    let mut value = content.to_json();
    value["cPages"]["pages"][1]["idx"]["value"] = json!("ba");
    // one counter left: the new page takes it, the page tied with the anchor has none
    value["cPages"]["pages"][2]["idx"]["timestamp"] = json!(format!("1:{}", u64::MAX - 1));
    content = Content::from_json(&value);
    let before = content.to_json();
    let anchor = shown(&content)[0];
    let refused = edit_document_pages(
        document(&mut content),
        OURS,
        PagesEdit::Add(PageId::named("new"), PageSlot::After(anchor)),
    );
    assert_eq!(
        refused,
        Err(DocumentEditError::PageList(
            ContentEditError::CountersUsedUp
        ))
    );
    assert_eq!(content.to_json(), before);
}
