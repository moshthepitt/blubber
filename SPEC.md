# Specification

This document defines Format 1, the wire contract for Blubber accounts, along with the typed API contracts and runtime adapter behaviour. Read this if you are reviewing a guarantee or writing an independent codec or decoder. If you are choosing a load policy for an application, start with [`docs/trust-model.md#choose-a-load`](docs/trust-model.md#choose-a-load).

## Use this specification

A schema describes the fields and how to encode them: the account root describes the whole account payload, and a nested schema describes an item or field. The account envelope contains identity and used length, while a codec reads and writes a type's encoding. A stable schema namespace and a semantic epoch contribute to the default identity, and the discriminator stores the chosen identity in the account bytes.

Source-level declarations such as `Schema`, `AccountSchema`, `MapKey` and `WriteStorage` are documented in rustdoc (`cargo doc --no-deps --workspace --all-features`). For the methods generated for a specific account struct, read the macro documentation in [`crates/blubber-derive/src/lib.rs`](crates/blubber-derive/src/lib.rs) and its `Queue` example. Keep the tour markers in this file intact: [`crates/blubber/tests/it/tour.rs`](crates/blubber/tests/it/tour.rs) checks that the marked tour matches its compiled source, and the test fails if they drift.

## Find a contract

| Topic | Contract sections |
| --- | --- |
| Built-in scalar and collection encodings, `MapKey` ordering, and schema depth budgets | [`#wire-formats`](#wire-formats), [`#schemas-and-generated-types`](#schemas-and-generated-types) |
| Canonical layout descriptors, semantic epochs, and account discriminators | [`#layout-bound-identity`](#layout-bound-identity) |
| Checked scan rules, lazy load preconditions, and writer history | [`#loads-and-writer-history`](#loads-and-writer-history) |
| In-place borrowed edits, byte movement, and outside-byte preservation | [`#typed-edits-and-atomicity`](#typed-edits-and-atomicity), [`#physical-splice-and-publication`](#physical-splice-and-publication) |
| Raw byte gateways and custom codec obligations | [`#strict-raw-gateways`](#strict-raw-gateways) |
| Error kinds, byte offsets, poisoning, and rollback expectations | [`#errors-and-offsets`](#errors-and-offsets) |
| Runtime headroom, `WriteStorage` limits, commit, and rent settlement | [`#runtime-headroom-and-settlement`](#runtime-headroom-and-settlement) |

## Find supporting evidence

This file defines the contract. [`ASSURANCE.md#find-a-claim`](ASSURANCE.md#find-a-claim) records the scope of the Verus proofs and test suites. The final section of this specification records their premises.

## Crates and ownership

`blubber-core` is an allocation-free `no_std` kernel. The same annotated executable
bodies compile through Verus erasure and ordinary Rust, including SBF. `blubber`
provides typed views, edits, storage and generated-code support; `blubber-derive` emits
local schema types and fixed codecs. The independent `blubber-model` is unpublished and
test-only.

The `derive` feature is enabled by default. `alloc` adds owned mirrors and Vec
storage. `pinocchio` provides the account runtime adapter and re-exports its
SDK as `pinocchio_sdk`. Together, `alloc` and `pinocchio` support on-demand growth.

Every local crate and generated implementation forbids unsafe code. Views use safe
immutable borrows; editors own an exclusive root capability. Holding a child prevents
overlapping parent reads or writes. Wire fixups never depend on projection destructors.
There is no hidden heap fallback.

## Compiled API contract

The demo schema, edit exercise and instruction dispatcher below compile as the
public API acceptance fixture. Host tests compare the schema and exercise with
the demo and lifecycle program copies, and compare all three files with these
examples. The comparison ignores documentation and indentation while preserving
literal contents and executable statements.

The dispatcher creates and initialises on opcode 0, reads under a shared guard
on opcode 1, and authorises and commits the edit exercise on opcode 2.
Application authorisation remains in the program. The complete instruction
includes account opening, validation and completion; separate operation and
runtime costs never replace that whole-instruction measurement.

`programs/blubber-demo/src/state.rs`:

```rust
use blubber::{Address, List, Map, Str};

/// Native limits encoded without Rust padding.
#[derive(Clone, Copy, Debug, PartialEq, Eq, blubber::Fixed)]
pub struct Limits {
    /// Whether edits are enabled.
    pub enabled: bool,
    /// Application item limit.
    pub limit: u16,
}

/// Named record with numeric tags.
#[blubber::schema]
pub struct Record {
    /// UTF-8 record name.
    pub name: Str,
    /// Numeric record tags.
    pub tags: List<u32>,
}

/// The complete format-1 tour account.
#[blubber::schema(account)]
pub struct MyAccount {
    /// Authority allowed to run the exercise.
    pub authority: Address,
    /// Example counter.
    pub counter: u64,
    /// Variable-size records.
    pub records: List<Record>,
    /// Balances ordered by public key.
    pub balances: Map<Address, u64>,
    /// Labels ordered by numeric key.
    pub labels: Map<u16, Str>,
    /// Uncounted UTF-8 note.
    pub note: Str,
    /// Counted binary attachment.
    pub attachment: List<u8>,
    /// Optional UTF-8 memo.
    pub memo: Option<Str>,
    /// Copied native limits.
    pub limits: Limits,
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
        records: RECORDS,
        balances: &[],
        labels: &[(1, "first")],
        note: "ready",
        attachment: &[],
        memo: None,
        limits: Limits {
            enabled: true,
            limit: 100,
        },
    }
}
```

`programs/blubber-demo/src/exercise.rs`:

```rust
use crate::state::{Limits, MyAccountMut, RecordInit};
use blubber::{Address, ErrorKind, Result};

/// Runs the complete read/edit tour after checking the stored authority.
///
/// Expects an account initialized from [`crate::state::seed`].
pub fn exercise(acct: &mut MyAccountMut<'_>, actor: Address) -> Result<()> {
    if acct.authority() != actor {
        return Err(ErrorKind::Unauthorized.into());
    }

    let note: &str = acct.note();
    let first = acct.records().get(0).unwrap();
    let name: &str = first.name();
    assert_eq!(note, "ready");
    assert_eq!(name, "one");
    for record in acct.records() {
        for tag in record.tags() {
            assert!(tag > 0);
        }
    }
    for (key, amount) in acct.balances() {
        let _: (Address, u64) = (key, amount);
    }
    // Last uses of the borrowed reads precede the first edit.

    acct.counter_mut().set(1)?;
    acct.limits_mut().set(Limits {
        enabled: true,
        limit: 200,
    })?;
    // docs:start nested-string-edit
    acct.records_mut().at_mut(1)?.name_mut().set("longer")?;
    // docs:end nested-string-edit
    acct.records_mut()
        .at_mut(1)?
        .tags_mut()
        .extend_from_slice(&[4, 5])?;
    acct.records_mut().extend_from_slice(&[RecordInit {
        name: "third",
        tags: &[5],
    }])?;
    acct.records_mut().insert(
        0,
        RecordInit {
            name: "front",
            tags: &[],
        },
    )?;
    acct.records_mut().set(
        0,
        RecordInit {
            name: "replaced",
            tags: &[6],
        },
    )?;
    acct.records_mut().remove(0)?;
    let _: Option<()> = acct.records_mut().pop()?;

    let mut record = acct.records_mut().at_mut(1)?;
    record.name_mut().push_str(" still here")?;
    let mut tags = record.tags_mut();
    tags.insert_from_slice(0, &[99])?;
    tags.reborrow().at_mut(0)?.set(98)?;
    assert_eq!(tags.remove(0)?, 98);
    tags.set(0, 7)?;
    tags.truncate(1)?;
    tags.clear()?;

    let old: Option<u64> = acct.balances_mut().insert(actor, 10)?;
    assert_eq!(old, None);
    assert_eq!(acct.balances().get(&actor), Some(10));
    acct.balances_mut()
        .into_entry(actor)?
        .or_insert(0)?
        .set(12)?;
    acct.balances_mut().at_mut(&actor)?.set(13)?;
    acct.balances_mut().try_for_each_mut(|_key, value| {
        let next = value
            .get()
            .checked_add(1)
            .ok_or(ErrorKind::ArithmeticOverflow)?;
        value.set(next)
    })?;
    assert_eq!(acct.balances_mut().remove(&actor)?, Some(14));
    acct.balances_mut().clear()?;

    assert_eq!(acct.labels_mut().insert(2, "two")?, None);
    assert_eq!(acct.labels_mut().insert(2, "second")?, Some(()));
    acct.labels_mut()
        .into_entry(3)?
        .or_insert("three")?
        .set("THREE")?;
    acct.labels_mut().at_mut(&2)?.push_str(" label")?;
    assert_eq!(acct.labels_mut().remove(&2)?, Some(()));
    acct.labels_mut().clear()?;

    let mut cursor = acct.records_mut().cursor_mut()?;
    while let Some(mut record) = cursor.next()? {
        record.name_mut().set("grown during iteration")?;
        record.tags_mut().push(8)?;
    }
    acct.records_mut()
        .try_for_each_mut(|record| record.name_mut().set("visited"))?;

    acct.note_mut().set("finished")?;
    acct.note_mut().truncate(3)?; // Byte count; must be a UTF-8 boundary.
    acct.note_mut().clear()?;
    acct.note_mut().push_str("done")?;
    acct.attachment_mut().extend_from_slice(&[0xaa])?;
    acct.attachment_mut().insert(0, 0xbb)?;
    acct.attachment_mut().set(0, 0xcc)?;
    assert_eq!(acct.attachment_mut().remove(0)?, 0xcc);
    assert_eq!(acct.attachment_mut().pop()?, Some(0xaa));
    acct.attachment_mut().truncate(0)?;
    acct.attachment_mut().clear()?;
    acct.memo_mut().set(Some("remember"))?;
    acct.memo_mut().some_mut()?.set("remember this")?;
    acct.memo_mut().set(None)?;
    assert_eq!(acct.memo(), None);

    acct.reserve(64)?; // Request at least used_len + 64 retained physical bytes.
    let _trimmed: bool = acct.shrink_to_fit()?; // Pinocchio trims at commit.
    acct.note_mut().set("grew after physical shrink")?;
    acct.records_mut().truncate(1)?;
    acct.records_mut().clear()?;
    acct.validate()?;
    Ok(())
}
```

`programs/blubber-demo/src/lib.rs`:

```rust
//! Acceptance program for the Blubber account API.

#![cfg_attr(target_os = "solana", no_std)]
#![forbid(unsafe_code)]

/// The account API acceptance exercise.
pub mod exercise;
/// Shared tour schema and borrowed initialization input.
pub mod state;

use blubber::pinocchio::{EditOptions, Funding, Headroom};
use blubber::pinocchio_sdk::{error::ProgramError, AccountView, Address, ProgramResult};
use state::{seed, MyAccount};

#[cfg(target_os = "solana")]
blubber::pinocchio_sdk::program_entrypoint!(process_instruction, 3);
#[cfg(target_os = "solana")]
blubber::pinocchio_sdk::no_allocator!();
#[cfg(target_os = "solana")]
blubber::pinocchio_sdk::nostd_panic_handler!();

/// Dispatches creation (0), read-only validation (1), or the edit tour (2).
///
/// Supply state, payer and System Program in that order. Creation requires
/// signatures from state and payer; editing requires the stored authority's
/// signature. The read-only instruction needs no signer or writable account.
pub fn process_instruction(
    program_id: &Address,
    accounts: &mut [AccountView],
    instruction_data: &[u8],
) -> ProgramResult {
    let [opcode] = instruction_data else {
        return Err(ProgramError::InvalidInstructionData);
    };
    let [state, payer, system_program] = accounts else {
        return Err(ProgramError::NotEnoughAccountKeys);
    };
    if *opcode == 1 {
        return MyAccount::with_read_checked(state, program_id, |acct| {
            let _: &str = acct.note();
            let _: Option<u64> = acct.balances().get(&acct.authority());
            Ok(())
        })
        .map_err(Into::into);
    }
    if !payer.is_signer() {
        return Err(ProgramError::MissingRequiredSignature);
    }
    let actor = *payer.address();
    match *opcode {
        0 => {
            let _receipt =
                MyAccount::create(state, payer, system_program, program_id, seed(actor))?;
        }
        2 => {
            let (_, _receipt) = MyAccount::with_edit_options(
                state,
                program_id,
                // The tour grows nested lists, maps and strings in one session.
                EditOptions::new(Funding::TopUp {
                    payer,
                    system_program,
                })
                .with_headroom(Headroom::Max),
                |acct| exercise::exercise(acct, actor),
            )?;
        }
        _ => return Err(ProgramError::InvalidInstructionData),
    }
    Ok(())
}
```

The enum acceptance fixture compiles the declarations, reads and edits below. It uses the same declarations for lazy and checked reads. Matching `Queued` does not read its note or list. The map edit uses the same borrowed selector as the direct field edit.

```rust
use blubber::{Address, List, Map, Str};

#[blubber::schema]
#[repr(u8)]
pub enum OrderState {
    Open = 0,
    Filled(u64) = 1,
    Queued {
        owner: Address,
        note: Str,
        bids: List<u64>,
    } = 2,
}

#[blubber::schema(account)]
pub struct OrderBook {
    pub authority: Address,
    pub primary: OrderState,
    pub orders: Map<u64, OrderState>,
}

pub fn seed(authority: Address) -> OrderBookInit<'static> {
    const ORDERS: &[(u64, OrderStateInit<'static>)] =
        &[(1, OrderStateInit::Filled(250))];
    OrderBookInit {
        authority,
        primary: OrderStateInit::Queued {
            owner: authority,
            note: "resting",
            bids: &[100, 105],
        },
        orders: ORDERS,
    }
}

pub fn owner(book: OrderBookRef<'_>) -> blubber::Result<Option<Address>> {
    match book.try_primary()? {
        OrderStateRef::Open | OrderStateRef::Filled(_) => Ok(None),
        OrderStateRef::Queued(q) => Ok(Some(q.try_owner()?)),
    }
}

pub fn edit(book: &mut OrderBookMut<'_>, actor: Address) -> blubber::Result<()> {
    let mut state = book.primary_mut();
    if !state.is_open()? {
        match state.variant_mut()? {
            OrderStateVariantMut::Open => {}
            OrderStateVariantMut::Filled(mut amount) => amount.set(500)?,
            OrderStateVariantMut::Queued(mut q) => q.bids_mut().push(120)?,
        }
    }
    state.set(OrderStateInit::Open)?;

    let mut orders = book.orders_mut();
    let mut state = orders.entry(2)?.or_insert(OrderStateInit::Queued {
        owner: actor,
        note: "new",
        bids: &[],
    })?;
    let mut queued = state.queued_mut()?;
    queued.bids_mut().push(200)?;
    queued.note_mut().push_str(" order")?;
    Ok(())
}
```

The edit fixture expects entry `2` to be vacant. Application authorisation remains with the program.

## Wire formats

### Conventions and scalar encodings

Offsets and counts are unsigned 32-bit integers. Every word is little-endian except a
map key's order-preserving encoding. Every region is byte-aligned, with no padding.
Arithmetic uses checked `usize` and checked conversion to `u32`; production host and SBF
targets are 64-bit. The portable layout never uses native `usize`, Rust padding,
pointers, or host alignment.

`S(T)` is a fixed encoded width when `T::KIND == Kind::Fixed`; otherwise `T` consumes an
exact parent-delimited region. `P` is the start of a region's payload, `s` its payload
length, and all ends are relative to `P`. A parent supplies an exact end even for the
last child. Empty strings are zero bytes. Equal adjacent boundaries are valid.

| Type | Bytes and validity |
|---|---|
| `u8/u16/u32/u64/u128` | 1/2/4/8/16 bytes, unsigned LE |
| `i8/i16/i32/i64/i128` | 1/2/4/8/16 bytes, two's-complement LE |
| `bool` | One byte, exactly `00` or `01` |
| `Address` | Exactly 32 raw bytes |
| `[u8; N]` | Exactly N raw bytes; N > 0 for fixed/container use |
| Derived `Fixed` struct | Concatenated fixed field encodings in declaration order; bool checks recurse |
| `Str` | Raw UTF-8 bytes, no length word or terminator; entire exact region is the string |
| `List<u8>` | Counted bytes, including the four-byte count word |
| `Option<T>` | Always variable-kind: `00` alone for None; `01` followed by exact T encoding for Some |
| `FixedOption<T>` | Fixed-kind (`T: Fixed`), width `1 + S(T)`: `00` followed by `S(T)` zero bytes for None; `01` followed by exact T encoding for Some |
| `f32` | Four bytes, IEEE 754 binary32 bits in little-endian order; a NaN must be `0x7fc00000` |
| `f64` | Eight bytes, IEEE 754 binary64 bits in little-endian order; a NaN must be `0x7ff8000000000000` |
| Derived enum | One explicit tag byte followed by the exact active payload, if any (plus trailing zero padding for `#[blubber(padded)]` fixed enums) |

`Option<T>` reserves no inactive payload. None with trailing bytes and tags above 1 are
invalid. `Option<Str>::Some("")` is `01`, distinct from None. `FixedOption<T>` requires
every inactive padding byte after tag `00` to be `0x00`; any nonzero padding byte returns
`InvalidPadding` at the first offending byte.

The only admitted NaN at either float width is the positive quiet NaN with only the quiet
bit set in the fraction. Every other NaN bit pattern is invalid, including a negative quiet
NaN and every signaling NaN. All non-NaN patterns are valid, including both zeros,
subnormals and both infinities. Encoders canonicalise every native NaN to the specified bit
pattern and preserve the bits of every other input. This rule applies to borrowed, owned
and fixed encoding. A decoder does not repair non-canonical wire bytes.

Native references, empty fixed structs, and zero-width fixed container elements are not
supported in format 1. Arbitrary positive N is supported for arrays; large by-value arrays
and fixed structs remain subject to the SBF frame limit.

### Structs

Partition fields by their descriptor kind. Pack every fixed field first, in its original
declaration order. If there are `m` variable fields, append `max(m-1, 0)` ends, then
concatenate those variable fields in their original declaration order. No count is
stored for schema-known fields.

```text
fixed_prefix = concat(encoding of fixed fields)
P = region_start + len(fixed_prefix) + 4*max(m-1, 0)
start(j) = 0                         if j == 0
           end[j-1]                 otherwise
end(j)   = stored_end[j]            if j+1 < m
           region_end - P           otherwise
```

Stored ends must be nondecreasing and at most `region_end-P`. For `m=0`, the region must
equal the fixed prefix exactly. For `m=1`, there is no directory. Each fixed field and
each variable child must validate in its own exact region. Moving fields into the fixed
prefix is a wire rule, independent of declaration adjacency.

`Record` has no fixed prefix, one four-byte end for `name`, then name bytes and `tags`.
`Record { name: "A", tags: [7, 9] }` is:

```text
01 00 00 00 | 41 | 02 00 00 00 07 00 00 00 09 00 00 00
name end=1  | A  | tags count=2, elements 7 and 9 LE
```

### Enums

An enum is `[tag:u8][active payload]`. A tag identifies exactly one declared variant.
There is no length word, padding, inactive payload, or reservation for the largest
variant. The parent supplies the exact end.

| Variant shape | Active payload |
| --- | --- |
| Unit | No bytes; the exact region is one byte |
| One-field tuple or one-field named | The field's exact encoding, with no intervening struct |
| Two or more named fields | A payload struct using the fixed prefix, variable directory and payload rules above |

A payload variant can encode an empty child. A one-field `Str` variant with an empty
string has only a tag byte, but denotes a payload, not a unit variant.

A `#[blubber::schema]` enum is variable-kind, even if every variant has the same encoded
length. A `#[derive(blubber::Fixed)]` enum is fixed-kind. By default its variants are
either all unit (width one) or all have fixed-kind payloads of the same positive width `w`
(enum width `1 + w`), with no padding. Adding opt-in `#[blubber(padded)]` allows unequal
fixed-kind variant widths (including unit variants alongside fixed payloads): every
variant is encoded as `[tag:u8][active payload:w_i][0x00 * (max_w - w_i)]` with total
fixed width `1 + max_w`. Redundant `#[blubber(padded)]` on an already equal-width enum is
rejected at compile time to preserve a strict one-to-one mapping between wire rules and
canonical descriptors. Nonzero trailing padding bytes return `InvalidPadding` at the first
nonzero byte. Fixed and variable kinds determine placement in struct prefixes and the
stride or directory rules for lists and maps.

### Lists

| Kind | Exact bytes | Exact region length |
|---|---|---|
| Fixed T | `[n:u32][T encoding] * n` | `4 + n*S(T)` |
| Variable T, n=0 | `00 00 00 00` | 4 |
| Variable T, n>0 | `[n:u32][end:u32] * (n-1)[payload]` | `4 + 4*(n-1) + s` |

For variable T, use the struct start/end equations with `m=n`. The first start and last
end are implicit. Counts 0, 1, and 2 therefore have 0, 0, and 1 stored ends. A count-
zero list with any payload is invalid. There is no local capacity or payload-length
header. Increasing a directory by four bytes moves its payload even on append; this is a
deliberate cost of compact indexing.

`List<Str>` containing `["ab", "", "xyz"]` is:

```text
03 00 00 00 | 02 00 00 00 02 00 00 00 | 61 62 78 79 7a
count=3     | ends 2,2                 | a  b  x  y  z
```

### Maps

Keys have a fixed positive width W and unique canonical encodings. The kernel compares
exactly W encoded bytes lexicographically using one comparator. The typed `MapKey`
relation must reflect the Rust key's total order.

| Key | Map encoding |
|---|---|
| Unsigned integer | Big-endian, fixed width |
| Signed integer | Reinterpret two's-complement bits as unsigned, XOR its most significant sign bit, then big-endian |
| `bool` | `00` or `01` |
| `Address`, `[u8; N]` | Raw bytes, lexicographic order |

For example, i16 values -32768, -1, 0, 32767 encode as `00 00`, `7f ff`, `80 00`, `ff
ff`. Ordinary scalar u16 256 encodes `00 01`; map key u16 256 encodes `01 00`. Fixed
structs can be values; no MapKey derive is provided. The supplied MapKey
implementations form a finite built-in set with order-preservation harnesses.
Handwritten keys need an explicit codec contract and remain outside functional assurance.
The built-in key set does not include floats or enums. Deriving `Fixed` does not derive
`MapKey`.

| V kind | Exact bytes | P and size |
|---|---|---|
| Fixed | `[n:u32][key:W][value:S(V)] * n` | No separate payload; `4+n*(W+S(V))` |
| Variable | `[n:u32][key:W][end:u32] * n[payload]` | `P=start+4+n*(W+4)`; size `4+n*(W+4)+s` |

Variable maps retain the final end to keep all key/end records at uniform stride.
`start(0)=0`; `start(i)=end[i-1]`; `end(i)=end[i]`. Require all ends nondecreasing,
every end <= s, and final end == s. Empty maps have four bytes and no payload. Values
are packed in key order. Both layouts require strictly increasing keys; duplicates are
invalid. There are no reserved sentinel keys.

For `Map<u16, Str>` with `1 -> "x", 256 -> ""`:

```text
02 00 00 00 | 00 01 01 00 00 00 | 01 00 01 00 00 00 | 78
count=2     | key 1, end 1       | key 256, end 1     | x
```

Maps return old content through V::Removed: native fixed codecs return copied values,
while schema views and variable types return `Some(())` when an old entry existed. A
removed borrowed view cannot survive compaction. `get` and iteration return decoded
keys. `insert` replaces an existing value; it does not create a duplicate.

### Account envelope and capacity

| Account-relative offset | Bytes | Meaning |
|---:|---:|---|
| 0 | 8 | Discriminator |
| 8 | 4 | `used_len`, including these 12 envelope bytes |
| 12 | `used_len-12` | Exact root encoding |
| `used_len` | `storage_len-used_len` | Spare physical capacity |

Require `12 + root_min <= used_len <= storage_len <= u32::MAX`. The Pinocchio backend
further limits storage to 10,485,760 bytes. Spare bytes are excluded from validation and
root equality; their contents are unspecified on load. Initialisation and growth
initialise all newly exposed storage to zero, and deletion clears the newly vacated used
suffix. No spare byte can become logical data without an explicit write.

The [layout-bound identity](#layout-bound-identity) is computed at compile time from
canonical wire descriptor, stable namespace, format version and manual semantic epoch.
`#[blubber::schema(account, discriminator = [0x01, 0x02, 0x03, 0x04, 0x05, 0x06, 0x07,
0x08])]` retains its explicit override, with a documented versioning obligation. Exactly
eight bytes are required; all-zero remains reserved for uninitialised storage and is
invalid as a schema identity. A rename preserves identity only when its namespace is
preserved. Discriminators authenticate neither authority nor data integrity.

`reserve(additional)` ensures storage length >= used_len+additional. Host growth is
exact, without doubling. Shrinking logical values leaves capacity available. On host
stores, `shrink_to_fit` attempts to trim storage to used_len after compaction; failure
retains valid bytes and capacity and returns `Ok(false)`. Fixed-slice storage can reduce
its exposed length and regrow within its original slice. Its original room stays
exclusively borrowed throughout.

Pinocchio Max/UpTo sessions pre-grow to discovered SDK-local capacity before borrowing.
OnDemand (alloc only) borrows the opening length and re-leases when growth is needed. In
every mode storage_len equals the current guard slice length. `reserve` ensures
used_len+additional fits, growing OnDemand when necessary. Completion retains the
opening length and any larger requested reserve. `shrink_to_fit` clears the retention
floor and returns `Ok(true)`. A later `reserve` can set a new floor. Logical shrink
keeps physical storage until completion. Commit reports physical shrink failure in
`CommitInfo::shrink_error`.

## Schemas and generated types

The schema vocabulary is `List<T>`, `Map<K,V>`, `Str`, `Option<T>`, `FixedOption<T>`,
fixed scalars including `f32` and `f64`, native `Fixed` structs and enums (including
`#[blubber(padded)]`), and derived schema structs and enums. Layout metadata selects fixed
or indexed storage; type-name matching is never used. Aliases, module-qualified
types and cross-crate generated schemas resolve normally.

`#[blubber::schema]` consumes a declaration and emits a marker, borrowed `Init`,
immutable `Ref` and mutable `Mut` types. The marker is not a native value type. With
`alloc`, it also emits an owned mirror. Generated fields preserve declaration names,
visibility and docs; accessor overrides affect method names only. `Fixed` preserves a
native `Copy` type and derives a packed codec whose width excludes Rust padding.

Schema structs have 1 through 65,535 named fields. Generic structs are supported as nested
schemas. A generic declaration has no standalone integer table and does not implement
`RootSchema`; concrete roots materialise their tables. Tuple structs, recursive schemas,
conditional fields, zero-width fixed fields or elements, and user-defined map-key derives
are outside the supported surface. Whole-item configuration is supported.

### Enum declarations and generated types

Declare a variable enum with `#[blubber::schema]` and `#[repr(u8)]`. Every variant must
have an explicit `= N` discriminant written as an integer literal in `0..=255`, including
ordinary hexadecimal literals such as `= 0xff`. Constant paths and other non-literal
expressions are rejected with a compile error even when their values fit `0..=255`. Tags
must be unique. Declaration position is not a tag, and there is no custom tag attribute.
The macro consumes `#[repr(u8)]` when generating the schema marker struct; it does not
copy the enum's representation attribute onto that struct.

Use unit variants, one-field tuple variants or named variants. `V {}` and `V()` are
rejected; use `V` for a unit variant. A tuple variant with two or more fields is a compile
error with a diagnostic asking for named fields. Concrete enums can be used wherever a
nested schema is accepted, including in generic containers and in another enum's payload.
Generic enum declarations and enum account roots are not supported. Conditional variants
and conditional payload fields are not supported; whole-item configuration is supported.

For a schema enum `X`, `XInit` and, with `alloc`, `XOwned` preserve the declared variant
shapes and use each field's `Init` and `Owned` types, respectively. `XRef` has unit arms
and inline one-field arms, preserving tuple or named shape and using the child's `Read`
type. For a multi-field named variant `V`, the arm is `XRef::V(XVRef)`. `XVRef` is a lazy
payload view with the same field getters and `try_` forms as a derived struct view.

The mutable editor is `XMut<'a>`. `XVariantMut` has unit arms, inline one-field arms
holding the child's `Mut`, and multi-field arms of the form `XVariantMut::V(XVMut)`.
`XVMut` has the field access, `reborrow` and subtree `validate` methods of a struct editor.
A unit arm holds no editor. The schema enum's `Removed` type is `()`.

`XInit`, `XRef` and `XVariantMut` have a lifetime parameter when the enum has any payload
variant; their payload declarations use the corresponding schema associated types at that
lifetime. For an all-unit schema enum the types are `XInit`, `XRef` and `XVariantMut`,
without a lifetime parameter or a hidden variant. `XMut<'a>` still borrows the edit
session. `XVRef<'a>` and `XVMut<'a>` borrow the payload, and `XOwned` has no account
lifetime.

`XInit`, `XRef` and `XVRef` implement `Copy`, `Clone` and `Debug` under the corresponding
field bounds. Copying or cloning a lazy view does not read the payload. Debug formatting
of a lazy payload uses the generated struct-view conventions. Mutable editors and
`XVariantMut` are not `Copy` or `Clone`. With `alloc`, `XRef` and `XMut` provide fallible
`to_owned(&self) -> Result<XOwned>`. A multi-field payload view or editor provides the
same conversion and returns the corresponding arm of `XOwned`; no separate
payload-owned type is exposed. Conversion checks and decodes the selected value; it does not
retain the account borrow.

`#[derive(blubber::Fixed)]` on a native `Copy` enum requires `#[repr(u8)]`, explicit
unique integer-literal tags in `0..=255` (including ordinary hexadecimal literals,
rejecting paths and expressions), and the same variant shape rules. The native
declaration retains its representation attribute. The derived encoded width, including the
tag, must be at most 128 bytes. This cap applies to the native derive, not raw layout
certification. Native frame limits still apply. Variant payloads must meet the all-unit or equal-width fixed rule unless `#[blubber(padded)]`
is present, in which case every variant must be unit or a positive-width fixed type with
at least two distinct variant widths (`min_w < max_w`). Adding a variable payload, a
mismatched width without `#[blubber(padded)]`, or redundant `#[blubber(padded)]` on an
equal-width enum is a compile error, not a change to variable-kind storage. `Fixed`
encodes directly into a caller-supplied byte slice via `Fixed::encode_into(self, dst: &mut [u8])`
(replacing an associated `Encoded` return buffer to reduce SBF stack frames). The native
type supplies `Read`, `Init`, `Removed` and, with `alloc`, `Owned`. `Mut` is
`ScalarMut<'a, Self>`. No enum companion types or variant child editors are generated for
a native fixed enum. `FixedOption<T>` (`T: Fixed`) similarly uses `Self` for `Read`,
`Init`, `Removed` and `Owned`, and `ScalarMut<'a, Self>` for `Mut`.

Concrete schema enums, derived `Fixed` enums, `FixedOption<T>`, `f32` and `f64` implement
`RootSchema`. None implements `AccountSchema` by virtue of being one of these types.

Owned conversions on generated enum views and editors follow the struct-view conversion contract in [`crates/blubber-derive/src/schema_read.rs`](crates/blubber-derive/src/schema_read.rs) (`expand`, `to_owned`), and `RootSchema` implementations follow scalar roots in [`crates/blubber/src/schema.rs`](crates/blubber/src/schema.rs) (`fixed_schema!`) and derived fixed roots in [`crates/blubber-derive/src/fixed.rs`](crates/blubber-derive/src/fixed.rs) (`expand`). Consuming `#[repr(u8)]` on schema enums is an exception to ordinary schema marker attribute forwarding in [`crates/blubber-derive/src/schema.rs`](crates/blubber-derive/src/schema.rs) (`expand_inner`).

`Schema` supplies kind, optional fixed width, minimum size, wire descriptor, metadata,
`Read<'a>`, `Mut<'a>`, `Init<'a>` and `Removed`, plus measurement, encoding, reading and
schema-bound projection. Under `alloc`, owned measurement, encoding and decoding live on
a separate subtrait `OwnedSchema: Schema` (so non-`alloc` crates with manual `Schema`
implementations remain unaffected by Cargo feature unification). Core extensible enums
(`Error`, `ErrorKind`, `Layout`, `LayoutHead`, `KeyDomain`, `ListEdit`, `MapEdit`) are
`#[non_exhaustive]`. `RootSchema` supplies a concrete certified layout accessor.
`AccountSchema` adds identity, minimum envelope size and checked account-space calculation.

Built-in fixed scalars and native Fixed structs use native copied Read, Init and Removed
values. `Str` reads and initialises with `&str`, and removes as `()`. Attribute schemas
retain generated views and remove as `()`, including fixed-kind schemas. Use a native
Fixed struct for a copied removed record. `List<T>::Init` is a borrowed slice of child
initialisers; `Map<K,V>::Init` is a borrowed sorted slice of key and initialiser pairs;
Option uses the child's optional initialiser. Lists, maps and options are always
variable-kind.

Measurement checks all counts, lengths, descriptor depth and map input order before
writing. Empty collections and absent options still check metadata depth.
Duplicate/descending input keys fail with no wire offset. Encoders receive an exact
destination after successful measurement, must write every byte, and must match the
schema. Built-in/generated encoders are deterministic and nonallocating on measured
inputs. The fallible slot adapter checks the returned byte count. Short/long counts,
errors or unwinding after destructive work leave poison set.

Account initialisation completes measurement and any required replay before modifying
storage. After preflight and resize, it marks the store poisoned, zeroes the exposed
bytes, and writes the exact payload through the replay writer. It publishes the
discriminator and used length after encoding, then clears poison after any required
validation.

Handwritten Schema, Fixed and MapKey implementations remain outside functional
assurance. Their audit, replay and order markers default to false. Derives and containers
combine every relevant child and key marker. A true custom marker promises pure
deterministic measurement, exact schema-valid encoding, replay stability, and canonical
key ordering where applicable. Violating this promise can produce wrong data or errors;
it creates no permission for unchecked memory access. See [encoder
assurance](ASSURANCE.md#encoders-and-initialisation).

### Metadata and depth

Metadata is a bottom-up integer table with eight-word node, field and variant records:
tags, supported widths, field ordinals, packed offsets, child roots, table spans, key
domains and node depth. Children precede parents. The table contains no native pointers,
native Rust enum layouts or padding. Enum variant records describe the wire contract
only. A separate resolved wire descriptor carries identity semantics without optimisation
flags.

Generic const metadata uses header slices and a type-level child list. A concrete const
flattener emits the table without fixed-size scratch or a schema-size cap. The flattener
is tested, not proved; the same verified const checker used by runtime certification
establishes witness soundness. `CheckedLayout` privately binds the exact immutable
table, root and admitted depth. Arbitrary raw layouts require certification. Collection
views inherit the parent's witness and node.

Certification checks positive widths, kind agreement, key domains, record/table
containment, dense declaration ordinals, exact packed offsets/sums, children-before-
parent acyclicity and exact maximum depth. The root counts as one node. The default
budget is 8; `max-depth-16` raises it to 16 without changing bytes. Invalid metadata
returns `InvalidSchema` with no offset; an active traversal beyond a smaller requested
budget returns `DepthExceeded`. Inactive children remain subject to metadata
certification.

The flat enum node is `[11, width, depth, count, 0, start, 0, 0]`. `width` is zero for
variable-kind and the exact encoded width for fixed-kind. `count` is in `1..=256`. At enum
node word index `at`, the variant block starts at the aligned word index `start` and
occupies exactly `[start, at)`: `start + 8 * count == at`, checked without overflow. Each
of the `count` adjacent eight-word records is `[12, tag, presence, child_root, 0, 0, 0, 0]`.
Tags are byte values in strictly increasing order. Every payload record must reference a
certified child node with `child_root < start`, so all payload children precede the entire
variant block. Unit records have no child table to flatten, but still occupy one record.

Certification checks every aligned eight-word slot independently, including variant records
no enum references. A tag-12 slot at word index `r` is valid only if `tag <= 255`,
`presence <= 1`, and words 4 through 7 are zero. With presence zero, `child_root` must be
zero. With presence one, `child_root < r`, `child_root % 8 == 0`, and the referenced slot
must have a node tag and pass node certification. A tag-12 slot is not itself a node and
cannot be a layout root or child. The owning enum also checks the exact block span,
tag order, stronger child-before-block condition, width and depth.

Certification visits every branch, including inactive branches. A positive enum width
requires every variant to be either unit or a positive-width fixed payload with
`1 + child_width <= width`, and at least one variant attaining `1 + variant_width == width`
(tight fixed slot width `1 + max_w`, fitting in `u32`; use `w = 0` for the all-unit case).
A zero width does not infer fixed kind from the children.

Flat node tags `13` and `14` are `f32` and `f64`, respectively. They use the fixed-leaf
record form with width four or eight, depth one, and no child records. Flat node tag `15`
is `FixedOption`: `[15, width, depth, 0, 1, f, 0, 0]` where `f = at - 8` is a single
field record referencing a certified positive-width fixed child, with `width == child_width + 1`
and `depth == child_depth + 1`. Use shared predicates for node tags, leaf tags and
fixed-kind classification. The leaf predicate includes tags `1..=5`, `13` and `14`; enum
tag `11` and `FixedOption` tag `15` are nodes, not leaves, and are never unrestricted
(`all_bit_patterns = false`). Record tags `10` and `12` are not nodes. Fixedness of an
enum depends on its certified width, not its
tag alone. Floats and enums do not carry the all-bit-patterns optimisation flag.

An enum consumes one depth unit, whether fixed or variable. Its certified depth is one
plus the maximum payload-child depth, or one if all variants are unit. A one-field variant
points directly at its field's layout. A multi-field payload struct consumes one additional
unit before its fields. There is no depth unit for a variant record or a tag. For example,
seven one-field enum wrappers around a leaf fit the default budget of eight. A runtime
scan visits only the active child, if any. Inactive children remain subject to
certification at `MAX_DEPTH`.

Enum placement and slot checks share the exact field-block span (`check_node`, `check_enum`), child ordering and width arithmetic (`check_field`, `check_variant`, `node_valid`), and per-slot certification (`certify`) rules in [`crates/blubber-core/src/flat_layout.rs`](crates/blubber-core/src/flat_layout.rs). The const table flattener in [`crates/blubber/src/schema_table.rs`](crates/blubber/src/schema_table.rs) (`emit_fields`) emits unit records with no child, and the flat validator in [`crates/blubber-core/src/validation.rs`](crates/blubber-core/src/validation.rs) (`simple_flat`, `flat_leaf`) classifies leaf nodes through the shared `leaf_tag` predicate.

A certified flag identifies fixed types whose complete recursive encoding admits every bit
pattern. The checker rejects that flag for variable types, restricted leaves, and any enum
or enclosing fixed struct or collection containing an enum, so an enum tag check cannot be
skipped through an enclosing fixed type. The zero flag retains ordinary domain validation.
Concrete schema digests and SBF relocation checks cover correspondence between emitted
tables and Rust types.

### Generated-code constraints

Expansion preserves raw identifiers, docs, visibility and source spans. It resolves a
renamed library crate and uses absolute core/library paths. `#[blubber(accessor =
"name")]` changes methods while retaining input fields. Repeated accessor attributes,
unsupported forms and collisions with lifecycle, projection or generated `try_` names
produce compiler diagnostics.

A variant's default method stem is its identifier in snake case. Strip a leading `r#`,
preserve existing underscores, insert an underscore between a lowercase letter or digit and
a following uppercase letter, and split an uppercase run before its last letter when that
letter is followed by a lowercase letter. Then lowercase the result. For example,
`HTTPReady` becomes `http_ready` and `V2Order` becomes `v2_order`.

A payload variant generates `<stem>_mut`; a unit variant generates `is_<stem>`. On a
schema enum variant, `#[blubber(accessor = "name")]` replaces the stem, not the prefix or
suffix. It does not rename an arm, field, or payload type, or alter any wire bytes. Named
fields of multi-field payloads support the ordinary struct accessor override. A one-field
named variant has no separate field getter, so an accessor override on that field is
rejected. Native fixed enums have no generated variant or field accessors and reject
these overrides.

Invalid or repeated overrides, duplicate generated names in the same scope, and collisions
with reserved generated methods or companion types produce a macro diagnostic. For
example, a payload variant `Variant` defaults to `variant_mut`, which collides with the
dispatch method. An accessor override can resolve a method collision; it cannot resolve a
companion-type collision because it does not rename types.

Mutable field getters borrow `&mut self`; read getters on mutable roots borrow `&self`.
Immutable nested getters return data with the original region lifetime. A retained
projection through a temporary nested mutable record requires a parent binding;
immediate chained edits remain valid. Generated helpers need no extension trait in
scope. Shared-reference IntoIterator and Debug implementations retain their standard
bounds and borrowing behaviour.

`space(reserve)` adds the envelope, minimum root and reserve with checked
wire-size arithmetic; it fabricates no initialiser and grants no runtime allocation
permission.

## Reads, selection and loads

A `View` contains an exact immutable byte slice, account-relative base and checked
layout. `View::new` certifies metadata and representable base/length; it does not
certify content. `load_trusted` checks a nonzero expected identity, representable
storage, complete envelope, matching identity, minimum root and used range. `load`
also verifies the entire active encoding. Codec and validator offsets are
rebased exactly once; the sentinel remains unchanged.

Ref and Mut read families have infallible convenience getters and matching `try_` forms.
A detected byte/state error panics through an infallible read; fallible reads return it.
Absence remains Option inside Result. Lists use constant-time selected geometry; map
lookup checks bounded key probes and requires globally canonical order for meaningful
absence. `contains_key` does not decode a value. Full validation certifies all
boundaries, leaf domains, UTF-8, map order and uniqueness.

Ordinary fallible iteration checks selected children as it advances. Its first error is
yielded once, then the iterator stays exhausted. Infallible iteration panics at that
error and remains exhausted if the panic is caught. Iterators are fused and cloneable
without Clone/Copy bounds on schema markers or reads. A nonempty fallible iterator has
lower size hint one and upper hint the remaining count. Clones preserve remaining state.
Ref iteration by value preserves the original byte lifetime; shared Mut iteration uses
the handle's shared borrow. A live borrowed item prevents conflicting edits.

Batched string iteration eagerly checks its bounded batch before yielding its elements;
it can therefore reject later bytes earlier than ordinary iteration. Aggregated
byte/character counts retain checked arithmetic and UTF-8 semantics. Fixed-map values-
only iteration omits key decoding, yields one Result per value slot and continues after
value errors; setup geometry errors appear once. It makes no claim about key validity.
Consuming fixed folds preserve ordinary iteration results and error rebasing.

Reading a schema enum checks its tag and immediate extent before constructing an `XRef`. A
unit arm reads no child. A one-field arm uses the child's ordinary read contract; for
example, reading a `Str` checks the exact string region. A multi-field arm returns a
payload view without reading its fields. Field access uses the ordinary struct selection
and domain checks. Matching an arm alone is not complete validation of its subtree.

A fixed enum read returns a native enum value only after decoding a correctly sized slot,
checking the tag and decoding the exact active payload. A float read checks the float
domain before returning a native value. Located codec faults are relative to the selected
region and are rebased once. The strict raw validators and `Fixed::decode` have separate
width and tag precedence on malformed input, as specified below.

### Loads and writer history

| Operation | Contract |
| --- | --- |
| Raw `T::load`, `View::load`, host `T::load_mut` | Complete active-root validation before return |
| Raw `T::load_fixed_prefix`, `View::load_fixed_prefix` | Validates the 12-byte envelope (discriminator, minimum `used_len`, exact `used_len` for fixed-only roots), `bytes.len() >= T::FIXED_PREFIX_LEN`, and every restricted fixed-prefix leaf domain without requiring the variable suffix or `used_len <= full_storage_len` |
| Authenticated runtime Store/ReadStore and generated `with_read`/`with_edit`/`close`/`with_close` | Expected owner, non-executable state, nonzero lamports (`ErrorKind::Closed` on zero-lamport accounts), write permission for edits/close, identity/envelope and genuine exclusion. Contents load lazily |
| `load_checked_mut`, checked Stores/scoped helpers | Same runtime authentication plus full root validation |
| Explicit raw trusted loads | Envelope checks with a caller-owned valid-schema and writer-history premise |
| Root `verify()` | Full root scan; leaves poison unchanged |
| Selected `validate()` | Full selected-subtree scan |

Generated account types expose `T::FIXED_PREFIX_LEN` (`12 + fixed_bytes`) and
`T::load_fixed_prefix(bytes)` (backed by `View::load_fixed_prefix`) for truncated reads
such as Solana RPC `dataSlice` prefix fetches. Fixed getters read directly from the
returned view; fallible `try_*` variable getters return `ErrorKind::Truncated`
(infallible variable getters panic), `verify()` returns `ErrorKind::InvalidBoundary`,
and `validate()` on a schema with variable fields returns `ErrorKind::Truncated`.

`verify-on-load` is opt-in and adds full scans to lazy loads, including explicit trusted loads, and to
initialisation. It is independent of debug assertions. Explicit checked loads
always scan. With the feature off, lazy load cost is constant in account content.

Authenticated history requires initialisation or checked migration for this exact
schema, followed only by approved typed writers. Under that premise and matching
encoders, successful supported edits preserve the whole root. Owner and identity checks
do not prove unvisited bytes valid or authorise application actions. An owner supplied
by unvalidated caller data supplies no provenance. A successful lazy edit may leave
unrelated corrupted bytes intact. Unsorted maps can miss existing keys; corrupted
directories can alias sibling content. Every admitted access remains physically
contained and terminating within its byte/depth geometry, without an instruction-wide CU
promise.

Backend writer tokens, schema-bound Projection and owner-bound ProjectField capabilities
seal the typed writer set. Width equality alone cannot authorise a foreign schema or
bool/u8 reinterpretation. `__private` helpers retain the same authority requirement.
Deliberate low-level bytes, plans, destinations and backend mutation live in explicit
`raw` modules outside typed preservation. External SDK handles, custom codecs and
program upgrades remain application writer-history responsibilities. Raw writes require
a checked load. A history token never converts into a complete-validation
certificate.

Checked loads, `verify()` and `verify-on-load` check all active enum tags, active payloads
and float domains reached by the scan. With `verify-on-load` off, an authenticated
lazy load skips the scan for unknown enum tags and non-canonical NaNs. A later read,
validation or edit that checks a corrupt region reports its fault. Untouched corrupt
content may remain undetected. A source fault detected during lazy mutable admission sets sticky poison. A
shared read, including a shared query through a mutable handle, neither sets poison nor
repairs the encoding.

### Layout-bound identity

An account identity binds stable namespace, format version, canonical wire schema and a
manual semantic epoch through compile-time SHA-256. The wire fingerprint has explicit
codec, node and key tags, little-endian widths and counts, length-delimited children, signedness,
declaration-to-wire mapping and packed offsets. Aliases with the same wire contract
share descriptor bytes. Internal optimisation flags and native layouts are excluded.

An explicit eight-byte discriminator override is supported with an application
versioning obligation; all-zero is reserved for uninitialised storage. A rename
preserves identity only with a preserved namespace. Equal identities supply neither
application authorisation nor semantic field correspondence. Migration checks the old
schema, converts values, fully verifies the new root, and publishes the new identity
last. The canonical grammar follows. Independent vectors are in
[identity-vectors.json](verification/identity-vectors.json).

The enum descriptor records tags, payload presence, kind rule and child wire descriptors.
Records occur in tag order. Reordering or renaming variants without changing their tags or
child descriptors preserves descriptor bytes. One-field named and tuple variants with the
same child descriptor have the same record. Changing a tag, presence, rule or child wire
contract changes the descriptor. Changing the meaning of a tag without changing these
bytes requires an application semantic epoch change or explicit discriminator versioning.

The float descriptors identify the IEEE 754 width and canonical-NaN rule. They are distinct
from integer and raw-byte descriptors of the same width. Format and descriptor versions
remain 1. Existing descriptors, including `Option`, retain their exact bytes.

The preimage is exactly:

```text
"blubber\0schema\0" || format:u32le || namespace_len:u32le || namespace_utf8 ||
semantic_epoch:u32le || descriptor_len:u32le || descriptor
```

Format is 1. Lengths count bytes, including UTF-8 and embedded nulls. The identity
is the first eight bytes of SHA-256, in digest order. Descriptor serialisation
and hashing run in constant evaluation. The SDK load compares eight bytes and
performs no hashing. An all-zero identity is reserved for uninitialised storage;
the generator rejects it, and account gateways reject a zero expected identity
with `InvalidSchema`.

### Canonical descriptor version 1

The descriptor starts with `1:u32le`, followed by one node. Every `u32` below is
little endian. Each child is `node_len:u32 || node`; its length excludes the
descriptor version. Concatenation follows the listed order. Tags and rules are
explicit bytes, independent of Rust enum discriminants.

| Node | Encoding after the tag byte |
| --- | --- |
| 1, unsigned LE | width:u32, one of 1/2/4/8/16 |
| 2, signed two's-complement LE | width:u32, one of 1/2/4/8/16 |
| 3, bool | no bytes; domain is 0 or 1 |
| 4, raw | positive width:u32 |
| 5, UTF-8 | no bytes; exact parent-delimited UTF-8 |
| 6, Option | rule:byte (1 = variable `Option`, 2 = fixed `FixedOption`), child |
| 7, List | rule:byte = 1, child |
| 8, Map | rule:byte = 1, key_len:u32, key, child value |
| 9, Struct | fixed_bytes:u32, fixed_count:u32, variable_count:u32, field_count:u32, fields |
| 10, Custom | codec namespace_len:u32, namespace_utf8, codec_epoch:u32, child wire |
| 11, Enum | rule:byte (1 = variable, 2 = equal-width fixed, 3 = padded fixed), count:u32, then count variant records in strictly increasing tag order |
| 13, binary32 LE | no bytes; width four and the f32 domain above |
| 14, binary64 LE | no bytes; width eight and the f64 domain above |

Option rule 1 means variable `Option<T>`: tag 0 alone or tag 1 followed by the child.
Option rule 2 means fixed `FixedOption<T>`: a positive-width fixed child with total width
`1 + width(child)`, tag 0 followed by `width(child)` zero bytes or tag 1 followed by the
exact child. List rule 1 means a u32 count, then fixed-stride children or a u32
cumulative-end directory with an implicit terminal end. Map rule 1 means a u32 count and
strictly increasing canonical keys, then fixed-stride entries or a key/end table with a
stored terminal cumulative value end. These are the format-1 rules; the descriptor version
governs their interpretation.

Enum rule 1 selects variable kind. Rule 2 selects fixed kind with the all-unit or
equal-width fixed-payload relation; the encoded width is derived from the variants, not
serialised separately. Rule 3 selects padded fixed kind (`#[blubber(padded)]`): every
variant is unit or a positive-width fixed payload with `min_width < max_width`, total
width `1 + max_width`, and trailing zero padding after shorter variants. Count is in
`1..=256`. Each record is `tag:byte || presence:byte`. Presence zero means unit and has no
following bytes. Presence one is followed by `child_len:u32 || child_node`, using the same
child grammar as the other nodes. All other presence and rule bytes are invalid. Tag 12 is
a flat-layout variant record tag and tag 15 is a flat-layout `FixedOption` node tag;
neither is a canonical descriptor node tag.

A map key is `domain:byte || width:u32 || custom:byte`. Domains are 1 (unsigned
big endian), 2 (signed big endian with the sign bit flipped), 3 (bool, width 1,
domain 0/1), and 4 (raw lexicographic bytes). Integer widths are 1/2/4/8/16.
If `custom` is 1, append the length-prefixed codec namespace and u32 epoch; 0
selects the built-in contract. A raw key's width must be positive.

Struct fields occur in declaration order. Each is
`declaration:u32 || placement:byte || wire_ordinal:u32 || packed_offset:u32 || child`.
Placement 0 selects the fixed prefix; 1 selects the variable payload sequence.
Ordinals count independently within each placement, starting at zero. Fixed
offsets are packed sums of preceding fixed widths; variable offsets are zero.
Structs have 1 through 65,535 fields. A struct is fixed when every child is
fixed. Option (rule 1), List, Map, UTF-8 and rule-1 enums are variable. Option rule 2
(`FixedOption`), rule-2 and rule-3 enums, and the binary32 and binary64 nodes are fixed.
All byte lengths and packed widths must fit `u32`.

No Rust type names, table indices, addresses, witness flags or optimisation fields occur
in this encoding. `Address` and `[u8; 32]` share the raw contract. `List<u8>` uses the
counted-list contract. A struct with `Fixed` derive and a fixed-kind schema struct with
the same packed fields share the struct contract. Native fixed enums and variable schema
enums use different descriptor rules, even when they admit identical per-value bytes.

### Enum and float vectors

These are exact subtree bytes, without the account envelope. Spaces and `|` are separators,
not encoded bytes. In value labels, schema enum variants denote variants of the
corresponding `Init` type, not constructors on the marker.

For the vectors below, use the enum acceptance fixture's `OrderState` and these additional
enum layouts:

```rust
#[blubber::schema]
#[repr(u8)]
pub enum Label {
    Absent = 0,
    Text { text: blubber::Str } = 7,
}

#[derive(Clone, Copy, blubber::Fixed)]
#[repr(u8)]
pub enum Price {
    Bid(u16) = 3,
    Ask { value: u16 } = 9,
}

#[blubber::schema]
#[repr(u8)]
pub enum VariablePrice {
    Bid(u16) = 3,
    Ask { value: u16 } = 9,
}
```

#### Enum values

| Value | Golden hex |
| --- | --- |
| `OrderState::Open` | `00` |
| `OrderState::Filled(500)` | `01 f4 01 00 00 00 00 00 00` |
| `OrderState::Queued { owner: [0; 32], note: "", bids: [] }` | `02 \| 00 00 00 00 00 00 00 00  00 00 00 00 00 00 00 00  00 00 00 00 00 00 00 00  00 00 00 00 00 00 00 00 \| 00 00 00 00 \| 00 00 00 00` |
| `OrderState::Queued { owner: [0; 32], note: "A", bids: [7] }` | `02 \| 00 00 00 00 00 00 00 00  00 00 00 00 00 00 00 00  00 00 00 00 00 00 00 00  00 00 00 00 00 00 00 00 \| 01 00 00 00 \| 41 \| 01 00 00 00 07 00 00 00 00 00 00 00` |
| `Label::Absent` | `00` |
| `Label::Text { text: "" }` | `07` |
| `Label::Text { text: "é" }` | `07 c3 a9` |
| `Price::Bid(256)` | `03 00 01` |
| `Price::Ask { value: 1 }` | `09 01 00` |
| `List<Price>` containing the last two values | `02 00 00 00 \| 03 00 01 \| 09 01 00` |

For the `Queued` rows the first word after the 32-byte owner is the end of the note,
relative to the start of the struct's variable-data area, immediately after the directory.
The word immediately after the note bytes is the bid count.

#### Operation checks

For edit and plan checks, put the indicated slot bytes in an otherwise valid account
envelope and containing geometry. Offsets are subtree-relative unless a slot start is
specified.

| Input and operation | Expected result |
| --- | --- |
| Empty bytes, `partition_enum` for `OrderState` | `Truncated` at 0 |
| `63`, `partition_enum` for `Price` | `InvalidTag` at 0, not a fixed-width truncation |
| `00 ff`, `partition_enum` for `OrderState` | `InvalidBoundary` at 1 |
| `03 00`, `partition_enum` for `Price` | `Truncated` at 1 |
| `03 00 01 ff`, `partition_enum` for `Price` | `InvalidBoundary` at 3 |
| `07 ff`, partition then validate `Label` | Partition succeeds; validation returns `InvalidUtf8` at 1 |
| `00`, `queued_mut()` on `OrderState` | `WrongVariant` with NO_OFFSET, no poison |
| `63`, whole `set` on a lazy `OrderState` slot | `InvalidTag` at the slot start, sticky poison, no write |
| Plan through `Step::Variant(3)` on `VariablePrice` with `03 00 01`; check readiness after changing only the slot to `09 00 01` | `InvalidPlan` with NO_OFFSET, despite equal geometry; no write |
| `03 00 01`, raw `Step::Variant(3)` on `Price` | `InvalidSchema` with NO_OFFSET |
| `63`, `Step::Variant(9)` on `Option<Str>` in either resolver | `InvalidTag` at the tag byte, before checking the requested tag |
| `00`, `Step::Variant(9)` on `Option<Str>` in either resolver | `InvalidSchema` with NO_OFFSET |
| `00`, `Step::Variant(0)` on `Label` | `MissingValue` with NO_OFFSET |
| `63 00 01`, `set` targeting a fixed `Price` slot | Admitted fixed overwrite repairs the tag without setting poison |

The following vectors distinguish exact-width geometry, strict fixed validation, and typed
fixed decoding:

| Layout and bytes | `fixed_region` | `validate_fixed` | `Fixed::decode` |
| --- | --- | --- | --- |
| `Price`: `63` | `Truncated` at 0 | `InvalidTag` at 0 | `Truncated` at 1 |
| `Price`: `03 00` | `Truncated` at 0 | `Truncated` at 1 | `Truncated` at 2 |
| `Price`: `03 00 01 ff` | `InvalidBoundary` at 3 | `InvalidBoundary` at 3 | `InvalidBoundary` at 3 |
| `Price`: `63 00 01` | Accept | `InvalidTag` at 0 | `InvalidTag` at 0 |
| `f32`: `01 00 c0` | `Truncated` at 0 | `Truncated` at 0 | `Truncated` at 3 |
| `f32`: `01 00 c0 7f` | Accept | `InvalidFloat` at 0 | `InvalidFloat` at 0 |
| `f32`: `01 00 c0 7f ff` | `InvalidBoundary` at 4 | `InvalidBoundary` at 4 | `InvalidBoundary` at 4 |

For a fixed struct with packed fields `u8` then `Price`, `validate_fixed` rejects the
short input `aa 63` with `Truncated` at 0. On the exact-width input `aa 63 00 01`, it
reports `InvalidTag` at 1.

#### Float values

| Type and value | Golden hex | Validation |
| --- | --- | --- |
| `f32`, `1.0` | `00 00 80 3f` | Accept |
| `f32`, canonical quiet NaN | `00 00 c0 7f` | Accept |
| `f32`, quiet NaN with a nonzero low payload bit | `01 00 c0 7f` | `InvalidFloat` at 0 |
| `f64`, negative zero | `00 00 00 00 00 00 00 80` | Accept; preserve the sign bit |
| `f64`, positive infinity | `00 00 00 00 00 00 f0 7f` | Accept |
| `f64`, canonical quiet NaN | `00 00 00 00 00 00 f8 7f` | Accept |
| `f64`, negative quiet NaN | `00 00 00 00 00 00 f8 ff` | `InvalidFloat` at 0 |

Encoding native values constructed from either rejected NaN pattern produces the canonical
row at that width. Loading those same bytes as wire data does not canonicalise them.

#### Descriptor checks

| Type | Canonical descriptor, including the version word |
| --- | --- |
| `Label` | `01 00 00 00 \| 0b 01 02 00 00 00 \| 00 00 \| 07 01 01 00 00 00 05` |
| `Price` | `01 00 00 00 \| 0b 02 02 00 00 00 \| 03 01 05 00 00 00 01 02 00 00 00 \| 09 01 05 00 00 00 01 02 00 00 00` |
| `VariablePrice` | `01 00 00 00 \| 0b 01 02 00 00 00 \| 03 01 05 00 00 00 01 02 00 00 00 \| 09 01 05 00 00 00 01 02 00 00 00` |
| `f32` | `01 00 00 00 0d` |
| `f64` | `01 00 00 00 0e` |
| `Option<Str>`, unchanged | `01 00 00 00 06 01 01 00 00 00 05` |


## Typed edits and atomicity

One terminal operation resolves and consumes one plan. Paths contain declaration
ordinals, item indices and expected variant tags in bounded inline storage. A selected map
value retains an ordinal under the exclusive root borrow. Retained paths resolve current
storage after edits; they retain no allocation address across growth. Parent length and
keys cannot change through a child capability.

Before destructive work, reject closed/poisoned state, authenticate the envelope,
resolve touched geometry, measure input, check full-width indices, counts, ancestor
arithmetic, capacity and funding, and decode/copy requested removed values. Fresh
Prepared evidence remains affine to the exact borrowed bytes. Growth releases the byte
borrow; detached readiness rechecks geometry after reacquisition. Reallocation may move
storage but must preserve the old prefix.

A lazy mutable path sets sticky poison before returning every detected source-corruption
error, including read-only checks made as part of mutable admission before any write;
shared getters are not mutable admission. Source failures during mutable admission poison
even before writes. Caller-input, capacity and funding errors stay unpoisoned and occur
before the first write. A checked load keeps its pre-write error frame. Local
end/ancestor checks performed during a lazy patch may detect corrupted bytes after
movement and leave partial data. The error propagates; on-chain transaction rollback
restores account state.

Poison is set before the first destructive move or encoder call. Successful publication
writes local count/directory and ancestor ends, used_len last, clears the newly vacated
used suffix, and clears poison only after restoring the representation. Encoder errors,
mismatched lengths and host unwind retain poison. Subsequent typed access rejects it.
Root `verify()` cannot clear poison; only successful explicit checked recovery can.
Dropping/reopening loses a volatile poison flag and is not recovery.

Caller/preflight errors preserve supplied buffers. A backend may have grown and zero-
extended physical storage before a detached readiness rejection; the old used encoding
remains byte-identical. Checked core phase errors have full supplied-buffer frames.
Physical trim follows valid logical publication; trim failure retains capacity and is
reported separately. Callback sequences retain earlier completed edits when a later
callback fails; they are not multi-operation transactions.

### Enum reads and edits through a mutable handle

Generated schema enum editors provide `get`, `try_get`, `validate`, `reborrow` and
whole-value `set`. Mutable projections borrow the editor. `variant_mut(&mut self)` returns
`Result<XVariantMut<'_>>`; for an all-unit enum the result type is `Result<XVariantMut>`.
For a payload variant `v`, `v_mut(&mut self)` returns the corresponding child editor in
`Result`. There are no consuming projection twins.

For a unit variant `v`, `is_v(&self) -> Result<bool>` is a shared query, not a projection.
It checks the current tag and immediate extent without reading payload descendants. It
respects existing closed and poisoned state but does not set poison. This follows the
shared receiver convention for collection and tagged-value queries in
[`crates/blubber/src/mutable.rs`](crates/blubber/src/mutable.rs)
(`OptionMut::try_get`, `ListMut::try_is_empty`, `MapMut::try_is_empty`).

A named mutable projection first admits the current tag and immediate extent. A different
admitted variant returns `WrongVariant` with NO_OFFSET and does not poison. An undeclared
stored tag returns `InvalidTag` at the tag byte. A malformed immediate extent is also a
source fault, not a variant mismatch. `variant_mut` dispatches the admitted variant
without an expected-tag comparison. The child editor has no route to the tag byte.

Whole `set` replaces the tag and active payload together. For a variable enum, each
route checks the old tag and immediate extent before measuring the replacement. Growth
checks admission again on the reacquired bytes before applying. An equal-size
replacement writes only the selected region.

A fixed enum setter checks destination geometry and can replace an invalid old tag.
This follows the overwrite policy for `bool`, `f32` and `f64`. Strict validation and
mutable projection still check the stored tag. Fixed-slot routes retain the originating
editor's policy for source faults.

The direct-write preflight shares destination and publication work for `Str`, `Option` and
schema enums. It retains the string fast path and dispatches to the appropriate partition
for tagged values. Tagged measurement and encoding share machinery and write the tag byte
directly. `Option` retains its specialised runtime dispatch, node 6 and its original
public value encoding. Option `set` continues to admit the old tag and immediate extent
through `partition_option`; sharing the preflight does not change that requirement.

### Collections and entry

List insertion accepts `index <= len`; set, remove and selection require `index < len`.
The full usize index is checked before wire conversion. Pop on empty returns None;
truncate beyond len is a checked no-op, including usize::MAX. Bulk slice insertion
preserves input order and is one operation; empty runs still check source geometry and
index. `remove_range` removes a contiguous index or key range in one operation
(`MapMut::remove_range` checks endpoints and boundary keys, returning `DuplicateKey` on
equal keys and `UnsortedKeys` on inverted keys), and
`retain` / `try_retain` compact a list or map in place without growing (arming sticky
poison only on the first actual byte write when a lazy source fault or predicate error
occurs mid-pass). `ListMut::try_read` and `MapMut::try_read` borrow read-only collection
views directly from a mutable handle. Read views expose `try_first`/`first`,
`try_last`/`last`, `try_first_key_value`/`first_key_value`,
`try_last_key_value`/`last_key_value`, `try_range`/`range`, and `DoubleEndedIterator`
with O(1) `nth`/`nth_back`; `MapMut` adds `pop_first`/`pop_last`,
`pop_first_owned`/`pop_last_owned`, `pop_first_n`/`pop_last_n`,
`first_entry`/`last_entry`, `Entry::key`, and
`OccupiedEntry::{try_get, get, get_mut, remove_entry}`. Fixed replacements write only the
selected element. Removal validates/copies `Removed` before movement; truncate/clear may
discard leaf domains while retaining required structure and key checks. No operation
implicitly trims physical storage.

`ListMut::swap_remove` is supported on fixed-width lists only (`T::FIXED_SIZE` is
`Some(w)` with `w > 0`). It validates and extracts `T::Removed`, then removes `index`
in O(1) by moving the last element into its slot without preserving order, rejecting
out-of-range indices with `ErrorKind::IndexOutOfBounds` and variable-width or zero-sized
`Fixed` elements (`FIXED_SIZE == Some(0)`) with `ErrorKind::InvalidSchema`.

`ListMut::fixed_mut` returns a scoped `FixedListMut` guard (`len`, `is_empty`, `try_get`,
`get`, `get_mut`, `get_two_mut`, `set`, `swap`, `copy_within`), and `MapMut::fixed_mut`
returns a scoped `FixedMapMut` guard (`len`, `is_empty`, `search`, `key_at`, `value_at`,
`value_at_mut`, `try_get`, `get`, `get_mut`, `get_two_mut`, `set`). Opening a guard checks
the envelope, header and poison once, then lends direct access to the admitted fixed slice
without re-walking from the root. Both reject variable-width or zero-sized `Fixed`
element or value schemas (`FIXED_SIZE == Some(0)`) with `ErrorKind::InvalidSchema`, share
sticky poison across panics and `mem::forget` (including across disjoint `get_two_mut`
editors, which return `ErrorKind::InvalidBoundary` when `i == j` and `Ok(None)` when
either index is out of bounds), and prohibit structural resizing until the guard is
dropped. Zero-sized `Fixed` elements (`FIXED_SIZE == Some(0)`) return
`ErrorKind::InvalidSchema` across `fixed_mut`, `fill`, `swap_remove` and fixed-tail paths.

`MapMut::pop_first_n` and `MapMut::pop_last_n` remove up to `n` entries from the start or
end of the map in a single splice (`n > len` empties the map) and return the actual number
removed without decoding discarded values (`pop_last_n` moves zero payload bytes on
fixed-value tail maps). `MapMut::extend_sorted` and `MapMut::remove_sorted` accept a
strictly ascending, unique slice of caller keys and return the count of newly inserted
keys (with existing keys overwritten in place) or removed keys, respectively. Both
validate strict ascending canonical key order (`ErrorKind::UnsortedKeys` or
`ErrorKind::DuplicateKey`) and caller inputs (key width and domain checks for both, plus
value measurement and fixed-width checks for `extend_sorted`) before touching source
storage, so caller errors do not poison a lazy store. On empty caller batches
(`entries.is_empty()` or `keys.is_empty()`), lazy sessions skip full-map key scans while
still checking the account header and map framing. On fixed-value tail maps with
unrestricted keys and audited encoders, both run an O(K log(N/K)) sparse run-coalesced
pass (for small batches up to 64 keys when `count >= 64` and `K * 8 < count`) or an O(N + K) in-place
dense merge pass with zero allocation on both checked and lazy sessions, and
`extend_sorted` re-validates post-resize storage bounds, envelope `used_len` and map count
before writing. In lazy mode, the sparse pass validates endpoints `(0, count - 1)`,
monotone binary-search probes, immediate neighbours on matched keys (and miss boundary
endpoints) and every matched or overwritten value before writing entry 0; on multi-entry
non-tail or variable-value fallback batches, key order and directory spans are
pre-validated before mutating entry 0 so source corruption poisons a lazy store without
partial writes, and checked loads retain pre-write frames.

Scalar set and whole-string replacement may repair an invalid old leaf when its geometry
is usable; in particular, scalar set may repair an invalid old bool or float when its
geometry is usable. Variable enum `set` retains its old-tag and immediate extent checks.
`StrMut::as_str_mut` validates stored UTF-8 and borrows `&mut str` for in-place
same-length UTF-8 edits without reallocating or running a structural replacement; on a
lazy mutable session, invalid stored UTF-8 returns `ErrorKind::InvalidUtf8` and sets
sticky poison. String
append/truncate validate retained UTF-8; shorter truncation must fall on a character
boundary, otherwise `Utf8Boundary` has no offset. An equal/larger truncation is a no-op.
Option set replaces tag and active payload together; selecting None reports
`MissingValue`.

Map insert upserts and returns Option<Removed>; remove returns absence without decoding
unrelated values. Found upsert and remove validate the old value before movement. Use a
selected value setter to repair an invalid old leaf. Keys are copied and cannot be
mutated through an editor. Custom restricted `MapKey::decode_key` checks validate caller
keys across `insert`, `remove`, `remove_into`, `insert_owned`, `remove_owned`, `entry`,
`into_entry`, `get_mut`, `into_get_mut`, `extend_sorted` and `remove_sorted`, and validate
probed stored keys across `entry`, `into_entry`, `get_mut`, `into_get_mut`,
`extend_sorted`, `remove_sorted`, `remove_range` and lazy fixed-tail `insert`. Absent
insertions retain bounded search, query-domain and predecessor, query and successor
checks.

Map selectors distinguish reusable parent borrowing from consuming child ownership:

```rust
pub fn get_mut(&mut self, key: &K) -> Result<Option<V::Mut<'_>>>;
pub fn entry(&mut self, key: K) -> Result<Entry<'_, K, V>>;
pub fn into_get_mut(self, key: &K) -> Result<Option<V::Mut<'a>>>;
pub fn into_entry(self, key: K) -> Result<Entry<'a, K, V>>;
pub fn at_mut(self, key: &K) -> Result<V::Mut<'a>>;
```

`get_mut(&mut self)` borrows across `OptionMut`, `ListMut` and `MapMut`, while
`into_get_mut(self)`, `at_mut(self)`, `some_mut(self)`, `into_entry(self)` and
collection cursors (`cursor_mut(self)`) consume their handle. `reborrow()` creates a
short loan. In-place operations borrow `&mut self`. Each child blocks another parent use
until its last use.

Entry keeps a copied key, ordinal and checked immediate geometry. Occupied `or_insert`
ignores its unused input. `or_insert_with` invokes its FnOnce factory exactly once on
vacancy; `or_default` has the same vacancy rule with `V::Init: Default`. `and_modify`
invokes a fallible higher-ranked FnOnce callback exactly once on occupancy and returns
the Entry for chaining. After a growing callback, it resolves the retained selection
again. Returned callback errors preserve completed edits. Occupied `into_mut`,
insert/remove, and vacant insert consume the entry; no competing map edit runs while it
lives.

### Walks, fill and rewrite

Cursors lend one child tied to `&mut cursor`, capture the outer count and re-resolve
after resizing child work. They exhaust after their first selection error. Fixed walks
stream disjoint contained slots. Checked fixed-map walks validate source keys; lazy
fixed-map walks may admit count/stride geometry and frame unchanged keys. Returning a
key still checks that visited key's domain. Scoped traversal uses a higher-ranked
callback, stops at the first error and retains completed edits. `ListMut::with_mut`
returns `Result<Option<R>>` from a higher-ranked FnOnce callback, so an absent index
invokes no callback.

The fill surface is `ListMut::fill` and `MapMut::fill_values`, both borrowing `&mut
self`. `rewrite_from`, `rewrite_values` and `rewrite_values_from` retain their distinct
exact-count and input contracts. Fill replaces each value with one initialiser; rewrite APIs
can vary values or derive them from old reads. Map value operations preserve every key.
Lazy fixed-map fill can omit a source-key scan when independent stride geometry contains
every loan; checked routes retain validation. Empty input, count mismatch,
measurement/capacity errors and codec failures retain their distinct frames and poison
rules. Every required measurement/encode call and exact slot-length check remains.

With `alloc`, `ListMut<Str>::rewrite_with` and `MapMut<K, Str>::rewrite_values_with`
admit the list or map directory (and map keys for `MapMut`), then visit old strings in
ordinal or entry order through the batched reader. The caller
sets a total byte capacity (`output_capacity`) for staging. The transform receives the old string and
the remaining writable slice, writes its replacement at the start and returns the
length. A length beyond that slice returns `Capacity`. A uniform replacement width means
all new strings have the same byte length, not that each entry retains its old length.
Uniform replacements need no staging offsets.

One UTF-8 scan checks the packed output, and every replacement end must lie on a character
boundary. Callback errors, staging allocation failures and invalid output preserve bytes
and used length and leave poison clear. A detected source fault sets sticky poison on a
lazy path. Checked admission preserves its pre-write frame. An admitted empty list or map invokes
no callback and makes no allocation or write.

After preflight, the write phase emits the directory ends for the replacement payload and
copies the staged payload as one contiguous region, not one copy per value. Both uniform
and nonuniform routes may write every end word. The count (and map keys, for `MapMut`) is unchanged. A
nonempty list or map publishes once, with the same ancestor, used-length and spare-byte frames as
the ordinary rewrite. No copy is needed for an empty staged payload.

Uniform staging and directory emission are distinct phases; see uniform staging in
[`crates/blubber/src/rewrite.rs`](crates/blubber/src/rewrite.rs) (`stage_strings_from_iter`,
`stage_strings`, `stage_list_strings`) and directory emission in
[`crates/blubber-core/src/rewrite.rs`](crates/blubber-core/src/rewrite.rs) (`fill_directory`,
`RewriteStream::write_contiguous`).

Variable fill advances payload and directory cursors together. A later encoder failure
therefore preserves the same partial-progress ordering as individual slot work.
Singleton fills use the exact single-slot route. Whole container rewrites publish once
and retain exact slot, key, count, ancestor, used-length and spare-byte frames;
arbitrary callback logic is outside proofs.

### Owned values and encoded extraction

With alloc, owned strings are String, lists are Vec, maps are sorted Vec<(K,V::Owned)>
and options are Option. Sorted Vec permits fallible reservation; no hidden sorting or
infallible tree allocation is used. Owned mirrors retain no account borrow. Explicit
owned insertion/extraction and `to_owned` use checked measurement/decoding and fallible
reservation before movement. Owned encoding borrows the mirror directly without an
intermediate Init array.

`remove_into` is available without alloc. It validates the exact old subtree and
destination room before copying, then removes it. Insufficient room leaves both buffers
unchanged. Success changes only the encoded destination prefix; map absence changes
neither buffer. An empty encoded value returns zero while still removing the entry. The
exclusive root borrow excludes internal source aliases. Wide Removed results use
separate staging frames when their native return slot would exceed the SBF frame limit;
this changes no API result.

Certified flat layouts use a recursive validation walk bounded by the explicit MAX_DEPTH
node budget. Simple containers and leaves finish directly; each remaining recursive call
consumes one depth unit. Arbitrary layouts retain the iterative MAX_DEPTH frame array,
with descriptor, region, next child and traversal state in each frame. Fixed-stride
collections of elements whose encodings admit every bit pattern can validate their element
bytes by checking length alone. Restricted leaves, including bool and floats, require
domain checks. Fixed enum elements require tag admission and validation of the active
payload. UTF-8 payloads are checked. Counts with zero-byte variable elements remain
bounded by
the directory byte extent, with the one-element elision handled separately. Descriptors
are finite, acyclic, and validated at schema construction. The depth-8/16,
narrow, medium and wide SBF stack matrix remains mandatory for both allocation policies.

## Physical splice and publication

The equations below describe valid-root movement and strict raw planning. Lazy mutable
routes can check source words as they consume them under sticky poison, as specified
above; they do not gain a complete partition certificate.

Suppose a selected exact region is `[a,b)`, old used end U, replacement length L, and
`d=L-(b-a)`.

```text
new_used = U + d
for each ancestor from leaf parent to root:
    for each stored end whose child ordinal >= the selected child:
        planned_end = old_end + d
    check every planned end's representability/extent and the changed run's joins
# Last implicit ends are derived from the parent's changed extent.
if d > 0: grow storage before taking the destination slice
memmove(source=[b,U), destination=b+d)  # One root suffix move.
encode replacement into [a,a+L)
patch planned ancestor runs; write new_used; clear [new_used,U) if d < 0
# Only now attempt optional physical truncation.
```

All ancestor directories precede the selected child's payload, so their word locations
stay fixed for this edit. Every ancestor receives the same total d, which includes any
changed table bytes inside the replaced region. Descendants of moved untouched subtrees
require no repair. Replacing equal-length content does no suffix move and writes no
unchanged boundary/count words.

`records[1].name = "longer"` resolves root field 2, list index 1, and Record field 0.
Growing the name by d moves `[old_name_end,U)` once. It increments Record's stored name
end, the records list's stored ends from item 1 onward except its implicit terminal end,
and the root's stored ends from records onward. Fixed authority, counter and limits bytes are
unchanged. Internal offsets inside later records, balances, labels, and List<u8> remain
byte-identical after relocation.

Str set is one replacement, never clear followed by push. Str append inserts at its
current end, preserving the prefix through coordinate-based movement; it does not retain
a source slice across the move. Option set replaces its complete `[tag][payload]`
region. Editing Some's child adds `Step::Variant(1)`; selecting it on None returns
`MissingValue` before writing.

A variable enum child selection adds `Step::Variant(tag)`. Its span begins after the tag,
so child work leaves the tag byte unchanged. Whole enum `set` is one replacement of the
exact tagged region. On a size change it moves the following root suffix at most once,
patches ancestor ends, publishes used_len last, and clears the newly vacated suffix on
shrink. An equal-size switch, including one to a different tag, moves no suffix and
writes no unchanged directory, count or used-length words. Neither form implicitly trims
storage.

### Fixed list and fixed map edits

Derive emits each fixed field's packed offset and width. Pure fixed-struct chains sum
constant offsets. A root scalar set checks state, discriminator, `12 <= used <=
capacity`, sufficient fixed-prefix extent and destination bounds, then performs the
bounded canonical write. A fixed-only root also requires its exact root size. Zero-delta
fixed-prefix writes need no unrelated variable directories, ancestor patches or general
plan. Dynamic collection indices, Option tags and variable-enum variant tags still use the
local resolver (native fixed enums do not support child projection); fixed field offsets
are constant relative to the selected record. Preserve setter names, receivers, chaining
and errors. Prove equality with generic edits on well-formed input.
After the bounded destination checks, fixed enum, bool and float setters can overwrite
invalid old encodings. The new encoding remains canonical. Admission failures preserve
the full supplied buffer.

A fixed list has element width q and element i starts at `b+4+i*q`. Inserting at i
shifts `[element_start,U)` right by q, writes q bytes, updates count, ancestor runs, and
used_len. Removing shifts `[element_end,U)` left by q after copying its fixed return
value, then updates metadata and clears the vacated root tail. Map entries use
`q=W+S(V)` and the same whole-entry movement. Map value replacement has zero size delta
and leaves keys untouched.

Fixed list `set` validates the complete replacement and writes only that element.
Truncate removes the suffix of elements as one contiguous deletion. Clear writes an
empty count and removes the entire old data area in one operation. Repeated remove loops
are not the implementation of truncate/clear.

### Indexed insertion, including a nested insert

Use b for the selected container start, P for its old payload start, E for its old
container end, and U for the root used end. Insertion ordinal i has old payload offset
p, with p=s for append. New value length is L. The directory grows by t: four bytes for
a nonempty variable list, zero for an empty variable list, and W+4 for a variable map.
Total root delta is `d=t+L`.

Partition the old bytes:

```text
[header][directory D][payload prefix A][payload suffix B][outer suffix O]
                     P              P+p              E              U
```

The required order is:

```text
preflight D, p, L, t, d, ancestor patches and capacity
resize physical storage if U+d exceeds it
1. memmove([P+p,U), P+p+d)   # B and O move together once, right to left semantically.
2. memmove([P,P+p), P+t)     # A moves right only by the directory growth.
3. shift the necessary D suffix right by one directory slot
4. write the new value at P+t+p, and write/adjust the local directory
5. count++, patch ancestors by d, used_len=U+d
```

Move 1 protects all old bytes needed by B/O before move 2 can overlap their old
locations. Move 2 protects A before the enlarged directory overwrites its old start. The
final directory move has sources below old P; payload moves have not overwritten those
sources. Each memmove uses old-source overlap semantics. No ancestor repeats the root
suffix move. Appending still moves A by t, including the entire existing payload when
the directory grows.

For a variable list, let `e[j]` denote the old cumulative end, including the synthesised
terminal `e[n-1]=s`. The new stored ends, for `0 <= j < n`, are:

```text
j < i:  e[j]
j == i: p+L
j > i:  e[j-1]+L
```

For append i=n, all j satisfy j<i; the final new stored end is the old implicit terminal
s. For n=0 there is no directory word to write. For interior insertion, shift old stored
words `[i,n-1)` to `[i+1,n)` before overwriting end i, then add L to the moved words.
Earlier words remain unchanged. The count 1 to 2 transition synthesises its first stored
end correctly for both prepend and append.

For a variable map, shift key/end records `[i,n)` right one record. New record is
`(encoded_key,p+L)`. Add L to ends in moved records. Earlier records retain their ends.
The full terminal end remains stored, including when the inserted value is empty.
Directory keys and ends may be synthesised during movement after protecting their old
sources. The encoder receives a disjoint value-only destination; it cannot overwrite the
directory. Count, ancestor ends and used length remain unpublished until finish, and the
root stays poisoned throughout the intermediate state.

A nested insertion is this same operation with ancestor patch runs added during
preflight. It never invokes a flat resizer once per ancestor.

### Indexed removal and shrink ordering

Let the removed payload be `[P+p,P+p+L)`. Directory shrink amount t is four bytes for a
variable list with n>=2, zero for n=1, and W+4 for a variable map. Total removed bytes
are `d=t+L`.

```text
preflight all ranges, local ends, ancestor reductions, and any return copy
1. compact and adjust the directory first, while its old trailing words still exist
2. memmove([P,P+p), P-t)            # Payload prefix A moves left by t.
3. memmove([P+p+L,U), P+p-t)        # B and O move left by t+L once.
4. count--, patch ancestors by -d, used_len=U-d
5. zero [U-d,U); release byte slice; optionally resize storage to U-d
```

Compacting D must precede moving A left, since A's destination can overwrite the old
trailing directory. Moving A first among payload regions cannot overwrite any byte of
the later source `[P+p+L,U)`. Moving the later suffix first could overwrite A's source,
so that reverse ordering is forbidden.

Variable-list removal of a nonfinal item deletes stored end i and shifts later stored
ends left; their values decrease by L. Removing the final item drops the old final
stored end, which becomes the new implicit terminal; no end word is synthesised.
Transitions 2 to 1 and 1 to 0 remove four and zero table bytes respectively. For a
variable map remove the complete key/end record and decrease every following end by L.
Empty values with L=0 still change count/table size.

Variable-list truncate to k<n applies the same two-region shrink with
`t=4*(max(n-1,0)-max(k-1,0))` and removed payload suffix length `s-end(k-1)` (zero
retained payload at k=0). Drop trailing directory words before moving retained payload
left by t, then move O left by total removed size. The retained terminal end becomes
implicit. Clear uses k=0. Variable-map clear replaces the entire region by a zero count.
These operations remain one plan each.

Physical shrink never precedes compaction. A failure leaves the new logical encoding
valid inside larger storage. A later grow must check against the original invocation
window, and the backend must zero re-exposed storage even when it was truncated earlier
in the same invocation.

## Strict raw gateways

The explicit raw interface admits arbitrary certified descriptors and checked plans. Its
complete partition scans and error order remain distinct from lazy typed geometry
checks. No raw destination loan grants typed validity.

`checked_add`/`checked_mul` cover the full usize domain; wire conversion rejects values
above u32::MAX. `checked_delta` covers every i64 delta and accepts only u32 results.
These arithmetic faults have NO_OFFSET. `checked_span` checks wire-end overflow before
parent containment and identifies the start; an empty span at the parent end is valid.
Public Span fields establish no invariant by themselves.

Word gateways check representable exclusive end before slice bounds. Overflow is
ArithmeticOverflow; short input is Truncated, both at the word start. A failed word
write preserves the complete slice; success changes exactly four bytes. Lazy typed
header count arithmetic identifies the count word, while strict detached partition
extent arithmetic retains NO_OFFSET.

`move_bytes` checks source ordering first (InvalidBoundary at `src.start`), then source
containment in the slice (Truncated at `src.start`), destination-end representability in
`u32` (ArithmeticOverflow at `dst`), and destination containment (Truncated at `dst`).
An empty move still checks both positions; positions at the slice end are valid. On
success, `[dst, dst + src.end - src.start)` receives the original source bytes,
including when the ranges overlap. Slice length and every byte outside that destination
remain unchanged; the source is not cleared. Every failure preserves the entire supplied
slice. The slice length itself need not fit `u32`.

The verified `move_bytes` implementation serves both general splices and fixed-map removal.
After the same gateway checks, it uses direct copies for disjoint ranges and bounded,
size-tiered copies for overlap. A buffered copy captures the complete chunk before writing
its destination. Traversal preserves unread source bytes in both overlap directions. Tier
choice does not change the original-source, full-buffer frame, error precedence or
no-unwind contract. Fixed-map removal uses the ordinary tail-removal finish path.

`fixed_region` accepts a checked fixed-kind descriptor iff the supplied length equals
its width, returning `[0,width)`. It checks metadata first, then returns Truncated at
zero for a short slice or InvalidBoundary at the fixed width for trailing bytes.
Variable-kind descriptors return InvalidSchema with NO_OFFSET. `fixed_region` is
geometry-only without reading the tag or leaf bits.

`validate_fixed` checks metadata and requires fixed kind. At a top-level fixed enum, it
uses `partition_enum` for tag and extent precedence, then validates the exact active
payload, if any. At every other root, including a float or a fixed struct, it checks exact
width as `fixed_region` does before checking domains. Fixed struct fields are visited in
packed wire order on exact-width slices. A nested fixed enum checks its tag and active
payload within that slice; a short or overlong enclosing struct fails the enclosing width
check before any field is visited.

Unsigned and signed integers and raw bytes admit every bit pattern at their declared
widths. Bool admits exactly 0 and 1. A non-canonical NaN returns `InvalidFloat` at the
first byte of the float. A fixed enum's undeclared tag returns `InvalidTag` at its tag
byte. For `FixedOption<T>` and padded fixed enums, after width and tag admission the
active payload (bytes `1..1 + w`) is validated first, then inactive trailing padding
(bytes `1 + w..W`) is scanned for zero bytes; any nonzero padding byte returns
`InvalidPadding` at the first nonzero byte. Child errors are rebased once. Variable-kind
descriptors return `InvalidSchema` with NO_OFFSET. The checked descriptor's node budget
bounds the walk; no heap is used.

`Fixed::decode` for `f32`, `f64` and a derived native fixed enum follows the fixed codec
convention: it rejects any slice length unequal to `SIZE` before inspecting the bits or
tag. For wire-sized slices, that error is `Truncated` at the supplied length when short
and `InvalidBoundary` at `SIZE` when trailing bytes are present. With exact width, a
non-canonical NaN returns `InvalidFloat` at zero and
an undeclared enum tag returns `InvalidTag` at zero. A fault in the active enum payload
is relative to the enum region, including the tag byte in the offset.

The top-level enum exception is to the usual width-first check in
[`crates/blubber-core/src/leaves.rs`](crates/blubber-core/src/leaves.rs) (`validate_fixed`),
not to the exact-width nested field convention (`validate_fixed_inner`). `Fixed::decode`
retains the separate length diagnostics in the scalar codec
([`crates/blubber/src/codecs.rs`](crates/blubber/src/codecs.rs), `exact_array` and
`exact_array_error`) and the fixed derive
([`crates/blubber-derive/src/fixed.rs`](crates/blubber-derive/src/fixed.rs), `check_width`).

`partition_option` checks metadata first and rejects a non-Option descriptor with
InvalidSchema and NO_OFFSET. A slice length above `u32::MAX` returns ArithmeticOverflow
with NO_OFFSET; an empty slice returns Truncated at zero. Tags above 1 return InvalidTag
at zero. None requires exactly `[0]`; trailing bytes return InvalidBoundary at one. Some
returns `[1,bytes.len())`, consuming the entire parent-delimited suffix. For a fixed
child, check `1 + width` in `u32` before payload bounds: overflow returns
ArithmeticOverflow with NO_OFFSET, a short payload returns Truncated at one, and
trailing bytes return InvalidBoundary at `1 + width`. Child bit domains and variable-
child structure are checked separately; an empty variable Some payload is a valid
partition, including `Some("")`.

`partition_enum` checks metadata at `MAX_DEPTH` first and rejects a non-enum descriptor
with `InvalidSchema` and NO_OFFSET. A slice length above `u32::MAX` returns
`ArithmeticOverflow` with NO_OFFSET. An empty slice returns `Truncated` at zero. An
undeclared tag returns `InvalidTag` at zero, before any variant-specific extent check.

A declared unit tag requires exactly one byte. Trailing bytes return `InvalidBoundary` at
one. A declared payload tag selects the exact suffix `[1,bytes.len())`. For a fixed child
of width `w`, check `1 + w` in `u32` before payload bounds: overflow returns
`ArithmeticOverflow` with NO_OFFSET, a short payload returns `Truncated` at one, and
trailing bytes return `InvalidBoundary` at `1 + w`. A variable child consumes the entire
suffix, including an empty suffix. Its structure and leaf domains are checked separately.

A successful partition identifies the admitted tag and either no payload or an exact child
span and layout. It does not validate child bytes. Generated reads may dispatch on tags
with a schema-specific match; its admission and fault offsets must agree with the generic
partition on the same layout and bytes.

`validate_utf8` checks the complete parent-delimited string region without a descriptor
or envelope. It rejects slice lengths above `u32::MAX` with ArithmeticOverflow and
NO_OFFSET before scanning. Otherwise it accepts exactly canonical UTF-8: one to four
bytes per Unicode scalar, shortest encodings only, no surrogates, and no values above
U+10FFFF. Empty strings, NUL, BOM and noncharacters are valid. An invalid or incomplete
sequence returns InvalidUtf8 at its leading byte, after the maximal valid prefix,
matching `core::str::from_utf8`'s `valid_up_to()`. No str reference is formed. The
scalar byte checker uses constant space and a strictly decreasing remaining-byte
measure.

`map_key` checks the entire map partition before selecting an ordinal, returning
IndexOutOfBounds with NO_OFFSET for an invalid index. Its nonempty span covers exactly W
encoded bytes in an interleaved entry or key/end record, excluding the value/end word.
Key canonicality, order and child validity are separate. Internal scans reuse one
checked partition instead of rescanning directories for every key.

`validate_map_keys` checks the partition, then scans keys in physical order. Integer and
raw key domains admit every fixed-width pattern. An invalid bool key returns InvalidBool
at its key start before comparing it with its predecessor. Equal adjacent keys return
DuplicateKey; descending keys return UnsortedKeys, both at the later key's start. It
stops at the first key fault and does not validate value bytes. Acceptance is equivalent
to a valid partition with canonical, strictly increasing keys.

`search_map` checks the partition first, then the query's exact W-byte width
(InvalidBoundary with NO_OFFSET), then its bool domain if applicable (InvalidBool with
NO_OFFSET). It does not scan stored key domains or order. Each binary-search probe reads
only a contained key span; at most `1 + floor(log2(count))` probes occur for a nonempty
map and none for an empty map, even with malformed key order. A found ordinal always
identifies equal encoded bytes. Strictly ordered inputs also guarantee exact
presence and the unique absent insertion split. The strict raw search checks its
complete partition before binary search. These read-only gateways preserve all supplied
bytes.

`validate(bytes, layout, max_depth)` accepts an exact subtree without an envelope iff
the complete finite schema relation holds. Check descriptor metadata at MAX_DEPTH first,
then require a requested budget in `1..=MAX_DEPTH` (otherwise DepthExceeded with
NO_OFFSET), then check the slice's u32 wire length. The root consumes one node budget
unit, matching `check_layout`; an active child beyond the requested budget returns
DepthExceeded with NO_OFFSET. None and empty collections consume no child unit. An enum node admits its tag and
immediate extent before visiting any child. A unit has no child visit. A payload variant
visits only its active child, consuming the next depth unit. The general tree walk uses an
active-child relation that takes the bytes into account. Byte-independent child lookup for
struct, list, map and Option layout metadata remains unchanged. A descriptor invalid at
MAX_DEPTH remains InvalidSchema, even if an offending branch is inactive. Each node checks
its entire partition before visiting children. Struct traversal follows packed wire order
(fixed fields, then variable fields); maps check all key domains/order before values.
Relative child faults are rebased once from their absolute frame start; sentinel faults
remain unchanged. Certified flat layouts use recursion bounded by the node budget.
Arbitrary layouts use a fixed MAX_DEPTH array of offset-only frames retaining checked
partitions and next-child ordinals. Neither path allocates, forms string references or
writes bytes; child selection reuses admitted partition geometry. Structural and semantic
traversal share the same verified body. Structural mode omits bool, float and UTF-8 domain
checks and map key-domain and order checks. It still admits Option and enum tags and
immediate extents: those determine which child region, if any, exists. The public gateway
always uses semantic mode.

`partition_struct` checks metadata at MAX_DEPTH and requires a Struct. Its spans
identify the exact fixed prefix, directory, and variable payload relative to the
supplied slice. It rejects slice/header extents above `u32::MAX` with ArithmeticOverflow
and NO_OFFSET before checking truncation. A short fixed prefix returns Truncated at
zero; a short directory returns Truncated at its first incomplete word. Trailing bytes
with no variable fields return InvalidBoundary at `fixed_bytes`. Stored ends are checked
in directory order; the first descending or out-of-payload end returns InvalidBoundary
at its word. Equal ends and empty fields are valid. `struct_variable_field` checks that
entire partition, then selects a variable field by payload ordinal, returning its exact
contained span. An invalid ordinal returns IndexOutOfBounds with NO_OFFSET. These
gateways do not recursively validate child bytes.

`partition_list` checks metadata at MAX_DEPTH and requires a List. It rejects a slice
length above `u32::MAX` with ArithmeticOverflow and NO_OFFSET before reading the count;
a short count returns Truncated at zero. `count` retains the full u32 domain.
`element_width` is Some(width) for fixed-kind elements and None for variable-kind
elements. The directory begins at four; it is empty for fixed elements and has
`4*max(count-1,0)` bytes for variable elements. The payload begins at the directory end
and ends at the supplied slice length. Computed extents above `u32::MAX` return
ArithmeticOverflow with NO_OFFSET before payload/directory truncation. Fixed elements
require exactly `4+count*width` bytes: a short payload returns Truncated at four;
trailing bytes return InvalidBoundary at the expected end. Variable count-zero lists
require exactly four bytes; any payload returns InvalidBoundary at four. A short
directory returns Truncated at its first incomplete word. The first descending or out-
of-payload end returns InvalidBoundary at its word. Equal ends and empty variable
elements are valid; first and last boundaries remain implicit. `list_element` checks the
entire partition before the index, returns IndexOutOfBounds with NO_OFFSET for an
invalid index, and otherwise returns the exact element span contained in that payload.
Child-byte validation remains separate.

`partition_map` checks metadata at MAX_DEPTH and requires a Map. It rejects slice
lengths above `u32::MAX` with ArithmeticOverflow and NO_OFFSET before reading the count;
a short count returns Truncated at zero. Counts and key/value widths retain the full u32
domain. `value_width` is Some(width) for fixed-kind values and None for variable-kind
values. Empty maps require exactly four bytes even when the unused entry stride exceeds
u32; trailing bytes return InvalidBoundary at four. For nonempty maps, checked key-plus-
value/end stride, count-times-stride and four-byte header extents precede truncation
checks; overflow returns ArithmeticOverflow with NO_OFFSET. Fixed maps require exactly
`4+count*(key_width+value_width)` bytes; short entries return Truncated at four,
trailing bytes return InvalidBoundary at the expected end. Their directory is empty at
four, and their payload contains the interleaved key/value entries. Variable maps have
`count*(key_width+4)` directory bytes after the count, followed by the exact value
payload. A short directory returns Truncated at the first incomplete key/end record's
start. Ends are checked in wire order; the first descending or out-of-payload end
returns InvalidBoundary at its word. The stored final end must equal the payload length;
an undersized terminal end identifies its final word. Equal ends and empty variable
values are valid. `map_value` checks the entire partition before the ordinal, returns
IndexOutOfBounds with NO_OFFSET for an invalid ordinal, and otherwise returns its exact
value span, excluding keys and directory bytes. Key domains/order and child-byte
validity remain separate.

`Plan` is non-Clone and non-Copy, and stays private to an exclusive edit. It contains no
account or replacement-value references, backend pointers, or heap allocation. Map plans
borrow the external encoded query key for readiness and key synthesis; other plans use
an empty static key. A plan records a descriptor and path, operation, expected
used, count and table facts, required storage, up to three moves, one local directory
transform, and at most MAX_DEPTH ancestor patch runs. Patch runs describe an offset,
stride, count, and signed delta, not a stack array of every changed boundary. Planning
scans all values to be rewritten and proves every result representable. Applying streams
the same runs without further checked failure. Counts and used_len are individual final
writes.

`InlinePath::new` and `Default` select the root. `push(Step)` appends at most
MAX_DEPTH-1 selectors because the root consumes one depth unit. An overflowing push
returns DepthExceeded with NO_OFFSET, retains the existing prefix, and records a sticky
failure so an ignored error cannot silently select that prefix. Field selectors use
declaration ordinals. Index selects list elements or map values, excluding keys.
`Step::Variant(tag)` selects the payload of the expected tag on Option (without changing
the Option wire contract) and on variable-kind enums. It returns `InvalidSchema` with
NO_OFFSET on fixed-kind enums, including through the raw resolver.

After envelope and containing-path checks, the detached and typed resolvers use the same
order for a variant step:

1. Reject a node kind that does not admit `Step::Variant`, without inspecting that node's tag.
2. On an admitted kind, check the stored tag and immediate extent before checking the requested tag. Report stored-byte faults at their rebased offsets.
3. On Option, only `Step::Variant(1)` is a valid selector. Any other requested tag returns `InvalidSchema`; `Step::Variant(1)` on admitted None returns `MissingValue`. On a variable-kind enum, an undeclared requested tag returns `InvalidSchema`, a different admitted stored tag returns `MissingValue`, and a matching unit returns `MissingValue` because it has no child. Otherwise select the exact payload.

These selector faults have NO_OFFSET. A missing field or index still returns
`IndexOutOfBounds`, and an incompatible selector returns `InvalidSchema`. In particular,
corrupt Option bytes are diagnosed before an invalid requested tag on a `Step::Variant`
applied to that Option; the two resolvers do not differ on that ordering.

`resolve` reads the envelope's used word; `plan_replace` also requires its
explicit used_len to match that word. A short envelope returns Truncated at eight;
used_len below 12, beyond storage, or mismatched with the envelope returns UsedLength at
eight. Storage lengths outside u32 return ArithmeticOverflow with NO_OFFSET. The core
cannot authenticate a discriminator against a schema because Layout contains no
discriminator; the typed layer performs that check. A plan captures the existing eight
discriminator bytes for readiness.

The public detached `resolve`/planner gateways certify metadata and retain their strict
complete-partition/key-order checks and fault precedence. Internal typed resolution uses
CheckedLayout and produces a private `Resolved` trail of node IDs, exact parent/child
spans, header geometry, selected adjacent ends and ancestor patch coordinates. Its local
containment predicate does not establish full partition validity. Planner and Apply
consume that geometry without setter `view()`, list/map preflight or append length/index
retraversals. Each retained editor stores a logical path and resolves current bytes once
per new operation. Neither borrowed byte slices nor allocation addresses survive growth
or cursor advances. Child faults are rebased once. Fixed targets require replacement_len
equal to their declared width, otherwise InvalidBoundary with NO_OFFSET. New content is
validated before apply; a length-only plan cannot establish its validity.

An enum edge in `Trail` records the selected variant's zero-based ordinal in the
certified, tag-sorted variant table. It is not the tag byte or the source declaration
position. The expected tag remains in `Step::Variant(tag)`. The validation walk's
active-child ordinal is separately zero when a payload exists. An enum edge has no
ancestor end word to patch.

Typed ingress coverage includes the expected variant tag. An extent match alone does not
authorise entry to a variant payload.

`Plan::required_storage_len` is max(old_used, new_used), covering the old suffix source
and its new destination. Existing spare need not be retained. Current storage and this
required extent must fit storage_limit; otherwise planning returns Capacity with
NO_OFFSET. Logical extent overflow returns ArithmeticOverflow with NO_OFFSET. Compressed
ancestor runs include all stored ends at or after the selected variable child, including
indexed maps' terminal ends and excluding implicit struct/list terminal ends. Planning
checks every run word's signed addition before returning. All planning and readiness
gateways borrow bytes immutably and preserve the entire buffer on every return.

`plan_list_edit` selects the list itself. Fixed-element insert accepts `0..=count`;
remove/replace require `index < count`. Pop removes the last element or succeeds without
change on an empty list. Truncate keeps `min(requested,count)` elements; clear removes
all elements in one splice. Insert/replace require input_len equal to the fixed element
width; every other operation requires zero. After envelope, capacity and path checks, reject
a non-list with InvalidSchema, then invalid indices with IndexOutOfBounds, then wrong
input lengths with InvalidBoundary. These faults have NO_OFFSET. Growth count or
logical-extent overflow returns ArithmeticOverflow before required-capacity rejection.
Descriptor rules continue to require positive fixed widths.

For fixed-list edits the plan retains the complete list interval and original count,
plus an internal element splice interval. One conditional suffix move covers both
retained elements after that splice and every outer suffix byte. `Plan::removed_span()`
identifies the original complete element for remove/nonempty pop, in account
coordinates; empty pop and other operations return None. The caller copies and validates
any returned fixed value before Apply. The plan retains no value bytes. Detached
planning keeps strict structure/order checks; typed preparation checks touched local
structure, changed words and move ranges, leaving old leaf domains lazy and new input
validation to the encoder.

Variable-element insert and replace accept any input_len, including zero; remove, pop,
truncate and clear require zero input bytes. The complete input encoding must be
validated by the caller. After the same envelope, capacity and path checks, check the ordinal
before input length, count and extent arithmetic. The directory grows by four bytes when
the old count is nonzero and by zero otherwise. The plan captures the old count, payload
start and insertion payload offset; readiness requires those coordinates to match while
accepting compatible changes to other boundaries and payload contents.
required_storage_len includes the enlarged directory and new payload. removed_span is
None. Apply issues only the new element bytes as its destination, then synthesises local
ends and publishes the count at finish. An empty insertion into a count-zero list still
changes the count to one. Indexed replace keeps the count and directory size, adjusts
the selected and later stored ends, and moves the following payload and outer suffix
once by the payload delta. It shares replacement extent planning, ancestor checks and
final publication. Indexed remove/pop capture both selected payload boundaries;
truncate/clear capture the retained prefix and deleted terminal suffix. These operations
subtract both removed payload bytes and the directory reduction from the root extent.
Readiness compares the operation, old/new counts, selected ordinal interval, payload
start, both payload boundaries, table reduction and input length. Compatible unrelated
boundaries remain editable after a fresh partition scan. removed_span returns the exact
old element for remove/nonempty pop, including Some(empty span) for a zero-byte element;
other operations return None. Empty pop and truncate above count preserve every byte.
The caller copies/decodes removed values before apply.

`plan_map_edit` selects a map with fixed-width values. Insert is an upsert: it inserts
an absent key at its sorted position, or replaces only the existing value. Replace on
absence returns MissingKey with NO_OFFSET. Remove on absence succeeds without change.
Clear requires an empty query; other operations require exactly the encoded key width
and a canonical bool query. Insert/replace require input_len equal to the value width;
remove/clear require zero. Envelope, capacity, path and fixed-map-kind checks precede
query checks; stored key domains/order are checked before the query, absence before
input length, and size overflow before required capacity. Stored-key errors use account
coordinates; query, input and absence faults use NO_OFFSET. Empty no-ops do not compute an
unused stride.

Map plans retain an immutable borrow of the external encoded query; subtree and list
plans use an empty static query. They retain no account or replacement-value reference.
Detached readiness repeats query search and checks operation, presence, ordinal, count
and splice geometry; compatible key changes require the fresh search to select that
geometry. Typed Prepared reuses the immediate lookup over unchanged borrowed bytes.
Insert/replace removed_span returns the old value when present; remove returns the
matching old value; clear and absence return None. Copy/decode returned bytes before
Apply. Apply copies the query key for vacant insertion during movement and exposes
exactly the value bytes as destination. Existing keys never enter that destination. The
caller validates new value content before apply. Local typed edits preserve canonical,
unique, sorted keys under initial Rep; they do not certify corrupt key order. Count
publication precedes used_len, and shrink clears the vacated root tail. Variable-value
map operations retain the same value-only loan and exact end publication.

`Plan::check_ready(bytes)` is the read-only readiness gateway. It requires enough
physical storage, replans against current bytes with the captured
descriptor, path, length and capacity policy, then compares discriminator, old and new used
lengths, exact ancestor/target intervals, child ordinals, run geometry, and any captured
collection operation, count and splice. Any incompatibility returns InvalidPlan with
NO_OFFSET. Relocation, spare changes, and same-geometry content changes are compatible;
a plan does not snapshot all payload bytes or directory words. Fresh scans recheck
partition/order and every adjusted word, including compatible sibling-end changes.
Indexed insertions also compare the captured input length, insertion ordinal,
count, payload start, table growth and insertion offset.

A detached plan through `Step::Variant(tag)` rechecks the tag on current storage, even if
two variants have identical payload widths and spans. Incompatibility at the readiness
gateway returns `InvalidPlan` with NO_OFFSET and does not write. A length-only plan or
raw destination loan does not authorise a typed enum write.

The shared precedence applies to both the detached traversal (`select_child`,
`select_variant`) and the flat typed selector (`select_checked_child`) in
[`crates/blubber-core/src/replace_plan.rs`](crates/blubber-core/src/replace_plan.rs).

`begin_apply` consumes the plan, obtains a freshly checked compatible plan for current
storage, and returns an exclusive `Apply` without changing bytes. Every rejection is
InvalidPlan with NO_OFFSET and preserves the entire supplied buffer. Lower
preconditioned helpers remain private; Verus `requires` annotations alone never
constitute a safe public boundary.

Internal `prepare_*` accepts `&mut [u8]` and returns private `Prepared<'a>` owning that
exact borrow and its plan. It permits read-only removed-span inspection, then consumes
itself into phase-0 Apply; it exposes neither mutable bytes nor plan replacement. Save
ghost `B = bytes@` at entry: preparation proves `local_checked(B,p)` and conditional
refinement premises, and planning/inspection prove `bytes@ == B`. The Apply constructor
proves current capacity and all range/patch facts from those premises. Borrowing
excludes mutation; Verus proves byte equality and the phase transition. Capacity-
sufficient typed calls keep this borrow throughout, with no executable readiness replan.
Growth/re-leasing releases it, grows, reacquires bytes, then uses detached readiness to
replan/check geometry. No byte-validity witness crosses resize. Public Plan::check_ready
and begin_apply retain stale-plan rejection, compatible-geometry behaviour and complete
no-write error frames.

`Apply` requires exactly one `move_regions`, exactly one `destination`, then consuming
`finish`. Duplicate or out-of-order use panics before its next write. For subtree/fixed-
list replacements, movement copies the original `[target.end,old_used)` suffix once when
the delta is nonzero and the suffix is nonempty; otherwise it performs no copy. Indexed
insertion follows the ordered moves in the physical-splice section above. Indexed removal, truncate and clear compact
and adjust retained directory words first, then move the retained payload prefix left by
the table reduction, then move the later payload and outer suffix left by the total
reduction. Indexed replacement uses the same splice with no table reduction. Every
operation moves any outer suffix byte at most once. The destination borrow covers
exactly the measured replacement region and prevents another apply method from running
while it remains live. Its encoder must fill and validate the complete encoding; issuing
a mutable slice cannot certify that content.

`finish` streams the checked ancestor runs, writes a changed fixed-entry list/map count,
publishes used_len, then zeros exactly `[new_used,old_used)` on shrink. Indexed
insertions publish their local directory and count before used_len; their total ancestor
delta includes table growth. Indexed shrink splices prepare the directory during
movement and publish count at finish, before used_len and tail clearing. No physical
shrink occurs before compaction or within core. Equal-length subtree/element
replacements write no metadata; fixed-list no-ops also leave every byte unchanged.
Discriminator bytes, preceding nonboundary bytes, moved subtree bytes, and spare beyond
max(old_used,new_used) retain their specified values. No storage resize occurs in core.
Dropping or forgetting an unfinished Apply can leave an incomplete encoding, so the
typed storage owner keeps its poison flag set until finish returns. Every executable helper requires an inventoried contract.

## Errors and offsets

The error type is SDK-independent, Copy, and carries no string or allocation:

```rust
#[non_exhaustive]
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Error {
    Fault { kind: ErrorKind, offset: u32 },
    Program { code: u64 },
}
#[non_exhaustive]
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
#[repr(u16)]
pub enum ErrorKind {
    Truncated = 1, Discriminator = 2, UsedLength = 3,
    ArithmeticOverflow = 4, InvalidBoundary = 5, InvalidBool = 6,
    InvalidUtf8 = 7, InvalidTag = 8, UnsortedKeys = 9,
    DuplicateKey = 10, IndexOutOfBounds = 11, MissingKey = 12,
    MissingValue = 13, Utf8Boundary = 14, Capacity = 15,
    Allocation = 16, DepthExceeded = 17, WrongOwner = 18,
    NotWritable = 19, BorrowConflict = 20, GrowthLimit = 21,
    RentShortfall = 22, Unauthorized = 23, InvalidPayer = 24,
    DuplicateAccount = 25, AlreadyInitialized = 26, Closed = 27,
    Poisoned = 28, InvalidPlan = 29, InvalidSchema = 30,
    WrongVariant = 31, InvalidFloat = 32, InvalidPadding = 33,
}
pub type Result<T> = core::result::Result<T, Error>;
impl Error {
    pub const NO_OFFSET: u32 = u32::MAX;
    pub const fn new(kind: ErrorKind, offset: u32) -> Self;
    pub const fn custom_code(self) -> Option<u32>;
    pub const fn rebase(self, base: u32) -> Self;
}
impl From<ErrorKind> for Error { /* Fault { kind, offset: NO_OFFSET } */ }
```

`From<ErrorKind>` lets application code write `ErrorKind::Unauthorized.into()` and
`.ok_or(ErrorKind::ArithmeticOverflow)?` without spelling an offset.

For Fault, `custom_code = 0xB100 + kind as u32`. Codes are stable and reserved by
applications using this adapter. Program errors preserve the SDK's full u64 conversion,
including native and custom codes; `custom_code` returns None for that variant.
`From<Error> for pinocchio::error::ProgramError` uses the SDK's u64 conversion for
Program and preserves located schema faults as Custom(code). Without an offset, WrongOwner,
BorrowConflict, GrowthLimit, RentShortfall and AlreadyInitialized map to InvalidAccountOwner,
AccountBorrowFailed, InvalidRealloc, AccountNotRentExempt and AccountAlreadyInitialized.
`From<ProgramError> for Error` records the full SDK code.

Offsets identify the first offending account byte: count or header word, directory word,
key start, tag byte, bool byte, first byte of a non-canonical float, or first byte of an
invalid UTF-8 sequence. For API indices, variant expectation mismatches and policy
failures without a byte location use NO_OFFSET. Subtree validators report their own
offsets; callers add the exact region base once with checked arithmetic. Display formats
kind and offset only on request; the hot path never formats a string.

Full validation checks the envelope, then admits each node's partition before visiting its
children in wire order. Maps check key domains and order before visiting values. Within a
tagged partition, an invalid stored tag precedes variant-specific extent faults. A
containing partition or a width-first gateway can fail before the validator reaches that
tag. Lazy routes report faults as they encounter the geometry and domains they check.

`WrongVariant` has custom code `0xB11F`. It is an expectation mismatch after successful
tag and immediate extent admission, not a source-corruption fault. `InvalidTag` retains
code `0xB108` and identifies an undeclared stored tag. `InvalidFloat` has code `0xB120`
and identifies a non-canonical NaN encoding. `InvalidPadding` has code `0xB121` and
identifies a nonzero inactive padding byte in a `FixedOption<T>` or `#[blubber(padded)]`
fixed enum. Both `InvalidFloat` and `InvalidPadding` are source-corruption faults, like
`InvalidBool`: when detected during lazy mutable admission they set sticky poison, even
before the first write. Checked pre-write admission retains its error frame; shared reads
do not set poison. None of these error kinds has a special native SDK error mapping.

The lazy source-fault classification includes `InvalidFloat`, `InvalidPadding`,
`InvalidTag` and `InvalidUtf8`.

The optional `blubber-core/program-error` feature owns the two SDK From implementations
and depends only on the pinned solana-program-error crate. `blubber/pinocchio` enables
it. The SDK reexports this same ProgramError type. SDK-to-u64-to-SDK roundtrips cover
every native variant and all custom u32s, including custom zero. Arbitrary u64 values
remain intact inside Error::Program, but converting a noncanonical code through the SDK
follows its documented fallback to Custom(code as u32); there is no arbitrary-u64 SDK
bijection.

`Error::rebase` performs that addition, preserving Program and NO_OFFSET. If the sum
overflows or equals NO_OFFSET, it returns ArithmeticOverflow without an offset. The
sentinel cannot identify a byte in a region whose exclusive end fits `u32`.

## Storage and runtime adapters

SliceStore retains a plain exclusive slice and exposes at most its original room.
VecStore retains an exclusive Vec, uses fallible reservation and zeroes extensions.
Successful resize preserves all old bytes below the shorter length; failed allocation
preserves bytes/length. Metadata remains observable after closing. Mutable backend
dispatch requires unforgeable writer authority; ordinary callers use root lifecycle
methods.

`reserve(additional)` ensures used_len plus additional physical room with checked
arithmetic. `shrink_to_fit` attempts physical trim after logical compaction. Host
failure returns Ok(false); a commit receipt can retain a trim error. The first commit
attempt closes even when poisoned or given an invalid used length. Closed precedes
Poisoned in state errors. Host completion retains capacity and reports zero
funding and refund. Vec trim allocates, copies and swaps only after successful reservation. Slice
trim reduces exposure within the same loan.

### Runtime headroom and settlement

`Headroom::default() == Headroom::UpTo(0)` in every feature set. Store::new, Funding
conversion and generated scoped helpers use this default.
Existing opening spare can satisfy growth. Additional physical capacity requires
explicit Max, UpTo(n), EnsureSpare(n) (shorthand `EditOptions::with_spare(n)`), or
alloc-only OnDemand. `EnsureSpare(0)` behaves like `UpTo(0)`; for positive `n` on a typed
account open, Blubber inspects `used_len` from the envelope and grows only by the
shortfall beyond existing spare bytes, skipping `resize` when existing spare already
covers `n`.

Max/positive UpTo discover safe SDK-local capacity before taking the exclusive data
guard, using at most 15 rejection-before-write probes. Storage length is the current
guard length. The invocation's original length remains the growth authority through
trim, reopens and CPI. The separate account cap is 10 MiB; the invocation increment is
10,240 bytes. Local SDK acceptance cannot predict shared transaction growth, caller CPI
limits or eager runtime allocation faults.

OnDemand allocates a private copied-handle slot before releasing exclusion, resizes and
reacquires before destructive work. Failed reacquisition closes and terminally poisons
access, even if physical growth already occurred. Each attempt consumes a slot,
including failures. An eight-byte SBF handle is counted before allocator overhead across
all accounts, reopens and handoffs. A no-allocator program cannot select this mode.

Commit consumes the typed root, closes the store and releases its guard. It trims
unused session headroom to the greater of used_len and the retention floor, then
settles rent on the actual physical length. CommitInfo carries used_len, storage_len,
topped_up, refunded and optional shrink_error. Trim failure is diagnostic. Funding
and settlement errors must propagate.

Drop releases the guard without settling rent. It uses the same trim target only
after successful envelope admission or initialisation in this store and while
poison is clear. An unadmitted store can undo speculative opening growth without
reading the header. A poisoned store keeps its physical length. Forgetting a store
can retain the borrow and headroom.

For a resize within the 10 MiB account cap that exceeds the invocation's growth
limit, `OnDemand` returns `RentShortfall` if underfunded and `GrowthLimit` if funded,
while a reserved lease bounded by the invocation's growth limit returns `GrowthLimit`
before checking funding.
Funding checks precede growth/movement. Rent uses the SDK's checked SIMD-0194 quote.
`Store::seed_rent(&mut self, rent: Rent)` injects an already-fetched `Rent` sysvar into a
lease so multi-account instructions can avoid redundant `Rent::get()` syscalls; callers
must pass a genuine `Rent::get()` from the current instruction, and seeding resets the
session's prepaid rent cache. `Store::cached_rent(&self) -> Option<Rent>` returns the
cached `Rent` sysvar once queried or seeded.
Under SIMD-0392, non-growing sessions require the lesser of the current rent quote and
the opening balance in both `Prepaid` and `TopUp`.
On a cluster still using threshold 2.0, the runtime rejects accounts underfunded by the lower quote.
The payer can also be the refund recipient. State and the System Program must
be distinct from both. Required writability, signature, owner and borrow checks
still apply, and scoped options validate account type and refund eligibility
before any speculative headroom resize. An authorised refund recipient receives
at most the current rent quote for the opening length minus the quote for the
actual final length, floored at zero. The refund is capped at the balance above
the final rent minimum. Set `EditOptions::sweep_surplus` to send the entire
balance above that minimum to the recipient. TopUp covers a final deficit with
at most one System transfer. Finish edits before CPI and reload afterward.

Generated helpers include lazy and checked read/edit closures, explicit EditOptions,
`with_edit_checked_options(account, program_id, options, edit)`, unified
`create_with_options(state, program_id, options, init)` accepting `CreateOptions`
(`Funding::Prepaid`, `Funding::TopUp`, or `Funding::TopUpSigned(&PdaPayer)` with optional
`.with_reserve` and `.with_pda_seeds`), and safe closing helpers
`close(account, program_id, destination)` and
`with_close(account, program_id, destination, authorize)`. The checked options helper
validates the complete root before invoking edit and returns `(R, CommitInfo)` after
successful completion. `with_close` authenticates the account (including rejecting
zero-lamport accounts with `ErrorKind::Closed`), validates writable destination rules
(rejecting `state == destination`, `destination == System Program`, and executable
destinations), checks `checked_add`, takes an exclusive borrow, checks the envelope (and
full root under `verify-on-load`), invokes `authorize`, and only on `Ok` zeroes the
12-byte envelope header, drops the borrow guard, closes the account, and credits
`destination`. Creation helpers measure input before System CPI, include the full envelope
and check signer/PDA seeds and aliases (`allocate_account` and `allocate_pda` remain as
deprecated aliases). Targets must be writable, unborrowed, non-executable, System-owned
and have empty data. Existing lamports count towards the rent minimum. Creation uses
`CreateAccountAllowPrefund` for a positive opening balance (or `Funding::Prepaid` with no
payer), and funds only the shortfall, then initialises and commits. Creation is bounded by
the original-length growth window. Larger accounts require a separate runtime allocation
instruction.

## Resource and assurance premises

Every SBF frame must fit 4,096 bytes, including depth-16 paths and wide native values.
Separate non-inlined frames carry large preparation, encoding and removed-value slots.
No unbounded stack directory scratch is used. Work is bounded by actual spans/counts and
certified depth; repeated packed edits can still move quadratic total bytes over a
sequence.

Strict validation admits exactly the independent schema relation. Typed logical
preservation assumes that relation initially and matching new encoders. Physical
containment, progress, error frames and legal destructive-phase no-unwind are separate
obligations on arbitrary admitted byte geometry. Compiler, solver, vstd primitives, SDK
exclusion, runtime transaction semantics and derive/type projection correspondence
remain explicit trust boundaries. Their evidence and limits are in
[ASSURANCE.md](ASSURANCE.md).

Option and enum admission refine one tagged-value relation: a declared tag selects either
unit or one exact active child. Certification covers all branches; the traversal proof
covers only the active branch of an admitted value. The specialised Option path keeps its
own runtime representation. Tagged projection and replacement retain the containment,
fault-order, and byte-frame obligations of the other typed routes. Fixed destination admission
and contiguous staged rewrite do not weaken those obligations.
The staged rewrite must produce the same bytes as per-value replay. The shared
tagged-value preflight must continue to pass the `OptionMut::set` lazy source-poison
regressions in [`crates/blubber/tests/it/source_poison.rs`](crates/blubber/tests/it/source_poison.rs)
(`caller_codec_fault_with_offset_preserves_bytes_and_poison`,
`lazy_option_selection_fault_poisons_before_writes`) for corrupt old bytes.

The compiled enum fixture supplements independent malformed-data, identity and
preservation tests. Existing Format 1 vectors remain unchanged. The acceptance builds must remain at or below 3,840
bytes per frame on both SBF v3 and v0 (enforced via unstripped `.stack_sizes` ELF sections
and the thin-LTO consumer build check in [`benchmarks/budgets.toml`](benchmarks/budgets.toml)),
measured with the variant selector in place, without a per-symbol
ceiling regression or a scalar or checked-path regression. These are build and measurement
gates, not an instruction-wide CU guarantee.
