use super::{
    AnyContentMergeError, ContentMergeError, Edited, merge_content, merge_page_lists, merge_three,
};
#[cfg(feature = "client")]
use super::{idx_between, idx_run};
use crate::crdt::AuthorError;
use crate::entities::PageId;
use crate::files::{Content, CrdtStamp, PageList};
#[cfg(feature = "client")]
use proptest::prelude::*;
use serde_json::{Map, Value, json};
use std::error::Error as _;

const TABLET: &str = "495ba59f-c943-2b5c-b455-3682f6948906";
const LOW: &str = "1a2b3c4d-5e6f-4a7b-8c9d-0e1f2a3b4c5d";
const HIGH: &str = "9f0e2c1a-5b3d-4e6f-8a7b-0c1d2e3f4a5b";

/// a replica with no time of its own, so a clash falls back to the text order
pub(super) fn at(content: &Content) -> Edited<'_> {
    Edited {
        content,
        changed_at: 0,
    }
}

pub(super) fn register(stamp: &str, value: Value) -> Value {
    let mut register = Map::new();
    register.insert("timestamp".to_owned(), Value::from(stamp));
    register.insert("value".to_owned(), value);
    Value::Object(register)
}

pub(super) fn page(id: &str, idx: &str, stamp: &str) -> Value {
    json!({
        "id": PageId::named(id),
        "idx": register(stamp, json!(idx)),
        "template": register(stamp, json!("Blank")),
    })
}

pub(super) fn page_list(pages: Vec<Value>, uuids: &[(&str, u16)]) -> Value {
    let uuids: Vec<Value> = uuids
        .iter()
        .map(|(uuid, slot)| json!({"first": uuid, "second": slot}))
        .collect();
    json!({
        "lastOpened": register("1:1", json!("p1")),
        "original": register("0:0", json!(-1)),
        "pages": Value::Array(pages),
        "uuids": uuids,
    })
}

pub(super) fn parse(value: &Value) -> PageList {
    serde_json::from_value(value.clone()).unwrap()
}

/// a notebook's `.content` with these `cPages`, a matching page count and `extra` fields
pub(super) fn document(page_list: &Value, extra: &Value) -> Content {
    let live = page_list["pages"]
        .as_array()
        .unwrap()
        .iter()
        .filter(|page| page.get("deleted").is_none())
        .count();
    let mut value = json!({
        "coverPageNumber": -1,
        "documentMetadata": {},
        "extraMetadata": {"LastPen": "Finelinerv2", "LastTool": "Finelinerv2"},
        "fileType": "notebook",
        "fontName": "",
        "lineHeight": -1,
        "orientation": "portrait",
        "pageCount": live,
        "textAlignment": "justify",
        "textScale": 1,
        "zoomMode": "bestFit",
        "tags": [],
        "cPages": page_list,
    });
    for (key, field) in extra.as_object().unwrap() {
        value[key] = field.clone();
    }
    Content::from_json(&value)
}

fn ids(page_list: &PageList) -> Vec<PageId> {
    page_list.pages.iter().map(|page| page.id).collect()
}

fn shown(page_list: &PageList) -> Vec<PageId> {
    page_list.ordered().map(|page| page.id).collect()
}

fn slots(page_list: PageList) -> Vec<(String, i64)> {
    page_list
        .authors
        .unwrap()
        .into_iter()
        .map(|row| (row.uuid.to_string(), row.author))
        .collect()
}

mod rules;

#[cfg(feature = "client")]
#[test]
fn mints_indexes_in_the_shapes_the_tablet_writes() {
    let cases = [
        (None, None, Some("ba")),
        (Some("ba"), None, Some("bb")),
        (Some("bz"), None, Some("ca")),
        (Some("zz"), None, Some("zzb")),
        (Some("ba"), Some("bb"), Some("bab")),
        (Some("aac"), Some("aacb"), Some("aacab")),
        (Some("aab"), Some("aac"), Some("aabb")),
        (Some("bf"), Some("bfc"), Some("bfb")),
        (None, Some("onba"), Some("ab")),
        (None, Some("aac"), Some("aab")),
        (Some("b"), Some("baa"), Some("ba")),
        (Some("b"), Some("ba"), None),
        (Some("bb"), Some("ba"), None),
        (None, Some("aa"), Some("a")),
        (None, Some("a"), None),
    ];
    for (left, right, expected) in cases {
        assert_eq!(
            idx_between(left, right).as_deref(),
            expected,
            "{left:?} {right:?}"
        );
    }
}

/// the index [`idx_between`] picked when it tried every candidate in turn
#[cfg(feature = "client")]
fn idx_between_by_search(left: Option<&str>, right: Option<&str>) -> Option<String> {
    match (left, right) {
        (None, Some(right)) => (1..=right.len() + 1)
            .map(|count| format!("{}b", "a".repeat(count)))
            .chain((1..right.len()).map(|count| "a".repeat(count)))
            .find(|candidate| candidate.as_str() < right),
        (Some(left), Some(right)) if left < right => {
            let longest = right.len() + 1;
            (0..=longest)
                .map(|count| format!("{left}{}b", "a".repeat(count)))
                .chain((1..=longest).map(|count| format!("{left}{}", "a".repeat(count))))
                .find(|candidate| candidate.as_str() < right)
        }
        _ => idx_between(left, right),
    }
}

#[cfg(feature = "client")]
proptest! {
    /// the index is the one a search of every candidate in turn finds
    #[test]
    fn mints_the_index_a_search_of_every_candidate_finds(
        first in "[`a-c]{0,8}",
        second in "[`a-c]{0,8}",
    ) {
        for (left, right) in [(None, Some(first.as_str())), (Some(first.as_str()), Some(second.as_str()))] {
            prop_assert_eq!(idx_between(left, right), idx_between_by_search(left, right));
        }
    }

    /// an index fits strictly between any two, unless nothing can: `left` then `a`
    #[test]
    fn mints_an_index_between_any_two(first in "[a-z]{1,6}", second in "[a-z]{1,6}") {
        let (left, right) = if first <= second { (first, second) } else { (second, first) };
        let successor = format!("{left}a");
        if let Some(idx) = idx_between(Some(&left), Some(&right)) {
            prop_assert!(left < idx && idx < right, "{left} {idx} {right}");
        } else {
            prop_assert!(left == right || right == successor);
        }
        prop_assert!(idx_between(Some(&right), None).unwrap() > right);
        if let Some(before) = idx_between(None, Some(&left)) {
            prop_assert!(before < left);
        } else {
            prop_assert_eq!(left.as_str(), "a");
        }
    }
}

#[test]
fn unions_pages_and_keeps_each_fields_newer_write() {
    let ours = page_list(
        vec![
            page("p1", "ba", "1:2"),
            json!({"id": PageId::named("p2"), "idx": register("1:2", json!("bb")),
                   "template": register("2:5", json!("Lined")), "modifed": "100"}),
            page("p3", "bc", "2:6"),
        ],
        &[(LOW, 2), (TABLET, 1)],
    );
    let theirs = page_list(
        vec![
            json!({"id": PageId::named("p1"), "idx": register("1:2", json!("ba")),
                   "template": register("1:2", json!("Blank")),
                   "deleted": register("1:7", json!(1))}),
            json!({"id": PageId::named("p2"), "idx": register("1:2", json!("bb")),
                   "template": register("1:6", json!("Grid")), "modifed": "200"}),
            page("p4", "bab", "1:8"),
        ],
        &[(TABLET, 1)],
    );
    let merged = merge_page_lists(&parse(&ours), &parse(&theirs)).unwrap();
    assert_eq!(
        merged,
        merge_page_lists(&parse(&theirs), &parse(&ours)).unwrap()
    );
    assert_eq!(merged.overwritten, Vec::<String>::new());
    let pages = merged.content;
    assert_eq!(ids(&pages), ["p4", "p2", "p3", "p1"]);
    let p2 = &pages.pages[1];
    assert_eq!(p2.template.as_ref().unwrap().value, "Grid");
    assert_eq!(p2.modified.as_deref(), Some("200"));
    assert!(pages.pages[3].deleted.is_some());
    assert_eq!(shown(&pages), ["p4", "p2", "p3"]);
    assert_eq!(slots(pages), [(LOW.to_owned(), 2), (TABLET.to_owned(), 1)]);
}

/// where two pages share an `idx`, the tablet lists first the one whose author's uuid is lower
#[test]
fn orders_pages_that_share_an_idx_by_their_authors_uuid() {
    let pages = page_list(
        vec![
            page("aaaa", "bb", "2:2"),
            page("zzzz", "bb", "1:2"),
            page("mmmm", "ba", "1:2"),
        ],
        &[(HIGH, 2), (LOW, 1)],
    );
    let merged = merge_page_lists(&parse(&pages), &parse(&pages))
        .unwrap()
        .content;
    assert_eq!(ids(&merged), ["mmmm", "zzzz", "aaaa"]);
    let swapped = page_list(
        vec![page("aaaa", "bb", "2:2"), page("zzzz", "bb", "1:2")],
        &[(LOW, 2), (HIGH, 1)],
    );
    let merged = merge_page_lists(&parse(&swapped), &parse(&swapped))
        .unwrap()
        .content;
    assert_eq!(ids(&merged), ["aaaa", "zzzz"]);
    assert_eq!(shown(&merged), ["aaaa", "zzzz"]);
}

#[test]
fn moves_the_higher_uuid_of_a_slot_both_took() {
    let ours = page_list(
        vec![page("p1", "ba", "1:2"), page("ours", "bb", "2:3")],
        &[(HIGH, 2), (TABLET, 1)],
    );
    let theirs = page_list(
        vec![page("p1", "ba", "1:2"), page("theirs", "bb", "2:3")],
        &[(LOW, 2), (TABLET, 1)],
    );
    let merged = merge_page_lists(&parse(&ours), &parse(&theirs)).unwrap();
    assert_eq!(
        merged,
        merge_page_lists(&parse(&theirs), &parse(&ours)).unwrap()
    );
    let pages = merged.content;
    let stamps: Vec<_> = pages
        .pages
        .iter()
        .map(|page| (page.id, page.idx.timestamp))
        .collect();
    let page = PageId::named;
    assert_eq!(
        stamps,
        [
            (page("p1"), CrdtStamp::new(1, 2)),
            (page("theirs"), CrdtStamp::new(2, 3)),
            (page("ours"), CrdtStamp::new(3, 3))
        ]
    );
    assert_eq!(
        slots(pages),
        [
            (HIGH.to_owned(), 3),
            (LOW.to_owned(), 2),
            (TABLET.to_owned(), 1)
        ]
    );

    let moved = page_list(vec![], &[(TABLET, 2)]);
    std::assert_matches!(
        merge_page_lists(&parse(&ours), &parse(&moved)).unwrap_err(),
        ContentMergeError::Authors(AuthorError::Moved { uuid })
            if uuid == crate::files::AuthorUuid::parse(TABLET)
    );
}

#[test]
fn merges_the_rest_three_way_against_the_base() {
    let pages = page_list(vec![page("p1", "ba", "1:2")], &[(TABLET, 1)]);
    let tag = |name: &str, stamp: u64| json!({"name": name, "timestamp": stamp});
    let base = document(
        &pages,
        &json!({"tags": [tag("keep", 1), tag("drop", 1), tag("readd", 1)]}),
    );
    let ours = document(
        &pages,
        &json!({
            "zoomMode": "fitToWidth",
            "extraMetadata": {"LastPen": "Ballpoint", "LastTool": "Finelinerv2"},
            "margins": 50,
            "tags": [tag("keep", 1), tag("readd", 1), tag("ours", 5)],
        }),
    );
    let theirs = document(
        &pages,
        &json!({
            "extraMetadata": {"LastPen": "Finelinerv2", "LastTool": "Eraser"},
            "margins": 200,
            "tags": [tag("keep", 1), tag("drop", 1), tag("readd", 9)],
        }),
    );
    let merged = merge_content(Some(&base), at(&ours), at(&theirs)).unwrap();
    assert_eq!(
        merged,
        merge_content(Some(&base), at(&theirs), at(&ours)).unwrap()
    );
    assert_eq!(merged.overwritten, ["margins"]);
    let document = merged.content.as_document().unwrap();
    assert_eq!(document.zoom(), Some(crate::files::Zoom::FitToWidth));
    assert_eq!(document.margins(), Some(50));
    assert_eq!(document.extra_metadata()["LastPen"], "Ballpoint");
    assert_eq!(document.extra_metadata()["LastTool"], "Eraser");
    assert_eq!(
        document
            .tags()
            .as_ref()
            .unwrap()
            .names()
            .collect::<Vec<_>>(),
        ["keep", "ours", "readd"]
    );

    let no_base = merge_content(None, at(&ours), at(&theirs)).unwrap();
    assert_eq!(
        no_base.content.tags().unwrap().names().collect::<Vec<_>>(),
        ["drop", "keep", "ours", "readd"]
    );
    assert!(
        no_base
            .overwritten
            .contains(&"extraMetadata/LastPen".to_owned())
    );
}

#[test]
fn counts_the_merged_pages() {
    let base_pages = page_list(vec![page("p1", "ba", "1:2")], &[(TABLET, 1)]);
    let ours = page_list(
        vec![page("p1", "ba", "1:2"), page("p2", "bb", "1:3")],
        &[(TABLET, 1)],
    );
    let theirs = page_list(
        vec![page("p1", "ba", "1:2"), page("p3", "bab", "1:3")],
        &[(TABLET, 1)],
    );
    let base = document(&base_pages, &json!({}));
    let (ours, theirs) = (document(&ours, &json!({})), document(&theirs, &json!({})));
    let merged = merge_content(Some(&base), at(&ours), at(&theirs)).unwrap();
    assert!(merged.overwritten.is_empty(), "{:?}", merged.overwritten);
    let merged = merged.content;
    let document = merged.as_document().unwrap();
    assert_eq!(document.page_count(), 3);
    assert_eq!(
        document.page_order().collect::<Vec<_>>(),
        ["p1", "p3", "p2"]
    );

    let mut stale = ours;
    if let Content::Document(content) = &mut stale {
        content.fields_mut().page_count = 7;
    }
    let merged = merge_content(Some(&base), at(&stale), at(&theirs)).unwrap();
    assert_eq!(merged.content.as_document().unwrap().page_count(), 7);
}

#[test]
fn merges_a_folders_tags_and_refuses_different_kinds() {
    let folder = |tags: Value| -> Content { Content::from_json(&json!({"tags": tags})) };
    let base = folder(json!(["a", "b"]));
    let merged = merge_content(
        Some(&base),
        at(&folder(json!(["a"]))),
        at(&folder(json!(["a", "b", "c"]))),
    )
    .unwrap();
    assert_eq!(
        merged.content.tags().unwrap().names().collect::<Vec<_>>(),
        ["a", "c"]
    );
    let mixed = merge_content(
        None,
        at(&folder(json!(["a"]))),
        at(&folder(json!([{"name": "b", "timestamp": 2}]))),
    )
    .unwrap();
    assert_eq!(
        mixed.content.tags().unwrap().names().collect::<Vec<_>>(),
        ["a", "b"]
    );
    let pages = page_list(vec![], &[]);
    std::assert_matches!(
        merge_content(
            None,
            at(&folder(json!([]))),
            at(&document(&pages, &json!({})))
        )
        .unwrap_err(),
        AnyContentMergeError::Kinds
    );
}

#[test]
fn every_error_renders_its_message() {
    let json = serde_json::from_str::<Value>("{").unwrap_err();
    assert_eq!(
        AnyContentMergeError::Kinds.to_string(),
        "the two sides are different kinds of item"
    );
    let cases = [
        (
            ContentMergeError::Unreadable(crate::Cause::of(json)),
            "the merge is not a .content this crate reads".to_owned(),
        ),
        (
            ContentMergeError::Authors(AuthorError::Full),
            "the cPages author tables cannot be combined".to_owned(),
        ),
    ];
    for (error, text) in cases {
        assert_eq!(error.to_string(), text);
    }
    let unreadable = ContentMergeError::Unreadable(crate::Cause::of(
        serde_json::from_str::<Value>("{").unwrap_err(),
    ));
    assert!(
        unreadable
            .source()
            .is_some_and(|source| source.downcast_ref::<crate::JsonError>().is_some())
    );
}

#[test]
fn a_clash_keeps_the_side_changed_later() {
    let with_margins =
        |margins: i64| -> Content { Content::from_json(&json!({"tags": [], "margins": margins})) };
    let base = with_margins(100);
    let (narrow, wide) = (with_margins(50), with_margins(200));
    let later_wide = merge_content(
        Some(&base),
        Edited {
            content: &narrow,
            changed_at: 1,
        },
        Edited {
            content: &wide,
            changed_at: 2,
        },
    )
    .unwrap();
    let later_narrow = merge_content(
        Some(&base),
        Edited {
            content: &narrow,
            changed_at: 2,
        },
        Edited {
            content: &wide,
            changed_at: 1,
        },
    )
    .unwrap();
    assert_eq!(later_wide.content, wide);
    assert_eq!(later_narrow.content, narrow);
    assert_eq!(later_wide.overwritten, ["margins"]);
}

#[test]
fn a_page_list_gives_up_a_slot_the_settled_copy_gave_to_another_install() {
    // whichever uuid sorts higher, the settled copy keeps its stamps
    for (settled_uuid, late_uuid) in [(HIGH, LOW), (LOW, HIGH)] {
        let settled = document(
            &page_list(
                vec![page("p1", "ba", "1:2"), page("p2", "bb", "7:3")],
                &[(TABLET, 1), (settled_uuid, 7)],
            ),
            &json!({}),
        );
        let late = document(
            &page_list(
                vec![page("p1", "ba", "1:2"), page("p3", "bb", "7:3")],
                &[(TABLET, 1), (late_uuid, 7)],
            ),
            &json!({}),
        );
        let late = super::yielded_content(&late, &settled).unwrap();
        let moved = slots(late.as_document().unwrap().page_list().cloned().unwrap());
        let (_, fresh) = moved
            .iter()
            .find(|(uuid, _)| uuid == late_uuid)
            .cloned()
            .unwrap();
        assert!(fresh != 7 && fresh != 1, "{fresh}");

        let merged = merge_content(None, at(&late), at(&settled))
            .unwrap()
            .content;
        let merged = merged.as_document().unwrap().page_list().cloned().unwrap();
        let stamp = |id: &str| {
            let page = merged.pages.iter().find(|page| page.id == id);
            serde_json::to_value(page.unwrap()).unwrap()["idx"]["timestamp"].clone()
        };
        assert_eq!(stamp("p2"), "7:3");
        assert_eq!(stamp("p3"), format!("{fresh}:3"));
        let table = slots(merged);
        assert!(table.contains(&(settled_uuid.to_owned(), 7)));
        assert!(table.contains(&(late_uuid.to_owned(), fresh)));
        assert!(
            super::yielded_content(&late, &settled).is_none(),
            "once is enough"
        );
    }
}

#[test]
fn an_author_spelled_in_two_cases_merges_the_same_either_way() {
    let upper = page_list(
        vec![page("p1", "ba", "1:2")],
        &[("9F0E2C1A-5B3D-4E6F-8A7B-0C1D2E3F4A5B", 1)],
    );
    let lower = page_list(
        vec![page("p1", "ba", "1:2")],
        &[("9f0e2c1a-5b3d-4e6f-8a7b-0c1d2e3f4a5b", 1)],
    );
    assert_eq!(
        merge_page_lists(&parse(&upper), &parse(&lower)).unwrap(),
        merge_page_lists(&parse(&lower), &parse(&upper)).unwrap()
    );
}

/// tags both sides hold alike keep the file's order and its repeats
#[test]
fn leaves_tags_both_sides_hold_alike_as_they_are() {
    let pages = page_list(vec![page("p1", "ba", "1:2")], &[(TABLET, 1)]);
    let tag = |name: &str, stamp: u64| json!({"name": name, "timestamp": stamp});
    let tags = json!([tag("late", 9), tag("early", 1), tag("late", 4)]);
    let page_tags = json!([
        {"name": "z", "pageId": PageId::named("p1"), "timestamp": 7},
        {"name": "a", "pageId": PageId::named("p1"), "timestamp": 2},
    ]);
    let content = document(&pages, &json!({"tags": tags, "pageTags": page_tags}));
    let base = document(&pages, &json!({"tags": [tag("gone", 1)]}));
    for base in [None, Some(&base), Some(&content)] {
        let merged = merge_content(base, at(&content), at(&content)).unwrap();
        assert_eq!(merged.content, content);
        assert_eq!(merged.content.to_bytes(), content.to_bytes());
        assert_eq!(
            merged.content.tags().unwrap().names().collect::<Vec<_>>(),
            ["late", "early", "late"]
        );
    }
    // and where only one side changed them since the base
    let (ours, theirs) = (at(&content), at(&base));
    for merged in [
        merge_content(Some(&base), ours, theirs).unwrap(),
        merge_content(Some(&base), theirs, ours).unwrap(),
    ] {
        assert_eq!(merged.content, content);
    }
}

#[test]
fn the_public_merge_moves_our_authors_as_the_library_does() {
    let ours_uuid = "aaaaaaaa-0000-4000-8000-000000000001";
    let theirs_uuid = "aaaaaaaa-0000-4000-8000-000000000002";
    let ours = document(
        &page_list(
            vec![page("p0", "ba", "1:1"), page("p1", "bb", "2:1")],
            &[(ours_uuid, 2)],
        ),
        &json!({}),
    );
    let theirs = document(
        &page_list(
            vec![
                page("p0", "ba", "1:1"),
                page("p1", "bb", "3:1"),
                page("p2", "bc", "2:1"),
            ],
            &[(theirs_uuid, 2), (ours_uuid, 3)],
        ),
        &json!({}),
    );
    let merged = merge_three(None, Edited::new(&ours, 2), Edited::new(&theirs, 1)).unwrap();
    let page_list = merged
        .content
        .as_document()
        .unwrap()
        .page_list()
        .cloned()
        .unwrap();
    assert_eq!(page_list.pages.len(), 3);
    assert!(slots(page_list.clone()).contains(&(ours_uuid.to_owned(), 3)));

    let ours_list = ours.as_document().unwrap().page_list().unwrap();
    let theirs_list = theirs.as_document().unwrap().page_list().unwrap();
    let mut merged = ours_list.clone();
    merged.merge(theirs_list).unwrap();
    assert_eq!(merged, page_list);
}

/// the `pages` list and the keys beside it, merged as one, of a document without `cPages`
#[test]
fn both_sides_changing_the_pages_list_take_the_later_side_s_keys_whole() {
    let legacy = |pages: &[&str], map: &[i64], count: usize, original: Option<usize>| {
        let ids: Vec<PageId> = pages.iter().map(|name| PageId::named(name)).collect();
        let mut value = json!({
            "coverPageNumber": -1,
            "documentMetadata": {},
            "extraMetadata": {},
            "fileType": "epub",
            "fontName": "",
            "lineHeight": -1,
            "orientation": "portrait",
            "pageCount": count,
            "pages": ids,
            "redirectionPageMap": map,
            "textAlignment": "justify",
            "textScale": 1,
        });
        if let Some(original) = original {
            value["originalPageCount"] = json!(original);
        }
        Content::from_json(&value)
    };
    let base = legacy(&["a"], &[0], 1, Some(1));
    // ours only adds a page, so `originalPageCount` is as the base has it
    let ours = legacy(&["a", "o"], &[0, -1], 2, Some(1));
    let theirs = legacy(&["t0", "t1", "t2"], &[0, 1, 2], 3, Some(3));
    let merged =
        merge_content(Some(&base), Edited::new(&ours, 1), Edited::new(&theirs, 2)).unwrap();
    assert_eq!(merged.content.to_json(), theirs.to_json());
    assert_eq!(merged.overwritten, ["pages"]);

    let merged =
        merge_content(Some(&base), Edited::new(&ours, 3), Edited::new(&theirs, 2)).unwrap();
    assert_eq!(
        merged.content.to_json(),
        ours.to_json(),
        "a key only the earlier side changed comes from the later side too"
    );
}

#[test]
fn merges_against_a_base_whose_fields_are_null() {
    let pages = page_list(vec![page("p1", "ba", "1:2")], &[(TABLET, 1)]);
    let base = document(&pages, &json!({"lineHeight": null, "margins": null}));
    let ours = document(&pages, &json!({"lineHeight": null, "margins": 50}));
    let theirs = document(&pages, &json!({"lineHeight": 150, "margins": null}));
    let merged = merge_content(Some(&base), at(&ours), at(&theirs)).unwrap();
    assert_eq!(merged.overwritten, Vec::<String>::new());
    let document = merged.content.as_document().unwrap();
    assert_eq!(document.margins(), Some(50));
    assert_eq!(document.line_height(), Some(150));
}

#[cfg(feature = "client")]
proptest! {
    /// a run fits in order between its neighbors wherever placing one after another does
    #[test]
    fn mints_a_run_in_order_wherever_one_at_a_time_fits(
        first in "[a-c]{1,6}",
        second in "[a-c]{1,6}",
        count in 1usize..40,
    ) {
        let (low, high) = if first <= second { (first, second) } else { (second, first) };
        let (low, high) = (low.as_str(), high.as_str());
        for (left, right) in [(None, Some(low)), (Some(low), Some(high)), (Some(low), None)] {
            let mut previous = left.map(str::to_owned);
            let one_at_a_time = (0..count).all(|_| {
                previous = idx_between(previous.as_deref(), right);
                previous.is_some()
            });
            let run = idx_run(left, right, count);
            prop_assert!(run.is_some() || !one_at_a_time, "{left:?} {right:?}");
            let Some(run) = run else { continue };
            prop_assert_eq!(run.len(), count);
            prop_assert!(run.is_sorted_by(|before, after| before < after), "{run:?}");
            prop_assert!(left.is_none_or(|left| left < run[0].as_str()), "{left:?} {run:?}");
            prop_assert!(right.is_none_or(|right| run[count - 1].as_str() < right), "{run:?}");
        }
    }
}

#[cfg(feature = "client")]
#[test]
fn a_long_run_before_a_page_stays_short() {
    for (left, right) in [(None, "ba"), (Some("ba"), "bb"), (Some("b"), "baaab")] {
        let run = idx_run(left, Some(right), 2000).unwrap();
        let longest = run.iter().map(String::len).max().unwrap();
        assert!(longest <= right.len() + 5, "{right}: {longest}");
    }
}
