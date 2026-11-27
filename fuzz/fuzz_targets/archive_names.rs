//! an archive built from arbitrary entry names and bodies, restored as a document: refused
//! or sent, never a panic, and refused before anything is sent when an entry's name could
//! not be one field of an index
//!
//! The bytes of the `archive` target rarely pass the zip's own checks, so this one zips
//! what it is given.

#![no_main]

use arbitrary::Arbitrary;
use libfuzzer_sys::fuzz_target;
use rmapi::{ArchiveOptions, Error, ImportError};
use std::io::{Cursor, Write as _};
use zip::write::SimpleFileOptions;
use zip::{CompressionMethod, ZipWriter};

const METADATA: &str = r#"{"deleted":false,"lastModified":"1","metadatamodified":false,"modified":false,"parent":"","pinned":false,"synced":true,"type":"DocumentType","version":1,"visibleName":"seed"}"#;

#[derive(Debug, Arbitrary)]
enum Name {
    Metadata,
    Content,
    Page,
    Pdf,
    /// after the item's id
    Rest(String),
    /// the whole name
    Whole(String),
}

#[derive(Debug, Arbitrary)]
struct Entry {
    name: Name,
    /// its bytes, or valid metadata when absent
    body: Option<Vec<u8>>,
    deflated: bool,
}

impl Entry {
    fn name(&self) -> String {
        match &self.name {
            Name::Metadata => "old.metadata".to_owned(),
            Name::Content => "old.content".to_owned(),
            Name::Page => "old/3f2504e0-4f89-41d3-9a0c-0305e82c3301.rm".to_owned(),
            Name::Pdf => "old.pdf".to_owned(),
            Name::Rest(rest) => format!("old{rest}"),
            Name::Whole(name) => name.clone(),
        }
    }
}

fn zipped(entries: &[Entry]) -> Option<Vec<u8>> {
    let mut zip = ZipWriter::new(Cursor::new(Vec::new()));
    for entry in entries {
        let method = if entry.deflated {
            CompressionMethod::Deflated
        } else {
            CompressionMethod::Stored
        };
        let options = SimpleFileOptions::default().compression_method(method);
        zip.start_file(entry.name(), options).ok()?;
        zip.write_all(entry.body.as_deref().unwrap_or(METADATA.as_bytes()))
            .ok()?;
    }
    Some(zip.finish().ok()?.into_inner())
}

/// whether an entry is named for the archive's item with something an index line cannot hold
fn unusable(names: &[String]) -> bool {
    let Some(id) = names.iter().find_map(|name| name.strip_suffix(".metadata")) else {
        return false;
    };
    // a name that ends in a slash is a directory, which the restore passes over
    let files = names.iter().filter(|name| !name.ends_with(['/', '\\']));
    files.into_iter().any(|name| {
        name.strip_prefix(id)
            .is_some_and(|rest| rest.contains(|found: char| found == ':' || found.is_control()))
    })
}

fuzz_target!(|entries: Vec<Entry>| {
    let Some(archive) = zipped(&entries) else {
        return;
    };
    let names: Vec<String> = entries.iter().map(Entry::name).collect();
    let client = rmapi_fuzz::offline_client();
    let options = ArchiveOptions::default();
    let restored = client.create_document_from_archive(&archive, &options);
    match rmapi_fuzz::block_on(restored) {
        Ok(_) => panic!("an archive was committed with no network"),
        Err(ImportError::Archive(_) | ImportError::Account(Error::Validation(_))) => {}
        Err(ImportError::Account(Error::Transport(_))) => assert!(
            !unusable(&names),
            "an entry name an index cannot hold was staged: {names:?}"
        ),
        Err(other) => panic!("an archive failed in a way it cannot: {other}"),
    }
});
