//! how much memory a large body costs on its way up and down, counted by the allocator

// one test per binary, since the counting allocator is the whole process's
#![cfg(all(feature = "client", feature = "default-platform"))]
#![expect(
    clippy::unwrap_used,
    clippy::arithmetic_side_effects,
    clippy::indexing_slicing,
    clippy::unused_async_trait_impl,
    unreachable_pub,
    dead_code,
    reason = "a test, over an account shared with the benchmarks"
)]

#[path = "support/account.rs"]
mod account;

use account::{Account, block_on, session};
use rmapi::Bytes;
use rmapi::DocumentOptions;
use rmapi::{Destination, DocumentBody};

#[global_allocator]
static ALLOCATOR: dhat::Alloc = dhat::Alloc;

/// fifty megabytes, the largest body the benchmarks put
const BODY_SIZE: usize = 50 * 1024 * 1024;

/// what `run` allocated, in bytes, all told and at most at once above where it started
fn allocated<T>(run: impl FnOnce() -> T) -> (T, u64, u64) {
    let before = dhat::HeapStats::get();
    let value = run();
    let after = dhat::HeapStats::get();
    let total = after.total_bytes - before.total_bytes;
    let peak = (after.max_bytes as u64).saturating_sub(before.curr_bytes as u64);
    (value, total, peak)
}

#[test]
fn a_large_body_is_never_copied_on_its_way_up_or_down() {
    let _profiler = dhat::Profiler::builder().testing().build();
    let client = session(&Account::new());
    let body: Bytes = (0..BODY_SIZE)
        .map(|index| u8::try_from(index % 251).unwrap())
        .collect::<Vec<u8>>()
        .into();
    let size = BODY_SIZE as u64;

    let (item, total, peak) = allocated(|| {
        block_on(client.create_document(
            "big",
            DocumentBody::Given {
                body: &body,
                kind: rmapi::BodyKind::Pdf,
            },
            Destination::Root,
            &DocumentOptions::default(),
        ))
        .unwrap()
    });
    eprintln!("a 50 MB put allocated {total} bytes, {peak} at most at once");
    assert!(
        total < size / 8,
        "putting a body of {size} bytes allocated {total}: it was copied"
    );

    let (read, total, peak) =
        allocated(|| block_on(client.body(item, Some(rmapi::BodyKind::Pdf))).unwrap());
    eprintln!("a 50 MB read allocated {total} bytes, {peak} at most at once");
    assert_eq!(read.1.len(), BODY_SIZE);
    assert!(
        total < size / 8,
        "reading a body of {size} bytes allocated {total}: it was copied again"
    );
}
