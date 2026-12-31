//! Convenient imports for defining and editing Blubber accounts and records.

pub use crate::{
    Account, Address, CpiLock, Error, ErrorKind, Fixed, FixedKey, FixedOption, Key, List, Map,
    Result, Schema, Set, Str, Var, WireAddress,
};

#[cfg(feature = "derive")]
pub use crate::{account, newtype, record};
