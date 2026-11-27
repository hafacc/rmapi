//! working a template's items out for one page

use super::expression::{Names, evaluate};
use super::{Drawing, LayoutError, MIN_DASH_PATTERN, PathStep, Rgba, font};
use serde_json::{Map, Value};
use std::cell::Cell;
use std::collections::HashMap;

/// the most tiles a template may lay, far more than any real one does
const MAX_TILES: f64 = 200_000.0;

/// the most steps and marks a drawing may hold
const MAX_SIZE: usize = 4_000_000;

/// the furthest a tile may be from its box, in tiles
const MAX_INDEX: f64 = 1_073_741_824.0;

/// how deep groups may nest
const MAX_DEPTH: usize = 32;

/// the most work a layout may take for each screen of page it fills: one for each item
/// visited, path data entry, expression, constant and dash laid, and one for each byte of an
/// expression, a name or a text
pub(super) const WORK_PER_SCREEN: usize = 10_000_000;

/// the most work a layout may take on any page, however tall: the tablet's papers take at
/// most 29,300,000, their costliest tiles at 144 each, before they lay as many tiles as a
/// template may
const MAX_WORK: usize = 32_000_000;

/// the width of a path that gives none, as the tablet draws it
const HAIRLINE: f32 = 0.5;

/// the color of a path that gives neither a width nor a color, as the tablet draws it
const HAIRLINE_GRAY: Rgba = Rgba::opaque(0xc0, 0xc0, 0xc0);

/// the names an expression in one place sees
#[derive(Debug, Clone, Copy)]
struct Scope<'layout, 'template> {
    page: &'layout Page<'template>,
    parent_width: f64,
    parent_height: f64,
    text_width: Option<f64>,
}

impl Names for Scope<'_, '_> {
    fn value(&self, name: &str) -> Option<f64> {
        let page = self.page;
        match name {
            "templateWidth" => Some(page.width),
            "templateHeight" => Some(page.height),
            "paperOriginX" => Some(page.width / 2.0 - page.height / 2.0),
            "paperOriginY" => Some(0.0),
            "pageLeft" => Some(-page.shift),
            "parentWidth" => Some(self.parent_width),
            "parentHeight" => Some(self.parent_height),
            "textWidth" => self.text_width,
            _ => page.constants.get(name).copied(),
        }
    }
}

/// the page and the template's constants
#[derive(Debug)]
struct Page<'template> {
    width: f64,
    height: f64,
    // the page's whole extent, which repeats fill: the screen's plus any scrolled height
    across: f64,
    down: f64,
    // how far right the drawing is moved, to the middle of a page wider than the screen
    shift: f64,
    // the constants by name, each the last definition of its name
    constants: HashMap<&'template str, f64>,
    colors: HashMap<&'template str, Rgba>,
    // the work done so far, and the most it may come to
    work: Cell<usize>,
    budget: usize,
}

impl Page<'_> {
    /// count `work` more done, failing once the layout has done too much
    fn charge(&self, work: usize) -> Result<(), LayoutError> {
        let done = self.work.get().saturating_add(work);
        self.work.set(done);
        if done > self.budget {
            Err(LayoutError::TooLarge)
        } else {
            Ok(())
        }
    }

    /// count `work` more done, where `work` is a count worked out in floating point
    fn charge_count(&self, work: f64) -> Result<(), LayoutError> {
        #[expect(clippy::cast_precision_loss, reason = "the budget is far below 2^52")]
        let budget = self.budget as f64;
        if work <= budget {
            #[expect(
                clippy::cast_possible_truncation,
                clippy::cast_sign_loss,
                reason = "a count of 0 or more within the budget"
            )]
            let work = work.ceil() as usize;
            self.charge(work)
        } else {
            Err(LayoutError::TooLarge)
        }
    }
}

/// lay `items` out with `constants` into `drawing`, on a screen `width` by `height`
/// within a page `across` by `down`, moved right to the middle of a page wider than it
pub(super) fn lay_out(
    items: &[Value],
    constants: &[Map<String, Value>],
    screen: (f64, f64),
    whole: (f64, f64),
    drawing: &mut Drawing,
) -> Result<(), LayoutError> {
    lay_out_counting(items, constants, screen, whole, drawing).0
}

/// [`lay_out`], and the work it counted, whether it finished or was refused
pub(super) fn lay_out_counting(
    items: &[Value],
    constants: &[Map<String, Value>],
    (width, height): (f64, f64),
    (across, down): (f64, f64),
    drawing: &mut Drawing,
) -> (Result<(), LayoutError>, usize) {
    let mut page = Page {
        width,
        height,
        across,
        down,
        shift: (across - width) / 2.0,
        constants: HashMap::new(),
        colors: HashMap::new(),
        work: Cell::new(0),
        budget: budget((width, height), (across, down)),
    };
    let laid = fill(&mut page, items, constants, drawing);
    (laid, page.work.get())
}

/// work out `constants` on `page`, then lay `items` out on it into `drawing`
fn fill<'template>(
    page: &mut Page<'template>,
    items: &[Value],
    constants: &'template [Map<String, Value>],
    drawing: &mut Drawing,
) -> Result<(), LayoutError> {
    let (width, height) = (page.width, page.height);
    for entry in constants {
        for (name, value) in entry {
            page.charge(name.len().saturating_add(1))?;
            if let Some(color) = value.as_str().filter(|text| text.trim().starts_with('#')) {
                page.charge(color.len())?;
                page.colors.insert(name, color_of(color)?);
            } else {
                let scope = Scope {
                    page,
                    parent_width: width,
                    parent_height: height,
                    text_width: None,
                };
                let value = number(value, &scope)?;
                page.constants.insert(name, value);
            }
        }
    }
    let page = &*page;
    let mut layout = Layout {
        page,
        drawing,
        tiles: 0.0,
    };
    let scope = Scope {
        page,
        parent_width: width,
        parent_height: height,
        text_width: None,
    };
    for item in items {
        layout.item(item, (page.shift, 0.0), scope, 0)?;
    }
    Ok(())
}

/// the most work laying out on a screen `width` by `height` within a page `across` by
/// `down` may take: `WORK_PER_SCREEN` for each screen's area of page, up to `MAX_WORK`
fn budget((width, height): (f64, f64), (across, down): (f64, f64)) -> usize {
    #[expect(clippy::cast_precision_loss, reason = "the limits are far below 2^52")]
    let (per_screen, most) = (WORK_PER_SCREEN as f64, MAX_WORK as f64);
    let budget = (per_screen * (across * down) / (width * height)).clamp(per_screen, most);
    #[expect(
        clippy::cast_possible_truncation,
        clippy::cast_sign_loss,
        reason = "clamped between two counts"
    )]
    let budget = budget as usize;
    budget
}

struct Layout<'layout, 'template> {
    page: &'layout Page<'template>,
    drawing: &'layout mut Drawing,
    /// how many tiles the groups so far laid
    tiles: f64,
}

/// a number, or an expression worked out in `scope`
fn number(value: &Value, scope: &Scope<'_, '_>) -> Result<f64, LayoutError> {
    let number = match value {
        Value::Number(number) => number.as_f64().ok_or(LayoutError::Malformed)?,
        Value::String(text) => {
            scope.page.charge(text.len().saturating_add(1))?;
            evaluate(text, scope)?
        }
        Value::Bool(truth) => f64::from(u8::from(*truth)),
        Value::Null | Value::Array(_) | Value::Object(_) => return Err(LayoutError::Malformed),
    };
    if number.is_finite() {
        Ok(number)
    } else {
        Err(LayoutError::Malformed)
    }
}

/// `field` of `object` as a number, or `default` when it is absent
fn field(
    object: Option<&Map<String, Value>>,
    field: &str,
    scope: &Scope<'_, '_>,
    default: f64,
) -> Result<f64, LayoutError> {
    match object.and_then(|object| object.get(field)) {
        Some(value) => number(value, scope),
        None => Ok(default),
    }
}

/// `#rrggbb`, or `#rrggbbaa` with the opacity last
fn color_of(text: &str) -> Result<Rgba, LayoutError> {
    let digits = text
        .trim()
        .strip_prefix('#')
        .filter(|digits| digits.bytes().all(|byte| byte.is_ascii_hexdigit()))
        .ok_or(LayoutError::Malformed)?;
    let value = u32::from_str_radix(digits, 16).map_err(|_| LayoutError::Malformed)?;
    let [alpha, red, green, blue] = value.to_be_bytes();
    match digits.len() {
        6 => Ok(Rgba::opaque(red, green, blue)),
        8 => Ok(Rgba {
            red: alpha,
            green: red,
            blue: green,
            alpha: blue,
        }),
        _ => Err(LayoutError::Malformed),
    }
}

/// a coordinate or length as a drawing holds it, in single precision as apps draw, or
/// `Malformed` for one too large to hold
const fn narrow(value: f64) -> Result<f32, LayoutError> {
    #[expect(
        clippy::cast_possible_truncation,
        reason = "a value past single precision's range is refused below"
    )]
    let narrow = value as f32;
    if narrow.is_finite() {
        Ok(narrow)
    } else {
        Err(LayoutError::Malformed)
    }
}

/// the tiles a repeat rule lays of a box `size` long, the first at `start` on a page
/// `page` long, as the first and the last: tile 0 is the box itself
fn tiles(
    rule: Option<&Value>,
    start: f64,
    size: f64,
    page: f64,
    scope: &Scope<'_, '_>,
) -> Result<(i32, i32), LayoutError> {
    let Some(rule) = rule else {
        return Ok((0, 0));
    };
    if let Some(text) = rule.as_str() {
        scope.page.charge(text.len())?;
    }
    let keyword = rule.as_str().map(str::trim);
    let forward = || ((page - start) / size).ceil() - 1.0;
    let back = || (-start / size).floor();
    let (first, last) = match keyword {
        _ if size <= 0.0 => (0.0, 0.0),
        Some("infinite") => (back().min(forward()), forward()),
        Some("down" | "right") => (0.0, forward().max(0.0)),
        Some("up" | "left") => (back().min(0.0), 0.0),
        _ => {
            let count = number(rule, scope)?.trunc();
            (0.0, (count - 1.0).max(0.0))
        }
    };
    Ok((whole(first)?, whole(last)?))
}

/// a tile's index, which is whole
fn whole(index: f64) -> Result<i32, LayoutError> {
    if index.abs() < MAX_INDEX {
        #[expect(
            clippy::cast_possible_truncation,
            reason = "the index is whole and within an i32"
        )]
        let index = index as i32;
        Ok(index)
    } else {
        Err(LayoutError::TooLarge)
    }
}

impl Layout<'_, '_> {
    fn item(
        &mut self,
        item: &Value,
        origin: (f64, f64),
        scope: Scope<'_, '_>,
        depth: usize,
    ) -> Result<(), LayoutError> {
        self.page.charge(1)?;
        let Some(fields) = item.as_object() else {
            return Ok(());
        };
        match fields.get("type").and_then(Value::as_str) {
            Some("group") => self.group(fields, origin, scope, depth),
            Some("path") => self.path(fields, origin, &scope),
            Some("text") => self.text(fields, origin, scope),
            _ => Ok(()),
        }
    }

    fn group(
        &mut self,
        fields: &Map<String, Value>,
        origin: (f64, f64),
        scope: Scope<'_, '_>,
        depth: usize,
    ) -> Result<(), LayoutError> {
        if depth >= MAX_DEPTH {
            return Err(LayoutError::TooLarge);
        }
        let (origin_x, origin_y) = origin;
        let page = self.page;
        let bounds = fields.get("boundingBox").and_then(Value::as_object);
        let x = field(bounds, "x", &scope, 0.0)?;
        let y = field(bounds, "y", &scope, 0.0)?;
        let width = field(bounds, "width", &scope, scope.parent_width)?;
        let height = field(bounds, "height", &scope, scope.parent_height)?;
        let repeat = fields.get("repeat").and_then(Value::as_object);
        let left = origin_x + x;
        let top = origin_y + y;
        let (first_row, last_row) = tiles(
            repeat.and_then(|repeat| repeat.get("rows")),
            top,
            height,
            page.down,
            &scope,
        )?;
        let (first_column, last_column) = tiles(
            repeat.and_then(|repeat| repeat.get("columns")),
            left,
            width,
            page.across,
            &scope,
        )?;
        let rows = f64::from(last_row) - f64::from(first_row) + 1.0;
        let columns = f64::from(last_column) - f64::from(first_column) + 1.0;
        self.tiles = rows.mul_add(columns, self.tiles);
        if self.tiles > MAX_TILES {
            return Err(LayoutError::TooLarge);
        }
        let inside = Scope {
            parent_width: width,
            parent_height: height,
            ..scope
        };
        let children = fields
            .get("children")
            .and_then(Value::as_array)
            .map_or(&[][..], Vec::as_slice);
        for row in first_row..=last_row {
            for column in first_column..=last_column {
                let tile = (
                    f64::from(column).mul_add(width, left),
                    f64::from(row).mul_add(height, top),
                );
                for child in children {
                    self.item(child, tile, inside, depth.saturating_add(1))?;
                }
            }
        }
        Ok(())
    }

    fn path(
        &mut self,
        fields: &Map<String, Value>,
        origin: (f64, f64),
        scope: &Scope<'_, '_>,
    ) -> Result<(), LayoutError> {
        let (origin_x, origin_y) = origin;
        let data = fields
            .get("data")
            .and_then(Value::as_array)
            .map_or(&[][..], Vec::as_slice);
        self.page.charge(data.len())?;
        let mut steps = Vec::new();
        let mut command = None;
        let mut values = data.iter();
        let point = |values: &mut std::slice::Iter<'_, Value>| -> Result<_, LayoutError> {
            let x = number(values.next().ok_or(LayoutError::Malformed)?, scope)?;
            let y = number(values.next().ok_or(LayoutError::Malformed)?, scope)?;
            Ok((narrow(origin_x + x)?, narrow(origin_y + y)?))
        };
        while let Some(value) = values.as_slice().first() {
            let text = value.as_str().unwrap_or_default();
            if let word @ ("M" | "L" | "C" | "Z") = text.trim() {
                self.page.charge(text.len())?;
                values.next();
                command = Some(word);
                if word == "Z" {
                    steps.push(PathStep::Close);
                }
                continue;
            }
            match command {
                Some("M") => {
                    let (x, y) = point(&mut values)?;
                    steps.push(PathStep::MoveTo { x, y });
                    command = Some("L");
                }
                Some("L") => {
                    let (x, y) = point(&mut values)?;
                    steps.push(PathStep::LineTo { x, y });
                }
                Some("C") => {
                    let (x1, y1) = point(&mut values)?;
                    let (x2, y2) = point(&mut values)?;
                    let (x, y) = point(&mut values)?;
                    steps.push(PathStep::CubicTo {
                        x1,
                        y1,
                        x2,
                        y2,
                        x,
                        y,
                    });
                }
                _ => return Err(LayoutError::Malformed),
            }
        }
        if steps.is_empty() {
            return Ok(());
        }
        let width = match fields.get("strokeWidth") {
            Some(width) => {
                let width = number(width, scope)?;
                if width < 0.0 {
                    return Err(LayoutError::Malformed);
                }
                Some(narrow(width)?)
            }
            None => None,
        };
        let color = |key: &str| match fields.get(key).and_then(Value::as_str) {
            Some(name) => self.color(name).map(Some),
            None => Ok(None),
        };
        let dash = match fields.get("strokeDash") {
            Some(Value::Array(lengths)) => lengths
                .iter()
                .map(|length| narrow(number(length, scope)?))
                .collect::<Result<Vec<_>, _>>()?,
            Some(_) => return Err(LayoutError::Malformed),
            None => Vec::new(),
        };
        if dash.iter().any(|length| *length < 0.0)
            || (!dash.is_empty() && dash.iter().sum::<f32>() < MIN_DASH_PATTERN)
        {
            return Err(LayoutError::Malformed);
        }
        if !dash.is_empty() {
            self.page.charge_count(dash_count(&steps, &dash))?;
        }
        let stroke_color = color("strokeColor")?;
        let fill = color("fillColor")?;
        let (stroke_width, stroke) = match width {
            None => (HAIRLINE, Some(stroke_color.unwrap_or(HAIRLINE_GRAY))),
            Some(width) if width > 0.0 => (width, Some(stroke_color.unwrap_or(Rgba::BLACK))),
            Some(_) => (0.0, stroke_color),
        };
        self.grow(steps.len().saturating_add(dash.len()))?;
        self.drawing
            .push_shape(steps, dash, stroke_width, stroke, fill);
        Ok(())
    }

    fn text(
        &mut self,
        fields: &Map<String, Value>,
        origin: (f64, f64),
        scope: Scope<'_, '_>,
    ) -> Result<(), LayoutError> {
        let (origin_x, origin_y) = origin;
        let Some(text) = fields.get("text").and_then(Value::as_str) else {
            return Ok(());
        };
        self.page.charge(text.len())?;
        let font_size = number(
            fields.get("fontSize").ok_or(LayoutError::Malformed)?,
            &scope,
        )?;
        let narrow_size = narrow(font_size)?;
        if narrow_size <= 0.0 {
            return Err(LayoutError::Malformed);
        }
        let bold = fields.get("bold").and_then(Value::as_bool) == Some(true);
        let measured = Scope {
            text_width: Some(font::text_width(text, font_size, bold)),
            ..scope
        };
        let position = fields.get("position").and_then(Value::as_object);
        let x = field(position, "x", &measured, 0.0)?;
        let y = field(position, "y", &measured, 0.0)?;
        let (x, y) = (narrow(origin_x + x)?, narrow(origin_y + y)?);
        self.grow(text.len())?;
        self.drawing.push_text(text, x, y, narrow_size, bold);
        Ok(())
    }

    /// the color `name` stands for: `#rrggbb`, or a constant that is one
    fn color(&self, name: &str) -> Result<Rgba, LayoutError> {
        self.page.charge(name.len())?;
        let name = name.trim();
        if name.starts_with('#') {
            color_of(name)
        } else {
            self.page
                .colors
                .get(name)
                .copied()
                .ok_or(LayoutError::Undefined)
        }
    }

    /// check the drawing has room for `more`
    const fn grow(&self, more: usize) -> Result<(), LayoutError> {
        if self.drawing.size().saturating_add(more) > MAX_SIZE {
            Err(LayoutError::TooLarge)
        } else {
            Ok(())
        }
    }
}

/// the most dash lengths `pattern` lays along `steps`: each piece starts the pattern
/// afresh, and a curve is no longer than the lines through its control points
fn dash_count(steps: &[PathStep], pattern: &[f32]) -> f64 {
    let total = pattern
        .iter()
        .map(|length| f64::from(*length))
        .sum::<f64>()
        .max(f64::from(MIN_DASH_PATTERN));
    let distance = |(from_x, from_y): (f64, f64), (to_x, to_y): (f64, f64)| {
        (to_x - from_x).hypot(to_y - from_y)
    };
    let mut length = 0.0;
    let mut pieces = 1.0;
    let mut start = None;
    let mut at = None;
    for step in steps {
        let (points, count) = match *step {
            PathStep::MoveTo { x, y } => {
                pieces += 1.0;
                at = None;
                start = None;
                ([(x, y); 3], 1)
            }
            PathStep::LineTo { x, y } => ([(x, y); 3], 1),
            PathStep::CubicTo {
                x1,
                y1,
                x2,
                y2,
                x,
                y,
            } => ([(x1, y1), (x2, y2), (x, y)], 3),
            PathStep::Close => {
                pieces += 1.0;
                if let (Some(from), Some(to)) = (at, start) {
                    length += distance(from, to);
                    at = start;
                }
                continue;
            }
        };
        for &(x, y) in points.iter().take(count) {
            let point = (f64::from(x), f64::from(y));
            if let Some(from) = at {
                length += distance(from, point);
            }
            at = Some(point);
            start = start.or(at);
        }
    }
    #[expect(
        clippy::cast_precision_loss,
        reason = "a pattern is far shorter than 2^52"
    )]
    let entries = pattern.len() as f64;
    ((length / total).floor() + pieces) * entries
}
