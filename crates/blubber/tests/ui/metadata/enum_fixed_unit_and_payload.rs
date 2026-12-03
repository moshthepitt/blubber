#![no_std]
#![forbid(unsafe_code)]

#[derive(Clone, Copy, wire::Fixed)]
#[repr(u8)]
pub enum State { Empty = 1, Value(u8) = 2 }
