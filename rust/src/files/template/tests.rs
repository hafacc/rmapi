use super::expression::{Names, evaluate};
use super::font::{advance, text_width};
use super::layout::WORK_PER_SCREEN;
use super::{
    Drawing, LayoutError, MIN_DASH_PATTERN, Mark, PageSize, PageTemplate, Paper, PathStep, Rgba,
};
use crate::ItemId;
use crate::files::Template;

mod private;

struct Scope;

impl Names for Scope {
    fn value(&self, name: &str) -> Option<f64> {
        match name {
            "templateWidth" => Some(1404.0),
            "offsetX" => Some(121.0),
            "mobileMaxWidth" => Some(1000.0),
            "mobileMargin" => Some(40.0),
            _ => None,
        }
    }
}

#[test]
fn expressions_read_as_javascript_reads_them() {
    let cases = [
        ("templateWidth - (offsetX * 2)", 1162.0),
        ("templateWidth > mobileMaxWidth ? 121 : mobileMargin", 121.0),
        ("templateWidth < mobileMaxWidth ? 121 : mobileMargin", 40.0),
        ("templateWidth * 2 / 3 - 13", 923.0),
        ("1 + 2 * 3", 7.0),
        ("-(1 + 2)", -3.0),
        ("1 < 2 && 3 >= 3 || 0", 1.0),
        ("0 ? 1 : 1 == 1 ? 2 : 3", 2.0),
        (".5 + 1", 1.5),
        ("7 % 3", 1.0),
        ("-7 % 3", -1.0),
        ("2e3 + 1E-1", 2000.1),
        ("0 || 5", 5.0),
        ("4 && 0", 0.0),
        ("!0 + !3", 1.0),
        ("1 === 1", 1.0),
        ("true + false", 1.0),
    ];
    for (text, expected) in cases {
        assert_eq!(evaluate(text, &Scope), Ok(expected), "{text}");
    }
}

#[test]
fn an_expression_that_is_not_one_is_refused() {
    assert_eq!(evaluate("nowhere + 1", &Scope), Err(LayoutError::Undefined));
    for text in ["(1 + 2", "1 +", "1 ; 2", "", "1 ? 2", "1.2.3", "()", "1 2"] {
        assert_eq!(
            evaluate(text, &Scope),
            Err(LayoutError::Malformed),
            "{text:?}"
        );
    }
    let deep = format!("{}1{}", "(".repeat(1000), ")".repeat(1000));
    assert_eq!(evaluate(&deep, &Scope), Err(LayoutError::Malformed));
    let signs = format!("{}1", "-".repeat(1000));
    assert_eq!(evaluate(&signs, &Scope), Err(LayoutError::Malformed));
    let long = vec!["1"; 10_000].join(" + ");
    assert_eq!(evaluate(&long, &Scope), Ok(10_000.0));
}

fn template(items: &str, constants: &str, orientation: &str) -> Template {
    let json = format!(
        r#"{{"name":"Test","author":"Test","iconData":"","categories":[],"orientation":"{orientation}","templateVersion":"1.0.0","formatVersion":1,"constants":{constants},"items":{items}}}"#
    );
    Template::parse(json.as_bytes(), 0).unwrap()
}

/// a page `width` by `height`, scrolled to `page_height`
fn page(width: f32, height: f32, page_height: f32) -> PageSize {
    PageSize::new(width, height)
        .and_then(|size| size.scrolled(page_height))
        .unwrap()
}

fn drawing(items: &str, constants: &str) -> Result<Drawing, LayoutError> {
    template(items, constants, "portrait").layout(page(1404.0, 1872.0, 1872.0))
}

/// the work laying `items` out with `constants` on an upright 1404 by 1872 page counts,
/// whether it finished or was refused
fn counted(items: &str, constants: &str) -> (Result<(), LayoutError>, usize) {
    let template = template(items, constants, "portrait");
    let mut drawing = Drawing {
        width: 1404.0,
        height: 1872.0,
        records: Vec::new(),
        steps: Vec::new(),
        dashes: Vec::new(),
        text: String::new(),
    };
    super::layout::lay_out_counting(
        template.items(),
        template.constants().unwrap_or_default(),
        (1404.0, 1872.0),
        (1404.0, 1872.0),
        &mut drawing,
    )
}

/// templates that take a great deal of work, tiled 160,000 times, though each tile draws
/// little or nothing
fn costly_templates() -> Vec<String> {
    let tiled = |children: &str| {
        format!(
            r#"[{{"type":"group","boundingBox":{{"x":0,"y":0,"width":1,"height":1}},
                "repeat":{{"rows":400,"columns":400}},"children":[{children}]}}]"#
        )
    };
    let unknown = vec![r#"{"type":"x"}"#; 20_000].join(",");
    let moves = format!(
        r#"{{"type":"path","data":[{}]}}"#,
        vec![r#""M""#; 20_000].join(",")
    );
    let size = format!(r#""{}""#, vec!["1"; 40].join("+"));
    let texts =
        vec![
            format!(r#"{{"type":"text","text":"","fontSize":{size},"position":{{"x":0,"y":0}}}}"#);
            2_000
        ]
        .join(",");
    [unknown, moves, texts]
        .iter()
        .map(|children| tiled(children))
        .collect()
}

/// `count` constants `c0`, `c1` and on, each `value`
fn numbered(count: usize, value: &str) -> String {
    let entries = (0..count)
        .map(|index| format!(r#"{{"c{index}":{value}}}"#))
        .collect::<Vec<_>>();
    format!("[{}]", entries.join(","))
}

/// constants named in many lookups: 300,000 that each name `c`, and 100,000 numbers
/// with 200 paths each adding the first up 5,000 times
fn constants_looked_up_often() -> Vec<(String, String)> {
    let sum = vec!["c0"; 5_000].join("+");
    let paths = vec![format!(r#"{{"type":"path","data":["M","{sum}",0]}}"#); 200].join(",");
    vec![
        (
            format!(r#"[{{"c":1}},{}"#, &numbered(300_000, r#""c""#)[1..]),
            "[]".to_owned(),
        ),
        (numbered(100_000, "1"), format!("[{paths}]")),
    ]
}

fn shapes(drawing: &Drawing) -> Vec<super::Shape<'_>> {
    drawing
        .marks()
        .filter_map(|mark| match mark {
            Mark::Shape(shape) => Some(shape),
            _ => None,
        })
        .collect()
}

fn start(shape: &super::Shape<'_>) -> (f32, f32) {
    match shape.steps.first() {
        Some(PathStep::MoveTo { x, y }) => (*x, *y),
        other => panic!("a shape starting {other:?}"),
    }
}

#[test]
fn constants_are_worked_out_in_order_against_the_page() {
    let drawing = drawing(
        r#"[{"type":"path","data":["M","offsetX",10,"L","offsetX + lineWidth",10]}]"#,
        r#"[{"offsetX":121},{"lineWidth":"templateWidth - (offsetX * 2)"}]"#,
    )
    .unwrap();
    let [line] = shapes(&drawing)[..] else {
        panic!("one line")
    };
    assert_eq!(
        line.steps,
        [
            PathStep::MoveTo { x: 121.0, y: 10.0 },
            PathStep::LineTo { x: 1283.0, y: 10.0 }
        ]
    );
    assert_eq!(line.stroke_width, 0.5);
    assert_eq!(line.stroke, Some(Rgba::opaque(0xc0, 0xc0, 0xc0)));
    assert_eq!(line.fill, None);
}

#[test]
fn the_same_template_fits_a_larger_page() {
    let items = r#"[{"type":"path","data":["M",0,0,"L","templateWidth","templateHeight"]}]"#;
    let drawing = template(items, "[]", "portrait")
        .layout(page(1620.0, 2160.0, 2160.0))
        .unwrap();
    assert_eq!(
        shapes(&drawing)[0].steps.last(),
        Some(&PathStep::LineTo {
            x: 1620.0,
            y: 2160.0
        })
    );
    assert_eq!((drawing.width(), drawing.height()), (1620.0, 2160.0));
}

#[test]
fn a_group_places_its_children_at_its_corner_and_gives_them_its_size() {
    let drawing = drawing(
        r#"[{"type":"group","boundingBox":{"x":100,"y":200,"width":300,"height":50},"children":[
            {"type":"group","boundingBox":{"x":10,"y":5,"width":"parentWidth / 2","height":"parentHeight"},"children":[
            {"type":"path","data":["M",0,0,"L","parentWidth","parentHeight"]}]}]}]"#,
        "[]",
    )
    .unwrap();
    assert_eq!(
        shapes(&drawing)[0].steps,
        [
            PathStep::MoveTo { x: 110.0, y: 205.0 },
            PathStep::LineTo { x: 260.0, y: 255.0 }
        ]
    );
}

#[test]
fn a_counted_repeat_lays_that_many_rows_one_box_apart() {
    let drawing = drawing(
        r#"[{"type":"group","boundingBox":{"x":0,"y":120,"width":100,"height":64},"repeat":{"rows":31},
            "children":[{"type":"path","data":["M",0,0,"L","parentWidth",0]}]}]"#,
        "[]",
    )
    .unwrap();
    let rows: Vec<f32> = shapes(&drawing)
        .iter()
        .map(|shape| start(shape).1)
        .collect();
    let expected: Vec<f32> = (0..31u8)
        .map(|row| f32::from(row).mul_add(64.0, 120.0))
        .collect();
    assert_eq!(rows, expected);
}

#[test]
fn a_repeat_down_runs_to_the_foot_of_the_page_and_no_further() {
    let drawing = drawing(
        r#"[{"type":"group","boundingBox":{"x":0,"y":120,"width":100,"height":64},"repeat":{"rows":"down"},
            "children":[{"type":"path","data":["M",0,64,"L","parentWidth",64]}]}]"#,
        "[]",
    )
    .unwrap();
    let tops: Vec<f32> = shapes(&drawing)
        .iter()
        .map(|shape| start(shape).1 - 64.0)
        .collect();
    assert_eq!(tops.first(), Some(&120.0));
    assert_eq!(tops.len(), 28);
    assert!(
        tops.last()
            .is_some_and(|top| *top < 1872.0 && top + 64.0 >= 1872.0)
    );
}

#[test]
fn an_infinite_repeat_covers_the_page_both_ways_from_its_box() {
    let drawing = template(
        r#"[{"type":"group","boundingBox":{"x":10,"y":10,"width":30,"height":30},
            "repeat":{"rows":"infinite","columns":"infinite"},
            "children":[{"type":"path","data":["M",0,0,"L",1,0]}]}]"#,
        "[]",
        "portrait",
    )
    .layout(page(70.0, 100.0, 100.0))
    .unwrap();
    let starts: Vec<(f32, f32)> = shapes(&drawing).iter().map(start).collect();
    let mut across: Vec<f32> = starts.iter().map(|(x, _)| *x).collect();
    across.sort_by(f32::total_cmp);
    across.dedup();
    let mut down: Vec<f32> = starts.iter().map(|(_, y)| *y).collect();
    down.sort_by(f32::total_cmp);
    down.dedup();
    assert_eq!(across, [-20.0, 10.0, 40.0]);
    assert_eq!(down, [-20.0, 10.0, 40.0, 70.0]);
}

#[test]
fn a_repeat_up_and_left_runs_back_to_the_edge() {
    let drawing = drawing(
        r#"[{"type":"group","boundingBox":{"x":100,"y":100,"width":40,"height":40},"repeat":{"rows":"up","columns":"left"},
            "children":[{"type":"path","data":["M",0,0,"L",1,0]}]}]"#,
        "[]",
    )
    .unwrap();
    let starts: Vec<(f32, f32)> = shapes(&drawing).iter().map(start).collect();
    assert_eq!(starts.len(), 16);
    assert!(starts.contains(&(-20.0, -20.0)) && starts.contains(&(100.0, 100.0)));
}

#[test]
fn a_path_draws_curves_and_closes_with_its_own_width_and_colors() {
    let drawing = drawing(
        r##"[{"type":"path","strokeWidth":2,"strokeColor":"#808080","fillColor":"ink",
            "data":["M",0,0,"L",24,0,24,24,"C",1,2,3,4,5,6,"Z"]}]"##,
        r##"[{"ink":"#ff000080"}]"##,
    )
    .unwrap();
    let [shape] = shapes(&drawing)[..] else {
        panic!("one shape")
    };
    assert_eq!(
        shape.steps,
        [
            PathStep::MoveTo { x: 0.0, y: 0.0 },
            PathStep::LineTo { x: 24.0, y: 0.0 },
            PathStep::LineTo { x: 24.0, y: 24.0 },
            PathStep::CubicTo {
                x1: 1.0,
                y1: 2.0,
                x2: 3.0,
                y2: 4.0,
                x: 5.0,
                y: 6.0
            },
            PathStep::Close,
        ]
    );
    assert_eq!(shape.stroke_width, 2.0);
    assert_eq!(shape.stroke, Some(Rgba::opaque(0x80, 0x80, 0x80)));
    assert_eq!(
        shape.fill.map(Rgba::to_argb),
        Some(0x80ff_0000),
        "the opacity comes last"
    );
}

#[test]
fn a_width_gives_black_and_a_width_of_nothing_the_thinnest_line_of_a_named_color() {
    let drawing = drawing(
        r##"[{"type":"path","strokeWidth":2,"data":["M",0,0,"L",1,1]},
            {"type":"path","strokeWidth":0,"fillColor":"#000000","data":["M",0,0,"L",1,1,"Z"]},
            {"type":"path","strokeWidth":0,"strokeColor":"#ff0000","data":["M",0,0,"L",1,1]}]"##,
        "[]",
    )
    .unwrap();
    let [wide, filled, thinnest] = shapes(&drawing)[..] else {
        panic!("three shapes")
    };
    assert_eq!(wide.stroke, Some(Rgba::BLACK));
    assert_eq!((filled.stroke_width, filled.stroke), (0.0, None));
    assert_eq!(thinnest.stroke_width, 0.0);
    assert_eq!(thinnest.stroke.map(Rgba::to_argb), Some(0xffff_0000));
    assert_eq!(filled.fill, Some(Rgba::BLACK));
}

#[test]
fn text_is_placed_by_its_baseline_and_may_center_on_its_own_width() {
    let drawing = drawing(
        r#"[{"type":"group","boundingBox":{"x":100,"y":50,"width":200,"height":40},"children":[
            {"type":"text","text":"Date","fontSize":22,"bold":true,"position":{"x":"parentWidth / 2 - textWidth / 2","y":0}}]}]"#,
        "[]",
    )
    .unwrap();
    let Some(Mark::Text(text)) = drawing.marks().next() else {
        panic!("a text")
    };
    let width = text_width("Date", 22.0, true);
    assert_eq!(text.text, "Date");
    assert_eq!(f64::from(text.x), 200.0 - width / 2.0);
    assert_eq!((text.y, text.font_size, text.bold), (50.0, 22.0, true));
    assert_eq!(text.color, Rgba::BLACK);
}

#[test]
fn widths_place_each_glyph_where_the_tablet_did() {
    // the steps between glyphs the tablet's export of "Meeting minutes" sets at 22 pixels
    let exported: [(&str, &[f64]); 6] = [
        ("Date", &[15.718_75, 12.296_875, 8.3125]),
        (
            "Agenda",
            &[15.218_75, 12.093_75, 12.406_25, 13.265_625, 13.1875],
        ),
        (
            "Attendees",
            &[
                14.375, 8.703_125, 8.3125, 12.406_25, 13.265_625, 13.1875, 12.406_25, 12.406_25,
            ],
        ),
        ("Notes", &[16.453_125, 12.6875, 8.3125, 12.406_25]),
        (
            "Decisions",
            &[
                15.718_75, 12.406_25, 12.1875, 5.906_25, 11.406_25, 5.906_25, 12.781_25, 13.265_625,
            ],
        ),
        (
            "Action items",
            &[
                14.843_75, 12.171_875, 8.703_125, 5.906_25, 12.781_25, 13.265_625, 4.875, 5.906_25,
                8.3125, 12.406_25, 19.796_875,
            ],
        ),
    ];
    // where a glyph starts: the width through it, less its own
    let place = |text: &str, index: usize| {
        let glyph = &text[index..=index];
        advance(&text[..=index], 22.0, true) - advance(glyph, 22.0, true)
    };
    for (text, steps) in exported {
        for (index, step) in steps.iter().enumerate() {
            assert_eq!(
                place(text, index + 1) - place(text, index),
                *step,
                "{text} at {index}"
            );
        }
    }
    assert_eq!(
        advance("Date", 22.0, true),
        15.718_75 + 12.296_875 + 8.3125 + 12.406_25
    );
}

#[test]
fn a_width_is_the_ink_in_whole_pixels() {
    // the widths the tablet's export of the Week papers centers its labels by
    for (text, size, width) in [
        ("Monday", 32.0, 114.0),
        ("Tuesday", 32.0, 120.0),
        ("Wednesday", 32.0, 169.0),
        ("Thursday", 32.0, 134.0),
        ("Friday", 32.0, 86.0),
        ("Saturday", 32.0, 129.0),
        ("Sunday", 32.0, 108.0),
        ("Week", 72.0, 180.0),
    ] {
        assert_eq!(text_width(text, size, false), width, "{text}");
    }
    assert_eq!(text_width(" ", 22.0, false), 0.0);
}

#[test]
fn a_tab_is_set_as_a_space() {
    // the tablet's export of "WEEK\tNUMBER:" at 25 pixels steps 15.671875 from the K and
    // 5.890625 from the tab
    let step = |text: &str| advance(text, 25.0, false);
    assert_eq!(step("K\tN") - step("\tN"), 15.671_875);
    assert_eq!(step("\tN") - step("N"), 5.890_625);
}

#[test]
fn a_character_the_font_lacks_counts_as_its_missing_glyph() {
    assert_eq!(text_width("", 22.0, false), 0.0);
    assert_eq!(advance("\u{4e2d}", 1000.0, false), 583.0);
    assert_eq!(text_width("\u{4e2d}", 1000.0, false), 396.0);
    assert!(text_width("fi", 22.0, true) > text_width("f", 22.0, true));
}

#[test]
fn a_templates_own_orientation_changes_nothing() {
    let items = r#"[{"type":"path","data":["M",0,0,"L","templateWidth","templateHeight"]}]"#;
    let upright = template(items, "[]", "portrait").layout(page(1404.0, 1872.0, 1872.0));
    let landscape = template(items, "[]", "landscape").layout(page(1404.0, 1872.0, 1872.0));
    assert_eq!(upright, landscape);
}

#[test]
fn a_landscape_page_keeps_the_upright_screens_sizes_moved_to_its_middle() {
    let items = r#"[{"type":"path","data":["M","paperOriginX",0,"L","templateWidth","templateHeight"]},
        {"type":"path","data":["M","pageLeft",1,"L",0,1]}]"#;
    let upright = template(items, "[]", "portrait")
        .layout(page(1404.0, 1872.0, 1872.0))
        .unwrap();
    assert_eq!((upright.width(), upright.height()), (1404.0, 1872.0));
    let marks = shapes(&upright);
    assert_eq!(
        marks[0].steps,
        [
            PathStep::MoveTo { x: -234.0, y: 0.0 },
            PathStep::LineTo {
                x: 1404.0,
                y: 1872.0
            }
        ]
    );
    assert_eq!(start(&marks[1]), (0.0, 1.0));

    // the page of a landscape notebook, 1872 wide: the same drawing, 234 to the right
    let landscape = template(items, "[]", "portrait")
        .layout(page(1872.0, 1404.0, 1404.0))
        .unwrap();
    assert_eq!((landscape.width(), landscape.height()), (1872.0, 1404.0));
    let marks = shapes(&landscape);
    assert_eq!(
        marks[0].steps,
        [
            PathStep::MoveTo { x: 0.0, y: 0.0 },
            PathStep::LineTo {
                x: 1638.0,
                y: 1872.0
            }
        ]
    );
    // pageLeft is the page's left edge either way
    assert_eq!(start(&marks[1]), (0.0, 1.0));
    assert_eq!(
        marks[1].steps.last(),
        Some(&PathStep::LineTo { x: 234.0, y: 1.0 })
    );
}

#[test]
fn a_page_scrolled_down_keeps_the_screens_sizes_and_repeats_to_its_end() {
    let items = r#"[{"type":"group","boundingBox":{"x":0,"y":0,"width":100,"height":100},
        "repeat":{"rows":"down","columns":"right"},
        "children":[{"type":"path","data":["M",0,0,"L","templateWidth","templateHeight"]}]}]"#;
    let drawing = template(items, "[]", "portrait")
        .layout(page(300.0, 400.0, 650.0))
        .unwrap();
    assert_eq!((drawing.width(), drawing.height()), (300.0, 650.0));
    let marks = shapes(&drawing);
    assert_eq!(marks.len(), 3 * 7);
    assert_eq!(
        marks[0].steps.last(),
        Some(&PathStep::LineTo { x: 300.0, y: 400.0 })
    );

    assert_eq!(
        template(items, "[]", "portrait").layout(PageSize::new(300.0, 400.0).unwrap()),
        template(items, "[]", "portrait").layout(page(300.0, 400.0, 400.0))
    );
}

#[test]
fn a_landscape_page_scrolled_down_repeats_across_its_width_and_down_its_height() {
    let items = r#"[{"type":"group","boundingBox":{"x":0,"y":0,"width":100,"height":100},
        "repeat":{"rows":"down","columns":"infinite"},
        "children":[{"type":"path","data":["M",0,0,"L","templateWidth","templateHeight"]}]}]"#;
    let drawing = template(items, "[]", "portrait")
        .layout(page(400.0, 300.0, 650.0))
        .unwrap();
    assert_eq!((drawing.width(), drawing.height()), (400.0, 650.0));
    let marks = shapes(&drawing);
    // columns from -50 to 350, moved 50 right of the screen's own, and rows to 650
    assert_eq!(marks.len(), 5 * 7);
    assert_eq!(start(&marks[0]), (-50.0, 0.0));
    assert_eq!(start(&marks[4]), (350.0, 0.0));
    assert_eq!(start(&marks[34]), (350.0, 600.0));
    assert_eq!(
        marks[1].steps.last(),
        Some(&PathStep::LineTo { x: 350.0, y: 400.0 })
    );
}

#[test]
fn a_dash_pattern_is_carried_with_its_shape() {
    let dashed = drawing(
        r#"[{"type":"path","strokeDash":[6.5,"spacing - 31.7"],"data":["M",0,0,"L",10,0]},
            {"type":"path","strokeDash":[],"data":["M",0,1,"L",10,1]},
            {"type":"path","data":["M",0,2,"L",10,2]}]"#,
        r#"[{"spacing":40.2}]"#,
    )
    .unwrap();
    let marks = shapes(&dashed);
    assert_eq!(marks[0].dash, [6.5, 8.5]);
    assert_eq!(marks[1].dash, [0.0f32; 0]);
    assert_eq!(marks[2].dash, [0.0f32; 0]);
    for dash in [r#""6""#, "[-1,2]", "[0,0]", r#"["nothing"]"#] {
        let items = format!(r#"[{{"type":"path","strokeDash":{dash},"data":["M",0,0,"L",1,0]}}]"#);
        assert!(drawing(&items, "[]").is_err(), "{dash}");
    }
}

#[test]
fn a_template_that_cannot_be_worked_out_draws_nothing_rather_than_half() {
    let cases = [
        (
            r#"[{"type":"path","data":["M",0,"undefinedName"]}]"#,
            LayoutError::Undefined,
        ),
        (
            r#"[{"type":"path","data":["M",0]}]"#,
            LayoutError::Malformed,
        ),
        (r#"[{"type":"path","data":[0,0]}]"#, LayoutError::Malformed),
        (
            r#"[{"type":"path","data":["M",0,"1/0"]}]"#,
            LayoutError::Malformed,
        ),
        (
            r##"[{"type":"path","strokeColor":"#12","data":["M",0,0]}]"##,
            LayoutError::Malformed,
        ),
        (
            r#"[{"type":"path","strokeColor":"ink","data":["M",0,0]}]"#,
            LayoutError::Undefined,
        ),
        (r#"[{"type":"text","text":"a"}]"#, LayoutError::Malformed),
        (
            r#"[{"type":"text","text":"a","fontSize":0}]"#,
            LayoutError::Malformed,
        ),
        (
            r#"[{"type":"group","boundingBox":{"x":0,"y":0,"width":0.001,"height":0.001},
                "repeat":{"rows":"infinite","columns":"infinite"},"children":[]}]"#,
            LayoutError::TooLarge,
        ),
        (
            r#"[{"type":"group","boundingBox":{"x":-1e300,"y":0,"width":1,"height":1},
                "repeat":{"columns":"infinite"},"children":[]}]"#,
            LayoutError::TooLarge,
        ),
        (
            r#"[{"type":"group","repeat":{"rows":1e9},"children":[]}]"#,
            LayoutError::TooLarge,
        ),
    ];
    for (items, error) in cases {
        assert_eq!(drawing(items, "[]").err(), Some(error), "{items}");
    }
    let nested = format!(
        "[{}{}]",
        r#"{"type":"group","children":["#.repeat(40),
        "]}".repeat(40)
    );
    assert_eq!(drawing(&nested, "[]").err(), Some(LayoutError::TooLarge));
}

#[test]
fn a_page_size_no_page_could_have_is_refused() {
    for (width, height) in [
        (0.0, 1.0),
        (1.0, -1.0),
        (f32::NAN, 1.0),
        (1.0, f32::INFINITY),
    ] {
        assert!(PageSize::new(width, height).is_err(), "{width} {height}");
    }
    let screen = PageSize::new(300.0, 400.0).unwrap();
    assert_eq!(screen.page_height(), 400.0);
    for page_height in [399.0, 0.0, f32::NAN, f32::INFINITY] {
        assert!(screen.scrolled(page_height).is_err(), "{page_height}");
    }
    let scrolled = screen.scrolled(650.0).unwrap();
    assert_eq!(
        (scrolled.width(), scrolled.height(), scrolled.page_height()),
        (300.0, 400.0, 650.0)
    );
    assert!(scrolled.scrolled(399.0).is_err());
    assert_eq!(scrolled.scrolled(400.0), Ok(screen));
}

#[test]
fn a_value_too_large_to_draw_is_refused() {
    for items in [
        r#"[{"type":"path","data":["M",1e300,0,"L",0,0]}]"#,
        r#"[{"type":"path","data":["M",0,0,"L",0,"1e200 * 1e200 / 1e100"]}]"#,
        r#"[{"type":"path","data":["M",0,0,"L",1,0],"strokeWidth":1e300}]"#,
        r#"[{"type":"path","data":["M",0,0,"L",1,0],"strokeDash":[1e300,1]}]"#,
        r#"[{"type":"text","text":"a","fontSize":1e300}]"#,
        r#"[{"type":"text","text":"a","fontSize":10,"position":{"x":1e300,"y":0}}]"#,
    ] {
        assert_eq!(
            drawing(items, "[]").err(),
            Some(LayoutError::Malformed),
            "{items}"
        );
    }
}

#[test]
fn a_dash_pattern_shorter_than_the_least_is_refused() {
    let dashed = |dash: &str| {
        drawing(
            &format!(r#"[{{"type":"path","strokeDash":{dash},"data":["M",0,0,"L",1000,0]}}]"#),
            "[]",
        )
    };
    assert_eq!(dashed("[1e-30,1e-30]").err(), Some(LayoutError::Malformed));
    assert_eq!(dashed("[0.2,0.2]").err(), Some(LayoutError::Malformed));
    let least = dashed(&format!("[{MIN_DASH_PATTERN},0]")).unwrap();
    assert_eq!(shapes(&least)[0].dash, [MIN_DASH_PATTERN, 0.0]);
}

#[test]
fn a_count_below_one_lays_its_box_once() {
    for count in ["0", "-3", "0.5"] {
        let items = format!(
            r#"[{{"type":"group","boundingBox":{{"x":0,"y":0,"width":10,"height":10}},
                "repeat":{{"rows":{count},"columns":{count}}},
                "children":[{{"type":"path","data":["M",0,0,"L",1,1]}}]}}]"#
        );
        assert_eq!(drawing(&items, "[]").unwrap().marks().len(), 1, "{count}");
    }
}

#[test]
fn an_item_of_a_kind_this_does_not_know_is_passed_over() {
    let drawing = drawing(
        r#"[{"type":"image","source":"x"},3,{"type":"path","data":["M",0,0,"L",1,1]}]"#,
        "[]",
    )
    .unwrap();
    assert_eq!(drawing.marks().len(), 1);
}

#[test]
fn page_names_resolve_to_papers_and_account_templates() {
    let id = ItemId::parse("0e8c40cf-d745-4965-9794-6c61e0e8a837").unwrap();
    assert_eq!(
        PageTemplate::parse("0e8c40cf-d745-4965-9794-6c61e0e8a837:p"),
        Some(PageTemplate::Account {
            id,
            landscape: false
        })
    );
    assert_eq!(
        PageTemplate::parse("0e8c40cf-d745-4965-9794-6c61e0e8a837:l"),
        Some(PageTemplate::Account {
            id,
            landscape: true
        })
    );
    for landscape in [false, true] {
        let named = PageTemplate::Account { id, landscape };
        assert_eq!(PageTemplate::parse(&named.to_string()), Some(named));
    }
    let paper = |paper| Some(PageTemplate::BuiltIn(paper));
    assert_eq!(
        PageTemplate::parse(&PageTemplate::BuiltIn(Paper::DotsSmall).to_string()),
        paper(Paper::DotsSmall)
    );
    assert_eq!(PageTemplate::parse("Blank"), paper(Paper::Blank));
    assert_eq!(PageTemplate::parse("P Dots S"), paper(Paper::DotsSmall));
    assert_eq!(PageTemplate::parse("P Dots small"), paper(Paper::DotsSmall));
    assert_eq!(
        PageTemplate::parse("p  lines MEDIUM"),
        paper(Paper::LinesMedium)
    );
    assert_eq!(PageTemplate::parse(" isometric "), paper(Paper::Isometric));
    assert_eq!(PageTemplate::parse("P US College"), paper(Paper::UsCollege));
    assert_eq!(PageTemplate::parse("P Week 2"), paper(Paper::Week2));
    assert_eq!(
        PageTemplate::parse("P Grid margin med"),
        paper(Paper::GridMarginMedium)
    );
    assert_eq!(
        PageTemplate::parse("LS Lines small"),
        paper(Paper::LandscapeLinesSmall)
    );
    assert_eq!(
        PageTemplate::parse("ls dayplanner"),
        paper(Paper::LandscapeDayPlanner)
    );
    assert_eq!(
        PageTemplate::parse("LS One storyboard 2"),
        paper(Paper::LandscapeOneStoryboard2)
    );
    for unknown in ["", "  ", "x:p", "0e8c40cf-d745-4965-9794-6c61e0e8a837:x"] {
        assert_eq!(PageTemplate::parse(unknown), None, "{unknown:?}");
    }
    for on_tablet in [
        "P",
        "P Grid",
        "P Lines",
        "P Isometric",
        "P Week2",
        "P Grid margin medium",
        "Blank x",
        "LS Grid small",
        "LS Dots S",
        "LS Day planner",
        "LS Week x",
    ] {
        let parsed = PageTemplate::parse(&format!(" {on_tablet} "));
        assert_eq!(
            parsed,
            Some(PageTemplate::OnTablet {
                name: on_tablet.to_owned()
            }),
            "{on_tablet:?}"
        );
        assert_eq!(parsed.unwrap().to_string(), on_tablet);
    }
}

#[test]
fn every_paper_reads_back_by_its_name_and_lays_out() {
    assert_eq!(Paper::ALL.len(), 73);
    for &paper in Paper::ALL {
        assert_eq!(
            PageTemplate::parse(paper.page_name()),
            Some(PageTemplate::BuiltIn(paper))
        );
        let template = paper.template();
        assert!(!template.has_edits(), "{paper:?}");
        for (width, height) in [(1404.0, 1872.0), (1620.0, 2160.0), (954.0, 1696.0)] {
            for (across, down) in [(width, height), (height, width)] {
                let drawing = template.layout(page(across, down, down)).unwrap();
                assert_eq!(
                    drawing.marks().len() == 0,
                    paper == Paper::Blank,
                    "{paper:?}"
                );
            }
        }
    }
}

#[test]
fn papers_keep_their_measurements() {
    // as the tablet exported them on a Paper Pro
    let pro = |paper: Paper| {
        paper
            .template()
            .layout(page(1620.0, 2160.0, 2160.0))
            .unwrap()
    };
    let small_dots = |width: f32, height: f32, page_height: f32| {
        let drawing = Paper::DotsSmall
            .template()
            .layout(page(width, height, page_height))
            .unwrap();
        let starts: Vec<(f32, f32)> = shapes(&drawing).iter().map(start).collect();
        (starts.len(), starts[0], starts[starts.len() - 1])
    };
    let ends = |shape: &super::Shape<'_>| match shape.steps {
        [
            PathStep::MoveTo { x, y },
            PathStep::LineTo { x: end_x, y: end_y },
        ] => ((*x, *y), (*end_x, *end_y)),
        _ => panic!("a line"),
    };
    let near = |found: f32, expected: f32| (found - expected).abs() < 0.01;

    let lines = pro(Paper::LinesSmall);
    let rules = shapes(&lines);
    assert_eq!(rules.len(), 42);
    assert_eq!(ends(&rules[0]), ((-270.0, 0.0), (1890.0, 0.0)));
    assert_eq!(ends(&rules[41]), ((-270.0, 2132.0), (1890.0, 2132.0)));
    for rule in &rules {
        assert_eq!(rule.stroke_width, 0.5);
        assert_eq!(rule.stroke.map(Rgba::to_argb), Some(0xffc0_c0c0));
    }

    let dots = pro(Paper::DotsLarge);
    let starts: Vec<(f32, f32)> = shapes(&dots).iter().map(start).collect();
    assert_eq!(
        (starts.len(), starts[0], starts[615]),
        (616, (-39.0, 0.0), (1599.0, 2106.0))
    );
    // pages scrolled down, as a reMarkable 2 and a Paper Pro exported them
    assert_eq!(
        small_dots(1404.0, 1872.0, 2169.0),
        (1768, (0.0, 0.0), (1402.5, 2167.5))
    );
    assert_eq!(
        small_dots(1620.0, 2160.0, 2160.0),
        (1989, (-36.0, 0.0), (1579.0, 2125.0))
    );
    assert_eq!(
        small_dots(1620.0, 2160.0, 3528.0),
        (3276, (-36.0, 0.0), (1579.0, 3527.5))
    );

    for (paper, count, column) in [
        (Paper::GridSmall, 74, -35.0),
        (Paper::GridMedium, 50, -35.1),
        (Paper::GridLarge, 37, -36.0),
    ] {
        let drawing = pro(paper);
        let starts: Vec<(f32, f32)> = shapes(&drawing).iter().map(start).collect();
        let first = starts.iter().map(|&(x, _)| x).fold(f32::INFINITY, f32::min);
        assert_eq!(starts.len(), count, "{paper:?}");
        assert!(near(first, column), "{paper:?} {first}");
    }

    let hexagons = pro(Paper::HexagonLarge);
    let ((x, y), (end_x, end_y)) = ends(&shapes(&hexagons)[0]);
    assert!(
        near(x, -35.8) && near(y, -147.4) && near(end_x, 20.25) && near(end_y, -115.0),
        "{x} {y} {end_x} {end_y}"
    );

    // a label centered on its day's column by the width of its ink
    let week = pro(Paper::Week);
    let texts: Vec<super::Text<'_>> = week
        .marks()
        .filter_map(|mark| match mark {
            Mark::Text(text) => Some(text),
            Mark::Shape(_) => None,
        })
        .collect();
    let [title, number, monday, ..] = texts[..] else {
        panic!("labels")
    };
    assert_eq!((title.text, title.x, title.y), ("Week", 720.0, 96.0));
    assert_eq!((number.text, number.x), ("WEEK\tNUMBER:", 30.0));
    assert_eq!(monday.text, "Monday");
    assert!(near(monday.x, 1620.0 / 7.0 / 2.0 - 57.0), "{}", monday.x);
    assert_eq!((monday.y, monday.font_size), (280.0, 32.0));

    // the brace before each grand staff is filled and stroked as thin as the screen allows
    let piano = pro(Paper::PianoSheetLarge);
    let braces: Vec<super::Shape<'_>> = shapes(&piano)
        .into_iter()
        .filter(|shape| shape.fill.is_some())
        .collect();
    assert_eq!(braces.len(), 4);
    for brace in &braces {
        assert_eq!(brace.stroke_width, 0.0);
        assert_eq!(
            (brace.stroke, brace.fill),
            (Some(Rgba::BLACK), Some(Rgba::BLACK))
        );
    }
    let (x, y) = start(&braces[0]);
    assert!(near(x, 233.7) && near(y, 306.9), "{x} {y}");
}

#[test]
fn landscape_papers_keep_their_measurements() {
    // as the tablet exported them on a Paper Pro, in a landscape notebook
    let pro = |paper: Paper| {
        paper
            .template()
            .layout(page(2160.0, 1620.0, 1620.0))
            .unwrap()
    };

    let week = pro(Paper::LandscapeWeek);
    let texts: Vec<super::Text<'_>> = week
        .marks()
        .filter_map(|mark| match mark {
            Mark::Text(text) => Some(text),
            Mark::Shape(_) => None,
        })
        .collect();
    let [title, number, time, monday, ..] = texts[..] else {
        panic!("labels")
    };
    assert_eq!((title.text, title.x, title.y), ("Week:", 580.0, 100.0));
    assert_eq!(
        (number.text, number.x, number.y),
        ("WEEK\tNUMBER:", 42.0, 200.0)
    );
    assert_eq!((time.text, time.x, time.y), ("TIME", 39.5, 282.0));
    assert_eq!(monday.text, "Monday");
    assert!((monday.x - 227.28).abs() < 0.01, "{}", monday.x);

    // the same rules as the upright paper, on every screen and either way up
    for (width, height) in [(1404.0, 1872.0), (1620.0, 2160.0), (954.0, 1696.0)] {
        for (across, down) in [(width, height), (height, width)] {
            assert_eq!(
                Paper::LandscapeLinesSmall
                    .template()
                    .layout(page(across, down, down))
                    .unwrap(),
                Paper::LinesSmall
                    .template()
                    .layout(page(across, down, down))
                    .unwrap(),
                "{across}x{down}"
            );
        }
    }
    let lines = pro(Paper::LandscapeLinesSmall);
    let rules = shapes(&lines);
    assert_eq!(rules.len(), 32);
    assert_eq!(start(&rules[1]), (0.0, 52.0));
}

#[test]
fn calligraphy_rules_are_dashed_and_some_start_at_the_pages_left_edge() {
    // as a reMarkable 2 exported them: dashed rules start at paperOriginX (medium) or 5
    // right of the page's left edge (large), and the solid one at that edge, either way up
    let near = |found: f32, expected: f32| (found - expected).abs() < 0.01;
    for (paper, dashed_starts, solid_y) in [
        (Paper::CalligraphyMedium, [-234.0, 0.0], 179.4),
        (Paper::CalligraphyLarge, [5.0, 5.0], 161.0),
    ] {
        let upright = paper
            .template()
            .layout(page(1404.0, 1872.0, 1872.0))
            .unwrap();
        let landscape = paper
            .template()
            .layout(page(1872.0, 1404.0, 1404.0))
            .unwrap();
        for ((drawing, moved), dashed_start) in [(&upright, 0.0), (&landscape, 234.0)]
            .into_iter()
            .zip(dashed_starts)
        {
            let rules = shapes(drawing);
            let (dashed, solid) = (&rules[0], &rules[3]);
            assert_eq!(dashed.dash, [6.5, 8.5], "{paper:?}");
            assert!(near(start(dashed).0, dashed_start), "{paper:?}");
            assert_eq!(solid.dash, [0.0f32; 0], "{paper:?}");
            let (solid_x, y) = start(solid);
            assert!(near(solid_x, 0.0) && near(y, solid_y), "{paper:?}");
            let Some(PathStep::LineTo { x: end_x, .. }) = solid.steps.last() else {
                panic!("a line")
            };
            assert!(near(*end_x, 1638.0 + moved), "{paper:?}");
        }
    }
}

#[cfg(feature = "bindings")]
#[test]
fn a_drawing_reads_back_from_its_buffer() {
    use crate::views::template::{decode, encode};

    let text = br##"{"name":"t","author":"","iconData":"","categories":[],"orientation":"landscape",
        "templateVersion":"1.0.0","items":[
        {"type":"text","text":"D\u00e5te","fontSize":22,"bold":true,"position":{"x":3,"y":4}},
        {"type":"path","strokeWidth":0,"fillColor":"#ff000080","data":["M",0,0,"C",1,2,3,4,5,6,"Z"]},
        {"type":"path","strokeDash":[6.5,8.5,2],"data":["M",0,0,"L",9,9]},
        {"type":"text","text":"","fontSize":9}]}"##;
    let drawings = [
        Template::parse(text, 0)
            .unwrap()
            .layout(page(1404.0, 1872.0, 1872.0))
            .unwrap(),
        Paper::DotsLarge
            .template()
            .layout(page(1620.0, 2160.0, 2160.0))
            .unwrap(),
        Paper::CalligraphyLarge
            .template()
            .layout(page(2160.0, 1620.0, 3000.0))
            .unwrap(),
        Paper::Blank
            .template()
            .layout(page(1620.0, 2160.0, 2160.0))
            .unwrap(),
    ];
    for drawing in drawings {
        let bytes = encode(&drawing);
        assert_eq!(decode(&bytes).unwrap(), drawing);
        for cut in [0, 8, 31, bytes.len() / 2, bytes.len() - 1] {
            let mut short = bytes[..cut].to_vec();
            if let Some(length) = short.get_mut(4..8) {
                length.copy_from_slice(&u32::try_from(cut).unwrap().to_le_bytes());
            }
            assert!(
                decode(&short).is_err() || decode(&short).unwrap().marks().len() == 0,
                "{cut}"
            );
        }
    }
}

#[test]
fn a_later_definition_of_a_name_replaces_an_earlier_one() {
    let drawing = drawing(
        r#"[{"type":"path","strokeColor":"ink","data":["M","a",0,"L",1,1]}]"#,
        r##"[{"a":1},{"ink":"#ff0000"},{"a":"a + 1"},{"ink":"#00ff00"}]"##,
    )
    .unwrap();
    let [shape] = shapes(&drawing)[..] else {
        panic!("one shape")
    };
    assert_eq!(start(&shape), (2.0, 0.0));
    assert_eq!(shape.stroke.map(Rgba::to_argb), Some(0xff00_ff00));
}

#[test]
fn a_size_too_small_for_single_precision_is_zero_as_drawn() {
    assert_eq!(
        drawing(r#"[{"type":"text","text":"a","fontSize":1e-50}]"#, "[]").err(),
        Some(LayoutError::Malformed)
    );
    let drawing = drawing(
        r##"[{"type":"path","strokeWidth":1e-50,"data":["M",0,0,"L",1,0]},
            {"type":"path","strokeWidth":1e-50,"strokeColor":"#ff0000","data":["M",0,0,"L",1,0]}]"##,
        "[]",
    )
    .unwrap();
    let [unnamed, named] = shapes(&drawing)[..] else {
        panic!("two shapes")
    };
    assert_eq!((unnamed.stroke_width, unnamed.stroke), (0.0, None));
    assert_eq!(named.stroke_width, 0.0);
    assert_eq!(named.stroke.map(Rgba::to_argb), Some(0xffff_0000));
}

#[test]
fn the_dashes_a_stroke_lays_count_as_work() {
    let dashed_by = |pattern: &str, data: &str| {
        drawing(
            &format!(r#"[{{"type":"path","strokeDash":{pattern},"data":{data}}}]"#),
            "[]",
        )
    };
    let dashed = |data: &str| dashed_by("[0.25,0.25]", data);
    assert_eq!(
        dashed(r#"["M",0,0,"L",3e38,0]"#).err(),
        Some(LayoutError::TooLarge)
    );
    assert_eq!(
        dashed(r#"["M",0,0,"C",3e38,0,0,0,0,0]"#).err(),
        Some(LayoutError::TooLarge)
    );
    assert_eq!(
        dashed(r#"["M",0,0,"L",3e38,0,"Z"]"#).err(),
        Some(LayoutError::TooLarge)
    );
    // each of 10,000 pieces starts a pattern of 1,001 lengths afresh
    let pieces = format!("[{}]", vec![r#""M",0,0,"L",1,0"#; 10_000].join(","));
    let long = format!("[{}0.5]", "0,".repeat(1_000));
    assert_eq!(dashed_by(&long, &pieces).err(), Some(LayoutError::TooLarge));
    assert!(dashed_by(&long, r#"["M",0,0,"L",1,0]"#).is_ok());
    assert!(dashed(r#"["M",0,0,"L",1000000,0]"#).is_ok());
}

#[test]
fn every_paper_lays_out_on_a_very_tall_page() {
    for &paper in Paper::ALL {
        let template = paper.template();
        for (width, height) in [(1404.0, 1872.0), (1620.0, 2160.0), (954.0, 1696.0)] {
            for (across, down) in [(width, height), (height, width)] {
                for page_height in [down * 3.0, 140_000.0] {
                    assert!(
                        template.layout(page(across, down, page_height)).is_ok(),
                        "{paper:?} on {across} by {down} scrolled to {page_height}"
                    );
                }
            }
        }
    }
}

#[cfg(feature = "bindings")]
#[test]
fn a_buffer_with_a_value_a_drawing_cannot_hold_is_refused() {
    use crate::views::template::{decode, encode};

    let shape = encode(
        &drawing(
            r#"[{"type":"path","strokeWidth":2,"data":["M",1,2,"L",3,4]}]"#,
            "[]",
        )
        .unwrap(),
    );
    let text = encode(
        &drawing(
            r#"[{"type":"text","text":"a","fontSize":9,"position":{"x":1,"y":2}}]"#,
            "[]",
        )
        .unwrap(),
    );
    assert!(decode(&shape).is_ok() && decode(&text).is_ok());
    let at = |bytes: &[u8], offset: usize| {
        usize::try_from(u32::from_le_bytes(
            bytes[offset..offset + 4].try_into().unwrap(),
        ))
        .unwrap()
    };
    let coordinates = at(&shape, 28);
    let finite: fn(f32) -> bool = f32::is_finite;
    let positive: fn(f32) -> bool = |value| value.is_finite() && value > 0.0;
    let non_negative: fn(f32) -> bool = |value| value.is_finite() && value >= 0.0;
    // the drawing's width and height, a shape's width and its first coordinate, and a
    // text's size and position
    let fields = [
        (&shape, 8, positive),
        (&shape, 12, positive),
        (&shape, 32 + 12, non_negative),
        (&shape, coordinates, finite),
        (&text, 32 + 12, positive),
        (&text, 32 + 24, finite),
        (&text, 32 + 28, finite),
    ];
    for (bytes, offset, allowed) in fields {
        for value in [f32::NAN, f32::INFINITY, f32::NEG_INFINITY, -1.0, 0.0, 1.0] {
            let mut changed = bytes.clone();
            changed[offset..offset + 4].copy_from_slice(&value.to_le_bytes());
            assert_eq!(
                decode(&changed).is_ok(),
                allowed(value),
                "{value} at {offset}"
            );
        }
    }
}

#[test]
fn a_template_that_takes_too_much_work_is_refused_once_it_has_done_its_share() {
    for items in costly_templates() {
        let (laid, work) = counted(&items, "[]");
        assert_eq!(laid, Err(LayoutError::TooLarge));
        // refused at the first count past the budget, the largest here a path's 20,000
        // entries
        assert!(
            (WORK_PER_SCREEN..=WORK_PER_SCREEN + 20_000).contains(&work),
            "{work}"
        );
    }
}

#[test]
fn every_definition_of_a_constant_counts_as_work() {
    let looked_up = constants_looked_up_often();
    let [(named, nothing), (numbers, paths)] = &looked_up[..] else {
        panic!("two templates")
    };
    // a name's bytes and one more, and an expression's bytes and one more; a path counts
    // itself, its 3 entries, its `M` and its expression
    let defined = |count: usize, value: usize| {
        (0..count)
            .map(|index| format!("c{index}").len() + 1 + value)
            .sum::<usize>()
    };
    assert_eq!(counted(nothing, named), (Ok(()), 2 + defined(300_000, 2)));
    let (laid, work) = counted(paths, numbers);
    let expression = vec!["c0"; 5_000].join("+").len() + 1;
    assert_eq!(laid, Ok(()));
    assert_eq!(work, defined(100_000, 0) + 200 * (1 + 3 + 1 + expression));
    let long = "c".repeat(20_000);
    for value in ["1", r##""#000000""##] {
        let constants = (0..600)
            .map(|index| format!(r#"{{"{long}{index}":{value}}}"#))
            .collect::<Vec<_>>();
        assert_eq!(
            counted("[]", &format!("[{}]", constants.join(","))).0,
            Err(LayoutError::TooLarge),
            "{value}"
        );
    }
}

/// how long the costly templates take to be refused or laid out, a benchmark to run by
/// hand, in release: each should take well under a second
#[test]
#[ignore = "a benchmark, timed by hand"]
fn costly_templates_take_little_time() {
    let constants = constants_looked_up_often();
    let timed = costly_templates()
        .into_iter()
        .map(|items| (items, "[]".to_owned()))
        .chain(
            constants
                .into_iter()
                .map(|(constants, items)| (items, constants)),
        );
    for (items, constants) in timed {
        let started = std::time::Instant::now();
        let laid = drawing(&items, &constants).map(|drawing| drawing.marks().len());
        println!("{laid:?} in {:?}", started.elapsed());
    }
}
