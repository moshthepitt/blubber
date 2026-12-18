//! `blubber-core` is the allocation-free byte engine for layout tables, [`validate`], encoding
//! and panic-free [`splice`] byte moves. Most programs should use
//! [`blubber`](https://docs.rs/blubber/0.5.0/blubber/) instead, because raw engine functions
//! require you to uphold their layout preconditions.
//!
//! ## Validate bytes
//!
//! Errors include an [`ErrorKind`] and a byte offset when the fault has a byte location.
//! [`validate_utf8`] checks a slice in constant space:
//!
//! ```
//! use blubber_core::validate_utf8;
//!
//! validate_utf8("hello λ".as_bytes())?;
//! assert!(validate_utf8(&[b'a', 0xff]).is_err());
//! # Ok::<(), blubber_core::Error>(())
//! ```
//!
//! Verus checks the byte operations under their stated preconditions. See the
//! [crate README](https://github.com/moshthepitt/blubber/blob/v0.5.0/crates/blubber-core/README.md#work-with-encoded-bytes),
//! [`SPEC.md`](https://github.com/moshthepitt/blubber/blob/v0.5.0/SPEC.md#strict-raw-gateways) and
//! [`ASSURANCE.md`](https://github.com/moshthepitt/blubber/blob/v0.5.0/ASSURANCE.md#production-proofs-and-bounds).

#![no_std]
#![forbid(unsafe_code)]

mod arithmetic;
#[cfg(verus_only)]
#[path = "proofs/batched_read.rs"]
pub mod batched_read;
pub mod concat_read;
pub mod encode;
#[cfg(verus_only)]
#[path = "proofs/encoding_graph.rs"]
pub mod encoding_graph;
#[cfg(verus_only)]
#[path = "proofs/encoding_list_valid.rs"]
pub mod encoding_list_valid;
#[cfg(verus_only)]
#[path = "proofs/encoding_map_valid.rs"]
pub mod encoding_map_valid;
#[cfg(verus_only)]
#[path = "proofs/encoding_metadata.rs"]
pub mod encoding_metadata;
#[cfg(verus_only)]
#[path = "proofs/encoding_primitives.rs"]
pub mod encoding_primitives;
#[cfg(verus_only)]
#[path = "proofs/encoding_struct.rs"]
pub mod encoding_struct;
mod error;
#[cfg(verus_only)]
#[path = "proofs/fixed_map_fold.rs"]
pub mod fixed_map_fold;
mod flat_layout;
mod layout;
#[cfg(verus_only)]
mod layout_head;
mod leaves;
mod list_layout;
pub mod list_read;
mod map_layout;
pub mod map_read;
pub mod map_values;
mod moves;
pub mod point_read;
#[cfg(verus_only)]
#[path = "proofs/preservation.rs"]
mod preservation;
#[cfg(feature = "program-error")]
mod program_error;
pub mod raw;
mod search;
pub mod splice;
mod struct_layout;
mod utf8;
mod validation;
mod words;

pub use arithmetic::{checked_add, checked_delta, checked_mul, checked_u32};
pub use error::{Error, ErrorKind, Result};
pub use flat_layout::{certify, check_flat_table, RECORD_WORDS};
#[doc(hidden)]
pub use flat_layout::{certify_table, fixed_leaf_tag, FlatTable};
pub use layout::{check_layout, FixedField, KeyDomain, KeyLayout, Layout, Leaf, VariableField};
#[cfg(verus_only)]
pub(crate) use layout_head::{Field, Fields, LayoutHead};
#[doc(hidden)]
pub use leaves::{
    check_zero_padding, is_valid_f32_bytes, is_valid_f64_bytes, project_enum_payload,
};
pub use leaves::{partition_enum, partition_option, validate_fixed, EnumPartition};
pub use list_layout::{list_element, partition_list, ListPartition};
pub use map_layout::{map_value, partition_map, MapPartition};
pub use moves::move_bytes;
#[doc(hidden)]
pub use search::search_map_local;
#[cfg(kani)]
#[doc(hidden)]
pub use search::{__local_key_order, __strict_map_partition};
pub use search::{compare_keys, map_key, search_map, validate_map_keys, Search};
pub use struct_layout::{fixed_region, partition_struct, struct_variable_field, StructPartition};
pub use utf8::validate_utf8;
pub use validation::validate;
pub use words::{checked_span, read_u32, Span};

vstd::prelude::verus! {
/// Maximum number of descriptor nodes on a root-to-leaf path.
pub const MAX_DEPTH: usize = 16;
}
