#![no_std]
#![forbid(unsafe_code)]

#[wire::schema]
#[repr(u8)]
pub enum State {
    Always = 0,
    #[cfg(any())]
    Conditional = 1,
}
