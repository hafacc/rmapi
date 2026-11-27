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
use std::task::Poll;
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
    /// The outcome is never [`SyncOutcome::Contended`]: contention that outlasts `timeout`
    /// ends in [`UntilSentError::TimedOut`].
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
        mut on_progress: impl FnMut(SyncProgress),
    ) -> Result<SyncOutcome, UntilSentError<P::Error>> {
        let _active = Active::enter(&self.active, &self.state);
        // closing gives the edits of a dropped page handle a position, so the target covers them
        self.close_any_dropped()
            .await
            .map_err(|error| UntilSentError::Sync(error.into()))?;
        let target = lock(&self.state).ledger.edits;
        let mut budget = Budget {
            timer: pin!(self.client.platform().sleep(timeout)),
            spent: false,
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
        loop {
            if self.settled.load(Ordering::Acquire) >= target {
                return Ok(through(passes, sent, lost_races, found.reported()));
            }
            match self.pass_toward(target, &mut on_progress).await {
                Ok(None) => return Ok(through(passes, sent, lost_races, found.reported())),
                Ok(Some(outcome)) => {
                    passes = passes.saturating_add(1);
                    troubled = 0;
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
                        self.wait(outrun, &mut budget, None).await?;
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
                        self.wait(outrun, &mut budget, Some(error)).await?;
                    }
                    Failed::Troubled(error) => {
                        troubled = troubled.saturating_add(1);
                        self.wait(troubled, &mut budget, Some(error)).await?;
                    }
                    Failed::Stop(error) => return Err(UntilSentError::Sync(error)),
                },
            }
        }
    }

    /// run one pass, unless another caller's pass has settled `target`
    async fn pass_toward(
        &self,
        target: u64,
        on_progress: &mut impl FnMut(SyncProgress),
    ) -> SyncResult<Option<SyncOutcome>, P> {
        let _gate = self.sync_gate.lock().await;
        if self.settled.load(Ordering::Acquire) >= target {
            Ok(None)
        } else {
            self.gated_pass(on_progress).await.map(Some)
        }
    }

    /// wait before the pass after `failures` in a row, or return `last` if the timeout passed
    async fn wait(
        &self,
        failures: u32,
        budget: &mut Budget<'_, impl Future<Output = ()>>,
        last: Option<Error<P::Error>>,
    ) -> Result<(), UntilSentError<P::Error>> {
        if budget.spent().await {
            Err(UntilSentError::TimedOut(last))
        } else {
            let platform = self.client.platform();
            let waited = crate::backoff::pick(FIRST_WAIT, LONGEST_WAIT, failures.saturating_sub(1));
            budget.wait(platform.sleep(waited)).await;
            Ok(())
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

/// a call's time budget, spent once the platform's sleep for its timeout finishes
struct Budget<'timer, F> {
    timer: Pin<&'timer mut F>,
    /// whether the timer has finished, after which it is not polled again
    spent: bool,
}

impl<F: Future<Output = ()>> Budget<'_, F> {
    /// whether the budget is spent, without waiting
    async fn spent(&mut self) -> bool {
        if !self.spent {
            self.spent = std::future::poll_fn(|context| {
                Poll::Ready(self.timer.as_mut().poll(context).is_ready())
            })
            .await;
        }
        self.spent
    }

    /// wait for `wait`, or until the budget is spent if that comes first
    async fn wait(&mut self, wait: impl Future<Output = ()>) {
        let mut wait = pin!(wait);
        std::future::poll_fn(|context| {
            if wait.as_mut().poll(context).is_ready() {
                Poll::Ready(())
            } else if !self.spent && self.timer.as_mut().poll(context).is_ready() {
                self.spent = true;
                Poll::Ready(())
            } else {
                Poll::Pending
            }
        })
        .await;
    }
}
