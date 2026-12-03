#![no_std]
#![forbid(unsafe_code)]

const TAG: u8 = 1;
#[wire::schema]
#[repr(u8)]
pub enum State { Empty = TAG }
