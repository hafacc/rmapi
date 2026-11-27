//! how wide the tablet sets a template's text: reMarkable Sans's advances, kerning and ink
//!
//! The tablet places each glyph a whole 64th of a pixel along: its advance rounded down
//! and the kerning of the pair after it rounded to the nearest. Against the tablet's own
//! export of a template's text, this gives every glyph's place exactly.
//!
//! The width it gives the text is not where the last advance ends but the ink's: from the
//! left edge of the first glyph's ink to the right edge of the last's, rounded to a whole
//! pixel. A tab is set as a space.

mod widths;

/// the em the widths are given in
const EM: f64 = 1000.0;

/// the steps a glyph's place is rounded to, in a pixel
const STEPS: f64 = 64.0;

/// one face's widths
#[derive(Debug)]
pub(super) struct Face {
    /// the advance of the missing-glyph box, for a character the font lacks
    missing: u16,
    /// the left and right edges of the missing-glyph box's ink
    missing_ink: Ink,
    /// how many kerning classes a glyph on the right of a pair can be in
    right_classes: u8,
    /// each character, sorted: its codepoint, its advance, its kerning class on the left
    /// of a pair and on the right, and its ink
    glyphs: &'static [(u32, u16, u8, u8, Ink)],
    /// the kerning of each left class with each right class
    kerning: &'static [i8],
}

/// the left and right edges of a glyph's ink from its origin, or none for a glyph with none
type Ink = Option<(i16, i16)>;

/// a glyph to set: its advance, its kerning classes, or none for one the font lacks, and
/// its ink
type Glyph = (u16, Option<(u8, u8)>, Ink);

impl Face {
    fn glyph(&self, found: char) -> Glyph {
        // the tablet sets a tab as a space
        let code = if found == '\t' {
            u32::from(' ')
        } else {
            u32::from(found)
        };
        let missing = (self.missing, None, self.missing_ink);
        match self
            .glyphs
            .binary_search_by_key(&code, |(glyph, ..)| *glyph)
        {
            Ok(index) => self
                .glyphs
                .get(index)
                .map_or(missing, |(_, advance, left, right, ink)| {
                    (*advance, Some((*left, *right)), *ink)
                }),
            Err(_) => missing,
        }
    }

    fn kerning(&self, left: u8, right: u8) -> i8 {
        let index = usize::from(left)
            .saturating_mul(usize::from(self.right_classes))
            .saturating_add(usize::from(right));
        self.kerning.get(index).copied().unwrap_or_default()
    }
}

/// the width the tablet gives `text` at `font_size` pixels to the em, bold or not: its
/// ink's, in whole pixels
pub(super) fn text_width(text: &str, font_size: f64, bold: bool) -> f64 {
    let (_, ink) = set(text, font_size, bold);
    ink.map_or(0.0, |(left, right)| (right - left).round())
}

/// where the tablet's pen ends after setting `text` at `font_size` pixels to the em, bold
/// or not
#[cfg(test)]
pub(super) fn advance(text: &str, font_size: f64, bold: bool) -> f64 {
    let (pen, _) = set(text, font_size, bold);
    pen
}

/// where the pen ends after setting `text`, and the left and right edges of its ink, if
/// it has any, in pixels
fn set(text: &str, font_size: f64, bold: bool) -> (f64, Option<(f64, f64)>) {
    let face = if bold {
        &widths::BOLD
    } else {
        &widths::REGULAR
    };
    let scale = font_size * STEPS / EM;
    let mut steps = 0.0;
    let mut previous: Option<u8> = None;
    let mut ink: Option<(f64, f64)> = None;
    let mut chars = text.chars().peekable();
    while let Some(found) = chars.next() {
        let (advance, classes, first_ink) = face.glyph(found);
        let as_right = classes.map(|(_, right)| right);
        // the font sets "fi" and "fl" as one glyph as wide as the two
        let ligature = if found == 'f' {
            chars.next_if(|next| matches!(next, 'i' | 'l'))
        } else {
            None
        };
        let (glyph_advance, as_left, glyph_ink) = match ligature {
            Some(next) => {
                let (second, second_classes, second_ink) = face.glyph(next);
                let joined = match (first_ink, second_ink) {
                    (Some((left, _)), Some((_, right))) => {
                        Some((f64::from(left), f64::from(advance) + f64::from(right)))
                    }
                    (Some((left, right)), None) => Some((f64::from(left), f64::from(right))),
                    (None, Some((left, right))) => Some((
                        f64::from(advance) + f64::from(left),
                        f64::from(advance) + f64::from(right),
                    )),
                    (None, None) => None,
                };
                (
                    advance.saturating_add(second),
                    second_classes.map(|(left, _)| left),
                    joined,
                )
            }
            None => (
                advance,
                classes.map(|(left, _)| left),
                first_ink.map(|(left, right)| (f64::from(left), f64::from(right))),
            ),
        };
        if let (Some(left), Some(right)) = (previous, as_right) {
            steps += (f64::from(face.kerning(left, right)) * scale).round();
        }
        if let Some((left, right)) = glyph_ink {
            let (left, right) = (left.mul_add(scale, steps), right.mul_add(scale, steps));
            ink = Some(ink.map_or((left, right), |(start, end): (f64, f64)| {
                (start.min(left), end.max(right))
            }));
        }
        steps += (f64::from(glyph_advance) * scale).floor();
        previous = as_left;
    }
    (
        steps / STEPS,
        ink.map(|(left, right)| (left / STEPS, right / STEPS)),
    )
}
