//! the account's templates in `testdata/private/templates/`, laid out on a Paper Pro's page
//! and checked against the tablet's own export of them in `testdata/private/template-pdfs/`
//!
//! Each test passes when the private files are absent.

use super::super::font::advance;
use super::super::{Mark, PathStep, Rgba};
use super::page;
use crate::files::Template;
use std::collections::BTreeMap;
use std::io::Read as _;
use std::path::PathBuf;

fn private(path: &str) -> Option<Vec<u8>> {
    let path =
        PathBuf::from(concat!(env!("CARGO_MANIFEST_DIR"), "/../testdata/private")).join(path);
    let bytes = std::fs::read(&path).ok();
    if bytes.is_none() {
        eprintln!("note: {path:?} is absent; skipping");
    }
    bytes
}

fn account_template(id: &str) -> Option<Template> {
    let bytes = private(&format!("templates/{id}.template"))?;
    Some(Template::parse(&bytes, 0).unwrap())
}

const MEETING_MINUTES: &str = "0e8c40cf-d745-4965-9794-6c61e0e8a837";
const DAILY_TO_DOS: &str = "ec0e2223-b461-43e0-8806-eda9394a711e";
const ENGINEERING_PAPER: &str = "4f3c40f8-cbbd-4246-afd8-95401f5a8764";

/// the scale the export draws a Paper Pro's pixels at, and its page's height in points
const SCALE: f64 = 0.317_180_616;
const PAGE_HEIGHT: f64 = 685.0;

/// the objects of a pdf by number: a stream's bytes inflated, or the object's own bytes
fn objects(pdf: &[u8]) -> BTreeMap<u32, Vec<u8>> {
    let mut found = BTreeMap::new();
    let mut at = 0;
    while let Some(start) = find(&pdf[at..], b" 0 obj") {
        let start = at + start;
        let number_start = pdf[..start]
            .iter()
            .rposition(|byte| !byte.is_ascii_digit())
            .map_or(0, |before| before + 1);
        let body_start = start + b" 0 obj".len();
        let Some(end) = find(&pdf[body_start..], b"endobj") else {
            break;
        };
        let body = &pdf[body_start..body_start + end];
        at = body_start + end;
        let Ok(number) = std::str::from_utf8(&pdf[number_start..start])
            .unwrap()
            .parse()
        else {
            continue;
        };
        let bytes = match find(body, b"stream") {
            Some(stream) => {
                let data = &body[stream + b"stream".len()..];
                let data = data
                    .strip_prefix(b"\r\n")
                    .or_else(|| data.strip_prefix(b"\n"))
                    .unwrap();
                let data = &data[..find(data, b"endstream").unwrap()];
                let mut inflated = Vec::new();
                if flate2::read::ZlibDecoder::new(data)
                    .read_to_end(&mut inflated)
                    .is_err()
                {
                    continue;
                }
                inflated
            }
            None => body.to_vec(),
        };
        found.insert(number, bytes);
    }
    found
}

/// the numbers of the objects `text` refers to, as `12 0 R`
fn references(text: &[u8]) -> Vec<u32> {
    let text = String::from_utf8_lossy(text);
    let words: Vec<&str> = text
        .split(|found: char| found.is_whitespace() || "[]/<>".contains(found))
        .filter(|word| !word.is_empty())
        .collect();
    words
        .windows(3)
        .filter_map(|window| match window {
            [number, "0", "R"] => number.parse().ok(),
            _ => None,
        })
        .collect()
}

/// the content of each page of a pdf, its streams joined
fn page_contents(pdf: &[u8]) -> Vec<Vec<u8>> {
    let objects = objects(pdf);
    objects
        .values()
        .filter(|body| {
            find(body, b"/Type/Page>>").is_some() || find(body, b"/Type/Page ").is_some()
        })
        .filter_map(|page| {
            let contents = find(page, b"/Contents ")?;
            let named = references(&page[contents..]).into_iter().next()?;
            let object = objects.get(&named)?;
            let streams = if object.trim_ascii_start().starts_with(b"[") {
                references(object)
            } else {
                vec![named]
            };
            Some(
                streams
                    .into_iter()
                    .filter_map(|stream| objects.get(&stream))
                    .flat_map(|bytes| bytes.iter().copied().chain(*b"\n"))
                    .collect(),
            )
        })
        .collect()
}

fn find(haystack: &[u8], needle: &[u8]) -> Option<usize> {
    haystack
        .windows(needle.len())
        .position(|window| window == needle)
}

/// a stroked segment, its ends in the template's pixels to the thousandth, its width and
/// its gray
type Segment = ((i64, i64, i64, i64), i64, u8);

fn thousandths(value: f64) -> i64 {
    #[expect(
        clippy::cast_possible_truncation,
        reason = "a page's coordinates are small"
    )]
    let rounded = (value * 1000.0).round() as i64;
    rounded
}

fn segment((x0, y0): (f64, f64), (x1, y1): (f64, f64), width: f64, gray: u8) -> Segment {
    let (start, end) = (
        (thousandths(x0), thousandths(y0)),
        (thousandths(x1), thousandths(y1)),
    );
    let ((x0, y0), (x1, y1)) = if start <= end {
        (start, end)
    } else {
        (end, start)
    };
    ((x0, y0, x1, y1), thousandths(width), gray)
}

/// what the export draws: its stroked segments, and each text's first glyph and the step
/// from there to its last
#[derive(Debug, Default)]
struct Export {
    segments: BTreeMap<Segment, usize>,
    texts: Vec<((f64, f64), f64)>,
}

type Matrix = [f64; 6];

/// `first` then `second`, as pdf matrices compose
fn times(first: Matrix, second: Matrix) -> Matrix {
    let mut product = [0.0; 6];
    for row in 0..3 {
        for column in 0..2 {
            let from_first = |index: usize| first.get(row * 2 + index).copied().unwrap_or(1.0);
            let mut sum = (0..2)
                .map(|index| from_first(index) * second[index * 2 + column])
                .sum::<f64>();
            if row == 2 {
                sum += second[4 + column];
            }
            product[row * 2 + column] = sum;
        }
    }
    product
}

/// a point in the page's own space as the template's pixels
fn template_point(matrix: Matrix, x: f64, y: f64) -> (f64, f64) {
    let [_, _, _, _, device_x, device_y] = times([1.0, 0.0, 0.0, 1.0, x, y], matrix);
    (device_x / SCALE, (PAGE_HEIGHT - device_y) / SCALE)
}

/// the operators of a content stream, each with its operands
fn operations(content: &[u8]) -> Vec<(String, Vec<String>)> {
    let text = String::from_utf8_lossy(content);
    let mut operations = Vec::new();
    let mut operands = Vec::new();
    let mut chars = text.chars().peekable();
    while let Some(&next) = chars.peek() {
        if next.is_whitespace() {
            chars.next();
        } else if next == '<' || next == '(' || next == '[' {
            let close = match next {
                '<' => '>',
                '(' => ')',
                _ => ']',
            };
            let mut token = String::new();
            for found in chars.by_ref() {
                token.push(found);
                if found == close {
                    break;
                }
            }
            operands.push(token);
        } else {
            let mut token = String::new();
            while let Some(&found) = chars.peek() {
                if found.is_whitespace() || "<([/".contains(found) && !token.is_empty() {
                    break;
                }
                token.push(found);
                chars.next();
            }
            let operand = token.starts_with('/')
                || token.starts_with(|first: char| first.is_ascii_digit() || "+-.".contains(first));
            if operand {
                operands.push(token);
            } else {
                operations.push((token, std::mem::take(&mut operands)));
            }
        }
    }
    operations
}

fn export_of(content: &[u8]) -> Export {
    let number = |operands: &[String], index: usize| operands[index].parse::<f64>().unwrap();
    let mut export = Export::default();
    let mut matrix: Matrix = [1.0, 0.0, 0.0, 1.0, 0.0, 0.0];
    let mut width = 1.0;
    let mut gray = 0;
    let mut saved = Vec::new();
    let mut path: Vec<((f64, f64), (f64, f64))> = Vec::new();
    let (mut start, mut at) = ((0.0, 0.0), (0.0, 0.0));
    let mut line: Matrix = [1.0, 0.0, 0.0, 1.0, 0.0, 0.0];
    let mut glyphs: Vec<(f64, f64)> = Vec::new();
    for (operator, operands) in operations(content) {
        match operator.as_str() {
            "q" => saved.push((matrix, width, gray)),
            "Q" => (matrix, width, gray) = saved.pop().unwrap(),
            "cm" => {
                let given: Vec<f64> = (0..6).map(|index| number(&operands, index)).collect();
                matrix = times(given.try_into().unwrap(), matrix);
            }
            "w" => width = number(&operands, 0) * matrix[0].hypot(matrix[1]) / SCALE,
            "SCN" | "RG" => {
                #[expect(
                    clippy::cast_possible_truncation,
                    clippy::cast_sign_loss,
                    reason = "a gray"
                )]
                let level = (number(&operands, 0) * 255.0).round() as u8;
                gray = level;
            }
            "m" => {
                start = template_point(matrix, number(&operands, 0), number(&operands, 1));
                at = start;
            }
            "l" => {
                let to = template_point(matrix, number(&operands, 0), number(&operands, 1));
                path.push((at, to));
                at = to;
            }
            "h" => {
                path.push((at, start));
                at = start;
            }
            "S" | "B*" | "B" => {
                // the export closes a box with a line back to its corner, then `h`
                for (from, to) in std::mem::take(&mut path)
                    .into_iter()
                    .filter(|(from, to)| from != to)
                {
                    *export
                        .segments
                        .entry(segment(from, to, width, gray))
                        .or_default() += 1;
                }
            }
            "f" | "f*" | "n" => path.clear(),
            "BT" => glyphs.clear(),
            "Tm" => {
                let given: Vec<f64> = (0..6).map(|index| number(&operands, index)).collect();
                line = given.try_into().unwrap();
            }
            "Td" => {
                let moved = [
                    1.0,
                    0.0,
                    0.0,
                    1.0,
                    number(&operands, 0),
                    number(&operands, 1),
                ];
                line = times(moved, line);
            }
            "Tj" => glyphs.push(template_point(times(line, matrix), 0.0, 0.0)),
            "ET" => {
                if let (Some(first), Some(last)) = (glyphs.first(), glyphs.last()) {
                    export.texts.push((*first, last.0 - first.0));
                }
            }
            _ => {}
        }
    }
    export
}

/// where a text starts, and the step from its first glyph to its last
type Placed = ((f64, f64), f64);

/// the segments a drawing strokes, as the export would draw them
fn drawn(template: &Template) -> (BTreeMap<Segment, usize>, Vec<Placed>) {
    let drawing = template.layout(page(1620.0, 2160.0, 2160.0)).unwrap();
    let mut segments = BTreeMap::new();
    let mut texts = Vec::new();
    for mark in drawing.marks() {
        match mark {
            Mark::Shape(shape) => {
                let Some(Rgba {
                    red: gray,
                    alpha: 255,
                    ..
                }) = shape.stroke
                else {
                    panic!("a template stroked in gray: {shape:?}")
                };
                let (mut start, mut at) = ((0.0, 0.0), (0.0, 0.0));
                for step in shape.steps {
                    match *step {
                        PathStep::MoveTo { x, y } => {
                            start = (f64::from(x), f64::from(y));
                            at = start;
                        }
                        PathStep::LineTo { x, y } => {
                            let to = (f64::from(x), f64::from(y));
                            let key = segment(at, to, f64::from(shape.stroke_width), gray);
                            *segments.entry(key).or_insert(0) += 1;
                            at = to;
                        }
                        PathStep::Close => {
                            let key = segment(at, start, f64::from(shape.stroke_width), gray);
                            *segments.entry(key).or_insert(0) += 1;
                            at = start;
                        }
                        PathStep::CubicTo { .. } => panic!("no curves in these templates"),
                    }
                }
            }
            Mark::Text(text) => {
                let chars: Vec<(usize, char)> = text.text.char_indices().collect();
                let (last, glyph) = *chars.last().unwrap();
                let to_last = advance(text.text, f64::from(text.font_size), text.bold)
                    - advance(&glyph.to_string(), f64::from(text.font_size), text.bold);
                assert!(last < text.text.len(), "the last glyph is in the text");
                texts.push(((f64::from(text.x), f64::from(text.y)), to_last));
            }
        }
    }
    (segments, texts)
}

#[test]
fn meeting_minutes_lays_out_as_the_tablet_exported_it() {
    let (Some(template), Some(pdf)) = (
        account_template(MEETING_MINUTES),
        private("template-pdfs/quick-sheets.pdf"),
    ) else {
        return;
    };
    let paper_pro = b"0.317180616 0 0 -0.317180616 0 685 cm";
    let pages: Vec<Export> = page_contents(&pdf)
        .into_iter()
        .filter(|content| find(content, paper_pro).is_some())
        .filter(|content| find(content, b"/F11 22 Tf").is_some())
        .map(|content| export_of(&content))
        .collect();
    assert_eq!(
        pages.len(),
        14,
        "the export has the template on fourteen Paper Pro pages"
    );
    let (segments, texts) = drawn(&template);
    for export in &pages {
        // the template's own strokes: half a pixel in gray, or two in black
        let template_strokes: BTreeMap<Segment, usize> = export
            .segments
            .iter()
            .filter(|((_, width, gray), _)| matches!((width, gray), (500, 192) | (2000, 0)))
            .map(|(segment, count)| (*segment, *count))
            .collect();
        assert_eq!(template_strokes, segments);
        assert_eq!(export.texts.len(), texts.len());
        for (((x, y), to_last), ((drawn_x, drawn_y), drawn_to_last)) in
            export.texts.iter().zip(&texts)
        {
            assert!(
                (x - drawn_x).abs() < 1e-3 && (y - drawn_y).abs() < 1e-3,
                "{x}, {y}"
            );
            assert!(
                (to_last - drawn_to_last).abs() < 1e-3,
                "{to_last} {drawn_to_last}"
            );
        }
    }
}

#[test]
fn every_account_template_lays_out_on_a_paper_pro() {
    for (id, marks) in [
        (MEETING_MINUTES, 59),
        (DAILY_TO_DOS, 62),
        (ENGINEERING_PAPER, 7956),
    ] {
        let Some(template) = account_template(id) else {
            return;
        };
        let drawing = template.layout(page(1620.0, 2160.0, 2160.0)).unwrap();
        assert_eq!(drawing.marks().len(), marks, "{}", template.name());
    }
}
