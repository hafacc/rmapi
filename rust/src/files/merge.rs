//! the merge of two copies of a `.content` file

use crate::crdt::{AuthorError, plan_authors, plan_yield, register_rank};
use crate::files::order::{page_rank, parse_stamp};
use crate::files::{Content, PageList};
use serde_json::{Map, Value};
use std::collections::{BTreeMap, BTreeSet};
use std::error::Error as StdError;
use std::fmt::{self, Display, Formatter};

/// a merged `.content`, and the fields where the later side replaced the other's value
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct ContentMerge<T> {
    pub(crate) content: T,
    pub(crate) overwritten: Vec<String>,
}

/// why two `.content` files of one kind could not be merged
#[derive(Debug)]
#[non_exhaustive]
pub enum ContentMergeError {
    /// the `cPages` author tables cannot be combined
    Authors(AuthorError),
    /// the merge is not a `.content` this crate reads
    Unreadable(crate::error::Cause),
}

impl Display for ContentMergeError {
    fn fmt(&self, formatter: &mut Formatter<'_>) -> fmt::Result {
        match self {
            Self::Authors(_) => formatter.write_str("the cPages author tables cannot be combined"),
            Self::Unreadable(_) => {
                formatter.write_str("the merge is not a .content this crate reads")
            }
        }
    }
}

impl StdError for ContentMergeError {
    fn source(&self) -> Option<&(dyn StdError + 'static)> {
        match self {
            Self::Authors(error) => Some(error),
            Self::Unreadable(cause) => Some(cause.error()),
        }
    }
}

/// why two [`Content`]s could not be merged
#[derive(Debug)]
#[non_exhaustive]
pub enum AnyContentMergeError {
    /// the sides are different kinds of item
    Kinds,
    /// the merge of two of one kind failed
    Merge(ContentMergeError),
}

impl Display for AnyContentMergeError {
    fn fmt(&self, formatter: &mut Formatter<'_>) -> fmt::Result {
        match self {
            Self::Kinds => formatter.write_str("the two sides are different kinds of item"),
            Self::Merge(error) => Display::fmt(error, formatter),
        }
    }
}

impl StdError for AnyContentMergeError {
    fn source(&self) -> Option<&(dyn StdError + 'static)> {
        match self {
            Self::Kinds => None,
            Self::Merge(error) => error.source(),
        }
    }
}

impl From<ContentMergeError> for AnyContentMergeError {
    fn from(error: ContentMergeError) -> Self {
        Self::Merge(error)
    }
}

impl ContentMergeError {
    /// the error of a merge that reads back as another kind of `.content` than its sides
    pub(crate) fn kind_changed() -> Self {
        Self::Unreadable(crate::error::Cause::of(
            <serde_json::Error as serde::de::Error>::custom(
                "the merge reads as another kind of .content",
            ),
        ))
    }
}

impl From<AuthorError> for ContentMergeError {
    fn from(error: AuthorError) -> Self {
        Self::Authors(error)
    }
}

fn stamp_of(register: &Value) -> Option<&str> {
    register.get("timestamp")?.as_str()
}

fn is_register(value: &Value) -> bool {
    stamp_of(value).is_some() && value.get("value").is_some()
}

/// a value's json text
fn text(value: Option<&Value>) -> String {
    value.map_or_default(Value::to_string)
}

/// the newer of two writes to one register
// an unparsed stamp ranks lowest, and equal ranks keep the greater value
fn newer_register<'value>(first: &'value Value, second: &'value Value) -> &'value Value {
    let rank = |register: &Value| {
        let stamp = stamp_of(register).unwrap_or_default();
        let (author, counter) = parse_stamp(stamp).unwrap_or((0, 0));
        (
            register_rank(author, counter),
            text(register.get("value")),
            stamp.to_owned(),
        )
    };
    if rank(second) > rank(first) {
        second
    } else {
        first
    }
}

/// the change the merge keeps when both sides changed an unstamped field
// the side changed later wins, then the greater json text, so sides can swap
fn clash_winner(ours: Option<&Value>, theirs: Option<&Value>, times: (u64, u64)) -> Option<Value> {
    let (ours_at, theirs_at) = times;
    if (theirs_at, text(theirs)) > (ours_at, text(ours)) {
        theirs.cloned()
    } else {
        ours.cloned()
    }
}

/// the later of a page's two `modifed` times
fn later_modified(first: &Value, second: &Value) -> Value {
    let millis = |value: &Value| {
        value
            .as_str()
            .and_then(|text| text.parse::<u64>().ok())
            .unwrap_or(0)
    };
    if (millis(second), text(Some(second))) > (millis(first), text(Some(first))) {
        second.clone()
    } else {
        first.clone()
    }
}

/// the base's value for a field
#[derive(Debug, Clone, Copy)]
enum Base<'value> {
    /// there is no base
    Unknown,
    /// the base lacks the field
    Absent,
    /// the base has it
    Value(&'value Value),
}

impl<'value> Base<'value> {
    fn of(base: Option<&'value Map<String, Value>>, key: &str) -> Self {
        match base {
            None => Base::Unknown,
            Some(base) => base.get(key).map_or(Base::Absent, Base::Value),
        }
    }

    const fn value(self) -> Option<&'value Value> {
        match self {
            Base::Value(value) => Some(value),
            Base::Unknown | Base::Absent => None,
        }
    }

    /// whether a side still holds the base's value
    fn is(self, side: Option<&Value>) -> bool {
        match self {
            Base::Unknown => false,
            Base::Absent => side.is_none(),
            Base::Value(value) => side == Some(value),
        }
    }
}

/// the clashes found so far, and the path of the field being merged
struct Clashes<'content> {
    found: &'content mut Vec<String>,
    path: String,
    // when ours and theirs last changed
    times: (u64, u64),
}

impl Clashes<'_> {
    fn at(&mut self, key: &str) -> Clashes<'_> {
        Clashes {
            found: self.found,
            path: if self.path.is_empty() {
                key.to_owned()
            } else {
                format!("{}/{key}", self.path)
            },
            times: self.times,
        }
    }
}

/// merge an unstamped field three-way, key by key for objects
fn three_way(
    base: Base<'_>,
    ours: Option<&Value>,
    theirs: Option<&Value>,
    clashes: &mut Clashes<'_>,
) -> Option<Value> {
    let empty = Map::new();
    let base_object = match base {
        Base::Unknown => Some(None),
        Base::Absent => Some(Some(&empty)),
        Base::Value(Value::Object(object)) => Some(Some(object)),
        Base::Value(_) => None,
    };
    match (ours, theirs, base_object) {
        _ if ours == theirs => ours.cloned(),
        (Some(Value::Object(one)), Some(Value::Object(other)), Some(base_object)) => Some(
            Value::Object(merge_unstamped(base_object, one, other, clashes)),
        ),
        _ if base.is(ours) => theirs.cloned(),
        _ if base.is(theirs) => ours.cloned(),
        _ => {
            clashes.found.push(clashes.path.clone());
            clash_winner(ours, theirs, clashes.times)
        }
    }
}

fn keys<'map>(maps: impl IntoIterator<Item = &'map Map<String, Value>>) -> BTreeSet<&'map String> {
    maps.into_iter().flat_map(Map::keys).collect()
}

fn merge_unstamped(
    base: Option<&Map<String, Value>>,
    ours: &Map<String, Value>,
    theirs: &Map<String, Value>,
    clashes: &mut Clashes<'_>,
) -> Map<String, Value> {
    let mut out = Map::new();
    for key in keys([ours, theirs]) {
        let merged = three_way(
            Base::of(base, key),
            ours.get(key),
            theirs.get(key),
            &mut clashes.at(key),
        );
        if let Some(value) = merged {
            out.insert(key.clone(), value);
        }
    }
    out
}

/// merge a field that may be a register, keeping the newer write
fn merge_field(
    base: Base<'_>,
    ours: Option<&Value>,
    theirs: Option<&Value>,
    clashes: &mut Clashes<'_>,
) -> Option<Value> {
    match (ours, theirs) {
        (Some(one), Some(other)) if is_register(one) && is_register(other) => {
            Some(newer_register(one, other).clone())
        }
        (Some(one), None) if is_register(one) => Some(one.clone()),
        (None, Some(other)) if is_register(other) => Some(other.clone()),
        _ => three_way(base, ours, theirs, clashes),
    }
}

/// call `visit` with the author and counter of each `"timestamp"` in `map`, at any depth
pub(crate) fn visit_map_stamps(map: &Map<String, Value>, visit: &mut impl FnMut(u64, u64)) {
    let stamp = map.get("timestamp").and_then(Value::as_str);
    if let Some((author, counter)) = stamp.and_then(parse_stamp) {
        visit(author, counter);
    }
    map.values().for_each(|inner| visit_stamps(inner, visit));
}

fn visit_stamps(value: &Value, visit: &mut impl FnMut(u64, u64)) {
    match value {
        Value::Object(map) => visit_map_stamps(map, visit),
        Value::Array(items) => items.iter().for_each(|inner| visit_stamps(inner, visit)),
        _ => {}
    }
}

/// add the author slot of each `"timestamp"` in `map` to `slots`
fn map_stamp_slots(map: &Map<String, Value>, slots: &mut BTreeSet<u16>) {
    visit_map_stamps(map, &mut |author, _| {
        if let Ok(slot) = u16::try_from(author) {
            slots.insert(slot);
        }
    });
}

fn renumber_stamps(value: &mut Value, renames: &BTreeMap<u16, u16>) {
    match value {
        Value::Object(map) => renumber_map_stamps(map, renames),
        Value::Array(items) => items
            .iter_mut()
            .for_each(|inner| renumber_stamps(inner, renames)),
        _ => {}
    }
}

fn renumber_map_stamps(map: &mut Map<String, Value>, renames: &BTreeMap<u16, u16>) {
    let moved = map
        .get("timestamp")
        .and_then(Value::as_str)
        .and_then(|stamp| {
            let (author, counter) = parse_stamp(stamp)?;
            let moved = renames.get(&u16::try_from(author).ok()?)?;
            Some(format!("{moved}:{counter}"))
        });
    if let Some(stamp) = moved {
        map.insert("timestamp".to_owned(), Value::String(stamp));
    }
    map.values_mut()
        .for_each(|inner| renumber_stamps(inner, renames));
}

fn author_rows(page_list: &Map<String, Value>) -> Result<Vec<(u16, String)>, AuthorError> {
    let rows = page_list.get("uuids").and_then(Value::as_array);
    rows.into_iter()
        .flatten()
        .map(|row| {
            let slot = row.get("second").and_then(Value::as_i64).unwrap_or(-1);
            let slot = u16::try_from(slot).map_err(|_| AuthorError::Damaged { author: 0 })?;
            let uuid = row.get("first").and_then(Value::as_str).unwrap_or_default();
            Ok((slot, uuid.to_owned()))
        })
        .collect()
}

fn text_field(value: Option<&Value>) -> &str {
    value.and_then(Value::as_str).unwrap_or_default()
}

fn json_page_rank<'key>(
    page: &'key Value,
    table: &'key BTreeMap<u16, String>,
) -> ((&'key str, &'key str), &'key str) {
    let idx = page.get("idx");
    let rank = page_rank(
        text_field(idx.and_then(|idx| idx.get("value"))),
        parse_stamp(text_field(idx.and_then(|idx| idx.get("timestamp")))).map(|(author, _)| author),
        table,
    );
    (rank, text_field(page.get("id")))
}

fn is_deleted(page: &Value) -> bool {
    page.get("deleted")
        .is_some_and(|deleted| !deleted.is_null())
}

/// sort pages into the tablet's order, with deleted pages last
fn sort_pages(pages: &mut [Value], table: &BTreeMap<u16, String>) {
    pages.sort_by(|left, right| {
        (is_deleted(left), json_page_rank(left, table))
            .cmp(&(is_deleted(right), json_page_rank(right, table)))
    });
}

/// the pages of a page list by id, as a [`PageList`] serializes them
fn pages_by_id(pages: Option<&Value>) -> BTreeMap<String, &Map<String, Value>> {
    pages
        .and_then(Value::as_array)
        .into_iter()
        .flatten()
        .filter_map(|page| {
            let object = page.as_object()?;
            Some((object.get("id")?.as_str()?.to_owned(), object))
        })
        .collect()
}

/// the rows of a page list's author table by lower-case uuid, without their `first` and `second`
fn author_extras(page_list: Option<&Map<String, Value>>) -> BTreeMap<String, Map<String, Value>> {
    page_list
        .and_then(|page_list| page_list.get("uuids"))
        .and_then(Value::as_array)
        .into_iter()
        .flatten()
        .filter_map(|row| {
            let row = row.as_object()?;
            let uuid = row.get("first")?.as_str()?.to_ascii_lowercase();
            let mut extra = row.clone();
            extra.remove("first");
            extra.remove("second");
            Some((uuid, extra))
        })
        .collect()
}

fn merge_page(
    base: Option<&Map<String, Value>>,
    ours: &Map<String, Value>,
    theirs: &Map<String, Value>,
    clashes: &mut Clashes<'_>,
) -> Map<String, Value> {
    let mut out = Map::new();
    for key in keys([ours, theirs]) {
        let (one, other) = (ours.get(key), theirs.get(key));
        let merged = match (key.as_str(), one, other) {
            ("modifed", Some(one), Some(other)) => Some(later_modified(one, other)),
            _ => merge_field(Base::of(base, key), one, other, &mut clashes.at(key)),
        };
        if let Some(value) = merged {
            out.insert(key.clone(), value);
        }
    }
    out
}

/// merge two `cPages`
fn merge_page_lists_json(
    base: Option<&Map<String, Value>>,
    ours: &Map<String, Value>,
    theirs: &Map<String, Value>,
    clashes: &mut Clashes<'_>,
) -> Result<Map<String, Value>, ContentMergeError> {
    let mut used = BTreeSet::new();
    map_stamp_slots(ours, &mut used);
    map_stamp_slots(theirs, &mut used);
    let (our_rows, their_rows) = (author_rows(ours)?, author_rows(theirs)?);
    let plan = plan_authors(&our_rows, &their_rows, &used, u16::MAX)?;
    // one spelling per uuid whichever side is ours, so sides can swap
    let mut spelled: BTreeMap<String, String> = BTreeMap::new();
    for (_, uuid) in our_rows.iter().chain(&their_rows) {
        spelled
            .entry(uuid.to_ascii_lowercase())
            .and_modify(|kept| {
                if uuid < kept {
                    kept.clone_from(uuid);
                }
            })
            .or_insert_with(|| uuid.clone());
    }
    let mut ours = ours.clone();
    let mut theirs = theirs.clone();
    renumber_map_stamps(&mut ours, &plan.ours);
    renumber_map_stamps(&mut theirs, &plan.theirs);
    let base_pages = pages_by_id(base.and_then(|base| base.get("pages")));
    let (base_extras, our_extras, their_extras) = (
        author_extras(base),
        author_extras(Some(&ours)),
        author_extras(Some(&theirs)),
    );
    let (our_pages, their_pages) = (
        pages_by_id(ours.get("pages")),
        pages_by_id(theirs.get("pages")),
    );
    let mut out = Map::new();
    for key in keys([&ours, &theirs]) {
        let (one, other) = (ours.get(key), theirs.get(key));
        let merged = match key.as_str() {
            "uuids" if one.is_some_and(Value::is_array) || other.is_some_and(Value::is_array) => {
                let mut clashes = clashes.at("uuids");
                Some(Value::Array(
                    plan.table
                        .iter()
                        .rev()
                        .map(|(slot, uuid)| {
                            let first = spelled.get(uuid).unwrap_or(uuid);
                            let extra = match (our_extras.get(uuid), their_extras.get(uuid)) {
                                (Some(one), Some(other)) => merge_page(
                                    base_extras.get(uuid),
                                    one,
                                    other,
                                    &mut clashes.at(uuid),
                                ),
                                (one, other) => one.or(other).cloned().unwrap_or_default(),
                            };
                            let mut row = Map::new();
                            row.insert("first".to_owned(), Value::from(first.as_str()));
                            row.insert("second".to_owned(), Value::from(*slot));
                            row.extend(extra);
                            Value::Object(row)
                        })
                        .collect(),
                ))
            }
            "pages" => {
                let mut clashes = clashes.at("pages");
                let ids: BTreeSet<&String> = our_pages.keys().chain(their_pages.keys()).collect();
                let mut pages: Vec<Value> = ids
                    .into_iter()
                    .map(|id| {
                        let merged = match (our_pages.get(id), their_pages.get(id)) {
                            (Some(one), Some(other)) => merge_page(
                                base_pages.get(id).copied(),
                                one,
                                other,
                                &mut clashes.at(id),
                            ),
                            (one, other) => one.or(other).copied().cloned().unwrap_or_default(),
                        };
                        Value::Object(merged)
                    })
                    .collect();
                sort_pages(&mut pages, &plan.table);
                Some(Value::Array(pages))
            }
            _ => merge_field(Base::of(base, key), one, other, &mut clashes.at(key)),
        };
        if let Some(value) = merged {
            out.insert(key.clone(), value);
        }
    }
    Ok(out)
}

/// tags by key, each with its timestamp and entry
fn tag_entries(tags: Option<&Value>, page_tags: bool) -> BTreeMap<String, (f64, Value)> {
    let mut out = BTreeMap::new();
    for entry in tags.and_then(Value::as_array).into_iter().flatten() {
        let name = entry
            .as_str()
            .or_else(|| entry.get("name")?.as_str())
            .unwrap_or_default();
        let key = if page_tags {
            let page = entry
                .get("pageId")
                .and_then(Value::as_str)
                .unwrap_or_default();
            format!("{page}\u{0}{name}")
        } else {
            name.to_owned()
        };
        let stamp = entry
            .get("timestamp")
            .and_then(Value::as_f64)
            .unwrap_or(0.0);
        out.insert(key, (stamp, entry.clone()));
    }
    out
}

/// merge tags as a set with a timestamp per entry
// a tag the base had and a side lacks was removed, unless the other side's is newer
fn merge_tags(
    base: Base<'_>,
    ours: Option<&Value>,
    theirs: Option<&Value>,
    page_tags: bool,
) -> Option<Value> {
    // where only one side changed, keep its order and form
    if ours == theirs || base.is(theirs) {
        return ours.cloned();
    }
    if base.is(ours) {
        return theirs.cloned();
    }
    let present = ours.is_some() || theirs.is_some();
    let base = match base {
        Base::Unknown => None,
        Base::Absent => Some(BTreeMap::new()),
        Base::Value(value) => Some(tag_entries(Some(value), page_tags)),
    };
    let (ours, theirs) = (tag_entries(ours, page_tags), tag_entries(theirs, page_tags));
    let mut kept: Vec<(f64, &String, &Value)> = Vec::new();
    #[expect(
        clippy::needless_collect,
        reason = "the set is what visits a key both sides hold once, and in order"
    )]
    for key in ours.keys().chain(theirs.keys()).collect::<BTreeSet<_>>() {
        let entry = match (ours.get(key), theirs.get(key)) {
            (Some(one), Some(other)) => {
                let rank = |(stamp, entry): &(f64, Value)| (*stamp, entry.to_string());
                Some(if rank(other) > rank(one) { other } else { one })
            }
            (Some(only), None) | (None, Some(only)) => {
                let removed = base
                    .as_ref()
                    .and_then(|base| base.get(key))
                    .is_some_and(|(stamp, _)| only.0 <= *stamp);
                (!removed).then_some(only)
            }
            (None, None) => None,
        };
        if let Some((stamp, entry)) = entry {
            kept.push((*stamp, key, entry));
        }
    }
    kept.sort_by(|(one, first, _), (other, second, _)| {
        one.total_cmp(other).then(first.cmp(second))
    });
    let legacy = kept.iter().all(|(_, _, entry)| entry.is_string());
    present.then(|| {
        Value::Array(
            kept.into_iter()
                .map(|(stamp, _, entry)| match entry {
                    Value::String(name) if !legacy => {
                        serde_json::json!({"name": name, "timestamp": stamp})
                    }
                    _ => entry.clone(),
                })
                .collect(),
        )
    })
}

fn live_pages(content: &Map<String, Value>) -> Option<usize> {
    let pages = content.get("cPages")?.get("pages")?.as_array()?;
    Some(pages.iter().filter(|page| !is_deleted(page)).count())
}

/// a merged document's page count
// counts the merged pages when both sides' counts matched their pages, else merges three-way
fn merged_page_count(
    base: Base<'_>,
    ours: &Map<String, Value>,
    theirs: &Map<String, Value>,
    merged: &Map<String, Value>,
    clashes: &mut Clashes<'_>,
) -> Option<Value> {
    let consistent = |side: &Map<String, Value>| {
        let count = side.get("pageCount").and_then(Value::as_u64);
        count.is_some() && count == live_pages(side).and_then(|live| u64::try_from(live).ok())
    };
    match live_pages(merged) {
        Some(live) if consistent(ours) && consistent(theirs) => Some(Value::from(live)),
        _ => three_way(
            base,
            ours.get("pageCount"),
            theirs.get("pageCount"),
            clashes,
        ),
    }
}

/// the keys a document without `cPages` keeps its pages in
const LEGACY_KEYS: [&str; 4] = [
    "pages",
    "redirectionPageMap",
    "pageCount",
    "originalPageCount",
];

/// the side a merge takes [`LEGACY_KEYS`] from whole, when both changed the `pages` list of a
/// document without `cPages`: the side changed later, as for a field both changed
fn legacy_side<'side>(
    base: Option<&Map<String, Value>>,
    ours: &'side Map<String, Value>,
    theirs: &'side Map<String, Value>,
    clashes: &mut Clashes<'_>,
) -> Option<&'side Map<String, Value>> {
    let (one, other) = (ours.get("pages"), theirs.get("pages"));
    let base_pages = Base::of(base, "pages");
    let both_changed = one != other && !base_pages.is(one) && !base_pages.is(other);
    let legacy = both_changed && !ours.contains_key("cPages") && !theirs.contains_key("cPages");
    legacy.then(|| {
        let clashes = clashes.at("pages");
        clashes.found.push(clashes.path.clone());
        let (ours_at, theirs_at) = clashes.times;
        if (theirs_at, text(other)) > (ours_at, text(one)) {
            theirs
        } else {
            ours
        }
    })
}

fn merge_objects(
    base: Option<&Map<String, Value>>,
    ours: &Map<String, Value>,
    theirs: &Map<String, Value>,
    clashes: &mut Clashes<'_>,
) -> Result<Map<String, Value>, ContentMergeError> {
    let mut out = Map::new();
    let legacy = legacy_side(base, ours, theirs, clashes);
    for key in keys([ours, theirs]) {
        if legacy.is_some() && LEGACY_KEYS.contains(&key.as_str()) {
            continue;
        }
        let base_value = Base::of(base, key);
        let (one, other) = (ours.get(key), theirs.get(key));
        let merged = match (
            key.as_str(),
            one.and_then(Value::as_object),
            other.and_then(Value::as_object),
        ) {
            ("cPages", Some(our_pages), Some(their_pages)) => {
                Some(Value::Object(merge_page_lists_json(
                    base_value.value().and_then(Value::as_object),
                    our_pages,
                    their_pages,
                    &mut clashes.at(key),
                )?))
            }
            ("tags", _, _) => merge_tags(base_value, one, other, false),
            ("pageTags", _, _) => merge_tags(base_value, one, other, true),
            ("pageCount", _, _) => None,
            _ => three_way(base_value, one, other, &mut clashes.at(key)),
        };
        if let Some(value) = merged {
            out.insert(key.clone(), value);
        }
    }
    if let Some(side) = legacy {
        for key in LEGACY_KEYS {
            if let Some(value) = side.get(key) {
                out.insert(key.to_owned(), value.clone());
            }
        }
    } else if ours.contains_key("pageCount") || theirs.contains_key("pageCount") {
        let count = merged_page_count(
            Base::of(base, "pageCount"),
            ours,
            theirs,
            &out,
            &mut clashes.at("pageCount"),
        );
        if let Some(count) = count {
            out.insert("pageCount".to_owned(), count);
        }
    }
    Ok(out)
}

/// the json object of a `.content` or a page list, which each serialize to one
fn to_object<T: serde::Serialize>(value: &T) -> Map<String, Value> {
    match serde_json::to_value(value) {
        Ok(Value::Object(object)) => object,
        Ok(_) | Err(_) => Map::new(),
    }
}

const fn kind(content: &Content) -> u8 {
    match content {
        Content::Folder(_) => 0,
        Content::Document(_) => 1,
        Content::Template(_) => 2,
    }
}

/// one side of a three-way merge: a copy of an item's `.content` and when it last changed
#[derive(Debug, Clone, Copy)]
pub(crate) struct Edited<'content> {
    /// the copy
    pub(crate) content: &'content Content,
    /// when it last changed, in epoch milliseconds
    pub(crate) changed_at: u64,
}

impl<'content> Edited<'content> {
    /// the copy `content`, last changed at `changed_at` in epoch milliseconds
    pub(crate) const fn new(content: &'content Content, changed_at: u64) -> Self {
        Self {
            content,
            changed_at,
        }
    }
}

/// our copy of an item's `.content` merged with the account's, against the copy both started
/// from; where both changed a field, the one changed later wins and is listed in
/// `overwritten`, and page edits keep the account's author numbers
#[cfg(any(feature = "library", test))]
pub(crate) fn merge_three(
    base: Option<&Content>,
    ours: Edited<'_>,
    theirs: Edited<'_>,
) -> Result<ContentMerge<Content>, AnyContentMergeError> {
    if kind(ours.content) == kind(theirs.content) {
        Ok(merge_three_of_a_kind(base, ours, theirs)?)
    } else {
        Err(AnyContentMergeError::Kinds)
    }
}

/// our copy of a json file with no stamped fields merged with the account's, against the
/// copy both started from, key by key; where both changed a key, the side changed later
/// (`times` is ours, then theirs) wins and the key's path is listed in the second value
#[cfg(feature = "library")]
pub(crate) fn merge_unstamped_three(
    base: Option<&Map<String, Value>>,
    ours: &Map<String, Value>,
    theirs: &Map<String, Value>,
    times: (u64, u64),
) -> (Map<String, Value>, Vec<String>) {
    let mut found = Vec::new();
    let merged = merge_unstamped(
        base,
        ours,
        theirs,
        &mut Clashes {
            found: &mut found,
            path: String::new(),
            times,
        },
    );
    (merged, found)
}

/// [`merge_three`] of two copies of one kind
pub(crate) fn merge_three_of_a_kind(
    base: Option<&Content>,
    ours: Edited<'_>,
    theirs: Edited<'_>,
) -> Result<ContentMerge<Content>, ContentMergeError> {
    let yielded = yielded_content(ours.content, theirs.content);
    let ours = Edited {
        content: yielded.as_ref().unwrap_or(ours.content),
        changed_at: ours.changed_at,
    };
    merge_of_a_kind(base, ours, theirs)
}

impl PageList {
    /// merge the account's `theirs` into this page list, as [`Content::merge`] merges pages,
    /// and return the fields both changed
    ///
    /// # Errors
    /// [`ContentMergeError`] if the author tables cannot be combined; the list is left as it
    /// was.
    pub fn merge(&mut self, theirs: &Self) -> Result<crate::files::Overwritten, ContentMergeError> {
        let merged = match yielded_page_list(self, theirs) {
            Some(yielded) => merge_page_lists(&yielded, theirs),
            None => merge_page_lists(self, theirs),
        }?;
        *self = merged.content;
        Ok(crate::files::Overwritten::new(merged.overwritten))
    }
}

/// merge two copies of an item's `.content`, as [`merge_three`] does once our page list's
/// authors yield
#[cfg(any(test, fuzzing))]
pub(crate) fn merge_content(
    base: Option<&Content>,
    ours: Edited<'_>,
    theirs: Edited<'_>,
) -> Result<ContentMerge<Content>, AnyContentMergeError> {
    if kind(ours.content) == kind(theirs.content) {
        Ok(merge_of_a_kind(base, ours, theirs)?)
    } else {
        Err(AnyContentMergeError::Kinds)
    }
}

/// [`merge_content`] of two copies of one kind
fn merge_of_a_kind(
    base: Option<&Content>,
    ours: Edited<'_>,
    theirs: Edited<'_>,
) -> Result<ContentMerge<Content>, ContentMergeError> {
    let times = (ours.changed_at, theirs.changed_at);
    let (ours, theirs) = (ours.content, theirs.content);
    let base = base
        .filter(|base| kind(base) == kind(ours))
        .map(Content::to_object);
    let mut found = Vec::new();
    let merged = merge_objects(
        base.as_ref(),
        &ours.to_object(),
        &theirs.to_object(),
        &mut Clashes {
            found: &mut found,
            path: String::new(),
            times,
        },
    )?;
    let content = ours
        .of_same_kind(merged)
        .map_err(|error| ContentMergeError::Unreadable(crate::error::Cause::of(error)))?
        .ok_or_else(ContentMergeError::kind_changed)?;
    Ok(ContentMerge {
        content,
        overwritten: found,
    })
}

/// merge the page lists of two copies of a document
pub(crate) fn merge_page_lists(
    ours: &PageList,
    theirs: &PageList,
) -> Result<ContentMerge<PageList>, ContentMergeError> {
    let mut found = Vec::new();
    let merged = merge_page_lists_json(
        None,
        &to_object(ours),
        &to_object(theirs),
        &mut Clashes {
            found: &mut found,
            path: "cPages".to_owned(),
            times: (0, 0),
        },
    )?;
    let content = serde_json::from_value(Value::Object(merged))
        .map_err(|error| ContentMergeError::Unreadable(crate::error::Cause::of(error)))?;
    Ok(ContentMerge {
        content,
        overwritten: found,
    })
}

/// `content` with its page list's authors moved to slots that agree with `settled`'s, if any move
fn yielded_content(content: &Content, settled: &Content) -> Option<Content> {
    let page_list = content.as_document()?.page_list()?;
    let settled = settled.as_document()?.page_list()?;
    let yielded = yielded_page_list(page_list, settled)?;
    let mut content = content.clone();
    if let Content::Document(document) = &mut content {
        document.fields_mut().page_list = Some(yielded);
    }
    Some(content)
}

/// `page_list` with its authors moved to slots that agree with a copy others have read, if any
/// move
fn yielded_page_list(page_list: &PageList, settled: &PageList) -> Option<PageList> {
    let wire_of = |page_list: &PageList| match serde_json::to_value(page_list).ok()? {
        Value::Object(wire) => Some(wire),
        _ => None,
    };
    let (mut wire, other) = (wire_of(page_list)?, wire_of(settled)?);
    let used_in = |wire: &Map<String, Value>| {
        let mut used = BTreeSet::new();
        map_stamp_slots(wire, &mut used);
        used
    };
    let (ours, theirs) = (author_rows(&wire).ok()?, author_rows(&other).ok()?);
    let moves =
        plan_yield(&ours, &theirs, &used_in(&wire), &used_in(&other), u16::MAX).unwrap_or_default();
    if moves.is_empty() {
        return None;
    }
    renumber_map_stamps(&mut wire, &moves);
    let mut yielded = serde_json::from_value::<PageList>(Value::Object(wire)).ok()?;
    for row in yielded.authors.iter_mut().flatten() {
        let slot = u16::try_from(row.author).ok();
        if let Some(to) = slot.and_then(|slot| moves.get(&slot)) {
            row.author = i64::from(*to);
        }
    }
    Some(yielded)
}

/// the lowest letter of reMarkable's page index alphabet
#[cfg(feature = "client")]
const LOWEST: u8 = b'a';
/// the highest letter
#[cfg(feature = "client")]
const HIGHEST: u8 = b'z';

/// a new page `idx` between two neighbors, where `None` is an end, if one fits
#[cfg(feature = "client")]
#[must_use]
pub(crate) fn idx_between(left: Option<&str>, right: Option<&str>) -> Option<String> {
    match (left, right) {
        (None, None) => Some("ba".to_owned()),
        (None, Some(right)) => first_below(
            "",
            right,
            1..=right.len().saturating_add(1),
            1..=right.len().saturating_sub(1),
        ),
        (Some(left), None) => Some(count_on(left)),
        (Some(left), Some(right)) if left >= right => None,
        (Some(left), Some(right)) => {
            let longest = right.len().saturating_add(1);
            first_below(left, right, 0..=longest, 1..=longest)
        }
    }
}

/// `count` new page `idx`s in order between two neighbors, where `None` is an end, if they fit
///
/// Those before a neighbor on the right share a start and count on in a suffix of one width, so
/// their length grows with the digits of `count` and not with `count`.
#[cfg(feature = "client")]
#[must_use]
pub(crate) fn idx_run(
    left: Option<&str>,
    right: Option<&str>,
    count: usize,
) -> Option<Vec<String>> {
    let first = idx_between(left, right)?;
    let shared = right.filter(|_| count > 1).and_then(|right| {
        // a suffix on a start of `right` could sort after it
        std::iter::successors(Some(first.clone()), |start| {
            idx_between(Some(start), Some(right))
        })
        .find(|start| !right.starts_with(start.as_str()))
    });
    let Some(start) = shared else {
        let following = |previous: &String| idx_between(Some(previous), right);
        let run: Vec<String> = std::iter::successors(Some(first), following)
            .take(count)
            .collect();
        return (run.len() == count).then_some(run);
    };
    let mut width = 1;
    while SUFFIX_LETTERS
        .checked_pow(width)
        .is_some_and(|fits| fits < count)
    {
        width = width.saturating_add(1);
    }
    let numbered = |number: usize| {
        let mut idx = start.clone();
        idx.extend((0..width).rev().map(|place| {
            let digit = number
                .checked_div(SUFFIX_LETTERS.saturating_pow(place))
                .and_then(|higher| higher.checked_rem(SUFFIX_LETTERS))
                .unwrap_or(0);
            char::from(
                LOWEST
                    .saturating_add(1)
                    .saturating_add(u8::try_from(digit).unwrap_or(0)),
            )
        }));
        idx
    };
    Some((0..count).map(numbered).collect())
}

/// the letters an [`idx_run`] counts in, `b` to `z`, as nothing fits right before an `a`
#[cfg(feature = "client")]
const SUFFIX_LETTERS: usize = 25;

/// the first of `prefix`, `a` `marked` times and `b`, then of `prefix` and `a` `bare` times, that
/// sorts before `right`, which sorts after `prefix`
// fewer `a`s than `right` has after the prefix sort after it, and any count past that sorts
// alike, so a few candidates stand for each run of counts
#[cfg(feature = "client")]
fn first_below(
    prefix: &str,
    right: &str,
    marked: std::ops::RangeInclusive<usize>,
    bare: std::ops::RangeInclusive<usize>,
) -> Option<String> {
    let leading = right.strip_prefix(prefix).map_or(0, |rest| {
        rest.bytes().take_while(|byte| *byte == LOWEST).count()
    });
    let skip = leading.max(*marked.start());
    let marked_tries = [skip, skip.saturating_add(1)]
        .into_iter()
        .filter(|count| marked.contains(count))
        .map(|count| format!("{prefix}{}b", "a".repeat(count)));
    let bare_try = (!bare.is_empty()).then(|| format!("{prefix}{}", "a".repeat(*bare.start())));
    marked_tries
        .chain(bare_try)
        .find(|candidate| candidate.as_str() < right)
}

/// the next index after `left` when nothing follows it, as `bz` gives `ca`
#[cfg(feature = "client")]
fn count_on(left: &str) -> String {
    let bytes = left.as_bytes();
    match bytes
        .iter()
        .rposition(|byte| (LOWEST..HIGHEST).contains(byte))
    {
        Some(at) => {
            let (Some(kept), Some(counted)) = (bytes.get(..at), bytes.get(at)) else {
                return format!("{left}b");
            };
            let mut out = kept.to_vec();
            out.push(counted.saturating_add(1));
            out.resize(bytes.len(), LOWEST);
            String::from_utf8(out).unwrap_or_else(|_| format!("{left}b"))
        }
        None => format!("{left}b"),
    }
}

#[cfg(test)]
mod tests;

#[cfg(test)]
#[cfg(feature = "client")]
mod convergence;
