//! encoders checked against decoders, and decoders against bytes that are not a buffer

use crate::files::page::{
    At, Color, DeviceModel, EncodedStroke, Highlight, InlineFormat, InstallId, Layer, LayerId,
    Page, PageChange, PageChanges, PageMut, PageVersion, ParagraphStyle, Pen, PointBytes,
    PointEncoding, Rectangle, Shown, Slot, TextOffset,
};
use crate::files::{FileName, FileRole, Metadata};
use crate::library::{LibraryVersion, Top};
use crate::test_support::{fixture, write_fixture};
use crate::views::items::Listed;
use crate::views::library::{Place, Shown as ShownItem, ShownFile};
use crate::views::page::{StepView, TextView};
use crate::views::strokes::{POINT_FIELDS, StrokeSpec};
use crate::views::{items, library, page, strokes};
use crate::{BodyKind, DocumentKind, FileHash, ItemId, ItemKind, PageId, Parent};
use proptest::collection::vec;
use proptest::option;
use proptest::prelude::*;
use serde_json::{Map, Value, json};
use std::fmt::Write as _;

const INSTALL: &str = "0f1e2d3c-4b5a-4968-8778-695a4b3c2d1e";
const TABLET: DeviceModel = DeviceModel::Rm110;

/// the page to edit as the tests' install
fn edit(page: &mut Page) -> PageMut<'_> {
    page.edit_as(InstallId::parse(INSTALL).unwrap()).unwrap()
}

fn item_id(bytes: [u8; 16]) -> ItemId {
    let hex = bytes.iter().fold(String::new(), |mut hex, byte| {
        write!(hex, "{byte:02x}").unwrap();
        hex
    });
    ItemId::parse(&format!(
        "{}-{}-{}-{}-{}",
        &hex[..8],
        &hex[8..12],
        &hex[12..16],
        &hex[16..20],
        &hex[20..]
    ))
    .unwrap()
}

fn any_item_id() -> impl Strategy<Value = ItemId> {
    any::<[u8; 16]>().prop_map(item_id)
}

fn any_hash() -> impl Strategy<Value = FileHash> {
    any::<[u8; 8]>().prop_map(|seed| FileHash::of(&seed))
}

fn any_text() -> impl Strategy<Value = String> {
    "[a-zA-Z0-9 /.ü📓\\n]{0,12}"
}

/// one stroke to draw
#[derive(Debug, Clone)]
struct Drawn {
    pen: u32,
    color: u32,
    color_rgba: Option<u32>,
    thickness_scale: f64,
    starting_length: f32,
    packed: bool,
    points: Vec<[f32; POINT_FIELDS]>,
}

fn any_drawn() -> impl Strategy<Value = Drawn> {
    (
        (0u32..40, 0u32..12, option::of(any::<u32>())),
        (-4.0f64..4.0, 0.0f32..10.0, any::<bool>()),
        vec(
            (
                -2000.0f32..2000.0,
                -2000.0f32..2000.0,
                -10.0f32..70_000.0,
                -10.0f32..70_000.0,
                -10.0f32..300.0,
                -10.0f32..300.0,
            ),
            0..6,
        ),
    )
        .prop_map(
            |((pen, color, color_rgba), (thickness_scale, starting_length, packed), points)| {
                Drawn {
                    pen,
                    color,
                    color_rgba,
                    thickness_scale,
                    starting_length,
                    packed,
                    points: points.into_iter().map(<[_; 6]>::from).collect(),
                }
            },
        )
}

impl Drawn {
    fn spec(&self) -> StrokeSpec<'_> {
        StrokeSpec {
            pen: Pen::from_code(self.pen),
            color: Color::from_code(self.color),
            color_rgba: self.color_rgba,
            thickness_scale: self.thickness_scale,
            starting_length: self.starting_length,
            encoding: if self.packed {
                PointEncoding::Packed
            } else {
                PointEncoding::Float
            },
            points: &self.points,
        }
    }
}

/// one edit to a page, its targets picked from what the page holds by number
#[derive(Debug, Clone)]
enum Op {
    Layer(String),
    Strokes(usize, usize, Vec<Drawn>),
    Highlight(usize, Option<u32>, String, Vec<(f64, f64, f64, f64)>),
    Erase(usize),
    Rename(usize, String),
    Show(usize, bool),
    Select(usize),
    Text,
    Type(usize, usize, String),
    Format(usize, u32),
    Style(usize, u8),
    /// read what changed since this many versions back, or everything for `None`
    Read(Option<u64>),
}

fn any_op() -> impl Strategy<Value = Op> {
    prop_oneof![
        1 => any_text().prop_map(Op::Layer),
        6 => (any::<usize>(), any::<usize>(), vec(any_drawn(), 1..4))
            .prop_map(|(layer, at, drawn)| Op::Strokes(layer, at, drawn)),
        2 => (
            any::<usize>(),
            option::of(any::<u32>()),
            any_text(),
            vec((0.0..9.0, 0.0..9.0, 0.0..9.0, 0.0..9.0), 0..3)
        )
            .prop_map(|(layer, start, text, rectangles)| Op::Highlight(
                layer, start, text, rectangles
            )),
        3 => any::<usize>().prop_map(Op::Erase),
        1 => (any::<usize>(), any_text()).prop_map(|(layer, name)| Op::Rename(layer, name)),
        1 => (any::<usize>(), any::<bool>()).prop_map(|(layer, shown)| Op::Show(layer, shown)),
        1 => any::<usize>().prop_map(Op::Select),
        1 => Just(Op::Text),
        4 => (any::<usize>(), any::<usize>(), any_text())
            .prop_map(|(start, len, text)| Op::Type(start, len, text)),
        1 => (any::<usize>(), 1u32..4).prop_map(|(offset, code)| Op::Format(offset, code)),
        1 => (any::<usize>(), 0u8..9).prop_map(|(paragraph, code)| Op::Style(paragraph, code)),
        5 => option::of(0u64..8).prop_map(Op::Read),
    ]
}

/// the place in the page's layers that `number` picks
fn pick_layer(page: &Page, number: usize) -> Option<LayerId> {
    let index = number.checked_rem(page.layers().count())?;
    nth_layer(page, index)
}

/// the id of the layer at `index` of the page's layers
fn nth_layer(page: &Page, index: usize) -> Option<LayerId> {
    page.layers().nth(index).map(|layer| layer.id())
}

/// the handles of the strokes and highlights of a layer
fn drawn_on(layer: Layer<'_>) -> Vec<Slot> {
    let strokes = layer.strokes().map(|stroke| stroke.slot());
    strokes
        .chain(layer.highlights().map(|highlight| highlight.slot()))
        .collect()
}

fn pick<T: Copy>(from: &[T], number: usize) -> Option<T> {
    from.get(number.checked_rem(from.len())?).copied()
}

/// the code units of the page's typed text, if it has any
fn text_length(page: &Page) -> Option<usize> {
    page.text().map(|text| text.end().to_raw())
}

/// a change as the decoder reads its step
fn step_of(change: &PageChange) -> StepView {
    match change.clone() {
        PageChange::NodeAdd {
            parent,
            index,
            node,
        } => StepView::NodeAdd {
            parent,
            index,
            node,
        },
        PageChange::NodeSet {
            node,
            label,
            visible,
        } => StepView::NodeSet {
            node,
            label,
            visible,
        },
        PageChange::StrokeAdd { node, index, slot } => StepView::StrokeAdd { node, index, slot },
        PageChange::HighlightAdd { node, index, slot } => {
            StepView::HighlightAdd { node, index, slot }
        }
        PageChange::TextItemAdd { node, index, slot } => {
            StepView::TextItemAdd { node, index, slot }
        }
        PageChange::ItemRemove { node, index } => StepView::ItemRemove { node, index },
        PageChange::NodeReset { node, items } => StepView::NodeReset { node, items },
        PageChange::TextSplice {
            start,
            removed,
            inserted,
            formats,
        } => StepView::TextSplice {
            start,
            removed,
            inserted,
            formats,
        },
        PageChange::TextReset { text } => StepView::TextReset {
            text: text.map(|text| TextView {
                text: text.text,
                formats: text.formats,
                styles: text.styles,
                x: text.x,
                y: text.y,
                width: text.width,
            }),
        },
        PageChange::ParagraphStyle { paragraph, style } => {
            StepView::ParagraphStyle { paragraph, style }
        }
        PageChange::SceneInfo {
            current_layer,
            background_visible,
            root_document_visible,
            paper_size,
        } => StepView::SceneInfo {
            current_layer,
            background_visible,
            root_document_visible,
            paper_size,
        },
    }
}

/// check that the buffer for `since` matches the page
fn check_read(page: &Page, since: Option<PageVersion>) {
    let bytes = page::encode(page, since);
    let read = page::decode(&bytes).unwrap();
    let (reset, expected): (bool, Vec<PageChange>) =
        match page.changes_since(since.unwrap_or_default()) {
            PageChanges::Delta(changes) => (false, changes.cloned().collect()),
            PageChanges::Reset(changes) => (true, changes),
        };
    assert_eq!(read.version, page.version());
    assert_eq!(read.reset, reset);
    assert_eq!(
        read.steps,
        expected
            .iter()
            .map(|change| Some(step_of(change)))
            .collect::<Vec<_>>()
    );
    for view in &read.strokes {
        match (&view.stroke, page.stroke(view.slot)) {
            (None, None) => {}
            (Some(read), Some(placed)) => {
                let held = placed.stroke();
                assert_eq!(read.id, placed.id());
                assert_eq!(read.pen, held.pen);
                assert_eq!(read.color, held.color);
                assert_eq!(read.color_rgba, held.color_rgba);
                assert_eq!(
                    read.thickness_scale.to_bits(),
                    held.thickness_scale.to_bits()
                );
                assert_eq!(
                    read.starting_length.to_bits(),
                    held.starting_length.to_bits()
                );
                assert_eq!(read.encoding, Some(held.points.encoding()));
                let mut points = Vec::new();
                held.points.write_to(&mut points);
                assert_eq!(read.points, points);
                assert_eq!(read.bounds, placed.bounds());
            }
            (read, held) => panic!("slot {:?}: read {read:?}, held {held:?}", view.slot),
        }
    }
    for view in &read.highlights {
        let held = page
            .highlight(view.slot)
            .map(|placed| (placed.id(), placed.to_highlight()));
        assert_eq!(view.highlight, held);
    }
}

/// check that a stroke drawn from a buffer holds the points it was given
#[expect(
    clippy::cast_possible_truncation,
    clippy::cast_sign_loss,
    reason = "a packed point stores integers, and the check casts as the encoder does"
)]
fn check_points(drawn: &Drawn, stored: PointBytes<'_>) {
    let float = |bytes: &[u8], at: usize| {
        f32::from_le_bytes(bytes[at..at + 4].try_into().unwrap()).to_bits()
    };
    let size = stored.encoding().point_size();
    let points = stored.stored().chunks_exact(size);
    assert_eq!(points.len(), drawn.points.len());
    for (bytes, [x, y, speed, width, direction, pressure]) in points.zip(&drawn.points) {
        match stored.encoding() {
            PointEncoding::Packed => {
                assert!(drawn.packed);
                assert_eq!(bytes.len(), 14);
                assert_eq!(
                    (float(bytes, 0), float(bytes, 4)),
                    (x.to_bits(), y.to_bits())
                );
                assert_eq!(bytes[8..10], (*speed as u16).to_le_bytes());
                assert_eq!(bytes[10..12], (*width as u16).to_le_bytes());
                assert_eq!(bytes[12..], [*direction as u8, *pressure as u8]);
            }
            PointEncoding::Float => {
                assert!(!drawn.packed);
                assert_eq!(
                    [0, 4, 8, 16, 12, 20].map(|at| float(bytes, at)),
                    [*x, *y, *speed, *width, *direction, *pressure].map(f32::to_bits)
                );
            }
        }
    }
}

/// draw strokes through a buffer and check what the page stored
fn draw(page: &mut Page, layer: usize, at: usize, drawn: &[Drawn]) {
    let Some(layer) = pick_layer(page, layer) else {
        return;
    };
    let held = page.layers().find(|held| held.id() == layer);
    let slots: Vec<Slot> = held.map_or_default(drawn_on);
    let mut at = match at % 3 {
        0 => At::Start,
        1 => At::End,
        _ => pick(&slots, at).map_or(At::End, At::After),
    };
    let specs: Vec<_> = drawn.iter().map(Drawn::spec).collect();
    let read = strokes::decode(&strokes::encode(&specs)).unwrap();
    assert_eq!(read.len(), drawn.len());
    let mut made = Vec::new();
    let mut editing = edit(page);
    let mut layer = editing.layer(layer).unwrap();
    for stroke in &read {
        let slot = layer.add_stroke(at, &stroke.as_stroke()).unwrap();
        at = At::After(slot);
        made.push(slot);
    }
    for (slot, drawn) in made.into_iter().zip(drawn) {
        check_points(drawn, page.stroke(slot).unwrap().stroke().points);
    }
}

#[expect(
    clippy::too_many_lines,
    reason = "one arm for each kind of edit, which read best side by side"
)]
fn apply(page: &mut Page, op: &Op) {
    match op {
        Op::Layer(label) => {
            edit(page).add_layer(label.as_str()).unwrap();
        }
        Op::Strokes(layer, at, drawn) => draw(page, *layer, *at, drawn),
        Op::Highlight(layer, start, text, rectangles) => {
            let Some(layer) = pick_layer(page, *layer) else {
                return;
            };
            let mut highlight = Highlight::new(
                Color::from_code(start.unwrap_or(3) % 9),
                text.clone(),
                rectangles
                    .iter()
                    .map(|(x, y, width, height)| Rectangle {
                        x: *x,
                        y: *y,
                        width: *width,
                        height: *height,
                    })
                    .collect(),
            );
            highlight.start = *start;
            highlight.length = start.map(|start| start % 7);
            highlight.color_rgba = start.filter(|start| start % 2 == 0);
            edit(page)
                .layer(layer)
                .unwrap()
                .add_highlight(At::End, highlight)
                .unwrap();
        }
        Op::Erase(number) => {
            let slots: Vec<(LayerId, Slot)> = page
                .layers()
                .flat_map(|layer| {
                    let id = layer.id();
                    drawn_on(layer).into_iter().map(move |slot| (id, slot))
                })
                .collect();
            if let Some((layer, slot)) = pick(&slots, *number) {
                edit(page).layer(layer).unwrap().erase([slot]).unwrap();
            }
        }
        Op::Rename(layer, name) => {
            if let Some(layer) = pick_layer(page, *layer) {
                edit(page)
                    .layer(layer)
                    .unwrap()
                    .rename(name.as_str())
                    .unwrap();
            }
        }
        Op::Show(layer, shown) => {
            if let Some(layer) = pick_layer(page, *layer) {
                edit(page)
                    .layer(layer)
                    .unwrap()
                    .set_visible(*shown)
                    .unwrap();
            }
        }
        Op::Select(layer) => {
            if let Some(layer) = pick_layer(page, *layer) {
                edit(page).layer(layer).unwrap().make_current().unwrap();
            }
        }
        Op::Text => {
            edit(page).text().or_create(TABLET).unwrap();
        }
        Op::Type(start, len, text) => {
            if let Some(total) = text_length(page) {
                let start = start % (total + 1);
                let end = (start + len % 4).min(total);
                // an offset inside a surrogate pair is refused, and changes nothing
                let _ = edit(page)
                    .text()
                    .or_create(TABLET)
                    .unwrap()
                    .replace(TextOffset::from_raw(start)..TextOffset::from_raw(end), text);
            }
        }
        Op::Format(offset, code) => {
            if let Some(total) = text_length(page) {
                let _ = edit(page).text().or_create(TABLET).unwrap().insert_format(
                    TextOffset::from_raw(offset % (total + 1)),
                    InlineFormat::from_code(*code),
                );
            }
        }
        Op::Style(paragraph, code) => {
            let starts: Vec<TextOffset> = page
                .text()
                .map_or_default(|text| text.paragraph_styles().map(|(start, _)| start).collect());
            if let Some(start) = pick(&starts, *paragraph) {
                let style = ParagraphStyle::from_code(*code);
                let _ = edit(page)
                    .text()
                    .or_create(TABLET)
                    .unwrap()
                    .set_paragraph_style(start, style);
            }
        }
        Op::Read(back) => {
            let (stamp, version) = page.version().to_raw();
            check_read(
                page,
                back.map(|back| PageVersion::from_raw((stamp, version.saturating_sub(back)))),
            );
        }
    }
}

proptest! {
    #![proptest_config(crate::proptest_config(192))]

    #[test]
    fn a_page_reads_back_what_it_shows(ops in vec(any_op(), 1..60)) {
        let mut page = Page::blank(TABLET);
        edit(&mut page).add_layer("Layer 1").unwrap();
        for op in &ops {
            apply(&mut page, op);
        }
        let (stamp, version) = page.version().to_raw();
        check_read(&page, None);
        check_read(&page, Some(PageVersion::from_raw((stamp, 0))));
        check_read(&page, Some(page.version()));
        check_read(&page, Some(PageVersion::from_raw((stamp, version + 1))));
        check_read(&page, Some(PageVersion::from_raw((stamp + 1, version))));
    }

    #[test]
    fn a_page_buffer_cut_or_changed_is_refused_or_read(
        ops in vec(any_op(), 1..20),
        cut in any::<usize>(),
        changes in vec((any::<usize>(), any::<u8>()), 0..4),
    ) {
        let mut page = Page::blank(TABLET);
        edit(&mut page).add_layer("Layer 1").unwrap();
        for op in &ops {
            apply(&mut page, op);
        }
        let whole = page::encode(&page, None);
        let mut bytes = whole.clone();
        for (at, value) in changes {
            let at = at % bytes.len();
            bytes[at] = value;
        }
        let _ = page::decode(&bytes);
        let cut = cut % whole.len();
        prop_assert!(page::decode(&whole[..cut]).is_err(), "a cut buffer was read");
    }

    #[test]
    fn bytes_that_are_no_buffer_are_refused(mut bytes in vec(any::<u8>(), 0..400), kind in 1u8..5) {
        prop_assume!(!bytes.starts_with(&crate::views::MAGIC));
        prop_assert!(page::decode(&bytes).is_err());
        prop_assert!(strokes::decode(&bytes).is_err());
        prop_assert!(library::decode(&bytes).is_err());
        prop_assert!(items::decode(&bytes).is_err());
        // past the preamble, so the tables are what is read: the kind named may be read
        // or refused, and each other kind refuses it by its kind
        if bytes.len() >= 8 {
            let length = u32::try_from(bytes.len()).unwrap().to_le_bytes();
            bytes[..4].copy_from_slice(&[b'R', b'M', kind, crate::views::FORMAT_VERSION]);
            bytes[4..8].copy_from_slice(&length);
            let read = [
                (crate::views::Kind::Page, page::decode(&bytes).err()),
                (crate::views::Kind::Strokes, strokes::decode(&bytes).err()),
                (crate::views::Kind::Library, library::decode(&bytes).err()),
                (crate::views::Kind::Items, items::decode(&bytes).err()),
            ];
            for (decoder, refusal) in read {
                if decoder.code() != kind {
                    prop_assert_eq!(refusal, Some(crate::views::read::Malformed::NotThisKind));
                }
            }
        }
    }

    #[test]
    fn strokes_cut_short_are_refused(drawn in vec(any_drawn(), 1..4), cut in 1usize..40) {
        let specs: Vec<_> = drawn.iter().map(Drawn::spec).collect();
        let mut bytes = strokes::encode(&specs);
        let whole = bytes.len();
        bytes.truncate(whole.saturating_sub(cut));
        prop_assert!(strokes::decode(&bytes).is_err());
        // the right length declared, so it is the points that fall short
        let length = u32::try_from(bytes.len()).unwrap().to_le_bytes();
        bytes[4..8].copy_from_slice(&length);
        prop_assert!(strokes::decode(&bytes).is_err());
    }
}

/// a file name of each shape in turn, picked by the length of `text`
fn any_file_name(id: ItemId, text: &str, hash: FileHash) -> FileName {
    let page = PageId::from_bytes(hash.as_bytes()[..16].try_into().unwrap());
    let roles = [
        ".content",
        ".metadata",
        ".pagedata",
        ".pdf",
        ".epub",
        ".template",
    ];
    match text.len() % 4 {
        0 => FileName::parse(id, &format!("{id}{}", roles[text.len() / 4 % roles.len()])),
        1 => FileName::PageMetadata(page),
        2 => FileName::Highlights(page),
        _ => FileName::parse(id, text),
    }
}

/// an item of a library, as the encoder reads it
#[derive(Debug, Clone)]
#[expect(
    clippy::struct_excessive_bools,
    reason = "one field per flag an item carries"
)]
struct Made {
    id: ItemId,
    name: String,
    place: Place,
    top: Top,
    hash: Option<FileHash>,
    account_size_bytes: u64,
    modified_at: u64,
    tags: Vec<String>,
    files: Vec<(FileName, FileHash, u64)>,
    starred: bool,
    unreadable: bool,
    document_kind: Option<DocumentKind>,
    template: bool,
    last_opened_index: Option<u32>,
    page_count: u32,
    needs_page_ids: bool,
}

impl ShownItem for Made {
    fn id(&self) -> ItemId {
        self.id
    }

    fn name(&self) -> &str {
        &self.name
    }

    fn place(&self) -> Place {
        self.place
    }

    fn top(&self) -> Top {
        self.top
    }

    fn hash(&self) -> Option<FileHash> {
        self.hash
    }

    fn account_size_bytes(&self) -> u64 {
        self.account_size_bytes
    }

    fn modified_at(&self) -> u64 {
        self.modified_at
    }

    fn starred(&self) -> bool {
        self.starred
    }

    fn unreadable(&self) -> bool {
        self.unreadable
    }

    fn document_kind(&self) -> Option<DocumentKind> {
        self.document_kind
    }

    fn is_template(&self) -> bool {
        self.template
    }

    fn last_opened_index(&self) -> Option<u32> {
        self.last_opened_index
    }

    fn page_count(&self) -> u32 {
        self.page_count
    }

    fn needs_page_ids(&self) -> bool {
        self.needs_page_ids
    }

    fn tags(&self) -> impl Iterator<Item = &str> {
        self.tags.iter().map(String::as_str)
    }

    fn files(&self) -> impl Iterator<Item = ShownFile<'_>> + Clone {
        self.files.iter().map(|(name, hash, size)| ShownFile {
            name,
            hash: *hash,
            size: *size,
        })
    }
}

fn encode_made(to: LibraryVersion, whole: bool, made: &[Made], removed: &[ItemId]) -> Vec<u8> {
    let counts = (made.len(), removed.len());
    library::encode(to, whole, counts, removed.iter().copied(), || made.iter())
}

impl<T: ShownItem> ShownItem for &T {
    fn id(&self) -> ItemId {
        T::id(self)
    }

    fn name(&self) -> &str {
        T::name(self)
    }

    fn place(&self) -> Place {
        T::place(self)
    }

    fn top(&self) -> Top {
        T::top(self)
    }

    fn hash(&self) -> Option<FileHash> {
        T::hash(self)
    }

    fn account_size_bytes(&self) -> u64 {
        T::account_size_bytes(self)
    }

    fn modified_at(&self) -> u64 {
        T::modified_at(self)
    }

    fn starred(&self) -> bool {
        T::starred(self)
    }

    fn unreadable(&self) -> bool {
        T::unreadable(self)
    }

    fn document_kind(&self) -> Option<DocumentKind> {
        T::document_kind(self)
    }

    fn is_template(&self) -> bool {
        T::is_template(self)
    }

    fn last_opened_index(&self) -> Option<u32> {
        T::last_opened_index(self)
    }

    fn page_count(&self) -> u32 {
        T::page_count(self)
    }

    fn needs_page_ids(&self) -> bool {
        T::needs_page_ids(self)
    }

    fn tags(&self) -> impl Iterator<Item = &str> {
        T::tags(self)
    }

    fn files(&self) -> impl Iterator<Item = ShownFile<'_>> + Clone {
        T::files(self)
    }
}

fn any_made() -> impl Strategy<Value = Made> {
    let fields = (
        any_item_id(),
        (0u8..3, 0u8..3),
        (any::<u64>(), option::of(any_hash())),
        vec((any_text(), any_hash(), any::<u64>()), 0..4),
        vec((any_item_id(), any_hash()), 0..3),
    );
    let registers = (
        (any_text(), any::<u64>()),
        (0u8..4, any_item_id()),
        (any::<bool>(), any::<bool>()),
        vec(any_text(), 0..3),
        0u8..3,
    );
    let counts = (option::of(any::<u32>()), 0u32..1 << 31, any::<bool>());
    (fields, registers, counts).prop_map(
        |(
            (id, (shape, file_type), (account_size_bytes, hash), files, pages),
            ((name, modified_at), (parent, folder), (starred, unreadable), tags, top),
            (last_opened_index, page_count, needs_page_ids),
        )| Made {
            id,
            name,
            place: match parent {
                0 => Place::Root,
                1 => Place::Trash,
                2 => Place::Folder(folder),
                _ => Place::Missing(folder),
            },
            top: match top {
                0 => Top::Root,
                1 => Top::Trash,
                _ => Top::Stray,
            },
            hash,
            account_size_bytes,
            modified_at,
            tags,
            files: files
                .into_iter()
                .map(|(name, hash, size)| (any_file_name(id, &name, hash), hash, size))
                .chain(pages.into_iter().map(|(page, hash)| {
                    (
                        FileName::Page(PageId::from_bytes(*page.as_bytes())),
                        hash,
                        1,
                    )
                }))
                .collect(),
            starred,
            unreadable,
            // 0 a folder, 1 a document, 2 a template
            document_kind: (shape == 1).then_some(match file_type {
                0 => DocumentKind::Pdf,
                1 => DocumentKind::Epub,
                _ => DocumentKind::Notebook,
            }),
            template: shape == 2,
            last_opened_index: last_opened_index.filter(|_| shape == 1),
            page_count: if shape == 1 { page_count } else { 0 },
            needs_page_ids: needs_page_ids && shape == 1,
        },
    )
}

fn assert_made(read: &library::ItemView, made: &Made) {
    assert_eq!(&read.id, made.id.as_bytes());
    assert_eq!(
        read.parent,
        match made.place {
            Place::Root => library::ParentView::Root,
            Place::Trash => library::ParentView::Trash,
            Place::Folder(folder) => library::ParentView::Folder(*folder.as_bytes()),
            Place::Missing(folder) => library::ParentView::Missing(*folder.as_bytes()),
        }
    );
    assert_eq!(read.top, made.top);
    assert_eq!(read.hash, made.hash.map(|hash| *hash.as_bytes()));
    assert_eq!(read.account_size_bytes, made.account_size_bytes);
    assert_eq!(read.modified_at, made.modified_at);
    assert_eq!(read.name, made.name);
    assert_eq!(read.tags, made.tags);
    assert_eq!(
        read.files,
        made.files
            .iter()
            .map(|(name, hash, size)| library::FileView {
                name: name.clone(),
                hash: *hash.as_bytes(),
                size: *size,
            })
            .collect::<Vec<_>>()
    );
    let mut pages: Vec<(PageId, [u8; 32])> = made
        .files
        .iter()
        .filter_map(|(name, hash, _)| match name {
            FileName::Page(page) => Some((*page, *hash.as_bytes())),
            _ => None,
        })
        .collect();
    pages.sort();
    assert_eq!(read.pages, pages);
    assert_eq!(
        read.is_folder,
        made.document_kind.is_none() && !made.template
    );
    assert_eq!(read.is_template, made.template);
    assert_eq!(read.starred, made.starred);
    assert_eq!(read.unreadable, made.unreadable);
    let has = |kind: BodyKind| {
        made.files
            .iter()
            .any(|(name, _, _)| *name == FileName::Role(FileRole::Body(kind)))
    };
    assert_eq!(read.has_pdf, has(BodyKind::Pdf));
    assert_eq!(read.has_epub, has(BodyKind::Epub));
    assert_eq!(
        read.file_type,
        match made.document_kind {
            Some(DocumentKind::Pdf) | None => 0,
            Some(DocumentKind::Epub) => 1,
            _ => 2,
        }
    );
    assert_eq!(read.last_opened_index, made.last_opened_index);
    assert_eq!(read.page_count, made.page_count);
    assert_eq!(read.needs_page_ids, made.needs_page_ids);
}

/// a listed item, as the encoder reads it, owning its metadata
#[derive(Debug, Clone)]
struct ListedMade {
    id: ItemId,
    hash: FileHash,
    kind: ItemKind,
    metadata: Metadata,
}

impl ListedMade {
    fn listed(&self) -> Listed<'_> {
        Listed {
            id: self.id,
            hash: self.hash,
            kind: self.kind,
            metadata: &self.metadata,
            content: None,
        }
    }
}

fn any_metadata(kind: ItemKind) -> impl Strategy<Value = Metadata> {
    (
        (any_text(), 0u8..3, any_item_id(), any::<bool>()),
        (
            any::<u64>(),
            option::of(any::<u64>()),
            option::of(any::<u64>()),
            option::of(any_text()),
        ),
        (option::of(0u32..5000), option::of(0i64..50)),
        vec(option::of(any::<bool>()), 5),
        option::of(any_text()),
    )
        .prop_map(
            move |(
                (visible_name, parent, folder, pinned),
                (last_modified, created_time, last_opened, source),
                (last_opened_page, version),
                flags,
                unknown,
            )| {
                let mut file = Map::new();
                let mut put = |key: &str, value: Value| {
                    file.insert(key.to_owned(), value);
                };
                put("visibleName", json!(visible_name));
                put(
                    "parent",
                    json!(match parent {
                        0 => String::new(),
                        1 => "trash".to_owned(),
                        _ => folder.to_string(),
                    }),
                );
                put("pinned", json!(pinned));
                put(
                    "type",
                    json!(match kind {
                        ItemKind::Folder => "CollectionType",
                        ItemKind::Template => "TemplateType",
                        _ => "DocumentType",
                    }),
                );
                put("lastModified", json!(last_modified.to_string()));
                let times = [("createdTime", created_time), ("lastOpened", last_opened)];
                for (key, time) in times {
                    if let Some(time) = time {
                        put(key, json!(time.to_string()));
                    }
                }
                if let Some(page) = last_opened_page {
                    put("lastOpenedPage", json!(page));
                }
                let keys = ["deleted", "metadatamodified", "modified", "synced", "new"];
                for (key, flag) in keys.into_iter().zip(&flags) {
                    if let Some(flag) = flag {
                        put(key, json!(flag));
                    }
                }
                if let Some(source) = source {
                    put("source", json!(source));
                }
                if let Some(version) = version {
                    put("version", json!(version));
                }
                if let Some(unknown) = unknown {
                    put("unknown", json!([1, unknown]));
                }
                Metadata::parse(&serde_json::to_vec(&file).unwrap()).unwrap()
            },
        )
}

fn any_listed() -> impl Strategy<Value = ListedMade> {
    (any_item_id(), any_hash(), 0u8..3).prop_flat_map(|(id, hash, kind)| {
        let kind = match kind {
            0 => ItemKind::Folder,
            1 => ItemKind::Document,
            _ => ItemKind::Template,
        };
        any_metadata(kind).prop_map(move |metadata| ListedMade {
            id,
            hash,
            kind,
            metadata,
        })
    })
}

#[expect(
    clippy::cast_precision_loss,
    reason = "a page number or a version is far below 2^53"
)]
fn assert_listed(read: &items::ItemView, listed: &ListedMade) {
    assert_eq!(&read.id, listed.id.as_bytes());
    assert_eq!(&read.hash, listed.hash.as_bytes());
    assert_eq!(read.content, None);
    assert_eq!(
        read.kind,
        match listed.kind {
            ItemKind::Folder => 0,
            ItemKind::Template => 2,
            _ => 1,
        }
    );
    let (read, metadata) = (&read.metadata, &listed.metadata);
    assert_eq!(read.visible_name, metadata.name());
    assert_eq!(
        read.parent,
        match metadata.parent() {
            Parent::Root => (0, [0; 16]),
            Parent::Trash => (1, [0; 16]),
            Parent::Folder(folder) => (2, *folder.as_bytes()),
        }
    );
    assert_eq!(read.last_modified, metadata.last_modified());
    assert_eq!(read.created_time, metadata.created_time());
    assert_eq!(read.last_opened, metadata.last_opened());
    assert_eq!(read.source.as_deref(), metadata.source());
    assert_eq!(
        read.extra
            .as_deref()
            .map(|extra| serde_json::from_str::<Value>(extra).unwrap()),
        (!metadata.extra().is_empty()).then(|| Value::Object(metadata.extra().clone()))
    );
    assert_eq!(
        (!read.last_opened_page.is_nan()).then_some(read.last_opened_page),
        metadata.last_opened_page().map(f64::from)
    );
    assert_eq!(
        (!read.version.is_nan()).then_some(read.version),
        metadata.version().map(|version| version as f64)
    );
    assert_eq!(read.pinned, metadata.starred());
    assert_eq!(
        read.flags,
        [
            metadata.deleted(),
            metadata.metadata_modified(),
            metadata.modified(),
            metadata.synced(),
            metadata.is_new()
        ]
    );
}

proptest! {
    #[test]
    fn a_library_reads_back(
        made in vec(any_made(), 0..8),
        removed in vec(any_item_id(), 0..4),
        to in any::<(u32, u64)>(),
    ) {
        let to = LibraryVersion::from_raw(to);
        let tree = library::decode(&encode_made(to, true, &made, &[])).unwrap();
        prop_assert!(tree.whole);
        prop_assert_eq!(tree.to, to);
        prop_assert!(tree.removed.is_empty());
        prop_assert_eq!(tree.items.len(), made.len());
        for (read, made) in tree.items.iter().zip(&made) {
            assert_made(read, made);
        }

        let changes = library::decode(&encode_made(to, false, &made, &removed)).unwrap();
        prop_assert!(!changes.whole);
        prop_assert_eq!(changes.to, to);
        prop_assert_eq!(&changes.items, &tree.items);
        prop_assert_eq!(
            changes.removed,
            removed.iter().map(|id| *id.as_bytes()).collect::<Vec<_>>()
        );
    }

    #[test]
    fn a_library_buffer_cut_or_changed_is_refused_or_read(
        made in vec(any_made(), 1..5),
        cut in any::<usize>(),
        changes in vec((any::<usize>(), any::<u8>()), 0..4),
    ) {
        let whole = encode_made(LibraryVersion::from_raw((1, 1)), true, &made, &[]);
        let mut bytes = whole.clone();
        for (at, value) in changes {
            let at = at % bytes.len();
            bytes[at] = value;
        }
        let _ = library::decode(&bytes);
        let cut = cut % whole.len();
        prop_assert!(library::decode(&whole[..cut]).is_err(), "a cut buffer was read");
    }

    #[test]
    fn a_listing_reads_back(
        listed in vec(any_listed(), 0..8),
        cut in any::<usize>(),
        changes in vec((any::<usize>(), any::<u8>()), 0..4),
    ) {
        let shown: Vec<Listed<'_>> = listed.iter().map(ListedMade::listed).collect();
        let mut bytes = items::encode_listed(&shown);
        let read = items::decode(&bytes).unwrap();
        prop_assert_eq!(read.len(), listed.len());
        for (read, listed) in read.iter().zip(&listed) {
            assert_listed(read, listed);
        }
        for (at, value) in changes {
            let at = at % bytes.len();
            bytes[at] = value;
        }
        let _ = items::decode(&bytes);
        bytes.truncate(cut % (bytes.len() + 1));
        let _ = items::decode(&bytes);
    }
}

#[test]
fn a_listed_content_is_its_json() {
    let made = ListedMade {
        id: item_id([7; 16]),
        hash: FileHash::of(b"folder"),
        kind: ItemKind::Folder,
        metadata: Metadata::parse(
            br#"{"visibleName":"Books","parent":"","pinned":false,"type":"CollectionType","lastModified":"5"}"#,
        )
        .unwrap(),
    };
    let content = crate::files::FolderContent::default();
    let mut listed = made.listed();
    listed.content = Some(items::ListedContent::Folder(&content));
    let read = items::decode(&items::encode_listed(&[listed])).unwrap();
    assert_eq!(
        read[0]
            .content
            .as_deref()
            .map(|json| serde_json::from_str::<Value>(json).unwrap()),
        Some(serde_json::to_value(&content).unwrap())
    );
}

#[test]
fn an_empty_buffer_of_each_kind_is_its_header() {
    assert_eq!(
        items::encode(&[]),
        [b'R', b'M', 4, 3, 16, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0]
    );
    assert_eq!(
        strokes::encode(&[]),
        [b'R', b'M', 2, 3, 16, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0]
    );
    let mut library = vec![b'R', b'M', 3, 3, 32, 0, 0, 0, 7, 0, 0, 0, 0, 0, 0, 0];
    library.extend(9u32.to_le_bytes());
    library.push(1);
    library.resize(32, 0);
    assert_eq!(
        encode_made(LibraryVersion::from_raw((9, 7)), true, &[], &[]),
        library
    );
}

#[test]
fn a_stroke_is_laid_out_as_documented() {
    let bytes = strokes::encode(&[StrokeSpec {
        pen: Pen::from_code(17),
        color: Color::from_code(3),
        color_rgba: Some(0xff00_ff00),
        thickness_scale: 2.0,
        starting_length: 1.5,
        encoding: PointEncoding::Packed,
        points: &[[1.0, 2.0, 3.0, 4.0, 5.0, 6.0]],
    }]);
    let mut expected = vec![b'R', b'M', 2, 3, 72, 0, 0, 0, 1, 0, 0, 0, 0, 0, 0, 0];
    expected.extend(17u32.to_le_bytes());
    expected.extend(3u32.to_le_bytes());
    expected.extend(2.0f64.to_le_bytes());
    expected.extend(1.5f32.to_le_bytes());
    expected.extend(0xff00_ff00u32.to_le_bytes());
    expected.extend([1, 2, 0, 0]);
    expected.extend(1u32.to_le_bytes());
    for field in [1.0f32, 2.0, 3.0, 4.0, 5.0, 6.0] {
        expected.extend(field.to_le_bytes());
    }
    assert_eq!(bytes, expected);

    let read = strokes::decode(&bytes).unwrap();
    let mut points = Vec::new();
    points.extend(1.0f32.to_le_bytes());
    points.extend(2.0f32.to_le_bytes());
    points.extend(3u16.to_le_bytes());
    points.extend(4u16.to_le_bytes());
    points.extend([5, 6]);
    assert_eq!(read[0].points, points);
}

/// a page with a stroke of each of the given numbers of points
fn page_of_strokes(points: &[usize]) -> Page {
    let mut page = Page::blank(TABLET);
    let mut editing = edit(&mut page);
    let mut layer = editing.drawing_layer().unwrap();
    for count in points {
        let bytes = vec![0; count * PointEncoding::Packed.point_size()];
        let stroke = EncodedStroke::new(
            Pen::from_code(17),
            Color::from_code(0),
            PointBytes::packed(&bytes).unwrap(),
        );
        layer.add_stroke(At::End, &stroke).unwrap();
    }
    page
}

/// the `u32` at `at` of a buffer
fn word(bytes: &[u8], at: usize) -> usize {
    usize::try_from(u32::from_le_bytes(bytes[at..at + 4].try_into().unwrap())).unwrap()
}

/// where each stroke record of a page buffer starts
fn stroke_records(bytes: &[u8]) -> Vec<usize> {
    let first = 40 + 96 * word(bytes, 24);
    (0..word(bytes, 28))
        .map(|stroke| first + 96 * stroke)
        .collect()
}

#[test]
fn a_page_buffers_points_start_on_a_multiple_of_eight() {
    let bytes = page::encode(&page_of_strokes(&[1, 3, 2, 5]), None);
    let records = stroke_records(&bytes);
    assert_eq!(records.len(), 4);
    for record in records {
        assert_eq!(word(&bytes, record + 40) % 8, 0);
    }
    assert!(page::decode(&bytes).is_ok());
}

#[test]
fn a_page_buffer_whose_records_share_their_points_is_refused() {
    let mut sizes = vec![10_000];
    sizes.resize(401, 1);
    let mut bytes = page::encode(&page_of_strokes(&sizes), None);
    assert!(page::decode(&bytes).is_ok());
    let records = stroke_records(&bytes);
    let large = bytes[records[0] + 36..records[0] + 44].to_vec();
    for record in &records[1..] {
        bytes[record + 36..record + 44].copy_from_slice(&large);
    }
    assert!(
        bytes.len() < 200_000,
        "401 strokes of 140,000 bytes of points from {} bytes",
        bytes.len()
    );
    assert_eq!(
        page::decode(&bytes).map(|read| read.strokes.len()),
        Err(crate::views::read::Malformed::Value {
            at: records[1] + 40
        })
    );
}

#[test]
fn a_blank_page_resets_to_nothing() {
    let blank = Page::blank(TABLET);
    let read = page::decode(&page::encode(&blank, None)).unwrap();
    assert!(read.reset);
    assert_eq!(read.version, blank.version());
    assert_eq!(read.version.to_raw().1, 1);
    assert!(read.strokes.is_empty() && read.highlights.is_empty());
    let PageChanges::Reset(changes) = blank.changes_since(PageVersion::default()) else {
        panic!("a version of no page gives a reset");
    };
    assert_eq!(
        read.steps,
        changes
            .iter()
            .map(|change| Some(step_of(change)))
            .collect::<Vec<_>>()
    );
}

#[test]
fn a_stroke_erased_after_it_was_shown_is_marked_erased() {
    let mut page = Page::blank(TABLET);
    edit(&mut page).add_layer("Layer 1").unwrap();
    let seen = page.version();
    let drawn = strokes::decode(&strokes::encode(&[StrokeSpec {
        pen: Pen::from_code(17),
        color: Color::from_code(0),
        color_rgba: None,
        thickness_scale: 2.0,
        starting_length: 0.0,
        encoding: PointEncoding::Packed,
        points: &[[1.0, 2.0, 3.0, 4.0, 5.0, 6.0]],
    }]))
    .unwrap();
    let first = nth_layer(&page, 0).unwrap();
    let mut editing = edit(&mut page);
    let mut layer = editing.layer(first).unwrap();
    let slot = layer.add_stroke(At::End, &drawn[0].as_stroke()).unwrap();
    layer.erase([slot]).unwrap();
    let read = page::decode(&page::encode(&page, Some(seen))).unwrap();
    assert!(!read.reset);
    assert_eq!(read.strokes, [page::StrokeView { slot, stroke: None }]);
    assert_eq!(read.steps.len(), 2);
}

#[test]
fn ids_and_slots_read_back_as_written() {
    let page = page_of_strokes(&[1, 2]);
    let layer = nth_layer(&page, 0).unwrap();
    let read = page::decode(&page::encode(&page, None)).unwrap();
    let mut shown: Vec<Slot> = Vec::new();
    for step in &read.steps {
        if let Some(StepView::NodeReset { node, items }) = step
            && *node == layer
        {
            shown.extend(items.iter().filter_map(|item| match item {
                Shown::Stroke(slot) => Some(*slot),
                _ => None,
            }));
        }
    }
    assert_eq!(shown.len(), 2);
    for (view, slot) in read.strokes.iter().zip(&shown) {
        assert_eq!(view.slot, *slot);
        assert_eq!(
            view.stroke.as_ref().map(|stroke| stroke.id),
            page.stroke(*slot).map(|stroke| stroke.id())
        );
    }
    // a page read again gives new slots, and the same ids
    let again = Page::read(&page.to_bytes()).unwrap();
    let reread = page::decode(&page::encode(&again, None)).unwrap();
    let ids = |view: &page::PageView| -> Vec<_> {
        view.strokes
            .iter()
            .filter_map(|stroke| stroke.stroke.as_ref().map(|fields| fields.id))
            .collect()
    };
    assert_eq!(ids(&reread), ids(&read));
    assert_ne!(reread.strokes[0].slot, read.strokes[0].slot);
}

fn hex_of(bytes: &[u8]) -> String {
    bytes.iter().fold(String::new(), |mut hex, byte| {
        write!(hex, "{byte:02x}").unwrap();
        hex
    })
}

/// a library buffer as the goldens show it, names and tags as json strings, which
/// `rmapi-js` reads the same way
fn library_text(view: &library::LibraryView) -> String {
    let (stamp, number) = view.to.to_raw();
    let mut out = String::new();
    let whole = if view.whole { "whole" } else { "changes" };
    writeln!(out, "library {stamp} {number} {whole}").unwrap();
    for item in &view.items {
        let id = item_id(item.id);
        let kind = if item.is_folder {
            "folder"
        } else if item.is_template {
            "template"
        } else {
            ["pdf", "epub", "notebook"][usize::from(item.file_type)]
        };
        let parent = match item.parent {
            library::ParentView::Root => "root".to_owned(),
            library::ParentView::Trash => "trash".to_owned(),
            library::ParentView::Folder(folder) => format!("folder {}", item_id(folder)),
            library::ParentView::Missing(folder) => format!("missing {}", item_id(folder)),
        };
        let top = match item.top {
            Top::Root => "root",
            Top::Trash => "trash",
            Top::Stray => "stray",
        };
        let hash = item
            .hash
            .map_or_else(|| "-".to_owned(), |hash| hex_of(&hash));
        let tags: Vec<_> = item
            .tags
            .iter()
            .map(|tag| Value::from(tag.as_str()).to_string())
            .collect();
        let last_opened = item
            .last_opened_index
            .map_or_else(|| "-".to_owned(), |index| index.to_string());
        writeln!(
            out,
            "item {id} {kind} parent {parent} top {top} hash {hash} size {} modified {} \
             starred {} pdf {} epub {} opened {last_opened} pages {} needs ids {} name {} \
             tags [{}]",
            item.account_size_bytes,
            item.modified_at,
            item.starred,
            item.has_pdf,
            item.has_epub,
            item.page_count,
            item.needs_page_ids,
            Value::from(item.name.as_str()),
            tags.join(" ")
        )
        .unwrap();
        for file in &item.files {
            let name = file.name.display(id).to_string();
            writeln!(out, "file {} {} {}", name, hex_of(&file.hash), file.size).unwrap();
        }
    }
    for removed in &view.removed {
        writeln!(out, "removed {}", item_id(*removed)).unwrap();
    }
    out
}

/// a library of every shape an item and a file take
fn golden_library() -> Vec<Made> {
    let hash = |seed: &str| FileHash::of(seed.as_bytes());
    let folder = item_id([0x10; 16]);
    let missing = item_id([0xee; 16]);
    let page = PageId::from_bytes([0x5a; 16]);
    let pdf = item_id([0x20; 16]);
    let base = Made {
        id: folder,
        name: "Inbox".to_owned(),
        place: Place::Root,
        top: Top::Root,
        hash: Some(hash("folder")),
        account_size_bytes: 512,
        modified_at: 1_700_000_000_000,
        tags: Vec::new(),
        files: vec![(FileName::Role(FileRole::Metadata), hash("folder meta"), 120)],
        starred: false,
        unreadable: false,
        document_kind: None,
        template: false,
        last_opened_index: None,
        page_count: 0,
        needs_page_ids: false,
    };
    vec![
        base.clone(),
        Made {
            id: pdf,
            name: "Paper — draft ü".to_owned(),
            place: Place::Folder(folder),
            top: Top::Root,
            hash: Some(hash("pdf")),
            account_size_bytes: 5_000_000_123,
            modified_at: 1_712_345_678_901,
            tags: vec!["to read".to_owned(), "📓".to_owned()],
            files: vec![
                (FileName::Role(FileRole::Content), hash("content"), 900),
                (FileName::Role(FileRole::Metadata), hash("metadata"), 300),
                (FileName::Role(FileRole::PageData), hash("pagedata"), 10),
                (
                    FileName::Role(FileRole::Body(BodyKind::Pdf)),
                    hash("body"),
                    5_000_000,
                ),
                (FileName::Page(page), hash("page"), 4_096),
                (FileName::PageMetadata(page), hash("layers"), 64),
                (FileName::Highlights(page), hash("highlights"), 128),
                (
                    FileName::parse(pdf, &format!("{pdf}.thumbnails/x.png")),
                    hash("thumb"),
                    7,
                ),
            ],
            starred: true,
            unreadable: false,
            document_kind: Some(DocumentKind::Pdf),
            template: false,
            last_opened_index: Some(3),
            page_count: 12,
            needs_page_ids: false,
        },
        Made {
            id: item_id([0x30; 16]),
            name: "Book".to_owned(),
            place: Place::Trash,
            top: Top::Trash,
            files: vec![(
                FileName::Role(FileRole::Body(BodyKind::Epub)),
                hash("epub"),
                77,
            )],
            document_kind: Some(DocumentKind::Epub),
            page_count: 230,
            needs_page_ids: true,
            ..base.clone()
        },
        Made {
            id: item_id([0x40; 16]),
            name: String::new(),
            place: Place::Missing(missing),
            top: Top::Stray,
            hash: None,
            account_size_bytes: 0,
            modified_at: 0,
            files: Vec::new(),
            document_kind: Some(DocumentKind::Notebook),
            last_opened_index: Some(0),
            page_count: 1,
            ..base
        },
    ]
}

/// set `RMAPI_WRITE_FIXTURES=1` to rewrite the files
#[test]
fn library_buffers_read_as_their_fixtures_say() {
    let write = std::env::var_os("RMAPI_WRITE_FIXTURES").is_some();
    let made = golden_library();
    let buffers = [
        (
            "library-whole",
            encode_made(
                LibraryVersion::from_raw((0x1234_5678, 42)),
                true,
                &made,
                &[],
            ),
        ),
        (
            "library-changes",
            encode_made(
                LibraryVersion::from_raw((7, u64::MAX - 1)),
                false,
                &made[1..2],
                &[item_id([0x05; 16]), item_id([0xf0; 16])],
            ),
        ),
    ];
    for (name, bytes) in buffers {
        let hex = bytes.chunks(32).fold(String::new(), |mut hex, line| {
            writeln!(hex, "{}", hex_of(line)).unwrap();
            hex
        });
        let text = library_text(&library::decode(&bytes).unwrap());
        for (file, expected) in [
            (format!("views/{name}.hex"), &hex),
            (format!("views/{name}.txt"), &text),
        ] {
            if write {
                write_fixture(&file, expected.as_bytes());
            }
            assert_eq!(
                &std::fs::read_to_string(fixture(&file)).unwrap_or_default(),
                expected,
                "{file}"
            );
        }
    }
}
