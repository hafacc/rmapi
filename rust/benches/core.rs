//! the core's hot paths, timed with nightly Rust's built-in benchmarks
//!
//! `bench/compare.ts` checks them against `bench/baseline.json`.
//!
//! ```sh
//! cargo +nightly bench --features bindings,testing
//! ```

#![feature(test)]
#![expect(
    clippy::arithmetic_side_effects,
    clippy::indexing_slicing,
    clippy::inline_modules,
    unstable_features,
    clippy::unwrap_used,
    clippy::expect_used,
    clippy::unused_async_trait_impl,
    reason = "a benchmark"
)]

extern crate test;

#[expect(
    dead_code,
    unreachable_pub,
    reason = "an account shared with the allocation test"
)]
#[path = "../tests/support/account.rs"]
mod account;
#[expect(
    dead_code,
    unreachable_pub,
    reason = "each benchmark uses some of the shared helpers"
)]
#[path = "support.rs"]
mod support;

use account::{Account, block_on, session};
use futures_util::future::join_all;
use rmapi::ClientFiles as _;
use rmapi::files::page::blocks::CrdtId;
use rmapi::files::page::blocks::{Block, BlockBody, SceneItem, SequenceItem};
use rmapi::files::page::blocks::{BlocksPage, Stroke};
use rmapi::files::page::blocks::{PackedPoint, Points};
use rmapi::files::page::{Color, Page, Pen};
use rmapi::library::Library;
use rmapi::{DocumentOptions, ItemId};
use std::hint::black_box;
use std::path::Path;
use support::body;
use test::Bencher;

const SMALL: usize = 1_400;
const LARGE: usize = 5_000;

/// a fixed amount of work outside the crate, which every other figure is measured against
#[bench]
fn calibration(bencher: &mut Bencher) {
    bencher.iter(|| {
        let mut state = 0x9e37_79b9_7f4a_7c15u64;
        let mut values: Vec<u64> = std::iter::repeat_with(|| {
            state ^= state << 13;
            state ^= state >> 7;
            state ^= state << 17;
            state
        })
        .take(200_000)
        .collect();
        values.sort_unstable();
        black_box(values)
    });
}

async fn read_all(client: &rmapi::Client<account::AccountEnv>) -> usize {
    let refs = client.list_refs().await.unwrap();
    join_all(refs.map(|item| client.metadata(item)))
        .await
        .into_iter()
        .flatten()
        .count()
}

fn load_library(account: &Account) -> Library<account::AccountEnv> {
    block_on(Library::load(
        session(account),
        &rmapi::library::LibraryOptions::default(),
    ))
    .unwrap()
}

mod bodies {
    use super::{Account, Bencher, DocumentOptions, SMALL, black_box, block_on, body, session};

    #[bench]
    fn stage_50mb(bencher: &mut Bencher) {
        let large = rmapi::Bytes::from(body(50));
        let raw = session(&Account::new());
        let id = rmapi::ItemId::mint();
        let name = rmapi::files::FileName::Role(rmapi::files::FileRole::Body(rmapi::BodyKind::Pdf));
        bencher.iter(|| black_box(raw.raw().stage_file(id, name.clone(), large.clone()).hash()));
    }

    fn put_pdf(bencher: &mut Bencher, megabytes: usize) {
        let account = Account::seeded(SMALL);
        let bytes = rmapi::Bytes::from(body(megabytes));
        bencher.iter(|| {
            let client = session(&account);
            account.drop_large(1024 * 1024);
            block_on(client.create_document(
                "big",
                rmapi::DocumentBody::Given {
                    body: &bytes,
                    kind: rmapi::BodyKind::Pdf,
                },
                rmapi::Destination::Root,
                &DocumentOptions::default(),
            ))
            .unwrap()
        });
    }

    #[bench]
    fn put_pdf_5mb(bencher: &mut Bencher) {
        put_pdf(bencher, 5);
    }

    #[bench]
    fn put_pdf_50mb(bencher: &mut Bencher) {
        put_pdf(bencher, 50);
    }
}

mod client {
    use super::{Account, Bencher, LARGE, SMALL, block_on, read_all, session};

    fn list_metadata(bencher: &mut Bencher, items: usize) {
        let account = Account::seeded(items);
        bencher.iter(|| block_on(read_all(&session(&account))));
    }

    #[bench]
    fn list_metadata_1400(bencher: &mut Bencher) {
        list_metadata(bencher, SMALL);
    }

    #[bench]
    fn list_metadata_5000(bencher: &mut Bencher) {
        list_metadata(bencher, LARGE);
    }

    #[bench]
    fn list_items_1400(bencher: &mut Bencher) {
        let account = Account::seeded(SMALL);
        bencher.iter(|| {
            block_on(session(&account).list_items())
                .unwrap()
                .items()
                .len()
        });
    }

    #[bench]
    fn list_items_with_content_1400(bencher: &mut Bencher) {
        let account = Account::seeded(SMALL);
        bencher.iter(|| {
            block_on(session(&account).list_items_with_content())
                .unwrap()
                .items()
                .len()
        });
    }

    #[bench]
    fn rename_100_of_1400(bencher: &mut Bencher) {
        let account = Account::seeded(SMALL);
        bencher.iter(|| {
            let client = session(&account);
            block_on(async {
                let refs = client.list_refs().await.unwrap();
                for item in refs.step_by(7).take(100) {
                    client.rename(item, "renamed").await.unwrap();
                }
            });
        });
    }
}

/// the account's root index: parsed on every listing, written on every commit
mod index {
    use super::{Account, Bencher, LARGE, black_box, block_on, session};

    #[bench]
    fn parse_root_of_5000(bencher: &mut Bencher) {
        let client = session(&Account::seeded(LARGE));
        let raw = client.raw();
        let root = block_on(raw.root()).unwrap().hash;
        block_on(raw.root_index(root)).unwrap();
        bencher.iter(|| black_box(block_on(raw.root_index(root)).unwrap()));
    }

    #[bench]
    fn write_root_of_5000(bencher: &mut Bencher) {
        let client = session(&Account::seeded(LARGE));
        let raw = client.raw();
        let root = block_on(raw.root()).unwrap().hash;
        let index = block_on(raw.root_index(root)).unwrap();
        bencher.iter(|| black_box(raw.stage_root_index(&index).hash()));
    }
}

mod sync {
    use super::{
        Account, Bencher, ItemId, LARGE, Library, SMALL, account, black_box, block_on, load_library,
    };
    use rmapi::library::Handles as _;
    use rmapi::library::Place as _;

    #[bench]
    fn first_sync_1400(bencher: &mut Bencher) {
        let account = Account::seeded(SMALL);
        bencher.iter(|| {
            block_on(load_library(&account).sync(&rmapi::library::SyncOptions::default())).unwrap()
        });
    }

    #[bench]
    fn first_sync_5000(bencher: &mut Bencher) {
        let account = Account::seeded(LARGE);
        bencher.iter(|| {
            block_on(load_library(&account).sync(&rmapi::library::SyncOptions::default())).unwrap()
        });
    }

    /// a sync that sends 5,000 folders made offline in one root write
    #[bench]
    fn send_5000_new_folders(bencher: &mut Bencher) {
        bencher.iter(|| {
            let library = load_library(&Account::new());
            block_on(library.sync(&rmapi::library::SyncOptions::default())).unwrap();
            for number in 0..LARGE {
                library.root().create_folder(&format!("folder {number}"));
            }
            block_on(library.sync(&rmapi::library::SyncOptions::default())).unwrap();
            assert_eq!(library.entries().len(), LARGE);
        });
    }

    fn idle_sync(bencher: &mut Bencher, items: usize) {
        let account = Account::seeded(items);
        let library = load_library(&account);
        block_on(library.sync(&rmapi::library::SyncOptions::default())).unwrap();
        bencher.iter(|| block_on(library.sync(&rmapi::library::SyncOptions::default())).unwrap());
    }

    #[bench]
    fn idle_sync_1400(bencher: &mut Bencher) {
        idle_sync(bencher, SMALL);
    }

    #[bench]
    fn idle_sync_5000(bencher: &mut Bencher) {
        idle_sync(bencher, LARGE);
    }

    /// a library of `items` synced, with its ids
    fn synced(items: usize) -> (Library<account::AccountEnv>, Vec<ItemId>) {
        let account = Account::seeded(items);
        let library = load_library(&account);
        block_on(library.sync(&rmapi::library::SyncOptions::default())).unwrap();
        let ids = library.entries().iter().map(|entry| entry.id()).collect();
        (library, ids)
    }

    /// one rename, as a screen makes it: saved, and the screen told what changed
    fn edit(bencher: &mut Bencher, items: usize) {
        let (library, ids) = synced(items);
        let mut round: usize = 0;
        bencher.iter(|| {
            round += 1;
            let seen = library.version();
            let entry = library.entry(ids[round % ids.len()]).unwrap();
            entry.rename(&format!("name {round}")).unwrap();
            block_on(library.save()).unwrap();
            let changes = library.changes_since(seen).unwrap();
            black_box(changes.changed().count());
        });
    }

    #[bench]
    fn edit_of_100(bencher: &mut Bencher) {
        edit(bencher, 100);
    }

    #[bench]
    fn edit_of_1400(bencher: &mut Bencher) {
        edit(bencher, SMALL);
    }

    #[bench]
    fn edit_of_5000(bencher: &mut Bencher) {
        edit(bencher, LARGE);
    }

    /// renames while readers hold the last ten trees, each of which an edit must leave be
    #[bench]
    fn renames_1000_holding_10_trees_of_5000(bencher: &mut Bencher) {
        let (library, ids) = synced(LARGE);
        let mut held = std::collections::VecDeque::new();
        let mut round = 0;
        bencher.iter(|| {
            round += 1;
            for (number, id) in ids.iter().cycle().take(1_000).enumerate() {
                let entry = library.entry(*id).unwrap();
                entry.rename(&format!("name {round} {number}")).unwrap();
                held.push_back(library.entries());
                if held.len() > 10 {
                    held.pop_front();
                }
            }
            block_on(library.save()).unwrap();
        });
    }

    fn offline_renames(bencher: &mut Bencher, items: usize) {
        let account = Account::seeded(items);
        let library = load_library(&account);
        block_on(library.sync(&rmapi::library::SyncOptions::default())).unwrap();
        let ids: Vec<ItemId> = library.entries().iter().map(|entry| entry.id()).collect();
        let mut round = 0;
        bencher.iter(|| {
            round += 1;
            for (number, id) in ids.iter().cycle().take(1_000).enumerate() {
                let entry = library.entry(*id).unwrap();
                entry.rename(&format!("name {round} {number}")).unwrap();
                block_on(library.save()).unwrap();
            }
        });
    }

    #[bench]
    fn offline_renames_1000_of_1400(bencher: &mut Bencher) {
        offline_renames(bencher, SMALL);
    }

    #[bench]
    fn offline_renames_1000_of_5000(bencher: &mut Bencher) {
        offline_renames(bencher, LARGE);
    }

    /// a library loaded again from what it saved after its first sync and 1,000 renames
    #[bench]
    fn reopen_after_1000_renames_of_1400(bencher: &mut Bencher) {
        let account = Account::seeded(SMALL);
        let held = std::sync::Arc::new(rmapi::platform::MemoryStore::new());
        let state = std::sync::Arc::new(rmapi::platform::MemoryState::new());
        let library = block_on(Library::load(
            account::session_keeping(&account, &held, &state),
            &rmapi::library::LibraryOptions::default(),
        ))
        .unwrap();
        block_on(library.sync(&rmapi::library::SyncOptions::default())).unwrap();
        let ids: Vec<ItemId> = library.entries().iter().map(|entry| entry.id()).collect();
        for (number, id) in ids.iter().cycle().take(1_000).enumerate() {
            library
                .entry(*id)
                .unwrap()
                .rename(&format!("name {number}"))
                .unwrap();
            block_on(library.save()).unwrap();
        }
        drop(library);
        let saved = state.saved_now();
        bencher.iter(|| {
            let state = std::sync::Arc::new(rmapi::platform::MemoryState::holding(saved.clone()));
            let reopened = block_on(Library::load(
                account::session_keeping(&account, &held, &state),
                &rmapi::library::LibraryOptions::default(),
            ))
            .unwrap();
            black_box(reopened.entries().len())
        });
    }
}

fn stroke(x: f32) -> Stroke {
    let mut stroke = Stroke::new(
        Pen::from_code(17),
        Color::from_code(0),
        Points::Packed(
            (0..20u8)
                .map(|step| PackedPoint {
                    x: x + f32::from(step),
                    y: 1.0,
                    speed: 40,
                    width: 16,
                    direction: 128,
                    pressure: 204,
                })
                .collect(),
        ),
    );
    stroke.thickness_scale = 2.0;
    stroke.timestamp_id = Some(CrdtId::new(0, 1));
    stroke
}

/// a page of `count` strokes on one layer, every third erased
fn drawn(count: u64) -> Vec<u8> {
    let mut live = Page::blank(rmapi::files::page::DeviceModel::Rm110);
    let install =
        rmapi::files::page::InstallId::parse("495ba59f-c943-2b5c-b455-3682f6948906").unwrap();
    let mut editing = live.edit_as(install).expect("a slot");
    editing.drawing_layer().expect("a layer");
    let mut page = BlocksPage::read(&live.to_bytes()).expect("a page");
    let layer = page
        .resolve()
        .expect("a page that resolves")
        .layers()
        .next()
        .expect("a layer")
        .id;
    let mut left = CrdtId::END;
    for counter in 0..count {
        let item_id = CrdtId::new(1, 1_000 + counter);
        let erased = counter % 3 == 2;
        page.blocks.push(Block {
            reserved: 0,
            min_version: 2,
            current_version: 2,
            body: BlockBody::Stroke(SceneItem {
                parent_id: layer,
                item: SequenceItem {
                    item_id,
                    left_id: left,
                    right_id: CrdtId::END,
                    deleted_length: u32::from(erased),
                    value: (!erased)
                        .then(|| stroke(f32::from(u16::try_from(counter % 1_000).unwrap()))),
                },
            }),
            tail: Vec::new(),
        });
        left = item_id;
    }
    page.to_bytes()
}

/// the committed pages, whose bytes cover every block the tablet writes
fn committed_pages() -> Vec<Vec<u8>> {
    let directory = Path::new(concat!(env!("CARGO_MANIFEST_DIR"), "/../../testdata/rm"));
    let mut paths: Vec<_> = std::fs::read_dir(directory)
        .unwrap()
        .flatten()
        .map(|entry| entry.path())
        .filter(|path| path.extension().is_some_and(|extension| extension == "rm"))
        .collect();
    paths.sort();
    paths
        .iter()
        .map(|path| std::fs::read(path).unwrap())
        .collect()
}

mod pages {
    use super::{Bencher, BlocksPage, Page, black_box, committed_pages, drawn};
    use rmapi::files::page::{
        At, Color, DeviceModel, EncodedStroke, InstallId, PageMut, Pen, PointBytes, TextOffset,
    };

    /// the installs that edit the two copies a merge bench merges
    const INSTALLS: [&str; 2] = [
        "0f1e2d3c-4b5a-4968-8778-695a4b3c2d1e",
        "1a2b3c4d-5e6f-4a7b-8c9d-0e1f2a3b4c5d",
    ];

    /// two copies of `page`, each changed by `change` as a different install, so a merge of
    /// them merges and does not take the shortcut for copies of the same bytes
    fn diverged(page: &Page, change: impl Fn(&mut PageMut<'_>)) -> [Page; 2] {
        INSTALLS.map(|install| {
            let mut copy = Page::read(&page.to_bytes()).unwrap();
            change(&mut copy.edit_as(InstallId::parse(install).unwrap()).unwrap());
            copy
        })
    }

    #[bench]
    fn read_5000_strokes(bencher: &mut Bencher) {
        let large = drawn(5_000);
        bencher.iter(|| black_box(BlocksPage::read(&large).unwrap()));
    }

    #[bench]
    fn resolve_5000_strokes(bencher: &mut Bencher) {
        let page = BlocksPage::read(&drawn(5_000)).unwrap();
        bencher.iter(|| black_box(page.resolve().unwrap().strokes().count()));
    }

    #[bench]
    fn write_5000_strokes(bencher: &mut Bencher) {
        let page = BlocksPage::read(&drawn(5_000)).unwrap();
        bencher.iter(|| black_box(page.to_bytes()));
    }

    /// two copies of 5000 strokes that each drew one more
    #[bench]
    fn merge_5000_strokes(bencher: &mut Bencher) {
        let large = Page::read(&drawn(5_000)).unwrap();
        let points = [0u8; 14 * 10];
        let [ours, theirs] = diverged(&large, |editing| {
            let stroke = EncodedStroke::new(
                Pen::Fineliner,
                Color::Black,
                PointBytes::packed(&points).unwrap(),
            );
            editing
                .drawing_layer()
                .unwrap()
                .add_stroke(At::End, &stroke)
                .unwrap();
        });
        bencher.iter(|| {
            let mut merged = ours.clone();
            merged.merge(&theirs).unwrap();
            black_box(merged)
        });
    }

    /// a page whose typed text is `items` items, each a character typed before all the others
    fn typed_backwards(items: usize) -> Page {
        let mut page = Page::blank(DeviceModel::Rm110);
        let install = InstallId::parse("5c3d2e1f-0a9b-4c8d-9e7f-6a5b4c3d2e1f").unwrap();
        let mut editing = page.edit_as(install).unwrap();
        let mut text = editing.text().or_create(DeviceModel::Rm110).unwrap();
        for _ in 0..items {
            text.insert(TextOffset::START, "e").unwrap();
        }
        Page::read(&page.to_bytes()).unwrap()
    }

    /// two copies of typed text of 10000 items that each typed one more
    #[bench]
    fn merge_text_of_10000_items(bencher: &mut Bencher) {
        let [ours, theirs] = diverged(&typed_backwards(10_000), |editing| {
            editing
                .text()
                .or_create(DeviceModel::Rm110)
                .unwrap()
                .insert(TextOffset::START, "e")
                .unwrap();
        });
        bencher.iter(|| {
            let mut merged = ours.clone();
            merged.merge(&theirs).unwrap();
            black_box(merged)
        });
    }

    #[bench]
    fn read_every_committed_page(bencher: &mut Bencher) {
        let committed = committed_pages();
        bencher.iter(|| {
            for bytes in &committed {
                black_box(Page::read(bytes).ok());
            }
        });
    }

    #[bench]
    fn read_and_write_every_committed_page(bencher: &mut Bencher) {
        let committed = committed_pages();
        bencher.iter(|| {
            for bytes in &committed {
                if let Ok(page) = Page::read(bytes) {
                    black_box(page.to_bytes());
                }
            }
        });
    }
}
