//! any `.docSchema` index: no panic, and one that reads writes back to one that reads the
//! same

#![no_main]

use libfuzzer_sys::fuzz_target;

fuzz_target!(|text: &str| {
    rmapi::fuzzing::index(text);
});
