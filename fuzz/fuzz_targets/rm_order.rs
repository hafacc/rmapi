//! the live model's incremental order against the toposort of the codec: strokes from
//! three authors go between any two elements of a layer, as copies edited apart send them,
//! and after every insert the layer's order is the codec's; an insert that cannot be
//! placed changes nothing

#![no_main]

use libfuzzer_sys::fuzz_target;
use rmapi::files::page::blocks::BlocksPage;
use rmapi::files::page::blocks::CrdtId;
use rmapi::files::page::{Color, EncodedStroke, Page, Pen, PointBytes};
use rmapi::fuzzing::{Op, page_author, page_layer_node, page_sequence};
// linked for the clock and randomness it gives rmapi
use rmapi_fuzz as _;

const AUTHORS: [&str; 3] = [
    "1a2b3c4d-5e6f-4a7b-8c9d-0e1f2a3b4c5d",
    "5c3d2e1f-0a9b-4c8d-9e7f-6a5b4c3d2e1f",
    "9f0e2c1a-5b3d-4e6f-8a7b-0c1d2e3f4a5b",
];

const POINTS: [u8; 14] = [0; 14];

fn stroke() -> EncodedStroke<'static> {
    let mut stroke = EncodedStroke::new(
        Pen::Fineliner2,
        Color::Black,
        PointBytes::packed(&POINTS).expect("whole points"),
    );
    stroke.thickness_scale = 2.0;
    stroke
}

fuzz_target!(|data: &[u8]| {
    let mut page = Page::blank(rmapi::files::page::DeviceModel::Rm110);
    let mut slots = Vec::new();
    for author in AUTHORS {
        let install = rmapi::files::page::InstallId::parse(author).expect("a uuid");
        slots.push(page_author(&mut page, install).expect("a blank page takes an author"));
    }
    let install = rmapi::files::page::InstallId::parse(AUTHORS[0]).expect("a uuid");
    let mut edit = page.edit_as(install).expect("a blank page is edited");
    let layer = edit
        .add_layer("fuzz")
        .expect("a blank page takes a layer")
        .id();
    let layer = page_layer_node(&page, layer).expect("a layer the page holds");
    let mut counter = 100u64;
    // a sequence of a few hundred is enough to reach every case, and checks stay quick
    for chunk in data.chunks(4).take(256) {
        let [kind, author, left, right] =
            [0, 1, 2, 3].map(|at| chunk.get(at).copied().unwrap_or(0));
        let sequence = page_sequence(&page, layer);
        let pick = |choice: u8| {
            if sequence.is_empty() || choice == 0 {
                CrdtId::END
            } else {
                sequence[usize::from(choice - 1) % sequence.len()]
            }
        };
        let op = if kind % 8 == 0 && !sequence.is_empty() {
            Op::erase(pick(left.max(1)))
        } else {
            counter += 1 + u64::from(kind % 3);
            let id = CrdtId::new(slots[usize::from(author) % slots.len()], counter);
            Op::add_stroke(layer, (id, pick(left), pick(right)), &stroke())
        };
        let before = page.to_bytes();
        if !op.apply(&mut page) {
            assert!(
                page.to_bytes() == before,
                "a refused insert changed the page"
            );
            continue;
        }
        let bytes = page.to_bytes();
        let scene = BlocksPage::read(&bytes).expect("a live page writes a page");
        let expected = scene.sequence(layer).expect("a placed insert resolves");
        assert_eq!(
            page_sequence(&page, layer),
            expected,
            "the layer is ordered otherwise"
        );
    }
});
