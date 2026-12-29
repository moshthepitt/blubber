//! Independent reference model for Blubber host and differential tests.
//!
//! Shares zero codecs, validators, offsets, or byte-moving code with `blubber-core`
//! or `blubber`. Models the 16-byte account header and every Blubber schema type:
//! scalars, `Address`, `Str`, `Array`, `Newtype`, `Option`, `FixedOption`, unified
//! `List`, `Map`, `Set` (auto-specialising flat vs chunked `B = 32`), `Struct`, and
//! `Enum` (`Variable`, `EqualFixed`, `PaddedFixed`).
//!
//! ```
//! use blubber_model::{Schema, Value};
//!
//! let schema = Schema::List(Box::new(Schema::Str));
//! let bytes = schema.encode(&Value::List(vec![
//!     Value::Str("a".into()),
//!     Value::Str("".into()),
//! ]))?;
//! assert_eq!(schema.decode(&bytes)?, Value::List(vec![
//!     Value::Str("a".into()),
//!     Value::Str("".into()),
//! ]));
//! # Ok::<(), blubber_model::Error>(())
//! ```

#![forbid(unsafe_code)]

mod codec;
mod schema;

pub use codec::{
    Account, CANONICAL_F32_NAN_BITS, CANONICAL_F64_NAN_BITS, FLAG_CLOSED, FLAG_CPI_LOCK,
    HEADER_LEN, KNOWN_FLAGS_MASK, TOMBSTONE_DISCRIMINATOR, UNINIT_DISCRIMINATOR, WIRE_VERSION,
};
pub use schema::{EnumKind, EnumVariant, Error, IntWidth, Key, KeySchema, Schema, Value};
