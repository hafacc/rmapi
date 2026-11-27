//! the core over a simulated network, counting platform calls, requests and time
//!
//! The network is a home connection to a cloud bucket, with 80 ms round trips, 25% jitter,
//! 50 Mbit/s and sixteen requests in flight. It runs on tokio's paused clock.
//!
//! ```sh
//! cargo bench --features bindings --bench network
//! ```

#![expect(
    clippy::arithmetic_side_effects,
    clippy::indexing_slicing,
    clippy::missing_assert_message,
    clippy::unwrap_used,
    clippy::print_stdout,
    reason = "a benchmark"
)]

#[expect(
    dead_code,
    unreachable_pub,
    clippy::unused_async_trait_impl,
    reason = "an account shared with the allocation test, whose platform calls are async"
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

use account::{Account, AccountEnv, Network, block_on, block_on_paused, session_over};
use futures_util::future::join_all;
use rmapi::Bytes;
use rmapi::ClientFiles as _;
use rmapi::DocumentBody;
use rmapi::library::Handles as _;
use rmapi::library::Library;
use rmapi::{Client, DocumentOptions};
use std::time::{Duration, Instant};
use support::body;

/// one operation's figures
struct Figures {
    crossings: usize,
    requests: usize,
    store_calls: usize,
    network: Duration,
    processor: Duration,
}

/// run `operation` on a paused clock, with the counts starting at zero
fn measure<T>(client: &Client<AccountEnv>, operation: impl AsyncFnOnce() -> T) -> (T, Figures) {
    block_on_paused(async {
        client.platform().counts.take();
        let started = tokio::time::Instant::now();
        let processor = Instant::now();
        let value = operation().await;
        let processor = processor.elapsed();
        let network = started.elapsed();
        let (crossings, requests, store_calls) = client.platform().counts.take();
        (
            value,
            Figures {
                crossings,
                requests,
                store_calls,
                network,
                processor,
            },
        )
    })
}

fn print(name: &str, figures: &Figures) {
    println!(
        "| {name} | {} | {} | {} | {:.0} ms | {:.1} ms |",
        figures.crossings,
        figures.requests,
        figures.store_calls,
        figures.network.as_secs_f64() * 1_000.0,
        figures.processor.as_secs_f64() * 1_000.0,
    );
}

fn list(items: usize, network: Network) {
    let account = Account::seeded(items);
    let client = session_over(&account, network);
    let (count, figures) = measure(&client, async || {
        let refs = client.list_refs().await.unwrap();
        join_all(refs.map(|item| client.metadata(item)))
            .await
            .into_iter()
            .flatten()
            .count()
    });
    assert_eq!(count, items);
    print(&format!("list {items} items with metadata"), &figures);
}

fn upload(megabytes: usize, network: Network) {
    let account = Account::seeded(1_400);
    let client = session_over(&account, network);
    let pdf = Bytes::from(body(megabytes));
    let ((), figures) = measure(&client, async || {
        client
            .create_document(
                "big",
                DocumentBody::Given {
                    body: &pdf,
                    kind: rmapi::BodyKind::Pdf,
                },
                rmapi::Destination::Root,
                &DocumentOptions::default(),
            )
            .await
            .unwrap();
    });
    print(&format!("put a {megabytes} MB pdf"), &figures);
}

fn sync(items: usize, network: Network) {
    let account = Account::seeded(items);
    let client = session_over(&account, network);
    let library = block_on(Library::load(
        client,
        &rmapi::library::LibraryOptions::default(),
    ))
    .unwrap();
    let ((), figures) = measure(library.client(), async || {
        library
            .sync(&rmapi::library::SyncOptions::default())
            .await
            .unwrap();
    });
    print(&format!("first sync of {items} items"), &figures);

    let ids: Vec<_> = library
        .entries()
        .iter()
        .map(|entry| entry.id())
        .take(20)
        .collect();
    let ((), figures) = measure(library.client(), async || {
        for id in &ids {
            library.entry(*id).unwrap().rename("renamed").unwrap();
        }
        library
            .sync(&rmapi::library::SyncOptions::default())
            .await
            .unwrap();
    });
    print(&format!("sync 20 renames of {items} items"), &figures);
}

fn notification(network: Network) {
    let account = Account::seeded(100);
    let listener = session_over(&account, network);
    let writer = session_over(&account, network);
    let ((), figures) = measure(&listener, async || {
        let mut notifications = listener.notifications();
        let folder = async {
            // after the socket is open, as a write from another device would come
            tokio::time::sleep(Duration::from_millis(500)).await;
            writer
                .create_folder("new", rmapi::Destination::Root)
                .await
                .unwrap();
            tokio::time::Instant::now()
        };
        let (event, written) = futures_util::future::join(notifications.next(), folder).await;
        event.unwrap();
        let heard = tokio::time::Instant::now();
        assert!(heard >= written);
        listener.refresh().await.unwrap();
        listener.list_refs().await.unwrap();
    });
    print(
        "hear another device's write, then read the new root",
        &figures,
    );
}

fn main() {
    let network = Network::home();
    println!("| operation | crossings | requests | store calls | network | processor |");
    println!("|---|---|---|---|---|---|");
    list(1_400, network);
    list(5_000, network);
    upload(5, network);
    upload(50, network);
    sync(1_400, network);
    notification(network);
}
