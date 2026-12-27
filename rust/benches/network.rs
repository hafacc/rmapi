//! the core over a simulated network, counting platform calls, requests and time
//!
//! The operations, the network and the number of requests each operation must send are read
//! from `bench/network.json` at the repository's root, which the other languages' network
//! benchmarks share; a run fails when an operation sends any other number. The account is
//! the shared fake cloud's sample account, its notebooks drawn from `testdata/rm`. It runs on
//! tokio's paused clock.
//!
//! ```sh
//! cargo bench --features bindings,testing --bench network
//! ```

#![expect(
    clippy::arithmetic_side_effects,
    clippy::indexing_slicing,
    clippy::missing_assert_message,
    clippy::unwrap_used,
    clippy::expect_used,
    clippy::panic,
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
use serde_json::Value;
use std::path::Path;
use std::time::{Duration, Instant};
use support::body;

/// one operation's figures
struct Figures {
    /// calls into the measured client's platform that carried requests
    crossings: usize,
    /// requests the account saw, from every client, however they were batched
    requests: u64,
    /// calls into the measured client's store
    store_calls: usize,
    network: Duration,
    processor: Duration,
}

/// run `operation` on a paused clock, with the counts starting at zero
fn measure<T>(client: &Client<AccountEnv>, operation: impl AsyncFnOnce() -> T) -> (T, Figures) {
    let cloud = &client.platform().account.0;
    block_on_paused(async {
        client.platform().counts.take();
        cloud.reset_traffic();
        let started = tokio::time::Instant::now();
        let processor = Instant::now();
        let value = operation().await;
        let processor = processor.elapsed();
        let network = started.elapsed();
        let (crossings, _, store_calls) = client.platform().counts.take();
        let requests = cloud.traffic().requests;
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

/// the network `bench/network.json` describes
fn network_of(described: &Value) -> Network {
    Network {
        round_trip: Duration::from_millis(described["round_trip_ms"].as_u64().unwrap()),
        jitter: described["jitter"].as_f64().unwrap(),
        bandwidth: described["bytes_per_second"].as_u64().unwrap(),
        concurrency: usize::try_from(described["in_flight"].as_u64().unwrap()).unwrap(),
    }
}

/// the sample account of `items` items, its notebooks drawn from the pages of `testdata/rm`
fn sample(items: u64, pages: &[Vec<u8>]) -> Account {
    let pages: Vec<&[u8]> = pages.iter().map(Vec::as_slice).collect();
    Account::sample(u32::try_from(items).unwrap(), &pages)
}

fn list(account: &Account, network: Network) -> Figures {
    let client = session_over(account, network);
    let items = account.0.items().len();
    let (count, figures) = measure(&client, async || {
        let refs = client.list_refs().await.unwrap();
        join_all(refs.map(|item| client.metadata(item)))
            .await
            .into_iter()
            .flatten()
            .count()
    });
    assert_eq!(count, items);
    figures
}

fn put(account: &Account, network: Network, megabytes: usize) -> Figures {
    let client = session_over(account, network);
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
    account.drop_large(1024 * 1024);
    figures
}

fn library(account: &Account, network: Network) -> Library<AccountEnv> {
    block_on(Library::load(
        session_over(account, network),
        &rmapi::library::LibraryOptions::default(),
    ))
    .unwrap()
}

fn first_sync(library: &Library<AccountEnv>) -> Figures {
    let ((), figures) = measure(library.client(), async || {
        library
            .sync(&rmapi::library::SyncOptions::default())
            .await
            .unwrap();
    });
    figures
}

fn renames(library: &Library<AccountEnv>, renames: usize) -> Figures {
    let ids: Vec<_> = library
        .entries()
        .iter()
        .map(|entry| entry.id())
        .take(renames)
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
    figures
}

fn notification(account: &Account, network: Network) -> Figures {
    let listener = session_over(account, network);
    let writer = session_over(account, network);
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
        let heard = async {
            // the first is of the socket's open
            notifications.next().await.unwrap();
            notifications.next().await.unwrap();
        };
        let ((), written) = futures_util::future::join(heard, folder).await;
        let heard = tokio::time::Instant::now();
        assert!(heard >= written);
        listener.refresh().await.unwrap();
        listener.list_refs().await.unwrap();
    });
    figures
}

/// the figures of the operation `described` names
fn run(described: &Value, network: Network, pages: &[Vec<u8>]) -> Figures {
    let account = sample(described["items"].as_u64().unwrap(), pages);
    match described["run"].as_str().unwrap() {
        "list" => list(&account, network),
        "put" => {
            let megabytes = usize::try_from(described["megabytes"].as_u64().unwrap()).unwrap();
            put(&account, network, megabytes)
        }
        "first_sync" => first_sync(&library(&account, network)),
        "renames" => {
            let library = library(&account, network);
            first_sync(&library);
            let count = usize::try_from(described["renames"].as_u64().unwrap()).unwrap();
            renames(&library, count)
        }
        "notification" => notification(&account, network),
        other => panic!("no operation {other}"),
    }
}

fn main() {
    let root = Path::new(env!("CARGO_MANIFEST_DIR")).join("..");
    let shared: Value = serde_json::from_slice(
        &std::fs::read(root.join("bench/network.json")).expect("bench/network.json"),
    )
    .unwrap();
    let mut names: Vec<_> = std::fs::read_dir(root.join("testdata/rm"))
        .unwrap()
        .map(|entry| entry.unwrap().path())
        .filter(|path| path.extension().is_some_and(|extension| extension == "rm"))
        .collect();
    names.sort();
    let pages: Vec<Vec<u8>> = names
        .iter()
        .map(|path| std::fs::read(path).unwrap())
        .collect();
    let network = network_of(&shared["network"]);

    println!("| operation | crossings | requests | store calls | network | processor |");
    println!("|---|---|---|---|---|---|");
    let mut differing = Vec::new();
    for described in shared["operations"].as_array().unwrap() {
        let name = described["name"].as_str().unwrap();
        let figures = run(described, network, &pages);
        println!(
            "| {name} | {} | {} | {} | {:.0} ms | {:.1} ms |",
            figures.crossings,
            figures.requests,
            figures.store_calls,
            figures.network.as_secs_f64() * 1_000.0,
            figures.processor.as_secs_f64() * 1_000.0,
        );
        let expected = described["requests"].as_u64().unwrap();
        if figures.requests != expected {
            differing.push(format!(
                "{name}: {} requests, bench/network.json says {expected}",
                figures.requests
            ));
        }
    }
    assert!(
        differing.is_empty(),
        "request counts differ from bench/network.json:\n{}",
        differing.join("\n")
    );
}
