//! every file the account holds besides pages, and the tokens: read or refused, what reads
//! writes back to itself, and two copies of a sidecar merged both ways, plain or with timed
//! edits made on each, never a panic

#![no_main]

use libfuzzer_sys::fuzz_target;
use rmapi::files::{Content, Metadata, PageData, PageHighlights, PageMetadata};
use rmapi::{DeviceToken, SessionToken};
use rmapi_fuzz::files::{
    KINDS, SidedEdit, content_round_trip, edit_highlights, edit_page_data, edit_page_metadata,
    edits, make_edits,
};

/// what a file type the target reads gives it: its reader, writer, merge and edits
trait Sidecar: Clone + Sized {
    fn read(bytes: &[u8]) -> Option<Self>;
    fn bytes(&self) -> Vec<u8>;
    fn merge_onto(&mut self, newer: &Self);
    fn edit(&mut self, other: &Self, edit: &rmapi_fuzz::files::Edit);
}

impl Sidecar for PageMetadata {
    fn read(bytes: &[u8]) -> Option<Self> {
        Self::parse(bytes).ok()
    }
    fn bytes(&self) -> Vec<u8> {
        self.to_bytes()
    }
    fn merge_onto(&mut self, newer: &Self) {
        self.merge(newer);
    }
    fn edit(&mut self, other: &Self, edit: &rmapi_fuzz::files::Edit) {
        edit_page_metadata(self, other, edit);
    }
}

impl Sidecar for PageHighlights {
    fn read(bytes: &[u8]) -> Option<Self> {
        Self::parse(bytes).ok()
    }
    fn bytes(&self) -> Vec<u8> {
        self.to_bytes()
    }
    fn merge_onto(&mut self, newer: &Self) {
        self.merge(newer);
    }
    fn edit(&mut self, other: &Self, edit: &rmapi_fuzz::files::Edit) {
        edit_highlights(self, other, edit);
    }
}

impl Sidecar for PageData {
    fn read(bytes: &[u8]) -> Option<Self> {
        Self::read(bytes).ok()
    }
    fn bytes(&self) -> Vec<u8> {
        self.to_bytes()
    }
    fn merge_onto(&mut self, newer: &Self) {
        self.merge(newer);
    }
    fn edit(&mut self, other: &Self, edit: &rmapi_fuzz::files::Edit) {
        edit_page_data(self, other, edit);
    }
}

/// `one` written and read back, which must write the same bytes
fn round_trip<S: Sidecar>(one: &S) {
    let written = one.bytes();
    let again = S::read(&written).expect("a written file reads");
    assert_eq!(again.bytes(), written, "a file changed writing back");
}

/// `one` and `other` merged both ways, plain and then with `edits` made on them
fn merges<S: Sidecar>(one: &S, other: &S, edits: &[SidedEdit]) {
    for (ours, newer) in [(one, other), (other, one)] {
        let mut merged = ours.clone();
        merged.merge_onto(newer);
        assert_eq!(
            merged.bytes(),
            newer.bytes(),
            "a merge with no edits is the newer copy"
        );
        let (mut ours, mut newer) = (ours.clone(), newer.clone());
        make_edits((&mut ours, &mut newer), edits, S::edit);
        ours.merge_onto(&newer);
        round_trip(&ours);
    }
}

/// every reader of `S` run on `parts`, and the first two that read merged
fn check<S: Sidecar>(parts: &[&[u8]], edits: &[SidedEdit]) {
    let read: Vec<S> = parts.iter().filter_map(|part| S::read(part)).collect();
    for one in &read {
        round_trip(one);
    }
    if let [one, other, ..] = read.as_slice() {
        merges(one, other, edits);
    }
}

fuzz_target!(|data: &[u8]| {
    let parts = rmapi_fuzz::split(data);
    for part in &parts {
        if let Ok(text) = std::str::from_utf8(part) {
            let _ = DeviceToken::parse(text);
            let _ = SessionToken::parse(text);
        }
        if let Ok(metadata) = Metadata::parse(part) {
            let written = metadata.to_bytes();
            let again = Metadata::parse(&written).expect("written metadata reads");
            assert_eq!(again.to_bytes(), written, "metadata changed writing back");
        }
        for kind in KINDS {
            if let Ok(content) = Content::parse(part, kind, 0, rmapi::files::PageIdSeed::random()) {
                content_round_trip(&content, kind);
            }
        }
    }
    let (files, edits) = match parts.split_last() {
        Some((last, files)) if parts.len() > 2 => (files, edits(last)),
        _ => (parts.as_slice(), Vec::new()),
    };
    check::<PageMetadata>(files, &edits);
    check::<PageHighlights>(files, &edits);
    check::<PageData>(files, &edits);
});
