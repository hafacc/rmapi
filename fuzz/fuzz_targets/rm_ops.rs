//! any bytes read as edit ops and applied to any page, as the library replays its log: no
//! panic, an op reads back from its own bytes, a refused op changes nothing, and the page
//! still writes and reads back to the same bytes
//!
//! The input is a page, then each op after a separator.

#![no_main]

use libfuzzer_sys::fuzz_target;
use rmapi::files::page::Page;
use rmapi::files::page::blocks::BlocksPage;
use rmapi::fuzzing::Op;

fuzz_target!(|data: &[u8]| {
    let parts = rmapi_fuzz::split(data);
    let Some((page, ops)) = parts.split_first() else {
        return;
    };
    let Ok(mut live) = Page::read(page) else {
        return;
    };
    for bytes in ops.iter().take(64) {
        let Some(op) = Op::from_bytes(bytes) else {
            continue;
        };
        let written = op.to_bytes();
        let reread = Op::from_bytes(&written).expect("a written op reads");
        assert!(
            reread.to_bytes() == written,
            "an op read back wrote changed"
        );
        let before = live.to_bytes();
        if op.apply(&mut live) {
            let after = live.to_bytes();
            let blocks = BlocksPage::read(&after).expect("an edited page reads");
            assert!(
                blocks.to_bytes() == after,
                "an edited page wrote back changed"
            );
        } else {
            assert!(live.to_bytes() == before, "a refused op changed the page");
        }
    }
});
