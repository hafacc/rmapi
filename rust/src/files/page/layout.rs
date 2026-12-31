//! where the lines of the typed text are, which groups of ink are placed by
//!
//! Every number is in this file. They were measured from pages the tablet's desktop app exported,
//! `testdata/rm/anchors-*.rm`, except those a comment says were not.

use super::model::{PageModel, TextPiece};
use super::scene::offset_id;
use super::v6::{CrdtId, ParagraphStyle};

/// the space between the text box and its text, on every side
const MARGIN: f64 = 4.0;
/// the parts of a unit character widths are counted in
const PARTS: u64 = 64;
/// Unicode's line separator, which ends a line and not its paragraph
// not measured: another reader of the format breaks lines here
const LINE_SEPARATOR: char = '\u{2028}';
/// the width of a character no table has, in thousandths of the font size
// not measured: about the mean of the letters
const OTHER_WIDTH: u16 = 520;

/// the widths of body text
#[rustfmt::skip]
const BODY_WIDTHS: [u16; 95] = [
    236, 305, 348, 605, 645, 794, 671, 187, 327, 327, 431, 537, 211, 342, 211, 398,
    608, 420, 574, 570, 575, 573, 585, 503, 594, 585, 251, 259, 553, 562, 553, 493,
    849, 649, 654, 688, 692, 593, 573, 723, 724, 271, 492, 637, 530, 871, 738, 740,
    619, 740, 660, 640, 578, 717, 654, 985, 625, 592, 581, 355, 398, 355, 558, 483,
    258, 546, 592, 536, 592, 547, 343, 545, 581, 249, 249, 525, 269, 862, 583, 568,
    592, 592, 360, 499, 361, 580, 512, 765, 502, 512, 453, 397, 334, 397, 550,
];
/// the widths of a subheading, the style called bold
#[rustfmt::skip]
const SUBHEADING_WIDTHS: [u16; 95] = [
    228, 314, 374, 613, 658, 827, 689, 198, 343, 343, 437, 548, 228, 352, 228, 422,
    618, 434, 581, 578, 596, 582, 591, 518, 602, 591, 268, 278, 555, 575, 555, 501,
    847, 673, 663, 699, 705, 601, 580, 731, 729, 283, 512, 661, 538, 884, 744, 745,
    637, 745, 673, 652, 593, 717, 678, 1009, 645, 616, 590, 359, 422, 359, 567, 482,
    275, 558, 596, 545, 596, 557, 359, 555, 593, 261, 261, 549, 284, 884, 595, 575,
    596, 596, 383, 511, 381, 591, 539, 795, 522, 538, 464, 408, 344, 408, 554,
];
/// the widths of a heading, whose backtick is of another font
#[rustfmt::skip]
const HEADING_WIDTHS: [u16; 95] = [
    235, 305, 345, 589, 541, 733, 667, 192, 317, 317, 434, 540, 236, 338, 218, 358,
    574, 321, 512, 511, 555, 516, 553, 453, 552, 553, 258, 269, 550, 557, 550, 443,
    858, 671, 614, 672, 715, 572, 543, 711, 728, 268, 268, 675, 558, 901, 725, 772,
    585, 772, 656, 583, 639, 699, 671, 1000, 643, 602, 614, 340, 358, 340, 550, 483,
    503, 521, 606, 485, 605, 507, 337, 528, 584, 247, 247, 538, 247, 877, 584, 581,
    606, 592, 371, 456, 341, 567, 503, 748, 494, 501, 488, 372, 295, 372, 540,
];

/// how the lines of a paragraph are set, in page units
#[derive(Debug, Clone, Copy)]
struct Setting {
    /// the font size
    size: u16,
    /// the width of each printable ASCII character, in thousandths of the font size
    // pairs set closer or wider than their widths are left out, as only some were seen, so a full
    // line is taken to be about 5 wider than it is
    widths: &'static [u16; 95],
    /// from the top of a line to its baseline: 0.925 of the font size, rounded down to a 64th
    ascent: f64,
    /// from the top of a line to the top of the next one
    pitch: f64,
    /// the space above the paragraph, which the first one goes without
    gap: f64,
    /// from the text's left edge to the paragraph's
    // not measured: that it narrows the lines, as no indented paragraph measured wrapped
    indent: u16,
}

const BODY: Setting = Setting {
    size: 32,
    widths: &BODY_WIDTHS,
    ascent: 29.593_75,
    pitch: 45.546_875,
    gap: 24.0,
    indent: 0,
};
const LISTED: Setting = Setting { indent: 48, ..BODY };
const NESTED: Setting = Setting { indent: 96, ..BODY };
const SUBHEADING: Setting = Setting {
    size: 36,
    widths: &SUBHEADING_WIDTHS,
    ascent: 33.296_875,
    pitch: 43.0,
    gap: 40.0,
    indent: 0,
};
const HEADING: Setting = Setting {
    size: 64,
    widths: &HEADING_WIDTHS,
    ascent: 59.187_5,
    pitch: 76.0,
    gap: 88.0,
    indent: 0,
};
/// a heading with a character its font lacks, which another font's taller lines hold
const HEADING_IN_TWO_FONTS: Setting = Setting {
    ascent: 61.875,
    pitch: 79.0,
    ..HEADING
};

impl Setting {
    const fn of(style: Option<ParagraphStyle>) -> Self {
        match style {
            Some(ParagraphStyle::Heading) => HEADING,
            Some(ParagraphStyle::Bold) => SUBHEADING,
            Some(
                ParagraphStyle::Bullet | ParagraphStyle::Checkbox | ParagraphStyle::CheckboxChecked,
            ) => LISTED,
            Some(ParagraphStyle::Bullet2) => NESTED,
            _ => BODY,
        }
    }

    /// the width of `character`, in [`PARTS`]
    fn width(&self, character: char) -> u64 {
        let width = u32::from(character)
            .checked_sub(u32::from(' '))
            .and_then(|index| self.widths.get(usize::try_from(index).ok()?))
            .copied()
            .unwrap_or(OTHER_WIDTH);
        let scaled = u64::from(width)
            .saturating_mul(u64::from(self.size))
            .saturating_mul(PARTS);
        scaled.saturating_add(500) / 1000
    }
}

/// a coordinate, or 0 for one that is not finite or that no point could be at
#[expect(
    clippy::cast_possible_truncation,
    reason = "a coordinate past the largest an f32 holds becomes infinite, which is what is asked"
)]
pub(crate) const fn finite(coordinate: f64) -> f64 {
    if (coordinate as f32).is_finite() {
        coordinate
    } else {
        0.0
    }
}

/// a line of the typed text
#[derive(Debug, Clone, Copy)]
pub(crate) struct Line {
    /// the characters of the text before it
    pub(crate) start: u64,
    top: f64,
    setting: Setting,
}

impl Line {
    /// its baseline, down from the page's top
    pub(crate) fn baseline(&self) -> f64 {
        self.top + self.setting.ascent
    }

    fn bottom(&self) -> f64 {
        self.top + self.setting.pitch
    }
}

/// breaks a paragraph into lines, a character at a time
///
/// A line breaks after the last space before what does not fit, and spaces hang past its end.
// not measured: a word longer than a line breaks at the character that does not fit
struct Breaker {
    /// the most a line holds, or `None` if it holds any
    room: Option<u64>,
    /// the first character of the line
    start: u64,
    /// the first character after its last space
    word: u64,
    /// how wide the line is so far, and its characters from `word` on
    width: u64,
    word_width: u64,
}

impl Breaker {
    const fn new(start: u64, room: Option<u64>) -> Self {
        Self {
            room,
            start,
            word: start,
            width: 0,
            word_width: 0,
        }
    }

    /// take the character `index` in, calling `line` with the start of each line it begins
    fn take(&mut self, index: u64, is_space: bool, width: u64, mut line: impl FnMut(u64)) {
        let fits = |held: u64| {
            self.room
                .is_none_or(|room| held.saturating_add(width) <= room)
        };
        if is_space {
            self.word = index.saturating_add(1);
            self.width = self.width.saturating_add(width);
            self.word_width = 0;
            return;
        }
        if !fits(self.width) && self.word > self.start {
            self.start = self.word;
            self.width = self.word_width;
            line(self.start);
        }
        if !fits(self.width) && index > self.start {
            (self.start, self.word) = (index, index);
            (self.width, self.word_width) = (0, 0);
            line(index);
        }
        self.width = self.width.saturating_add(width);
        self.word_width = self.word_width.saturating_add(width);
    }
}

/// the room of a line in a box `width` wide, in [`PARTS`], or `None` if it holds any line
// a box whose width is not finite is taken not to wrap its text
#[expect(
    clippy::cast_possible_truncation,
    clippy::cast_sign_loss,
    clippy::cast_precision_loss,
    reason = "a width far below 2^52 parts, held to what a u64 holds"
)]
fn room(width: f32, indent: u16) -> Option<u64> {
    let inside = f64::from(width) - (MARGIN + MARGIN) - f64::from(indent);
    inside
        .is_finite()
        .then_some((inside * PARTS as f64).max(0.0) as u64)
}

/// a width in [`PARTS`] in page units
#[expect(
    clippy::cast_precision_loss,
    reason = "the width of a line, far below 2^52 parts"
)]
const fn to_units(width: u64) -> f64 {
    width as f64 / PARTS as f64
}

impl PageModel {
    /// the shown characters of the typed text, each with its id
    fn text_characters(&self) -> impl Iterator<Item = (char, CrdtId)> + Clone + '_ {
        self.text_pieces().flat_map(|piece| {
            let (first, chars) = match piece {
                TextPiece::Chars { first, chars } => (first, chars),
                TextPiece::Format(_) => (CrdtId::END, &[][..]),
            };
            (0u64..)
                .zip(chars)
                .map(move |(offset, character)| (*character, offset_id(first, offset)))
        })
    }

    /// call `each` with each line of the typed text from the top, one if the text is empty and
    /// none if the page has no text
    // not measured: that a text box with nothing in it places groups by the line it would start
    pub(crate) fn each_line(&self, mut each: impl FnMut(Line)) {
        let (Some(text), Some(meta)) = (self.text.as_ref(), self.text_meta()) else {
            return;
        };
        let mut characters = self.text_characters().zip(0u64..);
        let mut top = finite(meta.pos_y) + MARGIN;
        let mut paragraph = Some((CrdtId::END, 0));
        while let Some((style, first)) = paragraph.take() {
            let mut setting = Setting::of(text.styles.get(&style.key()).copied());
            if setting.size == HEADING.size
                && characters
                    .clone()
                    .map(|((character, _), _)| character)
                    .take_while(|character| *character != '\n')
                    .any(|character| character == '`')
            {
                setting = HEADING_IN_TWO_FONTS;
            }
            if first > 0 {
                top += setting.gap;
            }
            let mut start_line = |start: u64| {
                let line = Line {
                    start,
                    top,
                    setting,
                };
                top = line.bottom();
                each(line);
            };
            start_line(first);
            let mut breaker = Breaker::new(first, room(meta.width_write().value, setting.indent));
            for ((character, id), index) in characters.by_ref() {
                let next = index.saturating_add(1);
                match character {
                    '\n' => {
                        paragraph = Some((id, next));
                        break;
                    }
                    LINE_SEPARATOR => {
                        start_line(next);
                        breaker = Breaker::new(next, breaker.room);
                    }
                    _ => breaker.take(
                        index,
                        character == ' ',
                        setting.width(character),
                        &mut start_line,
                    ),
                }
            }
        }
    }

    /// the left edge of the place before each character of the typed text, whose lines are
    /// `lines`, and after the last
    pub(crate) fn left_edges(&self, lines: &[Line]) -> Vec<f64> {
        let left = self.text_meta().map_or(0.0, |meta| finite(meta.pos_x)) + MARGIN;
        let mut edges = Vec::new();
        let mut lines = lines.iter().peekable();
        let (mut width, mut setting) = (0u64, BODY);
        let ends = self.text_characters().map(|(character, _)| Some(character));
        for (index, character) in (0u64..).zip(ends.chain([None])) {
            if let Some(line) = lines.next_if(|line| line.start <= index) {
                (width, setting) = (0, line.setting);
            }
            edges.push(left + f64::from(setting.indent) + to_units(width));
            if let Some(character) = character {
                width = width.saturating_add(setting.width(character));
            }
        }
        edges
    }

    /// the bottom of the typed text, or `None` if the page has none
    // not measured: that the last line is as tall as one with another below it
    pub(crate) fn text_bottom(&self) -> Option<f64> {
        let mut bottom = None;
        self.each_line(|line| bottom = Some(line.bottom()));
        bottom
    }
}
