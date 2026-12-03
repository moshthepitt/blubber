#![no_std]
#![forbid(unsafe_code)]

#[wire::schema(account)]
#[repr(u8)]
pub enum State { Empty = 0 }
