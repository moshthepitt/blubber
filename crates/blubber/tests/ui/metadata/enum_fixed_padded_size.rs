#![no_std]
#![forbid(unsafe_code)]

#[derive(Clone, Copy, wire::Fixed)]
#[blubber(padded)]
#[repr(u8)]
pub enum State { Empty = 0, Bytes([u8; 128]) = 1 }
