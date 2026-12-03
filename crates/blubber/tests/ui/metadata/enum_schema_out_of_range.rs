#![no_std]
#![forbid(unsafe_code)]

#[wire::schema]
#[repr(u8)]
pub enum State { Empty = 256 }
