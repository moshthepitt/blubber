//! Common imports for Blubber accounts, records, collections, and error handling.
//!
//! ```
//! use blubber::prelude::*;
//! ```

#[cfg(feature = "pinocchio")]
pub use crate::pinocchio::{Grow, Payer};
#[cfg(feature = "derive")]
pub use crate::{account, record, schema, Fixed};
pub use crate::{
    Account, Address, Error, ErrorKind, FixedOption, List, Map, MapKey, Result, Schema, Str,
};
