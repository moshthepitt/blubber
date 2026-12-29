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
    pub tags: List<u32>,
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

/// Tour account exercising every Blubber collection family and field type.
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
    /// Chunked list of variable records.
    pub records: List<Record>,
    /// Chunked list of UTF-8 log entries.
    pub log: List<Str>,
    /// Compact sorted flat map of balances.
    pub balances: Map<Address, u64>,
    /// Chunked sorted map with `Str` keys and `Str` values.
    pub labels: Map<Str, Str>,
    /// Compact sorted flat set of newtype member IDs.
    pub members: Set<MemberId>,
    /// Chunked sorted set of `Str` tags.
    pub tags: Set<Str>,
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
