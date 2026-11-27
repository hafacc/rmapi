//! the page decoder's reading of every committed version 6 page, as text under
//! `testdata/views/`

use crate::files::page::{
    InlineFormat, Page, ParagraphStyle, PointEncoding, Shown, Slot, TextOffset,
};
use crate::views::page::{self, HighlightView, PageView, StepView, StrokeView};
use std::fmt::Write as _;
use std::path::{Path, PathBuf};

fn testdata() -> PathBuf {
    Path::new(concat!(env!("CARGO_MANIFEST_DIR"), "/../testdata")).to_path_buf()
}

/// the low half of a handle, which is the same in every reading of a page
fn place(slot: Slot) -> u64 {
    slot.to_raw() & u64::from(u32::MAX)
}

fn optional<T>(value: Option<T>, show: impl FnOnce(T) -> String) -> String {
    value.map_or_else(|| "-".to_owned(), show)
}

fn hex(text: &str) -> String {
    let mut out = String::from("x");
    for byte in text.bytes() {
        write!(out, "{byte:02x}").unwrap();
    }
    out
}

fn flag(value: Option<bool>) -> String {
    optional(value, |value| value.to_string())
}

fn formats(formats: &[(TextOffset, InlineFormat)]) -> String {
    let shown: Vec<_> = formats
        .iter()
        .map(|(offset, format)| format!("{}:{}", offset.to_raw(), format.code()))
        .collect();
    format!("[{}]", shown.join(" "))
}

fn style(style: Option<ParagraphStyle>) -> String {
    optional(style, |style| style.code().to_string())
}

fn step(step: Option<&StepView>) -> String {
    let Some(step) = step else {
        return "unknown".to_owned();
    };
    match step {
        StepView::NodeAdd {
            parent,
            index,
            node,
        } => format!("layerAdd {parent} {index} {node}"),
        StepView::NodeSet {
            node,
            label,
            visible,
        } => format!(
            "layerSet {node} {} {}",
            optional(label.as_deref(), hex),
            flag(*visible)
        ),
        StepView::StrokeAdd { node, index, slot } => {
            format!("strokeAdd {node} {index} {}", place(*slot))
        }
        StepView::HighlightAdd { node, index, slot } => {
            format!("highlightAdd {node} {index} {}", place(*slot))
        }
        StepView::TextItemAdd { node, index, slot } => {
            format!("textItemAdd {node} {index} {}", place(*slot))
        }
        StepView::ItemRemove { node, index } => format!("itemRemove {node} {index}"),
        StepView::NodeReset { node, items } => {
            let shown: Vec<_> = items
                .iter()
                .map(|item| match item {
                    Shown::Node(layer) => format!("layer {layer}"),
                    Shown::Stroke(slot) => format!("stroke {}", place(*slot)),
                    Shown::Highlight(slot) => format!("highlight {}", place(*slot)),
                    Shown::Text(slot) => format!("text {}", place(*slot)),
                })
                .collect();
            format!("layerReset {node} [{}]", shown.join(", "))
        }
        StepView::TextSplice {
            start,
            removed,
            inserted,
            formats: codes,
        } => format!(
            "textSplice {} {removed} {} {}",
            start.to_raw(),
            hex(inserted),
            formats(codes)
        ),
        StepView::TextReset { text: None } => "textReset -".to_owned(),
        StepView::TextReset { text: Some(text) } => {
            let styles: Vec<_> = text.styles.iter().map(|code| style(*code)).collect();
            format!(
                "textReset {} {} [{}] {:016x} {:016x} {:08x}",
                hex(&text.text),
                formats(&text.formats),
                styles.join(" "),
                text.x.to_bits(),
                text.y.to_bits(),
                text.width.to_bits()
            )
        }
        StepView::ParagraphStyle {
            paragraph,
            style: code,
        } => format!("paragraphStyle {paragraph} {}", style(*code)),
        StepView::SceneInfo {
            current_layer,
            background_visible,
            root_document_visible,
            paper_size,
        } => format!(
            "scene {} {} {} {}",
            optional(*current_layer, |layer| layer.to_string()),
            flag(*background_visible),
            flag(*root_document_visible),
            optional(*paper_size, |(width, height)| format!("{width}x{height}"))
        ),
    }
}

/// a point as the six numbers a reader is given: x, y, speed, width, direction, pressure
#[expect(
    clippy::missing_asserts_for_indexing,
    reason = "a fixture: a point cut short fails the test, which is the assertion"
)]
fn point(encoding: PointEncoding, bytes: &[u8]) -> [f32; 6] {
    let float = |at: usize| f32::from_le_bytes(bytes[at..at + 4].try_into().unwrap());
    match encoding {
        PointEncoding::Packed => [
            float(0),
            float(4),
            f32::from(u16::from_le_bytes([bytes[8], bytes[9]])),
            f32::from(u16::from_le_bytes([bytes[10], bytes[11]])),
            f32::from(bytes[12]),
            f32::from(bytes[13]),
        ],
        PointEncoding::Float => [
            float(0),
            float(4),
            float(8),
            float(16),
            float(12),
            float(20),
        ],
    }
}

fn stroke(out: &mut String, view: &StrokeView) {
    let Some(stroke) = &view.stroke else {
        writeln!(out, "stroke {} erased", place(view.slot)).unwrap();
        return;
    };
    let encoding = stroke.encoding.unwrap();
    let size = encoding.point_size();
    writeln!(
        out,
        "stroke {} {} {} {} {} {:016x} {:08x} {} {} {}",
        place(view.slot),
        stroke.id,
        stroke.pen.code(),
        stroke.color.code(),
        optional(stroke.color_rgba, |rgba| format!("{rgba:08x}")),
        stroke.thickness_scale.to_bits(),
        stroke.starting_length.to_bits(),
        match encoding {
            PointEncoding::Float => 1,
            _ => 2,
        },
        optional(stroke.bounds, |bounds| format!(
            "{:08x},{:08x},{:08x},{:08x}",
            bounds.min_x.to_bits(),
            bounds.min_y.to_bits(),
            bounds.max_x.to_bits(),
            bounds.max_y.to_bits()
        )),
        stroke.points.len() / size,
    )
    .unwrap();
    for bytes in stroke.points.chunks_exact(size) {
        let fields: Vec<_> = point(encoding, bytes)
            .iter()
            .map(|field| format!("{:08x}", field.to_bits()))
            .collect();
        writeln!(out, " {}", fields.join(" ")).unwrap();
    }
}

fn highlight(out: &mut String, view: &HighlightView) {
    let Some((own, highlight)) = &view.highlight else {
        writeln!(out, "highlight {} erased", place(view.slot)).unwrap();
        return;
    };
    let rectangles: Vec<_> = highlight
        .rectangles
        .iter()
        .map(|rectangle| {
            format!(
                "{:016x},{:016x},{:016x},{:016x}",
                rectangle.x.to_bits(),
                rectangle.y.to_bits(),
                rectangle.width.to_bits(),
                rectangle.height.to_bits()
            )
        })
        .collect();
    writeln!(
        out,
        "highlight {} {own} {} {} {} {} {} [{}]",
        place(view.slot),
        highlight.color.code(),
        optional(highlight.color_rgba, |rgba| format!("{rgba:08x}")),
        optional(highlight.start, |start| start.to_string()),
        optional(highlight.length, |length| length.to_string()),
        hex(&highlight.text),
        rectangles.join(" ")
    )
    .unwrap();
}

/// a buffer read back, as the text a fixture holds, without the version's stamp, which
/// differs from one reading to the next
fn shown(read: &PageView) -> String {
    let mut out = String::new();
    writeln!(out, "page {} {}", read.version.to_raw().1, read.reset).unwrap();
    for change in &read.steps {
        writeln!(out, "{}", step(change.as_ref())).unwrap();
    }
    for view in &read.strokes {
        stroke(&mut out, view);
    }
    for view in &read.highlights {
        highlight(&mut out, view);
    }
    out
}

/// set `RMAPI_WRITE_FIXTURES=1` to rewrite the files
#[test]
fn every_committed_page_reads_as_its_fixture_says() {
    let write = std::env::var_os("RMAPI_WRITE_FIXTURES").is_some();
    let mut pages: Vec<_> = std::fs::read_dir(testdata().join("rm"))
        .unwrap()
        .map(|entry| entry.unwrap().path())
        .filter(|path| path.extension().is_some_and(|extension| extension == "rm"))
        .collect();
    pages.sort();
    let mut read = 0;
    for path in pages {
        let Ok(live) = Page::read(&std::fs::read(&path).unwrap()) else {
            continue;
        };
        if live.legacy().is_some() {
            // version 3 and 5 pages have no buffer
            continue;
        }
        read += 1;
        let text = shown(&page::decode(&page::encode(&live, None)).unwrap());
        let name = path.file_stem().unwrap().to_str().unwrap();
        let fixture = testdata().join("views").join(format!("{name}.txt"));
        if write {
            std::fs::create_dir_all(fixture.parent().unwrap()).unwrap();
            std::fs::write(&fixture, &text).unwrap();
        }
        assert_eq!(
            std::fs::read_to_string(&fixture).unwrap_or_default(),
            text,
            "{} is what the decoder reads of {name}.rm",
            fixture.display()
        );
    }
    assert!(read > 20, "the committed pages were found");
}
