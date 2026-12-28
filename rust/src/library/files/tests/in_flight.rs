//! edits undone while the sync that carries them waits for its root write

use super::insert_notebook;
use super::pages::{layer, scene as page_of, seed, strokes};
use crate::entities::{InstallId, ItemId, ItemKind, PageId, Parent};
use crate::fake::{FakeCloud, TestEnv, Unreachable, id};
use crate::files::edit::PageSlot;
use crate::files::page::blocks::BlocksPage;
use crate::files::{Content, ContentField, Metadata, PagePosition, Tags};
use crate::library::Handles as _;
use crate::library::tests::{reopen, save_now, saved_by, synced, this_install};
use crate::library::{Library, LibraryOptions, SyncOptions};
use crate::platform::{MemoryStore, SavedState};
use crate::test_support::{block_on, stroke};
use futures_util::future::{Either, select};
use serde_json::json;
use std::pin::pin;

/// a library over a store that outlives it
type Lasting<'store> = Library<TestEnv<&'store MemoryStore<Unreachable>>>;

/// what becomes of the write
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Fate {
    /// its answer arrives
    Answered,
    /// it lands and its answer is lost
    AnswerLost,
    /// it lands and the process dies with the undo saved
    DiedAfterUndo,
    /// it lands and the process dies, and the undo is made after the restart
    DiedBeforeUndo,
    /// as [`DiedBeforeUndo`](Self::DiedBeforeUndo), and the process dies again before a sync
    DiedTwice,
}

const FATES: [Fate; 5] = [
    Fate::Answered,
    Fate::AnswerLost,
    Fate::DiedAfterUndo,
    Fate::DiedBeforeUndo,
    Fate::DiedTwice,
];

/// when another device changes the item too
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Other {
    Never,
    /// before the sync reads the account, which merges the change in
    BeforeSync,
    /// after the write landed
    AfterWrite,
    Both,
}

const OTHERS: [Other; 4] = [
    Other::Never,
    Other::BeforeSync,
    Other::AfterWrite,
    Other::Both,
];

fn opened<'store>(
    cloud: &FakeCloud,
    blobs: &'store MemoryStore<Unreachable>,
    saved: &SavedState,
    install: InstallId,
) -> Lasting<'store> {
    reopen(cloud, blobs, saved, &LibraryOptions::default(), install)
}

/// make `edit`, and `undo` while the root write that carries it waits, for each fate of the
/// write and with and without another device's change to `item`'s `.content`, and assert that
/// `shown` gives `expected` of the library and of another one of the account
#[expect(clippy::needless_pass_by_value, reason = "reads better at each call")]
fn undoes(
    item: ItemId,
    insert: impl Fn(&FakeCloud),
    edit: impl AsyncFn(&Lasting<'_>),
    undo: impl AsyncFn(&Lasting<'_>),
    shown: impl AsyncFn(&Lasting<'_>) -> String,
    expected: &str,
) {
    block_on(async {
        for fate in FATES {
            for other in OTHERS {
                let case = format!("{fate:?}, another device {other:?}");
                let cloud = FakeCloud::default();
                insert(&cloud);
                let change = |key: &str| {
                    cloud.edit_content(item.text().as_str(), |content| content[key] = json!(7));
                };
                let blobs = MemoryStore::new();
                let mut library = opened(&cloud, &blobs, &SavedState::default(), this_install());
                synced(&library).await;
                edit(&library).await;
                save_now(&library);
                if matches!(other, Other::BeforeSync | Other::Both) {
                    change("before");
                }

                cloud.hold_root_answer();
                if fate == Fate::AnswerLost {
                    cloud.lose_root_write_answers(1);
                }
                let options = SyncOptions::default();
                let died = {
                    let sync = pin!(library.sync(&options));
                    let waits = pin!(cloud.root_write_waits());
                    let Either::Right(((), sync)) = select(sync, waits).await else {
                        panic!("{case}: the sync ended with no root write");
                    };
                    if matches!(other, Other::AfterWrite | Other::Both) {
                        change("after");
                    }
                    if !matches!(fate, Fate::DiedBeforeUndo | Fate::DiedTwice) {
                        undo(&library).await;
                        save_now(&library);
                    }
                    cloud.answer_root_write();
                    match fate {
                        Fate::Answered => {
                            sync.await.unwrap();
                            false
                        }
                        Fate::AnswerLost => {
                            assert!(sync.await.is_err(), "{case}");
                            false
                        }
                        Fate::DiedAfterUndo | Fate::DiedBeforeUndo | Fate::DiedTwice => true,
                    }
                };
                if died {
                    let saved = saved_by(&library);
                    library = opened(&cloud, &blobs, &saved, this_install());
                }
                if matches!(fate, Fate::DiedBeforeUndo | Fate::DiedTwice) {
                    undo(&library).await;
                    save_now(&library);
                }
                if fate == Fate::DiedTwice {
                    let saved = saved_by(&library);
                    library = opened(&cloud, &blobs, &saved, this_install());
                }
                assert_eq!(shown(&library).await, expected, "{case}, before the next");

                synced(&library).await;
                synced(&library).await;
                assert_eq!(shown(&library).await, expected, "{case}");
                assert_eq!(library.unsent(), 0, "{case}");
                assert_eq!(library.conflicts().len(), 0, "{case}");
                let strangers = MemoryStore::new();
                let stranger = opened(
                    &cloud,
                    &strangers,
                    &SavedState::default(),
                    InstallId::named("another one"),
                );
                synced(&stranger).await;
                assert_eq!(shown(&stranger).await, expected, "{case}, on the account");
                let content = crate::library::tests::account_json(&cloud, &item);
                for (key, changed) in [
                    ("before", matches!(other, Other::BeforeSync | Other::Both)),
                    ("after", matches!(other, Other::AfterWrite | Other::Both)),
                ] {
                    assert_eq!(content.get(key).is_some(), changed, "{case}: {key}");
                }
                let writes = cloud.traffic().root_writes;
                synced(&library).await;
                assert_eq!(cloud.traffic().root_writes, writes, "{case}: an idle sync");
            }
        }
    });
}

fn notes() -> ItemId {
    id("notes")
}

fn page(name: &str) -> PageId {
    PageId::named(name)
}

fn insert_notes(cloud: &FakeCloud) {
    insert_notebook(cloud, "notes", &[("p0", None), ("p1", None), ("p2", None)]);
}

/// an epub laid out by no tablet, whose `.content` lists its pages in `pages`
fn insert_book(cloud: &FakeCloud) {
    insert_notes(cloud);
    cloud.edit_content(notes().text().as_str(), |content| {
        content.as_object_mut().unwrap().remove("cPages");
        content["pages"] = json!([page("p0"), page("p1"), page("p2")]);
        content["pageCount"] = json!(3);
    });
}

async fn content(library: &Lasting<'_>, item: ItemId) -> Content {
    library.content(item).await.unwrap().unwrap().into_owned()
}

async fn tags(library: &Lasting<'_>, item: ItemId) -> String {
    let content = content(library, item).await;
    let mut names: Vec<&str> = content.tags().into_iter().flat_map(Tags::names).collect();
    names.sort_unstable();
    names.join(",")
}

async fn page_tags(library: &Lasting<'_>) -> String {
    let content = content(library, notes()).await;
    let document = content.as_document().unwrap();
    let tags = document.fields().page_tags.iter().flatten();
    tags.map(|tag| tag.name.as_str())
        .collect::<Vec<_>>()
        .join(",")
}

/// the names of the pages in order, with `?` for one made here
async fn order(library: &Lasting<'_>) -> String {
    let pages = library.page_order(notes()).await.unwrap();
    let named = |listed: PageId| {
        ["p0", "p1", "p2"]
            .into_iter()
            .find(|name| page(name) == listed)
            .unwrap_or("?")
    };
    pages.into_iter().map(named).collect::<Vec<_>>().join(",")
}

async fn font(library: &Lasting<'_>) -> String {
    let content = content(library, notes()).await;
    content.as_document().unwrap().font_name().to_owned()
}

/// the page this device made
async fn made(library: &Lasting<'_>) -> PageId {
    let pages = library.page_order(notes()).await.unwrap();
    *pages
        .iter()
        .find(|listed| ["p0", "p1", "p2"].iter().all(|name| page(name) != **listed))
        .unwrap()
}

#[test]
fn a_tag_of_a_document() {
    let add = async |library: &Lasting<'_>| drop(library.add_tag(notes(), "a").await.unwrap());
    let remove =
        async |library: &Lasting<'_>| drop(library.remove_tag(notes(), "a").await.unwrap());
    let shown = async |library: &Lasting<'_>| tags(library, notes()).await;
    undoes(notes(), insert_notes, add, remove, shown, "");

    let swap = async |library: &Lasting<'_>| {
        library.remove_tag(notes(), "a").await.unwrap();
        library.add_tag(notes(), "b").await.unwrap();
    };
    undoes(notes(), insert_notes, add, swap, shown, "b");

    let tagged = |cloud: &FakeCloud| {
        insert_notes(cloud);
        cloud.edit_content(notes().text().as_str(), |content| {
            content["tags"] = json!([{"name": "a", "timestamp": 1}]);
        });
    };
    undoes(notes(), tagged, remove, add, shown, "a");
}

#[test]
fn a_tag_of_a_folder() {
    let shelf = id("shelf");
    let insert = |cloud: &FakeCloud| {
        cloud.insert_item(shelf.text().as_str(), "shelf", Parent::Root);
    };
    undoes(
        shelf,
        insert,
        async |library: &Lasting<'_>| drop(library.add_tag(shelf, "a").await.unwrap()),
        async |library: &Lasting<'_>| drop(library.remove_tag(shelf, "a").await.unwrap()),
        async |library: &Lasting<'_>| tags(library, shelf).await,
        "",
    );
}

#[test]
fn a_tag_of_a_page() {
    undoes(
        notes(),
        insert_notes,
        async |library: &Lasting<'_>| {
            library
                .add_page_tag(notes(), page("p1"), "a")
                .await
                .unwrap();
        },
        async |library: &Lasting<'_>| {
            library
                .remove_page_tag(notes(), page("p1"), "a")
                .await
                .unwrap();
        },
        async |library: &Lasting<'_>| page_tags(library).await,
        "",
    );
}

#[test]
fn a_setting_set_back() {
    let set = async |library: &Lasting<'_>, name: &str| {
        library
            .set_content_field(notes(), &ContentField::FontName(name))
            .await
            .unwrap();
    };
    let insert = |cloud: &FakeCloud| {
        insert_notes(cloud);
        cloud.edit_content(notes().text().as_str(), |content| {
            content["fontName"] = json!("A");
        });
    };
    undoes(
        notes(),
        insert,
        async |library: &Lasting<'_>| set(library, "B").await,
        async |library: &Lasting<'_>| set(library, "A").await,
        async |library: &Lasting<'_>| font(library).await,
        "A",
    );
}

#[test]
fn a_page_added_moved_or_copied() {
    for insert in [insert_notes, insert_book] {
        let shown = async |library: &Lasting<'_>| order(library).await;
        undoes(
            notes(),
            insert,
            async |library: &Lasting<'_>| {
                library
                    .add_page_shown(notes(), PageSlot::After(page("p0")))
                    .await
                    .unwrap();
            },
            async |library: &Lasting<'_>| {
                let made = made(library).await;
                library.delete_page(notes(), made).await.unwrap();
            },
            shown,
            "p0,p1,p2",
        );
        undoes(
            notes(),
            insert,
            async |library: &Lasting<'_>| {
                library
                    .move_page(notes(), page("p0"), PageSlot::End)
                    .await
                    .unwrap();
            },
            async |library: &Lasting<'_>| {
                library
                    .move_page(notes(), page("p0"), PageSlot::Start)
                    .await
                    .unwrap();
            },
            shown,
            "p0,p1,p2",
        );
    }
    undoes(
        notes(),
        insert_notes,
        async |library: &Lasting<'_>| {
            let document = library.document(notes()).unwrap();
            let first = document.pages().await.unwrap().next().unwrap();
            drop(
                document
                    .copy_pages([first], PagePosition::End)
                    .await
                    .unwrap(),
            );
        },
        async |library: &Lasting<'_>| {
            let made = made(library).await;
            library.delete_page(notes(), made).await.unwrap();
        },
        async |library: &Lasting<'_>| order(library).await,
        "p0,p1,p2",
    );
}

async fn drawing(library: &Lasting<'_>) -> BlocksPage {
    let shown = library.page(notes(), page("p0")).await.unwrap();
    shown.unwrap().to_blocks()
}

#[test]
fn a_stroke_erased() {
    let drawn = seed();
    let insert = |cloud: &FakeCloud| {
        insert_notebook(cloud, "notes", &[("p0", Some(drawn.clone()))]);
    };
    let strokes_before = strokes(&page_of(&drawn));
    undoes(
        notes(),
        insert,
        async |library: &Lasting<'_>| {
            library
                .add_stroke(&notes(), page("p0"), layer(&drawn), None, stroke(5.0))
                .await
                .unwrap();
        },
        async |library: &Lasting<'_>| {
            let shown = drawing(library).await;
            let added = strokes(&shown)
                .into_iter()
                .find(|stroke| !strokes_before.contains(stroke))
                .unwrap();
            library
                .erase_item(&notes(), page("p0"), layer(&drawn), added)
                .await
                .unwrap();
        },
        async |library: &Lasting<'_>| {
            let shown = drawing(library).await;
            format!("{}", strokes(&shown) == strokes_before)
        },
        "true",
    );
}

#[test]
fn a_field_of_a_template_set_back() {
    let grid = id("grid");
    let insert = |cloud: &FakeCloud| {
        let metadata = Metadata::new_item_at("grid", Parent::Root, ItemKind::Template, 1);
        cloud.insert_raw(grid.text().as_str(), &metadata);
    };
    let set = async |library: &Lasting<'_>, author: &str| {
        let template = library.template(grid).unwrap();
        let mut definition = template.definition().await.unwrap();
        template
            .put_definition(definition.set_author(author))
            .await
            .unwrap();
    };
    undoes(
        grid,
        insert,
        async |library: &Lasting<'_>| set(library, "me").await,
        async |library: &Lasting<'_>| set(library, "").await,
        async |library: &Lasting<'_>| {
            let template = library.template(grid).unwrap();
            template.definition().await.unwrap().author().to_owned()
        },
        "",
    );
}

#[test]
fn an_item_edit() {
    let insert = |cloud: &FakeCloud| {
        insert_notes(cloud);
        cloud.insert_item(id("shelf").text().as_str(), "shelf", Parent::Root);
    };
    undoes(
        notes(),
        insert,
        async |library: &Lasting<'_>| {
            library.rename(notes(), "other").unwrap();
            library
                .move_to(notes(), Parent::Folder(id("shelf")))
                .unwrap();
            library.star(notes(), true).unwrap();
            library.set_last_opened_page(notes(), 2).unwrap();
        },
        async |library: &Lasting<'_>| {
            library.rename(notes(), "notes").unwrap();
            library.move_to(notes(), Parent::Root).unwrap();
            library.star(notes(), false).unwrap();
            library.set_last_opened_page(notes(), 1).unwrap();
        },
        async |library: &Lasting<'_>| {
            let tree = library.tree();
            let item = tree.get(notes()).unwrap();
            format!(
                "{} {:?} {} {:?}",
                item.name.value, item.parent.value, item.starred.value, item.last_opened_page.value
            )
        },
        "notes Root false Some(1)",
    );
}

/// a font set back before a sync merges to the very copy an earlier sync sent, so the edits
/// made while the write waits start from the same anchor as the edits it carries
#[test]
fn edits_made_during_a_write_onto_the_anchor_it_started_from_stay_queued() {
    for count in 1..=3 {
        block_on(async {
            let cloud = FakeCloud::default();
            insert_notes(&cloud);
            let item = notes();
            let text = item.text();
            cloud.edit_content(text.as_str(), |content| content["fontName"] = json!("A"));
            let blobs = MemoryStore::new();
            let library = opened(&cloud, &blobs, &SavedState::default(), this_install());
            synced(&library).await;
            let set = async |name| {
                library
                    .set_content_field(item, &ContentField::FontName(name))
                    .await
                    .unwrap();
            };
            set("X").await;
            cloud.lose_root_write_answers(1);
            let options = SyncOptions::default();
            assert!(library.sync(&options).await.is_err());
            cloud.edit_content(text.as_str(), |content| content["fontName"] = json!("C"));
            set("A").await;
            save_now(&library);

            cloud.hold_root_answer();
            {
                let sync = pin!(library.sync(&options));
                let waits = pin!(cloud.root_write_waits());
                let Either::Right(((), sync)) = select(sync, waits).await else {
                    panic!("the sync ended with no root write");
                };
                for at in 0..count {
                    library.add_tag(item, &format!("t{at}")).await.unwrap();
                }
                cloud.answer_root_write();
                sync.await.unwrap();
            }
            let expected = ["t0", "t1", "t2"][..count].join(",");
            assert_eq!(tags(&library, item).await, expected);
            synced(&library).await;
            let others = MemoryStore::new();
            let other = opened(
                &cloud,
                &others,
                &SavedState::default(),
                InstallId::named("another"),
            );
            synced(&other).await;
            for library in [&library, &other] {
                assert_eq!(tags(library, item).await, expected);
                assert_eq!(font(library).await, "A");
            }
        });
    }
}
