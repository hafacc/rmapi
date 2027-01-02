//! syncing until the edits made before a call are in the account

use super::{
    Active, Carried, Library, SyncError, SyncOutcome, SyncProgress, SyncReport, SyncResult,
    UntilSentError,
};
use crate::error::Error;
use crate::platform::Platform;
use crate::poison::lock;
use std::pin::{Pin, pin};
use std::sync::atomic::Ordering;
use std::task::{Context, Poll};
use std::time::Duration;

/// the wait after the first failed pass, doubled for each failure in a row
const FIRST_WAIT: Duration = Duration::from_secs(1);

/// the longest wait between two passes
const LONGEST_WAIT: Duration = Duration::from_secs(60);

/// how a pass failed
enum Failed<T> {
    /// another client wrote first
    Outrun(Error<T>),
    /// the server failed in a way that may pass
    Troubled(Error<T>),
    /// an error another pass would not change
    Stop(SyncError<T>),
}

fn failed<T>(error: SyncError<T>) -> Failed<T> {
    let SyncError::Account(cloud) = error else {
        return Failed::Stop(error);
    };
    if cloud.is_generation_conflict() {
        Failed::Outrun(cloud)
    } else if cloud.is_transient() && !cloud.is_offline() {
        Failed::Troubled(cloud)
    } else {
        Failed::Stop(SyncError::Account(cloud))
    }
}

/// sync until the edits are in the account
impl<P: Platform> Library<P> {
    /// sync until every edit made before this call is in the account, or `timeout` passes
    ///
    /// If they all are there already, this returns without contacting the account, so call
    /// [`sync`](Self::sync) to read what other devices changed. If not, the first pass runs
    /// however short `timeout` is, and no other starts once it has passed. A pass that is
    /// running then goes on to its end. The outcome is never [`SyncOutcome::Contended`]:
    /// contention that outlasts `timeout` ends in [`UntilSentError::TimedOut`].
    ///
    /// # Errors
    /// [`UntilSentError`], after which the edits stay queued. An edit of an item the account
    /// holds in a form the library cannot read ends the call with
    /// [`UntilSentError::Withheld`].
    pub async fn sync_until_sent(
        &self,
        timeout: Duration,
    ) -> Result<SyncOutcome, UntilSentError<P::Error>> {
        self.sync_until_sent_with_progress(timeout, |_| {}).await
    }

    /// [`sync_until_sent`](Self::sync_until_sent), giving `on_progress` each [`SyncProgress`]
    /// of each pass
    ///
    /// # Errors
    /// As for [`sync_until_sent`](Self::sync_until_sent).
    pub async fn sync_until_sent_with_progress(
        &self,
        timeout: Duration,
        on_progress: impl FnMut(SyncProgress),
    ) -> Result<SyncOutcome, UntilSentError<P::Error>> {
        self.sync_until(timeout, std::future::pending(), on_progress)
            .await
    }

    /// [`sync_until_sent_with_progress`](Self::sync_until_sent_with_progress), starting no
    /// pass, not even the first, once `stop` ends
    ///
    /// A pass that is running when `stop` ends goes on to its end. If edits are left then,
    /// the call ends in [`UntilSentError::TimedOut`]. With none to send, this returns without
    /// contacting the account, as [`sync_until_sent`](Self::sync_until_sent) does.
    ///
    /// # Errors
    /// As for [`sync_until_sent`](Self::sync_until_sent).
    pub async fn sync_until(
        &self,
        timeout: Duration,
        stop: impl Future<Output = ()>,
        mut on_progress: impl FnMut(SyncProgress),
    ) -> Result<SyncOutcome, UntilSentError<P::Error>> {
        let _active = Active::enter(&self.active, &self.state);
        // closing gives the edits of a dropped page handle a position, so the target covers them
        self.close_any_dropped()
            .await
            .map_err(|error| UntilSentError::Sync(error.into()))?;
        let target = lock(&self.state).ledger.edits;
        let (timer, stop) = (pin!(self.client.platform().sleep(timeout)), pin!(stop));
        let mut limits = Limits {
            timer: Ending::new(timer),
            stop: Ending::new(stop),
            begun: false,
        };
        let mut passes: u32 = 0;
        let mut sent: usize = 0;
        let mut lost_races: u32 = 0;
        // kept for the next report if this call ends in an error
        let mut found = Carried {
            state: &self.state,
            report: SyncReport::default(),
        };
        let mut troubled: u32 = 0;
        let mut outrun: u32 = 0;
        // what the last pass failed with, if it did
        let mut last = None;
        loop {
            if self.settled.load(Ordering::Acquire) >= target {
                return Ok(through(passes, sent, lost_races, found.reported()));
            }
            if limits.reached().await {
                return Err(UntilSentError::TimedOut(last));
            }
            let Some(ran) = self
                .pass_toward(target, &mut limits, &mut on_progress)
                .await
            else {
                continue;
            };
            match ran {
                Ok(outcome) => {
                    passes = passes.saturating_add(1);
                    troubled = 0;
                    last = None;
                    sent = sent.saturating_add(outcome.sent());
                    let (retries, report, contended) = match outcome {
                        SyncOutcome::UpToDate { report } => (0, report, false),
                        SyncOutcome::Synced {
                            retries, report, ..
                        } => (retries, report, false),
                        SyncOutcome::Contended { retries, report } => (retries, report, true),
                    };
                    lost_races = lost_races.saturating_add(retries);
                    found.report.absorb(report);
                    if contended {
                        outrun = outrun.saturating_add(1);
                        self.wait(outrun, &mut limits).await;
                    } else {
                        outrun = 0;
                        let withheld = lock(&self.state)
                            .ledger
                            .edited_by(target, found.report.skipped());
                        if self.settled.load(Ordering::Acquire) < target && !withheld.is_empty() {
                            return Err(UntilSentError::Withheld(withheld));
                        }
                    }
                }
                Err(error) => match failed(error) {
                    Failed::Outrun(error) => {
                        outrun = outrun.saturating_add(1);
                        last = Some(error);
                        self.wait(outrun, &mut limits).await;
                    }
                    Failed::Troubled(error) => {
                        troubled = troubled.saturating_add(1);
                        last = Some(error);
                        self.wait(troubled, &mut limits).await;
                    }
                    Failed::Stop(error) => return Err(UntilSentError::Sync(error)),
                },
            }
        }
    }

    /// run one pass, unless another caller's pass has settled `target` or `limits` are reached
    /// by the time this one can start
    async fn pass_toward(
        &self,
        target: u64,
        limits: &mut Limits<'_, impl Future<Output = ()>, impl Future<Output = ()>>,
        on_progress: &mut impl FnMut(SyncProgress),
    ) -> Option<SyncResult<SyncOutcome, P>> {
        let _gate = self.sync_gate.lock().await;
        if self.settled.load(Ordering::Acquire) >= target || limits.reached().await {
            None
        } else {
            limits.begun = true;
            Some(self.gated_pass(on_progress).await)
        }
    }

    /// wait before the pass after `failures` in a row, or until `limits` are reached
    async fn wait(
        &self,
        failures: u32,
        limits: &mut Limits<'_, impl Future<Output = ()>, impl Future<Output = ()>>,
    ) {
        if !limits.reached().await {
            let platform = self.client.platform();
            let waited = crate::backoff::pick(FIRST_WAIT, LONGEST_WAIT, failures.saturating_sub(1));
            limits.wait(platform.sleep(waited)).await;
        }
    }
}

/// the outcome of a call that ran `passes` passes
const fn through(passes: u32, sent: usize, retries: u32, report: SyncReport) -> SyncOutcome {
    if passes == 0 {
        SyncOutcome::UpToDate { report }
    } else {
        SyncOutcome::Synced {
            sent,
            retries,
            passes,
            report,
        }
    }
}

/// what ends a call before its edits are in the account
struct Limits<'call, Timer, Stop> {
    /// the platform's sleep for the call's timeout, which the first pass does not wait for
    timer: Ending<'call, Timer>,
    /// what the caller gave to end the call by
    stop: Ending<'call, Stop>,
    /// whether the call has run a pass
    begun: bool,
}

impl<Timer: Future<Output = ()>, Stop: Future<Output = ()>> Limits<'_, Timer, Stop> {
    /// whether no other pass may start
    fn poll_reached(&mut self, context: &mut Context<'_>) -> bool {
        // both are polled, so either wakes the call
        let (timed_out, stopped) = (self.timer.ended(context), self.stop.ended(context));
        stopped || (timed_out && self.begun)
    }

    /// [`poll_reached`](Self::poll_reached), without waiting
    async fn reached(&mut self) -> bool {
        std::future::poll_fn(|context| Poll::Ready(self.poll_reached(context))).await
    }

    /// wait for `wait`, or until no other pass may start if that comes first
    async fn wait(&mut self, wait: impl Future<Output = ()>) {
        let mut wait = pin!(wait);
        std::future::poll_fn(|context| {
            if self.poll_reached(context) {
                Poll::Ready(())
            } else {
                wait.as_mut().poll(context)
            }
        })
        .await;
    }
}

/// a future that is asked whether it has ended, and not polled again once it has
struct Ending<'call, F> {
    future: Pin<&'call mut F>,
    ended: bool,
}

impl<'call, F: Future<Output = ()>> Ending<'call, F> {
    const fn new(future: Pin<&'call mut F>) -> Self {
        Self {
            future,
            ended: false,
        }
    }

    fn ended(&mut self, context: &mut Context<'_>) -> bool {
        if !self.ended {
            self.ended = self.future.as_mut().poll(context).is_ready();
        }
        self.ended
    }
}
