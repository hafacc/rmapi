use super::Ledger;
use crate::entities::InstallId;
use crate::entities::{DocumentKind, FileHash, ItemId, Parent};
use crate::fake::id;
use crate::library::change::ItemEdit;
use crate::library::journal::{self, Owner};
use crate::library::stamp::{Stamp, Stamped, Writer};
use crate::library::tree::{Item, Tree};
use crate::raw::{Generation, RootInfo, SchemaVersion};
use std::collections::BTreeMap;
use std::convert::Infallible;
use std::sync::Arc;

fn local(millis: u64) -> Stamp {
    Stamp {
        millis,
        writer: Writer::Install(InstallId::named("a")),
    }
}

fn item(name: &str, parent: Parent, millis: u64) -> Item {
    Item {
        document_kind: None,
        template: false,
        account_size_bytes: 0,
        hash: None,
        files: Arc::from([]),
        content: None,
        name: Stamped::new(name.to_owned(), Stamp::remote(millis)),
        parent: Stamped::new(parent, Stamp::remote(millis)),
        starred: Stamped::new(false, Stamp::remote(millis)),
        last_opened_page: Stamped::new(None, Stamp::never()),
        unreadable: false,
        never_read: false,
    }
}

fn snapshot(items: &[(ItemId, Item)]) -> Tree {
    Tree::from_items(items.iter().cloned())
}

fn hash(seed: u8) -> FileHash {
    FileHash::of(&[seed])
}

fn root(seed: u8) -> RootInfo {
    RootInfo {
        hash: hash(seed),
        generation: Generation(u64::from(seed)),
        schema_version: SchemaVersion::V3,
    }
}

fn rename(name: &str, millis: u64) -> ItemEdit {
    ItemEdit::SetName {
        id: id("a"),
        name: name.to_owned(),
        stamp: local(millis),
    }
}

#[test]
fn an_edit_shows_immediately_and_stays_queued() {
    let mut ledger = Ledger::empty(Owner::named("a-device"));
    ledger.fetched(
        &root(1),
        &snapshot(&[(id("a"), item("before", Parent::Root, 1))]),
        0,
    );
    ledger.edit(rename("after", 5));

    assert_eq!(ledger.derived.get(id("a")).unwrap().name.value, "after");
    assert_eq!(ledger.base.get(id("a")).unwrap().name.value, "before");
    assert_eq!(ledger.changes.len(), 1);
}

#[test]
fn an_id_the_snapshot_dropped_leaves_the_base() {
    let mut ledger = Ledger::empty(Owner::named("a-device"));
    ledger.fetched(
        &root(1),
        &snapshot(&[(id("a"), item("one", Parent::Root, 1))]),
        0,
    );
    ledger.fetched(&root(2), &snapshot(&[]), 0);
    assert!(ledger.base.is_empty());
    assert!(ledger.derived.is_empty());
}

#[test]
fn a_queued_edit_to_a_dropped_id_puts_it_back() {
    let mut ledger = Ledger::empty(Owner::named("a-device"));
    ledger.fetched(
        &root(1),
        &snapshot(&[(id("a"), item("one", Parent::Root, 1))]),
        0,
    );
    ledger.edit(rename("mine", 5));
    let tidied = ledger.fetched(&root(2), &snapshot(&[]), 0);
    assert_eq!(tidied.lost_edits, []);
    assert!(ledger.base.is_empty(), "the base is the account");
    assert!(ledger.restoring.contains_key(&id("a")));
    assert_eq!(ledger.derived.get(id("a")).unwrap().name.value, "mine");
}

#[test]
fn a_queued_edit_to_an_id_never_seen_applies_to_nothing() {
    let mut ledger = Ledger::empty(Owner::named("a-device"));
    ledger.fetched(&root(1), &snapshot(&[]), 0);
    ledger.edit(rename("mine", 5));
    let tidied = ledger.fetched(&root(2), &snapshot(&[]), 0);
    assert_eq!(tidied.lost_edits.len(), 1);
    assert!(ledger.derived.is_empty());
}

#[test]
fn a_size_that_shrank_is_taken_from_the_account_rather_than_merged() {
    let mut ledger = Ledger::empty(Owner::named("a-device"));
    let mut big = item("one", Parent::Root, 1);
    big.account_size_bytes = 5_000;
    ledger.fetched(&root(1), &snapshot(&[(id("a"), big)]), 0);

    let mut small = item("one", Parent::Root, 2);
    small.account_size_bytes = 100;
    ledger.fetched(&root(2), &snapshot(&[(id("a"), small)]), 0);
    assert_eq!(ledger.base.get(id("a")).unwrap().account_size_bytes, 100);
}

#[test]
fn tags_and_file_type_are_taken_from_the_account_on_every_fetch() {
    let mut ledger = Ledger::empty(Owner::named("a-device"));
    ledger.fetched(
        &root(1),
        &snapshot(&[(id("a"), item("one", Parent::Root, 1))]),
        0,
    );

    let mut tagged = item("one", Parent::Root, 1);
    tagged.content = Some(crate::library::tree::HashedContent::new(
        crate::files::Content::from_file(br#"{"tags": ["to read"]}"#).unwrap(),
    ));
    tagged.document_kind = Some(DocumentKind::Pdf);
    ledger.fetched(&root(2), &snapshot(&[(id("a"), tagged)]), 0);
    let held = ledger.derived.get(id("a")).unwrap();
    assert!(held.tags().eq(["to read"]));
    assert_eq!(held.document_kind, Some(DocumentKind::Pdf));
}

#[test]
fn a_partial_fetch_is_shown_without_touching_the_base() {
    let mut ledger = Ledger::empty(Owner::named("a-device"));
    ledger.fetched(
        &root(1),
        &snapshot(&[(id("a"), item("one", Parent::Root, 1))]),
        0,
    );
    ledger.edit(rename("mine", 5));
    ledger.merged(&[
        (id("a"), Arc::new(item("theirs", Parent::Trash, 9))),
        (id("b"), Arc::new(item("two", Parent::Root, 1))),
    ]);

    assert_eq!(ledger.derived.len(), 2, "shown as it arrives");
    let shown = ledger.derived.get(id("a")).unwrap();
    assert_eq!(shown.name.value, "mine", "with the queue on top");
    assert_eq!(shown.parent.value, Parent::Trash);
    assert_eq!(ledger.base.len(), 1, "the base waits for the whole account");
    assert_eq!(ledger.root_hash, Some(hash(1)));
}

#[test]
fn a_push_sends_a_cut_and_edits_after_it_survive() {
    let mut ledger = Ledger::empty(Owner::named("a-device"));
    ledger.fetched(
        &root(1),
        &snapshot(&[(id("a"), item("one", Parent::Root, 1))]),
        0,
    );
    ledger.edit(rename("two", 5));
    let staged = ledger.stage();
    // an edit made while the push is in flight
    ledger.edit(rename("three", 6));

    ledger.committed(
        &staged,
        &root(2),
        Arc::clone(&staged.snapshot),
        0,
        None,
        &[],
    );
    assert_eq!(ledger.changes.len(), 1, "the later edit is still queued");
    assert_eq!(ledger.derived.get(id("a")).unwrap().name.value, "three");
    assert_eq!(ledger.base.get(id("a")).unwrap().name.value, "two");
}

#[test]
fn a_fetch_that_already_reflects_a_queued_edit_drops_it() {
    let mut ledger = Ledger::empty(Owner::named("a-device"));
    ledger.fetched(
        &root(1),
        &snapshot(&[(id("a"), item("one", Parent::Root, 1))]),
        0,
    );
    ledger.edit(rename("agreed", 5));

    let mut landed = item("agreed", Parent::Root, 9);
    landed.name.stamp = local(9);
    ledger.fetched(&root(2), &snapshot(&[(id("a"), landed)]), 0);

    assert!(
        ledger.changes.is_empty(),
        "a change the account already reflects would otherwise be refolded forever"
    );
}

#[test]
fn a_queued_edit_the_account_left_alone_is_kept_whatever_its_stamp() {
    let mut ledger = Ledger::empty(Owner::named("a-device"));
    ledger.fetched(
        &root(1),
        &snapshot(&[(id("a"), item("one", Parent::Root, 1))]),
        0,
    );
    ledger.edit(rename("mine", 50));

    // moved elsewhere and dated after our rename, with the name untouched
    ledger.fetched(
        &root(2),
        &snapshot(&[(id("a"), item("one", Parent::Trash, 90))]),
        0,
    );
    assert_eq!(ledger.changes.len(), 1);
    let shown = ledger.derived.get(id("a")).unwrap();
    assert_eq!(shown.name.value, "mine");
    assert_eq!(shown.parent.value, Parent::Trash);
}

#[test]
fn state_survives_a_round_trip_through_persistence() {
    let mut ledger = Ledger::empty(Owner::named("a-device"));
    ledger.fetched(
        &root(1),
        &snapshot(&[(id("a"), item("one", Parent::Root, 1))]),
        77,
    );
    ledger.edit(rename("two", 5));

    let restored = Ledger::from_snapshot(ledger.snapshot(Some(crate::cache::CacheDump::default())));
    assert_eq!(restored.root_hash, ledger.root_hash);
    assert_eq!(restored.root_generation, ledger.root_generation);
    assert_eq!(restored.last_synced_at, Some(77));
    assert_eq!(restored.changes, ledger.changes);
    assert_eq!(*restored.derived, *ledger.derived);
}

fn move_into(folder: &str, millis: u64) -> ItemEdit {
    ItemEdit::SetParent {
        id: id("doc"),
        parent: Parent::Folder(id(folder)),
        stamp: local(millis),
    }
}

fn parent_of(ledger: &Ledger, label: &str) -> Parent {
    ledger.derived.get(id(label)).unwrap().parent.value
}

#[test]
fn a_move_into_a_folder_made_here_is_kept() {
    let mut ledger = Ledger::empty(Owner::named("a-device"));
    let account = snapshot(&[(id("doc"), item("doc", Parent::Root, 1))]);
    ledger.fetched(&root(1), &account, 0);
    ledger.edit(ItemEdit::Create {
        id: id("new"),
        name: "new".to_owned(),
        parent: Parent::Root,
        document_kind: None,
        template: false,
        starred: false,
        size_bytes: 0,
        stamp: local(5),
        last_opened_page: None,
        opened_stamp: local(5),
    });
    ledger.edit(move_into("new", 10));

    ledger.fetched(&root(2), &account, 0);
    assert_eq!(ledger.changes.len(), 2);
    assert_eq!(parent_of(&ledger, "doc"), Parent::Folder(id("new")));
}

/// a move into a trashed folder is sent as asked
#[test]
fn a_move_into_a_folder_that_went_to_the_trash_stands() {
    let mut ledger = Ledger::empty(Owner::named("a-device"));
    ledger.fetched(
        &root(1),
        &snapshot(&[
            (id("doc"), item("doc", Parent::Root, 1)),
            (id("f"), item("binned", Parent::Root, 1)),
        ]),
        0,
    );
    ledger.edit(move_into("f", 10));

    ledger.fetched(
        &root(2),
        &snapshot(&[
            (id("doc"), item("doc", Parent::Root, 1)),
            (id("f"), item("binned", Parent::Trash, 20)),
        ]),
        0,
    );
    assert_eq!(ledger.changes.len(), 1);
    assert_eq!(parent_of(&ledger, "doc"), Parent::Folder(id("f")));
}

#[test]
fn a_move_into_a_folder_in_a_cycle_is_kept() {
    let mut ledger = Ledger::empty(Owner::named("a-device"));
    ledger.fetched(
        &root(1),
        &snapshot(&[
            (id("doc"), item("doc", Parent::Root, 1)),
            (id("f"), item("f", Parent::Root, 1)),
        ]),
        0,
    );
    ledger.edit(move_into("f", 10));

    ledger.fetched(
        &root(2),
        &snapshot(&[
            (id("doc"), item("doc", Parent::Root, 1)),
            (id("f"), item("f", Parent::Folder(id("g")), 5)),
            (id("g"), item("g", Parent::Folder(id("f")), 5)),
        ]),
        0,
    );
    assert_eq!(ledger.changes.len(), 1);
    assert_eq!(parent_of(&ledger, "doc"), Parent::Folder(id("f")));
    assert!(ledger.shown.stray(id("f")) && !ledger.shown.stray(id("doc")));
}

/// a move into a folder gone from the account is kept, and the item shown at the root
#[test]
fn a_move_into_a_folder_that_is_gone_is_kept_and_shown_stray() {
    let mut ledger = Ledger::empty(Owner::named("a-device"));
    ledger.fetched(
        &root(1),
        &snapshot(&[
            (id("doc"), item("doc", Parent::Trash, 10)),
            (id("f"), item("f", Parent::Root, 1)),
        ]),
        0,
    );
    ledger.edit(move_into("f", 20));

    ledger.fetched(
        &root(2),
        &snapshot(&[(id("doc"), item("doc", Parent::Trash, 10))]),
        0,
    );
    assert_eq!(ledger.changes, vec![move_into("f", 20)]);
    assert_eq!(parent_of(&ledger, "doc"), Parent::Folder(id("f")));
    assert!(!ledger.shown.in_root(id("doc")) && ledger.shown.stray(id("doc")));
}

/// the labels of the items a history draws from, of which the last two start absent
const LABELS: [&str; 6] = ["a", "b", "c", "d", "e", "f"];

fn edit_of(kind: u8, target: usize, other: usize, millis: u64) -> ItemEdit {
    let id = id(LABELS[target]);
    let stamp = local(millis);
    let parent = match other {
        0 => Parent::Root,
        1 => Parent::Trash,
        folder => Parent::Folder(crate::fake::id(LABELS[folder % LABELS.len()])),
    };
    match kind % 6 {
        0 => ItemEdit::SetName {
            id,
            name: format!("name {millis}"),
            stamp,
        },
        1 => ItemEdit::SetParent { id, parent, stamp },
        2 => ItemEdit::SetStarred {
            id,
            starred: millis.is_multiple_of(2),
            stamp,
        },
        3 => ItemEdit::SetLastOpenedPage {
            id,
            page: u32::try_from(millis % 7).unwrap(),
            stamp,
        },
        4 => ItemEdit::Purge {
            id,
            stamp,
            within: None,
        },
        _ => ItemEdit::Create {
            id,
            name: format!("made {millis}"),
            parent,
            document_kind: None,
            template: false,
            starred: false,
            size_bytes: 0,
            stamp,
            last_opened_page: None,
            opened_stamp: stamp,
        },
    }
}

proptest::proptest! {
    #![proptest_config(crate::proptest_config(256))]

    /// each edit leaves the projection as deriving it again would, and announces what changed
    #[test]
    fn an_edit_projects_as_deriving_everything_again_would(
        edits in proptest::collection::vec((0u8..6, 0usize..6, 0usize..8), 1..40)
    ) {
        let mut ledger = Ledger::empty(Owner::named("a-device"));
        ledger.fetched(
            &root(1),
            &snapshot(&[
                (id("a"), item("a", Parent::Root, 1)),
                (id("b"), item("b", Parent::Folder(id("a")), 1)),
                (id("c"), item("c", Parent::Folder(id("b")), 1)),
                (id("d"), item("d", Parent::Trash, 1)),
            ]),
            0,
        );
        for (step, (kind, target, other)) in edits.into_iter().enumerate() {
            let shown_before = Arc::clone(&ledger.shown);
            let version = ledger.changes_log.version;
            ledger.edit(edit_of(kind, target, other, 10 + step as u64));

            let mut expected = Ledger::from_snapshot(ledger.snapshot(None));
            expected.reproject();
            proptest::prop_assert_eq!(&*ledger.derived, &*expected.derived);
            proptest::prop_assert_eq!(&*ledger.shown, &*expected.shown);
            for label in LABELS {
                proptest::prop_assert_eq!(
                    ledger.shown.stray(id(label)),
                    expected.shown.stray(id(label))
                );
            }
            let mut changed = expected.shown.differing(&shown_before);
            changed.sort();
            let announced = ledger.changes_log.since(version).unwrap_or_default();
            proptest::prop_assert_eq!(announced, changed);
        }
    }
}

/// a tree held by a reader does not change with later edits
#[test]
fn an_edit_leaves_every_held_tree_as_it_was() {
    let mut ledger = Ledger::empty(Owner::named("a-device"));
    let items: Vec<_> = (0..500)
        .map(|number| {
            let label = format!("item {number}");
            (id(&label), item(&label, Parent::Root, 1))
        })
        .collect();
    ledger.fetched(&root(1), &snapshot(&items), 0);
    let mut held = Vec::new();
    for millis in 2..50 {
        held.push((millis, Arc::clone(&ledger.shown)));
        ledger.edit(ItemEdit::SetStarred {
            id: id(&format!("item {millis}")),
            starred: true,
            stamp: local(millis),
        });
    }
    for (taken, tree) in held {
        for millis in 2..50 {
            let starred = tree
                .get(id(&format!("item {millis}")))
                .unwrap()
                .starred
                .value;
            assert_eq!(
                starred,
                millis < taken,
                "item {millis} held before edit {taken}"
            );
        }
    }
}

/// an item as a reader sees it, with whether it is in the root, the trash and a parent cycle
type Seen = (Arc<Item>, bool, bool, bool);

fn seen(tree: &Tree, id: ItemId, item: &Arc<Item>) -> (ItemId, Seen) {
    let places = (
        Arc::clone(item),
        tree.in_root(id),
        tree.in_trash(id),
        tree.stray(id),
    );
    (id, places)
}

fn all_seen(tree: &Tree) -> BTreeMap<ItemId, Seen> {
    tree.shared()
        .map(|(id, item)| seen(tree, id, item))
        .collect()
}

/// a reader's copy of the library, kept by deltas, and its version
#[derive(Default)]
struct Reader {
    items: BTreeMap<ItemId, Seen>,
    version: u64,
}

impl Reader {
    fn pull(&mut self, ledger: &Ledger) {
        if let Some(delta) = ledger.changes_log.delta(self.version, &ledger.shown) {
            for (id, item) in delta.changed() {
                let (id, places) = seen(&delta.tree, id, item);
                self.items.insert(id, places);
            }
            for id in delta.removed() {
                self.items.remove(&id);
            }
            self.version = delta.to;
        } else {
            self.items = all_seen(&ledger.shown);
            self.version = ledger.changes_log.version;
        }
    }

    fn agrees(&self, ledger: &Ledger) -> bool {
        self.items == all_seen(&ledger.shown)
    }
}

/// an account of the first four labels, each placed by `seed`, which may make a cycle
fn account_of(seed: u16) -> Tree {
    Tree::from_items(LABELS.iter().take(4).enumerate().map(|(index, label)| {
        let pick = (seed >> (index * 3)) & 7;
        let parent = match pick {
            0..=2 => Parent::Root,
            3 => Parent::Trash,
            folder => Parent::Folder(id(LABELS[usize::from(folder) - 4])),
        };
        let name = format!("{label} {}", seed % 3);
        (id(label), item(&name, parent, u64::from(seed)))
    }))
}

#[derive(Debug, Clone)]
enum Step {
    Edit(u8, usize, usize),
    Fetch(u16),
    Pull,
    Hold,
}

fn step() -> impl proptest::strategy::Strategy<Value = Step> {
    use proptest::prelude::*;
    prop_oneof![
        5 => (0u8..6, 0usize..6, 0usize..8).prop_map(|(kind, target, other)| {
            Step::Edit(kind, target, other)
        }),
        2 => any::<u16>().prop_map(Step::Fetch),
        3 => Just(Step::Pull),
        1 => Just(Step::Hold),
    ]
}

proptest::proptest! {
    #![proptest_config(crate::proptest_config(256))]

    /// a reader applying each delta holds what the library shows, and a held tree stays as it was
    #[test]
    fn deltas_keep_a_reader_in_step(steps in proptest::collection::vec(step(), 1..60)) {
        let mut ledger = Ledger::empty(Owner::named("a-device"));
        ledger.fetched(&root(1), &account_of(0), 0);
        let mut reader = Reader::default();
        let mut held: Vec<(Arc<Tree>, Tree)> = Vec::new();
        for (number, step) in steps.into_iter().enumerate() {
            let millis = 10 + number as u64;
            match step {
                Step::Edit(kind, target, other) => {
                    ledger.edit(edit_of(kind, target, other, millis));
                }
                Step::Fetch(seed) => {
                    ledger.fetched(&root(2), &account_of(seed), millis);
                }
                Step::Pull => {
                    reader.pull(&ledger);
                    proptest::prop_assert!(reader.agrees(&ledger));
                }
                Step::Hold => {
                    let tree = Arc::clone(&ledger.shown);
                    let copy = Tree::from_items(tree.items().map(|(id, item)| (id, item.clone())));
                    held.push((tree, copy));
                }
            }
        }
        reader.pull(&ledger);
        proptest::prop_assert!(reader.agrees(&ledger));
        for (tree, copy) in &held {
            proptest::prop_assert_eq!(&**tree, copy);
        }
    }
}

#[test]
fn a_reader_too_far_behind_starts_again() {
    let mut ledger = Ledger::empty(Owner::named("a-device"));
    ledger.fetched(&root(1), &account_of(0), 0);
    for millis in 0..300 {
        ledger.edit(rename(&format!("name {millis}"), 10 + millis));
    }
    assert!(ledger.changes_log.delta(0, &ledger.shown).is_none());
    let version = ledger.changes_log.version;
    assert!(
        ledger
            .changes_log
            .delta(version.saturating_add(1), &ledger.shown)
            .is_none(),
        "nor is a version it never had"
    );
    let current = ledger.changes_log.delta(version, &ledger.shown).unwrap();
    assert!(current.changed().next().is_none() && current.removed().next().is_none());
    ledger.edit(rename("last", 400));
    let delta = ledger.changes_log.delta(version, &ledger.shown).unwrap();
    assert_eq!(delta.to, version + 1);
    let names: Vec<&str> = delta.changed().map(|(_, item)| item.name()).collect();
    assert_eq!(names, ["last"]);
}

#[test]
fn overwritten_fields_an_earlier_build_saved_are_still_reported() {
    let fields = |ledger: &Ledger| -> Vec<String> {
        let items = ledger.unreported.overwritten.iter();
        items
            .flat_map(|item| item.fields().iter().map(str::to_owned))
            .collect()
    };
    let owner = Owner::named("device");
    let mut ledger = Ledger::empty(owner.clone());
    ledger.fetched(&root(1), &Tree::default(), 0);
    ledger.flush_sync();
    let saved = |value: &mut serde_json::Value| {
        value["overwritten"] = serde_json::json!([{ "id": id("doc"), "fields": ["margins"] }]);
    };

    let mut snapshot = serde_json::to_value(ledger.snapshot(None)).unwrap();
    saved(&mut snapshot);
    let state =
        journal::read_snapshot::<Infallible>(&serde_json::to_vec(&snapshot).unwrap()).unwrap();
    assert_eq!(fields(&Ledger::from_snapshot(state)), ["margins"]);

    let mut loaded = Ledger::empty(owner);
    for record in ledger.journal.take() {
        let mut entry: serde_json::Value = serde_json::from_slice(&record.write()).unwrap();
        if entry["entry"].get("Synced").is_some() {
            saved(&mut entry["entry"]["Synced"]);
        }
        let bytes = serde_json::to_vec(&entry).unwrap();
        for record in journal::read_log::<Infallible>(record.seq - 1, [bytes]).unwrap() {
            loaded.replay(record);
        }
    }
    assert_eq!(fields(&loaded), ["margins"]);
}

#[test]
fn an_unheard_write_stays_in_doubt_until_the_root_is_sure() {
    let mut ledger = Ledger::empty(Owner::named("device"));
    ledger.fetched(&root(1), &Tree::default(), 0);
    ledger.writes_over(Generation(1));
    // a pass with nothing to send
    let staged = ledger.stage();
    ledger.committed(
        &staged,
        &root(1),
        Arc::clone(&staged.snapshot),
        0,
        None,
        &[],
    );
    assert!(ledger.may_predate_a_write(Generation(1)));
    ledger.writes_over(Generation(0));
    assert!(ledger.may_predate_a_write(Generation(1)), "the later one");
    assert!(!ledger.may_predate_a_write(Generation(2)));
    ledger.heard(&Tree::default());
    assert!(!ledger.may_predate_a_write(Generation(1)));
}

#[test]
fn an_item_another_device_puts_back_once_an_unheard_write_is_ruled_out_is_not_ours() {
    let account = || snapshot(&[(id("a"), item("one", Parent::Root, 1))]);
    for confirmed in [false, true] {
        let mut ledger = Ledger::empty(Owner::named("device"));
        ledger.fetched(&root(1), &account(), 0);
        ledger.edit(rename("two", 5));
        ledger.fetched(&root(2), &Tree::default(), 0);
        assert_eq!(ledger.writes_over(Generation(2)), [id("a")]);
        // it never landed, as the account shows either way
        if confirmed {
            ledger.heard(&Tree::default());
        } else {
            ledger.fetched(&root(3), &Tree::default(), 0);
        }
        let put_back = ledger.writes_over(Generation(3));
        assert_eq!(put_back, [id("a")], "confirmed: {confirmed}");
        ledger.unwritten(&put_back);
        let report = ledger.fetched(&root(4), &account(), 0);
        assert_eq!(report.recovered, [], "confirmed: {confirmed}");
    }
}
