//! LibFuzzer targets delegating directly to `blubber-fuzz-replay`'s canonical oracles.
#![forbid(unsafe_code)]
#![deny(missing_docs)]

pub use blubber_fuzz_replay::{edit, validate};
