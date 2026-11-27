//! how much memory a document made offline from a file costs, counted by the allocator

// one test per binary, since the counting allocator is the whole process's
#![cfg(all(feature = "native", feature = "library"))]
#![expect(clippy::unwrap_used, reason = "a failed unwrap fails the test")]

use rmapi::library::Handles as _;
use rmapi::library::Place as _;
use rmapi::library::{Library, LibraryOptions};
use rmapi::platform::Body;
use rmapi::platform::native::{NativeBody, NativePlatform, NativeStore};
use rmapi::platform::{Platform as _, Store as _};
use rmapi::{BodyKind, Client, ClientOptions, DocumentBody, DocumentOptions, SessionToken};
use std::io::Write as _;

#[global_allocator]
static ALLOCATOR: dhat::Alloc = dhat::Alloc;

/// thirty-two megabytes, many times the piece a file is copied by
const BODY_SIZE: usize = 32 * 1024 * 1024;

/// the account the library is kept for
fn account() -> rmapi::AccountId {
    rmapi::AccountId::new("auth0|an-account")
}

fn open(runtime: &tokio::runtime::Runtime, device: &std::path::Path) -> Library<NativePlatform> {
    let api = Client::from_session(
        NativePlatform::in_directory(
            device,
            &account(),
            rmapi::platform::native::NativeOptions::default(),
        ),
        SessionToken::parse("a.eyJkZXZpY2UtaWQiOiJhLWRldmljZSJ9.session").unwrap(),
        &ClientOptions::default(),
    );
    runtime
        .block_on(Library::load(api, &LibraryOptions::default()))
        .unwrap()
}

#[test]
fn a_file_made_into_a_document_offline_is_copied_into_the_store_without_being_read_whole() {
    let directory = std::env::temp_dir().join(format!("rmapi-rs-keep-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&directory);
    std::fs::create_dir_all(&directory).unwrap();
    let source = directory.join("big.pdf");
    let piece: Vec<u8> = (0..=250u8).cycle().take(1024 * 1024).collect();
    {
        let mut file = std::fs::File::create(&source).unwrap();
        for _ in 0..BODY_SIZE / piece.len() {
            file.write_all(&piece).unwrap();
        }
    }
    let device = directory.join("device");
    let runtime = tokio::runtime::Builder::new_current_thread()
        .build()
        .unwrap();
    let body = NativeBody::from_file(&source);
    let hash = runtime
        .block_on(NativePlatform::default().hash(Body::Given(&body)))
        .unwrap()
        .sha256();
    let size = BODY_SIZE as u64;

    let _profiler = dhat::Profiler::builder().testing().build();
    let library = open(&runtime, &device);
    let before = dhat::HeapStats::get();
    let id = runtime
        .block_on(library.root().create_document(
            "big",
            DocumentBody::Given {
                body: &body,
                kind: BodyKind::Pdf,
            },
            &DocumentOptions::default(),
        ))
        .unwrap()
        .id();
    let total = dhat::HeapStats::get().total_bytes - before.total_bytes;
    eprintln!("keeping a 32 MB file allocated {total} bytes");
    assert!(
        total < size / 8,
        "keeping a file of {size} bytes allocated {total}: it was read whole"
    );
    runtime.block_on(library.save()).unwrap();
    drop(library);

    let restarted = open(&runtime, &device);
    let document = restarted.document(id).unwrap();
    let file = document.body_file(Some(BodyKind::Pdf)).unwrap();
    assert_eq!((file.hash(), file.size()), (hash, size));
    let platform = restarted.client().platform();
    assert_eq!(
        runtime.block_on(platform.store().has(&[hash])).unwrap(),
        [true]
    );
    let NativeStore::Files(files) = platform.store() else {
        panic!("a platform made in a directory keeps files");
    };
    assert_eq!(std::fs::metadata(files.path_for(hash)).unwrap().len(), size);
    assert_eq!(
        std::fs::read_dir(device.join(account().storage_name()).join("blobs"))
            .unwrap()
            .count(),
        1,
        "the shard, and no temporary file beside it"
    );
    let _ = std::fs::remove_dir_all(&directory);
}
