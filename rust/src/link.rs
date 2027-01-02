//! [`now_millis`] and [`fill_random`], the two things rmapi asks of its host outside the
//! [`Platform`](crate::platform::Platform): the time its edits are stamped with and the random
//! bytes ids are drawn from
//!
//! With the `default-platform` feature, the default, they read the system's wall clock and
//! its source of randomness. Without it, a crate supplies both with
//! [`define_platform!`](crate::define_platform!), found at link time.
#![cfg_attr(
    not(test),
    expect(
        clippy::cfg_not_test,
        reason = "a test reads its own thread's clock and randomness, never the host's"
    )
)]

#[cfg(all(feature = "default-platform", not(test)))]
#[cfg(not(all(target_arch = "wasm32", target_os = "unknown")))]
use std::time::{SystemTime, UNIX_EPOCH};
#[cfg(all(feature = "default-platform", not(test)))]
#[cfg(all(target_arch = "wasm32", target_os = "unknown"))]
use web_time::{SystemTime, UNIX_EPOCH};

#[cfg(not(any(feature = "default-platform", test)))]
#[expect(
    unsafe_code,
    reason = "the clock and the randomness are functions `define_platform!` defines in another crate"
)]
unsafe extern "Rust" {
    safe fn __rmapi_v0_2_now_millis() -> u64;
    safe fn __rmapi_v0_2_fill_random(bytes: &mut [u8]);
}

/// the time now, in milliseconds since the unix epoch
///
/// With the `default-platform` feature it reads the system's wall clock, and a time before
/// 1970 reads as the epoch. Without it, it calls the clock given
/// [`define_platform!`](crate::define_platform!).
#[must_use]
pub fn now_millis() -> u64 {
    #[cfg(test)]
    {
        test_platform::now()
    }
    #[cfg(all(feature = "default-platform", not(test)))]
    {
        // a wrong timestamp loses merges, and a panic the process
        SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .map_or(0, |since| {
                u64::try_from(since.as_millis()).unwrap_or(u64::MAX)
            })
    }
    #[cfg(not(any(feature = "default-platform", test)))]
    {
        __rmapi_v0_2_now_millis()
    }
}

/// fill `bytes` with random bytes, which new ids, page id seeds and retry waits are drawn from
///
/// With the `default-platform` feature it reads the system's source of randomness through
/// getrandom (`crypto.getRandomValues` on wasm). Without it, it calls the function given
/// [`define_platform!`](crate::define_platform!).
///
/// # Panics
/// With `default-platform`, if the system has no source of randomness, as no id can be
/// minted without one.
pub fn fill_random(bytes: &mut [u8]) {
    #[cfg(test)]
    {
        test_platform::fill_random(bytes);
    }
    #[cfg(all(feature = "default-platform", not(test)))]
    {
        #[expect(
            clippy::expect_used,
            reason = "a system without randomness can mint no ids, and minting has no error"
        )]
        getrandom::fill(bytes).expect("the system has a source of randomness");
    }
    #[cfg(not(any(feature = "default-platform", test)))]
    {
        __rmapi_v0_2_fill_random(bytes);
    }
}

/// supply the clock and the randomness rmapi reads, for a build without the
/// `default-platform` feature
///
/// `clock` is a `fn() -> u64` giving milliseconds since the unix epoch, which
/// [`now_millis`](crate::now_millis) calls, and `rand` a `fn(&mut [u8])` filling its
/// argument with random bytes, which [`fill_random`](crate::fill_random) calls. Each is a
/// function's name or a closure that captures nothing, and each is called from any thread.
///
/// Both are found at link time, so a program built without `default-platform` calls it
/// exactly once: without it the program fails to link. Features merge across a build, so
/// while any crate in it turns `default-platform` on, rmapi reads the system's clock and
/// randomness, and a call fails to compile rather than go unused.
///
/// # Examples
///
#[cfg_attr(feature = "default-platform", doc = "```ignore")]
#[cfg_attr(not(feature = "default-platform"), doc = "```")]
/// fn host_now() -> u64 {
///     1_700_000_000_000
/// }
///
/// rmapi::define_platform! {
///     clock => host_now,
///     rand => |bytes: &mut [u8]| bytes.fill(4),
/// }
///
/// assert_eq!(rmapi::now_millis(), 1_700_000_000_000);
/// let mut bytes = [0; 2];
/// rmapi::fill_random(&mut bytes);
/// assert_eq!(bytes, [4, 4]);
/// ```
///
/// With `default-platform` on, it fails to compile.
///
#[cfg_attr(feature = "default-platform", doc = "```compile_fail")]
#[cfg_attr(not(feature = "default-platform"), doc = "```ignore")]
/// rmapi::define_platform! {
///     clock => || 0,
///     rand => |bytes: &mut [u8]| bytes.fill(4),
/// }
/// ```
#[macro_export]
macro_rules! define_platform {
    (clock => $clock:expr, rand => $rand:expr $(,)?) => {
        $crate::__define_platform_without_default_platform!();
        const _: () = {
            #[unsafe(no_mangle)]
            fn __rmapi_v0_2_now_millis() -> u64 {
                const CLOCK: fn() -> u64 = $clock;
                CLOCK()
            }
            #[unsafe(no_mangle)]
            fn __rmapi_v0_2_fill_random(bytes: &mut [u8]) {
                const RAND: fn(&mut [u8]) = $rand;
                RAND(bytes)
            }
        };
    };
}

/// fail the build of a [`define_platform!`](crate::define_platform!) while
/// `default-platform` is on
#[cfg(feature = "default-platform")]
#[doc(hidden)]
#[macro_export]
macro_rules! __define_platform_without_default_platform {
    () => {
        ::core::compile_error!(
            "`rmapi::define_platform!` needs rmapi built without its `default-platform` \
             feature, but a crate in this build turns it on, so rmapi reads the system's \
             clock and randomness; turn it off everywhere, with `default-features = false`"
        );
    };
}

/// nothing, as `default-platform` is off
#[cfg(not(feature = "default-platform"))]
#[doc(hidden)]
#[macro_export]
macro_rules! __define_platform_without_default_platform {
    () => {};
}

/// the clock and randomness of this crate's tests: each test thread owns its own, which
/// tests set by hand
#[cfg(test)]
pub(crate) mod test_platform {
    use std::cell::Cell;

    thread_local! {
        static NOW: Cell<u64> = const { Cell::new(1_700_000_000_000) };
        static MINTED: Cell<u64> = const { Cell::new(0) };
        static WIDE: Cell<bool> = const { Cell::new(false) };
    }

    /// this thread's time
    pub(crate) fn now() -> u64 {
        NOW.with(Cell::get)
    }

    /// set this thread's time to `millis`
    pub(crate) fn set_now(millis: u64) {
        NOW.with(|now| now.set(millis));
    }

    /// move this thread's time forward by `millis`
    pub(crate) fn advance(millis: u64) {
        NOW.with(|now| now.set(now.get().saturating_add(millis)));
    }

    /// move this thread's time forward to `millis`, if it is behind
    pub(crate) fn reach(millis: u64) {
        NOW.with(|now| now.set(now.get().max(millis)));
    }

    /// draw this thread's random bytes from `seed` on, from every byte of the counter when
    /// `wide`
    pub(crate) fn mint_from(seed: u64, wide: bool) {
        MINTED.with(|minted| minted.set(seed));
        WIDE.with(|cell| cell.set(wide));
    }

    /// a counter dressed up as randomness, so ids are distinct and reproducible
    pub(crate) fn fill_random(bytes: &mut [u8]) {
        let counter = MINTED.with(|minted| {
            let counter = minted.get();
            minted.set(counter.wrapping_add(1));
            counter
        });
        let counter = counter.to_le_bytes();
        let wide = WIDE.with(Cell::get);
        for (index, byte) in bytes.iter_mut().enumerate() {
            let low = index.to_le_bytes()[0];
            *byte = if wide {
                counter[index % counter.len()] ^ low
            } else {
                counter[0].wrapping_add(low).wrapping_mul(31)
            };
        }
    }
}

#[cfg(test)]
mod tests {
    use super::{fill_random, now_millis, test_platform};

    #[test]
    fn a_test_reads_the_time_and_randomness_its_thread_set() {
        test_platform::set_now(7);
        assert_eq!(now_millis(), 7);
        test_platform::advance(3);
        test_platform::reach(5);
        assert_eq!(now_millis(), 10);
        let other = std::thread::spawn(now_millis).join().unwrap();
        assert_eq!(other, 1_700_000_000_000);

        let (mut first, mut second) = ([0u8; 4], [0u8; 4]);
        fill_random(&mut first);
        fill_random(&mut second);
        assert_ne!(first, second);
    }
}
