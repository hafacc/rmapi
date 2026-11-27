//! any `.template` laid out on any page, scrolled or not: read or refused, laid out or
//! refused within its limits, with no panic, and a drawing reads back from its buffer as
//! itself; and any expression of a template worked out with no panic

#![no_main]

use libfuzzer_sys::fuzz_target;
use rmapi::files::Template;
use rmapi::files::template::PageSize;
use rmapi::fuzzing::template_expression;
use rmapi::views::template;

/// a page size out of six bytes, from tiny to past any tablet: the screen's width and
/// height, and how far past the screen's height the page is scrolled
fn size_of(bytes: &[u8]) -> (f32, f32, f32) {
    let mut value = [0_u8; 6];
    for (slot, byte) in value.iter_mut().zip(bytes) {
        *slot = *byte;
    }
    let [
        width_low,
        width_high,
        height_low,
        height_high,
        scroll_low,
        scroll_high,
    ] = value;
    let height = f32::from(u16::from_le_bytes([height_low, height_high]));
    (
        f32::from(u16::from_le_bytes([width_low, width_high])),
        height,
        height + f32::from(u16::from_le_bytes([scroll_low, scroll_high])) * 16.0,
    )
}

fuzz_target!(|data: &[u8]| {
    let parts = rmapi_fuzz::split(data);
    let Some((first, rest)) = parts.split_first() else {
        return;
    };
    if let Ok(text) = std::str::from_utf8(first) {
        let _ = template_expression(text);
    }
    let Ok(parsed) = Template::parse(first, 0) else {
        return;
    };
    let sizes = if rest.is_empty() {
        vec![(1404.0, 1872.0, 1872.0), (2160.0, 1620.0, 6000.0)]
    } else {
        rest.iter().map(|part| size_of(part)).collect()
    };
    for (width, height, page_height) in sizes {
        let Ok(size) = PageSize::new(width, height).and_then(|size| size.scrolled(page_height))
        else {
            continue;
        };
        let Ok(drawing) = parsed.layout(size) else {
            continue;
        };
        let buffer = template::encode(&drawing);
        let again = template::decode(&buffer).expect("an encoded drawing decodes");
        assert_eq!(
            template::encode(&again),
            buffer,
            "a drawing changed through its buffer"
        );
    }
});
