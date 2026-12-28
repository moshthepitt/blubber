//! Bounded Wire v2 differential edits and corrupt-root Theorem A checks.
#![no_main]
#![forbid(unsafe_code)]

libfuzzer_sys::fuzz_target!(|data: &[u8]| blubber_fuzz::edit(data));
