#![no_std]
#![forbid(unsafe_code)]
#![deny(warnings, missing_docs)]
//! Map keys exclude `f32`.
#[wire::schema]
pub struct BadKey32 {
    pub values: wire::Map<f32, u8>,
}

use foreign as _;
