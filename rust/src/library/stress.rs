//! stress tests of many devices, a tablet and a faulty account
//!
//! A history is a list of [steps](step::Step). Calls that wait can be interrupted at any point:
//! another step runs there, or the process ends. After each write the account must be complete
//! by itself, and once the faults are over and every device has synced, everything each did must
//! show, but for the limits [`World::settle_and_check`] names.
//!
//! The long runs are `#[ignore]`d and run weekly in CI (`rust-long.yml`). `PROPTEST_CASES`
//! sets how many histories each tries.

mod account;
mod device;
mod shorten;
mod step;

use self::account::Account;
use self::device::{Deed, Device, DeviceLibrary, Held, Kept, Mark, TagOf};
use self::step::{Act, Call, Doc, Fault, Moment, Page, Step, Tablet};
use super::tests::folders;
use super::tree::Tree;
use super::{
    ConflictReason, ContentError, CopyError, CopyPagesError, DefinitionError, EditableFile,
    FetchError, FileConflict, OpenPageError, SyncError, SyncOptions, SyncOutcome, SyncReport,
    UntilSentError,
};
use crate::entities::{BodyKind, DocumentBody, ItemId, ItemKind, PageId, Parent};
use crate::fake::{FakeCloud, Unreachable, id};
use crate::files::edit::PageSlot;
use crate::files::page::blocks::{BlocksPage, CrdtId, Points, Stroke};
use crate::files::page::tests::{drawn, edited, install};
use crate::files::page::{At, DeviceModel, MergeError, merge_pages};
use crate::files::{Content, ContentField, Metadata, Orientation, PagePosition, Tags, Template};
use crate::library::{Handles as _, Place as _};
use crate::test_support::{block_on, notebook, stroke};
use bytes::Bytes;
use proptest::prelude::*;
use serde_json::{Value, json};
use std::collections::{BTreeMap, BTreeSet, HashSet};
use std::pin::{Pin, pin};
use std::rc::Rc;
use std::sync::Arc;
use std::task::Poll;
use std::time::Duration;

const TABLET: &str = "495ba59f-c943-2b5c-b455-3682f6948906";

/// the names and authors a history picks from
const NAMES: [&str; 3] = ["one", "two", "three"];

/// the time between two steps, though none passes while a call runs
const STEP_MILLIS: u64 = 1000;

/// how many polls a step may wait on the call around it before a held root write is answered
const HELD_POLLS: usize = 64;

/// more polls than any history takes, past which something waits forever
const MOST_POLLS: usize = 500_000;

/// how an interrupted call ended
enum Ended {
    Synced(Result<SyncOutcome, SyncError<Unreachable>>),
    Sent(Result<SyncOutcome, UntilSentError<Unreachable>>),
    Saved(Result<(), Unreachable>),
    Pruned(Result<(), FetchError<Unreachable>>),
}

async fn perform(library: Arc<DeviceLibrary>, call: Call) -> Ended {
    match call {
        Call::Sync => Ended::Synced(library.sync(&SyncOptions::default()).await),
        Call::SyncUntilSent(seconds) => {
            let timeout = Duration::from_secs(u64::from(seconds));
            Ended::Sent(library.sync_until_sent(timeout).await)
        }
        Call::Save => Ended::Saved(library.save().await),
        Call::Compact => Ended::Saved(library.compact().await),
        Call::Prune => Ended::Pruned(library.prune_store().await),
    }
}

/// poll `work` until it ends, or returns pending and `stop` says so, looking at the account
/// after each poll
async fn watched<T>(
    account: &Account,
    mut work: Pin<&mut impl Future<Output = T>>,
    mut stop: impl FnMut() -> bool,
) -> Option<T> {
    std::future::poll_fn(|context| {
        let polled = work.as_mut().poll(context);
        account.look();
        match polled {
            Poll::Ready(output) => Poll::Ready(Some(output)),
            Poll::Pending if stop() => Poll::Ready(None),
            Poll::Pending => Poll::Pending,
        }
    })
    .await
}

fn start(line: &Stroke) -> u32 {
    match &line.points {
        Points::Float(points) => points.first().map_or(0, |point| point.x.to_bits()),
        Points::Packed(points) => points.first().map_or(0, |point| point.x.to_bits()),
    }
}

/// each stroke of the page, with where it starts
fn strokes(page: &BlocksPage) -> Vec<(CrdtId, u32)> {
    let scene = page.resolve().expect("a page resolves");
    scene
        .strokes()
        .map(|(id, line)| (id, start(line)))
        .collect()
}

/// where each stroke of the page starts
fn resolved_starts(page: &BlocksPage) -> BTreeSet<u32> {
    let scene = page.resolve().expect("a page resolves");
    scene.strokes().map(|(_, line)| start(line)).collect()
}

/// a page the tablet drew, with one layer and strokes starting at each of `from`
fn seed_page(from: &[f32]) -> BlocksPage {
    let mut page =
        BlocksPage::read(&crate::files::page::Page::empty().to_bytes()).expect("a blank page");
    edited(&mut page, TABLET, |edit| {
        let mut layer = edit.add_layer("Layer 1").expect("a layer");
        for x in from {
            layer
                .add_stroke_from(At::End, &stroke(*x))
                .expect("a stroke");
        }
    });
    page
}

/// a notebook that lists its pages as documents did before `cPages`
fn listed_notebook(pages: &[&str]) -> Value {
    let mut content = notebook(&[]);
    let ids: Vec<PageId> = pages.iter().map(|page| PageId::named(page)).collect();
    let fields = content.as_object_mut().expect("an object");
    fields.remove("cPages");
    fields.insert("pages".to_owned(), json!(ids));
    fields.insert("pageCount".to_owned(), json!(pages.len()));
    content
}

/// put a document with ink on each of `pages` in the account
fn insert(
    cloud: &FakeCloud,
    label: &str,
    content: &Value,
    pages: &[(&str, &BlocksPage)],
) -> ItemId {
    let doc = id(label);
    let metadata = Metadata::new_item_at(label, Parent::Root, ItemKind::Document, 1_000);
    let mut files = vec![
        (format!("{doc}.metadata"), metadata.to_bytes()),
        (format!("{doc}.content"), content.to_string().into_bytes()),
    ];
    for (page, ink) in pages {
        files.push((format!("{doc}/{}.rm", PageId::named(page)), ink.to_bytes()));
    }
    cloud.insert_files(doc.text().as_str(), &files);
    doc
}

/// the tags of a `.content` and of the pages it lists
fn tag_names(content: &Content) -> Vec<TagOf> {
    let tags = content.tags().into_iter().flat_map(Tags::names);
    let pages = content
        .as_document()
        .and_then(|document| document.page_tags())
        .unwrap_or_default();
    tags.map(|name| (None, name.to_owned()))
        .chain(
            pages
                .iter()
                .map(|tag| (Some(tag.page_id), tag.name.clone())),
        )
        .collect()
}

/// the pages a library shows a document to have
async fn page_order(library: &DeviceLibrary, doc: ItemId) -> Vec<PageId> {
    let content = library.content(doc).await.ok().flatten();
    let document = content.as_deref().and_then(Content::as_document);
    document.map_or_default(|document| document.page_order().collect())
}

/// whether the document maps the page to one of its file, as it does each id set, so that it
/// cannot be copied
async fn shows_file_page(library: &DeviceLibrary, (doc, page): (ItemId, PageId)) -> bool {
    let content = library.content(doc).await.ok().flatten();
    let document = content.as_deref().and_then(Content::as_document);
    document.is_some_and(|document| {
        let mut places = document.page_order();
        let place = places.position(|listed| listed == page);
        let mut map = document.redirection_page_map().into_iter().flatten();
        place.is_some_and(|place| map.nth(place).flatten().is_some())
    })
}

/// the bytes of a document's `.content` as a library shows it
async fn shown_content(library: &DeviceLibrary, doc: ItemId) -> Option<Vec<u8>> {
    let content = library.content(doc).await.ok().flatten();
    content.map(|content| content.to_bytes())
}

async fn shown_page(library: &DeviceLibrary, doc: ItemId, page: PageId) -> Option<BlocksPage> {
    match library.page(doc, page).await {
        Ok(Some(shown)) if shown.legacy().is_none() => Some(shown.to_blocks()),
        _ => None,
    }
}

/// each item a library shows, by id, with its name, its parent and whether it is starred and
/// out of reach of the root
fn fields(tree: &Tree) -> BTreeMap<ItemId, (String, Parent, bool, bool)> {
    let items = tree.items().map(|(id, item)| {
        let fields = (
            item.name.value.clone(),
            item.parent.value,
            item.starred.value,
            tree.stray(id),
        );
        (id, fields)
    });
    items.collect()
}

/// why an edit may fail without anything being wrong
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Excuse {
    /// the account could not be reached, or another device removed what was to be edited
    World,
    /// the store lost what the edit builds on
    LostBlob,
    None,
}

trait Excused: std::fmt::Debug {
    fn excuse(&self) -> Excuse;
}

fn copy_excuse(error: &CopyError) -> Excuse {
    if matches!(error, CopyError::Unavailable(_)) {
        Excuse::LostBlob
    } else {
        Excuse::None
    }
}

impl Excused for ContentError<Unreachable> {
    fn excuse(&self) -> Excuse {
        match self {
            Self::NotHeld(_)
            | Self::PageNotFound { .. }
            // each page of a document without `cPages` was deleted
            | Self::Edit(crate::files::ContentEditError::NoPageList) => Excuse::World,
            Self::Copy(error) => copy_excuse(error),
            _ => Excuse::None,
        }
    }
}

impl Excused for OpenPageError<Unreachable> {
    fn excuse(&self) -> Excuse {
        match self {
            Self::Account(_)
            | Self::NotHeld(_)
            | Self::PageNotFound { .. }
            | Self::AlreadyOpen(_) => Excuse::World,
            Self::Copy(error) => copy_excuse(error),
            _ => Excuse::None,
        }
    }
}

impl Excused for DefinitionError<Unreachable> {
    fn excuse(&self) -> Excuse {
        match self {
            Self::Account(_) | Self::NotHeld(_) => Excuse::World,
            Self::Copy(error) => copy_excuse(error),
            _ => Excuse::None,
        }
    }
}

impl Excused for CopyPagesError<Unreachable> {
    fn excuse(&self) -> Excuse {
        match self {
            Self::Account(_)
            | Self::NotHeld(_)
            | Self::Refused(
                crate::files::CopyRefused::PageNotFound { .. }
                | crate::files::CopyRefused::Target { .. },
            ) => Excuse::World,
            Self::LocalCopy { error, .. } => copy_excuse(error),
            _ => Excuse::None,
        }
    }
}

/// who added a tag, if `true`, or removed it, where the tablet is `None`
type Tagging<'world> = (Option<&'world Device>, bool, Kept);

/// the account, the devices and what the tablet did
struct World {
    account: Rc<Account>,
    /// the notebook with `cPages` and the one without, if the account started with them
    docs: Option<(ItemId, ItemId)>,
    /// the layer drawn on of the shared page
    layer: CrdtId,
    devices: Vec<Device>,
    /// strokes the tablet drew or the account started with
    tablet_drew: Vec<Mark>,
    /// strokes a device erased, saved or not, or that went as the tablet put a page back
    erased: HashSet<Mark>,
    /// strokes that may be back since the tablet put a page back to an older copy
    restored: HashSet<Mark>,
    /// tags the tablet added and removed
    tablet_tags: Vec<(TagOf, bool)>,
    /// the highest counter of the ids of the shared page as the tablet last drew on it
    tablet_counter: u64,
    /// each copy of the shared page the account had
    copies: Vec<Vec<u8>>,
    /// items a device purged
    purged: HashSet<ItemId>,
    /// items whose edits a sync reported lost
    reported: HashSet<ItemId>,
    /// items whose purge a sync reported lost
    purges_lost: HashSet<ItemId>,
    /// the fields each device's syncs reported as overwritten
    overwritten: HashSet<(usize, ItemId, String)>,
    /// whether a store lost a blob
    lost_blob: bool,
    /// the number of the next stroke or tag, which tells them apart
    next: u16,
}

impl World {
    async fn new(count: usize, start: Start) -> Self {
        let cloud = FakeCloud::default();
        let ink = seed_page(&[0.0, 1.0, 2.0]);
        let layer = {
            let scene = ink.resolve().expect("the seed resolves");
            scene.layers().next().expect("a layer").id
        };
        let mut tablet_drew = Vec::new();
        let docs = (!start.bare).then(|| {
            cloud.insert_item(id("f0").text().as_str(), "f0", Parent::Root);
            cloud.insert_item(id("f1").text().as_str(), "f1", Parent::Folder(id("f0")));
            cloud.insert_document(id("d0").text().as_str(), "d0", b"one");
            let template = Metadata::new_item_at("t0", Parent::Root, ItemKind::Template, 1);
            cloud.insert_raw(id("t0").text().as_str(), &template);
            for at in 0..count {
                let label = format!("own {at}");
                cloud.insert_item(id(&label).text().as_str(), &label, Parent::Root);
            }
            let first = insert(
                &cloud,
                "notebook",
                &notebook(&["p0", "p1"]),
                &[("p0", &ink)],
            );
            let (second, third) = (seed_page(&[3.0]), seed_page(&[4.0]));
            let pages = [("l0", &second), ("l1", &third)];
            let listed = insert(&cloud, "listed", &listed_notebook(&["l0", "l1"]), &pages);
            for x in [0.0f32, 1.0, 2.0] {
                tablet_drew.push((first, PageId::named("p0"), x.to_bits()));
            }
            tablet_drew.push((listed, PageId::named("l0"), 3.0f32.to_bits()));
            tablet_drew.push((listed, PageId::named("l1"), 4.0f32.to_bits()));
            (first, listed)
        });
        let account = Rc::new(Account::new(cloud));
        account.look();
        let mut devices = Vec::with_capacity(count);
        for at in 0..count {
            let released = (at % 2 == 0) == start.first_released;
            let device = Device::sign_in(&account.cloud, at, released).await;
            let synced = device.library.sync(&SyncOptions::default()).await;
            synced.expect("a first sync");
            devices.push(device);
        }
        Self {
            account,
            docs,
            layer,
            devices,
            tablet_drew,
            erased: HashSet::new(),
            restored: HashSet::new(),
            tablet_tags: Vec::new(),
            tablet_counter: 0,
            copies: vec![ink.to_bytes()],
            purged: HashSet::new(),
            reported: HashSet::new(),
            purges_lost: HashSet::new(),
            overwritten: HashSet::new(),
            lost_blob: false,
            next: 100,
        }
    }

    fn mint(&mut self) -> u16 {
        self.next += 1;
        self.next
    }

    fn doc(&self, doc: Doc) -> Option<ItemId> {
        self.docs.map(|(notebook, listed)| match doc {
            Doc::Notebook => notebook,
            Doc::Listed => listed,
        })
    }

    /// whether only one device, or no history, edits the item as a whole
    fn is_kept_apart(&self, item: ItemId) -> bool {
        self.docs
            .is_some_and(|(notebook, listed)| item == notebook || item == listed)
            || (0..self.devices.len()).any(|at| item == id(&format!("own {at}")))
    }

    /// an item a device shows, for an edit any device may make
    fn pick(&self, at: usize, pick: u8) -> Option<ItemId> {
        let tree = self.devices[at].library.tree();
        let mut items: Vec<ItemId> = tree
            .ids()
            .filter(|item| !self.is_kept_apart(*item))
            .collect();
        items.sort_unstable();
        picked(&items, pick)
    }

    /// a folder a device shows, or the root
    fn pick_parent(&self, at: usize, pick: u8) -> Parent {
        let mut folders = folders(&self.devices[at].library.tree());
        folders.sort_unstable();
        match usize::from(pick) % (folders.len() + 1) {
            0 => Parent::Root,
            after => Parent::Folder(folders[after - 1]),
        }
    }

    /// a page of a document as a device shows it, other than the shared one unless `shared`
    async fn pick_page(&self, at: usize, page: Page, shared: bool) -> Option<(ItemId, PageId)> {
        let Page(doc, pick) = page;
        let doc = self.doc(doc)?;
        let mut pages = page_order(&self.devices[at].library, doc).await;
        pages.retain(|page| shared || *page != "p0");
        picked(&pages, pick).map(|page| (doc, page))
    }

    /// assert that `result` is fine, or failed for a reason a history gives
    fn excused<T, E: Excused>(&self, result: Result<T, E>) -> Option<T> {
        match result {
            Ok(value) => Some(value),
            Err(error) => {
                let excused = match error.excuse() {
                    Excuse::World => true,
                    Excuse::LostBlob => self.lost_blob,
                    Excuse::None => false,
                };
                assert!(excused, "an edit failed: {error:?}");
                None
            }
        }
    }

    async fn run(&mut self, step: &Step) {
        match step {
            Step::Act(at, act) => self.act(*at, act).await,
            Step::During(at, call, steps) => self.during(*at, *call, steps).await,
            Step::Tablet(tablet) => {
                self.tablet(*tablet);
                self.account.look();
            }
            Step::Fault(fault, count) => self.fault(*fault, u64::from(*count)),
        }
        if let Some((notebook, _)) = self.docs
            && let Some(page) = self.account.page(notebook, PageId::named("p0"))
        {
            let bytes = page.to_bytes();
            if !self.copies.contains(&bytes) {
                self.copies.push(bytes);
            }
        }
    }

    /// start a call on a device and run each step at its moment
    async fn during(&mut self, at: usize, call: Call, steps: &[(Moment, Step)]) {
        let account = Rc::clone(&self.account);
        let cloud = account.cloud.clone();
        let library = Arc::clone(&self.devices[at].library);
        self.devices[at].starts_at(cloud.generation());
        let mut work = Some(Box::pin(perform(library, call)));
        for (moment, step) in steps {
            let mut ended = None;
            if let Some(work) = &mut work {
                ended = match *moment {
                    Moment::Polls(0) => None,
                    Moment::Polls(polls) => {
                        let mut left = polls;
                        let stop = || {
                            left -= 1;
                            left == 0
                        };
                        watched(&account, work.as_mut(), stop).await
                    }
                    Moment::RootWritten => {
                        cloud.hold_root_answer();
                        watched(&account, work.as_mut(), || cloud.holds_root_answer()).await
                    }
                };
            }
            if let Some(ended) = ended {
                work = None;
                // the step's own root writes are answered
                cloud.answer_root_write();
                self.ended(at, ended);
            }
            self.devices[at].note_saved();
            if ends_call(at, step) {
                if work.take().is_some() {
                    cloud.answer_root_write();
                    self.devices[at].synced(false);
                }
                Box::pin(self.run(step)).await;
            } else if let Some(running) = &mut work {
                let ended = self.alongside(&account, running.as_mut(), step).await;
                if let Some(ended) = ended {
                    work = None;
                    self.ended(at, ended);
                }
            } else {
                Box::pin(self.run(step)).await;
            }
            cloud.answer_root_write();
        }
        if let Some(mut running) = work {
            let ended = watched(&account, running.as_mut(), || false).await;
            drop(running);
            let ended = ended.expect("a call that is not stopped ends");
            if steps.is_empty() && matches!(ended, Ended::Sent(Ok(_))) {
                let left = self.devices[at].library.unsent();
                assert_eq!(left, 0, "device {at} synced until sent with edits left");
            }
            self.ended(at, ended);
        }
    }

    /// run a step to its end while `running` goes on, and return how that ended if it did
    async fn alongside(
        &mut self,
        account: &Account,
        mut running: Pin<&mut impl Future<Output = Ended>>,
        step: &Step,
    ) -> Option<Ended> {
        let mut ended = None;
        let mut step = pin!(Box::pin(self.run(step)));
        let mut polls = 0;
        std::future::poll_fn(|context| {
            let done = step.as_mut().poll(context);
            if done.is_pending() {
                if ended.is_none()
                    && let Poll::Ready(output) = running.as_mut().poll(context)
                {
                    ended = Some(output);
                    // the step may wait on what the call let go of
                    context.waker().wake_by_ref();
                }
                polls += 1;
                if polls >= HELD_POLLS {
                    account.cloud.answer_root_write();
                }
            }
            account.look();
            done
        })
        .await;
        ended
    }

    /// check how a call on a device ended, and note what it found and reported
    fn ended(&mut self, at: usize, ended: Ended) {
        let device = &mut self.devices[at];
        match ended {
            Ended::Synced(Ok(outcome)) => {
                device.synced(!matches!(outcome, SyncOutcome::Contended { .. }));
                self.note_report(at, outcome.report());
            }
            Ended::Sent(Ok(outcome)) => {
                device.synced(true);
                self.note_report(at, outcome.report());
            }
            Ended::Synced(Err(SyncError::Account(_)))
            | Ended::Sent(Err(
                UntilSentError::Sync(SyncError::Account(_))
                | UntilSentError::TimedOut(_)
                | UntilSentError::Withheld(_),
            )) => device.synced(false),
            Ended::Synced(Err(error)) | Ended::Sent(Err(UntilSentError::Sync(error))) => {
                panic!("a sync failed other than at the account: {error:?}")
            }
            Ended::Saved(saved) => saved.expect("a save"),
            Ended::Pruned(Ok(()) | Err(FetchError::Account(_))) => {}
            Ended::Pruned(Err(error)) => panic!("a prune failed: {error:?}"),
        }
        self.devices[at].note_saved();
    }

    fn note_report(&mut self, at: usize, report: &SyncReport) {
        self.reported
            .extend(report.lost_edits().iter().map(super::LostEdit::id));
        let purges = report.lost_edits().iter();
        let purges = purges.filter(|lost| matches!(lost.change(), super::LostChange::Purged));
        self.purges_lost.extend(purges.map(super::LostEdit::id));
        for item in report.overwritten() {
            let fields = item.fields().iter();
            self.overwritten
                .extend(fields.map(|field| (at, item.id(), field.to_owned())));
        }
        self.devices[at]
            .told
            .extend(report.conflicts().iter().cloned());
    }

    #[expect(
        clippy::too_many_lines,
        reason = "a match with one arm for each thing a device does"
    )]
    async fn act(&mut self, at: usize, act: &Act) {
        self.devices[at].note_saved();
        let library = Arc::clone(&self.devices[at].library);
        match *act {
            Act::Rename(item, name) => {
                if let Some(item) = self.pick(at, item) {
                    let _ = library.rename(item, NAMES[usize::from(name)]);
                }
            }
            Act::RenameOwn(name) => {
                let own = id(&format!("own {at}"));
                let named = |tree: &Tree| tree.get(own).map(|item| item.name.value.clone());
                let before = named(&library.tree());
                if library.rename(own, NAMES[usize::from(name)]).is_ok() {
                    let changed = named(&library.tree()) != before;
                    self.devices[at].did_set(Deed::Renamed(name), changed);
                }
            }
            Act::Move(item, into) => {
                if let Some(item) = self.pick(at, item) {
                    let _ = library.move_to(item, self.pick_parent(at, into));
                }
            }
            Act::Trash(item) => {
                if let Some(item) = self.pick(at, item) {
                    let _ = library.trash_item(item);
                }
            }
            Act::Restore(item) => {
                if let Some(item) = self.pick(at, item) {
                    let _ = library.restore_to(item, Parent::Root);
                }
            }
            Act::Star(item, starred) => {
                if let Some(item) = self.pick(at, item) {
                    let _ = library.star(item, starred);
                }
            }
            Act::CreateFolder(into) => {
                let (made, _) = library.create_folder_in("made", self.pick_parent(at, into));
                self.devices[at].did(Deed::Made(made));
            }
            Act::CreateDocument => {
                let body = Bytes::from(format!("%PDF body {}", self.mint()));
                let body = DocumentBody::Given {
                    body: &body,
                    kind: BodyKind::Pdf,
                };
                let options = crate::DocumentOptions::default();
                let made = library.root().create_document("made", body, &options).await;
                let made = made.expect("a document is made offline").id();
                self.devices[at].did(Deed::Made(made));
            }
            Act::CreateTemplate => {
                let definition = Template::new("made", Orientation::Portrait);
                let made = library.root().create_template(&definition).await;
                let made = made.expect("a template is made offline").id();
                self.devices[at].did(Deed::Made(made));
            }
            Act::Purge => {
                let trashed: Vec<ItemId> = library.tree().trash_ids().collect();
                for item in trashed {
                    if !self.is_kept_apart(item) {
                        self.purged.insert(item);
                        if library.purge(item).is_ok() {
                            self.devices[at].purged(item);
                        }
                    }
                }
            }
            Act::Draw(after) => {
                if let Some(doc) = self.doc(Doc::Notebook) {
                    self.draw(at, doc, after).await;
                }
            }
            Act::Erase(pick) => {
                if let Some(doc) = self.doc(Doc::Notebook) {
                    self.erase(at, doc, pick).await;
                }
            }
            Act::DrawOn(page) => {
                if let Some((doc, page)) = self.pick_page(at, page, false).await {
                    self.draw_on(at, doc, page).await;
                }
            }
            Act::DrawOnAdded => {
                let mut deeds = self.devices[at].deeds.iter().rev();
                let added = deeds.find_map(|(deed, _)| match deed {
                    Deed::Listed(doc, page) => Some((*doc, *page)),
                    _ => None,
                });
                if let Some((doc, page)) = added
                    && page_order(&library, doc).await.contains(&page)
                {
                    self.draw_on(at, doc, page).await;
                }
            }
            Act::Write(page) => {
                let held = match self.devices[at].open.take() {
                    Some(held) => Some(held),
                    None => match self.pick_page(at, page, true).await {
                        Some((doc, page)) => {
                            let document = library.document(doc);
                            let opened = self.open(document, page).await;
                            opened.map(|copy| Held { doc, page, copy })
                        }
                        None => None,
                    },
                };
                if let Some(mut held) = held {
                    self.write(at, &mut held);
                    self.devices[at].open = Some(held);
                }
            }
            Act::Close { dropped } => {
                if let Some(held) = self.devices[at].open.take()
                    && !dropped
                {
                    self.close(held).await;
                }
            }
            Act::AddPage(doc, after) => {
                if let Some(doc) = self.doc(doc) {
                    let pages = page_order(&library, doc).await;
                    let slot = match usize::from(after) % (pages.len() + 2) {
                        0 => PageSlot::End,
                        1 => PageSlot::Start,
                        after => PageSlot::After(pages[after - 2]),
                    };
                    let added = library.add_page_shown(doc, slot).await;
                    if let Some((page, _)) = self.excused(added) {
                        self.devices[at].did(Deed::Listed(doc, page));
                    }
                }
            }
            Act::DeletePage(page) => {
                if let Some((doc, page)) = self.pick_page(at, page, false).await {
                    self.account.note_deleted(doc, page);
                    self.devices[at].deletes(doc, page);
                    let deleted = library.delete_page(doc, page).await;
                    if self.excused(deleted).is_some() && self.doc(Doc::Listed) == Some(doc) {
                        self.devices[at].taken_out = Some(page);
                    }
                }
            }
            Act::PutBack => {
                // the ids set replace the whole list, with what another device added to it
                if self.devices.len() == 1
                    && let Some(doc) = self.doc(Doc::Listed)
                    && let Some(page) = self.devices[at].taken_out
                {
                    let mut pages = page_order(&library, doc).await;
                    if !pages.contains(&page) {
                        pages.push(page);
                        // a page not seen yet, as after a stale first answer, goes with the old list
                        for listed in self.account.pages(doc) {
                            if !pages.contains(&listed) {
                                self.account.note_deleted(doc, listed);
                            }
                        }
                        let set = library.set_pages(doc, &pages).await;
                        if self.excused(set).is_some() {
                            let left_out = !self.account.pages(doc).contains(&page);
                            if left_out {
                                self.account.note_ink_gone(doc, page);
                            }
                            self.devices[at].puts_back(doc, page, left_out);
                        }
                    }
                }
            }
            Act::MovePage(page, after) => {
                if let Some((doc, page)) = self.pick_page(at, page, true).await {
                    let mut others = page_order(&library, doc).await;
                    others.retain(|other| *other != page);
                    let slot = match usize::from(after) % (others.len() + 1) {
                        0 => PageSlot::Start,
                        after => PageSlot::After(others[after - 1]),
                    };
                    let moved = library.move_page(doc, page, slot).await;
                    self.excused(moved);
                }
            }
            Act::CopyPage(page, into, after) => {
                if let Some(from) = self.pick_page(at, page, true).await
                    && let Some(into) = self.doc(into)
                    && !shows_file_page(&library, from).await
                {
                    self.copy_page(at, from, into, after).await;
                }
            }
            Act::SetField(value) => {
                if let Some(doc) = self.doc(Doc::Notebook) {
                    let own = self.devices[at].field(value);
                    let field = own.map_or_else(
                        || ContentField::TextScale(f64::from(value) / 2.0 + 1.0),
                        |(field, _)| field,
                    );
                    let before = shown_content(&library, doc).await;
                    let set = library.set_content_field(doc, &field).await;
                    if self.excused(set).is_some() {
                        let changed = shown_content(&library, doc).await != before;
                        self.devices[at].did_set(Deed::Set(value), changed);
                    }
                }
            }
            Act::Define { own, author } => {
                let made = self.devices[at].deeds.iter().rev();
                let made = made.filter_map(|(deed, _)| match deed {
                    Deed::Made(made) => library.template(*made),
                    _ => None,
                });
                let template = if own {
                    made.into_iter().next()
                } else {
                    library.template(id("t0"))
                };
                if let Some(template) = template {
                    let mut definition = match template.definition().await {
                        Ok(definition) => definition,
                        Err(error) => {
                            self.excused::<(), _>(Err(error));
                            return;
                        }
                    };
                    definition.set_author(NAMES[usize::from(author)]);
                    let put = template.put_definition(&mut definition).await;
                    if self.excused(put).is_some() && own {
                        self.devices[at].did(Deed::Defined(template.id(), author));
                    }
                }
            }
            Act::Tag { page } => {
                let page = page.then(|| PageId::named("p0"));
                let tag = (page, format!("tag {}", self.mint()));
                self.tag(at, tag).await;
            }
            Act::TagAgain => {
                let removed = self.devices[at].deeds.iter().rev();
                let removed = removed.into_iter().find_map(|(deed, _)| match deed {
                    Deed::Untagged(tag) => Some(tag.clone()),
                    _ => None,
                });
                if let Some(tag) = removed {
                    self.tag(at, tag).await;
                }
            }
            Act::Untag(pick) => self.untag(at, pick).await,
            Act::Cancel => {}
            Act::Crash(_) | Act::SignInAgain | Act::Upgrade => {
                drop(library);
                self.restart(at, act).await;
            }
            Act::Advance(millis) => library.client().raw().platform().advance(u64::from(millis)),
            Act::LoseBlob(pick) => self.lost_blob |= self.devices[at].disk.lose(pick),
        }
    }

    async fn restart(&mut self, at: usize, act: &Act) {
        let account = Rc::clone(&self.account);
        let device = &mut self.devices[at];
        match act {
            Act::Crash(times) => {
                device.crash(&account.cloud, *times).await;
            }
            Act::SignInAgain => {
                let landed = |mark: &Mark| account.shows(mark);
                device.sign_in_again(&account.cloud, landed).await;
            }
            _ => device.upgrade(&account.cloud).await,
        }
    }

    /// draw on the shared page, after one of its strokes or at the end
    async fn draw(&mut self, at: usize, doc: ItemId, after: Option<u8>) {
        let x = f32::from(self.mint());
        let page = PageId::named("p0");
        let document = self.devices[at].library.document(doc);
        let Some(mut copy) = self.open(document, page).await else {
            return;
        };
        let mut edit = copy.edit().expect("an open page is edited");
        let shown = strokes(&edit.page().to_blocks());
        let after = after.and_then(|after| picked(&shown, after));
        let slot = after.map_or(At::End, |(after, _)| {
            At::After(edit.page().slot_of(after).expect("a shown stroke"))
        });
        edit.layer_at(self.layer)
            .expect("the layer")
            .add_stroke_from(slot, &stroke(x))
            .expect("a stroke");
        drop(edit);
        self.devices[at].did(Deed::Drew((doc, page, x.to_bits())));
        self.close(Held { doc, page, copy }).await;
    }

    /// draw on a page through a copy opened and closed for it
    async fn draw_on(&mut self, at: usize, doc: ItemId, page: PageId) {
        let document = self.devices[at].library.document(doc);
        if let Some(copy) = self.open(document, page).await {
            let mut held = Held { doc, page, copy };
            self.write(at, &mut held);
            self.close(held).await;
        }
    }

    /// erase one of the strokes the shared page shows, or the last one drawn here
    async fn erase(&mut self, at: usize, doc: ItemId, pick: Option<u8>) {
        let page = PageId::named("p0");
        let document = self.devices[at].library.document(doc);
        let Some(mut copy) = self.open(document, page).await else {
            return;
        };
        let mut edit = copy.edit().expect("an open page is edited");
        let shown = strokes(&edit.page().to_blocks());
        let target = if let Some(pick) = pick {
            picked(&shown, pick)
        } else {
            let mut deeds = self.devices[at].deeds.iter().rev();
            deeds.find_map(|(deed, _)| match deed {
                Deed::Drew((_, on, x)) if *on == page => {
                    shown.iter().find(|(_, start)| start == x).copied()
                }
                _ => None,
            })
        };
        if let Some((target, x)) = target {
            let slot = edit.page().slot_of(target).expect("a shown stroke");
            let ink = edit.page_mut();
            let erased = ink.erase_in(self.layer, [slot]).expect("an erase");
            ink.made(erased);
            let mark = (doc, page, x);
            self.erased.insert(mark);
            self.devices[at].did(Deed::Erased(mark));
        }
        drop(edit);
        self.close(Held { doc, page, copy }).await;
    }

    /// open a page of a document for writing
    async fn open(
        &self,
        document: Option<super::Document<Arc<DeviceLibrary>>>,
        page: PageId,
    ) -> Option<super::OpenPage<Arc<DeviceLibrary>>> {
        let page = self.excused(document?.page(page).await)??;
        self.excused(page.open(DeviceModel::Rm110).await)
    }

    /// draw on an open page
    fn write(&mut self, at: usize, held: &mut Held) {
        let x = f32::from(self.mint());
        let mut edit = held.copy.edit().expect("an open page is edited");
        edit.drawing_layer()
            .expect("a layer")
            .add_stroke_from(At::End, &stroke(x))
            .expect("a stroke");
        drop(edit);
        self.devices[at].did(Deed::Drew((held.doc, held.page, x.to_bits())));
    }

    async fn close(&self, held: Held) {
        match held.copy.close().await {
            Ok(()) | Err(FetchError::Account(_)) => {}
            Err(error) => panic!("a page did not close: {error:?}"),
        }
    }

    async fn copy_page(&mut self, at: usize, from: (ItemId, PageId), into: ItemId, after: u8) {
        let library = Arc::clone(&self.devices[at].library);
        let (source, page) = from;
        let ink = shown_page(&library, source, page).await;
        let Some(source) = library.document(source) else {
            return;
        };
        let Some(target) = library.document(into) else {
            return;
        };
        let Some(Some(original)) = self.excused(source.page(page).await) else {
            return;
        };
        let pages = page_order(&library, into).await;
        let copied = match usize::from(after) % (pages.len() + 1) {
            0 => target.copy_pages([&original], PagePosition::End).await,
            after => {
                let after = target.page(pages[after - 1]).await;
                let Some(Some(after)) = self.excused(after) else {
                    return;
                };
                after.copy_pages_after([&original]).await
            }
        };
        let Some(copy) = self.excused(copied).and_then(|mut copies| copies.next()) else {
            return;
        };
        let copy = copy.listed_id();
        self.devices[at].did(Deed::Listed(into, copy));
        let Some(shown) = shown_page(&library, into, copy).await else {
            let expected = ink.is_some_and(|ink| !resolved_starts(&ink).is_empty());
            let gone = self.account.was_deleted(into, copy) || self.lost_blob;
            assert!(!expected || gone, "a copy of page {page} shows no ink");
            return;
        };
        self.account.note_inked(into, copy);
        let copied = resolved_starts(&shown);
        for x in ink.iter().flat_map(resolved_starts) {
            assert!(
                copied.contains(&x) || self.erased.contains(&(from.0, page, x)),
                "a copy of page {page} lacks stroke {}",
                f32::from_bits(x)
            );
        }
        for x in copied {
            self.devices[at].did(Deed::Drew((into, copy, x)));
        }
    }

    async fn tag(&mut self, at: usize, tag: TagOf) {
        let Some(doc) = self.doc(Doc::Notebook) else {
            return;
        };
        let library = Arc::clone(&self.devices[at].library);
        let (page, name) = &tag;
        let added = match page {
            Some(page) => library.add_page_tag(doc, *page, name).await,
            None => library.add_tag(doc, name).await,
        };
        if self.excused(added).is_some() {
            self.devices[at].did(Deed::Tagged(tag));
        }
    }

    async fn untag(&mut self, at: usize, pick: Option<u8>) {
        let Some(doc) = self.doc(Doc::Notebook) else {
            return;
        };
        let library = Arc::clone(&self.devices[at].library);
        let content = library.content(doc).await.ok().flatten();
        let mut shown = content.map_or_default(|content| tag_names(&content));
        // a copy of the page carries its tags too
        shown.retain(|(page, _)| page.is_none_or(|page| page == "p0"));
        let tag = if let Some(pick) = pick {
            picked(&shown, pick)
        } else {
            let mut deeds = self.devices[at].deeds.iter().rev();
            deeds.find_map(|(deed, _)| match deed {
                Deed::Tagged(tag) if shown.contains(tag) => Some(tag.clone()),
                _ => None,
            })
        };
        if let Some(tag) = tag {
            let removed = match &tag {
                (Some(page), name) => library.remove_page_tag(doc, *page, name).await,
                (None, name) => library.remove_tag(doc, name).await,
            };
            if self.excused(removed).is_some() {
                self.devices[at].did(Deed::Untagged(tag));
            }
        }
    }

    #[expect(
        clippy::too_many_lines,
        reason = "a match with one arm for each thing the tablet does"
    )]
    fn tablet(&mut self, tablet: Tablet) {
        let now = crate::now_millis();
        let Some((notebook, listed)) = self.docs else {
            return;
        };
        let cloud = self.account.cloud.clone();
        let name = notebook.text();
        let shared = PageId::named("p0");
        let file = format!("{notebook}/{shared}.rm");
        match tablet {
            Tablet::Draws => {
                let x = f32::from(self.mint());
                let page = cloud.file(name.as_str(), &file).expect("the shared page");
                let mut page = crate::files::page::Page::read(&page).expect("a page reads");
                // as the tablet counts on past ids a page put back no longer holds
                page.mint_past(self.tablet_counter);
                {
                    let mut edit = page.edit_as(install(TABLET)).expect("a page is edited");
                    drawn(&mut edit, self.layer, At::End, &stroke(x));
                }
                self.tablet_counter = page.highest_counter();
                cloud.put_file(name.as_str(), &file, page.to_bytes(), now);
                self.tablet_drew.push((notebook, shared, x.to_bits()));
            }
            Tablet::RestoresPage(pick) => {
                let page = self
                    .account
                    .page(notebook, shared)
                    .expect("the shared page");
                let older = picked(&self.copies, pick).expect("a copy of the page");
                let ink = BlocksPage::read(&older).expect("a page reads");
                let (shown, then) = (resolved_starts(&page), resolved_starts(&ink));
                let mark = |x: &u32| (notebook, shared, *x);
                self.erased.extend(shown.difference(&then).map(mark));
                // the older page does not say what was erased since, so a device with edits on a
                // page that shows such a stroke brings it back
                let erased = self.erased.iter().filter(|mark| mark.1 == shared);
                self.restored.extend(erased.copied());
                self.restored.extend(then.iter().map(mark));
                cloud.put_file(name.as_str(), &file, older, now);
            }
            Tablet::Renames { item, name, ahead } => {
                let items: Vec<String> = cloud
                    .named_items()
                    .into_iter()
                    .map(|(item, _, _)| item)
                    .filter(|item| !self.is_kept_apart(ItemId::parse(item).expect("an id")))
                    .collect();
                if let Some(item) = picked(&items, item) {
                    cloud.edit_metadata(&item, |metadata| {
                        metadata.name = NAMES[usize::from(name)].to_owned();
                        metadata.last_modified = if ahead { 99_000_000_000_000 } else { 2000 };
                    });
                }
            }
            Tablet::SetsField(value) => {
                cloud.edit_content(name.as_str(), |content| {
                    content["textScale"] = json!(f64::from(value) + 1.5);
                });
            }
            Tablet::SetsFieldOf(at, value) => {
                let device = self.devices.get_mut(at);
                if let Some(device) = device
                    && let Some((field, key)) = device.field(value)
                {
                    cloud.edit_content(name.as_str(), |content| {
                        content[key] = match field {
                            ContentField::FontName(font) => json!(font),
                            ContentField::LineHeight(height) => json!(height),
                            ContentField::Margins(margins) => json!(margins),
                            _ => panic!("a device sets no other field"),
                        };
                    });
                    device.tablet_set(value, cloud.generation());
                }
            }
            Tablet::Defines(author) => {
                if let Some(mut definition) = self.account.definition(id("t0")) {
                    definition.set_author(NAMES[usize::from(author)]);
                    let name = id("t0").text();
                    let file = format!("{}.template", name.as_str());
                    cloud.put_file(name.as_str(), &file, definition.to_bytes(), now);
                }
            }
            Tablet::Tags => {
                let tag = format!("tablet {}", self.mint());
                cloud.edit_content(name.as_str(), |content| {
                    let added = json!({"name": tag, "timestamp": now});
                    match &mut content["tags"] {
                        Value::Array(tags) => tags.push(added),
                        tags => *tags = json!([added]),
                    }
                });
                self.tablet_tags.push(((None, tag), true));
            }
            Tablet::Untags(pick) => {
                let content = self.account.content(notebook).expect("a content");
                let mut tags = tag_names(&content);
                tags.retain(|(page, _)| page.is_none());
                if let Some(tag) = picked(&tags, pick) {
                    cloud.edit_content(name.as_str(), |content| {
                        let tags = content["tags"].as_array_mut().expect("tags");
                        tags.retain(|kept| kept["name"] != *tag.1);
                    });
                    self.tablet_tags.push((tag, false));
                }
            }
            Tablet::DeletesPage(Page(doc, pick)) => {
                let doc = self.doc(doc).expect("a document");
                let mut pages = self.account.pages(doc);
                pages.retain(|page| *page != shared);
                if let Some(page) = picked(&pages, pick) {
                    self.account.note_deleted(doc, page);
                    cloud.edit_content(doc.text().as_str(), |content| delete_page(content, page));
                }
            }
            Tablet::DeletesListed => {
                if cloud.entry(listed.text().as_str()).is_some() {
                    self.delete_listed(listed);
                }
            }
            Tablet::Purges(pick) => {
                let items: Vec<(ItemId, Parent)> = cloud
                    .named_items()
                    .into_iter()
                    .map(|(item, _, _)| {
                        let metadata = cloud.metadata(&item).expect("metadata that reads");
                        (ItemId::parse(&item).expect("an id"), metadata.parent())
                    })
                    .collect();
                let holds = |folder: ItemId| {
                    let mut parents = items.iter().map(|(_, parent)| *parent);
                    parents.any(|parent| parent == Parent::Folder(folder))
                };
                let trashed: Vec<ItemId> = items
                    .iter()
                    .filter(|(item, parent)| {
                        *parent == Parent::Trash && !self.is_kept_apart(*item) && !holds(*item)
                    })
                    .map(|(item, _)| *item)
                    .collect();
                if let Some(item) = picked(&trashed, pick) {
                    self.purged.insert(item);
                    cloud.remove_item(item.text().as_str());
                }
            }
        }
    }

    /// delete the document without `cPages`, and with it everything on it so far
    fn delete_listed(&mut self, listed: ItemId) {
        let deeds = self.devices.iter().flat_map(|device| &device.deeds);
        for (deed, _) in deeds {
            match deed {
                Deed::Drew(mark) if mark.0 == listed => {
                    self.erased.insert(*mark);
                    self.account.note_deleted(listed, mark.1);
                }
                Deed::Listed(doc, page) if *doc == listed => {
                    self.account.note_deleted(listed, *page);
                }
                _ => {}
            }
        }
        for page in ["l0", "l1"] {
            self.account.note_deleted(listed, PageId::named(page));
        }
        let seeded = self.tablet_drew.iter().filter(|mark| mark.0 == listed);
        self.erased.extend(seeded.copied());
        self.account.cloud.remove_item(listed.text().as_str());
    }

    fn fault(&mut self, fault: Fault, count: u64) {
        let cloud = &self.account.cloud;
        match fault {
            Fault::Fail => cloud.fail_requests(count),
            Fault::ServerError => cloud.server_errors(count),
            Fault::LoseAnswer => cloud.lose_answers(count),
            Fault::LoseRootAnswer => cloud.lose_root_write_answers(count),
            Fault::Truncate => cloud.truncate_reads(count),
            Fault::StealRace => cloud.steal_races(count),
            Fault::Swallow => {
                cloud.swallow_responses(count);
                // the sync that meets it goes on, and may succeed
                for device in &mut self.devices {
                    device.in_doubt = true;
                }
            }
            Fault::Stale(back) => {
                let root = self.account.earlier_root(usize::from(back));
                let count = usize::try_from(count).expect("a small count");
                cloud.answer_roots_with(std::iter::repeat_n(root, count));
            }
        }
    }

    fn calm(&self) {
        let cloud = &self.account.cloud;
        cloud.fail_requests(0);
        cloud.server_errors(0);
        cloud.lose_answers(0);
        cloud.lose_root_write_answers(0);
        cloud.truncate_reads(0);
        cloud.steal_races(0);
        cloud.swallow_responses(0);
        cloud.answer_roots_with([]);
    }

    /// let every device sync over a network that works, and check that nothing was lost
    ///
    /// These losses are allowed, each a limit `docs/crdt.md` or the library's docs give:
    /// - a tag whose write landed unheard and that another device removed comes back
    /// - a tag or field set back after more unheard writes than the points kept for them, or
    ///   while the released version waited to hear of one, may stay as another write left it
    /// - a device that purges an item gives up its own edits to it, though another device's
    ///   restore keeps the item
    /// - a field reported as overwritten, as when a device set it on an old copy
    /// - a field set back before a sync may have sent it counts as not set, so what the tablet set
    ///   meanwhile holds
    /// - a device just signed in takes a stale first answer for the account, so a tag or
    ///   field it leaves as that showed it changes nothing, and a name or definition it gives loses
    ///   to one it has not seen that is timed ahead
    /// - an item one device purged and another put back is as the other last knew it
    /// - a page added to a list without `cPages` after a page another device deleted has no place
    ///   there, and is left out of a list reported as overwritten
    /// - what a store lost, or an edit another device's delete left nowhere to go, is kept as a
    ///   conflict or reported lost, and not sent
    async fn settle_and_check(&mut self) {
        self.calm();
        for at in 0..self.devices.len() {
            if let Some(held) = self.devices[at].open.take() {
                self.close(held).await;
            }
            self.during(at, Call::Save, &[]).await;
        }
        for _ in 0..3 {
            for at in 0..self.devices.len() {
                self.sync_quietly(at).await;
            }
        }
        for at in 0..self.devices.len() {
            self.during(at, Call::Save, &[]).await;
        }
        self.check_agreement().await;
        for device in &self.devices {
            for kept in device.library.kept_conflicts() {
                assert!(
                    device.told.contains(&kept),
                    "device {} kept a copy and no sync said so: {kept:?}",
                    device.at
                );
            }
        }
        self.check_deeds().await;
        self.check_reopened().await;
    }

    async fn sync_quietly(&mut self, at: usize) {
        let library = Arc::clone(&self.devices[at].library);
        let options = SyncOptions::default();
        let sync = pin!(library.sync(&options));
        self.devices[at].starts_at(self.account.cloud.generation());
        let outcome = watched(&self.account, sync, || false).await;
        let outcome = outcome.expect("a sync that is not stopped ends");
        assert!(outcome.is_ok(), "device {at} does not sync: {outcome:?}");
        self.ended(at, Ended::Synced(outcome));
    }

    /// check that every device shows what the account holds, with nothing left to send
    async fn check_agreement(&self) {
        let account = &self.account;
        let named: BTreeMap<ItemId, String> = account
            .cloud
            .named_items()
            .into_iter()
            .map(|(item, name, _)| (ItemId::parse(&item).expect("an id"), name))
            .collect();
        let agreed = fields(&self.devices[0].library.tree());
        let shown = agreed
            .iter()
            .map(|(item, (name, ..))| (*item, name.clone()));
        assert_eq!(
            shown.collect::<BTreeMap<_, _>>(),
            named,
            "a device shows what the account holds"
        );
        for device in &self.devices {
            let (at, library) = (device.at, &device.library);
            assert_eq!(library.unsent(), 0, "device {at} has edits queued");
            assert_eq!(fields(&library.tree()), agreed, "device {at} disagrees");
            for item in named.keys() {
                match account
                    .cloud
                    .metadata(item.text().as_str())
                    .map(|metadata| metadata.kind())
                {
                    Some(ItemKind::Document) => self.check_document(device, *item).await,
                    Some(ItemKind::Template) => {
                        let template = library.template(*item).expect("a template");
                        let mut definition = account.definition(*item).expect("a definition");
                        // a tablet renames only the `.metadata`, which names it here
                        definition.named_as_read(&named[item]);
                        assert_eq!(
                            template.definition().await.expect("a definition"),
                            definition,
                            "device {at} shows another definition of {item}"
                        );
                    }
                    _ => {}
                }
            }
            self.check_conflicts(device);
        }
    }

    async fn check_document(&self, device: &Device, doc: ItemId) {
        let (at, library) = (device.at, &device.library);
        let content = library.content(doc).await.expect("a content");
        assert_eq!(
            content.as_deref(),
            self.account.content(doc).as_ref(),
            "device {at} shows another content of {doc}"
        );
        for page in self.account.pages(doc) {
            let landed = self.account.page(doc, page).map(|page| page.to_bytes());
            let shown = shown_page(library, doc, page).await;
            assert_eq!(
                shown.map(|page| page.to_bytes()),
                landed,
                "device {at} shows page {page} otherwise"
            );
            if let Some(bytes) = landed {
                assert_eq!(
                    merge_pages(&bytes, &bytes).expect("merges").to_bytes(),
                    bytes,
                    "page {page} changes merging with itself"
                );
            }
        }
    }

    /// check that each edit kept back was for a reason the history gives
    fn check_conflicts(&self, device: &Device) {
        let conflicts = device.library.kept_conflicts();
        for kept in &conflicts {
            let deleted = |file: EditableFile| match file {
                EditableFile::Page(page) => {
                    let of_document = |other: &FileConflict| other.id() == kept.id();
                    let mut others = conflicts.iter().filter(|other| of_document(other));
                    self.account.was_deleted(kept.id(), page)
                        // a page goes with the list that has it
                        || others.any(|other| other.file() == EditableFile::Content)
                        // a page added after one that left a plain list has no place in it
                        || self.docs.is_some_and(|(_, listed)| kept.id() == listed)
                }
                _ => false,
            };
            let listed = self.docs.is_some_and(|(_, listed)| kept.id() == listed);
            let known = match kept.reason() {
                // a contradictory merge order, and an install that was renumbered
                ConflictReason::Unresolved(_) | ConflictReason::Page(MergeError::Authors(_)) => {
                    true
                }
                ConflictReason::PageDeleted => deleted(kept.file()),
                ConflictReason::Purged | ConflictReason::Unrecoverable => {
                    listed || self.purged.contains(&kept.id()) || self.lost_blob
                }
                ConflictReason::Unreadable(_) => self.lost_blob,
                ConflictReason::Content(_) => listed,
                _ => false,
            };
            assert!(known, "device {} kept a copy: {kept:?}", device.at);
        }
    }

    /// check that everything each device did shows in the account, or is kept as a conflict
    async fn check_deeds(&self) {
        let mut kept_files: HashSet<(ItemId, EditableFile)> = HashSet::new();
        let mut kept_marks: HashSet<Mark> = HashSet::new();
        let mut unreadable: HashSet<(ItemId, PageId)> = HashSet::new();
        for device in &self.devices {
            for copy in device.library.kept_conflicts() {
                kept_files.insert((copy.id(), copy.file()));
                if let EditableFile::Page(page) = copy.file() {
                    match device.library.conflict_bytes(&copy).await {
                        Ok(bytes) => {
                            let ink = BlocksPage::read(&bytes).expect("a conflict copy reads");
                            let marks = resolved_starts(&ink);
                            kept_marks.extend(marks.into_iter().map(|x| (copy.id(), page, x)));
                        }
                        Err(error) => {
                            assert!(self.lost_blob, "a conflict copy is gone: {error:?}");
                            unreadable.insert((copy.id(), page));
                        }
                    }
                }
            }
        }
        let is_kept = |mark: &Mark| {
            kept_marks.contains(mark)
                || unreadable.contains(&(mark.0, mark.1))
                || self.erased.contains(mark)
                || self.account.went_with_its_page(mark)
        };
        for mark in &self.tablet_drew {
            assert!(
                self.account.shows(mark) || is_kept(mark),
                "the tablet's stroke {} was lost",
                f32::from_bits(mark.2)
            );
        }
        for device in &self.devices {
            for (deed, kept) in &device.deeds {
                if *kept == Kept::Unsure {
                    continue;
                }
                let shows = match deed {
                    Deed::Drew(mark) => {
                        self.account.shows(mark)
                            || is_kept(mark)
                            || device.deleted.contains(&(mark.0, mark.1))
                    }
                    // an erase kept as a conflict was not sent
                    Deed::Erased(mark) => {
                        !self.account.shows(mark)
                            || self.restored.contains(mark)
                            || kept_files.contains(&(mark.0, EditableFile::Page(mark.1)))
                    }
                    Deed::Listed(doc, page) => {
                        self.account.pages(*doc).contains(page)
                            || self.account.was_deleted(*doc, *page)
                            || kept_files.contains(&(*doc, EditableFile::Page(*page)))
                            || kept_files.contains(&(*doc, EditableFile::Content))
                            || (self.doc(Doc::Listed) == Some(*doc)
                                && self.overwrote(device, *doc, "pages"))
                    }
                    Deed::Made(item) => {
                        self.account.cloud.entry(item.text().as_str()).is_some()
                            || self.purged.contains(item)
                            || (self.lost_blob && self.reported.contains(item))
                    }
                    // another device's edit puts it back
                    Deed::Purged(item) => {
                        self.devices.len() > 1
                            || self.account.cloud.entry(item.text().as_str()).is_none()
                            || self.purges_lost.contains(item)
                            || device.went_back
                    }
                    _ => true,
                };
                assert!(shows, "device {} lost {deed:?}", device.at);
            }
            self.check_values(device, &kept_files);
        }
        if let Some((notebook, _)) = self.docs
            && !kept_files.contains(&(notebook, EditableFile::Content))
        {
            self.check_tags(notebook);
        }
    }

    /// whether a sync of `device` reported that `field` of an item was overwritten
    fn overwrote(&self, device: &Device, item: ItemId, field: &str) -> bool {
        self.overwritten
            .contains(&(device.at, item, field.to_owned()))
    }

    /// check the last value of what only this device sets
    fn check_values(&self, device: &Device, kept_files: &HashSet<(ItemId, EditableFile)>) {
        let cloud = &self.account.cloud;
        let renamed = device.last(|deed| match deed {
            Deed::Renamed(name) => Some(*name),
            _ => None,
        });
        if let Some(names) = renamed
            && !device.went_back
        {
            let own = id(&format!("own {}", device.at));
            let metadata = cloud.metadata(own.text().as_str()).expect("the own folder");
            assert!(
                names
                    .iter()
                    .any(|name| NAMES[usize::from(*name)] == metadata.name()),
                "device {} renamed its folder to {names:?} and it is {}",
                device.at,
                metadata.name()
            );
        }
        let set = device.last(|deed| match deed {
            Deed::Set(value) => Some(*value),
            _ => None,
        });
        if let Some((notebook, _)) = self.docs
            && let Some(values) = set
            && !device.lost_points
            && !device.went_back
            && !kept_files.contains(&(notebook, EditableFile::Content))
        {
            let bytes = cloud.file(notebook.text().as_str(), &format!("{notebook}.content"));
            let content: Value =
                serde_json::from_slice(&bytes.expect("a content")).expect("a content is json");
            let landed = values.iter().any(|value| {
                device
                    .field(*value)
                    .is_none_or(|(field, name)| match field {
                        ContentField::FontName(font) => content[name] == font,
                        ContentField::LineHeight(height) => content[name] == json!(height),
                        ContentField::Margins(margins) => content[name] == margins,
                        _ => true,
                    })
            });
            let reported =
                (device.field(0)).is_some_and(|(_, name)| self.overwrote(device, notebook, name));
            assert!(
                landed || reported,
                "device {} set its field to {values:?}",
                device.at
            );
        }
        let made: BTreeSet<ItemId> = device
            .deeds
            .iter()
            .filter_map(|(deed, _)| match deed {
                Deed::Defined(template, _) => Some(*template),
                _ => None,
            })
            .collect();
        for template in made {
            let authors = device.last(|deed| match deed {
                Deed::Defined(defined, author) if *defined == template => Some(*author),
                _ => None,
            });
            if let Some(authors) = authors
                && let Some(definition) = self.account.definition(template)
                && !device.lost_points
                && !device.went_back
                && !self.purged.contains(&template)
                && !kept_files.contains(&(template, EditableFile::Template))
            {
                let known = authors.iter().map(|author| NAMES[usize::from(*author)]);
                assert!(
                    known
                        .into_iter()
                        .any(|author| author == definition.author()),
                    "device {} defined {template} as {authors:?}",
                    device.at
                );
            }
        }
    }

    fn check_tags(&self, notebook: ItemId) {
        // in the order each did
        let mut history: BTreeMap<TagOf, Vec<Tagging<'_>>> = BTreeMap::new();
        for device in &self.devices {
            for (deed, kept) in &device.deeds {
                let (tag, added) = match deed {
                    Deed::Tagged(tag) => (tag, true),
                    Deed::Untagged(tag) => (tag, false),
                    _ => continue,
                };
                let entry = (Some(device), added, *kept);
                history.entry(tag.clone()).or_default().push(entry);
            }
        }
        for (tag, added) in &self.tablet_tags {
            let entry = (None, *added, Kept::Saved);
            history.entry(tag.clone()).or_default().push(entry);
        }
        let landed = self.account.tags(notebook);
        for (tag, events) in history {
            let who = |device: Option<&Device>| device.map(|device| device.at);
            let (first, ..) = events[0];
            let alone = events.iter().all(|(device, ..)| who(*device) == who(first));
            let sure = events.iter().all(|(.., kept)| *kept != Kept::Unsure);
            let adds = events.iter().filter(|(_, added, _)| *added).count();
            let shown = landed.contains(&tag);
            let points = |device: Option<&Device>| {
                device.is_none_or(|device| !device.lost_points && !device.went_back)
            };
            if !sure {
                continue;
            }
            if alone {
                let (_, added, _) = events[events.len() - 1];
                assert!(
                    shown == added || !points(first),
                    "{tag:?} was last {} by device {:?}, and the account shows otherwise",
                    if added { "added" } else { "removed" },
                    who(first)
                );
            } else if adds == events.len() {
                assert!(shown, "{tag:?} was lost");
            } else if adds == 1 {
                let adder = events.iter().find(|(_, added, _)| *added);
                let (adder, ..) = adder.expect("one add");
                let in_doubt = adder.is_some_and(|device| device.in_doubt);
                assert!(!shown || in_doubt, "{tag:?} came back");
            }
        }
    }

    /// check that what was saved opens to the same library, that an idle sync writes nothing,
    /// and that a new device reads the whole account
    async fn check_reopened(&mut self) {
        let account = Rc::clone(&self.account);
        let shared = PageId::named("p0");
        for at in 0..self.devices.len() {
            let device = &mut self.devices[at];
            assert!(!device.library.has_unsaved(), "everything was saved");
            let before = fields(&device.library.tree());
            device.crash(&account.cloud, 1).await;
            assert_eq!(
                fields(&device.library.tree()),
                before,
                "device {at} reopened changed"
            );
            if let Some((notebook, _)) = self.docs {
                let shown = shown_page(&device.library, notebook, shared).await;
                let landed = account.page(notebook, shared);
                assert_eq!(
                    shown.map(|page| page.to_bytes()),
                    landed.map(|page| page.to_bytes()),
                    "device {at} reopened to another page"
                );
            }
        }
        let writes = account.cloud.traffic().root_writes;
        for at in 0..self.devices.len() {
            self.sync_quietly(at).await;
        }
        assert_eq!(
            account.cloud.traffic().root_writes,
            writes,
            "an idle sync wrote"
        );
        let agreed = fields(&self.devices[0].library.tree());
        let new = Device::sign_in(&account.cloud, self.devices.len(), false).await;
        let outcome = new.library.sync(&SyncOptions::default()).await;
        let outcome = outcome.expect("a first sync");
        assert!(
            outcome.report().skipped().is_empty() && outcome.report().not_found().is_empty(),
            "a new device cannot read the account: {outcome:?}"
        );
        assert_eq!(
            fields(&new.library.tree()),
            agreed,
            "a new device disagrees"
        );
    }
}

/// the item of `from` a small number picks
fn picked<T: Clone>(from: &[T], pick: u8) -> Option<T> {
    from.get(usize::from(pick) % from.len().max(1)).cloned()
}

/// whether `step` ends the process of the device `at`, or drops what it runs
const fn ends_call(at: usize, step: &Step) -> bool {
    matches!(
        step,
        Step::Act(on, Act::Crash(_) | Act::Cancel | Act::SignInAgain | Act::Upgrade) if *on == at
    )
}

/// delete a page as the tablet does
fn delete_page(content: &mut Value, page: PageId) {
    let id = json!(page);
    if let Some(pages) = content.pointer_mut("/cPages/pages") {
        let mut pages = pages.as_array_mut().into_iter().flatten();
        let entry = pages.find(|entry| entry["id"] == id).expect("a page");
        entry["deleted"] = json!({"timestamp": "1:900", "value": 1});
    } else {
        let pages = content["pages"].as_array_mut().expect("a page list");
        pages.retain(|listed| *listed != id);
        content["pageCount"] = json!(pages.len());
    }
}

/// how a history starts
#[derive(Debug, Clone, Copy, Default)]
struct Start {
    /// whether the account is empty
    bare: bool,
    /// whether the released version runs on the first device and each second one after it, or
    /// on the others
    first_released: bool,
}

/// run `steps` on `count` devices
fn converges(count: usize, start: Start, steps: &[Step]) {
    let mut history = pin!(async {
        let mut world = World::new(count, start).await;
        for step in steps {
            world.run(step).await;
            crate::link::test_platform::advance(STEP_MILLIS);
        }
        world.settle_and_check().await;
    });
    let mut polls = 0;
    block_on(std::future::poll_fn(|context| {
        polls += 1;
        assert!(
            polls < MOST_POLLS,
            "a call waits for something never let go"
        );
        history.as_mut().poll(context)
    }));
}

/// `cases` histories unless `PROPTEST_CASES` is set, each made as short as it goes if it fails
fn config(cases: u32) -> ProptestConfig {
    ProptestConfig {
        max_shrink_iters: 20_000,
        ..crate::proptest_config(cases)
    }
}

proptest! {
    #![proptest_config(config(8))]

    #[test]
    fn three_devices_with_faults_converge(steps in step::history(3, 0..30)) {
        converges(3, Start::default(), &steps);
    }
}

proptest! {
    #![proptest_config(config(64))]

    #[test]
    #[ignore = "long; run weekly by rust-long.yml"]
    fn a_device_alone_through_faults_loses_nothing(
        bare in proptest::bool::weighted(0.2),
        first_released in any::<bool>(),
        steps in step::history(1, 0..40)
    ) {
        converges(1, Start { bare, first_released }, &steps);
    }

    #[test]
    #[ignore = "long; run weekly by rust-long.yml"]
    fn two_devices_through_faults_converge(steps in step::history(2, 0..40)) {
        converges(2, Start::default(), &steps);
    }

    #[test]
    #[ignore = "long; run weekly by rust-long.yml"]
    fn many_devices_converge_over_long_histories(
        devices in 3..=8usize,
        steps in step::history(8, 50..200)
    ) {
        let steps: Vec<Step> = steps
            .into_iter()
            .map(|step| step.on(&|at| at % devices))
            .collect();
        converges(devices, Start::default(), &steps);
    }
}
