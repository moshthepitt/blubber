#![no_std]
#![forbid(unsafe_code)]
#![deny(warnings, missing_docs)]
//! Map keys exclude `f64`.
#[wire::schema]
pub struct BadKey64 {
    pub values: wire::Map<f64, u8>,
}

use foreign as _;
