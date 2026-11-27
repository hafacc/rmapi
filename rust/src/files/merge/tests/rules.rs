//! tests named for the `.content` merge rules of docs/crdt.md §5.2

use super::{at, document, page, page_list, parse, register};
use crate::entities::PageId;
use crate::files::Content;
use crate::files::merge::{Edited, merge_content, merge_page_lists};
use serde_json::{Value, json};

const TABLET: &str = "495ba59f-c943-2b5c-b455-3682f6948906";
const LOW: &str = "1a2b3c4d-5e6f-4a7b-8c9d-0e1f2a3b4c5d";
const HIGH: &str = "9f0e2c1a-5b3d-4e6f-8a7b-0c1d2e3f4a5b";

fn tag(name: &str, stamp: u64) -> Value {
    json!({"name": name, "timestamp": stamp})
}

/// a notebook with one page and these tags
fn tagged(tags: &[Value]) -> Content {
    let pages = page_list(vec![page("p1", "ba", "1:2")], &[(TABLET, 1)]);
    document(&pages, &json!({"tags": tags}))
}

/// the name and add stamp of each tag, in the order the file lists them
fn tags(content: &Content) -> Vec<(String, String)> {
    let value = content.to_json();
    let listed = value["tags"].as_array().unwrap();
    listed
        .iter()
        .map(|tag| {
            (
                tag["name"].as_str().unwrap().to_owned(),
                tag["timestamp"]
                    .to_string()
                    .trim_end_matches(".0")
                    .to_owned(),
            )
        })
        .collect()
}

fn named(name: &str, stamp: &str) -> (String, String) {
    (name.to_owned(), stamp.to_owned())
}

#[test]
fn an_add_and_a_concurrent_removal_of_the_same_tag_keep_the_tag() {
    let base = tagged(&[tag("kept", 1), tag("read", 1)]);
    let removed = tagged(&[tag("kept", 1)]);
    let added_again = tagged(&[tag("kept", 1), tag("read", 9)]);

    let merged = merge_content(Some(&base), at(&removed), at(&added_again)).unwrap();
    assert_eq!(
        merged,
        merge_content(Some(&base), at(&added_again), at(&removed)).unwrap()
    );
    assert_eq!(
        tags(&merged.content),
        [named("kept", "1"), named("read", "9")],
        "the tag one side removed and the other added again is kept, with the add's stamp"
    );

    // a removal against a side that left the tag alone is a removal
    let untouched = merge_content(Some(&base), at(&removed), at(&base)).unwrap();
    assert_eq!(tags(&untouched.content), [named("kept", "1")]);

    // and a tag one side added that the base never had is kept, whatever the other removed
    let added = tagged(&[tag("kept", 1), tag("read", 1), tag("new", 5)]);
    let merged = merge_content(Some(&base), at(&removed), at(&added)).unwrap();
    assert_eq!(
        tags(&merged.content),
        [named("kept", "1"), named("new", "5")]
    );
}

#[test]
fn tags_both_sides_changed_are_written_by_stamp() {
    let base = tagged(&[tag("first", 1)]);
    let ours = tagged(&[tag("first", 1), tag("ours late", 9), tag("ours early", 3)]);
    let theirs = tagged(&[tag("theirs", 5), tag("first", 1)]);

    let merged = merge_content(Some(&base), at(&ours), at(&theirs)).unwrap();
    assert_eq!(
        merged,
        merge_content(Some(&base), at(&theirs), at(&ours)).unwrap()
    );
    assert_eq!(
        tags(&merged.content),
        [
            named("first", "1"),
            named("ours early", "3"),
            named("theirs", "5"),
            named("ours late", "9"),
        ]
    );
}

#[test]
fn a_field_both_sides_changed_at_the_same_time_is_chosen_by_the_values_text() {
    let with_margins = |margins: i64| tagged_with(&json!({"margins": margins}));
    let base = with_margins(100);
    let (narrow, wide) = (with_margins(50), with_margins(200));
    for time in [0, 7] {
        let edited = |content| Edited {
            content,
            changed_at: time,
        };
        let merged = merge_content(Some(&base), edited(&narrow), edited(&wide)).unwrap();
        let swapped = merge_content(Some(&base), edited(&wide), edited(&narrow)).unwrap();
        assert_eq!(merged, swapped, "the choice does not depend on the side");
        assert_eq!(merged.overwritten, ["margins"]);
        assert_eq!(
            merged.content.as_document().unwrap().margins(),
            Some(50),
            "\"50\" sorts after \"200\" as text"
        );
    }

    // a side one millisecond later wins whatever the text says
    let later = merge_content(
        Some(&base),
        Edited {
            content: &narrow,
            changed_at: 7,
        },
        Edited {
            content: &wide,
            changed_at: 8,
        },
    )
    .unwrap();
    assert_eq!(later.content.as_document().unwrap().margins(), Some(200));
}

fn tagged_with(extra: &Value) -> Content {
    let pages = page_list(vec![page("p1", "ba", "1:2")], &[(TABLET, 1)]);
    document(&pages, extra)
}

#[test]
fn pages_not_deleted_come_first_and_a_shared_idx_and_author_falls_back_to_the_page_uuid() {
    let deleted = |id: &str, idx: &str| {
        json!({
            "id": PageId::named(id),
            "idx": register("1:2", json!(idx)),
            "template": register("1:2", json!("Blank")),
            "deleted": register("1:9", json!(1)),
        })
    };
    let ours = page_list(
        vec![
            deleted("gone first", "aa"),
            page("twin b", "bb", "1:3"),
            page("last", "bc", "1:2"),
        ],
        &[(TABLET, 1)],
    );
    let theirs = page_list(
        vec![page("twin a", "bb", "1:3"), deleted("gone last", "zz")],
        &[(TABLET, 1)],
    );
    let merged = merge_page_lists(&parse(&ours), &parse(&theirs)).unwrap();
    assert_eq!(
        merged,
        merge_page_lists(&parse(&theirs), &parse(&ours)).unwrap()
    );
    let listed: Vec<PageId> = merged.content.pages.iter().map(|page| page.id).collect();
    let mut twins = [PageId::named("twin a"), PageId::named("twin b")];
    twins.sort();
    assert_eq!(
        listed,
        [
            twins[0],
            twins[1],
            PageId::named("last"),
            PageId::named("gone first"),
            PageId::named("gone last"),
        ],
        "the two that share an idx and an author go by their own uuid, and the deleted go last"
    );
}

#[test]
fn a_pages_bare_modified_time_keeps_the_later_of_the_two() {
    let timed = |modified: &str| {
        let mut listed = page("p1", "ba", "1:2");
        listed["modifed"] = json!(modified);
        page_list(vec![listed], &[(TABLET, 1)])
    };
    let (early, late) = (parse(&timed("100")), parse(&timed("1700000000000")));
    for (first, second) in [(&early, &late), (&late, &early)] {
        let merged = merge_page_lists(first, second).unwrap().content;
        assert_eq!(merged.pages[0].modified.as_deref(), Some("1700000000000"));
    }
    let untimed = parse(&page_list(vec![page("p1", "ba", "1:2")], &[(TABLET, 1)]));
    let merged = merge_page_lists(&untimed, &early).unwrap().content;
    assert_eq!(merged.pages[0].modified.as_deref(), Some("100"));
}

#[test]
fn the_merged_author_table_is_written_by_slot_highest_first() {
    let ours = page_list(
        vec![page("p1", "ba", "1:2"), page("ours", "bb", "5:3")],
        &[(TABLET, 1), (LOW, 5)],
    );
    let theirs = page_list(
        vec![page("p1", "ba", "1:2"), page("theirs", "bc", "3:3")],
        &[(HIGH, 3), (TABLET, 1)],
    );
    let merged = merge_page_lists(&parse(&ours), &parse(&theirs)).unwrap();
    assert_eq!(
        merged,
        merge_page_lists(&parse(&theirs), &parse(&ours)).unwrap()
    );
    let table: Vec<(String, i64)> = merged
        .content
        .authors
        .unwrap()
        .into_iter()
        .map(|row| (row.uuid.to_string(), row.author))
        .collect();
    assert_eq!(
        table,
        [
            (LOW.to_owned(), 5),
            (HIGH.to_owned(), 3),
            (TABLET.to_owned(), 1)
        ]
    );
}

/// a tablet writes `"textScale": 1`, `"value": -1` and a tag's `"timestamp": 1700000000000`
#[test]
fn whole_numbers_in_a_content_are_written_back_as_whole_numbers() {
    let content = tagged(&[tag("kept", 1_700_000_000_000)]);
    let written = String::from_utf8(content.to_bytes()).unwrap();
    for kept in [
        r#""timestamp":1700000000000}"#,
        r#""textScale":1,"#,
        r#""original":{"timestamp":"0:0","value":-1}"#,
    ] {
        assert!(written.contains(kept), "{kept} is not in {written}");
    }
}
