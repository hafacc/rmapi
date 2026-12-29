use crate::Error;
use crate::entities::{ItemId, Parent};
use crate::fake::{FakeCloud, TestEnv, id};
use crate::library::LibraryOptions;
use crate::library::tests::{assert_sound, library, synced};
use crate::library::tests::{reopen, saved_now, this_install};
use crate::library::{Handles as _, Library, Place as _, SyncOutcome, SyncReport};
use crate::platform::MemoryStore;
use crate::platform::SavedState;
use crate::test_support::block_on;
use proptest::prelude::*;
use std::assert_matches;
use std::time::Duration;

/// the timeout a background sync uses
const HOUR: Duration = Duration::from_secs(3_600);

type Tested = Library<TestEnv>;

/// the number of passes a call ran
fn passes(outcome: &SyncOutcome) -> u32 {
    match outcome {
        SyncOutcome::Synced { passes, .. } => *passes,
        _ => 0,
    }
}

async fn until_sent(library: &Tested) -> SyncOutcome {
    library
        .sync_until_sent(HOUR)
        .await
        .expect("everything sent")
}

fn name(cloud: &FakeCloud, item: &ItemId) -> String {
    cloud
        .metadata(item.text().as_str())
        .expect("in the account")
        .name()
        .to_owned()
}

fn slept(library: &Tested) -> usize {
    library.client().platform().slept().len()
}

/// an account of `count` folders and a library that has synced it
async fn folders(count: usize) -> (FakeCloud, Tested, Vec<ItemId>) {
    let cloud = FakeCloud::default();
    let ids: Vec<ItemId> = (0..count).map(|index| id(&format!("f{index}"))).collect();
    for folder in &ids {
        cloud.insert_item(folder.text().as_str(), "unnamed", Parent::Root);
    }
    let library = library(&cloud);
    synced(&library).await;
    (cloud, library, ids)
}

/// yield until the running pass has started writing, or give up after a while
async fn once_writing(cloud: &FakeCloud) {
    for _ in 0..1_000 {
        if cloud.traffic().blob_writes > 0 {
            return;
        }
        tokio::task::yield_now().await;
    }
}

#[tokio::test(start_paused = true)]
async fn an_edit_made_during_a_pass_that_lost_its_race_goes_in_with_it() {
    let (cloud, library, ids) = folders(2).await;
    library.rename(ids[0], "first").unwrap();
    cloud.steal_races(1);
    let later = async {
        once_writing(&cloud).await;
        library.rename(ids[1], "second").unwrap();
    };
    let (through, ()) = futures_util::future::join(until_sent(&library), later).await;

    assert_eq!(passes(&through), 1);
    assert_eq!(through.retries(), 1);
    assert_eq!(name(&cloud, &ids[0]), "first");
    assert_eq!(
        name(&cloud, &ids[1]),
        "second",
        "the retry fetched again and staged what was edited meanwhile"
    );
    assert_eq!(library.unsent(), 0);
    assert_sound(&cloud);
}

#[tokio::test(start_paused = true)]
async fn a_second_call_during_a_pass_returns_once_its_own_edit_is_in() {
    let (cloud, library, ids) = folders(2).await;
    library.rename(ids[0], "first").unwrap();
    let second = async {
        once_writing(&cloud).await;
        library.rename(ids[1], "second").unwrap();
        let through = until_sent(&library).await;
        (through, name(&cloud, &ids[1]))
    };
    let (first, (second, seen)) = futures_util::future::join(until_sent(&library), second).await;

    assert_eq!((passes(&first), passes(&second)), (1, 1));
    assert_eq!(
        seen, "second",
        "in the account when the second call returned"
    );
    assert_eq!(name(&cloud, &ids[0]), "first");
    assert_eq!(cloud.traffic().root_writes, 2);
    assert_eq!(library.unsent(), 0);
}

#[tokio::test(start_paused = true)]
async fn calls_made_together_share_one_pass() {
    let (cloud, library, ids) = folders(2).await;
    library.rename(ids[0], "first").unwrap();
    library.rename(ids[1], "second").unwrap();
    let (first, second) =
        futures_util::future::join(until_sent(&library), until_sent(&library)).await;

    assert_eq!((passes(&first), passes(&second)), (1, 0));
    assert_eq!(cloud.traffic().root_writes, 1);
    assert_eq!(name(&cloud, &ids[1]), "second");
}

#[tokio::test(start_paused = true)]
async fn nothing_outstanding_needs_no_pass() {
    let (cloud, library, _) = folders(1).await;
    let reads = cloud.traffic().root_reads;
    assert_eq!(
        until_sent(&library).await,
        SyncOutcome::UpToDate {
            report: SyncReport::default()
        }
    );
    assert_eq!(cloud.traffic().root_reads, reads);
}

#[tokio::test(start_paused = true)]
async fn edits_queued_before_a_restart_are_waited_for() {
    let cloud = FakeCloud::default();
    cloud.insert_item(id("f0").text().as_str(), "unnamed", Parent::Root);
    let mut saved_state = SavedState::default();
    let before = reopen(
        &cloud,
        MemoryStore::new(),
        &saved_state,
        &LibraryOptions::default(),
        this_install(),
    );
    synced(&before).await;
    before.rename(id("f0"), "renamed").unwrap();
    saved_state = saved_now(&before);
    drop(before);

    let after = reopen(
        &cloud,
        MemoryStore::new(),
        &saved_state,
        &LibraryOptions::default(),
        this_install(),
    );
    assert_eq!(passes(&until_sent(&after).await), 1);
    assert_eq!(name(&cloud, &id("f0")), "renamed");
}

#[tokio::test(start_paused = true)]
async fn a_write_whose_answer_was_swallowed_converges() {
    let (cloud, library, ids) = folders(1).await;
    library.rename(ids[0], "renamed").unwrap();
    cloud.swallow_responses(1);

    until_sent(&library).await;
    assert_eq!(name(&cloud, &ids[0]), "renamed");
    assert_eq!(library.unsent(), 0);
    assert_eq!(
        cloud.traffic().root_writes,
        1,
        "sent once, then found there"
    );
}

#[tokio::test(start_paused = true)]
async fn a_server_in_trouble_is_waited_out() {
    let (cloud, library, ids) = folders(1).await;
    library.rename(ids[0], "renamed").unwrap();
    cloud.server_errors(3);

    let through = until_sent(&library).await;
    assert_eq!(passes(&through), 1);
    assert_eq!(slept(&library), 4, "the budget's timer and three waits");
    assert_eq!(name(&cloud, &ids[0]), "renamed");
}

#[tokio::test(start_paused = true)]
async fn a_server_in_trouble_past_the_budget_times_out() {
    let (cloud, library, ids) = folders(1).await;
    library.rename(ids[0], "renamed").unwrap();
    cloud.server_errors(u64::MAX);
    let start = crate::now_millis();

    let error = library.sync_until_sent(HOUR).await.unwrap_err();
    assert_matches!(
        error,
        crate::library::UntilSentError::TimedOut(Some(Error::Status { status: 503, .. }))
    );
    assert_eq!(
        error.to_string(),
        "the sync ran out of time with edits still queued"
    );
    assert!(error.is_transient());
    assert_eq!(
        crate::now_millis() - start,
        3_600_000,
        "waited the whole budget and not a moment past it"
    );
    assert!(slept(&library) > 10);
    assert_eq!(library.unsent(), 1);
    assert_eq!(name(&cloud, &ids[0]), "unnamed");
}

#[tokio::test(start_paused = true)]
async fn a_short_budget_gives_up_sooner() {
    let (cloud, library, ids) = folders(1).await;
    library.rename(ids[0], "renamed").unwrap();
    cloud.server_errors(u64::MAX);
    let start = crate::now_millis();

    let error = library
        .sync_until_sent(Duration::from_secs(60))
        .await
        .unwrap_err();
    assert_matches!(error, crate::library::UntilSentError::TimedOut(Some(_)));
    assert_eq!(crate::now_millis() - start, 60_000);
    assert_eq!(library.unsent(), 1);
}

#[tokio::test(start_paused = true)]
async fn no_budget_still_runs_the_first_pass() {
    let (cloud, library, ids) = folders(1).await;
    library.rename(ids[0], "renamed").unwrap();

    let through = library
        .sync_until_sent(Duration::ZERO)
        .await
        .expect("sent in the one pass");
    assert_eq!(passes(&through), 1);
    assert_eq!(name(&cloud, &ids[0]), "renamed");

    library.rename(ids[0], "again").unwrap();
    cloud.server_errors(1);
    let error = library.sync_until_sent(Duration::ZERO).await.unwrap_err();
    assert_matches!(error, crate::library::UntilSentError::TimedOut(Some(_)));
    assert_eq!(slept(&library), 2, "only each call's timer");
    assert_eq!(library.unsent(), 1);
}

#[tokio::test(start_paused = true)]
async fn races_lost_again_and_again_within_the_budget_still_land() {
    let (cloud, library, ids) = folders(1).await;
    library.rename(ids[0], "renamed").unwrap();
    // enough for several passes, each of which ends contended
    cloud.steal_races(23);
    let start = crate::now_millis();

    let through = library
        .sync_until_sent(Duration::from_secs(60))
        .await
        .expect("sent within the minute");
    assert_eq!(through.retries(), 23);
    assert!(passes(&through) > 4);
    assert!(crate::now_millis() - start <= 60_000);
    assert_eq!(name(&cloud, &ids[0]), "renamed");
    assert_eq!(library.unsent(), 0);
    assert!(
        slept(&library) >= 5,
        "a contended pass waits before the next"
    );
    assert_sound(&cloud);
}

#[tokio::test(start_paused = true)]
async fn races_lost_past_the_budget_time_out() {
    let (cloud, library, ids) = folders(1).await;
    library.rename(ids[0], "renamed").unwrap();
    cloud.steal_races(u64::MAX);

    let error = library
        .sync_until_sent(Duration::from_secs(60))
        .await
        .unwrap_err();
    assert_matches!(error, crate::library::UntilSentError::TimedOut(_));
    assert_eq!(library.unsent(), 1);
}

#[tokio::test(start_paused = true)]
async fn a_pass_under_way_when_the_budget_runs_out_is_not_cut_off() {
    let (cloud, library, ids) = folders(1).await;
    library.rename(ids[0], "renamed").unwrap();
    cloud.server_errors(1);
    let start = tokio::time::Instant::now();

    let through = library
        .sync_until_sent_with_progress(Duration::from_secs(60), |_| {
            cloud.pace(HOUR, Duration::ZERO);
        })
        .await
        .expect("the pass the budget ran out in went through");
    assert!(start.elapsed() > HOUR);
    assert_eq!(passes(&through), 1);
    assert_eq!(slept(&library), 2, "the budget's timer and one wait");
    assert_eq!(name(&cloud, &ids[0]), "renamed");
    assert_eq!(library.unsent(), 0);
}

#[tokio::test(start_paused = true)]
async fn the_budget_is_timed_apart_from_the_wall_clock() {
    let (cloud, library, ids) = folders(1).await;
    library.rename(ids[0], "renamed").unwrap();
    cloud.server_errors(u64::MAX);
    let env = library.client().platform().clone();
    let start = tokio::time::Instant::now();
    let call = async {
        let error = library
            .sync_until_sent(Duration::from_secs(60))
            .await
            .unwrap_err();
        (error, start.elapsed())
    };
    let jumps = async {
        for _ in 0..120 {
            env.advance(3_600_000);
            tokio::time::sleep(Duration::from_secs(1)).await;
        }
    };

    let ((error, elapsed), ()) = futures_util::future::join(call, jumps).await;
    assert_matches!(error, crate::library::UntilSentError::TimedOut(Some(_)));
    assert_eq!(
        elapsed,
        Duration::from_secs(60),
        "a clock jumping an hour each second neither shortened nor stretched the budget"
    );
    assert!(slept(&library) > 2);
}

#[tokio::test(start_paused = true)]
async fn no_connection_stops_with_everything_still_queued() {
    let (cloud, library, ids) = folders(1).await;
    library.rename(ids[0], "renamed").unwrap();
    cloud.fail_requests(1);

    let error = library.sync_until_sent(HOUR).await.unwrap_err();
    assert_matches!(
        error,
        crate::library::UntilSentError::Sync(crate::library::SyncError::Account(Error::Transport(
            _
        )))
    );
    assert_eq!(error.to_string(), "the request got no answer");
    assert!(error.is_transient());
    assert_eq!(library.unsent(), 1);
    assert_eq!(name(&cloud, &ids[0]), "unnamed");
    assert_eq!(slept(&library), 1, "no connection is not waited out here");

    until_sent(&library).await;
    assert_eq!(name(&cloud, &ids[0]), "renamed");
}

#[tokio::test(start_paused = true)]
async fn a_write_that_landed_with_its_answer_lost_converges_on_the_next_call() {
    let (cloud, library, ids) = folders(1).await;
    library.rename(ids[0], "renamed").unwrap();
    cloud.lose_root_write_answers(1);

    let error = library.sync_until_sent(HOUR).await.unwrap_err();
    assert!(error.is_offline(), "{error}");
    assert_eq!(name(&cloud, &ids[0]), "renamed", "the write landed");
    assert_eq!(library.unsent(), 1, "and the library was not told");

    until_sent(&library).await;
    assert_eq!(
        cloud.traffic().root_writes,
        1,
        "found in the account, not sent again"
    );
    assert_eq!(library.unsent(), 0);
    assert_sound(&cloud);
}

#[tokio::test(start_paused = true)]
async fn a_refused_session_stops_with_everything_still_queued() {
    let (cloud, library, ids) = folders(1).await;
    library.rename(ids[0], "renamed").unwrap();
    cloud.refuse_sessions(1);

    let error = library.sync_until_sent(HOUR).await.unwrap_err();
    assert_matches!(
        error,
        crate::library::UntilSentError::Sync(crate::library::SyncError::Account(Error::Status {
            status: 401,
            ..
        }))
    );
    assert!(
        error.to_string().starts_with("reMarkable answered 401"),
        "{error}"
    );
    assert!(!error.is_transient());
    assert_eq!(library.unsent(), 1);

    until_sent(&library).await;
    assert_eq!(name(&cloud, &ids[0]), "renamed");
}

/// one fault of the cloud
#[derive(Debug, Clone)]
enum Fault {
    Steal(u64),
    Swallow(u64),
    Troubled(u64),
    LoseAnswers(u64),
    Unreachable(u64),
    Refuse(u64),
}

fn fault() -> impl Strategy<Value = Fault> {
    prop_oneof![
        (1..12u64).prop_map(Fault::Steal),
        (1..3u64).prop_map(Fault::Swallow),
        (1..6u64).prop_map(Fault::Troubled),
        (1..3u64).prop_map(Fault::LoseAnswers),
        (1..3u64).prop_map(Fault::Unreachable),
        Just(Fault::Refuse(1)),
    ]
}

fn inject(cloud: &FakeCloud, fault: &Fault) {
    match *fault {
        Fault::Steal(count) => cloud.steal_races(count),
        Fault::Swallow(count) => cloud.swallow_responses(count),
        Fault::Troubled(count) => cloud.server_errors(count),
        Fault::LoseAnswers(count) => cloud.lose_answers(count),
        Fault::Unreachable(count) => cloud.fail_requests(count),
        Fault::Refuse(count) => cloud.refuse_sessions(count),
    }
}

/// call until one succeeds, asserting each failure is allowed and each success sent all before
async fn call_until_sent(
    cloud: &FakeCloud,
    library: &Tested,
    ids: &[ItemId],
    names: &[String],
    newer: &[String],
) -> u32 {
    let mut stops = 0;
    loop {
        match library.sync_until_sent(HOUR).await {
            Ok(_) => {
                for ((folder, wanted), newer) in ids.iter().zip(names).zip(newer) {
                    let held = name(cloud, folder);
                    assert!(&held == wanted || &held == newer, "{held} for {wanted}");
                }
                return stops;
            }
            Err(error) if error.is_offline() || error.is_unauthorized() => {
                stops += 1;
                assert!(stops < 20, "each stop consumes a fault");
            }
            Err(other) => panic!("stopped for {other}"),
        }
    }
}

async fn keeps_the_contract(faults: Vec<Fault>, renames: Vec<(usize, u8)>, joining: bool) {
    let (cloud, library, ids) = folders(3).await;
    let mut names: Vec<String> = vec!["unnamed".to_owned(); ids.len()];
    let (before, after) = renames.split_at(renames.len() / 2);
    for (index, letter) in before {
        names[*index] = format!("{}", char::from(*letter));
        library.rename(ids[*index], &names[*index]).unwrap();
    }
    for fault in &faults {
        inject(&cloud, fault);
    }
    let mut later_names = names.clone();
    for (index, letter) in after {
        later_names[*index] = format!("{}", char::from(*letter));
    }
    let meanwhile = if joining { &later_names } else { &names };
    let first = call_until_sent(&cloud, &library, &ids, &names, meanwhile);
    let second = async {
        if joining {
            once_writing(&cloud).await;
            for (index, _) in after {
                library.rename(ids[*index], &later_names[*index]).unwrap();
            }
            call_until_sent(&cloud, &library, &ids, &later_names, &later_names).await;
        }
    };
    futures_util::future::join(first, second).await;
    if !joining {
        for (index, _) in after {
            library.rename(ids[*index], &later_names[*index]).unwrap();
        }
        call_until_sent(&cloud, &library, &ids, &later_names, &later_names).await;
    }
    assert_eq!(library.unsent(), 0);
    assert_sound(&cloud);
}

proptest! {
    #![proptest_config(crate::proptest_config(96))]

    #[test]
    fn every_call_that_returns_has_sent_what_came_before_it(
        faults in proptest::collection::vec(fault(), 0..4),
        renames in proptest::collection::vec((0..3usize, b'a'..=b'z'), 0..8),
        joining in any::<bool>(),
    ) {
        block_on(keeps_the_contract(faults, renames, joining));
    }
}

/// a rename the account overrules, a rename to send, and a network that fails mid-write
async fn a_pass_that_gives_an_edit_up_and_then_fails() -> (FakeCloud, Tested, Vec<ItemId>) {
    let (cloud, library, ids) = folders(2).await;
    library.rename(ids[0], "ours").unwrap();
    cloud.edit_metadata(ids[0].text().as_str(), |metadata| {
        metadata.name = "theirs".to_owned();
        metadata.last_modified = 99_000_000_000_000;
    });
    library.rename(ids[1], "sent").unwrap();
    (cloud, library, ids)
}

async fn unplug_once_writing(cloud: &FakeCloud) {
    once_writing(cloud).await;
    cloud.fail_requests(1_000);
}

#[tokio::test(start_paused = true)]
async fn an_edit_given_up_by_a_sync_that_failed_is_reported_by_the_next() {
    let (cloud, library, ids) = a_pass_that_gives_an_edit_up_and_then_fails().await;
    let (failed, ()) = futures_util::future::join(
        library.sync(&crate::library::SyncOptions::default()),
        unplug_once_writing(&cloud),
    )
    .await;
    assert_matches!(
        failed,
        Err(crate::library::SyncError::Account(_)),
        "{failed:?}"
    );
    assert_eq!(
        library.unsent(),
        1,
        "the overruled rename has left the queue"
    );

    cloud.fail_requests(0);
    let outcome = synced(&library).await;
    let lost: Vec<ItemId> = outcome
        .report()
        .lost_edits
        .iter()
        .map(|lost| lost.edit.id())
        .collect();
    assert_eq!(lost, [ids[0]]);
    assert_eq!(name(&cloud, &ids[1]), "sent");
    assert!(
        synced(&library).await.report().lost_edits.is_empty(),
        "said once"
    );
}

#[tokio::test(start_paused = true)]
async fn an_edit_given_up_before_syncing_until_sent_went_offline_is_reported_by_the_next() {
    let (cloud, library, ids) = a_pass_that_gives_an_edit_up_and_then_fails().await;
    let (failed, ()) =
        futures_util::future::join(library.sync_until_sent(HOUR), unplug_once_writing(&cloud))
            .await;
    assert!(
        failed
            .as_ref()
            .is_err_and(crate::library::UntilSentError::is_offline),
        "{failed:?}"
    );

    cloud.fail_requests(0);
    let through = until_sent(&library).await;
    assert_eq!(through.report().lost_edits.len(), 1);
    assert_eq!(through.report().lost_edits[0].edit.id(), ids[0]);
    assert_eq!(name(&cloud, &ids[1]), "sent");
}

#[tokio::test(start_paused = true)]
async fn a_stop_ends_the_wait_between_two_passes_and_no_pass() {
    let cloud = FakeCloud::default();
    let library = library(&cloud);
    synced(&library).await;
    library.root().create_folder("queued");
    cloud.server_errors(u64::MAX);
    let started = tokio::time::Instant::now();
    let stopped = library
        .sync_until(HOUR, tokio::time::sleep(Duration::from_millis(1)), |_| {})
        .await
        .unwrap_err();
    assert_matches!(stopped, crate::library::UntilSentError::TimedOut(Some(_)));
    assert!(started.elapsed() < Duration::from_secs(1));
    assert_eq!(library.unsent(), 1);

    // one that ended before the call leaves it no pass
    cloud.server_errors(0);
    let ended = library
        .sync_until(HOUR, std::future::ready(()), |_| {})
        .await;
    assert_matches!(ended, Err(crate::library::UntilSentError::TimedOut(None)));
    assert_eq!(library.unsent(), 1);
}

#[tokio::test(start_paused = true)]
async fn a_stop_during_the_wait_starts_no_other_pass() {
    let cloud = FakeCloud::default();
    let library = library(&cloud);
    synced(&library).await;
    library.root().create_folder("queued");
    cloud.server_errors(u64::MAX);
    let stop = async {
        tokio::time::sleep(Duration::from_millis(1)).await;
        // a pass from here on would send the folder
        cloud.server_errors(0);
    };
    let stopped = library.sync_until(HOUR, stop, |_| {}).await;
    assert_matches!(
        stopped,
        Err(crate::library::UntilSentError::TimedOut(Some(_)))
    );
    assert_eq!(library.unsent(), 1);
}

#[tokio::test(start_paused = true)]
async fn a_stop_during_another_call_s_pass_starts_no_other_pass() {
    let (cloud, library, ids) = folders(1).await;
    library.rename(ids[0], "first").unwrap();
    cloud.hold_root_answer();
    let options = crate::library::SyncOptions::default();
    let running = library.sync(&options);
    let stopping = async {
        cloud.root_write_waits().await;
        // made after the running pass staged, so only another pass sends it
        library.rename(ids[0], "second").unwrap();
        let stop = std::cell::Cell::new(false);
        let stopped = std::future::poll_fn(|_| {
            if stop.get() {
                std::task::Poll::Ready(())
            } else {
                std::task::Poll::Pending
            }
        });
        let answering = async {
            for _ in 0..50 {
                tokio::task::yield_now().await;
            }
            stop.set(true);
            cloud.answer_root_write();
        };
        let sending = library.sync_until(HOUR, stopped, |_| {});
        futures_util::future::join(sending, answering).await.0
    };
    let (ran, stopped) = futures_util::future::join(running, stopping).await;
    ran.unwrap();
    assert_matches!(stopped, Err(crate::library::UntilSentError::TimedOut(None)));
    assert_eq!(name(&cloud, &ids[0]), "first");
    assert_eq!(library.unsent(), 1);
}

#[tokio::test(start_paused = true)]
async fn a_timeout_during_the_wait_starts_no_other_pass() {
    let (cloud, library, ids) = folders(1).await;
    library.rename(ids[0], "renamed").unwrap();
    cloud.server_errors(u64::MAX);
    let sending = library.sync_until_sent(Duration::from_millis(1));
    let recovering = async {
        tokio::time::sleep(Duration::from_micros(500)).await;
        // a pass from here on would send the rename
        cloud.server_errors(0);
    };
    let (sent, ()) = futures_util::future::join(sending, recovering).await;
    assert_matches!(sent, Err(crate::library::UntilSentError::TimedOut(Some(_))));
    assert_eq!(library.unsent(), 1);
}
