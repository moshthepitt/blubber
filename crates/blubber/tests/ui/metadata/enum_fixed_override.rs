#![no_std]
#![forbid(unsafe_code)]

#[derive(Clone, Copy, wire::Fixed)]
#[repr(u8)]
pub enum State {
    #[blubber(accessor = "other")]
    Empty = 0,
}
