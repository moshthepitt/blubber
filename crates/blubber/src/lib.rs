//! Blubber stores growable lists, strings and maps inside Solana account bytes (`&mut [u8]`)
//! and edits them in place through a Verus-checked byte splicer.
//!
//! ## Try it on any `&mut [u8]` slice (host, Anchor or Pinocchio)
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
//! Scores::edit(&mut bytes, |s| s.values().push(5))?;
//! let view = Scores::read(&bytes)?;
//! assert_eq!(view.values()?.get(2)?, Some(5));
//! # Ok(())
//! # }
//! # #[cfg(not(feature = "derive"))]
//! # fn main() {}
//! ```

#![cfg_attr(not(any(test, blubber_progress_guards)), no_std)]
#![forbid(unsafe_code)]

extern crate self as blubber;

#[cfg(feature = "alloc")]
extern crate alloc;

#[doc(hidden)]
pub mod __private;
mod account;
mod codecs;
/// Canonical wire contracts and compile-time schema identity.
pub mod identity;
/// Compile-time structural metadata (`const META`) for off-chain schema export (stripped on Solana SBF).
#[cfg(not(target_os = "solana"))]
pub mod meta;
#[cfg(feature = "alloc")]
mod owned;
#[cfg(feature = "pinocchio")]
pub mod pinocchio;
pub mod prelude;
mod product;
mod readers;
mod schema;
mod schema_table;
/// Split-borrow `&mut [u8]` account session backed by `blubber_core::splice`.
pub mod session;
mod view;

pub use account::AccountSchema;
pub use blubber_core::{Error, ErrorKind, Result};
pub use codecs::{Fixed, FixedOption, MapKey};
pub use readers::{
    BatchedListIter, BatchedMapIter, ListIter, ListRef, MapIter, MapKeys, MapRef, MapValues,
};
#[cfg(feature = "alloc")]
pub use schema::OwnedSchema;
pub use schema::{Kind, List, Map, RootSchema, Schema, Str};
pub use session::{
    Account, AccountBuf, AccountViewBuf, FixedCell, SliceFixedListMut, SliceFixedMapMut,
    VarListMut, VarMapMut, VarOptionMut, VarStrMut, VarValueMut,
};
/// A 32-byte Solana account address, usable as a scalar or a map key.
pub use solana_address::Address;
pub use view::View;

/// The SDK used by the account runtime adapter, including the entrypoint macros.
#[cfg(feature = "pinocchio")]
pub use ::pinocchio as pinocchio_sdk;

#[cfg(feature = "derive")]
pub use blubber_derive::{account, record, schema, Fixed};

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
