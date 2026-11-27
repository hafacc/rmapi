//! merging any two pages: no panic, both orders merge or neither does, and where they do
//! they agree, the result writes back exactly, and merging it with itself changes nothing;
//! and merging the first into the second as the library merges a copy into the account's,
//! with the copy's authors moved first, gives a page that writes back exactly

#![no_main]

use libfuzzer_sys::fuzz_target;
use rmapi::files::page::blocks::BlockBody;
use rmapi::files::page::blocks::BlocksPage;
use rmapi::fuzzing::merge_pages;

/// a page's bytes with its text box set aside, which a merge takes from its first side
/// where neither stamps its width
fn unboxed(page: &BlocksPage) -> Vec<u8> {
    let mut page = page.clone();
    for block in &mut page.blocks {
        if let BlockBody::RootText(text) = &mut block.body {
            (text.pos_x, text.pos_y, text.width) = (0.0, 0.0, 0.0);
            text.stamped_width = None;
        }
    }
    page.to_bytes()
}

fuzz_target!(|data: &[u8]| {
    let parts = rmapi_fuzz::split(data);
    let [ours, theirs] = parts.as_slice() else {
        return;
    };
    let one = merge_pages(ours, theirs);
    let other = merge_pages(theirs, ours);
    assert_eq!(
        one.is_ok(),
        other.is_ok(),
        "one order merges and the other does not: {one:?} {other:?}"
    );
    if let (Ok(one), Ok(other)) = (&one, &other) {
        let bytes = one.to_bytes();
        assert!(
            unboxed(one) == unboxed(other),
            "the merge is not commutative"
        );
        let reread = BlocksPage::read(&bytes).expect("a merged page reads");
        assert_eq!(reread.to_bytes(), bytes, "a merged page wrote back changed");
        let again = merge_pages(&bytes, &bytes).expect("a merged page merges with itself");
        assert_eq!(again.to_bytes(), bytes, "the merge is not idempotent");
    }
    if let Some(merged) = rmapi::fuzzing::library_merge(ours, theirs) {
        let reread = BlocksPage::read(&merged).expect("a merged page reads");
        assert!(
            reread.to_bytes() == merged,
            "a merged page wrote back changed"
        );
    }
});
