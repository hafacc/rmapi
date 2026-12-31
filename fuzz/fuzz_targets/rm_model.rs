//! holding any version 6 page in the live model: no panic, it writes back to its own bytes,
//! it shows what `resolve` shows, and after edits it still reads back and orders every
//! layer as `resolve` does

#![no_main]

use libfuzzer_sys::fuzz_target;
use rmapi::files::page::blocks::BlocksPage;
use rmapi::files::page::blocks::{CrdtId, NodeItem};
use rmapi::files::page::{At, Color, EncodedStroke, Page, Pen, PointBytes, Shown, Slot};
use rmapi::fuzzing::{page_id_of, page_items, page_layer_node, page_sequence};
// linked for the clock and randomness it gives rmapi
use rmapi_fuzz as _;

const INSTALL: &str = "5c3d2e1f-0a9b-4c8d-9e7f-6a5b4c3d2e1f";

/// each layer the root shows, with the ids it shows
fn shown_by_resolve(page: &BlocksPage) -> Option<Vec<(CrdtId, Vec<CrdtId>)>> {
    let scene = page.resolve().ok()?;
    Some(
        scene
            .layers()
            .map(|layer| {
                let items = layer
                    .items
                    .iter()
                    .filter_map(|item| match item {
                        NodeItem::Stroke { id, .. }
                        | NodeItem::Highlight { id, .. }
                        | NodeItem::Text { id, .. } => Some(*id),
                        NodeItem::Node(inner) => Some(inner.id),
                        _ => None,
                    })
                    .collect();
                (layer.id, items)
            })
            .collect(),
    )
}

fn shown_live(page: &Page) -> Vec<(CrdtId, Vec<CrdtId>)> {
    page_items(page, CrdtId::ROOT)
        .into_iter()
        .filter_map(|item| match item {
            Shown::Node(layer) => page_layer_node(page, layer),
            _ => None,
        })
        .map(|layer| {
            let items = page_items(page, layer)
                .into_iter()
                .filter_map(|item| match item {
                    Shown::Node(inner) => page_layer_node(page, inner),
                    Shown::Stroke(slot) | Shown::Highlight(slot) | Shown::Text(slot) => {
                        page_id_of(page, slot)
                    }
                    _ => None,
                })
                .collect();
            (layer, items)
        })
        .collect()
}

/// every layer's order, restricted to the ids the codec orders, is the codec's
fn check_orders(page: &Page) {
    let bytes = page.to_bytes();
    let scene = BlocksPage::read(&bytes).expect("a live page writes a page");
    for (layer, _) in shown_live(page) {
        let Ok(expected) = scene.sequence(layer) else {
            continue;
        };
        let ours: Vec<CrdtId> = page_sequence(page, layer)
            .into_iter()
            .filter(|id| expected.contains(id))
            .collect();
        assert_eq!(ours, expected, "layer {layer} is ordered otherwise");
    }
}

fuzz_target!(|data: &[u8]| {
    let Ok(mut page) = Page::read(data) else {
        return;
    };
    assert!(page.to_bytes() == data, "a page wrote back changed");
    if page.legacy().is_some() {
        return;
    }
    let scene = BlocksPage::read(data).expect("a live page is a page");
    let resolved = shown_by_resolve(&scene);
    if page.is_read_only() {
        return;
    }
    assert_eq!(
        Some(shown_live(&page)),
        resolved,
        "the page shows otherwise"
    );
    check_orders(&page);
    let Ok(mut edit) = page.edit_as(rmapi::files::page::InstallId::parse(INSTALL).expect("a uuid"))
    else {
        return;
    };
    let points = PointBytes::packed(&[0; 28]).expect("whole points");
    let mut stroke = EncodedStroke::new(Pen::Fineliner2, Color::Black, points);
    stroke.thickness_scale = 2.0;
    for index in 0..edit.page().layers().count() {
        let shown: Vec<Slot> = edit
            .page()
            .layers()
            .nth(index)
            .into_iter()
            .flat_map(|layer| {
                let strokes = layer.strokes().map(|stroke| stroke.slot());
                strokes.chain(layer.highlights().map(|highlight| highlight.slot()))
            })
            .take(4)
            .collect();
        let Some(mut layer) = nth_layer(&mut edit, index) else {
            continue;
        };
        let _ = layer.add_stroke(At::Start, &stroke);
        let _ = layer.add_stroke(At::End, &stroke);
        for slot in shown {
            let _ = layer.add_stroke(At::After(slot), &stroke);
            let _ = layer.erase([slot]);
        }
    }
    if let Ok(mut layer) = edit.add_layer("fuzz") {
        let _ = layer.add_stroke(At::End, &stroke);
    }
    let bytes = page.to_bytes();
    let again = Page::read(&bytes).expect("an edited page reads");
    assert!(
        again.to_bytes() == bytes,
        "an edited page wrote back changed"
    );
    assert!(
        BlocksPage::read(&bytes)
            .expect("an edited page reads")
            .resolve()
            .is_ok(),
        "an edited page does not resolve"
    );
    check_orders(&page);
});

/// the layer at `index` of the page's layers, to edit
fn nth_layer<'edit>(
    edit: &'edit mut rmapi::files::page::PageMut<'_>,
    index: usize,
) -> Option<rmapi::files::page::LayerMut<'edit>> {
    let layer = edit.page().layers().nth(index)?.id();
    edit.layer(layer)
}
