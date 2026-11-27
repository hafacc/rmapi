//! property tests that merging `.content` files converges

use super::tests::{at, document, page, page_list, parse, register};
use super::{idx_between, merge_content, merge_page_lists, parse_stamp};
use crate::entities::PageId;
use crate::files::{Content, PageList};
use proptest::prelude::*;
use proptest::sample::Index;
use serde_json::{Value, json};

/// the tablet at slot 1 and three installs at 2, 3 and 4
const AUTHORS: [(&str, u16); 4] = [
    ("495ba59f-c943-2b5c-b455-3682f6948906", 1),
    ("1a2b3c4d-5e6f-4a7b-8c9d-0e1f2a3b4c5d", 2),
    ("5c3d2e1f-0a9b-4c8d-9e7f-6a5b4c3d2e1f", 3),
    ("9f0e2c1a-5b3d-4e6f-8a7b-0c1d2e3f4a5b", 4),
];

/// one edit to a page list, its targets chosen among the pages the replica shows
#[derive(Debug, Clone)]
enum PageOp {
    Add(Index),
    Delete(Index),
    Template(Index, u8),
    Move(Index, Index),
}

fn page_ops() -> impl Strategy<Value = Vec<PageOp>> {
    prop::collection::vec(
        prop_oneof![
            3 => any::<Index>().prop_map(PageOp::Add),
            1 => any::<Index>().prop_map(PageOp::Delete),
            1 => (any::<Index>(), 0..3u8).prop_map(|(page, name)| PageOp::Template(page, name)),
            1 => (any::<Index>(), any::<Index>()).prop_map(|(page, to)| PageOp::Move(page, to)),
        ],
        0..8,
    )
}

/// a replica's page list as json, edited in place under one author slot
struct Replica {
    page_list: Value,
    slot: u16,
}

impl Replica {
    /// a stamp one past every counter in the list
    fn stamp(&self) -> String {
        let mut highest = 0;
        let text = self.page_list.to_string();
        for part in text.split("\"timestamp\":\"").skip(1) {
            let stamp = part.split('"').next().unwrap_or_default();
            if let Some((_, counter)) = parse_stamp(stamp) {
                highest = highest.max(counter);
            }
        }
        format!("{}:{}", self.slot, highest + 1)
    }

    /// the ids and indexes of the pages shown, in order
    fn shown(&self) -> Vec<(String, String)> {
        let parsed = parse(&self.page_list);
        parsed
            .ordered()
            .map(|page| (page.id.to_string(), page.idx.value.clone()))
            .collect()
    }

    fn page_mut(&mut self, id: &str) -> &mut Value {
        self.page_list["pages"]
            .as_array_mut()
            .unwrap()
            .iter_mut()
            .find(|page| page["id"] == id)
            .unwrap()
    }

    /// an `idx` for a page going to `position` among `shown`
    fn idx_at(shown: &[(String, String)], position: usize) -> Option<String> {
        let left = position
            .checked_sub(1)
            .map(|before| shown[before].1.as_str());
        let right = shown.get(position).map(|(_, idx)| idx.as_str());
        idx_between(left, right)
    }

    fn apply(&mut self, ops: &[PageOp]) {
        for op in ops {
            let shown = self.shown();
            let stamp = self.stamp();
            match op {
                PageOp::Add(at) => {
                    if let Some(idx) = Self::idx_at(&shown, at.index(shown.len() + 1)) {
                        let added = page(&format!("page-{stamp}"), &idx, &stamp);
                        self.page_list["pages"].as_array_mut().unwrap().push(added);
                    }
                }
                PageOp::Delete(which) if !shown.is_empty() => {
                    let id = shown[which.index(shown.len())].0.clone();
                    self.page_mut(&id)["deleted"] = register(&stamp, json!(1));
                }
                PageOp::Template(which, name) if !shown.is_empty() => {
                    let id = shown[which.index(shown.len())].0.clone();
                    self.page_mut(&id)["template"] =
                        register(&stamp, json!(format!("template {name}")));
                }
                PageOp::Move(which, to) if !shown.is_empty() => {
                    let moving = which.index(shown.len());
                    let id = shown[moving].0.clone();
                    let mut others = shown;
                    others.remove(moving);
                    if let Some(idx) = Self::idx_at(&others, to.index(others.len() + 1)) {
                        self.page_mut(&id)["idx"] = register(&stamp, json!(idx));
                    }
                }
                _ => {}
            }
        }
    }
}

fn base_pages() -> Value {
    page_list(
        vec![
            page("p0", "ba", "1:2"),
            page("p1", "bb", "1:2"),
            page("p2", "bc", "1:2"),
        ],
        &AUTHORS,
    )
}

fn merge(first: &PageList, second: &PageList) -> PageList {
    let merged = merge_page_lists(first, second).unwrap();
    assert!(merged.overwritten.is_empty(), "{:?}", merged.overwritten);
    merged.content
}

/// three copies of one page list, of which the second merges the first part way through
fn replicas(histories: &[Vec<PageOp>; 5]) -> [PageList; 3] {
    let [
        first_early,
        second_early,
        first_late,
        second_late,
        third_ops,
    ] = histories;
    let replica = |slot| Replica {
        page_list: base_pages(),
        slot,
    };
    let (mut first, mut second, mut third) = (replica(2), replica(3), replica(4));
    first.apply(first_early);
    second.apply(second_early);
    second.page_list =
        serde_json::to_value(merge(&parse(&second.page_list), &parse(&first.page_list))).unwrap();
    first.apply(first_late);
    second.apply(second_late);
    third.apply(third_ops);
    [first, second, third].map(|replica| parse(&replica.page_list))
}

/// one edit to what a `.content` holds besides its pages
#[derive(Debug, Clone)]
enum FieldOp {
    Zoom(u8),
    Margins(u8),
    Pen(u8),
    Tag(u8, u8),
    Untag(u8),
}

fn field_ops() -> impl Strategy<Value = Vec<FieldOp>> {
    prop::collection::vec(
        prop_oneof![
            (0..4u8).prop_map(FieldOp::Zoom),
            (0..3u8).prop_map(FieldOp::Margins),
            (0..3u8).prop_map(FieldOp::Pen),
            (0..4u8, 1..20u8).prop_map(|(name, stamp)| FieldOp::Tag(name, stamp)),
            (0..4u8).prop_map(FieldOp::Untag),
        ],
        0..6,
    )
}

fn edit_fields(content: &Content, ops: &[FieldOp], page_ops: &[PageOp], slot: u16) -> Content {
    let mut value = content.to_json();
    for op in ops {
        match op {
            FieldOp::Zoom(zoom) => {
                value["zoomMode"] = json!(
                    ["bestFit", "customFit", "fitToHeight", "fitToWidth"][usize::from(*zoom)]
                );
            }
            FieldOp::Margins(margins) => {
                value["margins"] = json!([50, 125, 200][usize::from(*margins)]);
            }
            FieldOp::Pen(pen) => {
                value["extraMetadata"]["LastPen"] = json!(format!("pen {pen}"));
            }
            FieldOp::Tag(name, stamp) => {
                let tags = value["tags"].as_array_mut().unwrap();
                tags.retain(|tag| tag["name"] != format!("tag {name}"));
                tags.push(json!({"name": format!("tag {name}"), "timestamp": stamp}));
            }
            FieldOp::Untag(name) => {
                let tags = value["tags"].as_array_mut().unwrap();
                tags.retain(|tag| tag["name"] != format!("tag {name}"));
            }
        }
    }
    let mut pages = Replica {
        page_list: value["cPages"].clone(),
        slot,
    };
    pages.apply(page_ops);
    value["pageCount"] = json!(pages.shown().len());
    value["cPages"] = pages.page_list;
    Content::from_json(&value)
}

proptest! {
    #![proptest_config(crate::proptest_config(96))]

    #[test]
    fn page_list_merges_converge(
        histories in [page_ops(), page_ops(), page_ops(), page_ops(), page_ops()],
    ) {
        let [one, two, three] = replicas(&histories);
        for (first, second) in [(&one, &two), (&one, &three), (&two, &three)] {
            let merged = merge(first, second);
            prop_assert_eq!(&merge(second, first), &merged);
            prop_assert_eq!(&merge(&merged, &merged), &merged);
            prop_assert_eq!(&merge(&merged, second), &merged);
        }
        let all = merge(&merge(&one, &two), &three);
        prop_assert_eq!(&merge(&one, &merge(&two, &three)), &all);
        prop_assert_eq!(&merge(&merge(&one, &three), &two), &all);

        let ids: Vec<PageId> = all.pages.iter().map(|page| page.id).collect();
        let unique: std::collections::BTreeSet<PageId> = ids.iter().copied().collect();
        prop_assert_eq!(unique.len(), ids.len());
        for replica in [&one, &two, &three] {
            for page in &replica.pages {
                let merged = all.pages.iter().find(|found| found.id == page.id);
                prop_assert!(merged.is_some_and(|merged| page.deleted.is_none() || merged.deleted.is_some()));
            }
        }
    }

    #[test]
    fn content_merges_commute_and_keep_a_lone_change(
        ours_fields in field_ops(),
        theirs_fields in field_ops(),
        ours_pages in page_ops(),
        theirs_pages in page_ops(),
    ) {
        let base = document(&base_pages(), &json!({"tags": [{"name": "tag 0", "timestamp": 0}]}));
        let ours = edit_fields(&base, &ours_fields, &ours_pages, 2);
        let theirs = edit_fields(&base, &theirs_fields, &theirs_pages, 3);
        let merged = merge_content(Some(&base), at(&ours), at(&theirs)).unwrap();
        let swapped = merge_content(Some(&base), at(&theirs), at(&ours)).unwrap();
        prop_assert_eq!(&merged, &swapped);
        for side in [&ours, &theirs] {
            let alone = merge_content(Some(&base), at(side), at(&base)).unwrap();
            prop_assert!(alone.overwritten.is_empty(), "{:?}", alone.overwritten);
            let twice = merge_content(Some(&base), at(side), at(side)).unwrap();
            prop_assert_eq!(&alone, &twice);
            let names = |content: &Content| {
                let mut names: Vec<String> =
                    content.tags().unwrap().names().map(str::to_owned).collect();
                names.sort();
                names
            };
            prop_assert_eq!(names(&alone.content), names(side));
        }
    }

    #[test]
    fn content_merges_of_three_copies_do_not_depend_on_how_they_are_grouped(
        fields in [field_ops(), field_ops(), field_ops()],
        pages in [page_ops(), page_ops(), page_ops()],
    ) {
        let base = document(&base_pages(), &json!({"tags": [{"name": "tag 0", "timestamp": 0}]}));
        let [one, two, three] = [0, 1, 2].map(|copy: u16| {
            let index = usize::from(copy);
            edit_fields(&base, &fields[index], &pages[index], copy + 2)
        });
        let merge = |first: &Content, second: &Content| {
            merge_content(Some(&base), at(first), at(second)).unwrap().content
        };
        let all = merge(&merge(&one, &two), &three);
        prop_assert_eq!(&merge(&one, &merge(&two, &three)), &all);
        prop_assert_eq!(&merge(&merge(&one, &three), &two), &all);
    }
}
