//! the blobs a client has read or sent

use crate::entities::FileHash;
use bytes::Bytes;
use lru::LruCache;
use serde::{Deserialize, Serialize};

/// the format of a dump this build reads and writes
const CACHE_VERSION: u32 = 2;

/// what is known about one hash
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) enum Cached {
    /// the contents of a small text blob, as utf-8
    Text(Bytes),
    /// a large blob the server holds, so an upload can be skipped
    Exists,
}

impl Cached {
    /// the size counted against the bound, including the key
    const fn chars(&self) -> usize {
        let value = match self {
            Self::Text(text) => text.len(),
            Self::Exists => 0,
        };
        crate::hash::HASH_LEN.saturating_add(value)
    }
}

/// the entries of a cache, as a dump and a library's snapshot hold them
#[derive(Debug, Clone, Default, Serialize, Deserialize)]
pub(crate) struct CacheDump {
    /// every entry, from the least recently used to the most
    entries: Vec<Dumped>,
}

/// a dump with the format it was written in
#[derive(Serialize, Deserialize)]
struct VersionedDump {
    version: u32,
    #[serde(flatten)]
    dump: CacheDump,
}

/// one entry of a dump
#[derive(Debug, Clone, Serialize, Deserialize)]
struct Dumped {
    hash: FileHash,
    /// the blob's text, or absent for a blob only known to exist
    #[serde(default, skip_serializing_if = "Option::is_none")]
    text: Option<DumpedText>,
}

/// a blob's text, written as a string
#[derive(Debug, Clone)]
struct DumpedText(Bytes);

impl Serialize for DumpedText {
    fn serialize<S: serde::Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        serializer.serialize_str(&String::from_utf8_lossy(&self.0))
    }
}

impl<'de> Deserialize<'de> for DumpedText {
    fn deserialize<D: serde::Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
        String::deserialize(deserializer).map(|text| Self(text.into()))
    }
}

/// a least-recently-used cache of blobs by hash, bounded by total character count
#[derive(Debug)]
pub(crate) struct BlobCache {
    entries: LruCache<FileHash, Cached>,
    chars: usize,
    max_chars: usize,
}

impl BlobCache {
    pub(crate) fn new(max_chars: usize) -> Self {
        Self {
            entries: LruCache::unbounded(),
            chars: 0,
            max_chars,
        }
    }

    pub(crate) fn get(&mut self, hash: &FileHash) -> Option<&Cached> {
        self.entries.get(hash)
    }

    /// record `entry`, unless text is already held for `hash`
    pub(crate) fn insert(&mut self, hash: FileHash, entry: Cached) {
        if entry == Cached::Exists && matches!(self.entries.peek(&hash), Some(Cached::Text(_))) {
            return;
        }
        self.remove(&hash);
        self.chars = self.chars.saturating_add(entry.chars());
        self.entries.put(hash, entry);
        // never evict what was just written, so one oversized blob is still cached
        while self.chars > self.max_chars && self.entries.len() > 1 {
            let Some((_, evicted)) = self.entries.pop_lru() else {
                break;
            };
            self.chars = self.chars.saturating_sub(evicted.chars());
        }
    }

    pub(crate) fn contains(&self, hash: &FileHash) -> bool {
        self.entries.contains(hash)
    }

    pub(crate) fn remove(&mut self, hash: &FileHash) -> bool {
        let Some(entry) = self.entries.pop(hash) else {
            return false;
        };
        self.chars = self.chars.saturating_sub(entry.chars());
        true
    }

    #[cfg(any(feature = "client", test))]
    pub(crate) fn retain(&mut self, keep: impl Fn(&FileHash) -> bool) {
        let doomed: Vec<FileHash> = self
            .entries
            .iter()
            .map(|(hash, _)| *hash)
            .filter(|hash| !keep(hash))
            .collect();
        for hash in doomed {
            self.remove(&hash);
        }
    }

    /// the most characters of text the cache holds
    pub(crate) const fn max_chars(&self) -> usize {
        self.max_chars
    }

    pub(crate) fn clear(&mut self) {
        self.entries.clear();
        self.chars = 0;
    }

    #[cfg(test)]
    pub(crate) fn hashes(&self) -> Vec<FileHash> {
        self.entries.iter().map(|(hash, _)| *hash).collect()
    }

    /// every entry, sharing each text with the cache
    pub(crate) fn entries(&self) -> CacheDump {
        // the cache lists the most recently used first, and loading puts each back as the newest
        let entries = self
            .entries
            .iter()
            .rev()
            .map(|(hash, entry)| Dumped {
                hash: *hash,
                text: match entry {
                    Cached::Text(value) => Some(DumpedText(value.clone())),
                    Cached::Exists => None,
                },
            })
            .collect();
        CacheDump { entries }
    }

    pub(crate) fn dump(&self) -> String {
        let dump = VersionedDump {
            version: CACHE_VERSION,
            dump: self.entries(),
        };
        serde_json::to_string(&dump).unwrap_or_else(|_| String::new())
    }

    /// rebuild a cache from a [`dump`](BlobCache::dump), or return `None` if it cannot be read
    pub(crate) fn load(dump: &str, max_chars: usize) -> Option<Self> {
        let VersionedDump { version, dump } = serde_json::from_str(dump).ok()?;
        (version == CACHE_VERSION).then(|| Self::of(dump, max_chars))
    }

    /// rebuild a cache from its entries
    pub(crate) fn of(dump: CacheDump, max_chars: usize) -> Self {
        let mut cache = Self::new(max_chars);
        for Dumped { hash, text } in dump.entries {
            match text {
                Some(DumpedText(text)) if stored_under(&text, hash) => {
                    cache.insert(hash, Cached::Text(text));
                }
                // a damaged dump, whose text a read would hand back as the blob's
                Some(_) => {}
                None => cache.insert(hash, Cached::Exists),
            }
        }
        cache
    }
}

/// whether `text` is the blob stored under `hash`, or the schema 3 index stored there
fn stored_under(text: &[u8], hash: FileHash) -> bool {
    FileHash::of(text) == hash
        || std::str::from_utf8(text)
            .ok()
            .and_then(crate::raw::index::schema3_address)
            .is_some_and(|address| address == hash)
}

#[cfg(test)]
mod tests {
    use super::{BlobCache, Cached};
    use crate::entities::FileHash;

    /// a distinct hash per seed
    fn hash(seed: u8) -> FileHash {
        FileHash::of(&[seed])
    }

    fn text(value: &str) -> Cached {
        Cached::Text(value.to_owned().into())
    }

    /// the size of a key and a three-character value
    const SMALL: usize = crate::hash::HASH_LEN + 3;

    #[test]
    fn holds_what_it_was_given() {
        let mut cache = BlobCache::new(1024);
        cache.insert(hash(1), text("one"));
        cache.insert(hash(2), Cached::Exists);
        assert_eq!(cache.get(&hash(1)), Some(&text("one")));
        assert_eq!(cache.get(&hash(2)), Some(&Cached::Exists));
        assert_eq!(cache.get(&hash(3)), None);
        assert!(cache.contains(&hash(2)));
    }

    #[test]
    fn evicts_the_least_recently_used() {
        let mut cache = BlobCache::new(2 * SMALL);
        cache.insert(hash(1), text("123"));
        cache.insert(hash(2), text("456"));
        // reading the first makes the second the eviction candidate
        assert!(cache.get(&hash(1)).is_some());
        cache.insert(hash(3), text("789"));
        assert!(cache.contains(&hash(1)));
        assert!(!cache.contains(&hash(2)));
        assert!(cache.contains(&hash(3)));
    }

    #[test]
    fn keeps_a_single_oversized_entry() {
        let mut cache = BlobCache::new(4);
        cache.insert(hash(1), text(&"a".repeat(100)));
        assert!(cache.contains(&hash(1)));
    }

    #[test]
    fn an_existence_note_never_displaces_cached_text() {
        let mut cache = BlobCache::new(1024);
        cache.insert(hash(1), text("one"));
        cache.insert(hash(1), Cached::Exists);
        assert_eq!(cache.get(&hash(1)), Some(&text("one")));
    }

    #[test]
    fn removing_frees_the_space_it_took() {
        let mut cache = BlobCache::new(2 * SMALL);
        cache.insert(hash(1), text("123"));
        assert!(cache.remove(&hash(1)));
        assert!(!cache.remove(&hash(1)));
        cache.insert(hash(2), text("456"));
        cache.insert(hash(3), text("789"));
        assert!(cache.contains(&hash(2)));
        assert!(cache.contains(&hash(3)));
    }

    #[test]
    fn retain_keeps_only_what_is_named() {
        let mut cache = BlobCache::new(1024);
        cache.insert(hash(1), Cached::Exists);
        cache.insert(hash(2), Cached::Exists);
        cache.retain(|candidate| *candidate == hash(1));
        assert!(cache.contains(&hash(1)));
        assert!(!cache.contains(&hash(2)));
    }

    #[test]
    fn round_trips_a_dump() {
        let mut cache = BlobCache::new(1024);
        let one = FileHash::of(b"one");
        cache.insert(one, text("one"));
        cache.insert(hash(2), Cached::Exists);
        let mut loaded = BlobCache::load(&cache.dump(), 1024).unwrap();
        assert_eq!(loaded.get(&one), Some(&text("one")));
        assert_eq!(loaded.get(&hash(2)), Some(&Cached::Exists));
        assert_eq!(loaded.hashes().len(), 2);
    }

    #[test]
    fn drops_dumped_text_that_is_not_the_blob_of_its_hash() {
        let mut cache = BlobCache::new(1024);
        cache.insert(hash(1), text("one"));
        cache.insert(hash(2), Cached::Exists);
        let mut loaded = BlobCache::load(&cache.dump(), 1024).unwrap();
        assert_eq!(loaded.get(&hash(1)), None);
        assert_eq!(loaded.get(&hash(2)), Some(&Cached::Exists));
    }

    #[test]
    fn refuses_a_dump_it_cannot_read() {
        assert!(BlobCache::load("not json", 1024).is_none());
        assert!(BlobCache::load(r#"{"version":99,"entries":[]}"#, 1024).is_none());
        assert!(BlobCache::load(r#"{"version":2,"entries":[{"hash":"nope"}]}"#, 1024).is_none());
        assert!(BlobCache::load(r#"{"version":2,"entries":[]}"#, 1024).is_some());
    }

    #[test]
    fn a_reloaded_dump_evicts_in_the_order_of_use_it_was_saved_with() {
        let (first, third) = (FileHash::of(b"123"), FileHash::of(b"789"));
        let mut cache = BlobCache::new(1024);
        cache.insert(first, text("123"));
        cache.insert(hash(2), Cached::Exists);
        cache.insert(third, text("789"));
        // the first is now the most recently used, and the existence note the least
        assert!(cache.get(&first).is_some());
        let order = cache.hashes();
        assert_eq!(order, [first, third, hash(2)]);

        let room = 2 * SMALL + crate::hash::HASH_LEN;
        let mut loaded = BlobCache::load(&cache.dump(), room).unwrap();
        assert_eq!(loaded.hashes(), order, "the order of use came back");
        assert_eq!(
            BlobCache::load(&loaded.dump(), room).unwrap().hashes(),
            order
        );
        // room for two texts, so the two least recently used go
        loaded.insert(hash(4), text("abc"));
        assert!(!loaded.contains(&hash(2)) && !loaded.contains(&third));
        assert!(
            loaded.contains(&first),
            "the first written was the last used"
        );
    }

    #[test]
    fn clearing_resets_the_bound() {
        let mut cache = BlobCache::new(SMALL);
        cache.insert(hash(1), text("123"));
        cache.clear();
        assert!(!cache.contains(&hash(1)));
        cache.insert(hash(2), text("456"));
        assert!(cache.contains(&hash(2)));
    }
}
