//! the [`EditOp`] an edit to a page makes, and its bytes

use super::codes::{Color, Pen};
use super::editable::EncodedStroke;
use super::layer::Highlight;
use super::model::{PointEncoding, Shift, encode_points};
use super::text::TextWidth;
use super::v6::Stroke as PageStroke;
use super::v6::{CrdtId, ParagraphStyle};
use crate::entities::InstallId;

/// a stroke in an [`EditOp`]
#[derive(Debug, Clone, PartialEq)]
pub(crate) struct StrokeData {
    /// the tool
    pub pen: Pen,
    /// the color
    pub color: Color,
    /// the color as `0xAARRGGBB`
    pub color_rgba: Option<u32>,
    /// the width, scaled
    pub thickness_scale: f64,
    /// the length at which the stroke starts
    pub starting_length: f32,
    /// how `points` is encoded
    pub encoding: PointEncoding,
    /// the encoded points
    pub points: Vec<u8>,
    /// the stroke's timestamp id
    pub timestamp_id: Option<CrdtId>,
    /// the stroke's move id
    pub move_id: Option<CrdtId>,
}

impl From<&PageStroke> for StrokeData {
    fn from(stroke: &PageStroke) -> Self {
        let (encoding, points) = encode_points(&stroke.points);
        Self {
            pen: stroke.pen,
            color: stroke.color,
            color_rgba: stroke.color_rgba,
            thickness_scale: stroke.thickness_scale,
            starting_length: stroke.starting_length,
            encoding,
            points,
            timestamp_id: stroke.timestamp_id,
            move_id: stroke.move_id,
        }
    }
}

impl From<&EncodedStroke<'_>> for StrokeData {
    fn from(stroke: &EncodedStroke<'_>) -> Self {
        StrokeView::from(stroke).to_data()
    }
}

/// a stroke to add to a page, with its points borrowed
#[derive(Debug, Clone, Copy)]
pub(crate) struct StrokeView<'points> {
    pub(crate) pen: Pen,
    pub(crate) color: Color,
    pub(crate) color_rgba: Option<u32>,
    pub(crate) thickness_scale: f64,
    pub(crate) starting_length: f32,
    pub(crate) encoding: PointEncoding,
    /// the points as given, stored moved by `shift`
    pub(crate) points: &'points [u8],
    pub(crate) shift: Shift,
    pub(crate) timestamp_id: Option<CrdtId>,
    pub(crate) move_id: Option<CrdtId>,
}

impl StrokeView<'_> {
    /// the stroke as a node whose items are placed at `node` from where they are stored holds it
    // a stroke read from a node placed alike keeps its bytes, as the shifts leave none
    pub(crate) fn stored_in(self, node: Shift) -> Self {
        Self {
            shift: self.shift.less(node),
            ..self
        }
    }

    /// the stroke with its points copied
    pub(crate) fn to_data(self) -> StrokeData {
        let mut points = self.points.to_vec();
        self.shift.encoded(&mut points, self.encoding.point_size());
        StrokeData {
            pen: self.pen,
            color: self.color,
            color_rgba: self.color_rgba,
            thickness_scale: self.thickness_scale,
            starting_length: self.starting_length,
            encoding: self.encoding,
            points,
            timestamp_id: self.timestamp_id,
            move_id: self.move_id,
        }
    }
}

impl<'points> From<&EncodedStroke<'points>> for StrokeView<'points> {
    fn from(stroke: &EncodedStroke<'points>) -> Self {
        Self {
            pen: stroke.pen,
            color: stroke.color,
            color_rgba: stroke.color_rgba,
            thickness_scale: stroke.thickness_scale,
            starting_length: stroke.starting_length,
            encoding: stroke.points.encoding(),
            points: stroke.points.stored(),
            shift: stroke.points.shift(),
            timestamp_id: None,
            move_id: None,
        }
    }
}

impl<'points> From<&'points StrokeData> for StrokeView<'points> {
    fn from(stroke: &'points StrokeData) -> Self {
        Self {
            pen: stroke.pen,
            color: stroke.color,
            color_rgba: stroke.color_rgba,
            thickness_scale: stroke.thickness_scale,
            starting_length: stroke.starting_length,
            encoding: stroke.encoding,
            points: &stroke.points,
            shift: Shift::NONE,
            timestamp_id: stroke.timestamp_id,
            move_id: stroke.move_id,
        }
    }
}

/// the characters an [`EditOp::Text`] inserts
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct TextInsert {
    /// the first character's id, with each next one taking the next counter
    pub id: CrdtId,
    /// the element the run goes after, or [`CrdtId::END`] for the start
    pub left: CrdtId,
    /// the element the run goes before, or [`CrdtId::END`] for the end
    pub right: CrdtId,
    /// the characters
    pub text: String,
}

/// an edit to a page, which another copy can apply
#[derive(Debug, Clone, PartialEq)]
pub(crate) enum EditOp {
    /// an install took a number in the author table
    Author {
        /// the author number it took
        author: u8,
        /// the install
        install: InstallId,
    },
    /// a stroke was added to a node
    AddStroke {
        /// the node
        node: CrdtId,
        /// the stroke's id
        id: CrdtId,
        /// the element it went after, or [`CrdtId::END`]
        left: CrdtId,
        /// the element it went before, or [`CrdtId::END`]
        right: CrdtId,
        /// the stroke
        stroke: StrokeData,
    },
    /// a highlight was added to a node
    AddHighlight {
        /// the node
        node: CrdtId,
        /// the highlight's id
        id: CrdtId,
        /// the element it went after, or [`CrdtId::END`]
        left: CrdtId,
        /// the element it went before, or [`CrdtId::END`]
        right: CrdtId,
        /// the highlight
        highlight: Highlight,
    },
    /// items were erased
    Erase {
        /// the items' ids
        items: Vec<CrdtId>,
    },
    /// a layer was added under the root
    AddLayer {
        /// the layer's node id
        node: CrdtId,
        /// its name
        label: String,
        /// the name's timestamp
        label_timestamp: CrdtId,
        /// the id of the item that places it in the root's sequence
        item: CrdtId,
        /// the element that item went after, or [`CrdtId::END`]
        left: CrdtId,
        /// the element it went before, or [`CrdtId::END`]
        right: CrdtId,
    },
    /// a layer was renamed
    Label {
        /// the layer
        node: CrdtId,
        /// the write's timestamp
        timestamp: CrdtId,
        /// the name
        label: String,
    },
    /// a layer was shown or hidden
    Visible {
        /// the layer
        node: CrdtId,
        /// the write's timestamp
        timestamp: CrdtId,
        /// whether it is shown
        visible: bool,
    },
    /// a layer was selected
    CurrentLayer {
        /// the write's timestamp
        timestamp: CrdtId,
        /// the layer
        layer: CrdtId,
    },
    /// typed text was added to a page without any
    CreateText {
        /// the text box's left edge
        x: f64,
        /// the text box's top edge
        y: f64,
        /// the text box's width
        width: f32,
        /// the id the width is stamped with, if it is stamped
        stamp: Option<CrdtId>,
    },
    /// typed characters were erased and inserted
    Text {
        /// the runs of ids erased, each a first id and a count
        erased: Vec<(CrdtId, u64)>,
        /// the characters inserted
        inserted: Option<TextInsert>,
    },
    /// an inline format code was added to the typed text
    Format {
        /// its id
        id: CrdtId,
        /// the element it went after, or [`CrdtId::END`]
        left: CrdtId,
        /// the element it went before, or [`CrdtId::END`]
        right: CrdtId,
        /// the code
        code: u32,
    },
    /// a paragraph's style was set
    ParagraphStyle {
        /// the newline that starts the paragraph, or [`CrdtId::END`] for the first
        char_id: CrdtId,
        /// the write's timestamp
        timestamp: CrdtId,
        /// the style
        style: ParagraphStyle,
    },
    /// the typed text's width setting was set
    TextWidth {
        /// the setting
        setting: TextWidth,
        /// the setting's timestamp
        timestamp: CrdtId,
        /// the width of the text box at that setting
        width: f32,
        /// the width's timestamp
        width_timestamp: CrdtId,
    },
}

#[cfg(any(feature = "library", test, fuzzing))]
mod saved;

#[cfg(test)]
mod tests {
    use crate::entities::InstallId;
    use crate::files::page::blocks::CrdtId;
    use crate::files::page::{
        At, Color, DeviceModel, EditOp, EncodedStroke, Highlight, InlineFormat, Page,
        ParagraphStyle, Pen, PointBytes, Rectangle, TextOffset,
    };

    fn ops() -> Vec<EditOp> {
        let mut page = Page::empty();
        page.keep_ops();
        let mut edit = page
            .edit_as(InstallId::parse("0f1e2d3c-4b5a-4968-8778-695a4b3c2d1e").unwrap())
            .unwrap();
        let mut layer = edit.add_layer("Layer 1").unwrap();
        let points: Vec<u8> = (0..28).collect();
        let stroke = layer
            .add_stroke(
                At::End,
                &EncodedStroke {
                    pen: Pen::from_code(17),
                    color: Color::from_code(9_999),
                    color_rgba: Some(0xff00_ff00),
                    thickness_scale: 2.5,
                    starting_length: 0.25,
                    points: PointBytes::packed(&points).unwrap(),
                },
            )
            .unwrap();
        let highlight = Highlight {
            start: Some(3),
            length: None,
            color: Color::from_code(3),
            text: "naïve".to_owned(),
            rectangles: vec![Rectangle {
                x: 1.5,
                y: -2.0,
                width: 30.0,
                height: 4.0,
            }],
            color_rgba: None,
        };
        layer.add_highlight(At::Start, highlight).unwrap();
        layer.erase([stroke]).unwrap();
        layer.rename("renamed").unwrap();
        layer.set_visible(false).unwrap();
        layer.make_current().unwrap();
        let mut text = edit.text().or_create(DeviceModel::Rm110).unwrap();
        text.insert(TextOffset::START, "one\ntwo").unwrap();
        text.replace(TextOffset::from_units(1)..TextOffset::from_units(5), "x")
            .unwrap();
        text.insert_format(TextOffset::from_units(1), InlineFormat::BoldOff)
            .unwrap();
        text.set_paragraph_style(TextOffset::START, ParagraphStyle::Heading)
            .unwrap();
        text.set_width(crate::files::page::TextWidth::Narrow)
            .unwrap();
        page.take_ops().collect()
    }

    #[test]
    fn every_op_comes_back_from_its_bytes_and_replays_to_the_same_page() {
        let ops = ops();
        assert_eq!(ops.len(), 14);
        let mut replayed = Page::empty();
        let mut direct = Page::empty();
        for op in &ops {
            let bytes = op.to_bytes();
            let read = EditOp::from_bytes(&bytes).unwrap();
            assert_eq!(&read, op);
            replayed.apply(&read).unwrap();
            direct.apply(op).unwrap();
        }
        assert_eq!(replayed.to_bytes(), direct.to_bytes());
    }

    #[test]
    fn bytes_that_are_not_an_op_are_refused() {
        assert!(EditOp::from_bytes(&[]).is_none());
        assert!(EditOp::from_bytes(&[200]).is_none(), "no such kind of op");
        for op in ops() {
            let bytes = op.to_bytes();
            assert!(EditOp::from_bytes(&bytes[..bytes.len() - 1]).is_none());
            let mut longer = bytes;
            longer.push(0);
            assert!(EditOp::from_bytes(&longer).is_none(), "bytes after the op");
        }
    }

    #[test]
    fn an_op_is_written_the_same_from_one_build_to_the_next() {
        let erase = EditOp::Erase {
            items: vec![CrdtId::new(2, 300), CrdtId::new(1, 5)],
        };
        assert_eq!(erase.to_bytes(), [3, 2, 2, 0xac, 0x02, 1, 5]);
        let stroke = &ops()[2];
        let bytes = stroke.to_bytes();
        assert_eq!(bytes.first(), Some(&1), "a stroke is the second kind");
        assert!(
            bytes.len() < 28 + 40,
            "{} bytes for 28 of points",
            bytes.len()
        );
    }
}
