//! any notification frame: read or refused, never a panic

#![no_main]

use libfuzzer_sys::fuzz_target;

fuzz_target!(|text: &str| {
    rmapi::fuzzing::sync_event(text);
});
