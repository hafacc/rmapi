//! notebooks in the fake account, stores that misbehave, and a runtime for a property test

use super::register;
use crate::coalesce::YieldNow;
use crate::entities::{FileHash, ItemId, ItemKind, PageId, Parent};
use crate::fake::{FakeCloud, Unreachable, id};
use crate::files::Metadata;
use crate::platform::{Blob, MemoryStore, Store};
use bytes::Bytes;
use serde_json::{Value, json};
use std::collections::HashSet;
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};

/// the uuid of the tablet that wrote the notebooks made here
const TABLET: &str = "495ba59f-c943-2b5c-b455-3682f6948906";

/// run a future on a runtime of its own whose time moves only when everything waits, for a
/// property test
pub(crate) fn block_on<T>(future: impl Future<Output = T>) -> T {
    tokio::runtime::Builder::new_current_thread()
        .enable_time()
        .start_paused(true)
        .build()
        .expect("a runtime")
        .block_on(future)
}

/// a notebook's `.content` as the tablet writes it, listing `pages` in order
pub(crate) fn notebook(pages: &[&str]) -> Value {
    let listed: Vec<Value> = pages
        .iter()
        .zip(b'a'..)
        .zip(2..)
        .map(|((page, letter), counter)| {
            let stamp = format!("1:{counter}");
            json!({
                "id": PageId::named(page),
                "idx": register(&stamp, &json!(format!("b{}", char::from(letter)))),
                "template": register(&stamp, &json!("Blank")),
            })
        })
        .collect();
    json!({
        "coverPageNumber": -1,
        "documentMetadata": {},
        "extraMetadata": {},
        "fileType": "notebook",
        "fontName": "",
        "lineHeight": -1,
        "orientation": "portrait",
        "pageCount": pages.len(),
        "textAlignment": "justify",
        "textScale": 1,
        "cPages": {
            "lastOpened": register("1:1", &json!(pages.first())),
            "original": register("0:0", &json!(-1)),
            "pages": listed,
            "uuids": [{"first": TABLET, "second": 1}],
        },
    })
}

/// put a notebook in the account, with `.rm` files for the pages that have one
pub(crate) fn insert_notebook(
    cloud: &FakeCloud,
    label: &str,
    pages: &[(&str, Option<Vec<u8>>)],
) -> ItemId {
    let doc = id(label);
    let listed: Vec<&str> = pages.iter().map(|(page, _)| *page).collect();
    let metadata = Metadata::new_item_at(label, Parent::Root, ItemKind::Document, 1_000);
    let mut files = vec![
        (format!("{doc}.metadata"), metadata.to_bytes()),
        (
            format!("{doc}.content"),
            serde_json::to_vec(&notebook(&listed)).unwrap(),
        ),
    ];
    for (page, bytes) in pages {
        if let Some(bytes) = bytes {
            let page = PageId::named(page);
            files.push((format!("{doc}/{page}.rm"), bytes.clone()));
        }
    }
    cloud.insert_files(doc.text().as_str(), &files);
    doc
}

/// a memory store that signals and then yields once, after storing a blob `slow` picks
#[derive(Debug)]
pub(crate) struct SlowStore {
    blobs: MemoryStore<Unreachable>,
    stored: Arc<AtomicBool>,
    slow: fn(&Blob) -> bool,
}

impl SlowStore {
    /// a store that sets `stored` and yields after a put of a blob `slow` picks
    pub(crate) fn new(stored: Arc<AtomicBool>, slow: fn(&Blob) -> bool) -> Self {
        Self {
            blobs: MemoryStore::new(),
            stored,
            slow,
        }
    }
}

impl Store for SlowStore {
    type Error = Unreachable;

    async fn has(&self, hashes: &[FileHash]) -> Result<Vec<bool>, Unreachable> {
        self.blobs.has(hashes).await
    }

    async fn get(&self, hash: FileHash) -> Result<Option<Bytes>, Unreachable> {
        self.blobs.get(hash).await
    }

    async fn put(&self, blobs: &[Blob]) -> Result<(), Unreachable> {
        self.blobs.put(blobs).await?;
        if blobs.iter().any(self.slow) {
            self.stored.store(true, Ordering::SeqCst);
            YieldNow::new().await;
        }
        Ok(())
    }

    async fn retain(&self, keep: &HashSet<FileHash>) -> Result<(), Unreachable> {
        self.blobs.retain(keep).await
    }

    async fn clear(&self) -> Result<(), Unreachable> {
        self.blobs.clear().await
    }
}

/// a memory store whose reads or writes fail while a test says so
#[derive(Debug, Default)]
pub(crate) struct FaultyStore {
    pub(crate) blobs: MemoryStore<Unreachable>,
    failing_reads: AtomicBool,
    failing_gets: AtomicBool,
    failing_writes: AtomicBool,
    answering_short: AtomicBool,
    /// how many calls to `has` and `put` were made
    pub(crate) calls: AtomicUsize,
}

impl FaultyStore {
    /// a store whose every call fails
    pub(crate) fn broken() -> Self {
        let store = Self::default();
        store.fail_reads(true);
        store.fail_writes(true);
        store
    }

    /// fail every `has` and `get` from here on, or stop failing them
    pub(crate) fn fail_reads(&self, failing: bool) {
        self.failing_reads.store(failing, Ordering::SeqCst);
    }

    /// fail every `get` from here on, while `has` still answers, or stop failing them
    pub(crate) fn fail_gets(&self, failing: bool) {
        self.failing_gets.store(failing, Ordering::SeqCst);
    }

    /// fail every `put` and `retain` from here on, or stop failing them
    pub(crate) fn fail_writes(&self, failing: bool) {
        self.failing_writes.store(failing, Ordering::SeqCst);
    }

    /// answer every `has` with no answers from here on, or stop
    pub(crate) fn answer_short(&self, short: bool) {
        self.answering_short.store(short, Ordering::SeqCst);
    }

    fn reads(&self) -> Result<(), Unreachable> {
        if self.failing_reads.load(Ordering::SeqCst) {
            Err(Unreachable)
        } else {
            Ok(())
        }
    }

    fn writes(&self) -> Result<(), Unreachable> {
        if self.failing_writes.load(Ordering::SeqCst) {
            Err(Unreachable)
        } else {
            Ok(())
        }
    }
}

impl Store for FaultyStore {
    type Error = Unreachable;

    async fn has(&self, hashes: &[FileHash]) -> Result<Vec<bool>, Unreachable> {
        self.calls.fetch_add(1, Ordering::SeqCst);
        self.reads()?;
        if self.answering_short.load(Ordering::SeqCst) {
            Ok(Vec::new())
        } else {
            self.blobs.has(hashes).await
        }
    }

    async fn get(&self, hash: FileHash) -> Result<Option<Bytes>, Unreachable> {
        self.reads()?;
        if self.failing_gets.load(Ordering::SeqCst) {
            Err(Unreachable)
        } else {
            self.blobs.get(hash).await
        }
    }

    async fn put(&self, blobs: &[Blob]) -> Result<(), Unreachable> {
        self.calls.fetch_add(1, Ordering::SeqCst);
        self.writes()?;
        self.blobs.put(blobs).await
    }

    async fn retain(&self, keep: &HashSet<FileHash>) -> Result<(), Unreachable> {
        self.writes()?;
        self.blobs.retain(keep).await
    }

    async fn clear(&self) -> Result<(), Unreachable> {
        self.writes()?;
        self.blobs.clear().await
    }
}
