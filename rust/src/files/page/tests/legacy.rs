//! version 3 and 5 pages read through the layers and strokes a version 6 page hands out

use super::v5::version_5_page;
use crate::entities::InstallId;
use crate::files::page::blocks::{FloatPoint, HEADER_LENGTH};
use crate::files::page::v6_write::write_float_point;
use crate::files::page::wire::Writer;
use crate::files::page::{
    Bounds, Color, DrawnId, EditError, LayerId, LegacyLayer, LegacyPage, LegacyStroke,
    LegacyVersion, Page, PageChange, PageChanges, Pen, PointBytes, PointEncoding, Shown,
};
use std::collections::HashSet;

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

fn stroke(pen: Pen, color: Color, width: f32, points: Vec<FloatPoint>) -> LegacyStroke {
    LegacyStroke {
        pen,
        color,
        reserved: 0,
        width,
        reserved_v5: 0,
        points,
    }
}

/// two layers, the first with two strokes and the second with one
fn two_layer_page() -> Vec<u8> {
    let header = format!("{:HEADER_LENGTH$}", "reMarkable .lines file, version=5");
    LegacyPage {
        header: header.into_bytes().try_into().unwrap(),
        version: LegacyVersion::V5,
        layers: vec![
            LegacyLayer {
                strokes: vec![
                    stroke(
                        Pen::Ballpoint,
                        Color::Black,
                        2.0,
                        vec![point([1.0, 2.0, 3.0, 4.0, 5.0, 0.5])],
                    ),
                    stroke(Pen::Marker, Color::Gray, 1.875, Vec::new()),
                ],
            },
            LegacyLayer {
                strokes: vec![stroke(
                    Pen::Fineliner,
                    Color::White,
                    2.125,
                    vec![
                        point([10.0, 20.0, 0.0, 0.0, 1.0, 0.25]),
                        point([-4.0, 30.0, 0.0, 0.0, 1.0, 0.75]),
                    ],
                )],
            },
        ],
        trailing: Vec::new(),
    }
    .to_bytes()
}

/// the committed version 3 and 5 pages, and a page of two layers
fn legacy_pages() -> Vec<Vec<u8>> {
    let fixtures = ["rm/version-3.rm", "rm/version-5.rm"]
        .map(|name| std::fs::read(super::testdata().join(name)).unwrap());
    fixtures.into_iter().chain([two_layer_page()]).collect()
}

fn encoded(points: &[FloatPoint]) -> Vec<u8> {
    let mut writer = Writer::default();
    for point in points {
        write_float_point(&mut writer, point);
    }
    writer.out
}

#[test]
fn a_legacy_page_shows_the_layers_and_strokes_of_its_file() {
    for bytes in legacy_pages() {
        let page = Page::read(&bytes).unwrap();
        let legacy = page.legacy().unwrap();
        assert_eq!(page.layers().count(), legacy.layers.len());
        for (layer, file_layer) in page.layers().zip(&legacy.layers) {
            assert_eq!(
                (layer.name(), layer.is_visible(), layer.is_current()),
                ("", true, false)
            );
            assert_eq!(layer.highlights().count(), 0);
            assert_eq!(layer.strokes().count(), file_layer.strokes.len());
            for (stroke, file_stroke) in layer.strokes().zip(&file_layer.strokes) {
                let read = stroke.stroke();
                assert_eq!(
                    (read.pen, read.color, read.thickness_scale, read.color_rgba),
                    (
                        file_stroke.pen,
                        file_stroke.color,
                        f64::from(file_stroke.width),
                        None
                    )
                );
                assert_eq!(read.points.encoding(), PointEncoding::Float);
                assert_eq!(read.points.as_bytes(), encoded(&file_stroke.points));
                assert!(layer.contains(stroke.slot()));
                assert_eq!(page.stroke(stroke.slot()), Some(stroke));
            }
        }
        assert!(page.text().is_none());
    }
}

#[test]
fn a_legacy_page_resets_to_the_layers_and_strokes_it_shows() {
    for bytes in legacy_pages() {
        let page = Page::read(&bytes).unwrap();
        let other = Page::read(&bytes).unwrap();
        let PageChanges::Reset(changes) = page.changes_since(other.version()) else {
            panic!("a version of another page gets a reset");
        };
        let mut expected = vec![PageChange::NodeReset {
            node: LayerId::ROOT,
            items: page.layers().map(|layer| Shown::Node(layer.id())).collect(),
        }];
        expected.extend(page.layers().map(|layer| {
            PageChange::NodeReset {
                node: layer.id(),
                items: layer
                    .strokes()
                    .map(|stroke| Shown::Stroke(stroke.slot()))
                    .collect(),
            }
        }));
        assert_eq!(changes, expected);
        assert!(
            page.layers().any(|layer| layer.strokes().count() > 0),
            "the page draws something"
        );
    }
}

#[test]
fn a_version_5_stroke_reads_back_its_pen_color_and_points() {
    let page = Page::read(&version_5_page()).unwrap();
    let stroke = page.layers().next().unwrap().strokes().next().unwrap();
    let read = stroke.stroke();
    assert_eq!(
        (read.pen, read.color, read.thickness_scale),
        (Pen::Ballpoint, Color::Black, 2.5)
    );
    let points = encoded(&[
        point([1.0, 2.0, 3.0, 4.0, 5.0, 0.5]),
        point([6.0, 7.0, 8.0, 9.0, 10.0, 1.0]),
    ]);
    assert_eq!(read.points, PointBytes::float(&points).unwrap());
    assert_eq!(
        stroke.bounds(),
        Some(Bounds {
            min_x: 1.0,
            min_y: 2.0,
            max_x: 6.0,
            max_y: 7.0
        })
    );
}

#[test]
fn a_legacy_page_names_its_layers_and_strokes_the_same_on_every_read() {
    let ids = |page: &Page| -> Vec<(LayerId, Vec<DrawnId>)> {
        page.layers()
            .map(|layer| {
                (
                    layer.id(),
                    layer.strokes().map(|drawn| drawn.id()).collect(),
                )
            })
            .collect()
    };
    let page = Page::read(&two_layer_page()).unwrap();
    let first = ids(&page);
    assert_eq!(first, ids(&Page::read(&two_layer_page()).unwrap()));
    let layers: HashSet<_> = first.iter().map(|(layer, _)| *layer).collect();
    let strokes: HashSet<_> = first.iter().flat_map(|(_, strokes)| strokes).collect();
    assert_eq!((layers.len(), strokes.len()), (2, 3));
    assert!(!layers.contains(&LayerId::ROOT));
    for (layer, _) in &first {
        assert_eq!(page.layer(*layer).map(|found| found.id()), Some(*layer));
    }
}

#[test]
fn a_legacy_stroke_handle_names_it_on_clones_and_nothing_on_another_read() {
    let page = Page::read(&two_layer_page()).unwrap();
    let clone = page.clone();
    let other = Page::read(&two_layer_page()).unwrap();
    let mut layers = page.layers();
    let (first, second) = (layers.next().unwrap(), layers.next().unwrap());
    for drawn in first.strokes() {
        assert_eq!(clone.stroke(drawn.slot()), Some(drawn));
        assert_eq!(other.stroke(drawn.slot()), None);
        assert!(!second.contains(drawn.slot()));
    }
}

#[test]
fn a_legacy_page_still_cannot_be_edited() {
    for bytes in legacy_pages() {
        let mut page = Page::read(&bytes).unwrap();
        assert!(page.is_read_only());
        assert_eq!(
            page.edit_as(InstallId::named("editor"))
                .map(drop)
                .unwrap_err(),
            EditError::ReadOnly
        );
        assert_eq!(page.to_bytes(), bytes);
    }
}

#[test]
fn a_legacy_page_made_new_writes_the_header_the_tablet_writes() {
    let made = LegacyPage::new(
        LegacyVersion::V5,
        vec![
            LegacyLayer::new(vec![
                LegacyStroke::new(
                    Pen::Ballpoint,
                    Color::Black,
                    2.0,
                    vec![point([1.0, 2.0, 3.0, 4.0, 5.0, 0.5])],
                ),
                LegacyStroke::new(Pen::Marker, Color::Gray, 1.875, Vec::new()),
            ]),
            LegacyLayer::new(vec![stroke(
                Pen::Fineliner,
                Color::White,
                2.125,
                vec![
                    point([10.0, 20.0, 0.0, 0.0, 1.0, 0.25]),
                    point([-4.0, 30.0, 0.0, 0.0, 1.0, 0.75]),
                ],
            )]),
        ],
    );
    assert_eq!(made.to_bytes(), two_layer_page());
    let version_3 = LegacyPage::new(LegacyVersion::V3, Vec::new()).to_bytes();
    assert_eq!(
        Page::read(&version_3).unwrap().legacy().unwrap().version,
        LegacyVersion::V3
    );
}
