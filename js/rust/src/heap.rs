//! growing the module's memory ahead of need, a large step at a time
//!
//! The allocator grows memory by as little as it needs, 64 KiB at a time, and each grow
//! costs a JavaScript engine tens of microseconds whatever its size. Objects JavaScript lets
//! go stay allocated until its collector finalizes them, so reading many pages grows memory
//! with nearly every call. After memory has grown, one large allocation, freed at once,
//! leaves its room to the allocator for the allocations that follow.

use std::cell::Cell;

/// the bytes in a page of wasm memory
const WASM_PAGE: usize = 64 * 1024;
/// the least room to grow ahead by
const LEAST_AHEAD: usize = 1024 * 1024;
/// the most room to grow ahead by
const MOST_AHEAD: usize = 16 * 1024 * 1024;

thread_local! {
    /// the memory's size in wasm pages when last grown ahead
    static GROWN_TO: Cell<usize> = const { Cell::new(0) };
}

/// the memory's size in wasm pages
#[cfg(target_arch = "wasm32")]
fn memory_pages() -> usize {
    core::arch::wasm32::memory_size(0)
}

#[cfg(not(target_arch = "wasm32"))]
const fn memory_pages() -> usize {
    0
}

/// grow memory by an eighth of its size, if it has grown since the last call
pub(crate) fn grow_ahead() {
    let pages = memory_pages();
    if GROWN_TO.get() != pages {
        let room = pages
            .saturating_mul(WASM_PAGE)
            .saturating_div(8)
            .clamp(LEAST_AHEAD, MOST_AHEAD);
        drop(std::hint::black_box(Vec::<u8>::with_capacity(room)));
        GROWN_TO.set(memory_pages());
    }
}
