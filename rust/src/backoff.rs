//! the waits between retries, with a ceiling that doubles per attempt and full jitter

use crate::platform::Platform;
use std::time::Duration;

/// the wait before the first retry of a request or a socket, doubled per attempt
pub(crate) const BASE_BACKOFF: Duration = Duration::from_millis(200);
/// the longest wait before one retry of a request or a socket
pub(crate) const MAX_BACKOFF: Duration = Duration::from_secs(30);

/// the longest wait after `attempt` failures, `base` doubled per attempt up to `max`
pub(crate) fn ceiling(base: Duration, max: Duration, attempt: u32) -> Duration {
    base.saturating_mul(1u32 << attempt.min(16)).min(max)
}

/// a wait up to [`ceiling`], picked by `random`, to the millisecond
pub(crate) fn full_jitter(base: Duration, max: Duration, attempt: u32, random: u64) -> Duration {
    let ceiling = u64::try_from(ceiling(base, max, attempt).as_millis()).unwrap_or(u64::MAX);
    let waited = random
        .checked_rem(ceiling.saturating_add(1))
        .unwrap_or(random);
    Duration::from_millis(waited)
}

/// a wait up to [`ceiling`], picked with [`fill_random`](crate::fill_random)
pub(crate) fn pick(base: Duration, max: Duration, attempt: u32) -> Duration {
    let mut random = [0u8; 8];
    crate::fill_random(&mut random);
    full_jitter(base, max, attempt, u64::from_le_bytes(random))
}

/// sleep for a wait [`pick`] picks
pub(crate) async fn wait(platform: &impl Platform, base: Duration, max: Duration, attempt: u32) {
    platform.sleep(pick(base, max, attempt)).await;
}

#[cfg(test)]
mod tests {
    use super::{ceiling, full_jitter};
    use std::time::Duration;

    const BASE: Duration = Duration::from_millis(25);
    const MAX: Duration = Duration::from_secs(30);

    #[test]
    fn the_ceiling_doubles_up_to_its_limit() {
        assert_eq!(ceiling(BASE, MAX, 0), BASE);
        assert_eq!(ceiling(BASE, MAX, 2), Duration::from_millis(100));
        assert_eq!(ceiling(BASE, MAX, 40), MAX);
    }

    #[test]
    fn a_wait_is_picked_at_or_below_the_ceiling() {
        assert_eq!(full_jitter(BASE, MAX, 0, 0), Duration::ZERO);
        assert_eq!(full_jitter(BASE, MAX, 0, 25), Duration::from_millis(25));
        assert_eq!(full_jitter(BASE, MAX, 0, 26), Duration::ZERO);
        assert_eq!(full_jitter(BASE, MAX, 2, 100), Duration::from_millis(100));
        assert_eq!(full_jitter(BASE, MAX, 2, 101), Duration::ZERO);
        assert!(full_jitter(BASE, MAX, u32::MAX, u64::MAX) <= MAX);
        // a ceiling past what a u64 of milliseconds holds wraps nothing
        let longest = full_jitter(Duration::MAX, Duration::MAX, 0, u64::MAX - 1);
        assert_eq!(longest, Duration::from_millis(u64::MAX - 1));
    }
}
