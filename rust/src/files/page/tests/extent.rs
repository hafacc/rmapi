//! how far [`Page::content_bounds`] reaches

use super::typist;
use crate::files::page::blocks::{BlockBody, FloatPoint};
use crate::files::page::{
    At, Bounds, Color, DeviceModel, EncodedStroke, Highlight, LegacyLayer, LegacyPage,
    LegacyStroke, LegacyVersion, Page, ParagraphStyle, Pen, PointBytes, Rectangle, TextOffset,
};

/// packed points at each of `places`, each `width` wide
fn points(places: &[(f32, f32)], width: u16) -> Vec<u8> {
    places
        .iter()
        .flat_map(|(x, y)| {
            let mut point = Vec::with_capacity(14);
            point.extend(x.to_le_bytes());
            point.extend(y.to_le_bytes());
            point.extend(0u16.to_le_bytes());
            point.extend((width * 4).to_le_bytes());
            point.extend([0, 255]);
            point
        })
        .collect()
}

/// version 1 float points at each of `places`, each `width` wide
fn float_points(places: &[(f32, f32)], width: f32) -> Vec<u8> {
    places
        .iter()
        .flat_map(|(x, y)| [*x, *y, 0.0, 0.0, width, 1.0])
        .flat_map(f32::to_le_bytes)
        .collect()
}

fn edges(bounds: Bounds) -> (f32, f32, f32, f32) {
    (bounds.min_x, bounds.min_y, bounds.max_x, bounds.max_y)
}

/// a blank page with a stroke of each of `strokes`, as point bytes
fn with_strokes(strokes: &[PointBytes<'_>]) -> Page {
    let mut page = Page::blank(DeviceModel::Rm02a);
    let mut edit = page.edit_as(typist()).unwrap();
    let mut layer = edit.drawing_layer().unwrap();
    for points in strokes {
        layer
            .add_stroke(
                At::End,
                &EncodedStroke::new(Pen::Fineliner2, Color::Black, *points),
            )
            .unwrap();
    }
    page
}

fn add_highlight(page: &mut Page, rectangle: Rectangle) {
    page.edit_as(typist())
        .unwrap()
        .drawing_layer()
        .unwrap()
        .add_highlight(
            At::End,
            Highlight::new(Color::Yellow, "word", vec![rectangle]),
        )
        .unwrap();
}

fn add_text(page: &mut Page, text: &str) {
    let mut edit = page.edit_as(typist()).unwrap();
    let mut typed = edit.text().or_create(DeviceModel::Rm02a).unwrap();
    let end = typed.text().end();
    typed.insert(end, text).unwrap();
}

#[test]
fn eraser_strokes_reach_nowhere() {
    let ink = points(&[(0.0, 0.0), (10.0, 10.0)], 2);
    let rubbed = points(&[(0.0, 0.0), (500.0, 9000.0)], 2);
    let mut page = with_strokes(&[PointBytes::packed(&ink).unwrap()]);
    let mut edit = page.edit_as(typist()).unwrap();
    let mut layer = edit.drawing_layer().unwrap();
    for pen in [Pen::Eraser, Pen::EraseArea] {
        layer
            .add_stroke(
                At::End,
                &EncodedStroke::new(pen, Color::Black, PointBytes::packed(&rubbed).unwrap()),
            )
            .unwrap();
    }
    assert_eq!(
        edges(page.content_bounds().unwrap()),
        (-1.0, -1.0, 11.0, 11.0)
    );
}

#[test]
fn an_empty_page_reaches_nowhere() {
    assert_eq!(Page::blank(DeviceModel::Rm02a).content_bounds(), None);
}

#[test]
fn strokes_reach_as_far_as_half_their_widest_point() {
    let mut page = Page::blank(DeviceModel::Rm02a);
    let bytes = points(&[(-100.0, 200.0), (50.0, 4000.0)], 10);
    let mut edit = page.edit_as(typist()).unwrap();
    let mut hidden = edit.add_layer("hidden").unwrap();
    hidden
        .add_stroke(
            At::End,
            &EncodedStroke::new(
                Pen::Fineliner2,
                Color::Black,
                PointBytes::packed(&bytes).unwrap(),
            ),
        )
        .unwrap();
    hidden.set_visible(false).unwrap();

    assert_eq!(
        edges(page.content_bounds().unwrap()),
        (-105.0, 195.0, 55.0, 4005.0),
        "a hidden layer counts too"
    );
}

#[test]
fn version_1_float_points_reach_as_far_as_half_their_widest_point() {
    let bytes = float_points(&[(10.0, 20.0), (30.0, 40.0)], 4.0);
    let page = with_strokes(&[PointBytes::float(&bytes).unwrap()]);
    assert_eq!(
        edges(page.content_bounds().unwrap()),
        (8.0, 18.0, 32.0, 42.0)
    );
}

#[test]
fn a_width_that_is_not_finite_is_left_out() {
    for width in [f32::NAN, f32::INFINITY, f32::NEG_INFINITY] {
        let bytes = float_points(&[(10.0, 20.0), (30.0, 40.0)], width);
        let page = with_strokes(&[PointBytes::float(&bytes).unwrap()]);
        assert_eq!(
            edges(page.content_bounds().unwrap()),
            (10.0, 20.0, 30.0, 40.0),
            "width {width}"
        );
        let mut mixed = float_points(&[(10.0, 20.0)], width);
        mixed.extend(float_points(&[(30.0, 40.0)], 4.0));
        let page = with_strokes(&[PointBytes::float(&mixed).unwrap()]);
        assert_eq!(
            edges(page.content_bounds().unwrap()),
            (8.0, 18.0, 32.0, 42.0),
            "width {width} beside a finite one"
        );
    }
}

#[test]
fn a_point_off_the_number_line_is_left_out_alone() {
    for off in [f32::NAN, f32::INFINITY, f32::NEG_INFINITY] {
        let in_x = points(&[(off, 0.0), (10.0, 20.0), (30.0, 40.0)], 2);
        let in_y = points(&[(500.0, off), (100.0, 100.0)], 2);
        let page = with_strokes(&[
            PointBytes::packed(&in_x).unwrap(),
            PointBytes::packed(&in_y).unwrap(),
        ]);
        assert_eq!(
            edges(page.content_bounds().unwrap()),
            (9.0, 19.0, 101.0, 101.0),
            "coordinate {off}"
        );
        let alone = points(&[(off, off)], 2);
        let page = with_strokes(&[PointBytes::packed(&alone).unwrap()]);
        assert_eq!(page.content_bounds(), None, "coordinate {off}");
    }
}

#[test]
fn a_version_5_page_reaches_as_far_as_its_strokes() {
    let point = |x: f32, y: f32| FloatPoint {
        x,
        y,
        speed: 0.0,
        direction: 0.0,
        width: 6.0,
        pressure: 1.0,
    };
    let stroke = LegacyStroke::new(
        Pen::Fineliner2,
        Color::Black,
        2.0,
        vec![point(100.0, 200.0), point(1300.0, 1800.0)],
    );
    for version in [LegacyVersion::V3, LegacyVersion::V5] {
        let legacy = LegacyPage::new(version, vec![LegacyLayer::new(vec![stroke.clone()])]);
        let page = Page::read(&legacy.to_bytes()).unwrap();
        assert_eq!(
            edges(page.content_bounds().unwrap()),
            (97.0, 197.0, 1303.0, 1803.0),
            "{version:?}"
        );
    }
}

#[test]
fn highlights_reach_as_far_as_their_rectangles() {
    let mut page = Page::blank(DeviceModel::Rm02a);
    add_highlight(
        &mut page,
        Rectangle {
            x: 10.0,
            y: 3000.0,
            width: 40.0,
            height: 20.0,
        },
    );
    assert_eq!(
        edges(page.content_bounds().unwrap()),
        (10.0, 3000.0, 50.0, 3020.0)
    );
}

#[test]
fn a_highlight_of_negative_size_reaches_back_from_its_corner() {
    let mut page = Page::blank(DeviceModel::Rm02a);
    add_highlight(
        &mut page,
        Rectangle {
            x: 100.0,
            y: 200.0,
            width: -40.0,
            height: -20.0,
        },
    );
    assert_eq!(
        edges(page.content_bounds().unwrap()),
        (60.0, 180.0, 100.0, 200.0)
    );
}

#[test]
fn typed_text_reaches_down_a_line_for_each_line_it_fills() {
    let mut page = Page::blank(DeviceModel::Rm02a);
    let mut edit = page.edit_as(typist()).unwrap();
    let mut text = edit.text().or_create(DeviceModel::Rm02a).unwrap();
    text.insert(TextOffset::START, "title\none line").unwrap();
    text.set_paragraph_style(TextOffset::START, ParagraphStyle::Heading)
        .unwrap();
    // the box of a Paper Pro page is 1152 wide from -576, 234 down
    assert_eq!(
        edges(page.content_bounds().unwrap()),
        (-576.0, 234.0, 576.0, 234.0 + 4.0 + 76.0 + 24.0 + 45.546_875),
        "a heading line and a plain line"
    );

    // the words fill 29 lines of 45.546875, below the heading
    add_text(&mut page, &"word ".repeat(400));
    assert_eq!(
        edges(page.content_bounds().unwrap()),
        (-576.0, 234.0, 576.0, 1_658.859_4)
    );
}

#[test]
fn a_text_box_of_no_width_takes_a_line_for_each_character() {
    // three lines of 45.546875, 4 below the box's top
    let mut page = Page::blank(DeviceModel::Rm02a);
    add_text(&mut page, "abc");
    let mut blocks = page.to_blocks();
    for block in &mut blocks.blocks {
        if let BlockBody::RootText(text) = &mut block.body {
            text.width = 0.0;
            text.stamped_width = None;
        }
    }
    let page = Page::read(&blocks.to_bytes()).unwrap();
    assert_eq!(
        edges(page.content_bounds().unwrap()),
        (-576.0, 234.0, -576.0, 374.640_63)
    );
}

#[test]
fn strokes_highlights_and_text_are_held_together() {
    let bytes = points(&[(-1000.0, 100.0), (-900.0, 200.0)], 10);
    let mut page = with_strokes(&[PointBytes::packed(&bytes).unwrap()]);
    add_highlight(
        &mut page,
        Rectangle {
            x: 800.0,
            y: 3000.0,
            width: 40.0,
            height: 20.0,
        },
    );
    add_text(&mut page, "a");
    assert_eq!(
        edges(page.content_bounds().unwrap()),
        (-1005.0, 95.0, 840.0, 3020.0)
    );

    let mut page = Page::blank(DeviceModel::Rm02a);
    add_text(&mut page, "a");
    let bytes = points(&[(0.0, 300.0)], 2);
    add_highlight(
        &mut page,
        Rectangle {
            x: 0.0,
            y: 250.0,
            width: 10.0,
            height: 10.0,
        },
    );
    page.edit_as(typist())
        .unwrap()
        .drawing_layer()
        .unwrap()
        .add_stroke(
            At::End,
            &EncodedStroke::new(
                Pen::Fineliner2,
                Color::Black,
                PointBytes::packed(&bytes).unwrap(),
            ),
        )
        .unwrap();
    assert_eq!(
        edges(page.content_bounds().unwrap()),
        (-576.0, 234.0, 576.0, 301.0),
        "the text reaches furthest but for the stroke's foot"
    );
}
