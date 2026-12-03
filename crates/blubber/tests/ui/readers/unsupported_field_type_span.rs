#![no_std]
#![forbid(unsafe_code)]
#![deny(warnings, missing_docs)]
//! Reader consumer.
#[wire::schema]
pub struct Unsupported {
    pub value: usize,
}

use foreign as _;
