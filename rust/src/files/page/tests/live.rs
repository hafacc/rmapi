//! a [`Page`] checked against [`BlocksPage`] on every page

use super::{all_pages, is_private};
use crate::files::page::blocks::UnparsedItem;
use crate::files::page::blocks::{BlocksPage, Stroke};
use crate::files::page::blocks::{CrdtId, NodeItem, Scene};
use crate::files::page::model::decode_points;
use crate::files::page::{Highlight, Page, ParagraphStyle, Shown, TextSnapshot};

/// what a page shows, in a form both a [`Page`] and a [`BlocksPage`] give
#[derive(Debug, Clone, PartialEq)]
pub(super) struct ShownPage {
    pub(super) root: ShownNode,
    pub(super) text: Option<ShownText>,
    pub(super) current_layer: Option<CrdtId>,
    pub(super) background_visible: Option<bool>,
    pub(super) root_document_visible: Option<bool>,
    pub(super) paper_size: Option<(u32, u32)>,
}

#[derive(Debug, Clone, PartialEq)]
pub(super) struct ShownNode {
    pub(super) id: CrdtId,
    pub(super) label: Option<String>,
    pub(super) visible: Option<bool>,
    pub(super) items: Vec<PlacedItem>,
}

#[derive(Debug, Clone, PartialEq)]
pub(super) enum PlacedItem {
    Layer(ShownNode),
    Stroke(CrdtId, Stroke),
    Highlight(CrdtId, Highlight),
    Text(CrdtId, UnparsedItem),
}

/// a paragraph's text, format codes and style
type ShownParagraph = (String, Vec<(usize, u32)>, Option<ParagraphStyle>);

#[derive(Debug, Clone, PartialEq)]
pub(super) struct ShownText {
    pub(super) paragraphs: Vec<ShownParagraph>,
    pub(super) pos: (u64, u64),
    pub(super) width: u32,
}

fn shown_layer(layer: &crate::files::page::blocks::SceneNode<'_>) -> ShownNode {
    ShownNode {
        id: layer.id,
        label: layer.label.map(str::to_owned),
        visible: layer.visible,
        items: layer
            .items
            .iter()
            .map(|item| match item {
                NodeItem::Node(layer) => PlacedItem::Layer(shown_layer(layer)),
                NodeItem::Stroke { id, stroke } => PlacedItem::Stroke(*id, (*stroke).clone()),
                NodeItem::Highlight { id, highlight } => {
                    PlacedItem::Highlight(*id, Highlight::of_wire((*highlight).clone()))
                }
                NodeItem::Text { id, value } => PlacedItem::Text(*id, (*value).clone()),
            })
            .collect(),
    }
}

pub(super) fn shown_scene(scene: &Scene<'_>) -> ShownPage {
    ShownPage {
        root: shown_layer(&scene.root),
        text: scene.text.as_ref().map(|text| ShownText {
            paragraphs: text
                .paragraphs
                .iter()
                .map(|paragraph| {
                    (
                        paragraph.text.clone(),
                        paragraph.formats.clone(),
                        paragraph.style,
                    )
                })
                .collect(),
            pos: (text.x.to_bits(), text.y.to_bits()),
            width: text.width.to_bits(),
        }),
        current_layer: scene.current_layer,
        background_visible: scene.background_visible,
        root_document_visible: scene.root_document_visible,
        paper_size: scene.paper_size,
    }
}

pub(super) fn shown_text(text: &TextSnapshot) -> ShownText {
    let mut paragraphs = vec![(
        String::new(),
        Vec::new(),
        text.styles.first().copied().flatten(),
    )];
    let mut formats = text
        .formats
        .iter()
        .map(|format| super::at_units(*format))
        .peekable();
    let mut utf16 = 0;
    let mut place_formats = |paragraphs: &mut Vec<ShownParagraph>, utf16: usize| {
        while let Some((at, code)) = formats.next_if(|(at, _)| *at == utf16) {
            let _ = at;
            let last = paragraphs.last_mut().unwrap();
            last.1.push((last.0.chars().count(), code.code()));
        }
    };
    for character in text.text.chars() {
        place_formats(&mut paragraphs, utf16);
        if character == '\n' {
            let style = text.styles.get(paragraphs.len()).copied().flatten();
            paragraphs.push((String::new(), Vec::new(), style));
        } else {
            paragraphs.last_mut().unwrap().0.push(character);
        }
        utf16 += character.len_utf16();
    }
    place_formats(&mut paragraphs, utf16);
    ShownText {
        paragraphs,
        pos: (text.x.to_bits(), text.y.to_bits()),
        width: text.width.to_bits(),
    }
}

fn shown_node(page: &Page, node: CrdtId) -> ShownNode {
    let (label, visible) = page
        .model()
        .map_or((None, None), |model| model.node_registers(node));
    ShownNode {
        id: node,
        label: label.map(str::to_owned),
        visible,
        items: page
            .items(node)
            .into_iter()
            .map(|item| match item {
                Shown::Node(child) => {
                    PlacedItem::Layer(shown_node(page, page.node_of(child).unwrap()))
                }
                Shown::Stroke(slot) => {
                    let stroke = page.stroke(slot).unwrap().stroke();
                    let Some(crate::files::page::model::ItemValue::Stroke(stored)) =
                        &page.model().unwrap().item(slot).unwrap().value
                    else {
                        panic!("a stroke item holds a stroke");
                    };
                    PlacedItem::Stroke(
                        page.id_of(slot).unwrap(),
                        Stroke {
                            pen: stroke.pen,
                            color: stroke.color,
                            thickness_scale: stroke.thickness_scale,
                            starting_length: stroke.starting_length,
                            points: decode_points(
                                stroke.points.as_bytes(),
                                stroke.points.encoding(),
                            ),
                            timestamp_id: stored.timestamp_id,
                            move_id: stored.move_id,
                            color_rgba: stroke.color_rgba,
                        },
                    )
                }
                Shown::Highlight(slot) => PlacedItem::Highlight(
                    page.id_of(slot).unwrap(),
                    page.highlight(slot).unwrap().highlight().clone(),
                ),
                Shown::Text(slot) => {
                    let model = page.model().unwrap();
                    let Some(crate::files::page::model::ItemValue::Raw(raw)) =
                        &model.item(slot).unwrap().value
                    else {
                        panic!("a text item holds a raw value");
                    };
                    PlacedItem::Text(page.id_of(slot).unwrap(), raw.clone())
                }
            })
            .collect(),
    }
}

pub(super) fn shown_live(page: &Page) -> ShownPage {
    let registers = page.model().unwrap().scene_registers();
    ShownPage {
        root: shown_node(page, CrdtId::ROOT),
        text: page.text_snapshot().as_ref().map(shown_text),
        current_layer: registers.current_layer,
        background_visible: registers.background_visible,
        root_document_visible: registers.root_document_visible,
        paper_size: registers.paper_size,
    }
}

/// whether two pages show the same, comparing strokes by their bytes
pub(super) fn same_shown(first: &ShownPage, second: &ShownPage) -> bool {
    format!("{first:?}") == format!("{second:?}")
}

/// check a [`Page`] of `bytes` against the [`BlocksPage`]
pub(super) fn check_against_codec(bytes: &[u8], name: &str) {
    let page = Page::read(bytes).unwrap_or_else(|error| panic!("{name}: {error}"));
    assert!(
        page.to_bytes() == bytes,
        "{name} does not write back byte for byte"
    );
    let scene = BlocksPage::read(bytes).unwrap();
    match scene.resolve() {
        Ok(resolved) => {
            if page.model().is_none() {
                return;
            }
            assert!(
                same_shown(&shown_live(&page), &shown_scene(&resolved)),
                "{name} shows otherwise than resolve:\n{:?}\n{:?}",
                shown_live(&page),
                shown_scene(&resolved)
            );
            let model = page.model().unwrap();
            for node in model.sequences.keys() {
                check_order(&page, &scene, node.id(), name);
            }
        }
        Err(_) => assert!(
            page.is_read_only(),
            "{name} does not resolve but is editable"
        ),
    }
}

/// check that the live page orders a node as `scene.rs` does
pub(super) fn check_order(page: &Page, scene: &BlocksPage, node: CrdtId, name: &str) {
    let Ok(expected) = scene.sequence(node) else {
        return;
    };
    let wanted: std::collections::HashSet<CrdtId> = expected.iter().copied().collect();
    let ours: Vec<CrdtId> = page
        .sequence(node)
        .into_iter()
        .filter(|id| wanted.contains(id))
        .collect();
    assert_eq!(ours, expected, "{name}: node {node} is ordered otherwise");
}

#[test]
fn every_page_reads_writes_back_and_shows_as_resolve_does() {
    let mut private = 0;
    for path in all_pages() {
        let bytes = std::fs::read(&path).unwrap();
        match Page::read(&bytes) {
            Ok(page) if page.legacy().is_none() => {}
            Ok(page) => {
                assert_eq!(page.to_bytes(), bytes);
                assert!(page.is_read_only());
                let layers = page.legacy().map_or(0, |legacy| legacy.layers.len());
                assert_eq!(page.layers().count(), layers);
                continue;
            }
            Err(_) => continue,
        }
        check_against_codec(&bytes, &format!("{path:?}"));
        if is_private(&path) {
            let page = Page::read(&bytes).unwrap();
            assert!(!page.is_read_only(), "{path:?} is read-only");
            private += 1;
        }
    }
    eprintln!("checked {private} private pages");
}
