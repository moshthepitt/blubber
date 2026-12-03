#![no_std]
#![forbid(unsafe_code)]

#[derive(wire::Fixed)]
#[repr(u8)]
pub enum State { Empty = 0 }
