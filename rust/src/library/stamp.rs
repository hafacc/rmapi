//! the [`Stamp`] that orders writes, and the [`Stamped`] that holds a stamped value

use super::journal::Authors;
use crate::entities::InstallId;
use serde::{Deserialize, Serialize};
use std::sync::atomic::{AtomicU64, Ordering};

/// the client that wrote a value
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize)]
pub(crate) enum Writer {
    /// the account, as read by a fetch
    Account,
    /// a client with an install id
    Install(InstallId),
}

/// the time a value was written and who wrote it, ordered by time and then by writer
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize)]
pub(crate) struct Stamp {
    /// milliseconds since the unix epoch
    pub(crate) millis: u64,
    /// who wrote it
    pub(crate) writer: Writer,
}

impl Stamp {
    /// a stamp written by the account
    #[must_use]
    pub(crate) const fn remote(millis: u64) -> Self {
        Self {
            millis,
            writer: Writer::Account,
        }
    }

    /// the stamp every other stamp is later than
    #[cfg(test)]
    pub(crate) const fn never() -> Self {
        Self::remote(0)
    }
}

/// a value with the stamp it was written at
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub(crate) struct Stamped<T> {
    /// the value
    pub(crate) value: T,
    /// the stamp it was written at
    pub(crate) stamp: Stamp,
}

impl<T> Stamped<T> {
    /// a value written at `stamp`
    pub(crate) const fn new(value: T, stamp: Stamp) -> Self {
        Self { value, stamp }
    }
}

/// a source of stamps for one library, each later than the clock and every stamp it has seen
#[derive(Debug)]
pub(crate) struct StampSource {
    last: AtomicU64,
    install: InstallId,
    // the author uuid of a `.content`
    uuid: Box<str>,
}

impl StampSource {
    /// a source of stamps of the library that signs as `authors`
    #[must_use]
    pub(crate) fn new(authors: Authors) -> Self {
        Self {
            last: AtomicU64::new(0),
            install: authors.pages,
            uuid: authors.contents.to_string().into(),
        }
    }

    /// the install the stamps, and what is drawn on a page, are authored by
    pub(crate) const fn install(&self) -> InstallId {
        self.install
    }

    /// the author uuid of a `.content`
    pub(crate) fn uuid(&self) -> &str {
        &self.uuid
    }

    /// the next stamp, given the clock's time in milliseconds
    #[must_use]
    pub(crate) fn next(&self, now_millis: u64) -> Stamp {
        let after = |last: u64| now_millis.max(last.saturating_add(1));
        let millis = after(self.last.update(Ordering::SeqCst, Ordering::SeqCst, after));
        Stamp {
            millis,
            writer: Writer::Install(self.install),
        }
    }

    /// record a time seen elsewhere, so every later stamp comes after it
    pub(crate) fn observe(&self, millis: u64) {
        self.last.fetch_max(millis, Ordering::SeqCst);
    }

    /// the newest time issued or observed so far
    #[cfg(test)]
    pub(crate) fn last(&self) -> u64 {
        self.last.load(Ordering::SeqCst)
    }
}

#[cfg(test)]
mod tests {
    use super::{Authors, Stamp, StampSource, Writer};
    use crate::entities::InstallId;

    fn device(name: &str, millis: u64) -> Stamp {
        Stamp {
            millis,
            writer: Writer::Install(InstallId::named(name)),
        }
    }

    #[test]
    fn a_later_stamp_orders_after_an_earlier_one() {
        assert!(device("b", 2) > device("a", 1));
        assert!(Stamp::remote(2) > device("a", 1));
    }

    #[test]
    fn the_author_breaks_a_tie_the_same_way_on_every_replica() {
        let (ours, theirs) = (device("a", 1), device("b", 1));
        assert_ne!(ours.cmp(&theirs), std::cmp::Ordering::Equal);
        assert_eq!(ours.cmp(&theirs), theirs.cmp(&ours).reverse());
    }

    #[test]
    fn the_account_loses_a_tie_with_any_device() {
        assert!(Stamp::remote(1) < device("a", 1));
        assert!(Stamp::never() < Stamp::remote(1));
    }

    #[test]
    fn two_writes_in_one_millisecond_still_order() {
        let stamps = StampSource::new(Authors::one(InstallId::named("a")));
        let first = stamps.next(1_000);
        let second = stamps.next(1_000);
        assert!(second > first, "an undo must beat what it undoes");
        assert_eq!(stamps.next(5_000).millis, 5_000);
    }

    #[test]
    fn a_stamp_comes_after_anything_observed() {
        let stamps = StampSource::new(Authors::one(InstallId::named("a")));
        stamps.observe(9_000);
        assert_eq!(stamps.next(1_000).millis, 9_001);
        stamps.observe(5);
        assert_eq!(stamps.last(), 9_001, "observing the past moves nothing");
    }

    #[test]
    fn a_clock_that_goes_backward_does_not_go_backward_here() {
        let stamps = StampSource::new(Authors::one(InstallId::named("a")));
        let ahead = stamps.next(5_000);
        assert!(stamps.next(1_000) > ahead);
    }
}
