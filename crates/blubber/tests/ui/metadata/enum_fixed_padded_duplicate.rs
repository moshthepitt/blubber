#![no_std]
#![forbid(unsafe_code)]

#[derive(Clone, Copy, wire::Fixed)]
#[blubber(padded)]
#[blubber(padded)]
#[repr(u8)]
pub enum State { First = 1, Second(u16) = 2 }
