//! Consolidated integration test suite for `blubber`.
#![forbid(unsafe_code)]

#[cfg(feature = "derive")]
#[path = "../support/demo.rs"]
mod demo;
#[cfg(feature = "derive")]
#[path = "../support/keyless_differential.rs"]
mod keyless_differential;
#[cfg(feature = "derive")]
#[path = "../support/record.rs"]
mod record;
#[cfg(feature = "derive")]
#[path = "../support/exhaustive_record.rs"]
mod shared_exhaustive_record;
#[path = "../support/exhaustive_typed_plan.rs"]
mod shared_exhaustive_typed_plan;
#[path = "../support/mod.rs"]
mod support;
#[cfg(feature = "derive")]
extern crate blubber as wire;
#[cfg(all(feature = "derive", not(miri)))]
use tour::state;

#[cfg(feature = "derive")]
mod ancestor_pass;
#[cfg(all(feature = "derive", not(miri)))]
mod codec_vectors;
mod codecs;
#[cfg(feature = "derive")]
mod corrupt_histories;
mod corrupt_reads;
#[cfg(feature = "derive")]
mod cursor;
#[cfg(all(feature = "derive", not(miri)))]
mod derive_hygiene;
#[cfg(all(feature = "alloc", feature = "derive", not(miri)))]
mod differential;
mod encoder_primitives;
#[cfg(feature = "derive")]
mod entry;
#[cfg(feature = "derive")]
mod enum_derive;
#[cfg(feature = "derive")]
mod enum_verification;
#[cfg(feature = "derive")]
mod enums;
#[cfg(feature = "derive")]
mod exhaustive_nested;
#[cfg(all(feature = "derive", not(miri)))]
mod exhaustive_record;
#[cfg(not(miri))]
mod exhaustive_typed_plan;
#[cfg(feature = "derive")]
mod fast_edits;
#[cfg(feature = "derive")]
mod fixed_derive;
#[cfg(feature = "derive")]
mod fixed_option;
#[cfg(feature = "derive")]
mod flat_schema;
#[cfg(feature = "derive")]
mod floats;
#[cfg(all(feature = "derive", not(miri)))]
mod golden_demo;
#[cfg(all(feature = "derive", not(miri)))]
mod identity;
#[cfg(feature = "derive")]
mod list_edits;
#[cfg(feature = "derive")]
mod map_edits;
#[cfg(feature = "derive")]
mod map_patch;
#[cfg(all(feature = "derive", not(miri)))]
mod migration;
#[cfg(all(feature = "alloc", feature = "derive"))]
mod owned;
#[cfg(all(feature = "pinocchio", not(miri)))]
mod pinocchio_ui;
#[cfg(feature = "derive")]
mod prepared;
#[cfg(feature = "derive")]
mod projections;
mod readers;
#[cfg(feature = "derive")]
mod relocation;
#[cfg(feature = "derive")]
mod remove_into;
#[cfg(feature = "derive")]
mod review_hygiene;
mod rewrite_kernel;
#[cfg(feature = "derive")]
mod schema_encode;
#[cfg(feature = "derive")]
mod schema_read;
#[cfg(all(feature = "derive", not(feature = "verify-on-load")))]
mod source_poison;
mod storage;
#[cfg(all(feature = "derive", not(miri)))]
mod tour;
#[cfg(feature = "derive")]
mod verification_policy;
#[cfg(all(feature = "derive", not(miri)))]
mod writer_authority;
#[cfg(feature = "derive")]
mod writer_surface;
