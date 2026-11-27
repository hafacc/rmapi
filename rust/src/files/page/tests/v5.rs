//! the cases in rmapi-js 14.x's `rm5.spec.ts`, where they apply

use super::{envelope, group_item, id, page};
use crate::files::page::blocks::{
    BlockBody, BlocksPage, CrdtId, FloatPoint, HEADER_LENGTH, PackedPoint, Points,
};
use crate::files::page::wire::Writer;
use crate::files::page::{
    Color, LegacyLayer, LegacyPage, LegacyStroke, LegacyVersion, Page, Pen, ReadError,
};

fn header(version: char) -> Vec<u8> {
    format!(
        "{:HEADER_LENGTH$}",
        format!("reMarkable .lines file, version={version}")
    )
    .into_bytes()
}

fn file(version: char, build: impl FnOnce(&mut Writer)) -> Vec<u8> {
    let mut writer = Writer::default();
    writer.bytes(&header(version));
    build(&mut writer);
    writer.out
}

fn floats(writer: &mut Writer, values: &[f32]) {
    for value in values {
        writer.f32(*value);
    }
}

/// read a version 3 or 5 page, checking it writes back to the same bytes
fn lines(bytes: &[u8]) -> LegacyPage {
    let page = Page::read(bytes).unwrap();
    assert_eq!(page.to_bytes(), bytes);
    let Some(lines) = page.legacy() else {
        panic!("{page:?}")
    };
    lines.clone()
}

fn point(values: [f32; 6]) -> FloatPoint {
    let [x, y, speed, direction, width, pressure] = values;
    FloatPoint {
        x,
        y,
        speed,
        direction,
        width,
        pressure,
    }
}

/// one stroke of two points, with 99 in the word version 5 added
pub(super) fn version_5_page() -> Vec<u8> {
    file('5', |writer| {
        writer.u32(1);
        writer.u32(1);
        writer.u32(2);
        writer.u32(0);
        writer.u32(0);
        writer.f32(2.5);
        writer.u32(99);
        writer.u32(2);
        floats(writer, &[1.0, 2.0, 3.0, 4.0, 5.0, 0.5]);
        floats(writer, &[6.0, 7.0, 8.0, 9.0, 10.0, 1.0]);
    })
}

#[test]
fn parses_a_version_5_page() {
    let page = lines(&version_5_page());
    assert_eq!(page.version, LegacyVersion::V5);
    assert_eq!(page.layers.len(), 1);
    let stroke = &page.layers[0].strokes[0];
    assert_eq!(
        (stroke.pen, stroke.color, stroke.reserved_v5),
        (Pen::Ballpoint, Color::Black, 99)
    );
    assert_eq!(
        stroke.points,
        [
            point([1.0, 2.0, 3.0, 4.0, 5.0, 0.5]),
            point([6.0, 7.0, 8.0, 9.0, 10.0, 1.0])
        ]
    );
}

/// one stroke of one point
pub(super) fn version_3_page() -> Vec<u8> {
    file('3', |writer| {
        writer.u32(1);
        writer.u32(1);
        writer.u32(4);
        writer.u32(1);
        writer.u32(0);
        writer.f32(1.5);
        writer.u32(1);
        floats(writer, &[11.0, 12.0, 13.0, 14.0, 15.0, 0.25]);
    })
}

#[test]
fn parses_a_version_3_page_without_the_extra_word() {
    let page = lines(&version_3_page());
    assert_eq!(page.version, LegacyVersion::V3);
    let stroke = &page.layers[0].strokes[0];
    assert_eq!(
        (stroke.pen, stroke.color, stroke.reserved_v5),
        (Pen::Fineliner, Color::Gray, 0)
    );
    assert_eq!(stroke.points.len(), 1);
}

#[test]
fn writes_a_constructed_page_that_reads_back() {
    let page = LegacyPage {
        header: header('5').try_into().unwrap(),
        version: LegacyVersion::V5,
        layers: vec![LegacyLayer {
            strokes: vec![LegacyStroke {
                pen: Pen::Fineliner2,
                color: Color::Black,
                reserved: 0,
                width: 2.0,
                reserved_v5: 0,
                points: vec![point([100.0, 200.0, 1.0, 0.5, 4.0, 0.5])],
            }],
        }],
        trailing: Vec::new(),
    };
    assert_eq!(Page::read(&page.to_bytes()).unwrap().legacy(), Some(&page));
}

#[test]
fn parses_an_empty_page() {
    let page = lines(&file('5', |writer| writer.u32(0)));
    assert_eq!(page.layers, []);
    assert_eq!(page.trailing, b"");
}

#[test]
fn keeps_bytes_after_the_last_layer() {
    let page = lines(&file('5', |writer| {
        writer.u32(1);
        writer.u32(0);
        writer.bytes(&[1, 2, 3]);
    }));
    assert_eq!(page.layers, [LegacyLayer::default()]);
    assert_eq!(page.trailing, [1, 2, 3]);
}

#[test]
fn parses_a_version_6_page_with_a_stroke() {
    let line = super::body(|writer| {
        envelope(writer, id(1, 5), id(2, 10), CrdtId::END, CrdtId::END, 0);
        writer.subblock(6, |value| {
            value.u8(0x03);
            value.tagged_u32(1, 17);
            value.tagged_u32(2, 0);
            value.tagged_f64(3, 2.0);
            value.tagged_f32(4, 0.0);
            value.subblock(5, |points| {
                points.f32(100.0);
                points.f32(200.0);
                points.u16(40);
                points.u16(16);
                points.u8(128);
                points.u8(204);
            });
        });
    });
    let data = page(&[
        (
            0x04,
            1,
            group_item(CrdtId::ROOT, id(1, 7), CrdtId::END, CrdtId::END, id(1, 5)),
        ),
        (0x05, 2, line),
    ]);
    let Ok(scene_page) = BlocksPage::read(&data) else {
        panic!("not a scene")
    };
    let scene = scene_page.resolve().unwrap();
    assert_eq!(scene.layers().count(), 1);
    let strokes = scene.strokes().collect::<Vec<_>>();
    assert_eq!(strokes.len(), 1);
    let (_, line) = strokes[0];
    assert_eq!(
        (line.pen, line.color, line.thickness_scale),
        (Pen::Fineliner2, Color::Black, 2.0)
    );
    assert_eq!(
        line.points,
        Points::Packed(vec![PackedPoint {
            x: 100.0,
            y: 200.0,
            speed: 40,
            width: 16,
            direction: 128,
            pressure: 204
        }])
    );
    assert_eq!(Page::read(&data).unwrap().to_bytes(), data);
}

// rmapi-js 14.x refused an unknown pen code
#[test]
fn keeps_an_unknown_version_5_pen_code() {
    let page = lines(&file('5', |writer| {
        writer.u32(1);
        writer.u32(1);
        writer.u32(99);
        writer.u32(77);
        writer.u32(0);
        writer.f32(1.0);
        writer.u32(0);
        writer.u32(0);
    }));
    let stroke = &page.layers[0].strokes[0];
    assert_eq!(
        (stroke.pen, stroke.color),
        (Pen::from_code(99), Color::from_code(77))
    );
}

// rmapi-js 14.x kept a version 6 stroke with an unknown color as raw bytes
#[test]
fn parses_a_version_6_stroke_with_an_unknown_color() {
    let line = super::body(|writer| {
        envelope(writer, id(1, 5), id(2, 10), CrdtId::END, CrdtId::END, 0);
        writer.subblock(6, |value| {
            value.u8(0x03);
            value.tagged_u32(1, 17);
            value.tagged_u32(2, 99);
            value.tagged_f64(3, 2.0);
            value.tagged_f32(4, 0.0);
            value.subblock(5, |_| {});
        });
    });
    let data = page(&[(0x05, 2, line)]);
    let Ok(scene) = BlocksPage::read(&data) else {
        panic!("not a scene")
    };
    let BlockBody::Stroke(item) = &scene.blocks[0].body else {
        panic!("{scene:?}")
    };
    assert_eq!(
        item.item.value.as_ref().unwrap().color,
        Color::from_code(99)
    );
    assert_eq!(scene.to_bytes(), data);
}

#[test]
fn parses_a_version_6_page_with_no_blocks() {
    let Ok(scene) = BlocksPage::read(&page(&[])) else {
        panic!("not a scene")
    };
    assert_eq!(scene.blocks, []);
    let resolved = scene.resolve().unwrap();
    assert_eq!(resolved.layers().count(), 0);
    assert_eq!(resolved.strokes().count(), 0);
}

#[test]
fn rejects_an_unrecognized_header() {
    let error = Page::read(format!("{:43}", "not a lines file").as_bytes()).unwrap_err();
    assert_eq!(
        error,
        ReadError::NotRm {
            header: format!("{:43}", "not a lines file")
                .into_bytes()
                .try_into()
                .unwrap()
        }
    );
    assert_eq!(error.to_string(), "the bytes are not a .rm file");
}

#[test]
fn rejects_an_unknown_version() {
    let error = Page::read(&file('9', |writer| writer.u32(0))).unwrap_err();
    assert_eq!(error, ReadError::UnsupportedVersion { version: '9' });
    assert_eq!(error.to_string(), ".rm version 9 is not supported");
}

#[test]
fn rejects_truncated_data() {
    let stroke_count_only = file('5', |writer| {
        writer.u32(1);
        writer.u32(1);
    });
    assert_eq!(
        Page::read(&stroke_count_only).unwrap_err(),
        ReadError::CountTooLarge {
            count: 1,
            remaining: 0
        }
    );
    std::assert_matches!(
        Page::read(&file('5', |writer| writer.u32(u32::MAX))),
        Err(ReadError::CountTooLarge {
            count: u32::MAX,
            remaining: 0
        })
    );

    let whole = file('5', |writer| {
        writer.u32(1);
        writer.u32(1);
        writer.u32(2);
        writer.u32(0);
        writer.u32(0);
        writer.f32(1.0);
        writer.u32(0);
        writer.u32(1);
        floats(writer, &[1.0; 6]);
    });
    assert!(Page::read(&whole).is_ok());
    assert_eq!(
        Page::read(&whole[..whole.len() - 1]).unwrap_err(),
        ReadError::CountTooLarge {
            count: 1,
            remaining: 23
        }
    );
}

#[test]
fn a_page_that_ends_inside_a_count_or_a_stroke_is_too_short() {
    let inside_the_layer_count = file('5', |writer| writer.u8(1));
    assert_eq!(
        Page::read(&inside_the_layer_count).unwrap_err(),
        ReadError::TooShort
    );
    // a version 5 stroke is four bytes longer than the shortest stroke
    let inside_a_stroke = file('5', |writer| {
        writer.u32(1);
        writer.u32(1);
        writer.u32(2);
        writer.u32(0);
        writer.u32(0);
        writer.f32(1.0);
        writer.u32(0);
    });
    assert_eq!(
        Page::read(&inside_a_stroke).unwrap_err(),
        ReadError::TooShort
    );
}

#[test]
fn rejects_data_shorter_than_the_header() {
    let error = Page::read(&[0; 10]).unwrap_err();
    assert_eq!(error, ReadError::TooShort);
    assert_eq!(
        error.to_string(),
        "the bytes are too short to be a .rm file"
    );
}
