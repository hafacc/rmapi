//! agreement with rmapi-js's stroke order on the private pages
//!
//! The goldens in `testdata/private/golden/` were recorded from the pure TypeScript
//! rmapi-js 14.x. It dropped erased items before sorting, so a page that disagrees is
//! resolved again that way and must then match.

use super::scene::{compacted_tombstone, crdt_example, tombstone_anchor};
use super::{read, testdata};
use crate::files::page::blocks::BlockBody;
use crate::files::page::blocks::BlocksPage;
use crate::files::page::blocks::CrdtId;
use crate::files::page::blocks::Points;
use serde_json::Value;

/// a stroke in the golden files, as pen, color, point count and first point
type Summary = (u32, u32, usize, Option<f32>, Option<f32>);

fn summarize(page: &BlocksPage) -> Vec<Summary> {
    page.resolve()
        .unwrap()
        .strokes()
        .map(|(_, line)| {
            let first = match &line.points {
                Points::Float(points) => points.first().map(|point| (point.x, point.y)),
                Points::Packed(points) => points.first().map(|point| (point.x, point.y)),
            };
            (
                line.pen.code(),
                line.color.code(),
                line.points.len(),
                first.map(|(x, _)| x),
                first.map(|(_, y)| y),
            )
        })
        .collect()
}

#[expect(
    clippy::cast_possible_truncation,
    reason = "the doubles were floats, so narrowing is exact"
)]
fn from_golden(json: &Value) -> Vec<Summary> {
    json["strokes"]
        .as_array()
        .unwrap()
        .iter()
        .map(|stroke| {
            let number = |index: usize| stroke[index].as_u64().unwrap();
            (
                u32::try_from(number(0)).unwrap(),
                u32::try_from(number(1)).unwrap(),
                usize::try_from(number(2)).unwrap(),
                stroke[3].as_f64().map(|x| x as f32),
                stroke[4].as_f64().map(|y| y as f32),
            )
        })
        .collect()
}

/// the page with erased items removed and neighbors naming them read as ends
fn without_erased(page: &BlocksPage) -> BlocksPage {
    let mut kept = page.clone();
    kept.blocks.retain(|block| match &block.body {
        BlockBody::Stroke(item) => item.item.value.is_some(),
        BlockBody::Highlight(item) => item.item.value.is_some(),
        BlockBody::Group(item) => item.item.value.is_some(),
        BlockBody::Text(item) => item.item.value.is_some(),
        BlockBody::Tombstone(_) => false,
        _ => true,
    });
    let live: std::collections::HashSet<CrdtId> = kept
        .blocks
        .iter()
        .filter_map(|block| match &block.body {
            BlockBody::Stroke(item) => Some(item.item.item_id),
            BlockBody::Highlight(item) => Some(item.item.item_id),
            BlockBody::Group(item) => Some(item.item.item_id),
            BlockBody::Text(item) => Some(item.item.item_id),
            _ => None,
        })
        .collect();
    let rewire = |left: &mut CrdtId, right: &mut CrdtId| {
        for neighbor in [left, right] {
            if !live.contains(neighbor) {
                *neighbor = CrdtId::END;
            }
        }
    };
    for block in &mut kept.blocks {
        match &mut block.body {
            BlockBody::Stroke(item) => rewire(&mut item.item.left_id, &mut item.item.right_id),
            BlockBody::Highlight(item) => rewire(&mut item.item.left_id, &mut item.item.right_id),
            BlockBody::Group(item) => rewire(&mut item.item.left_id, &mut item.item.right_id),
            BlockBody::Text(item) => rewire(&mut item.item.left_id, &mut item.item.right_id),
            _ => {}
        }
    }
    kept
}

#[test]
fn agrees_with_rmapi_js_except_where_it_drops_erased_items() {
    let golden = testdata().join("private/golden");
    if !golden.is_dir() {
        eprintln!("note: testdata/private/golden is absent; skipping the rmapi-js comparison");
        return;
    }
    let (mut agreed, mut differed) = (0, Vec::new());
    let recorded = testdata().join("private/pages");
    for path in super::all_pages() {
        // the goldens cover only the pages in `private/pages`
        let Ok(relative) = path.strip_prefix(&recorded) else {
            continue;
        };
        let Ok(text) = std::fs::read_to_string(golden.join(relative).with_extension("json")) else {
            continue;
        };
        let theirs = from_golden(&serde_json::from_str(&text).unwrap());
        let page = BlocksPage::read(&std::fs::read(&path).unwrap()).unwrap();
        let ours = summarize(&page);
        if ours == theirs {
            agreed += 1;
        } else {
            assert_eq!(
                summarize(&without_erased(&page)),
                theirs,
                "{relative:?} differs from rmapi-js for a reason other than erased items"
            );
            assert_eq!(
                ours.len(),
                theirs.len(),
                "{relative:?} has different strokes"
            );
            differed.push(relative.to_path_buf());
        }
    }
    eprintln!(
        "note: {agreed} pages agree with rmapi-js; {} differ only by where rmapi-js drops erased items: {differed:?}",
        differed.len()
    );
}

fn stroke_ids(page: &BlocksPage) -> Vec<String> {
    page.resolve()
        .unwrap()
        .strokes()
        .map(|(id, _)| id.to_string())
        .collect()
}

#[test]
fn reproduces_where_rmapi_js_drops_erased_items() {
    for (bytes, ours, theirs) in [
        (
            crdt_example(),
            ["1:20", "1:21"].as_slice(),
            ["1:20", "1:21"].as_slice(),
        ),
        (
            tombstone_anchor(),
            &["1:1", "1:4", "2:3"],
            &["2:3", "1:1", "1:4"],
        ),
        (
            compacted_tombstone(),
            &["1:18", "1:30", "1:23"],
            &["1:18", "1:23", "1:30"],
        ),
    ] {
        let page = read(&bytes);
        assert_eq!(stroke_ids(&page), ours);
        assert_eq!(stroke_ids(&without_erased(&page)), theirs);
    }
}
