use blubber::prelude::*;

/// Domain-separated member identifier.
#[blubber::newtype]
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub struct MemberId(pub u16);

/// Native limits encoded without Rust padding.
#[blubber::record(fixed)]
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Limits {
    /// Whether edits are enabled.
    pub enabled: bool,
    /// Application item limit.
    pub limit: u16,
}

/// Named record with numeric tags.
#[blubber::record]
pub struct Record {
    /// UTF-8 record name.
    pub name: Str,
    /// Numeric record tags.
    pub tags: FlatList<u32>,
}

/// Variable lifecycle status exercising typed `EnumMut`.
#[blubber::record]
#[repr(u8)]
pub enum Status {
    /// Idle status with no payload.
    Idle = 0,
    /// Active status with score and memo.
    Active {
        /// Current score.
        score: u64,
        /// Status note.
        memo: Str,
    } = 1,
}

/// Comprehensive Wire Format v2 tour account exercising all collection families and types.
#[blubber::account]
pub struct MyAccount {
    /// Authority allowed to run mutations, CPI locks, and close.
    pub authority: Address,
    /// Example counter.
    pub counter: u64,
    /// Copied native limits.
    pub limits: Limits,
    /// Fixed-width optional code.
    pub opt_code: FixedOption<u32>,
    /// Compact flat list of variable records.
    pub records: FlatList<Record>,
    /// Blocked chunked list of UTF-8 log entries.
    pub log: ChunkedList<Str, 4>,
    /// Compact sorted flat map of balances.
    pub balances: FlatMap<Address, u64>,
    /// Slotted-page B+Tree map with `Str` keys.
    pub labels: PagedMap<Str, Str, 256>,
    /// Compact sorted flat set of newtype member IDs.
    pub members: FlatSet<MemberId>,
    /// Slotted-page B+Tree set of `Str` tags.
    pub tags: PagedSet<Str, 256>,
    /// Uncounted UTF-8 note.
    pub note: Str,
    /// Optional UTF-8 memo.
    pub memo: Option<Str>,
    /// Variable tagged enum status.
    pub status: Status,
}

/// Borrows static inputs and copies the account's stored `authority`.
pub fn seed(authority: Address) -> MyAccountInit<'static> {
    const RECORDS: &[RecordInit<'static>] = &[
        RecordInit {
            name: "one",
            tags: &[1],
        },
        RecordInit {
            name: "two",
            tags: &[2, 3],
        },
    ];
    MyAccountInit {
        authority,
        counter: 0,
        limits: Limits {
            enabled: true,
            limit: 100,
        },
        opt_code: FixedOption::none(),
        records: RECORDS,
        log: &["boot"],
        balances: &[],
        labels: &[("k1", "first")],
        members: &[MemberId(1)],
        tags: &["alpha"],
        note: "ready",
        memo: None,
        status: StatusInit::Idle,
    }
}
