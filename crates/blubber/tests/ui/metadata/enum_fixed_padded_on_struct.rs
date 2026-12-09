#![no_std]
#![forbid(unsafe_code)]

#[derive(Clone, Copy, wire::Fixed)]
#[blubber(padded)]
pub struct State { value: u16 }
