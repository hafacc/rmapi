//! one device of a history: its process, what outlives it, and what it did

use crate::coalesce::YieldNow;
use crate::entities::{FileHash, ItemId, PageId};
use crate::fake::{FakeCloud, TestEnv, TestState, Unreachable, options};
use crate::files::ContentField;
use crate::library::{FileConflict, Library, LibraryOptions, OpenPage};
use crate::platform::{Blob, SavedState, StateStore as _, Store};
use crate::poison::lock;
use bytes::Bytes;
use serde_json::{Value, json};
use std::collections::{BTreeMap, HashSet};
use std::sync::{Arc, Mutex};

/// a library of a device
pub(super) type DeviceLibrary = Library<TestEnv<Disk>>;

/// a stroke on a page, known by where it starts
pub(super) type Mark = (ItemId, PageId, u32);

/// a tag of the notebook, or of the page given
pub(super) type TagOf = (Option<PageId>, String);

/// a store that outlives the process holding it, whose calls wait as a disk's do
///
/// A write is a file beside the blobs until it is done. [`retain`](Store::retain) leaves those
/// files, and [`clear`](Store::clear) takes them too, as `FileStore` does.
#[derive(Debug, Clone, Default)]
pub(super) struct Disk(Arc<Mutex<Files>>);

#[derive(Debug, Default)]
struct Files {
    /// each with the number of the write that put it here
    blobs: BTreeMap<FileHash, (u64, Bytes)>,
    /// the files being written, or left by a write that was cut off
    writing: BTreeMap<u64, Bytes>,
    /// the number of the last write
    writes: u64,
}

impl Disk {
    /// whether nothing is left, not even of a write that was cut off
    pub(super) fn is_empty(&self) -> bool {
        let files = lock(&self.0);
        files.blobs.is_empty() && files.writing.is_empty()
    }

    /// lose one blob, counted back from the last one written, and return whether there was one
    pub(super) fn lose(&self, pick: u8) -> bool {
        let mut files = lock(&self.0);
        let mut written: Vec<(u64, FileHash)> = files
            .blobs
            .iter()
            .map(|(hash, (write, _))| (*write, *hash))
            .collect();
        written.sort_unstable_by(|left, right| right.cmp(left));
        let lost = written.get(usize::from(pick) % written.len().max(1));
        lost.and_then(|(_, hash)| files.blobs.remove(hash))
            .is_some()
    }
}

impl Store for Disk {
    type Error = Unreachable;

    async fn has(&self, hashes: &[FileHash]) -> Result<Vec<bool>, Unreachable> {
        YieldNow::new().await;
        let files = lock(&self.0);
        let held = hashes.iter().map(|hash| files.blobs.contains_key(hash));
        Ok(held.collect())
    }

    async fn get(&self, hash: FileHash) -> Result<Option<Bytes>, Unreachable> {
        YieldNow::new().await;
        let files = lock(&self.0);
        Ok(files.blobs.get(&hash).map(|(_, bytes)| bytes.clone()))
    }

    async fn put(&self, blobs: &[Blob]) -> Result<(), Unreachable> {
        for blob in blobs {
            let write = {
                let mut files = lock(&self.0);
                files.writes += 1;
                let write = files.writes;
                files.writing.insert(write, blob.bytes().clone());
                write
            };
            YieldNow::new().await;
            let mut files = lock(&self.0);
            // as a rename fails once its file is gone
            let written = files.writing.remove(&write).ok_or(Unreachable)?;
            files.blobs.insert(blob.hash(), (write, written));
        }
        YieldNow::new().await;
        Ok(())
    }

    async fn retain(&self, keep: &HashSet<FileHash>) -> Result<(), Unreachable> {
        YieldNow::new().await;
        lock(&self.0).blobs.retain(|hash, _| keep.contains(hash));
        Ok(())
    }

    async fn clear(&self) -> Result<(), Unreachable> {
        YieldNow::new().await;
        let mut files = lock(&self.0);
        files.blobs.clear();
        files.writing.clear();
        Ok(())
    }
}

/// something a device did that the account must show in the end
#[derive(Debug, Clone, PartialEq, Eq)]
pub(super) enum Deed {
    Drew(Mark),
    Erased(Mark),
    Tagged(TagOf),
    Untagged(TagOf),
    /// a page added or copied
    Listed(ItemId, PageId),
    /// a folder, document or template made
    Made(ItemId),
    /// an item purged
    Purged(ItemId),
    /// the device's own `.content` field set
    Set(u8),
    /// the device's own folder renamed
    Renamed(u8),
    /// the author of a template only this device edits
    Defined(ItemId, u8),
}

/// whether a deed must show in the end
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) enum Kept {
    /// it is not saved yet, so a crash may lose it
    Unsaved,
    Saved,
    /// a crash or a sign-out may have lost it
    Unsure,
}

/// one install, with its process and what it saved
#[expect(
    clippy::struct_excessive_bools,
    reason = "each is one thing that happened to it"
)]
pub(super) struct Device {
    pub(super) at: usize,
    /// shared with a call that runs while the device does something else
    pub(super) library: Arc<DeviceLibrary>,
    pub(super) disk: Disk,
    /// what the library saved, which outlives its process
    state: Arc<TestState>,
    /// how many times a library was opened, so each mints ids of its own
    starts: u64,
    /// whether it still runs the released version, which signs its edits as one lasting author
    released: bool,
    /// the page held open, which no other edit here can open
    pub(super) open: Option<Held>,
    /// everything done here, in order
    pub(super) deeds: Vec<(Deed, Kept)>,
    /// how many syncs since the last that succeeded may have sent what they had
    unanswered: usize,
    /// whether a write may have landed that the device has not heard of
    pub(super) in_doubt: bool,
    /// the conflicts its syncs reported, and those it kept when its process ended, which it
    /// lists again and need not report
    pub(super) told: Vec<FileConflict>,
    /// the pages this device deleted, each with any ink it had not sent
    pub(super) deleted: HashSet<(ItemId, PageId)>,
    /// the page last deleted from the document without `cPages`
    pub(super) taken_out: Option<PageId>,
    /// the pages put back before the account was without them, which is not saved yet
    put_back: HashSet<(ItemId, PageId)>,
    /// the account's generation once the tablet last set this device's field
    tablet_set_at: u64,
    /// the newest root this device has held since it signed in, and its generation
    newest_root: Option<(FileHash, u64)>,
    /// the account's generation as the first sync since a sign-in began, until one succeeds
    signed_in_at: Option<u64>,
    /// whether the first sync since a sign-in took an older root for the account's
    pub(super) went_back: bool,
    /// whether the points a file's edits were sent at may be missing or more than are kept
    pub(super) lost_points: bool,
}

/// a page held open
pub(super) struct Held {
    pub(super) doc: ItemId,
    pub(super) page: PageId,
    pub(super) copy: OpenPage<Arc<DeviceLibrary>>,
}

/// how many points a file's edits were sent at are kept
const SENT_KEPT: usize = 8;

impl Device {
    /// a device signed in with nothing saved, of the released version if `released`
    pub(super) async fn sign_in(cloud: &FakeCloud, at: usize, released: bool) -> Self {
        let disk = Disk::default();
        let state = Arc::new(TestState::slow());
        let library = open(cloud, at, 0, (&disk, &state), released).await;
        Self {
            at,
            library,
            disk,
            state,
            starts: 0,
            released,
            open: None,
            deeds: Vec::new(),
            unanswered: 0,
            in_doubt: false,
            told: Vec::new(),
            deleted: HashSet::new(),
            taken_out: None,
            put_back: HashSet::new(),
            tablet_set_at: 0,
            newest_root: None,
            signed_in_at: Some(0),
            went_back: false,
            lost_points: false,
        }
    }

    pub(super) fn did(&mut self, deed: Deed) {
        self.deeds.push((deed, Kept::Unsaved));
    }

    /// note that the device purged an item, and its own edits to it with that
    pub(super) fn purged(&mut self, item: ItemId) {
        for (deed, kept) in &mut self.deeds {
            if matches!(deed, Deed::Defined(defined, _) if *defined == item) {
                *kept = Kept::Unsure;
            }
        }
        self.did(Deed::Purged(item));
    }

    /// note that the device deletes a page, and any ink on it that is not sent with it
    pub(super) fn deletes(&mut self, doc: ItemId, page: PageId) {
        if !self.deleted.insert((doc, page)) {
            // what was drawn before it was last deleted went then
            self.loses_ink(doc, page);
        }
    }

    /// note that the device listed a page again, which the account does not list if `left_out`,
    /// so any ink not sent may have gone with it
    pub(super) fn puts_back(&mut self, doc: ItemId, page: PageId, left_out: bool) {
        if left_out {
            self.loses_ink(doc, page);
        } else if self.deleted.remove(&(doc, page)) {
            self.put_back.insert((doc, page));
        }
    }

    fn loses_ink(&mut self, doc: ItemId, page: PageId) {
        for (deed, kept) in &mut self.deeds {
            if matches!(deed, Deed::Drew((of, on, _)) if *of == doc && *on == page) {
                *kept = Kept::Unsure;
            }
        }
    }

    /// note a value set, which surely holds only if it `changed` what was shown and, for the
    /// field, once the device has seen what the tablet last set it to
    pub(super) fn did_set(&mut self, deed: Deed, changed: bool) {
        let seen = self.root().map_or(0, |(_, generation)| generation);
        let contested = matches!(deed, Deed::Set(_)) && seen < self.tablet_set_at;
        let kept = if changed && !contested {
            Kept::Unsaved
        } else {
            Kept::Unsure
        };
        self.deeds.push((deed, kept));
    }

    /// note that the tablet set this device's field, in the write that made `generation`
    pub(super) fn tablet_set(&mut self, value: u8, generation: u64) {
        self.tablet_set_at = generation;
        self.deeds.push((Deed::Set(value), Kept::Unsure));
    }

    /// take each deed for saved if the library has nothing left to save
    pub(super) fn note_saved(&mut self) {
        if !self.library.has_unsaved() {
            self.put_back.clear();
            for (_, kept) in &mut self.deeds {
                if *kept == Kept::Unsaved {
                    *kept = Kept::Saved;
                }
            }
        }
    }

    /// the root the library is at, with its generation unless it was loaded without
    fn root(&self) -> Option<(FileHash, u64)> {
        let state = lock(&self.library.state);
        let generation = state.ledger.root_generation?;
        Some((state.ledger.root_hash?, generation.0))
    }

    /// note that a call begins with the account at `generation`
    pub(super) const fn starts_at(&mut self, generation: u64) {
        if self.signed_in_at.is_some() {
            self.signed_in_at = Some(generation);
        }
    }

    /// note that a sync ended, or that what it sent will not be heard of
    pub(super) fn synced(&mut self, heard: bool) {
        let root = self.root();
        if let Some((hash, generation)) = root {
            // two roots with the same hash are the same account
            let newer = |(held, at): (FileHash, u64)| generation >= at || hash == held;
            assert!(
                self.newest_root.is_none_or(newer),
                "device {} went back to an older root",
                self.at
            );
            self.newest_root = root;
        }
        if let (Some((_, generation)), Some(began)) =
            (root, self.signed_in_at.take_if(|_| root.is_some()))
        {
            self.went_back |= generation < began;
        }
        if heard {
            self.unanswered = 0;
        } else {
            self.in_doubt = true;
            // the edits' last point is where they stand, so one more than this is dropped
            self.unanswered += 1;
            self.lost_points |= self.unanswered >= SENT_KEPT;
        }
    }

    /// end the process, losing what it had not saved, and start it `times` times
    pub(super) async fn crash(&mut self, cloud: &FakeCloud, times: u8) {
        self.note_saved();
        for (_, kept) in &mut self.deeds {
            if *kept == Kept::Unsaved {
                *kept = Kept::Unsure;
            }
        }
        self.deleted.extend(self.put_back.drain());
        self.open = None;
        for _ in 0..times.max(1) {
            // a load takes every edit it finds for one that may have been sent
            self.synced(false);
            self.start(cloud).await;
        }
    }

    async fn start(&mut self, cloud: &FakeCloud) {
        self.starts += 1;
        let kept = (&self.disk, &self.state);
        self.library = open(cloud, self.at, self.starts, kept, self.released).await;
        let root = lock(&self.library.state).ledger.root_hash;
        // what it had not saved is forgotten, but the released version saves no generation, so
        // one loaded without is as new as the one held
        if root.is_none() || self.root().is_some() {
            self.newest_root = self.root();
        }
    }

    /// sign out, dropping what the account does not have, and in again
    pub(super) async fn sign_in_again(
        &mut self,
        cloud: &FakeCloud,
        landed: impl Fn(&Mark) -> bool,
    ) {
        self.note_saved();
        self.put_back.clear();
        self.taken_out = None;
        self.open = None;
        let sent = self.library.unsent() == 0
            && !self.library.has_unsaved()
            && self.library.kept_conflicts().is_empty();
        for (deed, kept) in &mut self.deeds {
            let safe = match deed {
                Deed::Drew(mark) => landed(mark),
                Deed::Erased(mark) => !landed(mark),
                _ => sent,
            };
            if !safe {
                *kept = Kept::Unsure;
            }
        }
        self.released = false;
        self.signed_in_at = Some(0);
        self.newest_root = None;
        self.starts += 1;
        // stands in while the old one signs out, over a store of its own
        let (disk, state) = (Disk::default(), Arc::new(TestState::slow()));
        let next = open(cloud, self.at, self.starts, (&disk, &state), false).await;
        let old = std::mem::replace(&mut self.library, next);
        let old = Arc::into_inner(old).expect("nothing else holds the library");
        old.sign_out().await.expect("a sign-out");
        assert!(
            self.disk.is_empty() && self.state.saved().is_empty(),
            "a sign-out of device {} left something behind",
            self.at
        );
        self.unanswered = 0;
        self.start(cloud).await;
    }

    /// restart as this version, from what the released one would have saved
    pub(super) async fn upgrade(&mut self, cloud: &FakeCloud) {
        if self.released {
            // the released version saves no points
            self.lost_points |= self.unanswered > 0;
            self.crash(cloud, 1).await;
            self.library.compact().await.expect("a save");
            // the released version forgets the conflicts it had not reported
            self.told.extend(self.library.kept_conflicts());
            let saved = as_released(&self.state.saved());
            let snapshot = saved.snapshot().expect("a compacted state").clone();
            self.state.replace(snapshot).await.expect("a save");
            self.released = false;
            self.start(cloud).await;
        }
    }

    /// the field of the notebook's `.content` that only this device sets, and its name there
    pub(super) const fn field(&self, value: u8) -> Option<(ContentField<'static>, &'static str)> {
        match self.at {
            0 => {
                let font = ["", "Maison Neue", "EB Garamond"][value as usize % 3];
                Some((ContentField::FontName(font), "fontName"))
            }
            1 => Some((
                ContentField::LineHeight(Some(100 + value as u32)),
                "lineHeight",
            )),
            2 => Some((ContentField::Margins(50 + value as u32), "margins")),
            _ => None,
        }
    }

    /// the values the last of the deeds `value_of` picks may leave, or none if there is no such
    /// deed or a lost one may be the only one
    pub(super) fn last(&self, value_of: impl Fn(&Deed) -> Option<u8>) -> Option<Vec<u8>> {
        let made = self
            .deeds
            .iter()
            .filter_map(|(deed, kept)| Some((value_of(deed)?, *kept)));
        let mut values: Option<Vec<u8>> = None;
        for (value, kept) in made {
            match (kept, &mut values) {
                (Kept::Unsure, Some(values)) => values.push(value),
                (Kept::Unsure, None) => {}
                (Kept::Saved | Kept::Unsaved, _) => values = Some(vec![value]),
            }
        }
        values
    }
}

async fn open(
    cloud: &FakeCloud,
    at: usize,
    starts: u64,
    (disk, state): (&Disk, &Arc<TestState>),
    released: bool,
) -> Arc<DeviceLibrary> {
    let seed = (u64::try_from(at).expect("a small index") << 40) | (starts << 32);
    let client = crate::fake::from_session(
        TestEnv::with_store(cloud.clone(), disk.clone())
            .minting_from(seed, true)
            .with_state(Arc::clone(state)),
        crate::fake::session_for(&format!("device {at}"), "an account"),
        &options(),
    );
    if released {
        let derived = client.raw().library_install();
        client.raw().set_install(derived);
    }
    let library = Library::load(client, &LibraryOptions::default()).await;
    Arc::new(library.expect("what was saved opens"))
}

/// the snapshot of `saved` as the released version writes one, without what was added since
fn as_released(saved: &SavedState) -> SavedState {
    let strip = |bytes: &Bytes| {
        let mut state: Value = serde_json::from_slice(bytes).expect("a snapshot is json");
        let fields = state.as_object_mut().expect("a snapshot is an object");
        for added in ["account", "authors", "root_generation", "page_counters"] {
            fields.remove(added);
        }
        if let Some(unreported) = fields.get_mut("unreported").and_then(Value::as_object_mut) {
            unreported.remove("conflicts");
            if let Some(overwritten) = unreported.remove("overwritten") {
                fields.insert("overwritten".to_owned(), overwritten);
            }
        }
        for list in ["documents", "kept", "copies"] {
            let files = fields.get_mut(list).and_then(Value::as_array_mut);
            for file in files.into_iter().flatten() {
                if let Some(Value::Object(edits)) = file.pointer_mut("/edits") {
                    edits.remove("sent");
                }
            }
        }
        Bytes::from(json!(state).to_string())
    };
    SavedState::new(saved.snapshot().map(strip), Vec::new())
}
