//! `blubber-core` is the Verus-verified, allocation-free byte engine under
//! [`blubber`](https://docs.rs/blubber/0.7.0/blubber/).
//!
//! It provides formally verified primitives for Blubber binary format envelopes ([`envelope`]),
//! panic-free overlapping byte moves ([`move_bytes`]), strided directory splicing ([`splice`]),
//! chunked lists ([`chunked_list`]), sorted-map batch operations ([`map_ops`]),
//! pairwise-disjoint index checks ([`disjoint`]), UTF-8 validation ([`validate_utf8`]),
//! and low-level word/byte encoding ([`encode`]).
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

pub use arithmetic::{checked_add, checked_mul, checked_u32};
pub use encode::encode_bytes;
pub use error::{Error, ErrorKind, Result};
pub use moves::move_bytes;
pub use search::{compare_lex_bytes, Search};
pub use utf8::validate_utf8;
pub use words::{check_zero_padding, read_u16, read_u32, write_u16, write_u32, Span};

vstd::prelude::verus! {
/// Maximum number of descriptor nodes on a root-to-leaf path.
pub const MAX_DEPTH: usize = 16;
}
