use super::blocks::HEADER_LENGTH;
use super::blocks::{
    Anchor, AuthorId, Block, BlockBody, BlocksPage, CrdtId, LwwValue, PackedPoint, Points,
    WireString,
};
use super::wire::Writer;
use super::{Color, Page, ParagraphStyle, Pen, ReadError, Rectangle};
use std::path::{Path, PathBuf};

const HEADER: &str = "reMarkable .lines file, version=6";

/// `ours` with `other` merged in
fn merged(ours: &Page, other: &Page) -> Page {
    let mut merged = ours.clone();
    merged.merge(other).unwrap();
    merged
}

fn id(author: u8, counter: u64) -> CrdtId {
    CrdtId::new(author, counter)
}

/// a block body, built field by field
fn body(build: impl FnOnce(&mut Writer)) -> Vec<u8> {
    let mut writer = Writer::default();
    build(&mut writer);
    writer.out
}

/// a page from `(type, version, body)` triples
fn page(blocks: &[(u8, u8, Vec<u8>)]) -> Vec<u8> {
    let mut out = format!("{HEADER:HEADER_LENGTH$}").into_bytes();
    for (block_type, version, data) in blocks {
        out.extend_from_slice(&u32::try_from(data.len()).unwrap().to_le_bytes());
        out.extend_from_slice(&[0, 1, *version, *block_type]);
        out.extend_from_slice(data);
    }
    out
}

/// move a page's authors to slots that agree with `settled`, returning whether any moved
fn yield_authors(
    page: &mut BlocksPage,
    settled: &BlocksPage,
) -> Result<bool, crate::crdt::AuthorError> {
    use super::merge::{MergeSide, ReadSide};
    let mut side = ReadSide::read_written(page.to_bytes(), MergeSide::Ours).unwrap();
    side.yield_to(settled)?;
    let moved = side.page() != page;
    *page = side.page().clone();
    Ok(moved)
}

/// the install `uuid` names
pub(crate) fn install(uuid: &str) -> crate::entities::InstallId {
    crate::entities::InstallId::parse(uuid).unwrap()
}

/// the ids of a page's strokes in drawing order
pub(crate) fn stroke_ids(page: &BlocksPage) -> Vec<CrdtId> {
    page.resolve()
        .unwrap()
        .strokes()
        .map(|(id, _)| id)
        .collect()
}

/// the install that types in the format and extent tests
pub(crate) fn typist() -> crate::entities::InstallId {
    install("0f1e2d3c-4b5a-4968-8778-695a4b3c2d1e")
}

/// `page` held to edit
pub(crate) fn live(page: &BlocksPage) -> Page {
    Page::read(&page.to_bytes()).unwrap()
}

/// edit `page` through a [`Page`] as the install `uuid`, returning what `edit` returns
pub(crate) fn edited<T>(
    page: &mut BlocksPage,
    uuid: &str,
    edit: impl FnOnce(&mut super::PageMut<'_>) -> T,
) -> T {
    let mut held = live(page);
    let made = edit(&mut held.edit_as(install(uuid)).unwrap());
    *page = held.to_blocks();
    made
}

/// the layer `layer` of the page being edited
pub(crate) fn on<'edit>(
    edit: &'edit mut super::PageMut<'_>,
    layer: CrdtId,
) -> super::LayerMut<'edit> {
    edit.layer_at(layer).unwrap()
}

/// draw `line` on the node `layer` of the page being edited, returning the stroke's id
pub(crate) fn drawn(
    edit: &mut super::PageMut<'_>,
    layer: CrdtId,
    at: super::At,
    line: &super::blocks::Stroke,
) -> CrdtId {
    let slot = on(edit, layer).add_stroke_from(at, line).unwrap();
    edit.page().id_of(slot).unwrap()
}

/// erase the item `item` of the node `layer` of the page being edited
pub(crate) fn erased(edit: &mut super::PageMut<'_>, layer: CrdtId, item: CrdtId) {
    let slot = edit.page().slot_of(item).unwrap();
    on(edit, layer).erase([slot]).unwrap();
}

/// add the install `uuid` to the author table of `page`
pub(crate) fn claim(page: &mut BlocksPage, uuid: &str) {
    let mut held = live(page);
    held.edit_as(install(uuid)).unwrap();
    *page = held.to_blocks();
}

/// the place right after the item `item`, or the start for [`CrdtId::END`]
pub(crate) fn after(page: &Page, item: CrdtId) -> super::At {
    if item == CrdtId::END {
        super::At::Start
    } else {
        super::At::After(page.slot_of(item).unwrap())
    }
}

/// draw `line` on the node `layer` as the install `uuid` at `at`, returning the stroke's id
pub(crate) fn draw(
    page: &mut Page,
    uuid: &str,
    layer: CrdtId,
    at: super::At,
    line: &super::blocks::Stroke,
) -> Result<CrdtId, super::LayerError> {
    let slot = page
        .edit_as(install(uuid))
        .unwrap()
        .layer_at(layer)
        .unwrap()
        .add_stroke_from(at, line)?;
    Ok(page.id_of(slot).unwrap())
}

/// the slot the install `uuid` holds in the page's author table, if it holds one
pub(crate) fn slot_held(page: &Page, uuid: &str) -> Option<u16> {
    let held = install(uuid);
    page.to_blocks()
        .blocks
        .iter()
        .find_map(|block| match &block.body {
            BlockBody::AuthorIds(rows) => rows
                .iter()
                .find(|row| row.install() == held)
                .map(|row| row.author),
            _ => None,
        })
}

/// read a page, checking it writes back to the same bytes
fn read(bytes: &[u8]) -> BlocksPage {
    let page = BlocksPage::read(bytes).unwrap();
    assert_eq!(page.to_bytes(), bytes, "{page:?}");
    page
}

fn read_one(bytes: &[u8]) -> Block {
    let mut page = read(bytes);
    assert_eq!(page.blocks.len(), 1, "{page:?}");
    page.blocks.remove(0)
}

fn envelope(
    writer: &mut Writer,
    parent: CrdtId,
    item: CrdtId,
    left: CrdtId,
    right: CrdtId,
    deleted_length: u32,
) {
    writer.tagged_id(1, parent);
    writer.tagged_id(2, item);
    writer.tagged_id(3, left);
    writer.tagged_id(4, right);
    writer.tagged_u32(5, deleted_length);
}

fn lww_string(writer: &mut Writer, index: u64, timestamp: CrdtId, text: &str, is_ascii: u8) {
    writer.subblock(index, |lww| {
        lww.tagged_id(1, timestamp);
        lww.subblock(2, |string| {
            string.length(text.len());
            string.u8(is_ascii);
            string.bytes(text.as_bytes());
        });
    });
}

fn lww_bool(writer: &mut Writer, index: u64, timestamp: CrdtId, value: bool) {
    writer.subblock(index, |lww| {
        lww.tagged_id(1, timestamp);
        lww.tagged_bool(2, value);
    });
}

fn migration_info() -> Vec<u8> {
    body(|writer| {
        writer.tagged_id(1, id(1, 1));
        writer.tagged_bool(2, true);
        writer.tagged_bool(3, false);
    })
}

fn scene_tree(node: CrdtId, parent: CrdtId) -> Vec<u8> {
    body(|writer| {
        writer.tagged_id(1, node);
        writer.tagged_id(2, id(0, 0));
        writer.tagged_bool(3, true);
        writer.subblock(4, |inner| inner.tagged_id(1, parent));
    })
}

fn tree_node(node: CrdtId, label: &str, anchored: bool) -> Vec<u8> {
    body(|writer| {
        writer.tagged_id(1, node);
        lww_string(writer, 2, id(0, 12), label, 1);
        lww_bool(writer, 3, id(0, 0), true);
        if anchored {
            writer.subblock(7, |lww| {
                lww.tagged_id(1, id(1, 2));
                lww.tagged_id(2, id(1, 3));
            });
            writer.subblock(8, |lww| {
                lww.tagged_id(1, id(1, 2));
                lww.tagged_u8(2, 4);
            });
            writer.subblock(9, |lww| {
                lww.tagged_id(1, id(1, 2));
                lww.tagged_f32(2, 1.5);
            });
            writer.subblock(10, |lww| {
                lww.tagged_id(1, id(1, 2));
                lww.tagged_f32(2, -2.0);
            });
        }
    })
}

fn group_item(parent: CrdtId, item: CrdtId, left: CrdtId, right: CrdtId, node: CrdtId) -> Vec<u8> {
    body(|writer| {
        envelope(writer, parent, item, left, right, 0);
        writer.subblock(6, |value| {
            value.u8(0x02);
            value.tagged_id(2, node);
        });
    })
}

/// a stroke with packed points, or with no value if `points` is `None`
fn line_item(
    parent: CrdtId,
    item: CrdtId,
    left: CrdtId,
    right: CrdtId,
    points: Option<&[(f32, f32)]>,
) -> Vec<u8> {
    line_item_deleted(
        parent,
        item,
        left,
        right,
        points,
        u32::from(points.is_none()),
    )
}

/// a stroke as [`line_item`] writes it, with `deleted` as its deleted length
fn line_item_deleted(
    parent: CrdtId,
    item: CrdtId,
    left: CrdtId,
    right: CrdtId,
    points: Option<&[(f32, f32)]>,
    deleted: u32,
) -> Vec<u8> {
    body(|writer| {
        envelope(writer, parent, item, left, right, deleted);
        if let Some(points) = points {
            writer.subblock(6, |value| {
                value.u8(0x03);
                value.tagged_u32(1, 17);
                value.tagged_u32(2, 0);
                value.tagged_f64(3, 2.0);
                value.tagged_f32(4, 0.0);
                value.subblock(5, |inner| {
                    for (x, y) in points {
                        inner.f32(*x);
                        inner.f32(*y);
                        inner.u16(40);
                        inner.u16(16);
                        inner.u8(128);
                        inner.u8(204);
                    }
                });
                value.tagged_id(6, id(1, 99));
            });
        }
    })
}

fn tombstone(parent: CrdtId, item: CrdtId, left: CrdtId, right: CrdtId) -> Vec<u8> {
    body(|writer| envelope(writer, parent, item, left, right, 1))
}

fn highlight_item(with_length: bool) -> Vec<u8> {
    body(|writer| {
        envelope(writer, id(0, 11), id(1, 30), id(0, 0), id(0, 0), 0);
        writer.subblock(6, |value| {
            value.u8(0x01);
            value.tagged_u32(2, 5);
            if with_length {
                value.tagged_u32(3, 4);
            }
            value.tagged_u32(4, 3);
            value.subblock(5, |string| {
                string.length(4);
                string.u8(1);
                string.bytes(b"word");
            });
            value.subblock(6, |rectangles| {
                rectangles.varuint(1);
                for number in [1.0, 2.0, 3.0, 4.0] {
                    rectangles.f64(number);
                }
            });
            value.tagged_u32(10, 0xff00_ff00);
        });
    })
}

fn text_run(
    writer: &mut Writer,
    item: CrdtId,
    left: CrdtId,
    right: CrdtId,
    deleted: u32,
    text: Option<&str>,
) {
    writer.subblock(0, |inner| {
        inner.tagged_id(2, item);
        inner.tagged_id(3, left);
        inner.tagged_id(4, right);
        inner.tagged_u32(5, deleted);
        if let Some(text) = text {
            inner.subblock(6, |value| {
                value.length(text.len());
                value.u8(1);
                value.bytes(text.as_bytes());
            });
        }
    });
}

/// typed text from runs `(item, left, right, deleted_length, text)` and `(char, timestamp, style)`s
fn root_text(
    runs: &[(CrdtId, CrdtId, CrdtId, u32, Option<&str>)],
    styles: &[(CrdtId, CrdtId, u8)],
) -> Vec<u8> {
    body(|writer| {
        writer.tagged_id(1, id(0, 0));
        writer.subblock(2, |text| {
            text.subblock(1, |outer| {
                outer.subblock(1, |inner| {
                    inner.length(runs.len());
                    for (item, left, right, deleted, value) in runs {
                        text_run(inner, *item, *left, *right, *deleted, *value);
                    }
                });
            });
            text.subblock(2, |outer| {
                outer.subblock(1, |inner| {
                    inner.length(styles.len());
                    for (char_id, timestamp, style) in styles {
                        inner.id(*char_id);
                        inner.tagged_id(1, *timestamp);
                        inner.subblock(2, |value| {
                            value.u8(17);
                            value.u8(*style);
                        });
                    }
                });
            });
        });
        writer.subblock(3, |position| {
            position.f64(-468.0);
            position.f64(234.0);
        });
        writer.tagged_f32(4, 936.0);
    })
}

const TABLET: &str = "495ba59f-c943-2b5c-b455-3682f6948906";

fn author_ids(rows: &[(&[u8], u16)]) -> Vec<u8> {
    body(|writer| {
        writer.length(rows.len());
        for (uuid, author) in rows {
            writer.subblock(0, |inner| {
                inner.length(uuid.len());
                inner.bytes(uuid);
                inner.u16(*author);
            });
        }
    })
}

fn tablet_uuid() -> Vec<u8> {
    AuthorId::new(install(TABLET), 1).uuid.to_vec()
}

fn page_info(type_folio: Option<u32>) -> Vec<u8> {
    body(|writer| {
        writer.tagged_u32(1, 7);
        writer.tagged_u32(2, 3);
        writer.tagged_u32(3, 120);
        writer.tagged_u32(4, 9);
        if let Some(count) = type_folio {
            writer.tagged_u32(5, count);
        }
    })
}

fn scene_info() -> Vec<u8> {
    body(|writer| {
        writer.subblock(1, |lww| {
            lww.tagged_id(1, id(0, 1));
            lww.tagged_id(2, id(0, 11));
        });
        lww_bool(writer, 2, id(0, 1), true);
        lww_bool(writer, 3, id(0, 1), false);
        writer.subblock(5, |size| {
            size.u32(1404);
            size.u32(1872);
        });
    })
}

/// a one-layer page with one block of every type the tablet writes, and one unknown
fn every_block() -> Vec<u8> {
    let layer = id(0, 11);
    page(&[
        (0x00, 1, migration_info()),
        (0x09, 1, author_ids(&[(&tablet_uuid(), 1)])),
        (0x0a, 1, page_info(Some(0))),
        (0x0d, 1, scene_info()),
        (0x01, 1, scene_tree(layer, CrdtId::ROOT)),
        (
            0x07,
            1,
            root_text(
                &[(id(1, 16), id(0, 0), id(0, 0), 0, Some("hi"))],
                &[(id(0, 0), id(1, 15), 1)],
            ),
        ),
        (0x02, 1, tree_node(CrdtId::ROOT, "", false)),
        (0x02, 1, tree_node(layer, "Layer 1", true)),
        (
            0x04,
            1,
            group_item(CrdtId::ROOT, id(0, 13), id(0, 0), id(0, 0), layer),
        ),
        (
            0x05,
            2,
            line_item(layer, id(1, 20), id(0, 0), id(0, 0), Some(&[(1.0, 2.0)])),
        ),
        (0x03, 1, highlight_item(true)),
        (0x06, 1, tombstone(layer, id(1, 21), id(1, 20), id(0, 0))),
        (0x08, 1, tombstone(layer, id(1, 22), id(1, 21), id(0, 0))),
        (0x0b, 1, vec![1, 2, 3]),
    ])
}

fn testdata() -> PathBuf {
    Path::new(concat!(env!("CARGO_MANIFEST_DIR"), "/../testdata")).to_path_buf()
}

/// the committed fixtures, by path under `testdata/`, with the bytes of each
fn committed_fixtures() -> Vec<(&'static str, Vec<u8>)> {
    let fixtures = vec![
        ("rm/every-block.rm", every_block()),
        ("rm/quirk-header-padding.rm", quirk_header_padding()),
        ("rm/quirk-short-tail.rm", quirk_short_tail()),
        ("rm/quirk-string-flag.rm", quirk_string_flag()),
        (
            "rm/quirk-glyph-without-length.rm",
            page(&[(0x03, 1, highlight_item(false))]),
        ),
        ("rm/quirk-text-runs.rm", quirk_text_runs()),
        ("rm/quirk-author-ids.rm", quirk_author_ids()),
        ("rm/quirk-v1-points.rm", quirk_v1_points()),
        ("rm/quirk-overrun-block.rm", quirk_overrun_block()),
        ("rm/quirk-unparsed-blocks.rm", quirk_unparsed_blocks()),
        ("rm/quirk-block-tail.rm", quirk_block_tail()),
        ("rm/crdt-example.rm", scene::crdt_example()),
        ("rm/tombstone-anchor.rm", scene::tombstone_anchor()),
        ("rm/compacted-tombstone.rm", scene::compacted_tombstone()),
        ("rm/nested-group.rm", scene::nested_group(false)),
        ("rm/version-5.rm", v5::version_5_page()),
        ("rm/version-3.rm", v5::version_3_page()),
        ("rm/typed-width.rm", stamped::typed_at(1, 936.0, id(1, 27))),
        ("rm/tablet-formats.rm", formats::tablet_formats()),
    ];
    fixtures
        .into_iter()
        .chain(merge::merge_fixtures())
        .collect()
}

/// pages the fuzz targets start from, which no reader shows or rmapi-js 14.x read another way
#[cfg(feature = "library")]
pub(crate) fn seed_pages() -> Vec<(&'static str, Vec<u8>)> {
    vec![
        ("node-placed-twice.rm", scene::placed_twice(40)),
        ("nested-chain.rm", scene::nested_chain(300)),
        ("erased-with-value.rm", scene::nested_group(true)),
        ("typed-formats.rm", typed_formats()),
    ]
}

/// typed text with format codes, paragraph styles and a character typed into an erased run
#[cfg(feature = "library")]
fn typed_formats() -> Vec<u8> {
    use super::DeviceModel;
    let mut page = Page::blank(DeviceModel::Rm110);
    page.edit_as(crate::entities::InstallId::named("typist"))
        .unwrap();
    page.create_text(DeviceModel::Rm110).unwrap();
    page.replace_text(0..0, "title\nabcdef\nlast").unwrap();
    page.insert_format(0, 1).unwrap();
    page.insert_format(5, 2).unwrap();
    page.set_paragraph_style(0, ParagraphStyle::Heading)
        .unwrap();
    page.set_paragraph_style(13, ParagraphStyle::Bullet)
        .unwrap();

    let mut copy = page.clone();
    copy.keep_ops();
    copy.edit_as(crate::entities::InstallId::named("other typist"))
        .unwrap()
        .text()
        .or_create(DeviceModel::Rm110)
        .unwrap()
        .insert(super::TextOffset::from_units(9), "X")
        .unwrap();
    page.replace_text(7..11, "").unwrap();
    for op in copy.take_ops() {
        page.apply(&op).unwrap();
    }
    let bytes = page.to_bytes();
    let text = read(&bytes).resolve().unwrap().text.unwrap();
    assert_eq!(text.paragraphs[1].text, "aXf");
    bytes
}

/// rewrites the files when `RMAPI_WRITE_FIXTURES=1` is set
#[test]
fn committed_fixtures_match_their_builders() {
    let write = std::env::var_os("RMAPI_WRITE_FIXTURES").is_some();
    for (name, bytes) in committed_fixtures() {
        let path = testdata().join(name);
        if write {
            std::fs::create_dir_all(path.parent().unwrap()).unwrap();
            std::fs::write(&path, &bytes).unwrap();
        }
        assert_eq!(
            std::fs::read(&path).unwrap(),
            bytes,
            "{name} is out of date"
        );
    }
}

/// every `.rm` file under `testdata/`
fn all_pages() -> Vec<PathBuf> {
    fn walk(directory: &Path, out: &mut Vec<PathBuf>) {
        let Ok(entries) = std::fs::read_dir(directory) else {
            return;
        };
        for entry in entries {
            let path = entry.unwrap().path();
            if path.is_dir() {
                walk(&path, out);
            } else if path.extension().is_some_and(|extension| extension == "rm") {
                out.push(path);
            }
        }
    }
    let mut out = Vec::new();
    walk(&testdata(), &mut out);
    out.sort();
    if !testdata().join("private/pages").is_dir() {
        eprintln!("note: testdata/private/pages is absent; only committed pages are checked");
    }
    out
}

fn is_private(path: &Path) -> bool {
    path.starts_with(testdata().join("private"))
}

#[test]
fn reads_and_writes_back_every_page() {
    for path in all_pages() {
        let bytes = std::fs::read(&path).unwrap();
        let page = Page::read(&bytes).unwrap_or_else(|error| panic!("{path:?}: {error}"));
        assert!(
            page.to_bytes() == bytes,
            "{path:?} does not write back byte for byte"
        );
        if let (true, Ok(page)) = (is_private(&path), BlocksPage::read(&bytes)) {
            for block in &page.blocks {
                assert!(
                    !matches!(block.body, BlockBody::Unparsed(_)),
                    "{path:?} has a block of type {:#04x} that did not parse",
                    block.body.block_type(),
                );
                // scene info carries a tag 6 subblock no reader models yet
                if block.body.block_type() != 0x0d {
                    assert!(block.tail.is_empty(), "{path:?} has a block tail");
                }
            }
            assert!(page.trailing.is_empty(), "{path:?} has trailing bytes");
        }
    }
}

#[test]
fn reads_every_block_type() {
    let page = read(&every_block());
    let types: Vec<u8> = page
        .blocks
        .iter()
        .map(|block| block.body.block_type())
        .collect();
    assert_eq!(
        types,
        [
            0x00, 0x09, 0x0a, 0x0d, 0x01, 0x07, 0x02, 0x02, 0x04, 0x05, 0x03, 0x06, 0x08, 0x0b
        ]
    );
    assert!(page.blocks.iter().all(|block| block.tail.is_empty()));
    assert_eq!(page.trailing, b"");
}

#[test]
fn reads_migration_info() {
    let block = read_one(&page(&[(0x00, 1, migration_info())]));
    assert_eq!(block.min_version, 1);
    let BlockBody::MigrationInfo(info) = block.body else {
        panic!("{block:?}")
    };
    assert_eq!(info.migration_id, id(1, 1));
    assert!(info.is_device);
    assert_eq!(info.unknown_flag, Some(false));

    let short = body(|writer| {
        writer.tagged_id(1, id(1, 1));
        writer.tagged_bool(2, false);
    });
    let block = read_one(&page(&[(0x00, 1, short)]));
    let BlockBody::MigrationInfo(info) = block.body else {
        panic!("{block:?}")
    };
    assert_eq!(info.unknown_flag, None);
}

#[test]
fn reads_scene_tree() {
    let block = read_one(&page(&[(0x01, 1, scene_tree(id(0, 11), CrdtId::ROOT))]));
    let BlockBody::SceneTree(tree) = block.body else {
        panic!("{block:?}")
    };
    assert_eq!(
        (tree.tree_id, tree.node_id, tree.is_update, tree.parent_id),
        (id(0, 11), id(0, 0), true, CrdtId::ROOT)
    );
}

#[test]
fn reads_tree_node_with_and_without_anchor() {
    let block = read_one(&page(&[(0x02, 1, tree_node(id(0, 11), "Layer 1", false))]));
    let BlockBody::TreeNode(node) = block.body else {
        panic!("{block:?}")
    };
    assert_eq!(node.label.value, WireString::new("Layer 1"));
    assert_eq!(node.label.timestamp, id(0, 12));
    assert_eq!(
        node.visible,
        LwwValue {
            timestamp: id(0, 0),
            value: true
        }
    );
    assert_eq!(node.anchor, None);

    let block = read_one(&page(&[(0x02, 1, tree_node(id(0, 11), "", true))]));
    let BlockBody::TreeNode(node) = block.body else {
        panic!("{block:?}")
    };
    let Some(Anchor {
        id: anchor,
        kind,
        threshold,
        origin_x,
    }) = node.anchor
    else {
        panic!()
    };
    assert_eq!(
        (anchor.value, kind.value, threshold.value, origin_x.value),
        (id(1, 3), 4, 1.5, -2.0)
    );
}

#[test]
fn reads_group_item() {
    let block = read_one(&page(&[(
        0x04,
        1,
        group_item(CrdtId::ROOT, id(0, 13), id(0, 0), id(0, 0), id(0, 11)),
    )]));
    let BlockBody::Group(group) = block.body else {
        panic!("{block:?}")
    };
    assert_eq!(group.parent_id, CrdtId::ROOT);
    assert_eq!(group.item.item_id, id(0, 13));
    assert_eq!(group.item.value, Some(id(0, 11)));
}

#[test]
fn reads_line_item() {
    let block = read_one(&page(&[(
        0x05,
        2,
        line_item(
            id(0, 11),
            id(1, 20),
            id(1, 5),
            id(1, 6),
            Some(&[(100.0, 200.0)]),
        ),
    )]));
    let BlockBody::Stroke(line) = block.body else {
        panic!("{block:?}")
    };
    assert_eq!(
        (
            line.item.left_id,
            line.item.right_id,
            line.item.deleted_length
        ),
        (id(1, 5), id(1, 6), 0)
    );
    let value = line.item.value.unwrap();
    assert_eq!(
        (value.pen, value.color, value.thickness_scale),
        (Pen::Fineliner2, Color::Black, 2.0)
    );
    assert_eq!(
        value.points,
        Points::Packed(vec![PackedPoint {
            x: 100.0,
            y: 200.0,
            speed: 40,
            width: 16,
            direction: 128,
            pressure: 204
        }])
    );
    assert_eq!(value.points.len(), 1);
    assert!(!value.points.is_empty());
    assert_eq!(
        (value.timestamp_id, value.move_id, value.color_rgba),
        (Some(id(1, 99)), None, None)
    );
}

#[test]
fn reads_a_line_without_a_value_as_erased() {
    let block = read_one(&page(&[(
        0x05,
        2,
        line_item(id(0, 11), id(1, 20), id(0, 0), id(0, 0), None),
    )]));
    let BlockBody::Stroke(line) = block.body else {
        panic!("{block:?}")
    };
    assert_eq!(line.item.value, None);
    assert_eq!(line.item.deleted_length, 1);
}

#[test]
fn reads_version_1_points_as_floats() {
    let block = read_one(&quirk_v1_points());
    let BlockBody::Stroke(line) = block.body else {
        panic!("{block:?}")
    };
    let value = line.item.value.unwrap();
    assert_eq!(value.color, Color::from_code(99));
    assert_eq!(value.color_rgba, Some(0xffaa_bbcc));
    let Points::Float(points) = value.points else {
        panic!()
    };
    assert_eq!(
        (
            points[0].speed,
            points[0].direction,
            points[0].width,
            points[0].pressure
        ),
        (0.1, 0.2, 0.3, 0.4)
    );
}

/// a version 1 stroke with float points
fn quirk_v1_points() -> Vec<u8> {
    let data = body(|writer| {
        envelope(writer, id(0, 11), id(1, 20), id(0, 0), id(0, 0), 0);
        writer.subblock(6, |value| {
            value.u8(0x03);
            value.tagged_u32(1, 2);
            value.tagged_u32(2, 99);
            value.tagged_f64(3, 1.0);
            value.tagged_f32(4, 0.0);
            value.subblock(5, |points| {
                for number in [1.0, 2.0, 0.1, 0.2, 0.3, 0.4] {
                    points.f32(number);
                }
            });
            value.tagged_u32(8, 0xffaa_bbcc);
        });
    });
    page(&[(0x05, 1, data)])
}

#[test]
fn reads_highlight_item() {
    let block = read_one(&page(&[(0x03, 1, highlight_item(true))]));
    let BlockBody::Highlight(highlight) = block.body else {
        panic!("{block:?}")
    };
    let value = highlight.item.value.unwrap();
    assert_eq!(
        (value.start, value.length, value.color),
        (Some(5), Some(4), Color::Yellow)
    );
    assert_eq!(value.text.text, "word");
    assert_eq!(value.rectangles.len(), 1);
    assert_eq!(
        value.rectangles,
        [Rectangle {
            x: 1.0,
            y: 2.0,
            width: 3.0,
            height: 4.0
        }]
    );
    assert_eq!(value.color_rgba, Some(0xff00_ff00));
}

#[test]
fn reads_a_highlight_without_a_length() {
    let block = read_one(&page(&[(0x03, 1, highlight_item(false))]));
    let BlockBody::Highlight(highlight) = block.body else {
        panic!("{block:?}")
    };
    assert_eq!(highlight.item.value.unwrap().length, None);
}

#[test]
fn reads_both_tombstone_forms() {
    for block_type in [0x06, 0x08] {
        let block = read_one(&page(&[(
            block_type,
            1,
            tombstone(id(0, 11), id(1, 21), id(1, 20), id(0, 0)),
        )]));
        let (BlockBody::Text(item) | BlockBody::Tombstone(item)) = block.body else {
            panic!("{block:?}")
        };
        assert_eq!(
            (item.item.item_id, item.item.left_id, item.item.value),
            (id(1, 21), id(1, 20), None)
        );
    }
}

#[test]
fn keeps_a_tombstone_value_as_bytes() {
    let data = body(|writer| {
        envelope(writer, id(0, 11), id(1, 21), id(0, 0), id(0, 0), 0);
        writer.subblock(6, |value| value.bytes(&[7, 8, 9]));
    });
    let block = read_one(&page(&[(0x08, 1, data)]));
    let BlockBody::Tombstone(item) = block.body else {
        panic!("{block:?}")
    };
    let value = item.item.value.unwrap();
    assert_eq!((value.item_type, value.data), (7, vec![8, 9]));
}

#[test]
fn reads_root_text() {
    let data = root_text(
        &[
            (id(1, 16), id(0, 0), id(0, 0), 0, Some("hello")),
            (id(1, 30), id(1, 20), id(0, 0), 3, None),
            (id(1, 40), id(1, 16), id(0, 0), 0, Some("")),
        ],
        &[(id(0, 0), id(1, 15), 2), (id(1, 18), id(1, 19), 42)],
    );
    let block = read_one(&page(&[(0x07, 1, data)]));
    let BlockBody::RootText(text) = block.body else {
        panic!("{block:?}")
    };
    assert_eq!(text.items.len(), 3);
    assert_eq!(text.items[0].value.as_ref().unwrap().text.text, "hello");
    assert_eq!(text.items[1].value, None);
    assert_eq!(text.items[1].deleted_length, 3);
    assert_eq!(text.items[2].value.as_ref().unwrap().text.text, "");
    assert_eq!(text.styles[0].style.value.style, ParagraphStyle::Heading);
    assert_eq!(text.styles[0].style.value.marker, 17);
    assert_eq!(text.styles[1].char_id, id(1, 18));
    assert_eq!(
        text.styles[1].style.value.style,
        ParagraphStyle::from_code(42)
    );
    assert_eq!((text.pos_x, text.pos_y, text.width), (-468.0, 234.0, 936.0));
    assert_eq!(text.stamped_width, None);
}

#[test]
fn reads_a_stamped_text_width() {
    let mut data = root_text(&[(id(1, 16), id(0, 0), id(0, 0), 0, Some("hello"))], &[]);
    let stamped = body(|writer| {
        writer.subblock(5, |outer| {
            outer.subblock(1, |inner| {
                inner.tagged_id(1, id(1, 21));
                inner.tagged_f32(2, 800.0);
            });
        });
    });
    data.extend_from_slice(&stamped);
    let bytes = page(&[(0x07, 1, data)]);
    let block = read_one(&bytes);
    assert_eq!(block.tail, Vec::<u8>::new());
    let BlockBody::RootText(text) = block.body else {
        panic!("{block:?}")
    };
    assert_eq!(text.width, 936.0);
    assert_eq!(
        text.stamped_width,
        Some(LwwValue {
            timestamp: id(1, 21),
            value: 800.0
        })
    );
    let live = Page::read(&bytes).unwrap();
    assert!(!live.is_read_only());
    assert_eq!(live.to_bytes(), bytes);
}

/// the page typed on a Paper Pro, which only the main checkout keeps
#[test]
fn reads_the_width_a_tablet_stamps() {
    let path = testdata().join("private/pages/typed-text.rm");
    let Ok(bytes) = std::fs::read(&path) else {
        eprintln!(
            "note: {} is absent; the tablet's stamped width is not checked",
            path.display()
        );
        return;
    };
    let page = read(&bytes);
    let texts: Vec<_> = page
        .blocks
        .iter()
        .filter_map(|block| match &block.body {
            BlockBody::RootText(text) => Some((text, &block.tail)),
            _ => None,
        })
        .collect();
    let [(text, tail)] = texts.as_slice() else {
        panic!("{texts:?}")
    };
    assert_eq!(**tail, Vec::<u8>::new());
    assert_eq!(
        (text.pos_x, text.pos_y, text.width),
        (-576.0, 234.0, 1152.0)
    );
    assert_eq!(
        text.stamped_width,
        Some(LwwValue {
            timestamp: id(0, 2),
            value: 1152.0
        })
    );
    assert_eq!(Page::read(&bytes).unwrap().to_bytes(), bytes);

    let mut ours = Page::blank(super::DeviceModel::Rm02a);
    ours.edit_as(crate::entities::InstallId::named("typist"))
        .unwrap()
        .text()
        .or_create(super::DeviceModel::Rm110)
        .unwrap();
    let ours = ours.to_blocks();
    let made = ours
        .blocks
        .iter()
        .find_map(|block| match &block.body {
            BlockBody::RootText(text) => Some(text),
            _ => None,
        })
        .unwrap();
    assert_eq!(
        (made.pos_x, made.pos_y, made.width, made.stamped_width),
        (text.pos_x, text.pos_y, text.width, text.stamped_width),
        "new text on a Paper Pro page takes the box the tablet wrote"
    );
}

#[test]
fn reads_a_format_code() {
    let data = body(|writer| {
        writer.tagged_id(1, id(0, 0));
        writer.subblock(2, |text| {
            text.subblock(1, |outer| {
                outer.subblock(1, |inner| {
                    inner.varuint(1);
                    inner.subblock(0, |item| {
                        item.tagged_id(2, id(1, 16));
                        item.tagged_id(3, id(0, 0));
                        item.tagged_id(4, id(0, 0));
                        item.tagged_u32(5, 0);
                        item.subblock(6, |value| {
                            value.varuint(0);
                            value.u8(1);
                            value.tagged_u32(2, 7);
                        });
                    });
                });
            });
            text.subblock(2, |outer| outer.subblock(1, |inner| inner.varuint(0)));
        });
        writer.subblock(3, |position| {
            position.f64(0.0);
            position.f64(0.0);
        });
        writer.tagged_f32(4, 1.0);
    });
    let block = read_one(&page(&[(0x07, 1, data)]));
    let BlockBody::RootText(text) = block.body else {
        panic!("{block:?}")
    };
    let run = text.items[0].value.as_ref().unwrap();
    assert_eq!((run.text.text.as_str(), run.format), ("", Some(7)));
}

#[test]
fn reads_author_ids() {
    let block = read_one(&page(&[(
        0x09,
        1,
        author_ids(&[(&tablet_uuid(), 1), (&tablet_uuid(), 2)]),
    )]));
    let BlockBody::AuthorIds(authors) = block.body else {
        panic!("{block:?}")
    };
    assert_eq!(authors.len(), 2);
    assert_eq!(authors[0].install().to_string(), TABLET);
    assert_eq!(authors[1].uuid, authors[0].uuid);
    assert_eq!(authors[1].author, 2);
    assert_eq!(AuthorId::new(TABLET.parse().unwrap(), 1), authors[0]);
}

#[test]
fn an_author_table_with_a_uuid_of_another_length_is_kept_unread() {
    let rows = author_ids(&[(&tablet_uuid(), 1), (&[1, 2, 3], 2)]);
    let bytes = page(&[(0x09, 1, rows)]);
    let read = BlocksPage::read(&bytes).unwrap();
    assert!(matches!(read.blocks[0].body, BlockBody::Unparsed(_)));
    assert_eq!(read.to_bytes(), bytes);
}

#[test]
fn reads_page_info() {
    let block = read_one(&page(&[(0x0a, 1, page_info(None))]));
    let BlockBody::PageInfo(info) = block.body else {
        panic!("{block:?}")
    };
    assert_eq!(
        (
            info.loads_count,
            info.merges_count,
            info.text_chars_count,
            info.text_lines_count
        ),
        (7, 3, 120, 9)
    );
    assert_eq!(info.type_folio_use_count, None);

    let block = read_one(&page(&[(0x0a, 1, page_info(Some(0)))]));
    let BlockBody::PageInfo(info) = block.body else {
        panic!("{block:?}")
    };
    assert_eq!(info.type_folio_use_count, Some(0));
}

#[test]
fn reads_scene_info() {
    let block = read_one(&page(&[(0x0d, 1, scene_info())]));
    let BlockBody::SceneInfo(info) = block.body else {
        panic!("{block:?}")
    };
    assert_eq!(info.current_layer.value, id(0, 11));
    assert_eq!(info.background_visible.map(|lww| lww.value), Some(true));
    assert_eq!(info.root_document_visible.map(|lww| lww.value), Some(false));
    assert_eq!(info.paper_size, Some((1404, 1872)));

    let minimal = body(|writer| {
        writer.subblock(1, |lww| {
            lww.tagged_id(1, id(0, 1));
            lww.tagged_id(2, id(0, 11));
        });
    });
    let block = read_one(&page(&[(0x0d, 1, minimal)]));
    let BlockBody::SceneInfo(info) = block.body else {
        panic!("{block:?}")
    };
    assert_eq!(
        (
            info.background_visible,
            info.root_document_visible,
            info.paper_size
        ),
        (None, None, None)
    );
}

#[test]
fn keeps_an_unknown_block_type() {
    let block = read_one(&page(&[(0x0b, 1, vec![1, 2, 3])]));
    let BlockBody::Unparsed(unparsed) = block.body else {
        panic!("{block:?}")
    };
    assert_eq!(
        (unparsed.block_type, unparsed.data, unparsed.declared_length),
        (0x0b, vec![1, 2, 3], None)
    );
}

#[test]
fn keeps_a_block_that_does_not_parse() {
    // tag 1 as a byte where page info wants four bytes
    let block = read_one(&page(&[(0x0a, 1, vec![0x11, 0x05])]));
    let BlockBody::Unparsed(unparsed) = &block.body else {
        panic!("{block:?}")
    };
    assert_eq!(unparsed.data, [0x11, 0x05]);
    assert_eq!(block.body.block_type(), 0x0a);
}

#[test]
fn keeps_a_subblock_with_an_unread_tail_as_bytes() {
    let data = body(|writer| {
        writer.tagged_id(1, id(0, 11));
        writer.tagged_id(2, id(0, 0));
        writer.tagged_bool(3, true);
        writer.subblock(4, |inner| {
            inner.tagged_id(1, CrdtId::ROOT);
            inner.u8(0xff);
        });
    });
    std::assert_matches!(
        read_one(&page(&[(0x01, 1, data)])).body,
        BlockBody::Unparsed(_)
    );
}

#[test]
fn keeps_an_unread_block_tail() {
    let mut data = page_info(None);
    data.extend_from_slice(&[0x6c, 0, 0, 0, 0]);
    let block = read_one(&page(&[(0x0a, 1, data)]));
    std::assert_matches!(block.body, BlockBody::PageInfo(_));
    assert_eq!(block.tail, [0x6c, 0, 0, 0, 0]);
}

#[test]
fn keeps_a_block_that_overruns_the_file() {
    let mut bytes = page(&[(0x00, 1, vec![1, 2, 3, 4])]);
    bytes[HEADER_LENGTH..HEADER_LENGTH + 4].copy_from_slice(&0x7fff_ffffu32.to_le_bytes());
    let block = read_one(&bytes);
    let BlockBody::Unparsed(unparsed) = block.body else {
        panic!("{block:?}")
    };
    assert_eq!(
        (unparsed.data, unparsed.declared_length),
        (vec![1, 2, 3, 4], Some(0x7fff_ffff))
    );
}

#[test]
fn keeps_a_short_tail_after_the_last_block() {
    let mut bytes = page(&[(0x0a, 1, page_info(None))]);
    bytes.extend_from_slice(&[0, 0, 0]);
    let page = read(&bytes);
    assert_eq!(page.blocks.len(), 1);
    assert_eq!(page.trailing, [0, 0, 0]);
}

#[test]
fn keeps_the_header_padding() {
    let mut bytes = page(&[]);
    bytes[HEADER_LENGTH - 1] = 0;
    assert_eq!(read(&bytes).header[HEADER_LENGTH - 1], 0);
}

#[test]
fn rejects_a_header_that_is_not_version_6() {
    assert_eq!(BlocksPage::read(b"short"), Err(ReadError::NotVersion6));
    let bytes = format!("{:43}", "reMarkable .lines file, version=5").into_bytes();
    assert_eq!(BlocksPage::read(&bytes), Err(ReadError::NotVersion6));
}

#[test]
fn keeps_non_utf8_strings_as_bytes() {
    let data = body(|writer| {
        writer.tagged_id(1, id(0, 11));
        writer.subblock(2, |lww| {
            lww.tagged_id(1, id(0, 12));
            lww.subblock(2, |string| {
                string.length(1);
                string.u8(1);
                string.u8(0xff);
            });
        });
        lww_bool(writer, 3, id(0, 0), true);
    });
    std::assert_matches!(
        read_one(&page(&[(0x02, 1, data)])).body,
        BlockBody::Unparsed(_)
    );
}

#[test]
fn formats_ids_like_the_design_doc() {
    assert_eq!(id(1, 14).to_string(), "1:14");
    assert_eq!(CrdtId::default(), CrdtId::END);
}

/// a header padded with zero bytes
fn quirk_header_padding() -> Vec<u8> {
    let mut bytes = page(&[(0x0a, 1, page_info(None))]);
    bytes[HEADER.len()..HEADER_LENGTH].fill(0);
    bytes
}

/// three bytes after the last block
fn quirk_short_tail() -> Vec<u8> {
    let mut bytes = page(&[(0x0a, 1, page_info(None))]);
    bytes.extend_from_slice(&[0, 0, 0]);
    bytes
}

/// strings with the ascii flag set for non-ascii text and unset for ascii
fn quirk_string_flag() -> Vec<u8> {
    let flagged = |node: CrdtId, label: &str, is_ascii: u8| {
        body(|writer| {
            writer.tagged_id(1, node);
            lww_string(writer, 2, id(0, 12), label, is_ascii);
            lww_bool(writer, 3, id(0, 0), true);
        })
    };
    page(&[
        (0x02, 1, flagged(id(0, 11), "Ébauche", 1)),
        (0x02, 1, flagged(id(0, 14), "plain", 0)),
    ])
}

/// an empty run, a format code with bytes before it, and duplicate styles
fn quirk_text_runs() -> Vec<u8> {
    text_runs_styled(&[(id(1, 20), 17), (id(1, 21), 18)])
}

/// typed text with an explicitly empty run and a format code with string bytes before it,
/// its end styled once for each of `styles`, a timestamp and a marker byte
pub(crate) fn text_runs_styled(styles: &[(CrdtId, u8)]) -> Vec<u8> {
    let data = body(|writer| {
        writer.tagged_id(1, id(0, 0));
        writer.subblock(2, |text| {
            text.subblock(1, |outer| {
                outer.subblock(1, |inner| {
                    inner.varuint(3);
                    text_run(inner, id(1, 16), id(0, 0), id(0, 0), 0, Some("ab"));
                    text_run(inner, id(1, 18), id(1, 17), id(0, 0), 0, Some(""));
                    inner.subblock(0, |item| {
                        item.tagged_id(2, id(1, 19));
                        item.tagged_id(3, id(1, 16));
                        item.tagged_id(4, id(1, 17));
                        item.tagged_u32(5, 0);
                        item.subblock(6, |value| {
                            value.varuint(1);
                            value.u8(0);
                            value.bytes(b"x");
                            value.tagged_u32(2, 3);
                        });
                    });
                });
            });
            text.subblock(2, |outer| {
                outer.subblock(1, |inner| {
                    inner.varuint(styles.len() as u64);
                    for (timestamp, marker) in styles.iter().copied() {
                        inner.id(CrdtId::END);
                        inner.tagged_id(1, timestamp);
                        inner.subblock(2, |value| {
                            value.u8(marker);
                            value.u8(2);
                        });
                    }
                });
            });
        });
        writer.subblock(3, |position| {
            position.f64(0.0);
            position.f64(0.0);
        });
        writer.tagged_f32(4, 100.0);
    });
    page(&[(0x07, 1, data)])
}

/// the same slot twice, and a uuid that is not sixteen bytes
fn quirk_author_ids() -> Vec<u8> {
    page(&[(
        0x09,
        1,
        author_ids(&[(&tablet_uuid(), 1), (&tablet_uuid(), 1), (&[1, 2, 3], 2)]),
    )])
}

/// a block whose declared length runs past the end of the file
fn quirk_overrun_block() -> Vec<u8> {
    let mut bytes = page(&[(0x0a, 1, page_info(None)), (0x00, 1, vec![1, 2, 3, 4])]);
    let at = bytes.len() - 12;
    bytes[at..at + 4].copy_from_slice(&0x7fff_ffffu32.to_le_bytes());
    bytes
}

/// blocks kept as bytes for five different faults
fn quirk_unparsed_blocks() -> Vec<u8> {
    let bad_bool = body(|writer| {
        writer.tagged_id(1, id(1, 1));
        writer.tagged_u8(2, 2);
    });
    let mut redundant = body(|writer| writer.tagged_id(1, id(1, 1)));
    redundant.pop();
    redundant.extend_from_slice(&[0x81, 0x00]);
    redundant.extend_from_slice(&body(|writer| writer.tagged_bool(2, true)));
    let unread = body(|writer| {
        writer.tagged_id(1, id(0, 11));
        writer.tagged_id(2, id(0, 0));
        writer.tagged_bool(3, true);
        writer.subblock(4, |inner| {
            inner.tagged_id(1, CrdtId::ROOT);
            inner.u8(0xff);
        });
    });
    page(&[
        (0x0b, 1, vec![1, 2, 3]),
        (0x0a, 1, vec![0x11, 0x05]),
        (0x00, 1, bad_bool),
        (0x00, 1, redundant),
        (0x01, 1, unread),
    ])
}

/// a tagged field after the last one the reader knows
fn quirk_block_tail() -> Vec<u8> {
    let mut data = page_info(Some(1));
    data.extend_from_slice(&body(|writer| writer.subblock(6, |inner| inner.u32(5))));
    page(&[(0x0a, 1, data)])
}

#[test]
fn keeps_quirks_in_parsed_blocks() {
    let page = read(&quirk_header_padding());
    assert!(page.header.ends_with(&[0; 10]));

    let page = read(&quirk_string_flag());
    let flags: Vec<(String, u8)> = page
        .blocks
        .iter()
        .map(|block| match &block.body {
            BlockBody::TreeNode(node) => (node.label.value.text.clone(), node.label.value.is_ascii),
            other => panic!("{other:?}"),
        })
        .collect();
    assert_eq!(flags, [("Ébauche".to_owned(), 1), ("plain".to_owned(), 0)]);

    let block = read_one(&quirk_text_runs());
    let BlockBody::RootText(text) = block.body else {
        panic!("{block:?}")
    };
    let runs: Vec<Option<(String, u8, Option<u32>)>> = text
        .items
        .iter()
        .map(|item| {
            item.value
                .as_ref()
                .map(|run| (run.text.text.clone(), run.text.is_ascii, run.format))
        })
        .collect();
    assert_eq!(
        runs,
        [
            Some(("ab".to_owned(), 1, None)),
            Some((String::new(), 1, None)),
            Some(("x".to_owned(), 0, Some(3))),
        ]
    );
    let markers: Vec<(CrdtId, u8)> = text
        .styles
        .iter()
        .map(|style| (style.char_id, style.style.value.marker))
        .collect();
    assert_eq!(markers, [(CrdtId::END, 17), (CrdtId::END, 18)]);

    let block = read_one(&quirk_block_tail());
    std::assert_matches!(block.body, BlockBody::PageInfo(_));
    assert_eq!(block.tail, [0x6c, 4, 0, 0, 0, 5, 0, 0, 0]);
}

#[test]
fn keeps_what_does_not_write_back_as_bytes() {
    let page = read(&quirk_unparsed_blocks());
    assert_eq!(page.blocks.len(), 5);
    for block in &page.blocks {
        std::assert_matches!(block.body, BlockBody::Unparsed(_), "{block:?}");
    }
}

#[test]
fn writes_an_edited_page() {
    let mut page = read(&every_block());
    for block in &mut page.blocks {
        if let BlockBody::TreeNode(node) = &mut block.body {
            node.label.value = WireString::new("renamed, and longer than before");
        }
    }
    let bytes = page.to_bytes();
    assert_eq!(BlocksPage::read(&bytes).unwrap(), page);
}

mod convergence;
mod edit;
mod extent;
mod formats;
mod handles;
mod legacy;
mod live;
pub(crate) mod live_edit;
pub(crate) mod merge;
mod read_errors;
mod reading_order;
mod rmapi_js;
mod rules;
mod scene;
mod sessions;
mod stamped;
mod v5;
mod written_order;

#[test]
fn a_page_shows_a_short_summary_without_its_author() {
    use super::{DeviceModel, InstallId};
    let mut page = Page::blank(DeviceModel::Rm110);
    let install = InstallId::parse("0f1e2d3c-4b5a-4968-8778-695a4b3c2d1e").unwrap();
    page.edit_as(install).unwrap().drawing_layer().unwrap();
    let shown = format!("{page:?}");
    assert!(shown.len() < 200, "{shown}");
    assert!(shown.contains("layers: 1"), "{shown}");
    assert!(!shown.contains("0f1e2d3c"), "{shown}");
}

/// an inline format with its offset as UTF-16 code units, to compare with a written one
pub(crate) const fn at_units(
    (offset, format): (super::TextOffset, super::InlineFormat),
) -> (usize, super::InlineFormat) {
    (offset.units(), format)
}

#[test]
fn an_offset_from_a_byte_or_a_char_lands_where_it_names() {
    use super::{DeviceModel, InstallId, TextOffset};
    let mut page = Page::blank(DeviceModel::Rm110);
    let install = InstallId::parse("0f1e2d3c-4b5a-4968-8778-695a4b3c2d1e").unwrap();
    let mut edit = page.edit_as(install).unwrap();
    let mut text = edit.text().or_create(DeviceModel::Rm110).unwrap();
    text.insert(TextOffset::START, "café 🎉 au lait").unwrap();
    let written = text.text().to_string();
    let at = text
        .text()
        .offset_of_byte(written.find("au").unwrap())
        .unwrap();
    assert_eq!(text.text().offset_of_char(7), Some(at));
    text.insert(at, "x").unwrap();
    assert_eq!(text.text().to_string(), "café 🎉 xau lait");
    let end = text.text().end();
    text.insert(end, "!").unwrap();
    assert!(text.text().to_string().ends_with("lait!"));
    // inside the é, inside the 🎉, and past the end
    assert_eq!(text.text().offset_of_byte(4), None);
    assert_eq!(text.text().offset_of_byte(7), None);
    assert_eq!(text.text().offset_of_byte(1000), None);
    assert_eq!(text.text().offset_of_char(1000), None);
}

#[test]
fn a_page_held_from_its_blocks_is_the_page_read_from_its_bytes() {
    use super::model::PageModel;
    let mut drawn = Page::blank(super::DeviceModel::Rm110);
    let install = super::InstallId::parse("0f1e2d3c-4b5a-4968-8778-695a4b3c2d1e").unwrap();
    let points = [[0u8; 14]];
    let stroke = super::EncodedStroke::new(
        Pen::Fineliner2,
        Color::Black,
        super::PointBytes::Packed(&points),
    );
    drawn
        .edit_as(install)
        .unwrap()
        .drawing_layer()
        .unwrap()
        .add_strokes(super::At::End, [stroke, stroke])
        .unwrap();
    let mut pages: Vec<(String, Vec<u8>)> = vec![("drawn".to_owned(), drawn.to_bytes())];
    for path in all_pages() {
        pages.push((path.display().to_string(), std::fs::read(&path).unwrap()));
    }
    let mut held_any = false;
    for (name, bytes) in pages {
        let Ok(blocks) = BlocksPage::read(&bytes) else {
            continue;
        };
        let Ok(read) = PageModel::read(&blocks.to_bytes()) else {
            continue;
        };
        let held = PageModel::of_blocks(&blocks);
        assert!(
            matches!(held, Some(Ok(_))),
            "{name} is not held from its blocks"
        );
        let held = held.unwrap().unwrap();
        assert_eq!(held.to_bytes(), read.to_bytes(), "{name}");
        assert_eq!(held.is_read_only(), read.is_read_only(), "{name}");
        held_any = true;
    }
    assert!(held_any, "no page was held");
}

/// a tablet page holding a stroke whose pen tag is written in two bytes, which reads but writes
/// back in one, and that stroke's block body
#[cfg(feature = "library")]
pub(crate) fn quirky_tablet_page() -> (Vec<u8>, Vec<u8>) {
    let quirky = body(|writer| {
        envelope(writer, edit::LAYER, id(1, 14), CrdtId::END, CrdtId::END, 0);
        writer.subblock(6, |value| {
            value.u8(0x03);
            value.bytes(&[0x94, 0x00]);
            value.u32(17);
            value.tagged_u32(2, 0);
            value.tagged_f64(3, 2.0);
            value.tagged_f32(4, 0.0);
            value.subblock(5, |inner| {
                inner.f32(1.0);
                inner.f32(1.0);
                inner.u16(40);
                inner.u16(16);
                inner.u8(128);
                inner.u8(204);
            });
            value.tagged_id(6, id(1, 99));
        });
    });
    let mut blocks = edit::tablet_blocks();
    blocks.push((0x05, 2, quirky.clone()));
    (page(&blocks), quirky)
}
