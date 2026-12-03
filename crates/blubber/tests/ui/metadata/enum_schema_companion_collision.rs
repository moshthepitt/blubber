#![no_std]
#![forbid(unsafe_code)]

#[wire::schema]
#[repr(u8)]
pub enum State {
    #[blubber(accessor = "fields")]
    Variant { field: u8, other: u8 } = 0,
}
