//! any `.docSchema` index: no panic, and one that reads writes back to one that reads the
//! same

#![no_main]

use libfuzzer_sys::fuzz_target;
// linked for the clock and randomness it gives rmapi
use rmapi_fuzz as _;

fuzz_target!(|text: &str| {
    rmapi::fuzzing::index(text);
});
