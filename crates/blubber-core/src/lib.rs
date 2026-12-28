//! `blubber-core` is the Verus-verified, allocation-free byte engine under
//! [`blubber`](https://docs.rs/blubber/0.6.0/blubber/).
//!
//! It provides formally verified primitives for Blubber binary format envelopes ([`envelope`]),
//! panic-free overlapping byte moves ([`move_bytes`]), strided directory splicing ([`splice`]),
//! chunked lists ([`chunked_list`]), paged B+tree maps ([`paged_map`]), sorted-map batch
//! operations ([`map_ops`]), pairwise-disjoint index checks ([`disjoint`]), UTF-8 validation
//! ([`validate_utf8`]), and low-level word/byte encoding ([`encode`]).
//!
//! ## Validate UTF-8 bytes
//!
//! Errors carry an [`ErrorKind`] and a byte offset when the fault has a byte location.
//! [`validate_utf8`] checks a slice in constant space:
//!
//! ```
//! use blubber_core::validate_utf8;
//!
//! validate_utf8("hello λ".as_bytes())?;
//! assert!(validate_utf8(&[b'a', 0xff]).is_err());
//! # Ok::<(), blubber_core::Error>(())
//! ```

#![no_std]
#![forbid(unsafe_code)]

mod arithmetic;
pub mod chunked_list;
pub mod disjoint;
pub mod encode;
pub mod envelope;
mod error;
pub mod map_ops;
mod moves;
pub mod paged_map;
#[cfg(verus_only)]
#[path = "proofs/preservation.rs"]
mod preservation;
#[cfg(feature = "program-error")]
mod program_error;
mod search;
#[cfg(verus_only)]
#[path = "proofs/spec_schema.rs"]
mod spec_schema;
pub mod splice;
mod utf8;
mod words;

pub use arithmetic::{checked_add, checked_delta, checked_mul, checked_u32};
pub use encode::{encode_bytes, write_u16_le, write_u32_le, write_zeroes};
pub use error::{Error, ErrorKind, Result};
pub use moves::move_bytes;
pub use search::{compare_keys, compare_lex_bytes, Search};
pub use utf8::validate_utf8;
pub use words::{
    add_bounded_u32, check_zero_padding, checked_span, is_valid_f32_bytes, is_valid_f64_bytes,
    mul_bounded, read_be64, read_u16, read_u32, sub_bounded_u32, write_u16, write_u32, Span,
};

vstd::prelude::verus! {
/// Maximum number of descriptor nodes on a root-to-leaf path.
pub const MAX_DEPTH: usize = 16;
}
