//! Consolidated Format 1 wire, codec, identity, and reader integration tests.
#![forbid(unsafe_code)]

#[path = "../support/mod.rs"]
mod support;

#[cfg(all(feature = "derive", not(miri)))]
mod codec_vectors;
mod codecs;
mod encoder_primitives;
#[cfg(feature = "derive")]
mod fixed_derive;
#[cfg(feature = "derive")]
mod flat_schema;
#[cfg(all(feature = "derive", not(miri)))]
mod identity;
mod readers;
#[cfg(feature = "derive")]
mod schema_encode;
