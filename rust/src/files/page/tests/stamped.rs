//! the page size, the unidentified rectangle and the typed text's width

use super::edit::tablet_blocks;
use super::{body, id, lww_bool, page, read, root_text, testdata};
use crate::entities::InstallId;
use crate::files::page::TextOffset;
use crate::files::page::blocks::BlocksPage;
use crate::files::page::blocks::{BlockBody, CrdtId, LwwValue, RootText, SceneInfo};
use crate::files::page::{
    DeviceModel, EditOp, Page, PageChange, PageChanges, Rectangle, TextWidth, merge_pages,
};

const OURS: &str = "0f1e2d3c-4b5a-4968-8778-695a4b3c2d1e";
const THEIRS: &str = "7a6b5c4d-3e2f-4a1b-8c9d-0e1f2a3b4c5d";

/// scene info as today's Paper Pro writes it, with the text width setting `setting` set at `stamp`
fn scene_info_today(stamp: CrdtId, setting: u8) -> Vec<u8> {
    body(|writer| {
        writer.subblock(1, |lww| {
            lww.tagged_id(1, CrdtId::END);
            lww.tagged_id(2, CrdtId::END);
        });
        lww_bool(writer, 2, CrdtId::END, true);
        lww_bool(writer, 3, CrdtId::END, true);
        writer.subblock(5, |size| {
            size.u32(1620);
            size.u32(2160);
        });
        writer.subblock(6, |lww| {
            lww.tagged_id(1, CrdtId::END);
            lww.subblock(2, |rectangle| {
                for _ in 0..4 {
                    rectangle.f64(0.0);
                }
            });
        });
        writer.subblock(7, |size| {
            size.f64(1620.0);
            size.f64(2160.0);
        });
        writer.subblock(8, |lww| {
            lww.tagged_id(1, id(0, 14));
            lww.subblock(2, |size| {
                size.f64(1620.0);
                size.f64(2160.0);
            });
        });
        writer.subblock(9, |lww| {
            lww.tagged_id(1, stamp);
            lww.subblock(2, |byte| byte.u8(setting));
        });
    })
}

/// a page as today's Paper Pro types it, with `setting` stamped `stamp` and `width` the id after
pub(super) fn typed_at(setting: u8, width: f32, stamp: CrdtId) -> Vec<u8> {
    let mut text = root_text(
        &[
            (id(1, 17), CrdtId::END, CrdtId::END, 1, None),
            (id(1, 18), id(1, 17), CrdtId::END, 0, Some("typed")),
        ],
        &[(CrdtId::END, id(1, 16), 1)],
    );
    let at = text.len() - 5 - 16;
    text[at..at + 8].copy_from_slice(&(-f64::from(width) / 2.0).to_le_bytes());
    let at = text.len() - 4;
    text[at..].copy_from_slice(&width.to_le_bytes());
    text.extend(body(|writer| {
        writer.subblock(5, |outer| {
            outer.subblock(1, |inner| {
                inner.tagged_id(1, id(stamp.author, stamp.counter + 1));
                inner.tagged_f32(2, width);
            });
        });
    }));
    let mut blocks = tablet_blocks();
    blocks[3] = (0x0d, 1, scene_info_today(stamp, setting));
    blocks.insert(5, (0x07, 1, text));
    page(&blocks)
}

fn scene_info(page: &BlocksPage) -> SceneInfo {
    page.blocks
        .iter()
        .find_map(|block| match &block.body {
            BlockBody::SceneInfo(info) => Some(*info),
            _ => None,
        })
        .unwrap()
}

fn root(page: &BlocksPage) -> RootText {
    page.blocks
        .iter()
        .find_map(|block| match &block.body {
            BlockBody::RootText(text) => Some(text.clone()),
            _ => None,
        })
        .unwrap()
}

/// the text box's left edge, top edge, width and stamped width
fn text_box(page: &BlocksPage) -> (f64, f64, f32, Option<LwwValue<f32>>) {
    let text = root(page);
    (text.pos_x, text.pos_y, text.width, text.stamped_width)
}

/// `bytes` with its scene info changed
fn with_info(bytes: &[u8], change: impl FnOnce(&mut SceneInfo)) -> Vec<u8> {
    let mut page = read(bytes);
    for block in &mut page.blocks {
        if let BlockBody::SceneInfo(info) = &mut block.body {
            change(info);
            break;
        }
    }
    read(&page.to_bytes()).to_bytes()
}

/// `bytes` with its typed text changed
fn with_text(bytes: &[u8], change: impl FnOnce(&mut RootText)) -> Vec<u8> {
    let mut page = read(bytes);
    for block in &mut page.blocks {
        if let BlockBody::RootText(text) = &mut block.body {
            change(text);
            break;
        }
    }
    read(&page.to_bytes()).to_bytes()
}

fn merged(first: &[u8], second: &[u8]) -> BlocksPage {
    let one = merge_pages(first, second).unwrap().to_bytes();
    let other = merge_pages(second, first).unwrap().to_bytes();
    assert_eq!(one, other, "the merge is not commutative");
    assert_eq!(merge_pages(&one, &one).unwrap().to_bytes(), one);
    read(&one)
}

fn stamped<T>(author: u8, counter: u64, value: T) -> LwwValue<T> {
    LwwValue {
        timestamp: id(author, counter),
        value,
    }
}

fn typed_medium() -> Vec<u8> {
    typed_at(1, 936.0, id(1, 27))
}

#[test]
fn reads_every_page_level_value_as_a_field() {
    let bytes = typed_medium();
    let page = read(&bytes);
    for block in &page.blocks {
        assert_eq!(block.tail, Vec::<u8>::new(), "{block:?}");
    }
    let info = scene_info(&page);
    assert_eq!(info.paper_size, Some((1620, 2160)));
    assert_eq!(
        info.unidentified_rectangle,
        Some(stamped(
            0,
            0,
            Rectangle {
                x: 0.0,
                y: 0.0,
                width: 0.0,
                height: 0.0
            }
        ))
    );
    assert_eq!(info.paper_size_f64, Some((1620.0, 2160.0)));
    assert_eq!(
        info.stamped_paper_size,
        Some(stamped(0, 14, (1620.0, 2160.0)))
    );
    assert_eq!(info.text_width_setting, Some(stamped(1, 27, 1)));
    assert_eq!(
        text_box(&page),
        (-468.0, 234.0, 936.0, Some(stamped(1, 28, 936.0)))
    );

    let live = Page::read(&bytes).unwrap();
    assert!(!live.is_read_only());
    assert_eq!(live.to_bytes(), bytes);
    assert_eq!(live.paper_size(), Some((1620, 2160)));
    let text = live.text().unwrap();
    assert_eq!(text.text_box().width, 936.0);
    assert_eq!(text.width_setting(), Some(TextWidth::Medium));
    assert_eq!(merge_pages(&bytes, &bytes).unwrap().to_bytes(), bytes);
}

#[test]
fn every_layout_a_tablet_has_written_writes_back_with_the_fields_it_had() {
    type Trim = fn(&mut SceneInfo);
    let full = scene_info(&read(&typed_medium()));
    let layouts: [(&str, Trim); 8] = [
        ("1", |info| {
            info.background_visible = None;
            info.root_document_visible = None;
            info.paper_size = None;
        }),
        ("1 2 3", |info| info.paper_size = None),
        ("1 2 3 5", |_| {}),
        ("1 2 3 5 6", |info| {
            info.unidentified_rectangle = Some(full_rectangle());
        }),
        ("1 2 3 5 6 7", |info| {
            info.unidentified_rectangle = Some(full_rectangle());
            info.paper_size_f64 = Some((1620.0, 2160.0));
        }),
        ("1 2 3 5 6 7 8", |info| {
            info.unidentified_rectangle = Some(full_rectangle());
            info.paper_size_f64 = Some((1620.0, 2160.0));
            info.stamped_paper_size = Some(stamped(0, 14, (1620.0, 2160.0)));
        }),
        ("1 2 3 6 7 8", |info| {
            info.paper_size = None;
            info.unidentified_rectangle = Some(full_rectangle());
            info.paper_size_f64 = Some((1620.0, 2160.0));
            info.stamped_paper_size = Some(stamped(0, 14, (1620.0, 2160.0)));
        }),
        ("1 2 3 5 9, an unknown setting", |info| {
            info.text_width_setting = Some(stamped(1, 40, 7));
        }),
    ];
    for (name, trim) in layouts {
        let mut expected = SceneInfo::new(full.current_layer);
        expected.background_visible = full.background_visible;
        expected.root_document_visible = full.root_document_visible;
        expected.paper_size = full.paper_size;
        trim(&mut expected);
        let bytes = with_info(&typed_medium(), |info| *info = expected);
        let page = read(&bytes);
        assert_eq!(scene_info(&page), expected, "{name}");
        assert!(
            page.blocks.iter().all(|block| block.tail.is_empty()),
            "{name}"
        );
        let live = Page::read(&bytes).unwrap();
        assert!(!live.is_read_only(), "{name}");
        assert_eq!(live.to_bytes(), bytes, "{name}");
        assert_eq!(
            merge_pages(&bytes, &bytes).unwrap().to_bytes(),
            bytes,
            "{name}"
        );
        assert_eq!(
            live.paper_size(),
            expected.size().map(|_| (1620, 2160)),
            "{name}"
        );
    }
}

fn full_rectangle() -> LwwValue<Rectangle> {
    stamped(
        1,
        15,
        Rectangle {
            x: -1717.0,
            y: -468.0,
            width: 3434.0,
            height: 3433.0,
        },
    )
}

#[test]
fn an_unknown_width_setting_reads_as_its_code_and_is_kept() {
    let bytes = with_info(&typed_medium(), |info| {
        info.text_width_setting = Some(stamped(1, 27, 9));
    });
    let live = Page::read(&bytes).unwrap();
    assert_eq!(
        live.text().unwrap().width_setting(),
        Some(TextWidth::from_code(9))
    );
    assert_eq!(live.text().unwrap().text_box().width, 936.0);
    assert_eq!(live.to_bytes(), bytes);

    let old = with_info(&bytes, |info| info.text_width_setting = None);
    let live = Page::read(&old).unwrap();
    assert_eq!(live.text().unwrap().width_setting(), None);
}

#[test]
fn the_page_size_reads_the_stamped_copy_then_the_plain_ones() {
    let sized = |change: fn(&mut SceneInfo)| {
        Page::read(&with_info(&typed_medium(), change))
            .unwrap()
            .paper_size()
    };
    assert_eq!(
        sized(|info| {
            info.paper_size = Some((1, 2));
            info.paper_size_f64 = Some((3.0, 4.0));
        }),
        Some((1620, 2160))
    );
    assert_eq!(
        sized(|info| {
            info.paper_size = Some((1, 2));
            info.paper_size_f64 = Some((3.0, 4.0));
            info.stamped_paper_size = None;
        }),
        Some((3, 4))
    );
    assert_eq!(
        sized(|info| {
            info.paper_size = Some((1, 2));
            info.paper_size_f64 = None;
            info.stamped_paper_size = None;
        }),
        Some((1, 2))
    );
    assert_eq!(
        sized(|info| {
            info.paper_size = None;
            info.paper_size_f64 = None;
            info.stamped_paper_size = None;
        }),
        None
    );
}

#[test]
fn a_merge_keeps_the_page_size_with_the_higher_stamp_in_every_copy_either_side_writes() {
    let base = typed_medium();
    let resized = with_info(&base, |info| {
        info.stamped_paper_size = Some(stamped(1, 40, (1404.0, 1872.0)));
    });
    let info = scene_info(&merged(&base, &resized));
    assert_eq!(info.paper_size, Some((1404, 1872)));
    assert_eq!(info.paper_size_f64, Some((1404.0, 1872.0)));
    assert_eq!(
        info.stamped_paper_size,
        Some(stamped(1, 40, (1404.0, 1872.0)))
    );

    let old = with_info(&base, |info| {
        info.paper_size = Some((1404, 1872));
        info.unidentified_rectangle = None;
        info.paper_size_f64 = None;
        info.stamped_paper_size = None;
        info.text_width_setting = None;
    });
    let info = scene_info(&merged(&base, &old));
    assert_eq!(
        info,
        scene_info(&read(&base)),
        "a size without a stamp reads as the first write"
    );

    let newer = with_info(&base, |info| info.paper_size = None);
    let info = scene_info(&merged(&newer, &old));
    assert_eq!(
        (info.paper_size, info.paper_size_f64),
        (Some((1620, 2160)), Some((1620.0, 2160.0))),
        "the whole-number copy only one side writes holds the winner"
    );

    let tied = with_info(&base, |info| {
        info.stamped_paper_size = Some(stamped(0, 14, (1404.0, 1872.0)));
    });
    let info = scene_info(&merged(&base, &tied));
    assert_eq!(
        info.stamped_paper_size,
        Some(stamped(0, 14, (1620.0, 2160.0))),
        "one stamp on both sides: the greater size, as for any register"
    );
    assert_eq!(info.paper_size, Some((1620, 2160)));
}

#[test]
fn a_merge_keeps_the_rectangle_and_the_width_setting_with_the_higher_stamp() {
    let base = typed_medium();
    let moved = with_info(&base, |info| {
        info.unidentified_rectangle = Some(full_rectangle());
        info.text_width_setting = Some(stamped(1, 23, 0));
    });
    let info = scene_info(&merged(&base, &moved));
    assert_eq!(info.unidentified_rectangle, Some(full_rectangle()));
    assert_eq!(info.text_width_setting, Some(stamped(1, 27, 1)));

    let without = with_info(&base, |info| {
        info.unidentified_rectangle = None;
        info.text_width_setting = None;
    });
    assert_eq!(
        scene_info(&merged(&moved, &without)),
        scene_info(&read(&moved))
    );
}

#[test]
fn a_merge_keeps_the_text_width_with_the_higher_stamp_and_its_place() {
    let medium = typed_medium();
    let narrow = with_text(&typed_at(0, 740.0, id(1, 31)), |_| {});
    let narrow = with_info(&narrow, |info| {
        info.text_width_setting = Some(stamped(1, 31, 0));
    });
    let page = merged(&medium, &narrow);
    assert_eq!(
        text_box(&page),
        (-370.0, 234.0, 740.0, Some(stamped(1, 32, 740.0)))
    );
    assert_eq!(
        scene_info(&page).text_width_setting,
        Some(stamped(1, 31, 0))
    );

    let old = with_text(&medium, |text| {
        text.pos_x = -576.0;
        text.width = 1152.0;
        text.stamped_width = None;
    });
    let page = merged(&narrow, &old);
    assert_eq!(
        text_box(&page),
        (-370.0, 234.0, 740.0, Some(stamped(1, 32, 740.0))),
        "a width without a stamp reads as the first write, and its plain copy follows"
    );

    let unstamped = with_text(&medium, |text| text.stamped_width = None);
    let page = merged(&unstamped, &old);
    assert_eq!(
        text_box(&page),
        (-576.0, 234.0, 1152.0, None),
        "neither stamped: the greater width, as for any register"
    );
}

fn ours(bytes: &[u8]) -> Page {
    let mut page = Page::read(bytes).unwrap();
    edit(&mut page, OURS);
    page
}

/// the page, to edit as the install `uuid`
fn edit<'page>(page: &'page mut Page, uuid: &str) -> crate::files::page::PageMut<'page> {
    page.edit_as(InstallId::parse(uuid).unwrap()).unwrap()
}

/// set the width as the install that last edited the page, returning the op that did it
fn set_width(page: &mut Page, uuid: &str, setting: TextWidth) -> EditOp {
    page.keep_ops();
    edit(page, uuid)
        .text()
        .or_create(DeviceModel::Rm02a)
        .unwrap()
        .set_width(setting)
        .unwrap();
    let mut made = page
        .take_ops()
        .filter(|op| !matches!(op, EditOp::Author { .. }));
    let op = made.next().unwrap();
    assert_eq!(made.next(), None, "{op:?}");
    op
}

#[test]
fn a_blank_page_has_the_scene_info_todays_paper_pro_writes() {
    let blank = Page::blank(DeviceModel::Rm02a);
    let expected = read(&page(&[(0x0d, 1, scene_info_today(id(0, 15), 2))]));
    assert_eq!(scene_info(&blank.to_blocks()), scene_info(&expected));
    assert_eq!(blank.paper_size(), Some((1620, 2160)));

    let other = Page::blank(DeviceModel::Rm110);
    let info = scene_info(&other.to_blocks());
    assert_eq!(info.paper_size, Some((1404, 1872)));
    assert_eq!(info.paper_size_f64, Some((1404.0, 1872.0)));
    assert_eq!(
        info.stamped_paper_size,
        Some(stamped(0, 14, (1404.0, 1872.0)))
    );
    assert_eq!(info.text_width_setting, Some(stamped(0, 15, 2)));
}

#[test]
fn an_unknown_width_code_set_is_written_and_laid_out_wide() {
    let unknown = TextWidth::from_code(9);
    assert!(matches!(unknown, TextWidth::Other(code) if code.get() == 9));
    let mut page = Page::blank(DeviceModel::Rm02a);
    edit(&mut page, OURS)
        .text()
        .or_create(DeviceModel::Rm02a)
        .unwrap();
    set_width(&mut page, OURS, unknown);
    let back = Page::read(&page.to_bytes()).unwrap();
    let text = back.text().unwrap();
    assert_eq!(text.width_setting(), Some(unknown));
    assert_eq!(text.text_box().width, 1152.0);
    assert_eq!(
        scene_info(&back.to_blocks())
            .text_width_setting
            .unwrap()
            .value,
        9
    );
}

#[test]
fn new_text_is_wide_and_takes_each_setting_as_a_paper_pro_writes_it() {
    for (setting, width, left) in [
        (TextWidth::Narrow, 740.0, -370.0),
        (TextWidth::Medium, 936.0, -468.0),
        (TextWidth::Wide, 1152.0, -576.0),
    ] {
        let mut page = Page::blank(DeviceModel::Rm02a);
        let mut editing = edit(&mut page, OURS);
        let mut text = editing.text().or_create(DeviceModel::Rm02a).unwrap();
        assert_eq!(text.text().width_setting(), Some(TextWidth::Wide));
        assert_eq!(text.text().text_box().width, 1152.0);
        text.insert(TextOffset::from_units(0), "typed").unwrap();
        let shown = page.version();
        let op = set_width(&mut page, OURS, setting);
        let EditOp::TextWidth {
            timestamp,
            width_timestamp,
            ..
        } = op
        else {
            panic!("{op:?}")
        };
        assert_eq!(
            (width_timestamp.author, width_timestamp.counter),
            (timestamp.author, timestamp.counter + 1),
            "the tablet stamps the setting and then the width"
        );
        let text = page.text().unwrap();
        assert_eq!(text.width_setting(), Some(setting));
        assert_eq!(text.text_box().width, width);
        let blocks = page.to_blocks();
        assert_eq!(
            text_box(&blocks),
            (
                left,
                234.0,
                width,
                Some(LwwValue {
                    timestamp: width_timestamp,
                    value: width
                })
            )
        );
        let info = scene_info(&blocks);
        assert_eq!(
            info.text_width_setting,
            Some(LwwValue {
                timestamp,
                value: setting.code()
            })
        );
        let expected = scene_info(&read(&typed_at(setting.code(), width, timestamp)));
        assert_eq!(info, expected, "every other field is as the tablet's");
        let PageChanges::Delta(changes) = page.changes_since(shown) else {
            panic!("a reset")
        };
        let changes: Vec<&PageChange> = changes.collect();
        let [PageChange::TextReset { text: Some(text) }] = changes[..] else {
            panic!("{changes:?}")
        };
        assert_eq!((text.x, text.width), (left, width));
        assert_eq!(
            Page::read(&page.to_bytes()).unwrap().to_bytes(),
            page.to_bytes()
        );
    }
}

#[test]
fn other_models_take_the_same_widths_up_to_their_widest() {
    for (model, widths) in [
        (DeviceModel::Rm110, [740.0, 936.0, 936.0]),
        (DeviceModel::Rm03a, [486.0, 486.0, 486.0]),
    ] {
        for (setting, width) in [TextWidth::Narrow, TextWidth::Medium, TextWidth::Wide]
            .into_iter()
            .zip(widths)
        {
            let mut page = Page::blank(model);
            let mut editing = edit(&mut page, OURS);
            let mut text = editing.text().or_create(model).unwrap();
            text.set_width(setting).unwrap();
            let text_box = text.text().text_box();
            assert_eq!(
                (text_box.x, text_box.y, text_box.width),
                (-f64::from(width) / 2.0, 234.0, width),
                "{model:?} {setting:?}"
            );
        }
    }
}

#[test]
fn setting_the_width_on_an_old_page_adds_what_a_tablet_adds() {
    let old = with_info(&typed_medium(), |info| {
        info.paper_size = Some((1404, 1872));
        info.unidentified_rectangle = None;
        info.paper_size_f64 = None;
        info.stamped_paper_size = None;
        info.text_width_setting = None;
    });
    let old = with_text(&old, |text| text.stamped_width = None);
    let mut page = ours(&old);
    assert_eq!(page.text().unwrap().width_setting(), None);
    let op = set_width(&mut page, OURS, TextWidth::Narrow);
    let EditOp::TextWidth { timestamp, .. } = op else {
        panic!("{op:?}")
    };
    let info = scene_info(&page.to_blocks());
    assert_eq!(info.paper_size, Some((1404, 1872)));
    assert_eq!(info.paper_size_f64, Some((1404.0, 1872.0)));
    assert_eq!(
        info.stamped_paper_size,
        Some(stamped(0, 0, (1404.0, 1872.0)))
    );
    assert_eq!(
        info.unidentified_rectangle.map(|write| write.timestamp),
        Some(CrdtId::END)
    );
    assert_eq!(
        info.text_width_setting,
        Some(LwwValue {
            timestamp,
            value: 0
        })
    );
    assert_eq!(page.text().unwrap().text_box().width, 740.0);
    assert_eq!(
        Page::read(&page.to_bytes()).unwrap().to_bytes(),
        page.to_bytes()
    );

    let mut bare = Page::empty();
    edit(&mut bare, OURS)
        .text()
        .or_create(DeviceModel::Rm110)
        .unwrap();
    set_width(&mut bare, OURS, TextWidth::Narrow);
    assert_eq!(
        bare.text().unwrap().width_setting(),
        Some(TextWidth::Narrow)
    );
    assert_eq!(bare.text().unwrap().text_box().width, 740.0);
    assert_eq!(
        Page::read(&bare.to_bytes()).unwrap().to_bytes(),
        bare.to_bytes()
    );
}

#[test]
fn a_width_set_on_two_copies_ends_the_same_by_ops_and_by_merging() {
    let base = typed_medium();
    let mut first = ours(&base);
    let mut second = Page::read(&base).unwrap();
    second.keep_ops();
    let narrow = set_width(&mut first, OURS, TextWidth::Narrow);
    edit(&mut second, THEIRS)
        .text()
        .or_create(DeviceModel::Rm02a)
        .unwrap()
        .insert(TextOffset::from_units(0), "more ")
        .unwrap();
    let joined = second.take_ops().next().unwrap();
    assert!(matches!(joined, EditOp::Author { .. }), "{joined:?}");
    let wide = set_width(&mut second, THEIRS, TextWidth::Wide);

    let merged = super::merged(&first, &second);
    let other = super::merged(&second, &first);
    assert_eq!(merged.to_bytes(), other.to_bytes());

    let mut applied = first.clone();
    applied.apply(&joined).unwrap();
    applied.apply(&wide).unwrap();
    let mut late = second.clone();
    late.apply(&narrow).unwrap();
    for copy in [&applied, &late, &merged] {
        let text = copy.text().unwrap();
        assert_eq!(text.width_setting(), Some(TextWidth::Wide));
        let text_box = text.text_box();
        assert_eq!((text_box.x, text_box.width), (-576.0, 1152.0));
    }
    assert_eq!(
        text_box(&applied.to_blocks()),
        text_box(&merged.to_blocks())
    );
    assert_eq!(
        scene_info(&late.to_blocks()),
        scene_info(&merged.to_blocks())
    );
}

/// a tablet's page, which only the main checkout keeps
fn private(name: &str) -> Option<Vec<u8>> {
    let path = testdata().join("private/pages").join(name);
    let bytes = std::fs::read(&path).ok();
    if bytes.is_none() {
        eprintln!("note: {} is absent and is not checked", path.display());
    }
    bytes
}

#[test]
fn the_tablets_typed_pages_read_write_back_and_merge_with_themselves() {
    for (name, setting, width, stamp) in [
        ("typed-text.rm", TextWidth::Wide, 1152.0, id(0, 15)),
        ("typed-wide.rm", TextWidth::Wide, 1152.0, id(2, 94)),
        ("typed-medium.rm", TextWidth::Medium, 936.0, id(1, 27)),
        ("typed-narrow.rm", TextWidth::Narrow, 740.0, id(1, 23)),
    ] {
        let Some(bytes) = private(name) else {
            continue;
        };
        let page = read(&bytes);
        assert!(
            page.blocks.iter().all(|block| block.tail.is_empty()),
            "{name}"
        );
        assert_eq!(
            scene_info(&page),
            scene_info(&read(&typed_at(setting.code(), width, stamp))),
            "{name}: the committed page has the tablet's scene info"
        );
        let synthetic = text_box(&read(&typed_at(setting.code(), width, stamp)));
        if name == "typed-text.rm" {
            let (left, top, plain, _) = synthetic;
            assert_eq!(
                text_box(&page),
                (left, top, plain, Some(stamped(0, 2, width))),
                "{name}"
            );
        } else {
            assert_eq!(text_box(&page), synthetic, "{name}");
        }
        let live = Page::read(&bytes).unwrap();
        assert!(!live.is_read_only(), "{name}");
        assert_eq!(live.to_bytes(), bytes, "{name}");
        assert_eq!(live.paper_size(), Some((1620, 2160)), "{name}");
        let text = live.text().unwrap();
        assert_eq!(text.width_setting(), Some(setting), "{name}");
        assert_eq!(text.text_box().width, width, "{name}");
        assert_eq!(
            merge_pages(&bytes, &bytes).unwrap().to_bytes(),
            bytes,
            "{name} changed merging with itself"
        );
    }
}

#[test]
fn a_page_we_make_has_the_fields_of_the_tablets_at_each_setting() {
    let Some(typed) = private("typed-text.rm") else {
        return;
    };
    let mut made = Page::blank(DeviceModel::Rm02a);
    assert_eq!(
        scene_info(&made.to_blocks()),
        scene_info(&read(&typed)),
        "a blank page has the scene info of the tablet's"
    );
    edit(&mut made, OURS)
        .text()
        .or_create(DeviceModel::Rm02a)
        .unwrap();
    assert_eq!(text_box(&made.to_blocks()), text_box(&read(&typed)));

    for (name, setting) in [
        ("typed-wide.rm", TextWidth::Wide),
        ("typed-medium.rm", TextWidth::Medium),
        ("typed-narrow.rm", TextWidth::Narrow),
    ] {
        let Some(bytes) = private(name) else {
            continue;
        };
        let theirs = read(&bytes);
        let mut page = made.clone();
        set_width(&mut page, OURS, setting);
        let blocks = page.to_blocks();
        let unstamp = |mut info: SceneInfo| {
            info.text_width_setting = info
                .text_width_setting
                .map(|write| stamped(0, 0, write.value));
            info
        };
        assert_eq!(
            unstamp(scene_info(&blocks)),
            unstamp(scene_info(&theirs)),
            "{name}"
        );
        let (left, top, width, write) = text_box(&blocks);
        let (their_left, their_top, their_width, their_write) = text_box(&theirs);
        assert_eq!(
            (left, top, width),
            (their_left, their_top, their_width),
            "{name}"
        );
        assert_eq!(
            write.map(|write| write.value),
            their_write.map(|write| write.value),
            "{name}"
        );
        let stamps = |page: &BlocksPage| {
            let setting = scene_info(page).text_width_setting.unwrap().timestamp;
            let width = root(page).stamped_width.unwrap().timestamp;
            (
                width.author == setting.author,
                width.counter - setting.counter,
            )
        };
        assert_eq!(stamps(&blocks), stamps(&theirs), "{name}");
    }
}

#[test]
fn typed_text_in_a_box_at_no_finite_place_is_taken_to_be_at_the_top() {
    let placed = Page::read(&typed_medium()).unwrap();
    assert!(placed.content_bounds().is_some());
    for hostile in [f64::NAN, f64::INFINITY] {
        let bytes = with_text(&typed_medium(), |text| text.pos_y = hostile);
        let bounds = Page::read(&bytes).unwrap().content_bounds().unwrap();
        assert_eq!(bounds.min_y, 0.0);
        assert!(bounds.max_y.is_finite(), "{bounds:?}");
    }
}
