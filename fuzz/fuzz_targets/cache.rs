//! any saved blob cache: read or refused, and one that reads saves back to one that reads

#![no_main]

use libfuzzer_sys::fuzz_target;

fuzz_target!(|dump: &str| {
    let client = rmapi_fuzz::offline_client();
    if client.raw().load_cache(dump) {
        let saved = client.raw().dump_cache();
        let again = rmapi_fuzz::offline_client();
        assert!(
            again.raw().load_cache(&saved),
            "a saved cache does not load"
        );
        assert_eq!(again.raw().dump_cache().len(), saved.len());
    }
});
