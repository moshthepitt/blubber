#![no_std]
#![forbid(unsafe_code)]

#[derive(Clone, Copy, wire::Fixed)]
#[blubber(padded)]
#[repr(u8)]
pub enum State { First(u16) = 1, Second { value: u16 } = 2 }
