//! mutex locking that ignores poisoning

use std::sync::{Mutex, MutexGuard, PoisonError};

pub(crate) fn lock<T>(mutex: &Mutex<T>) -> MutexGuard<'_, T> {
    // every mutex in this crate guards a plain value with no invariant a panic could break
    mutex.lock().unwrap_or_else(PoisonError::into_inner)
}
