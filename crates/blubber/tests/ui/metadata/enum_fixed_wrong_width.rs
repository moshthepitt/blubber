#![no_std]
#![forbid(unsafe_code)]

#[derive(Clone, Copy, wire::Fixed)]
#[repr(u8)]
pub enum State { First(u8) = 1, Second { value: u16 } = 2 }
