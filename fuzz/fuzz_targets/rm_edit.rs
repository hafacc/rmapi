//! editing any version 6 page as a new install: no panic, the edited page writes and reads
//! back to the same bytes, and a page that resolved still resolves

#![no_main]

use libfuzzer_sys::fuzz_target;
use rmapi::files::page::blocks::CrdtId;
use rmapi::files::page::blocks::{BlocksPage, Stroke};
use rmapi::files::page::blocks::{PackedPoint, Points};
use rmapi::files::page::{At, Color, Page, Pen, Slot};
// linked for the clock and randomness it gives rmapi
use rmapi_fuzz as _;

const INSTALL: &str = "5c3d2e1f-0a9b-4c8d-9e7f-6a5b4c3d2e1f";

fn stroke(x: f32) -> Stroke {
    let mut stroke = Stroke::new(
        Pen::from_code(17),
        Color::from_code(0),
        Points::Packed(vec![PackedPoint {
            x,
            y: 1.0,
            speed: 40,
            width: 16,
            direction: 128,
            pressure: 204,
        }]),
    );
    stroke.thickness_scale = 2.0;
    stroke.timestamp_id = Some(CrdtId::new(0, 1));
    stroke
}

fuzz_target!(|data: &[u8]| {
    let Ok(page) = BlocksPage::read(data) else {
        return;
    };
    let resolved = page.resolve().is_ok();
    let Ok(mut live) = Page::read(data) else {
        return;
    };
    // the first and last item each layer shows, before anything is added
    let ends: Vec<(usize, Slot)> = live
        .layers()
        .enumerate()
        .flat_map(|(index, layer)| {
            let strokes = layer.strokes().map(|stroke| stroke.slot());
            let shown: Vec<Slot> = strokes
                .chain(layer.highlights().map(|highlight| highlight.slot()))
                .collect();
            let ends = shown
                .first()
                .copied()
                .into_iter()
                .chain(shown.last().copied());
            ends.map(move |slot| (index, slot)).collect::<Vec<_>>()
        })
        .collect();
    let Ok(mut edit) = live.edit_as(rmapi::files::page::InstallId::parse(INSTALL).expect("a uuid"))
    else {
        return;
    };
    if let Ok(mut layer) = edit.add_layer("fuzz") {
        let _ = layer.add_stroke_from(At::End, &stroke(1.0));
        let _ = layer.rename("renamed");
        let _ = layer.set_visible(false);
    }
    if resolved {
        if let Some(mut layer) = nth_layer(&mut edit, 0) {
            let _ = layer.add_stroke_from(At::Start, &stroke(2.0));
            let _ = layer.add_stroke_from(At::End, &stroke(3.0));
        }
        for (index, slot) in ends {
            if let Some(mut layer) = nth_layer(&mut edit, index) {
                let _ = layer.add_stroke_from(At::After(slot), &stroke(4.0));
                let _ = layer.erase([slot]);
            }
        }
    }
    let bytes = live.to_bytes();
    let reread = BlocksPage::read(&bytes).expect("an edited page reads");
    assert_eq!(
        reread.to_bytes(),
        bytes,
        "an edited page wrote back changed"
    );
    if resolved && let Err(error) = reread.resolve() {
        panic!("a page that resolved does not after an edit: {error}");
    }
});

/// the layer at `index` of the page's layers, to edit
fn nth_layer<'edit>(
    edit: &'edit mut rmapi::files::page::PageMut<'_>,
    index: usize,
) -> Option<rmapi::files::page::LayerMut<'edit>> {
    let layer = edit.page().layers().nth(index)?.id();
    edit.layer(layer)
}
