//! a json file as it was read, and the timed edits made to it since

use crate::entities::FileHash;
use crate::error::{Cause, ValidationError, ValidationErrorKind};
use serde::de::DeserializeOwned;
use serde::{Deserialize, Serialize};
use serde_json::{Map, Value};
use std::borrow::Cow;

/// the fields of a merge that both sides changed to different values, each the path of keys
/// the file names it by, joined by `/`
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Overwritten(Vec<String>);

impl Overwritten {
    /// the fields, from the paths `paths`
    pub(crate) const fn new(paths: Vec<String>) -> Self {
        Self(paths)
    }

    /// add the fields of `later` that are not listed
    #[cfg(feature = "library")]
    pub(crate) fn absorb(&mut self, later: Self) {
        for path in later.0 {
            if !self.0.contains(&path) {
                self.0.push(path);
            }
        }
    }

    /// each field's path
    #[must_use]
    pub fn iter(&self) -> OverwrittenIter<'_> {
        OverwrittenIter(self.0.iter())
    }

    /// the number of fields
    #[must_use]
    pub const fn len(&self) -> usize {
        self.0.len()
    }

    /// whether both sides changed no field to different values
    #[must_use]
    pub const fn is_empty(&self) -> bool {
        self.0.is_empty()
    }
}

impl<'overwritten> IntoIterator for &'overwritten Overwritten {
    type Item = &'overwritten str;
    type IntoIter = OverwrittenIter<'overwritten>;

    fn into_iter(self) -> OverwrittenIter<'overwritten> {
        self.iter()
    }
}

/// the paths of [`Overwritten`]'s fields
#[derive(Debug, Clone)]
pub struct OverwrittenIter<'overwritten>(std::slice::Iter<'overwritten, String>);

impl<'overwritten> Iterator for OverwrittenIter<'overwritten> {
    type Item = &'overwritten str;

    fn next(&mut self) -> Option<&'overwritten str> {
        self.0.next().map(String::as_str)
    }

    fn size_hint(&self) -> (usize, Option<usize>) {
        self.0.size_hint()
    }
}

impl DoubleEndedIterator for OverwrittenIter<'_> {
    fn next_back(&mut self) -> Option<Self::Item> {
        self.0.next_back().map(String::as_str)
    }
}

impl ExactSizeIterator for OverwrittenIter<'_> {}

impl std::iter::FusedIterator for OverwrittenIter<'_> {}

/// one edit of a file of type `F`, which sets one field
pub(crate) trait Change<F>: Clone + PartialEq + std::fmt::Debug {
    /// set the field in `file`
    fn apply(&self, file: &mut F);

    /// whether `self` and `other` set the same field, so the later replaces the earlier
    fn same_field(&self, other: &Self) -> bool;

    /// whether `one` and `other` hold the same value of the field
    fn same_in(&self, one: &F, other: &F) -> bool;

    /// the path of keys the file names the field by, joined by `/`, where `""` names the
    /// whole file
    fn key(&self) -> Cow<'_, str>;

    /// the keys the edit sets besides its own
    fn also(&self) -> &'static [&'static str] {
        &[]
    }

    /// whether `self` and `other` set a key in common, so a merge weighs each by when the
    /// other was made
    fn overlaps(&self, other: &Self) -> bool {
        self.same_field(other) || {
            let (key, other_key) = (self.key(), other.key());
            key == other_key
                || self.also().contains(&&*other_key)
                || other.also().contains(&&*key)
                || self.also().iter().any(|also| other.also().contains(also))
        }
    }

    /// the json text of the field in `file`, or nothing if it has none, as a merge compares
    /// two values changed at the same time
    fn text_in(&self, file: &F) -> String
    where
        F: Serialize,
    {
        field_text(file, &self.key())
    }
}

/// an edit and when it was made, in epoch milliseconds
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub(crate) struct Timed<C> {
    pub(crate) at: u64,
    pub(crate) change: C,
}

/// a file of type `F` as read, and the edits of type `C` made to it since
#[derive(Clone)]
pub(crate) struct Recorded<F, C> {
    /// the version as read
    read: F,
    /// when that version was made, in epoch milliseconds
    read_at: u64,
    /// the hash of the bytes the version as read was read from, or `None` for a file the
    /// item does not have
    read_hash: Option<FileHash>,
    /// the version with the edits made, once there are any
    edited: Option<Box<F>>,
    /// one edit per field, in the order they were last made
    edits: Vec<Timed<C>>,
}

/// the bytes of `file` as the account holds such a file
pub(crate) fn file_bytes<F: Serialize>(file: &F) -> Vec<u8> {
    // every file this crate writes is plain data json holds
    serde_json::to_vec(file).unwrap_or_default()
}

/// `bytes` read as a file of type `F`, where an empty file is `empty`'s
pub(crate) fn parse_file<F: DeserializeOwned>(
    bytes: &[u8],
    empty: Option<fn() -> F>,
) -> Result<F, ValidationError> {
    match empty {
        Some(empty) if bytes.iter().all(u8::is_ascii_whitespace) => Ok(empty()),
        _ => serde_json::from_slice(bytes).map_err(|error| {
            let error = ValidationError::new(ValidationErrorKind::Json(Cause::of(error)));
            match std::str::from_utf8(bytes) {
                Ok(text) => error.with_text(text),
                Err(_) => error,
            }
        }),
    }
}

/// the json text of the top-level key `key` of `file`, or nothing if it has none
pub(crate) fn key_text<F: Serialize>(file: &F, key: &str) -> String {
    match serde_json::to_value(file) {
        Ok(Value::Object(object)) => object.get(key).map_or_default(Value::to_string),
        Ok(_) | Err(_) => String::new(),
    }
}

/// the json text of the field at the `/`-joined path `key` in `file`, or nothing if it has
/// none, as a merge compares two values changed at the same time
pub(crate) fn field_text<F: Serialize>(file: &F, key: &str) -> String {
    let value = serde_json::to_value(file).unwrap_or_default();
    key.split('/')
        .filter(|key| !key.is_empty())
        .try_fold(&value, |value, key| match (value, key.parse::<usize>()) {
            (Value::Array(items), Ok(index)) => items.get(index),
            _ => value.get(key),
        })
        .map_or_default(Value::to_string)
}

impl<F: Clone + PartialEq + Serialize, C: Change<F>> Recorded<F, C> {
    /// `read`, made at `read_at`, read from bytes with the hash `read_hash`, with no edits
    pub(crate) const fn new(read: F, read_at: u64, read_hash: Option<FileHash>) -> Self {
        Self {
            read,
            read_at,
            read_hash,
            edited: None,
            edits: Vec::new(),
        }
    }

    /// `read`, made at `read_at`, as the bytes it is written as, with no edits
    pub(crate) fn made(read: F, read_at: u64) -> Self {
        let hash = FileHash::of(&file_bytes(&read));
        Self::new(read, read_at, Some(hash))
    }

    /// the version as read
    pub(crate) const fn read(&self) -> &F {
        &self.read
    }

    /// the hash of the bytes the version as read was read from, or `None` if the item has no
    /// such file
    #[cfg(feature = "client")]
    pub(crate) const fn read_hash(&self) -> Option<FileHash> {
        self.read_hash
    }

    /// the version with the edits made
    pub(crate) fn current(&self) -> &F {
        self.edited.as_deref().unwrap_or(&self.read)
    }

    /// the version with the edits made, to change without recording an edit
    #[cfg(any(feature = "page", feature = "client", test))]
    pub(crate) fn current_mut(&mut self) -> &mut F {
        match &mut self.edited {
            Some(edited) => edited,
            None => &mut self.read,
        }
    }

    /// the version with the edits made, as a copy apart from the version as read, to make an
    /// edit in place before [`push`](Self::push) records it
    pub(crate) fn edited_mut(&mut self) -> &mut F {
        self.edited
            .get_or_insert_with(|| Box::new(self.read.clone()))
    }

    /// the version with the edits made, taken out
    #[cfg(any(feature = "page", feature = "library"))]
    pub(crate) fn into_current(self) -> F {
        match self.edited {
            Some(edited) => *edited,
            None => self.read,
        }
    }

    /// the edits, each with its time
    pub(crate) fn edits(&self) -> &[Timed<C>] {
        &self.edits
    }

    /// whether the edits change anything from the version as read
    pub(crate) fn changes_anything(&self) -> bool {
        self.edited
            .as_deref()
            .is_some_and(|edited| *edited != self.read)
    }

    /// make `change` and record it, timed now
    pub(crate) fn record(&mut self, change: C) {
        change.apply(self.edited_mut());
        self.push(change);
    }

    /// record `change`, timed now, which the caller already made through
    /// [`edited_mut`](Self::edited_mut)
    pub(crate) fn push(&mut self, change: C) {
        let at = crate::now_millis();
        self.edits
            .retain(|earlier| !earlier.change.same_field(&change));
        self.edits.push(Timed { at, change });
    }

    /// `read`, made at `read_at` and read from `read_hash`, with the edits `edits` that make
    /// it `edited`
    pub(crate) fn rebased(
        read: F,
        (read_at, read_hash): (u64, Option<FileHash>),
        edited: F,
        edits: Vec<Timed<C>>,
    ) -> Self {
        let edited = (!edits.is_empty()).then(|| Box::new(edited));
        Self {
            read,
            read_at,
            read_hash,
            edited,
            edits,
        }
    }

    /// when and from which bytes the version as read was read
    pub(crate) const fn read_from(&self) -> (u64, Option<FileHash>) {
        (self.read_at, self.read_hash)
    }

    /// take the version with the edits made, finished by `finish` as it was written, made at
    /// `written_at` and written as bytes with the hash `hash`, as the version as read, with
    /// no edits
    #[cfg(feature = "client")]
    pub(crate) fn moved_on_current(
        &mut self,
        written_at: u64,
        hash: FileHash,
        finish: impl FnOnce(&mut F),
    ) {
        let mut written = match self.edited.take() {
            Some(edited) => *edited,
            None => self.read.clone(),
        };
        finish(&mut written);
        self.moved_on(written, written_at, hash);
    }

    /// take `written`, made at `written_at` and written as bytes with the hash `hash`, as the
    /// version as read, with no edits
    #[cfg(feature = "client")]
    pub(crate) fn moved_on(&mut self, written: F, written_at: u64, hash: FileHash) {
        self.read = written;
        self.read_at = written_at;
        self.read_hash = Some(hash);
        self.edited = None;
        self.edits.clear();
    }

    /// the edits that still apply on `newer`, a later version with edits of its own, and the
    /// fields both changed
    ///
    /// An edit of a field `newer` holds as read here is kept, and so is a stamped one, which
    /// `always` names, since its value carries stamps a merge orders it by. Of a field both
    /// changed, an edit made after `newer` changed it is kept and an earlier one dropped; at
    /// the same time the greater json text wins, as a sync's merge breaks the tie.
    pub(crate) fn still_applying(
        &self,
        newer: &Self,
        always: impl Fn(&C) -> bool,
    ) -> (Vec<Timed<C>>, Vec<String>) {
        let theirs = newer.current();
        let mut kept = Vec::new();
        let mut overwritten = Vec::new();
        // the version as read with the edits up to this one made, from the first edit weighed
        let mut ours: Option<F> = None;
        for (index, edit) in self.edits.iter().enumerate() {
            if let Some(ours) = &mut ours {
                edit.change.apply(ours);
            }
            let applies = if edit.change.same_in(&self.read, theirs) || always(&edit.change) {
                true
            } else {
                let ours = ours.get_or_insert_with(|| {
                    Self::applied(self.read.clone(), self.edits.get(..=index).unwrap_or(&[]))
                });
                if !edit.change.same_in(ours, theirs) {
                    overwritten.push(edit.change.key().into_owned());
                }
                match edit.at.cmp(&newer.changed_at(&edit.change)) {
                    std::cmp::Ordering::Equal => {
                        edit.change.text_in(ours) > edit.change.text_in(theirs)
                    }
                    order => order.is_gt(),
                }
            };
            if applies {
                kept.push(edit.clone());
            }
        }
        (kept, overwritten)
    }

    /// this file's edits put on `newer`, a later version of the same file, in place: an edit
    /// of a field `newer` left as read here is kept, and of a field both changed, the later
    /// edit wins; `always` names the edits always kept, and the fields both changed are
    /// returned
    pub(crate) fn merge_onto(&mut self, newer: &Self, always: impl Fn(&C) -> bool) -> Overwritten {
        self.merge_onto_fitting(newer, always, |_, _| true)
    }

    /// [`merge_onto`](Self::merge_onto), dropping each edit that `fits` refuses on the file
    /// as the edits before it left it, and returning the field of each dropped as both changed
    pub(crate) fn merge_onto_fitting(
        &mut self,
        newer: &Self,
        always: impl Fn(&C) -> bool,
        fits: impl Fn(&C, &F) -> bool,
    ) -> Overwritten {
        let (kept, mut overwritten) = self.still_applying(newer, always);
        let read = newer.read().clone();
        let mut edited = read.clone();
        let mut edits = Vec::new();
        for edit in newer.with_kept(kept) {
            if fits(&edit.change, &edited) {
                edit.change.apply(&mut edited);
                edits.push(edit);
            } else {
                let key = edit.change.key().into_owned();
                if !overwritten.contains(&key) {
                    overwritten.push(key);
                }
            }
        }
        *self = Self::rebased(read, newer.read_from(), edited, edits);
        Overwritten::new(overwritten)
    }

    /// this file with every edit made later than `now` dated `now`, so a clock ahead weighs
    /// its edits as made now
    #[cfg(feature = "library")]
    pub(crate) fn capped_at(&self, now: u64) -> Self {
        let mut capped = self.clone();
        for edit in &mut capped.edits {
            edit.at = edit.at.min(now);
        }
        capped
    }

    /// when a key `change` sets last changed here: at the latest edit of one, or when the
    /// version as read was made
    fn changed_at(&self, change: &C) -> u64 {
        self.edits
            .iter()
            .filter(|edit| edit.change.overlaps(change))
            .map(|edit| edit.at)
            .max()
            .unwrap_or(self.read_at)
    }

    /// when anything here last changed
    #[cfg(feature = "page")]
    pub(crate) fn last_changed_at(&self) -> u64 {
        self.edits
            .iter()
            .map(|edit| edit.at)
            .fold(self.read_at, u64::max)
    }

    /// these edits, with each of `kept` in place of one of the same field
    pub(crate) fn with_kept(&self, kept: Vec<Timed<C>>) -> Vec<Timed<C>> {
        let mut edits = self.edits.clone();
        for edit in kept {
            edits.retain(|earlier| !earlier.change.same_field(&edit.change));
            edits.push(edit);
        }
        edits
    }

    /// `file` with `edits` made
    pub(crate) fn applied(mut file: F, edits: &[Timed<C>]) -> F {
        for edit in edits {
            edit.change.apply(&mut file);
        }
        file
    }
}

// the hash says only how the bytes read were spelled, so it tells no two files apart
impl<F: Clone + PartialEq + Serialize, C: Change<F>> PartialEq for Recorded<F, C> {
    fn eq(&self, other: &Self) -> bool {
        self.read == other.read
            && self.read_at == other.read_at
            && self.edits == other.edits
            && self.current() == other.current()
    }
}

impl<F: std::fmt::Debug, C: std::fmt::Debug> std::fmt::Debug for Recorded<F, C> {
    fn fmt(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        formatter
            .debug_struct("Recorded")
            .field("read", &self.read)
            .field("read_at", &self.read_at)
            .field("edits", &self.edits)
            .finish_non_exhaustive()
    }
}

/// what serde saves of a [`Recorded`]
#[derive(Serialize, Deserialize)]
struct RecordedState<F, C> {
    read: F,
    read_at: u64,
    read_hash: Option<FileHash>,
    edited: Option<F>,
    edits: Vec<Timed<C>>,
}

impl<F: Serialize, C: Serialize> Serialize for Recorded<F, C> {
    fn serialize<S: serde::Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        let state = RecordedState {
            read: &self.read,
            read_at: self.read_at,
            read_hash: self.read_hash,
            edited: self.edited.as_deref(),
            edits: self
                .edits
                .iter()
                .map(|edit| Timed {
                    at: edit.at,
                    change: &edit.change,
                })
                .collect(),
        };
        state.serialize(serializer)
    }
}

impl<'de, F: Deserialize<'de>, C: Deserialize<'de>> Deserialize<'de> for Recorded<F, C> {
    fn deserialize<D: serde::Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
        let state = RecordedState::<F, C>::deserialize(deserializer)?;
        Ok(Self {
            read: state.read,
            read_at: state.read_at,
            read_hash: state.read_hash,
            edited: state.edited.map(Box::new),
            edits: state.edits,
        })
    }
}

/// `file` with its key `key` set to `value`, or removed for `None`, as its json holds it: a
/// key a field names sets the field, and any other is kept in its `extra`
pub(crate) fn set_key<F: Serialize + DeserializeOwned>(
    file: &F,
    key: &str,
    value: Option<&Value>,
) -> Result<F, ValidationError> {
    let mut object = match serde_json::to_value(file) {
        Ok(Value::Object(object)) => object,
        Ok(_) | Err(_) => Map::new(),
    };
    set_extra(&mut object, key, value);
    serde_json::from_value(Value::Object(object))
        .map_err(|error| ValidationError::new(ValidationErrorKind::Json(Cause::of(error))))
}

/// set the key `key` of `extra` to `value`, or remove it for `None`
pub(crate) fn set_extra(extra: &mut Map<String, Value>, key: &str, value: Option<&Value>) {
    match value {
        Some(value) => {
            extra.insert(key.to_owned(), value.clone());
        }
        None => {
            extra.shift_remove(key);
        }
    }
}

/// a change enum of a file's edits and its [`Change`] impl
///
/// Each plain row is a variant that sets one field of the file, named by one key. Each
/// custom row is a variant whose `apply`, `same_field`, `same_in` and `key` are written out,
/// with `also`, the other keys it sets, if any. Every enum gets an `Extra` variant for any
/// key of the file, the same field as the row that sets only that key.
macro_rules! changes {
    (
        $(#[$meta:meta])*
        $vis:vis enum $change:ident of $fields:ty {
            $($(#[$plain_meta:meta])* $plain:ident($field:ident: $type:ty) = $key:expr,)*
        }
        $(custom {
            $($(#[$custom_meta:meta])* $custom:ident($custom_type:ty) {
                apply($apply_value:ident, $apply_file:ident) => $apply:expr,
                same_field($first:ident, $second:ident) => $same_field:expr,
                same_in($in_value:ident, $one:ident, $other:ident) => $same_in:expr,
                key($key_value:ident) => $custom_key:expr,
                $(also => $also:expr,)?
            })*
        })?
    ) => {
        $(#[$meta])*
        #[derive(Debug, Clone, PartialEq, serde::Serialize, serde::Deserialize)]
        $vis enum $change {
            $($(#[$plain_meta])* $plain($type),)*
            $($($(#[$custom_meta])* $custom($custom_type),)*)?
            /// a key of `extra` set, or removed for `None`
            Extra(String, Option<serde_json::Value>),
        }

        impl $change {
            /// the edit that sets the key `key` of `extra`, or removes it for `None`
            pub(crate) const fn extra(key: String, value: Option<serde_json::Value>) -> Self {
                Self::Extra(key, value)
            }
        }

        impl $crate::files::recorded::Change<$fields> for $change {
            fn apply(&self, file: &mut $fields) {
                match self {
                    $(Self::$plain(value) => file.$field.clone_from(value),)*
                    $($(Self::$custom($apply_value) => {
                        let $apply_file = file;
                        $apply
                    })*)?
                    Self::Extra(key, value) => {
                        // a value the file no longer takes, such as one for a field of
                        // another type, leaves it as it is
                        if let Ok(set) =
                            $crate::files::recorded::set_key(&*file, key, value.as_ref())
                        {
                            *file = set;
                        }
                    }
                }
            }

            fn same_field(&self, other: &Self) -> bool {
                use $crate::files::recorded::Change;
                match (self, other) {
                    (Self::Extra(key, _), Self::Extra(other, _)) => key == other,
                    $($((Self::$custom($first), Self::$custom($second)) => $same_field,)*)?
                    (Self::Extra(key, _), other) | (other, Self::Extra(key, _)) => {
                        Change::<$fields>::also(other).is_empty()
                            && Change::<$fields>::key(other) == key.as_str()
                    }
                    _ => std::mem::discriminant(self) == std::mem::discriminant(other),
                }
            }

            fn same_in(&self, one: &$fields, other: &$fields) -> bool {
                match self {
                    $(Self::$plain(_) => one.$field == other.$field,)*
                    $($(Self::$custom($in_value) => {
                        let ($one, $other) = (one, other);
                        $same_in
                    })*)?
                    Self::Extra(key, _) => {
                        $crate::files::recorded::key_text(one, key)
                            == $crate::files::recorded::key_text(other, key)
                    }
                }
            }

            fn key(&self) -> std::borrow::Cow<'_, str> {
                match self {
                    $(Self::$plain(_) => std::borrow::Cow::Borrowed($key),)*
                    $($(Self::$custom($key_value) => $custom_key.into(),)*)?
                    Self::Extra(key, _) => std::borrow::Cow::Borrowed(key),
                }
            }

            fn also(&self) -> &'static [&'static str] {
                match self {
                    $($($(Self::$custom(_) => $also,)?)*)?
                    _ => &[],
                }
            }

            fn text_in(&self, file: &$fields) -> String {
                match self {
                    Self::Extra(key, _) => $crate::files::recorded::key_text(file, key),
                    _ => $crate::files::recorded::field_text(file, &self.key()),
                }
            }
        }
    };
}
pub(crate) use changes;

/// the methods every recorded file type shares, on a type with a `file` field holding a
/// [`Recorded`] of `$fields` and `$change`
macro_rules! recorded_file {
    ($file:ident, $fields:ty, $change:ident) => {
        impl $file {
            /// the fields with the edits made
            pub(crate) fn fields(&self) -> &$fields {
                self.file.current()
            }

            /// whether an edit changes the file from the version as read
            #[must_use]
            pub fn has_edits(&self) -> bool {
                self.file.changes_anything()
            }

            /// the file with its edits made, as the account holds it
            #[must_use]
            pub fn to_bytes(&self) -> Vec<u8> {
                $crate::files::recorded::file_bytes(self.fields())
            }

            /// every key this crate does not read
            #[must_use]
            pub fn extra(&self) -> &serde_json::Map<String, serde_json::Value> {
                &self.fields().extra
            }

            /// set the key `key` of the file to `value`, where a key this crate reads sets
            /// its field and any other is kept in [`extra`](Self::extra)
            ///
            /// A key that would make the file another kind's, such as `templateVersion` on a
            /// document's `.content`, is kept in `extra` but not written.
            ///
            /// # Warning
            /// A key this crate reads is written as given, past the rules its own setter
            /// keeps, so it can leave the file at odds with itself, such as a `pageCount` that
            /// does not count the pages listed. Prefer the field's own setter.
            ///
            /// # Errors
            /// [`ValidationError`](crate::ValidationError) if `value` is not a value of the
            /// field `key` names; the file is left as it was.
            pub fn set_extra(
                &mut self,
                key: impl Into<String>,
                value: serde_json::Value,
            ) -> Result<&mut Self, $crate::ValidationError> {
                self.set_key(key.into(), Some(value))
            }

            /// remove the key `key` of the file, where a key this crate reads clears its field,
            /// or sets it to what a file without the key reads it as
            ///
            /// # Warning
            /// As for [`set_extra`](Self::set_extra).
            ///
            /// # Errors
            /// [`ValidationError`](crate::ValidationError) if `key` names a field the file
            /// must have; the file is left as it was.
            pub fn remove_extra(
                &mut self,
                key: &str,
            ) -> Result<&mut Self, $crate::ValidationError> {
                self.set_key(key.to_owned(), None)
            }

            /// set or remove the key `key`, as [`set_extra`](Self::set_extra) and
            /// [`remove_extra`](Self::remove_extra) do
            fn set_key(
                &mut self,
                key: String,
                value: Option<serde_json::Value>,
            ) -> Result<&mut Self, $crate::ValidationError> {
                let set = $crate::files::recorded::set_key(self.fields(), &key, value.as_ref())?;
                *self.file.edited_mut() = set;
                self.file.push($change::extra(key, value));
                Ok(self)
            }
        }

        impl std::fmt::Debug for $file {
            fn fmt(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
                formatter
                    .debug_struct(stringify!($file))
                    .field("fields", self.fields())
                    .field("edits", &self.file.edits())
                    .finish_non_exhaustive()
            }
        }
    };
}
pub(crate) use recorded_file;
