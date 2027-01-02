//! the buffers of `rmapi::views`: no decoder panics on any bytes, any version 6 page reads
//! back from its buffer as what the page shows, and strokes that decode can be drawn and
//! read back too

#![no_main]

use libfuzzer_sys::fuzz_target;
use rmapi::files::page::{At, Page, PageChange, PageChanges, PageVersion};
use rmapi::views::page::{StepView, TextView};
use rmapi::views::{items, library, page, strokes};
// linked for the clock and randomness it gives rmapi
use rmapi_fuzz as _;

const INSTALL: &str = "5c3d2e1f-0a9b-4c8d-9e7f-6a5b4c3d2e1f";

/// a change as the decoder reads its step, or `None` for one the buffer cannot say
fn step_of(change: &PageChange) -> Option<StepView> {
    Some(match change.clone() {
        PageChange::NodeAdd {
            parent,
            index,
            node,
        } => StepView::NodeAdd {
            parent,
            index,
            node,
        },
        PageChange::NodeSet {
            node,
            label,
            visible,
            ..
        } => StepView::NodeSet {
            node,
            label,
            visible,
        },
        PageChange::StrokeAdd { node, index, slot } => StepView::StrokeAdd { node, index, slot },
        PageChange::HighlightAdd { node, index, slot } => {
            StepView::HighlightAdd { node, index, slot }
        }
        PageChange::TextItemAdd { node, index, slot } => {
            StepView::TextItemAdd { node, index, slot }
        }
        PageChange::ItemRemove { node, index } => StepView::ItemRemove { node, index },
        PageChange::NodeReset { node, items } => StepView::NodeReset { node, items },
        PageChange::TextSplice {
            start,
            removed,
            inserted,
            formats,
        } => StepView::TextSplice {
            start,
            removed,
            inserted,
            formats,
        },
        PageChange::TextReset { text } => StepView::TextReset {
            text: text.map(|text| TextView {
                text: text.text,
                formats: text.formats,
                styles: text.styles,
                x: text.x,
                y: text.y,
                width: text.width,
            }),
        },
        PageChange::ParagraphStyle { paragraph, style } => {
            StepView::ParagraphStyle { paragraph, style }
        }
        PageChange::SceneInfo {
            current_layer,
            background_visible,
            root_document_visible,
            paper_size,
            ..
        } => StepView::SceneInfo {
            current_layer,
            background_visible,
            root_document_visible,
            paper_size,
        },
        _ => return None,
    })
}

/// the buffer for `since` holds what the page says changed
fn reads_back(live: &Page, since: Option<PageVersion>) {
    let read = page::decode(&page::encode(live, since)).expect("an encoded page decodes");
    let delta: Option<Vec<Option<StepView>>> = match live.changes_since(since.unwrap_or_default()) {
        PageChanges::Delta(changes) => Some(changes.map(step_of).collect()),
        PageChanges::Reset(_) => None,
    };
    // a delta with a step the buffer cannot say goes as the whole page instead
    let (reset, expected) = match delta {
        Some(steps) if steps.iter().all(Option::is_some) => (false, steps),
        _ => match live.changes_since(PageVersion::default()) {
            PageChanges::Reset(changes) => (true, changes.iter().map(step_of).collect()),
            PageChanges::Delta(changes) => (true, changes.map(step_of).collect()),
        },
    };
    assert_eq!(read.version, live.version());
    assert_eq!(read.reset, reset);
    // as text, so a coordinate that is not a number compares equal to itself
    assert_eq!(format!("{:?}", read.steps), format!("{expected:?}"));
    for view in &read.strokes {
        let held = live.stroke(view.slot);
        assert_eq!(view.stroke.is_some(), held.is_some());
        if let (Some(read), Some(held)) = (&view.stroke, held) {
            assert_eq!(read.id, held.id());
            let mut points = Vec::new();
            held.stroke().points.write_to(&mut points);
            assert_eq!(read.points, points);
            assert_eq!(read.encoding, Some(held.stroke().points.encoding()));
        }
    }
    for view in &read.highlights {
        let held = live
            .highlight(view.slot)
            .map(|placed| (placed.id(), placed.to_highlight()));
        assert_eq!(format!("{:?}", view.highlight), format!("{held:?}"));
    }
}

fuzz_target!(|data: &[u8]| {
    let _ = (
        page::decode(data),
        library::decode(data),
        items::decode(data),
    );
    let drawn = strokes::decode(data);

    let Ok(mut live) = Page::read(data).or_else(|_| {
        // not a page, so its bytes may be strokes for a blank one
        drawn
            .as_ref()
            .map(|_| Page::blank(rmapi::files::page::DeviceModel::Rm110))
            .map_err(|_| ())
    }) else {
        return;
    };
    reads_back(&live, None);
    let seen = live.version();
    let Ok(mut edit) = live.edit_as(rmapi::files::page::InstallId::parse(INSTALL).expect("a uuid"))
    else {
        return;
    };
    let Ok(mut layer) = edit.add_layer("fuzz") else {
        return;
    };
    let mut at = At::End;
    for stroke in drawn.iter().flatten().take(64) {
        if let Ok(slot) = layer.add_stroke(at, &stroke.as_stroke()) {
            at = At::After(slot);
        }
    }
    reads_back(&live, Some(seen));
    reads_back(&live, None);
});
