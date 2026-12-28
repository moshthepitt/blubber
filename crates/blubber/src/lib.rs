//! Blubber stores growable lists, strings, maps, and sets inside Solana account bytes
//! (`&mut [u8]`) and edits them in place through a Verus-verified byte engine.
//!
//! ## Try it on any `&mut [u8]` slice (host, Anchor, or Pinocchio)
//!
//! ```
//! # #[cfg(feature = "derive")]
//! # fn main() -> blubber::Result<()> {
//! use blubber::prelude::*;
//!
//! #[blubber::account]
//! pub struct Scores {
//!     pub values: List<u64>,
//! }
//!
//! let mut bytes = [0u8; 128];
//! let _used = Scores::init(&mut bytes, ScoresInit { values: &[3, 4] })?;
//! Scores::edit(&mut bytes, |mut s| s.values().push(5))?;
//! let view = Scores::open(&bytes)?;
//! assert_eq!(view.values()?.get(2)?, Some(5));
//! # Ok(())
//! # }
//! # #[cfg(not(feature = "derive"))]
//! # fn main() {}
//! ```

#![no_std]
#![forbid(unsafe_code)]

extern crate self as blubber;

#[cfg(feature = "alloc")]
extern crate alloc;

pub mod codecs;
pub mod collections;
#[cfg(all(feature = "alloc", not(target_os = "solana")))]
pub mod export;
#[cfg(feature = "pinocchio")]
pub mod guard;
pub mod handles;
pub mod identity;
#[cfg(feature = "pinocchio")]
pub mod pinocchio;
pub mod prelude;
pub mod schema;
pub mod transform;

/// The Pinocchio SDK used by the on-chain account runtime adapter.
#[cfg(feature = "pinocchio")]
pub use ::pinocchio as pinocchio_sdk;
pub use blubber_core::{Error, ErrorKind, Result, MAX_DEPTH};
#[cfg(feature = "derive")]
pub use blubber_derive::{account, newtype, record};
pub use codecs::{
    __private, Combine, CombinedMode, Constrained, Fixed, FixedBuf, FixedKey, FixedOption,
    FixedOut, Key, MapKey, Pod, PodFixed, ReadMode, CANONICAL_F32_NAN_BITS, CANONICAL_F64_NAN_BITS,
};
#[cfg(all(feature = "alloc", not(target_os = "solana")))]
pub use export::{export_schema_json, format_hex, namespace_to_pascal_ident, SCHEMA_IR_VERSION};
#[cfg(not(target_os = "solana"))]
pub use identity::AccountExport;
pub use identity::{
    account_discriminator, assert_valid_discriminator, EnumRule, EnumVariantDesc, ListRule,
    MapRule, OptionRule, StructFieldDesc, WireDescriptor, IDENTITY_DOMAIN, WIRE_VERSION,
};
pub use schema::{
    Account, ChunkedList, FixedMut, FlatList, FlatMap, FlatSet, Kind, List, Map, OptionMut,
    PagedMap, PagedSet, Schema, Set, Str, StrMut,
};
/// A 32-byte Solana account address, usable as a fixed scalar or map key.
pub use solana_address::Address;

/// Example expansion of `#[blubber::account]` for docs.rs.
#[cfg(all(doc, docsrs, feature = "derive"))]
pub mod example_generated {
    use crate::prelude::*;

    /// An append-only queue of numbers.
    #[crate::account]
    pub struct Queue {
        /// Signer allowed to append.
        pub authority: Address,
        /// Values in insertion order.
        pub values: List<u64>,
    }
}
