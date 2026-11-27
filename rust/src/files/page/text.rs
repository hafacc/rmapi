//! the typed text of a [`Page`]

use super::codes::{DeviceModel, InlineFormat, UnknownCode};
use super::editable::Page;
use super::error::TextError;
use super::model::order::offset_id;
use super::model::{PageModel, TextPiece, TextState};
use super::v6::{CrdtId, ParagraphStyle};
use std::fmt::{self, Display, Formatter, Write as _};
use std::iter;
use std::ops::Range;

/// the place and width of a page's typed text box
#[derive(Debug, Clone, Copy, PartialEq)]
#[non_exhaustive]
pub struct TextBox {
    /// the left edge
    pub x: f64,
    /// the top edge
    pub y: f64,
    /// the width
    pub width: f32,
}

/// the gap a tablet leaves above typed text, and on each side of it at the widest setting
const TEXT_MARGIN: u32 = 234;

/// the left edge of a text box `width` wide, which a tablet centers on the page
pub(crate) fn centered_x(width: f32) -> f64 {
    -f64::from(width) / 2.0
}

impl TextBox {
    /// the box a tablet gives the text typed at `setting` on a page `page_width` wide
    pub(crate) fn of_tablet(page_width: u32, setting: TextWidth) -> Self {
        let width = setting.width_on(page_width);
        Self {
            x: centered_x(width),
            y: f64::from(TEXT_MARGIN),
            width,
        }
    }
}

/// the width setting of a page's typed text, as the byte a tablet writes for it
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
#[non_exhaustive]
pub enum TextWidth {
    /// the narrow column
    Narrow,
    /// the medium column
    Medium,
    /// the widest column
    Wide,
    /// a code this crate does not know, which only a width made from a code gives, and which
    /// lays the text out as [`Wide`](Self::Wide) does
    Other(UnknownCode<u8>),
}

impl TextWidth {
    /// the setting for `code`
    #[must_use]
    pub const fn from_code(code: u8) -> Self {
        match code {
            0 => Self::Narrow,
            1 => Self::Medium,
            2 => Self::Wide,
            other => Self::Other(UnknownCode(other)),
        }
    }

    /// the byte stored in the file
    #[must_use]
    pub const fn code(self) -> u8 {
        match self {
            Self::Narrow => 0,
            Self::Medium => 1,
            Self::Wide => 2,
            Self::Other(other) => other.get(),
        }
    }

    /// the width of the text at this setting on a page `page_width` wide
    #[expect(
        clippy::cast_possible_truncation,
        reason = "a page width less the margins, which an f32 holds exactly"
    )]
    pub(crate) fn width_on(self, page_width: u32) -> f32 {
        // 740, 936 and 1152 are read from Paper Pro pages, 1620 wide, and 936 from pages 1404 wide
        // the other widths are unconfirmed against the tablet, see docs/crdt.md §9
        let wide = page_width.saturating_sub(TEXT_MARGIN.saturating_mul(2));
        let width = match self {
            Self::Narrow => wide.min(740),
            Self::Medium => wide.min(936),
            Self::Wide | Self::Other(_) => wide,
        };
        f64::from(width) as f32
    }
}

impl From<u8> for TextWidth {
    fn from(code: u8) -> Self {
        Self::from_code(code)
    }
}

impl From<TextWidth> for u8 {
    fn from(value: TextWidth) -> Self {
        value.code()
    }
}

/// a format a run of typed text is in
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
#[non_exhaustive]
pub enum TextFormat {
    /// bold
    Bold,
    /// italic
    Italic,
}

impl TextFormat {
    /// the codes that start and end the format
    #[must_use]
    pub const fn codes(self) -> (InlineFormat, InlineFormat) {
        match self {
            Self::Bold => (InlineFormat::BoldOn, InlineFormat::BoldOff),
            Self::Italic => (InlineFormat::ItalicOn, InlineFormat::ItalicOff),
        }
    }
}

/// a place in a page's typed text, which only a [`Text`] gives, so it is never a byte or
/// `char` count
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub struct TextOffset(usize);

impl TextOffset {
    /// the start of the text
    pub const START: Self = Self(0);

    /// the offset `units` UTF-16 code units into the text
    pub(crate) const fn from_units(units: usize) -> Self {
        Self(units)
    }

    /// the offset as UTF-16 code units into the text
    pub(crate) const fn units(self) -> usize {
        self.0
    }

    /// the offset a number from [`to_raw`](Self::to_raw) stands for
    #[cfg(feature = "bindings")]
    #[must_use]
    pub const fn from_raw(units: usize) -> Self {
        Self(units)
    }

    /// the offset as UTF-16 code units, for a binding to pass through
    #[cfg(feature = "bindings")]
    #[must_use]
    pub const fn to_raw(self) -> usize {
        self.0
    }
}

/// the code units of a range of offsets
const fn units(range: Range<TextOffset>) -> Range<usize> {
    range.start.0..range.end.0
}

/// a page's typed text
#[derive(Debug, Clone, Copy)]
pub struct Text<'page> {
    page: &'page Page,
}

impl<'page> Text<'page> {
    pub(crate) const fn new(page: &'page Page) -> Self {
        Text { page }
    }

    fn state(self) -> Option<(&'page PageModel, &'page TextState)> {
        let model = self.page.model()?;
        Some((model, model.text.as_ref()?))
    }

    fn pieces(self) -> impl Iterator<Item = TextPiece<'page>> {
        self.page
            .model()
            .into_iter()
            .flat_map(PageModel::text_pieces)
    }

    /// the low-level id that names the text in every copy of the page
    #[cfg(test)]
    pub(crate) fn id(self) -> CrdtId {
        self.state()
            .and_then(|(model, _)| model.text_meta())
            .map_or(CrdtId::END, |meta| meta.block_id)
    }

    /// whether the text has no characters
    #[must_use]
    pub fn is_empty(&self) -> bool {
        self.end() == TextOffset::START
    }

    /// the offset after the last character
    #[must_use]
    pub fn end(&self) -> TextOffset {
        TextOffset(self.state().map_or(0, |(_, text)| {
            usize::try_from(text.order.total().utf16).unwrap_or(usize::MAX)
        }))
    }

    /// the offset of the character that starts `byte` bytes into the text as a `String`, or
    /// `None` if no character starts there and it is not the end
    #[must_use]
    pub fn offset_of_byte(&self, byte: usize) -> Option<TextOffset> {
        let (mut bytes, mut units) = (0usize, 0usize);
        for one in self.chars() {
            if bytes >= byte {
                break;
            }
            bytes = bytes.saturating_add(one.len_utf8());
            units = units.saturating_add(one.len_utf16());
        }
        (bytes == byte).then_some(TextOffset(units))
    }

    /// the offset of the character at `index` of [`chars`](Self::chars), or of the end if
    /// `index` is the count, or `None` past it
    #[must_use]
    pub fn offset_of_char(&self, index: usize) -> Option<TextOffset> {
        let mut chars = self.chars();
        let mut units = 0usize;
        for _ in 0..index {
            units = units.saturating_add(chars.next()?.len_utf16());
        }
        Some(TextOffset(units))
    }

    /// the characters, in order
    pub fn chars(&self) -> impl Iterator<Item = char> + use<'page> {
        self.pieces()
            .flat_map(|piece| match piece {
                TextPiece::Chars { chars, .. } => chars,
                TextPiece::Format(_) => &[],
            })
            .copied()
    }

    /// the box the text is laid out in
    #[must_use]
    pub fn text_box(&self) -> TextBox {
        self.state()
            .and_then(|(model, _)| model.text_meta())
            .map_or(
                TextBox {
                    x: 0.0,
                    y: 0.0,
                    width: 0.0,
                },
                |meta| TextBox {
                    x: meta.pos_x,
                    y: meta.pos_y,
                    width: meta.width_write().value,
                },
            )
    }

    /// the width setting, if the page records one
    #[must_use]
    pub fn width_setting(&self) -> Option<TextWidth> {
        let (model, _) = self.state()?;
        Some(TextWidth::from_code(
            model.scene_registers().text_width_setting?.value,
        ))
    }

    /// the inline formats in order, each with its offset
    pub fn formats(&self) -> impl Iterator<Item = (TextOffset, InlineFormat)> + use<'page> {
        self.pieces()
            .scan(0usize, |offset, piece| {
                Some(match piece {
                    TextPiece::Chars { chars, .. } => {
                        let units: usize = chars.iter().map(|one| one.len_utf16()).sum();
                        *offset = offset.saturating_add(units);
                        None
                    }
                    TextPiece::Format(code) => {
                        Some((TextOffset(*offset), InlineFormat::from_code(code)))
                    }
                })
            })
            .flatten()
    }

    /// each paragraph's start and style in order, `None` for a paragraph with none set
    pub fn paragraph_styles(
        &self,
    ) -> impl Iterator<Item = (TextOffset, Option<ParagraphStyle>)> + use<'page> {
        let styles = self.state().map(|(_, text)| &text.styles);
        let style_of = move |start: CrdtId| {
            let styles = styles?;
            styles.get(&start.key()).copied()
        };
        let later = self
            .pieces()
            .scan(0usize, |offset, piece| {
                let (first, chars) = match piece {
                    TextPiece::Chars { first, chars } => (first, chars),
                    TextPiece::Format(_) => (CrdtId::END, [].as_slice()),
                };
                let start = *offset;
                let units: usize = chars.iter().map(|one| one.len_utf16()).sum();
                *offset = offset.saturating_add(units);
                Some((start, first, chars))
            })
            .flat_map(move |(start, first, chars)| {
                (0u64..)
                    .zip(chars)
                    .scan(start, |after, (index, one)| {
                        *after = after.saturating_add(one.len_utf16());
                        Some((index, *one, *after))
                    })
                    .filter(|(_, one, _)| *one == '\n')
                    .map(move |(index, _, after)| {
                        (TextOffset(after), style_of(offset_id(first, index)))
                    })
            });
        iter::once((TextOffset::START, style_of(CrdtId::END))).chain(later)
    }
}

impl Display for Text<'_> {
    fn fmt(&self, formatter: &mut Formatter<'_>) -> fmt::Result {
        self.chars().try_for_each(|one| formatter.write_char(one))
    }
}

/// a page's typed text to edit, or the place to create it on a page without any
#[derive(Debug)]
pub enum TextEntry<'page> {
    /// the page's typed text
    Occupied(TextMut<'page>),
    /// the place for typed text on a page without any
    Vacant(VacantText<'page>),
}

impl<'page> TextEntry<'page> {
    /// the text to edit, created as by [`VacantText::create`] on a page without any
    ///
    /// # Errors
    /// As for [`VacantText::create`], if the text has to be added.
    pub fn or_create(self, model: DeviceModel) -> Result<TextMut<'page>, TextError> {
        match self {
            Self::Occupied(text) => Ok(text),
            Self::Vacant(vacant) => vacant.create(model),
        }
    }
}

/// the place for typed text on a page without any
#[derive(Debug)]
pub struct VacantText<'page> {
    page: &'page mut Page,
}

impl<'page> VacantText<'page> {
    pub(crate) const fn new(page: &'page mut Page) -> Self {
        VacantText { page }
    }

    /// add empty typed text, in the box a tablet of `model` gives it
    ///
    /// # Errors
    /// [`TextError::TooLarge`] on a page that holds as many blocks as a page may,
    /// [`TextError::CountersUsedUp`] on a page with no id left, and [`TextError::Damaged`] on
    /// a damaged page.
    pub fn create(self, model: DeviceModel) -> Result<TextMut<'page>, TextError> {
        let op = self.page.create_text(model)?;
        self.page.made(op);
        Ok(TextMut::new(self.page))
    }
}

/// a page's typed text, to edit
///
/// # Errors
/// Every edit fails with [`TextError::CountersUsedUp`] on a page with no id left, and with
/// [`TextError::Damaged`] on a damaged page. An edit that inserts fails with
/// [`TextError::TooLarge`] if the page would hold more than a page may. An offset or range
/// fails with [`TextError::BadTextRange`] if it is backward or past the end, and with
/// [`TextError::NotOnCharBoundary`] if it splits a character, as an offset kept from before
/// an edit may.
#[derive(Debug)]
pub struct TextMut<'page> {
    page: &'page mut Page,
}

impl<'page> TextMut<'page> {
    pub(crate) const fn new(page: &'page mut Page) -> Self {
        TextMut { page }
    }

    /// the text, to read
    #[must_use]
    #[expect(
        clippy::missing_const_for_fn,
        reason = "const would promise that the handle stays a plain borrow of its page"
    )]
    pub fn text(&self) -> Text<'_> {
        Text::new(self.page)
    }

    /// insert `text` at `offset`, after an inline format there
    ///
    /// # Errors
    /// As for [`TextMut`].
    pub fn insert(&mut self, offset: TextOffset, text: &str) -> Result<(), TextError> {
        self.replace(offset..offset, text)
    }

    /// erase the characters in `range`
    ///
    /// # Errors
    /// As for [`TextMut`].
    pub fn erase(&mut self, range: Range<TextOffset>) -> Result<(), TextError> {
        self.replace(range, "")
    }

    /// replace the characters in `range` with `text`
    ///
    /// # Errors
    /// As for [`TextMut`].
    pub fn replace(&mut self, range: Range<TextOffset>, text: &str) -> Result<(), TextError> {
        let op = self.page.replace_text(units(range), text)?;
        self.page.made(op);
        Ok(())
    }

    /// insert `text` at `offset` in `format`, as a tablet writes a word typed in it
    ///
    /// # Errors
    /// As for [`TextMut`].
    pub fn insert_formatted(
        &mut self,
        offset: TextOffset,
        text: &str,
        format: TextFormat,
    ) -> Result<(), TextError> {
        let (on, off) = format.codes();
        self.page
            .insert_formatted(offset.0, text, (on.code(), off.code()))?;
        Ok(())
    }

    /// insert one inline format code before the character at `offset`, after another there
    ///
    /// # Errors
    /// As for [`TextMut`].
    pub fn insert_format(
        &mut self,
        offset: TextOffset,
        format: InlineFormat,
    ) -> Result<(), TextError> {
        let op = self.page.insert_format(offset.0, format.code())?;
        self.page.made(op);
        Ok(())
    }

    /// set the width setting, and the box to the width a tablet gives it
    ///
    /// # Errors
    /// As for [`TextMut`].
    pub fn set_width(&mut self, setting: TextWidth) -> Result<(), TextError> {
        let op = self.page.set_text_width(setting)?;
        self.page.made(op);
        Ok(())
    }

    /// set the style of the paragraph holding `at`
    ///
    /// # Errors
    /// As for [`TextMut`].
    pub fn set_paragraph_style(
        &mut self,
        at: TextOffset,
        style: ParagraphStyle,
    ) -> Result<(), TextError> {
        let op = self.page.set_paragraph_style(at.0, style)?;
        self.page.made(op);
        Ok(())
    }
}
