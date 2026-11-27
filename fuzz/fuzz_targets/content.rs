//! any `.content` and `.metadata` as the account holds them: read or refused, what reads
//! writes back to itself, a three-way `.content` merge neither panics nor depends on which
//! side is which, and timed edits made on two copies merge into a file that reads back

#![no_main]

use libfuzzer_sys::fuzz_target;
use rmapi::files::{Content, Metadata};
use rmapi::fuzzing::{merge_content, merge_page_lists};
use rmapi_fuzz::files::{
    KINDS, content_round_trip, edit_content, edit_metadata, edits, make_edits,
};

fuzz_target!(|data: &[u8]| {
    let parts = rmapi_fuzz::split(data);
    for part in &parts {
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
    let [base, ours, theirs, rest @ ..] = parts.as_slice() else {
        return;
    };
    let edits = match rest {
        [part, ..] => edits(part),
        [] => Vec::new(),
    };
    if let (Ok(mut ours), Ok(mut newer)) = (Metadata::parse(ours), Metadata::parse(theirs)) {
        make_edits((&mut ours, &mut newer), &edits, edit_metadata);
        ours.merge(&newer);
        let written = ours.to_bytes();
        let again = Metadata::parse(&written).expect("merged metadata reads");
        assert_eq!(
            again.to_bytes(),
            written,
            "merged metadata changed writing back"
        );
    }
    for kind in KINDS {
        let parse = |bytes: &[u8], read_at| {
            Content::parse(bytes, kind, read_at, rmapi::files::PageIdSeed::random()).ok()
        };
        let base = parse(base, 0);
        let (Some(ours), Some(theirs)) = (parse(ours, 1), parse(theirs, 2)) else {
            continue;
        };
        let one = merge_content(base.as_ref(), (&ours, 1), (&theirs, 2));
        let other = merge_content(base.as_ref(), (&theirs, 2), (&ours, 1));
        assert_eq!(one.is_ok(), other.is_ok(), "{one:?} {other:?}");
        if let (Ok(one), Ok(other)) = (&one, &other) {
            assert_eq!(one.0, other.0, "the merge depends on the side");
            let mut overwritten: Vec<&str> = one.1.iter().collect();
            let mut others: Vec<&str> = other.1.iter().collect();
            overwritten.sort_unstable();
            others.sort_unstable();
            assert_eq!(overwritten, others);
        }
        let pages = |content: &Content| {
            content
                .as_document()
                .and_then(|document| document.page_list().cloned())
        };
        if let (Some(ours), Some(theirs)) = (pages(&ours), pages(&theirs)) {
            let one = merge_page_lists(&ours, &theirs);
            let other = merge_page_lists(&theirs, &ours);
            assert_eq!(one.is_ok(), other.is_ok(), "{one:?} {other:?}");
            if let (Ok(one), Ok(other)) = (one, other) {
                assert_eq!(one.0, other.0, "the page lists merge by side");
            }
            // the public merge yields our authors first, so it may depend on the side
            let _ = ours.clone().merge(&theirs);
            let _ = theirs.clone().merge(&ours);
        }
        let (mut ours, mut newer) = (ours, theirs);
        make_edits((&mut ours, &mut newer), &edits, edit_content);
        if ours.merge(&newer).is_ok() {
            content_round_trip(&ours, kind);
        }
    }
});
