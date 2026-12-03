#![no_std]
#![forbid(unsafe_code)]

#[derive(Clone, Copy, wire::Fixed)]
#[repr(u8)]
pub enum State { Text(wire::Str) = 0 }
