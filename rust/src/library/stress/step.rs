//! the steps of a history, and how they are generated
//!
//! A pick is a small number taken modulo what there is to pick from, so a history reads the same
//! after another step is taken out of it.

use super::shorten::Shortened;
use proptest::prelude::*;

/// one step of a history
#[derive(Debug, Clone)]
pub(super) enum Step {
    /// a device does something
    Act(usize, Act),
    /// a device starts a call, and each step happens at its moment while the call runs
    During(usize, Call, Vec<(Moment, Self)>),
    /// the tablet does something, straight in the account
    Tablet(Tablet),
    /// the next requests, whoever sends them, meet a fault
    Fault(Fault, u8),
}

/// a call that waits on the account, the store or the saved state
#[derive(Debug, Clone, Copy)]
pub(super) enum Call {
    Sync,
    /// sync until what was edited before is sent, for up to this many seconds
    SyncUntilSent(u8),
    Save,
    /// replace the saved log with a snapshot
    Compact,
    Prune,
}

/// when a step happens while a call runs
#[derive(Debug, Clone, Copy)]
pub(super) enum Moment {
    /// after the call has been polled this many more times
    Polls(u8),
    /// once the account has acted on the call's root write and not answered it
    RootWritten,
}

/// something a device does
#[derive(Debug, Clone)]
pub(super) enum Act {
    Rename(u8, u8),
    /// rename the folder only this device renames
    RenameOwn(u8),
    Move(u8, u8),
    Trash(u8),
    Restore(u8),
    Star(u8, bool),
    CreateFolder(u8),
    CreateDocument,
    CreateTemplate,
    /// purge what is in the trash
    Purge,
    /// draw on the shared page, at the end or after a stroke it shows
    Draw(Option<u8>),
    /// erase a stroke the shared page shows, or the last one drawn here
    Erase(Option<u8>),
    /// draw on another page of a document
    DrawOn(Page),
    /// draw on the last page added or copied here
    DrawOnAdded,
    /// open a page, unless one is open, and draw on it without closing it
    Write(Page),
    /// close the open page, or only drop it
    Close {
        dropped: bool,
    },
    AddPage(Doc, u8),
    /// delete a page other than the shared one
    DeletePage(Page),
    /// list again the page last deleted from the document without `cPages`, by the only device
    PutBack,
    MovePage(Page, u8),
    /// copy a page into a document, after one of its pages or at the end
    CopyPage(Page, Doc, u8),
    /// set the `.content` field this device sets, to one of a few values
    SetField(u8),
    /// set the author of the first template's definition, or of the last one made here
    Define {
        own: bool,
        author: u8,
    },
    /// add a new tag to the notebook, or to its shared page
    Tag {
        page: bool,
    },
    /// add back the last tag removed here
    TagAgain,
    /// remove a tag the notebook or its shared page shows, or the last one added here
    Untag(Option<u8>),
    /// the process dies, losing whatever it had not saved, and restarts this many times
    Crash(u8),
    /// drop the call under way and keep the process
    Cancel,
    /// sign out and in again as the same device
    SignInAgain,
    /// a device of the released version restarts as this version
    Upgrade,
    Advance(u16),
    /// the store loses a blob
    LoseBlob(u8),
}

/// a document that has pages
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) enum Doc {
    /// one with `cPages`
    Notebook,
    /// one that lists its page ids as documents did before `cPages`
    Listed,
}

/// a page of a document
#[derive(Debug, Clone, Copy)]
pub(super) struct Page(pub(super) Doc, pub(super) u8);

/// something the tablet does
#[derive(Debug, Clone, Copy)]
pub(super) enum Tablet {
    Draws,
    /// put the shared page back to an older copy
    RestoresPage(u8),
    Renames {
        item: u8,
        name: u8,
        ahead: bool,
    },
    /// set the text scale, which only a fourth device and those after it set
    SetsField(u8),
    /// set the field only this device sets
    SetsFieldOf(usize, u8),
    Defines(u8),
    Tags,
    Untags(u8),
    /// delete a page other than the shared one
    DeletesPage(Page),
    /// delete the document that has no `cPages`
    DeletesListed,
    /// purge an item with nothing in it from the trash
    Purges(u8),
}

/// what the next requests meet
#[derive(Debug, Clone, Copy)]
pub(super) enum Fault {
    /// the request never arrives
    Fail,
    ServerError,
    LoseAnswer,
    /// the root write lands and its answer does not arrive
    LoseRootAnswer,
    Truncate,
    /// another device moves the root just before the write
    StealRace,
    /// the root write lands and is answered as if it had not
    Swallow,
    /// root reads are answered with the root this many moves back
    Stale(u8),
}

impl Step {
    /// the step with each device renumbered by `to`
    pub(super) fn on(self, to: &impl Fn(usize) -> usize) -> Self {
        match self {
            Self::Act(at, act) => Self::Act(to(at), act),
            Self::During(at, call, steps) => {
                let steps = steps
                    .into_iter()
                    .map(|(moment, step)| (moment, step.on(to)));
                Self::During(to(at), call, steps.collect())
            }
            Self::Tablet(Tablet::SetsFieldOf(at, value)) => {
                Self::Tablet(Tablet::SetsFieldOf(to(at), value))
            }
            other => other,
        }
    }
}

/// a history of `devices` devices, made of runs of steps of which some stay on one device
pub(super) fn history(
    devices: usize,
    runs: std::ops::Range<usize>,
) -> impl Strategy<Value = Vec<Step>> {
    let alone = step(devices).prop_map(|step| vec![step]);
    let run = (0..devices, proptest::collection::vec(step(devices), 2..8)).prop_map(
        |(focus, steps)| -> Vec<Step> {
            steps.into_iter().map(|step| step.on(&|_| focus)).collect()
        },
    );
    let mix = prop_oneof![
        16 => alone,
        8 => run,
        2 => stale_restart(devices),
        1 => set_back(devices),
        1 => made_beside_a_prune(devices),
        1 => taken_out_and_back(devices),
        1 => purged_after_a_restore(devices),
    ];
    let runs = proptest::collection::vec(mix, runs);
    Shortened(runs.prop_map(|runs| runs.concat()))
}

/// a restart whose first sync, after a few edits, is answered with an older root
fn stale_restart(devices: usize) -> impl Strategy<Value = Vec<Step>> {
    let restart = prop_oneof![
        2 => (1..4u8).prop_map(Act::Crash),
        2 => Just(Act::Upgrade),
        1 => Just(Act::SignInAgain),
    ];
    let edits = proptest::collection::vec(act(), 0..3);
    (0..devices, restart, edits, 1..6u8, 1..4u8).prop_map(|(at, restart, edits, back, count)| {
        let acts = std::iter::once(restart).chain(edits);
        acts.map(|act| Step::Act(at, act))
            .chain([
                Step::Fault(Fault::Stale(back), count),
                Step::During(at, Call::Sync, Vec::new()),
            ])
            .collect()
    })
}

/// items made while their device prunes the store, first once it holds an account that may still
/// list nothing to keep
fn made_beside_a_prune(devices: usize) -> impl Strategy<Value = Vec<Step>> {
    let made = prop_oneof![Just(Act::CreateDocument), Just(Act::CreateTemplate)];
    let made = proptest::collection::vec((0..4u8, made), 1..3);
    (0..devices, made).prop_map(|(at, made)| {
        let made = made
            .into_iter()
            .map(|(polls, act)| (Moment::Polls(polls), Step::Act(at, act)));
        vec![
            Step::During(at, Call::Sync, Vec::new()),
            Step::During(at, Call::Prune, made.collect()),
        ]
    })
}

/// a change set back after its write may have landed unheard, the root read next maybe from before
/// that write, and edits made while the set back one is sent
fn set_back(devices: usize) -> impl Strategy<Value = Vec<Step>> {
    let change = prop_oneof![
        3 => (0..3u8, 1..3u8).prop_map(|(value, by)| {
            let other = (value + by) % 3;
            [value, other, value].map(Act::SetField)
        }),
        1 => any::<bool>()
            .prop_map(|page| [Act::Tag { page }, Act::Untag(None), Act::TagAgain]),
    ];
    let unheard = prop_oneof![Just(Act::Crash(1)).prop_map(Some), Just(None),];
    let elsewhere = proptest::option::of(0..3u8);
    let edits = proptest::collection::vec(prop_oneof![Just(Act::Tag { page: false }), act()], 0..4);
    let after = (any::<bool>(), any::<bool>());
    (0..devices, change, unheard, elsewhere, after, edits).prop_map(
        |(at, [first, change, back], unheard, elsewhere, (killed, stale), edits)| {
            let during = |call| Step::During(at, call, Vec::new());
            let written = |act| (Moment::RootWritten, Step::Act(at, act));
            let mut steps = vec![
                Step::Act(at, first),
                during(Call::Sync),
                Step::Act(at, change),
            ];
            if unheard.is_none() {
                steps.push(Step::Fault(Fault::LoseRootAnswer, 1));
            }
            let kill = unheard.into_iter().map(written).collect();
            steps.push(Step::During(at, Call::Sync, kill));
            let tablet = elsewhere.map(|value| Tablet::SetsFieldOf(at, value));
            steps.extend(tablet.map(Step::Tablet));
            steps.push(Step::Act(at, back));
            if killed {
                steps.extend([during(Call::Save), Step::Act(at, Act::Crash(1))]);
            }
            if stale {
                steps.push(Step::Fault(Fault::Stale(1), 1));
            }
            let edits = edits.into_iter().map(written).collect();
            steps.push(Step::During(at, Call::Sync, edits));
            steps
        },
    )
}

/// ink on a page of the document without `cPages`, which is taken out before a sync and put back
/// as the sync runs
fn taken_out_and_back(devices: usize) -> impl Strategy<Value = Vec<Step>> {
    (0..devices, 0..4u8, 0..60u8).prop_map(|(at, page, polls)| {
        let page = Page(Doc::Listed, page);
        vec![
            Step::Act(at, Act::DrawOn(page)),
            Step::Act(at, Act::DeletePage(page)),
            Step::During(
                at,
                Call::Sync,
                vec![(Moment::Polls(polls), Step::Act(at, Act::PutBack))],
            ),
        ]
    })
}

/// an item the tablet purged that an edit puts back unheard, purged here before a sync that is
/// answered with the root from before it was back
fn purged_after_a_restore(devices: usize) -> impl Strategy<Value = Vec<Step>> {
    (0..devices, 0..16u8, 0..3u8, any::<bool>()).prop_map(|(at, item, trashed, starred)| {
        let sync = || Step::During(at, Call::Sync, Vec::new());
        vec![
            Step::Act(at, Act::Trash(item)),
            sync(),
            Step::Tablet(Tablet::Purges(trashed)),
            Step::Act(at, Act::Star(item, starred)),
            Step::Fault(Fault::LoseRootAnswer, 1),
            sync(),
            Step::Act(at, Act::Purge),
            Step::Fault(Fault::Stale(1), 1),
            sync(),
        ]
    })
}

fn step(devices: usize) -> impl Strategy<Value = Step> {
    prop_oneof![
        8 => plain(devices),
        3 => during(devices),
    ]
}

/// a step that holds no other
fn plain(devices: usize) -> impl Strategy<Value = Step> {
    prop_oneof![
        20 => (0..devices, act()).prop_map(|(at, act)| Step::Act(at, act)),
        6 => (0..devices).prop_map(|at| Step::During(at, Call::Sync, Vec::new())),
        2 => (0..devices, call()).prop_map(|(at, call)| Step::During(at, call, Vec::new())),
        4 => tablet().prop_map(Step::Tablet),
        3 => (fault(), 1..4u8).prop_map(|(fault, count)| Step::Fault(fault, count)),
    ]
}

fn during(devices: usize) -> impl Strategy<Value = Step> {
    let nested = (moment(), plain(devices), any::<bool>());
    let call = prop_oneof![4 => Just(Call::Sync), 1 => call()];
    let steps = proptest::collection::vec(nested, 1..4);
    (0..devices, call, steps).prop_map(|(at, call, steps)| {
        let steps = steps.into_iter().map(|(moment, step, elsewhere)| {
            let step = if elsewhere { step } else { step.on(&|_| at) };
            (moment, step)
        });
        Step::During(at, call, steps.collect())
    })
}

fn call() -> impl Strategy<Value = Call> {
    prop_oneof![
        3 => Just(Call::Save),
        3 => prop_oneof![Just(0), Just(3), Just(60)].prop_map(Call::SyncUntilSent),
        1 => Just(Call::Compact),
        1 => Just(Call::Prune),
    ]
}

fn moment() -> impl Strategy<Value = Moment> {
    prop_oneof![
        3 => (0..12u8).prop_map(Moment::Polls),
        3 => (0..80u8).prop_map(Moment::Polls),
        2 => Just(Moment::RootWritten),
    ]
}

fn doc() -> impl Strategy<Value = Doc> {
    prop_oneof![2 => Just(Doc::Notebook), 1 => Just(Doc::Listed)]
}

fn page() -> impl Strategy<Value = Page> {
    (doc(), 0..8u8).prop_map(|(doc, page)| Page(doc, page))
}

fn act() -> impl Strategy<Value = Act> {
    let pick = || 0..16u8;
    let value = || 0..3u8;
    let edits = prop_oneof![
        5 => proptest::option::weighted(0.3, pick()).prop_map(Act::Draw),
        3 => proptest::option::of(pick()).prop_map(Act::Erase),
        2 => page().prop_map(Act::DrawOn),
        2 => Just(Act::DrawOnAdded),
        2 => page().prop_map(Act::Write),
        2 => any::<bool>().prop_map(|dropped| Act::Close { dropped }),
        3 => (doc(), pick()).prop_map(|(doc, after)| Act::AddPage(doc, after)),
        1 => page().prop_map(Act::DeletePage),
        1 => Just(Act::PutBack),
        1 => (page(), pick()).prop_map(|(page, after)| Act::MovePage(page, after)),
        3 => (page(), doc(), pick()).prop_map(|(page, into, after)| Act::CopyPage(page, into, after)),
        3 => value().prop_map(Act::SetField),
        2 => (any::<bool>(), value()).prop_map(|(own, author)| Act::Define { own, author }),
        3 => any::<bool>().prop_map(|page| Act::Tag { page }),
        1 => Just(Act::TagAgain),
        3 => proptest::option::of(pick()).prop_map(Act::Untag),
    ];
    let items = prop_oneof![
        2 => (pick(), value()).prop_map(|(item, name)| Act::Rename(item, name)),
        1 => value().prop_map(Act::RenameOwn),
        2 => (pick(), pick()).prop_map(|(item, into)| Act::Move(item, into)),
        1 => pick().prop_map(Act::Trash),
        1 => pick().prop_map(Act::Restore),
        1 => (pick(), any::<bool>()).prop_map(|(item, starred)| Act::Star(item, starred)),
        1 => pick().prop_map(Act::CreateFolder),
        1 => Just(Act::CreateDocument),
        2 => Just(Act::CreateTemplate),
        1 => Just(Act::Purge),
    ];
    let process = prop_oneof![
        6 => (1..4u8).prop_map(Act::Crash),
        1 => Just(Act::Cancel),
        2 => Just(Act::SignInAgain),
        2 => Just(Act::Upgrade),
        2 => any::<u16>().prop_map(Act::Advance),
        2 => prop_oneof![0..4u8, any::<u8>()].prop_map(Act::LoseBlob),
    ];
    prop_oneof![6 => edits, 2 => items, 2 => process]
}

fn tablet() -> impl Strategy<Value = Tablet> {
    let pick = || 0..16u8;
    let value = || 0..3u8;
    prop_oneof![
        3 => Just(Tablet::Draws),
        2 => pick().prop_map(Tablet::RestoresPage),
        1 => (pick(), value(), any::<bool>())
            .prop_map(|(item, name, ahead)| Tablet::Renames { item, name, ahead }),
        1 => value().prop_map(Tablet::SetsField),
        1 => (0..3usize, value()).prop_map(|(at, value)| Tablet::SetsFieldOf(at, value)),
        1 => value().prop_map(Tablet::Defines),
        1 => Just(Tablet::Tags),
        2 => pick().prop_map(Tablet::Untags),
        2 => page().prop_map(Tablet::DeletesPage),
        1 => Just(Tablet::DeletesListed),
        1 => pick().prop_map(Tablet::Purges),
    ]
}

fn fault() -> impl Strategy<Value = Fault> {
    prop_oneof![
        1 => Just(Fault::Fail),
        1 => Just(Fault::ServerError),
        1 => Just(Fault::LoseAnswer),
        1 => Just(Fault::LoseRootAnswer),
        1 => Just(Fault::Truncate),
        1 => Just(Fault::StealRace),
        1 => Just(Fault::Swallow),
        3 => (1..6u8).prop_map(Fault::Stale),
    ]
}
