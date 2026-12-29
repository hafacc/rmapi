//! any notification frame: read or refused, never a panic

#![no_main]

use libfuzzer_sys::fuzz_target;
// linked for the clock and randomness it gives rmapi
use rmapi_fuzz as _;

fuzz_target!(|text: &str| {
    rmapi::fuzzing::sync_event(text);
});
