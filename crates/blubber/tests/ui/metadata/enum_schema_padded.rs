#![no_std]
#![forbid(unsafe_code)]

#[wire::schema]
#[blubber(padded)]
#[repr(u8)]
pub enum State { First = 1, Second(u16) = 2 }
