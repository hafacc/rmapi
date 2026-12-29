//! any `.rm` page: whatever reads writes back byte for byte, and a version 6 page resolves
//! or says why not

#![no_main]

use libfuzzer_sys::fuzz_target;
use rmapi::files::page::Page;
use rmapi::files::page::blocks::BlocksPage;
use rmapi::files::page::blocks::NodeItem;
// linked for the clock and randomness it gives rmapi
use rmapi_fuzz as _;

fuzz_target!(|data: &[u8]| {
    let Ok(page) = Page::read(data) else {
        return;
    };
    assert_eq!(page.to_bytes(), data, "a page wrote back changed");
    if page.legacy().is_some() {
        return;
    }
    // compared as bytes, since a point can be a NaN
    let scene = BlocksPage::read(data).expect("a version 6 page reads as one");
    assert_eq!(scene.to_bytes(), data);
    if let Ok(resolved) = scene.resolve() {
        let _ = resolved.strokes();
        let mut nodes = vec![&resolved.root];
        while let Some(layer) = nodes.pop() {
            let sequence = scene
                .sequence(layer.id)
                .expect("a resolved layer has an order");
            let shown = layer.items.len();
            assert!(
                sequence.len() >= shown,
                "a layer shows more than its sequence"
            );
            for item in &layer.items {
                if let NodeItem::Node(nested) = item {
                    nodes.push(nested);
                }
            }
        }
    }
});
