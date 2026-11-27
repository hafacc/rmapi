//! one call to the platform for everything asked of it at the same time

use crate::poison::lock;
use std::num::NonZeroUsize;
use std::pin::Pin;
use std::sync::{Arc, Mutex};
use std::task::{Context, Poll, Waker};

/// why a member got no answer
#[derive(Debug)]
#[cfg_attr(test, derive(PartialEq, Eq))]
pub(crate) enum Failure<E> {
    /// the platform failed this member's item
    Platform(E),
    /// the call gave fewer answers than it was asked for
    Unanswered {
        /// the number asked
        asked: usize,
        /// the number answered
        answered: usize,
    },
}

impl<E> From<Failure<E>> for crate::error::Error<E> {
    fn from(failure: Failure<E>) -> Self {
        match failure {
            Failure::Platform(error) => Self::Transport(error),
            Failure::Unanswered { asked, answered } => Self::Unanswered { asked, answered },
        }
    }
}

/// the open batch, if any, of calls of one kind
#[derive(Debug)]
pub(crate) struct Coalescer<I, O, E> {
    open: Mutex<Option<Shared<I, O, E>>>,
    /// the most members of a batch
    max_batch: NonZeroUsize,
}

impl<I, O, E> Coalescer<I, O, E> {
    pub(crate) const fn new(max_batch: NonZeroUsize) -> Self {
        Self {
            open: Mutex::new(None),
            max_batch,
        }
    }
}

type Shared<I, O, E> = Arc<Mutex<Batch<I, O, E>>>;

#[derive(Debug)]
struct Batch<I, O, E> {
    phase: Phase,
    /// what each member asked while the leader does not hold it, `None` for one that left
    asked: Vec<Option<I>>,
    /// each member's answer, once there is one
    answers: Vec<Option<Result<O, Failure<E>>>>,
    wakers: Vec<Option<Waker>>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Phase {
    /// open to new members
    Collecting,
    /// full, closed to new members, and due to be sent
    Full,
    /// closed, and the call is out
    Sending,
    /// every member has its answer
    Answered,
    /// the leader went away without answering
    Abandoned,
}

impl<I, O, E> Batch<I, O, E> {
    fn wake_all(&mut self) {
        for waker in self.wakers.iter_mut().filter_map(Option::take) {
            waker.wake();
        }
    }
}

impl<I, O, E> Coalescer<I, O, E> {
    /// ask for `item` in one call of `send` with everything else asked at the same time
    pub(crate) async fn call<F>(&self, mut item: I, send: F) -> Result<O, Failure<E>>
    where
        F: AsyncFnOnce(&[I]) -> Vec<Result<O, E>>,
    {
        // a member whose leader is dropped joins again, so an item may be sent twice
        loop {
            let (batch, member, leads) = self.join(item);
            if leads {
                let leader = Leader {
                    coalescer: self,
                    batch,
                    member,
                    held: Vec::new(),
                    done: false,
                };
                return leader.lead(send).await;
            }
            let answer = Follower {
                batch,
                member,
                done: false,
            }
            .await;
            match answer {
                Left::Answered(answer) => return answer,
                Left::Abandoned(Some(back)) => item = back,
                // the leader hands every item back, so this is not reached
                Left::Abandoned(None) => {
                    return Err(Failure::Unanswered {
                        asked: 1,
                        answered: 0,
                    });
                }
            }
        }
    }

    fn join(&self, item: I) -> (Shared<I, O, E>, usize, bool) {
        let mut open = lock(&self.open);
        if let Some(batch) = open.as_ref() {
            let mut held = lock(batch);
            if held.phase == Phase::Collecting {
                held.asked.push(Some(item));
                held.answers.push(None);
                held.wakers.push(None);
                let member = held.asked.len().saturating_sub(1);
                let full = held.asked.len() >= self.max_batch.get();
                if full {
                    held.phase = Phase::Full;
                }
                drop(held);
                let batch = Arc::clone(batch);
                if full {
                    *open = None;
                }
                return (batch, member, false);
            }
        }
        let alone = self.max_batch.get() == 1;
        let batch = Arc::new(Mutex::new(Batch {
            phase: if alone {
                Phase::Full
            } else {
                Phase::Collecting
            },
            asked: vec![Some(item)],
            answers: vec![None],
            wakers: vec![None],
        }));
        if !alone {
            *open = Some(Arc::clone(&batch));
        }
        (batch, 0, true)
    }
}

/// the member that makes the call; dropping it unanswered sends the others to join again
struct Leader<'coalescer, I, O, E> {
    coalescer: &'coalescer Coalescer<I, O, E>,
    batch: Shared<I, O, E>,
    member: usize,
    /// what the members asked, each with its index, while the call is out
    held: Vec<(usize, I)>,
    done: bool,
}

impl<I, O, E> Leader<'_, I, O, E> {
    async fn lead<F>(mut self, send: F) -> Result<O, Failure<E>>
    where
        F: AsyncFnOnce(&[I]) -> Vec<Result<O, E>>,
    {
        let mut seen = 1;
        loop {
            YieldNow::new().await;
            let batch = lock(&self.batch);
            let now = batch.asked.len();
            if now == seen || batch.phase == Phase::Full {
                break;
            }
            seen = now;
        }
        let (items, members) = self.close();
        let asked = items.len();
        let answers = {
            // on hold beside the leader, which hands them back if it is dropped mid-call
            let mut holding = Holding {
                leader: &mut self,
                items,
                members: &members,
            };
            let answers = send(&holding.items).await;
            holding.items = Vec::new();
            answers
        };
        let mut batch = lock(&self.batch);
        if answers.len() == asked {
            for (member, answer) in members.into_iter().zip(answers) {
                if let Some(slot) = batch.answers.get_mut(member) {
                    *slot = Some(answer.map_err(Failure::Platform));
                }
            }
        } else {
            let answered = answers.len();
            for slot in &mut batch.answers {
                *slot = Some(Err(Failure::Unanswered { asked, answered }));
            }
        }
        batch.phase = Phase::Answered;
        batch.wake_all();
        let mine = batch.answers.get_mut(self.member).and_then(Option::take);
        drop(batch);
        self.done = true;
        // every slot was filled above, the leader's included
        mine.unwrap_or(Err(Failure::Unanswered { asked, answered: 0 }))
    }

    /// let no more callers join the batch, if it is still the open one
    fn stop_joining(&self) {
        let mut open = lock(&self.coalescer.open);
        if open
            .as_ref()
            .is_some_and(|batch| Arc::ptr_eq(batch, &self.batch))
        {
            *open = None;
        }
    }

    /// close the batch and take what each remaining member asked, with its index
    fn close(&self) -> (Vec<I>, Vec<usize>) {
        self.stop_joining();
        let mut batch = lock(&self.batch);
        batch.phase = Phase::Sending;
        let mut items = Vec::with_capacity(batch.asked.len());
        let mut members = Vec::with_capacity(batch.asked.len());
        for (member, asked) in batch.asked.iter_mut().enumerate() {
            if let Some(item) = asked.take() {
                items.push(item);
                members.push(member);
            }
        }
        (items, members)
    }
}

/// the items of a call that is out, which go back to their leader if the call is dropped
struct Holding<'leader, 'coalescer, I, O, E> {
    leader: &'leader mut Leader<'coalescer, I, O, E>,
    items: Vec<I>,
    members: &'leader [usize],
}

impl<I, O, E> Drop for Holding<'_, '_, I, O, E> {
    fn drop(&mut self) {
        let items = std::mem::take(&mut self.items);
        self.leader.held = self.members.iter().copied().zip(items).collect();
    }
}

impl<I, O, E> Drop for Leader<'_, I, O, E> {
    fn drop(&mut self) {
        if self.done {
            return;
        }
        self.stop_joining();
        let mut batch = lock(&self.batch);
        for (member, item) in self.held.drain(..) {
            if let Some(slot) = batch.asked.get_mut(member) {
                *slot = Some(item);
            }
        }
        batch.phase = Phase::Abandoned;
        batch.wake_all();
    }
}

/// how a member's wait ended
enum Left<I, O, E> {
    /// with its answer
    Answered(Result<O, Failure<E>>),
    /// the leader went away, with the item back
    Abandoned(Option<I>),
}

/// a member waiting for its answer
struct Follower<I, O, E> {
    batch: Shared<I, O, E>,
    member: usize,
    done: bool,
}

impl<I, O, E> Future for Follower<I, O, E> {
    type Output = Left<I, O, E>;

    fn poll(self: Pin<&mut Self>, context: &mut Context<'_>) -> Poll<Self::Output> {
        let this = self.get_mut();
        let mut batch = lock(&this.batch);
        match batch.phase {
            Phase::Answered => {
                this.done = true;
                let answer = batch.answers.get_mut(this.member).and_then(Option::take);
                // every member of an answered batch has an answer
                Poll::Ready(Left::Answered(answer.unwrap_or(Err(Failure::Unanswered {
                    asked: 1,
                    answered: 0,
                }))))
            }
            Phase::Abandoned => {
                this.done = true;
                let item = batch.asked.get_mut(this.member).and_then(Option::take);
                Poll::Ready(Left::Abandoned(item))
            }
            Phase::Collecting | Phase::Full | Phase::Sending => {
                if let Some(slot) = batch.wakers.get_mut(this.member) {
                    *slot = Some(context.waker().clone());
                }
                Poll::Pending
            }
        }
    }
}

impl<I, O, E> Drop for Follower<I, O, E> {
    fn drop(&mut self) {
        if self.done {
            return;
        }
        let mut batch = lock(&self.batch);
        // asked for nothing once it has gone, if the call is not out yet
        if let Some(asked) = batch.asked.get_mut(self.member) {
            *asked = None;
        }
        if let Some(waker) = batch.wakers.get_mut(self.member) {
            *waker = None;
        }
    }
}

/// a future that yields once before it is ready, so callers interleave
pub(crate) struct YieldNow(bool);

impl YieldNow {
    /// a future that has not yielded yet
    pub(crate) const fn new() -> Self {
        Self(false)
    }
}

impl Future for YieldNow {
    type Output = ();

    fn poll(mut self: Pin<&mut Self>, context: &mut Context<'_>) -> Poll<()> {
        if self.0 {
            Poll::Ready(())
        } else {
            self.0 = true;
            context.waker().wake_by_ref();
            Poll::Pending
        }
    }
}

#[cfg(test)]
mod tests {
    use super::{Coalescer, Failure};
    use crate::platform::DEFAULT_MAX_BATCH;
    use futures_util::FutureExt as _;
    use futures_util::future::{join, join_all};
    use std::num::NonZeroUsize;
    use std::sync::Mutex;

    const MAX_BATCH: usize = DEFAULT_MAX_BATCH.get();

    fn coalescer<I, O, E>() -> Coalescer<I, O, E> {
        Coalescer::new(DEFAULT_MAX_BATCH)
    }

    fn doubled(calls: &Mutex<Vec<Vec<u32>>>, items: &[u32]) -> Vec<Result<u32, String>> {
        calls.lock().unwrap().push(items.to_vec());
        items.iter().map(|item| Ok(item * 2)).collect()
    }

    /// an item that cannot be cloned
    #[derive(Debug, PartialEq)]
    struct Once(u32);

    #[tokio::test]
    async fn a_member_whose_leader_leaves_mid_call_gets_its_item_back_to_ask_again() {
        let coalescer: Coalescer<Once, u32, String> = coalescer();
        let (sent, answer) = join(
            async {
                let mut leading = std::pin::pin!(coalescer.call(Once(3), async |_: &[Once]| {
                    std::future::pending::<()>().await;
                    Vec::new()
                }));
                for _ in 0..20 {
                    assert!(leading.as_mut().now_or_never().is_none());
                    tokio::task::yield_now().await;
                }
            },
            coalescer.call(Once(4), async |items: &[Once]| {
                assert_eq!(items, [Once(4)]);
                vec![Ok(8)]
            }),
        )
        .await;
        let () = sent;
        assert_eq!(answer, Ok(8));
    }

    #[tokio::test]
    async fn calls_made_together_go_out_as_one() {
        let coalescer = coalescer();
        let calls = Mutex::new(Vec::new());
        let answers = join_all(
            (0..100).map(|item| coalescer.call(item, async |items: &[u32]| doubled(&calls, items))),
        )
        .await;
        let answers: Vec<u32> = answers.into_iter().map(Result::unwrap).collect();
        assert_eq!(answers, (0..100).map(|item| item * 2).collect::<Vec<_>>());
        assert_eq!(calls.lock().unwrap().len(), 1);
    }

    #[tokio::test]
    async fn calls_made_one_after_another_go_out_alone() {
        let coalescer = coalescer();
        let calls = Mutex::new(Vec::new());
        for item in 0..3 {
            let answer = coalescer
                .call(item, async |items: &[u32]| doubled(&calls, items))
                .await;
            assert_eq!(answer, Ok(item * 2));
        }
        assert_eq!(*calls.lock().unwrap(), [vec![0], vec![1], vec![2]]);
    }

    #[tokio::test]
    async fn an_item_that_fails_fails_only_the_member_that_asked_it() {
        let coalescer: Coalescer<u32, u32, String> = coalescer();
        let answers = join_all((0..3).map(|item| {
            coalescer.call(item, async |items: &[u32]| {
                items
                    .iter()
                    .map(|item| {
                        if *item == 1 {
                            Err("down".to_owned())
                        } else {
                            Ok(*item)
                        }
                    })
                    .collect()
            })
        }))
        .await;
        assert_eq!(
            answers,
            [Ok(0), Err(Failure::Platform("down".to_owned())), Ok(2)]
        );
    }

    #[tokio::test]
    async fn a_call_answering_fewer_than_it_was_asked_fails_every_member() {
        let coalescer: Coalescer<u32, u32, String> = coalescer();
        let short =
            join_all((0..2).map(|item| coalescer.call(item, async |_: &[u32]| vec![Ok(1)]))).await;
        assert!(short.iter().all(|answer| *answer
            == Err(Failure::Unanswered {
                asked: 2,
                answered: 1
            })));
    }

    #[tokio::test]
    async fn a_member_that_leaves_before_the_call_asks_for_nothing() {
        let coalescer = coalescer();
        let calls = Mutex::new(Vec::new());
        let leader = coalescer.call(1, async |items: &[u32]| doubled(&calls, items));
        let mut leaving = Box::pin(coalescer.call(2, async |items: &[u32]| doubled(&calls, items)));
        let mut leader = Box::pin(leader);
        assert!(leader.as_mut().now_or_never().is_none());
        assert!(leaving.as_mut().now_or_never().is_none());
        drop(leaving);
        assert_eq!(leader.await, Ok(2));
        assert_eq!(*calls.lock().unwrap(), [vec![1]]);
    }

    #[tokio::test]
    async fn a_member_whose_leader_leaves_asks_again() {
        let coalescer = coalescer();
        let calls = Mutex::new(Vec::new());
        let mut leader = Box::pin(coalescer.call(1, async |items: &[u32]| doubled(&calls, items)));
        let follower = coalescer.call(2, async |items: &[u32]| doubled(&calls, items));
        assert!(leader.as_mut().now_or_never().is_none());
        let mut follower = Box::pin(follower);
        assert!(follower.as_mut().now_or_never().is_none());
        drop(leader);
        assert_eq!(follower.await, Ok(4));
        assert_eq!(*calls.lock().unwrap(), [vec![2]]);

        // and one whose leader left while the call was out
        let (sent, answer) = join(
            async {
                let mut leading = std::pin::pin!(coalescer.call(3, async |items: &[u32]| {
                    std::future::pending::<()>().await;
                    items.iter().copied().map(Ok).collect()
                }));
                for _ in 0..20 {
                    assert!(leading.as_mut().now_or_never().is_none());
                    tokio::task::yield_now().await;
                }
            },
            coalescer.call(4, async |items: &[u32]| doubled(&calls, items)),
        )
        .await;
        let () = sent;
        assert_eq!(answer, Ok(8));
    }

    #[tokio::test]
    async fn a_batch_stays_open_for_as_long_as_each_round_brings_a_member() {
        let coalescer = coalescer();
        let calls = Mutex::new(Vec::new());
        let mut leader =
            std::pin::pin!(coalescer.call(0, async |items: &[u32]| doubled(&calls, items)));
        assert!(leader.as_mut().now_or_never().is_none());
        let mut members = Vec::new();
        for item in 1..=20 {
            let mut member =
                Box::pin(coalescer.call(item, async |items: &[u32]| doubled(&calls, items)));
            assert!(member.as_mut().now_or_never().is_none());
            members.push(member);
            assert!(leader.as_mut().now_or_never().is_none());
            assert!(calls.lock().unwrap().is_empty());
        }
        // a round nobody joined in
        assert_eq!(leader.as_mut().now_or_never(), Some(Ok(0)));
        assert_eq!(*calls.lock().unwrap(), [(0..=20).collect::<Vec<u32>>()]);
        let answers: Vec<u32> = join_all(members)
            .await
            .into_iter()
            .map(Result::unwrap)
            .collect();
        assert_eq!(answers, (1..=20).map(|item| item * 2).collect::<Vec<_>>());
    }

    #[tokio::test]
    async fn a_trickle_ends_when_the_batch_is_full() {
        let coalescer = coalescer();
        let calls = Mutex::new(Vec::new());
        let mut leader =
            std::pin::pin!(coalescer.call(0, async |items: &[u32]| doubled(&calls, items)));
        assert!(leader.as_mut().now_or_never().is_none());
        #[expect(
            clippy::collection_is_never_read,
            reason = "holds each member's future, which leaves the batch when dropped"
        )]
        let mut members = Vec::new();
        let last = u32::try_from(MAX_BATCH).unwrap() - 1;
        for item in 1..=last {
            let mut member =
                Box::pin(coalescer.call(item, async |items: &[u32]| doubled(&calls, items)));
            assert!(member.as_mut().now_or_never().is_none());
            members.push(member);
            let sent = leader.as_mut().now_or_never();
            assert_eq!(sent.is_some(), item == last, "sent on member {item}");
        }
        assert_eq!(calls.lock().unwrap()[0].len(), MAX_BATCH);
    }

    #[tokio::test]
    async fn a_moment_larger_than_a_batch_goes_out_as_several() {
        let coalescer = coalescer();
        let calls = Mutex::new(Vec::new());
        let answers = join_all(
            (0..5_000)
                .map(|item| coalescer.call(item, async |items: &[u32]| doubled(&calls, items))),
        )
        .await;
        let answers: Vec<u32> = answers.into_iter().map(Result::unwrap).collect();
        assert_eq!(answers, (0..5_000).map(|item| item * 2).collect::<Vec<_>>());
        let sizes: Vec<usize> = calls.lock().unwrap().iter().map(Vec::len).collect();
        assert_eq!(sizes, [MAX_BATCH, MAX_BATCH, MAX_BATCH, MAX_BATCH, 904]);
    }

    #[tokio::test]
    async fn a_full_batch_is_sent_at_once_and_the_next_member_starts_another() {
        let coalescer = coalescer();
        let calls = Mutex::new(Vec::new());
        let mut members: Vec<_> = (0..u32::try_from(MAX_BATCH).unwrap())
            .map(|item| {
                Box::pin(coalescer.call(item, async |items: &[u32]| doubled(&calls, items)))
            })
            .collect();
        for member in &mut members {
            assert!(member.as_mut().now_or_never().is_none());
        }
        let mut next =
            Box::pin(coalescer.call(7_000, async |items: &[u32]| doubled(&calls, items)));
        assert!(next.as_mut().now_or_never().is_none());

        // the leader's next turn sends it, though a member joined since its last
        let leader = members.first_mut().unwrap();
        assert_eq!(leader.as_mut().now_or_never(), Some(Ok(0)));
        assert_eq!(calls.lock().unwrap().len(), 1);
        assert_eq!(calls.lock().unwrap()[0].len(), MAX_BATCH);
        assert_eq!(members.last_mut().unwrap().await, Ok(2 * 1_023));

        assert_eq!(next.await, Ok(14_000));
        assert_eq!(calls.lock().unwrap()[1], [7_000]);
    }

    #[tokio::test]
    async fn the_members_of_a_full_batch_whose_leader_leaves_ask_again() {
        let coalescer = coalescer();
        let calls = Mutex::new(Vec::new());
        let mut members: Vec<_> = (0..u32::try_from(MAX_BATCH).unwrap())
            .map(|item| {
                Box::pin(coalescer.call(item, async |items: &[u32]| doubled(&calls, items)))
            })
            .collect();
        for member in &mut members {
            assert!(member.as_mut().now_or_never().is_none());
        }
        drop(members.remove(0));
        let answers = join_all(members).await;
        let answers: Vec<u32> = answers.into_iter().map(Result::unwrap).collect();
        assert_eq!(answers, (1..1_024).map(|item| item * 2).collect::<Vec<_>>());
        let sizes: Vec<usize> = calls.lock().unwrap().iter().map(Vec::len).collect();
        assert_eq!(sizes, [MAX_BATCH - 1]);
    }

    #[tokio::test]
    async fn a_batch_holds_as_many_as_it_is_told() {
        let coalescer = Coalescer::new(NonZeroUsize::new(100).unwrap());
        let calls = Mutex::new(Vec::new());
        let answers = join_all(
            (0..5_000)
                .map(|item| coalescer.call(item, async |items: &[u32]| doubled(&calls, items))),
        )
        .await;
        let answers: Vec<u32> = answers.into_iter().map(Result::unwrap).collect();
        assert_eq!(answers, (0..5_000).map(|item| item * 2).collect::<Vec<_>>());
        let sizes: Vec<usize> = calls.lock().unwrap().iter().map(Vec::len).collect();
        assert_eq!(sizes, [100; 50]);
    }

    #[tokio::test]
    async fn a_batch_of_one_never_waits_for_another_member() {
        let coalescer = Coalescer::new(NonZeroUsize::MIN);
        let calls = Mutex::new(Vec::new());
        let answers = join_all(
            (0..3).map(|item| coalescer.call(item, async |items: &[u32]| doubled(&calls, items))),
        )
        .await;
        assert_eq!(answers, [Ok(0), Ok(2), Ok(4)]);
        let mut sent = calls.lock().unwrap().clone();
        sent.sort();
        assert_eq!(sent, [vec![0], vec![1], vec![2]]);
    }
}
