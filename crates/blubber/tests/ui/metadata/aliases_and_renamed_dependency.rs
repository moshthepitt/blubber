#![no_std]
#![forbid(unsafe_code)]
#![deny(warnings, missing_docs)]
//! Reader consumer.

use wire::AccountSchema;

/// A fixed field type alias.
pub type Count = ::core::primitive::u64;
/// A variable field type alias.
pub type Text = wire::Str;

#[wire::schema(account)]
pub struct State {
    pub text: Text,
    #[blubber(accessor = "renamed")]
    pub counter: Count,
    pub key: wire::Address,
}

/// Typed reads and checked sizing need no SDK feature or allocation.
pub fn check(bytes: &[::core::primitive::u8]) -> wire::Result<::core::primitive::usize> {
    let reader = State::load(bytes)?;
    let _: &str = reader.try_text()?;
    let _: Count = reader.try_renamed()?;
    let _: wire::Address = reader.try_key()?;
    <State as AccountSchema>::space(17)
}
