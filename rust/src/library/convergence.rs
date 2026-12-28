//! convergence tests over generated edit histories (docs/crdt.md §10)

use super::tests::{folders, sync_during};
use super::tree::Tree;
use super::{Library, SyncOutcome};
use crate::entities::InstallId;
use crate::entities::{ItemId, ItemKind, Parent};
use crate::fake::{FakeCloud, TestEnv, id, options};
use crate::files::{Metadata, Template};
use crate::library::Handles as _;
use crate::library::Place as _;
use crate::test_support::block_on;
use proptest::prelude::*;
use proptest::sample::Index;

/// one step of a history
#[derive(Debug, Clone)]
enum Step {
    /// a replica renames something it shows
    Rename(usize, Index, u8),
    /// a replica moves something it shows into a folder it shows, or the root
    Move(usize, Index, Index),
    /// a replica trashes something it shows
    Trash(usize, Index),
    /// a replica restores something to the root
    Restore(usize, Index),
    /// a replica stars or unstars something
    Pin(usize, Index, bool),
    /// a replica records a reading position
    Page(usize, Index, u8),
    /// a replica makes a folder inside something it shows
    Create(usize, Index),
    /// a replica empties its trash
    Purge(usize),
    /// a replica sets the author of a template's definition
    Define(usize, u8),
    /// a replica syncs
    Sync(usize),
    /// a replica syncs and takes a step while the account's answer to the write is out
    SyncDuring(usize, Box<Self>),
    /// a replica's clock jumps ahead
    Advance(usize, u16),
    /// the tablet renames an item, dated with one of a few clocks
    TabletRename(Index, u8, Clock),
    /// the tablet moves an item into a folder, the root, or the trash
    TabletMove(Index, Index, Clock),
    /// another client deletes an item that holds nothing
    TabletDelete(Index),
    /// the tablet sets the author of a template's definition, dated with one of a few clocks
    TabletDefine(u8, Clock),
}

/// how far the tablet's clock is from the replicas'
#[derive(Debug, Clone, Copy)]
enum Clock {
    Behind,
    Level,
    Ahead,
}

impl Clock {
    fn last_modified(self) -> u64 {
        match self {
            Self::Behind => 2000,
            Self::Level => 1_700_000_000_000,
            Self::Ahead => 99_000_000_000_000,
        }
    }
}

fn clock() -> impl Strategy<Value = Clock> {
    prop_oneof![Just(Clock::Behind), Just(Clock::Level), Just(Clock::Ahead)]
}

fn step(replicas: usize) -> impl Strategy<Value = Step> {
    prop_oneof![
        6 => plain_step(replicas),
        1 => (0..replicas, plain_step(replicas)).prop_map(|(at, step)| {
            // two syncs of one library take turns
            let step = match step {
                Step::Sync(_) => Step::Define(at, 0),
                other => other,
            };
            Step::SyncDuring(at, Box::new(step))
        }),
    ]
}

/// a step that takes no other within it
fn plain_step(replicas: usize) -> impl Strategy<Value = Step> {
    let replica = 0..replicas;
    prop_oneof![
        (replica.clone(), any::<Index>(), any::<u8>()).prop_map(|(at, item, name)| Step::Rename(
            at,
            item,
            name % 4
        )),
        (replica.clone(), any::<Index>(), any::<Index>())
            .prop_map(|(at, item, into)| Step::Move(at, item, into)),
        (replica.clone(), any::<Index>()).prop_map(|(at, item)| Step::Trash(at, item)),
        (replica.clone(), any::<Index>()).prop_map(|(at, item)| Step::Restore(at, item)),
        (replica.clone(), any::<Index>(), any::<bool>())
            .prop_map(|(at, item, starred)| Step::Pin(at, item, starred)),
        (replica.clone(), any::<Index>(), any::<u8>()).prop_map(|(at, item, page)| Step::Page(
            at,
            item,
            page % 8
        )),
        (replica.clone(), any::<Index>()).prop_map(|(at, item)| Step::Create(at, item)),
        replica.clone().prop_map(Step::Purge),
        (replica.clone(), any::<u8>()).prop_map(|(at, author)| Step::Define(at, author % 4)),
        replica.clone().prop_map(Step::Sync),
        replica.clone().prop_map(Step::Sync),
        (replica, any::<u16>()).prop_map(|(at, millis)| Step::Advance(at, millis)),
        (any::<Index>(), any::<u8>(), clock()).prop_map(|(item, name, clock)| Step::TabletRename(
            item,
            name % 4,
            clock
        )),
        (any::<Index>(), any::<Index>(), clock())
            .prop_map(|(item, into, clock)| Step::TabletMove(item, into, clock)),
        any::<Index>().prop_map(Step::TabletDelete),
        (any::<u8>(), clock()).prop_map(|(author, clock)| Step::TabletDefine(author % 4, clock)),
    ]
}

/// a replica of the account
fn replica(cloud: &FakeCloud, at: usize) -> Library<TestEnv> {
    // far enough apart that no two replicas mint the same folder id in one history
    let seed = u64::try_from(at).expect("a small index") * 85;
    let client = crate::fake::from_session(
        TestEnv::seeded(cloud.clone(), seed),
        crate::fake::given_session(),
        &options(),
    );
    crate::library::tests::empty_as(client, InstallId::named(&format!("replica {at}")))
        .expect("an empty library opens")
}

/// the ids a tree holds, in id order
fn ids(tree: &Tree) -> Vec<ItemId> {
    tree.ids().collect()
}

fn account_ids(cloud: &FakeCloud) -> Vec<(ItemId, Parent)> {
    let mut items: Vec<(ItemId, Parent)> = cloud
        .named_items()
        .into_iter()
        .map(|(id, _, parent)| (ItemId::parse(&id).expect("a uuid"), parent))
        .collect();
    items.sort_by_key(|left| left.0);
    items
}

/// run one step
async fn run(cloud: &FakeCloud, replicas: &[Library<TestEnv>], step: &Step) {
    let pick = |at: usize, index: &Index| {
        let ids = ids(&replicas[at].tree());
        (!ids.is_empty()).then(|| ids[index.index(ids.len())])
    };
    let names = ["one", "two", "three", "four"];
    match step {
        Step::Rename(at, item, name) => {
            if let Some(item) = pick(*at, item) {
                let _ = replicas[*at].rename(item, names[usize::from(*name)]);
            }
        }
        Step::Move(at, item, into) => {
            if let Some(item) = pick(*at, item) {
                let folders = folders(&replicas[*at].tree());
                let parent = if folders.is_empty() || into.index(folders.len() + 1) == 0 {
                    Parent::Root
                } else {
                    Parent::Folder(folders[into.index(folders.len())])
                };
                let _ = replicas[*at].move_to(item, parent);
            }
        }
        Step::Trash(at, item) => {
            if let Some(item) = pick(*at, item) {
                let _ = replicas[*at].trash_item(item);
            }
        }
        Step::Restore(at, item) => {
            if let Some(item) = pick(*at, item) {
                let _ = replicas[*at].restore_to(item, Parent::Root);
            }
        }
        Step::Pin(at, item, starred) => {
            if let Some(item) = pick(*at, item) {
                let _ = replicas[*at].star(item, *starred);
            }
        }
        Step::Page(at, item, page) => {
            if let Some(item) = pick(*at, item) {
                let _ = replicas[*at].set_last_opened_page(item, u32::from(*page));
            }
        }
        Step::Create(at, item) => {
            let folders = folders(&replicas[*at].tree());
            if folders.is_empty() {
                replicas[*at].root().create_folder("made");
            } else {
                let folder = replicas[*at].folder(folders[item.index(folders.len())]);
                folder
                    .expect("a folder the tree lists")
                    .create_folder("made");
            }
        }
        Step::Purge(at) => {
            replicas[*at].purge_trash();
        }
        Step::Define(at, author) => {
            if let Some(template) = replicas[*at].template(id("t0")) {
                let mut definition = template.definition().await.expect("a definition");
                definition.set_author(names[usize::from(*author)]);
                template
                    .put_definition(&mut definition)
                    .await
                    .expect("a definition edit");
            }
        }
        Step::Sync(at) => {
            let outcome = replicas[*at]
                .sync(&crate::library::SyncOptions::default())
                .await
                .expect("a sync");
            assert!(!matches!(outcome, SyncOutcome::Contended { .. }));
        }
        Step::SyncDuring(at, during) => {
            let during = Box::pin(run(cloud, replicas, during));
            sync_during(cloud, &replicas[*at], during)
                .await
                .expect("a sync");
        }
        Step::Advance(at, millis) => {
            replicas[*at]
                .client()
                .raw()
                .platform()
                .advance(u64::from(*millis));
        }
        Step::TabletRename(..)
        | Step::TabletMove(..)
        | Step::TabletDelete(_)
        | Step::TabletDefine(..) => {
            tablet(cloud, step);
        }
    }
}

/// run a step the tablet, or another client, takes directly on the account
fn tablet(cloud: &FakeCloud, step: &Step) {
    let names = ["one", "two", "three", "four"];
    let items = account_ids(cloud);
    if items.is_empty() {
        return;
    }
    match step {
        Step::TabletRename(item, name, clock) => {
            let (item, _) = &items[item.index(items.len())];
            cloud.edit_metadata(item.text().as_str(), |metadata| {
                metadata.name = names[usize::from(*name)].to_owned();
                metadata.last_modified = clock.last_modified();
            });
        }
        Step::TabletMove(item, into, clock) => {
            let (item, _) = &items[item.index(items.len())];
            let parent = match into.index(items.len() + 2) {
                0 => Parent::Root,
                1 => Parent::Trash,
                at => Parent::Folder(items[at - 2].0),
            };
            // a tablet does not put an item under a document
            let into_a_folder = match &parent {
                Parent::Folder(folder) => cloud
                    .metadata(folder.text().as_str())
                    .is_some_and(|metadata| metadata.kind() == ItemKind::Folder),
                Parent::Root | Parent::Trash => true,
            };
            if into_a_folder {
                cloud.edit_metadata(item.text().as_str(), |metadata| {
                    metadata.parent = parent;
                    metadata.last_modified = clock.last_modified();
                });
            }
        }
        Step::TabletDefine(author, clock) => {
            let name = id("t0").text();
            if let Some(bytes) = cloud.file(name.as_str(), &format!("{name}.template")) {
                let mut definition = Template::parse(&bytes, 0).expect("a definition");
                definition.set_author(names[usize::from(*author)]);
                cloud.put_file(
                    name.as_str(),
                    &format!("{name}.template"),
                    definition.to_bytes(),
                    clock.last_modified(),
                );
            }
        }
        Step::TabletDelete(item) => {
            let (item, _) = &items[item.index(items.len())];
            let holds = items
                .iter()
                .any(|(_, parent)| parent == &Parent::Folder(*item));
            if !holds {
                cloud.remove_item(item.text().as_str());
            }
        }
        _ => {}
    }
}

/// the fields of each item as shown, which every replica must agree on
fn fields(tree: &Tree) -> Vec<(ItemId, String, Parent, bool, Option<u32>, bool)> {
    ids(tree)
        .into_iter()
        .map(|id| {
            let item = tree.get(id).expect("listed");
            (
                id,
                item.name.value.clone(),
                item.parent.value,
                item.starred.value,
                item.last_opened_page.value,
                tree.stray(id),
            )
        })
        .collect()
}

/// the author of each template's definition a library holds, in id order
async fn authors(library: &Library<TestEnv>) -> Vec<(ItemId, String)> {
    let mut authors = Vec::new();
    for id in ids(&library.tree()) {
        if let Some(template) = library.template(id) {
            let definition = template.definition().await.expect("a definition");
            authors.push((id, definition.author().to_owned()));
        }
    }
    authors
}

/// the author of each template's definition the account holds, in id order
fn account_authors(cloud: &FakeCloud) -> Vec<(ItemId, String)> {
    let mut authors: Vec<(ItemId, String)> = cloud
        .named_items()
        .into_iter()
        .filter_map(|(id, _, _)| {
            let bytes = cloud.file(&id, &format!("{id}.template"))?;
            let definition = Template::parse(&bytes, 0).expect("a definition");
            Some((
                ItemId::parse(&id).expect("a uuid"),
                definition.author().to_owned(),
            ))
        })
        .collect();
    authors.sort();
    authors
}

/// add a template to the account
fn insert_template(cloud: &FakeCloud, name: &str) {
    let metadata = Metadata::new_item_at(name, Parent::Root, ItemKind::Template, 1);
    cloud.insert_raw(id(name).text().as_str(), &metadata);
}

async fn converges(replica_count: usize, history: Vec<Step>) {
    let cloud = FakeCloud::default();
    cloud.insert_item(id("f0").text().as_str(), "f0", Parent::Root);
    cloud.insert_item(id("f1").text().as_str(), "f1", Parent::Folder(id("f0")));
    cloud.insert_document(id("d0").text().as_str(), "d0", b"one");
    cloud.insert_document(id("d1").text().as_str(), "d1", b"two");
    insert_template(&cloud, "t0");
    let replicas: Vec<Library<TestEnv>> =
        (0..replica_count).map(|at| replica(&cloud, at)).collect();
    for library in &replicas {
        library
            .sync(&crate::library::SyncOptions::default())
            .await
            .expect("a first sync");
    }

    for step in &history {
        run(&cloud, &replicas, step).await;
    }

    // three rounds let an edit reach the account and then every replica
    for _ in 0..3 {
        for library in &replicas {
            library
                .sync(&crate::library::SyncOptions::default())
                .await
                .expect("a quiet sync");
        }
    }

    assert!(
        cloud.is_whole(),
        "an index named a blob the server never got"
    );
    let agreed = fields(&replicas[0].tree());
    let mut account: Vec<(ItemId, String)> = cloud
        .named_items()
        .into_iter()
        .map(|(id, name, _)| (ItemId::parse(&id).expect("a uuid"), name))
        .collect();
    account.sort();
    let shown: Vec<(ItemId, String)> = agreed
        .iter()
        .map(|(id, name, ..)| (*id, name.clone()))
        .collect();
    assert_eq!(shown, account, "a replica shows what the account holds");
    let defined = account_authors(&cloud);
    for (at, library) in replicas.iter().enumerate() {
        assert_eq!(library.unsent(), 0, "replica {at} still has edits queued");
        assert_eq!(fields(&library.tree()), agreed, "replica {at} disagrees");
        assert_eq!(
            authors(library).await,
            defined,
            "replica {at} shows other definitions"
        );
    }

    let writes = cloud.traffic().root_writes;
    for library in &replicas {
        library
            .sync(&crate::library::SyncOptions::default())
            .await
            .expect("an idle sync");
    }
    assert_eq!(cloud.traffic().root_writes, writes);
}

/// a replica alone with the account shows the same library before and after its last syncs
async fn alone_loses_nothing(history: Vec<Step>) {
    let cloud = FakeCloud::default();
    cloud.insert_item(id("f0").text().as_str(), "f0", Parent::Root);
    cloud.insert_document(id("d0").text().as_str(), "d0", b"one");
    insert_template(&cloud, "t0");
    let replicas = vec![replica(&cloud, 0)];
    replicas[0]
        .sync(&crate::library::SyncOptions::default())
        .await
        .expect("a first sync");
    for step in &history {
        run(&cloud, &replicas, step).await;
    }
    let before = fields(&replicas[0].tree());
    let defined = authors(&replicas[0]).await;
    let outcome = replicas[0]
        .sync(&crate::library::SyncOptions::default())
        .await
        .expect("a last sync");
    assert!(
        outcome.report().lost_edits.is_empty(),
        "{:?}",
        outcome.report().lost_edits
    );
    assert_eq!(fields(&replicas[0].tree()), before);
    assert_eq!(replicas[0].unsent(), 0);
    let fresh = replica(&cloud, 1);
    fresh
        .sync(&crate::library::SyncOptions::default())
        .await
        .expect("a fresh replica's sync");
    assert_eq!(fields(&fresh.tree()), before, "and the account holds it");
    assert_eq!(authors(&fresh).await, defined);
}

/// `step`, or a sync for one the tablet or another client takes
// mapped, so a long run is not aborted for rejecting many
fn without_the_tablet(step: Step) -> Step {
    match step {
        Step::TabletRename(..)
        | Step::TabletMove(..)
        | Step::TabletDelete(_)
        | Step::TabletDefine(..) => Step::Sync(0),
        Step::SyncDuring(at, during) => match without_the_tablet(*during) {
            Step::Sync(_) => Step::Sync(at),
            during => Step::SyncDuring(at, Box::new(during)),
        },
        other => other,
    }
}

proptest! {
    #![proptest_config(crate::proptest_config(96))]

    #[test]
    fn two_replicas_and_a_tablet_converge(
        history in proptest::collection::vec(step(2), 0..40)
    ) {
        block_on(converges(2, history));
    }

    #[test]
    fn a_replica_alone_loses_nothing(
        history in proptest::collection::vec(
            step(1).prop_map(without_the_tablet),
            0..40,
        )
    ) {
        block_on(alone_loses_nothing(history));
    }

    #[test]
    fn three_replicas_and_a_tablet_converge(
        history in proptest::collection::vec(step(3), 0..40)
    ) {
        block_on(converges(3, history));
    }
}
