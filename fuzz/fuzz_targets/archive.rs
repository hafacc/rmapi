//! any archive restored as a document: refused or sent, never a panic

#![no_main]

use libfuzzer_sys::fuzz_target;
use rmapi::{ArchiveOptions, Error, ImportError};

fuzz_target!(|data: &[u8]| {
    let client = rmapi_fuzz::offline_client();
    match rmapi_fuzz::block_on(
        client.create_document_from_archive(data, &ArchiveOptions::default()),
    ) {
        Ok(_) => panic!("an archive was committed with no network"),
        Err(
            ImportError::Archive(_)
            | ImportError::Account(Error::Validation(_) | Error::Transport(_)),
        ) => {}
        Err(other) => panic!("an archive failed in a way it cannot: {other}"),
    }
});
