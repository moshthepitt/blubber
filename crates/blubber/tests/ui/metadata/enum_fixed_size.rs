#![no_std]
#![forbid(unsafe_code)]

#[derive(Clone, Copy, wire::Fixed)]
#[repr(u8)]
pub enum State { Payload([u8; 128]) = 0 }
