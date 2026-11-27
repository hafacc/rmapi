//! loading a library from any saved bytes: the first part is the snapshot (none when empty)
//! and the rest are log entries; it loads or is refused, never a panic, and one that loads
//! reads, saves, and compacts to a snapshot, and loads again from each to the same library

#![no_main]

use libfuzzer_sys::fuzz_target;
use rmapi::Bytes;
use rmapi::library::{Handles as _, Library, LibraryOptions, Place as _};
use rmapi::platform::{Platform as _, SavedState};
use rmapi_fuzz::{OfflinePlatform, block_on, offline_client_on};

fuzz_target!(|data: &[u8]| {
    let parts = rmapi_fuzz::split(data);
    let Some((snapshot, log)) = parts.split_first() else {
        return;
    };
    let snapshot = (!snapshot.is_empty()).then(|| Bytes::copy_from_slice(snapshot));
    let records = log
        .iter()
        .map(|part| Bytes::copy_from_slice(part))
        .collect();
    let platform = OfflinePlatform::holding(SavedState::new(snapshot, records));
    let Ok(library) = block_on(Library::load(
        offline_client_on(platform),
        &LibraryOptions::default(),
    )) else {
        return;
    };
    let _ = library.root().children().count();
    let _ = library.trash().children().count();
    let _ = library.entries().into_iter().count();
    let _ = library.conflicts().count();
    let pending = library.unsent();
    block_on(library.save()).expect("a library in memory saves");
    let logged = block_on(Library::load(
        offline_client_on(OfflinePlatform::holding(
            library.client().platform().state().saved_now(),
        )),
        &LibraryOptions::default(),
    ))
    .expect("a saved library loads");
    assert!(rmapi::fuzzing::same_items(&logged, &library));
    block_on(rmapi::fuzzing::compact(&library)).expect("a library in memory compacts");
    let saved = library.client().platform().state().saved_now();
    assert!(
        saved.records().is_empty(),
        "a snapshot replaces the records"
    );
    let reopened = block_on(Library::load(
        offline_client_on(OfflinePlatform::holding(saved)),
        &LibraryOptions::default(),
    ))
    .expect("a snapshot loads");
    assert!(rmapi::fuzzing::same_items(&reopened, &library));
    assert_eq!(reopened.unsent(), pending);
});
