//! Account declarations shared by the v0.6 SBF CU fixture and host acceptance checks.
use blubber::prelude::*;

/// Fixed scalar fixture.
#[blubber::account]
pub struct Number {
    /// Scalar edited in place.
    pub value: u64,
}
/// Raw UTF-8 fixture.
#[blubber::account]
pub struct Text {
    /// Parent-delimited string.
    pub value: Str,
}
/// Fixed-stride list fixture.
#[blubber::account]
pub struct Numbers {
    /// Counted fixed-stride values.
    pub value: FlatList<u64>,
}
/// Public-key flat map fixture.
#[blubber::account]
pub struct PublicKeyMap {
    /// Sorted fixed-value entries.
    pub value: FlatMap<Address, u64>,
}
/// Indexed-value flat map fixture.
#[blubber::account]
pub struct KeyWords {
    /// Raw public keys and indexed UTF-8 values.
    pub value: FlatMap<Address, Str>,
}
/// Fixed-prefix + large collection fixture (models O(1) prefix auth on N=1000 accounts).
#[blubber::account]
pub struct PrefixedList {
    /// Leading fixed authority.
    pub authority: Address,
    /// Leading fixed counter.
    pub counter: u64,
    /// Large trailing collection.
    pub values: FlatList<u64>,
}
/// Bounded-PDA shard account (256 entries per PDA).
#[blubber::account]
pub struct PdaShard {
    /// Shard index.
    pub shard_id: u32,
    /// Active entries inside this bounded shard.
    pub entries: FlatMap<Address, u64>,
}
