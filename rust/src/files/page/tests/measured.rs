//! the places the tablet's desktop app gives typed text and the ink anchored to it
//!
//! `testdata/rm/anchors-*.rm` are pages of filler text with a short upright line in each group,
//! and the places here are read from a PDF the app exported of them.

use super::{CrdtId, fixture};
use crate::files::page::Page;

/// a page and what the app drew of it
struct Measured {
    /// the page is `testdata/rm/anchors-<page>.rm`
    page: &'static str,
    /// the counter of each group's stroke, and where it ends
    ends: &'static [(u64, f32, f32)],
    /// the characters of each line with any, but for spaces at its end
    lines: &'static [usize],
}

const MEASURED: &[Measured] = &[
    Measured {
        page: "headings",
        ends: &[
            (636, 600.0, 267.5937),
            (642, 608.0, 358.6875),
            (648, 616.0, 495.328),
            (654, 624.0, 564.8749),
            (660, 632.0, 728.0156),
            (666, 640.0, 804.0156),
            (672, 648.0, 968.0156),
            (678, 656.0, 1038.4218),
            (684, 664.0, 1127.6719),
            (690, 672.0, 1210.6719),
            (696, 680.0, 1273.9687),
        ],
        lines: &[78, 82, 78, 68, 74, 18, 19, 37, 18, 16, 22, 12, 19, 25],
    },
    Measured {
        page: "lists",
        ends: &[
            (334, 600.0, 267.5937),
            (340, 608.0, 337.1405),
            (346, 616.0, 406.6875),
            (352, 624.0, 476.2343),
            (358, 632.0, 545.7812),
            (364, 640.0, 615.3281),
            (370, 648.0, 684.8749),
            (376, 656.0, 754.4218),
            (382, 664.0, 823.9687),
            (388, 672.0, 893.5155),
            (394, 680.0, 963.0625),
            (400, 688.0, 1032.6094),
            (406, 696.0, 1102.1563),
            (412, 704.0, 1171.7031),
        ],
        lines: &[19, 12, 13, 19, 20, 12, 21, 14, 15, 16, 17, 25, 34, 20],
    },
    Measured {
        page: "widths-plain",
        ends: &[
            (986, 600.0, 267.5937),
            (992, 608.0, 358.6875),
            (998, 616.0, 428.2343),
            (1004, 624.0, 473.7812),
            (1010, 632.0, 543.328),
            (1016, 640.0, 634.4218),
            (1022, 648.0, 703.9687),
            (1028, 656.0, 795.0625),
            (1034, 664.0, 864.6094),
            (1040, 672.0, 910.1563),
            (1046, 680.0, 979.7031),
            (1052, 688.0, 1070.7969),
        ],
        lines: &[
            74, 78, 22, 62, 53, 73, 79, 15, 74, 78, 22, 62, 53, 73, 79, 15,
        ],
    },
    Measured {
        page: "widths-headings",
        ends: &[
            (754, 600.0, 271.2968),
            (760, 608.0, 357.2968),
            (766, 616.0, 440.2968),
            (772, 624.0, 526.2968),
            (778, 632.0, 609.2969),
            (784, 640.0, 695.2969),
            (790, 648.0, 852.1875),
            (796, 656.0, 928.1875),
            (802, 664.0, 1092.1875),
            (808, 672.0, 1168.1875),
            (814, 680.0, 1334.875),
            (820, 688.0, 1492.875),
        ],
        lines: &[
            68, 61, 45, 54, 53, 7, 65, 69, 33, 39, 24, 30, 20, 35, 39, 38,
        ],
    },
    Measured {
        page: "erased",
        ends: &[
            (346, 600.0, 267.5937),
            (352, 608.0, 337.1405),
            (358, 616.0, 406.6875),
            (364, 624.0, 545.7812),
            (370, 632.0, 615.3281),
            (376, 640.0, 774.125),
            (382, 648.0, 837.4218),
            (388, 656.0, 337.1405),
            (394, 664.0, 476.2343),
            (400, 672.0, 615.3281),
            (406, 680.0, 615.3281),
            (412, 688.0, 684.8749),
            (418, 696.0, 837.4218),
            (424, 704.0, 267.5937),
            (430, 712.0, 837.4218),
            (436, 720.0, 545.7812),
            (442, 728.0, 545.7812),
        ],
        lines: &[27, 29, 23, 25, 40, 25, 27],
    },
    Measured {
        page: "no-text",
        ends: &[
            (52, 1172.0, 299.9999),
            (58, 1180.0, -100.0001),
            (64, 1188.0, 500.0),
            (70, 1196.0, -500.0001),
            (73, 0.0, 999.9999),
        ],
        lines: &[],
    },
    Measured {
        page: "kinds",
        ends: &[
            (128, 600.0, 267.5937),
            (134, 608.0, 337.1405),
            (140, 616.0, 406.6875),
            (146, 624.0, 476.2343),
            (152, 632.0, 545.7812),
            (158, 656.953, 337.1405),
            (164, 648.0, 406.6875),
        ],
        lines: &[31, 9, 11, 10, 10],
    },
];

fn each_page(mut check: impl FnMut(&Measured, &Page)) {
    for measured in MEASURED {
        let path = fixture(&format!("rm/anchors-{}.rm", measured.page));
        check(
            measured,
            &Page::read(&std::fs::read(path).unwrap()).unwrap(),
        );
    }
}

#[test]
fn groups_are_placed_where_the_app_draws_them() {
    each_page(|measured, page| {
        for (counter, x, y) in measured.ends {
            let slot = page.slot_of(CrdtId::new(1, *counter)).unwrap();
            let end = page.stroke(slot).unwrap().points().next_back().unwrap();
            assert!(
                (end.x - x).abs() < 0.001 && (end.y - y).abs() < 0.001,
                "{} 1:{counter} is at {}, {} and not {x}, {y}",
                measured.page,
                end.x,
                end.y
            );
        }
    });
}

#[test]
fn lines_break_where_the_app_breaks_them() {
    each_page(|measured, page| {
        let text: Vec<char> = page
            .text()
            .map_or_else(Vec::new, |text| text.chars().collect());
        let mut starts = Vec::new();
        page.model()
            .unwrap()
            .each_line(|line| starts.push(usize::try_from(line.start).unwrap()));
        starts.push(text.len());
        let lines: Vec<usize> = starts
            .array_windows()
            .map(|[start, end]| {
                let line: String = text[*start..*end].iter().collect();
                line.trim_end().chars().count()
            })
            .filter(|length| *length > 0)
            .collect();
        assert_eq!(lines, measured.lines, "{}", measured.page);
    });
}
