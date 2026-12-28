# Guide

You are writing a Solana handler that stores a growable list inside an account and appends to it in place. This guide walks through the quickstart program (`programs/blubber-quickstart/src/lib.rs`) and its Mollusk test (`tests/mollusk/tests/quickstart.rs`), then explains the schema types, byte layout, sizing and funding rules for your own accounts.

If you're deciding whether Blubber fits your program, read the [README](../README.md) and the [performance guide](performance.md#find-the-numbers). If you're choosing between lazy, path-checked and checked opens, read the [trust model](trust-model.md#choose-a-load).

## Create an account

The crates require Rust 1.89.0 or newer. Raising the minimum supported Rust version is a minor version change, never a patch release. Add `blubber` with the `pinocchio` feature:

```bash
cargo add blubber --features pinocchio
```

`blubber` is `no_std` by default and leaves heap allocation off. Pick the feature flags your target needs:

- **`derive` (default)** - Re-exports `#[blubber::account]`, `#[blubber::record]` (including `(fixed)` and `(fixed, padded)`), and `#[blubber::newtype]`.
- **`pinocchio`** - Adds `blubber::pinocchio` (`create`, `account`, `account_readonly`, `edit_pair`, `Grow`, `Payer`, `StateAuth`, `RefundPolicy`), `blubber::guard`, `blubber::entrypoint!`, and `blubber::pinocchio_sdk`.
- **`alloc` (host)** - Enables host-side JSON schema export (`blubber::export_schema_json`).

First, declare the account schema. An account root (`#[blubber::account]`) covers the whole account; a nested record (`#[blubber::record]`) covers a field or collection item inside it.

```rust
use blubber::prelude::*;

/// An append-only queue of numbers.
#[blubber::account]
pub struct Queue {
    /// Signer allowed to append.
    pub authority: Address,
    /// Values in insertion order.
    pub values: List<u64>,
}
```

`#[blubber::account]` generates four types: `Queue` (marker, constants and slice entry points), `QueueInit<'a>`, `QueueRef<'a>` (`Copy`), and `QueueMut<'a>`. `QueueInit` borrows strings and slices from the caller - here it takes a 32-byte `Address` and a `&[u64]`.

Next, write the creation handler:

```rust,no_run
use blubber::guard;
use blubber::pinocchio::{self, Payer, StateAuth};
use blubber::pinocchio_sdk::{AccountView, ProgramResult};
use blubber::prelude::*;

#[blubber::account]
pub struct Queue {
    pub authority: Address,
    pub values: List<u64>,
}

pub fn create(
    program_id: &Address,
    state: &mut AccountView,
    authority: &AccountView,
    payer: &AccountView,
    system_program: &AccountView,
) -> ProgramResult {
    let signer = *guard::require_signer(authority)?;
    pinocchio::create::<Queue>(
        state,
        program_id,
        Payer::Signer {
            payer,
            system_program,
        },
        0,
        StateAuth::Signer,
        QueueInit {
            authority: signer,
            values: &[],
        },
    )
}
```

In `programs/blubber-quickstart/src/lib.rs`, `blubber::entrypoint!(process_instruction, 4)` wires the zero-heap Pinocchio 0.12 entrypoint and takes four accounts in order: the writable queue, the read-only authority signer, the writable payer signer and the System Program. Opcode 0 runs `create` and requires the queue account to sign (`StateAuth::Signer`).

Always check `guard::require_signer(authority)?` before calling `pinocchio::create`, or a caller can record an authority address they don't control. `pinocchio::create` measures `QueueInit`, allocates the 52 bytes an empty `Queue` needs (16-byte header + 32-byte `authority` + 4-byte list count, plus any `reserve` spare bytes), assigns the account to `program_id`, transfers only the rent shortfall from `payer` and writes the header and payload.

Pass `Payer::Prepaid` for zero-payer prefunded accounts, `Payer::Pda` for a System-owned Program Derived Address (PDA) rent payer, a non-zero `reserve` for initial spare bytes, or `StateAuth::CanonicalPda { seeds }` / `StateAuth::PdaWithBump { seeds_with_bump }` for PDA state creation; see [Create with PDA payers and spare capacity](recipes.md#create-with-pda-payers-and-spare-capacity).

## Grow the queue

Opcode 1 reads a little-endian `u64` from instruction data with `IxCursor` and calls `push` with the authority and payer signatures:

```rust,no_run
use blubber::guard;
use blubber::pinocchio::{self, Grow, Payer};
use blubber::pinocchio_sdk::{AccountView, ProgramResult};
use blubber::prelude::*;

#[blubber::account]
pub struct Queue {
    pub authority: Address,
    pub values: List<u64>,
}

pub fn push(
    program_id: &Address,
    state: &mut AccountView,
    authority: &AccountView,
    payer: &AccountView,
    system_program: &AccountView,
    value: u64,
) -> ProgramResult {
    let signer = *guard::require_signer(authority)?;
    pinocchio::account::<Queue>(state, program_id)
        // 1. Authorise before any resize or rent transfer CPI (enforced at compile time).
        .authorize(|q| guard::require_authority(q.authority(), &signer))?
        // 2. Make sure 8 spare bytes (one u64) are free, then push the value in place.
        .grow(Grow::Spare {
            bytes: 8,
            payer: Payer::Signer {
                payer,
                system_program,
            },
        })?
        .edit(|mut q| q.values().push(value))
}
```

`pinocchio::account` enforces authorise-before-grow at compile time: you can't call `.grow(...)` or `.edit(...)` until `.authorize(...)`, `.authorize_pda(...)` or an explicit `.skip_auth()` succeeds. Owner checks and application authority answer two separate questions: Blubber checks that `program_id` owns `state`, while `.authorize` checks that `authority` signed and matches `q.authority()`.

Fixed-width fields where every bit pattern is valid (integers, `Address`, `[u16; 4]`) return their value directly (`q.authority()`). Types that reject some bit patterns (`bool`, `f32`, `f64`, `FixedOption`, fixed enums, `[bool; N]`) and every variable-width field (`q.values()?`, `get`) return a `Result` so bad bytes return an error instead of panicking.

`.edit` opens lazily (16-byte header check plus checked field access). Use `.edit_verified` when you want a full `O(n)` scan of all used bytes up front; see [Choose a load](trust-model.md#choose-a-load).

Because `create` sized the account to 52 bytes with zero spare bytes, appending one `u64` needs 8 new bytes. `Grow::Spare { bytes: 8, payer }` checks `data_len - used_len`: when spare bytes already cover 8 bytes, Blubber skips both `resize` and `Rent::get()`. When spare is short, Blubber checks the account and payer first, resizes to `used_len + 8`, transfers the net rent deficit from `payer` and runs the closure directly on the account bytes.

SBF is Solana's on-chain bytecode target; v3 is the primary target and v0 stays supported for compatibility. Build the quickstart for SBF v3 and v0 and run the Mollusk smoke tests with:

```bash
bash scripts/reproduce.sh sbf smoke
```

Run `bash scripts/reproduce.sh sbf` to run the full v3 and v0 builds and checks across every SBF program in the repository.

In `tests/mollusk/tests/quickstart.rs`, `creates_and_pushes_with_exact_lengths_and_rent` checks that creating the queue produces 52 bytes, the first push grows it to 60 bytes and the second grows it to 68 bytes, with signer-funded rent and the expected values. The same test checks that a wrong authority returns `Unauthorized` and an empty payer returns `RentShortfall` without changing the account. See [errors and offsets](../SPEC.md#errors-and-offsets) for the runtime error mapping.

## Define a schema

Mark an account root with `#[blubber::account]`, a nested variable struct or `#[repr(u8)]` enum with `#[blubber::record]`, a packed fixed struct or fixed `#[repr(u8)]` enum with `#[blubber::record(fixed)]` (or `#[blubber::record(fixed, padded)]`), and a domain-typed fixed/key wrapper with `#[blubber::newtype]`.

Every schema type is either fixed-width or variable-width, checked at compile time. Fixed-width types pack consecutively at the front of the struct with compile-time byte offsets and no offset table. Variable-width types sit after the fixed prefix.

| Category | Supported types | Notes |
| --- | --- | --- |
| Fixed-width leaves | `u8`..`u128`, `i8`..`i128`, `bool`, `f32`, `f64`, `Address` | `Address` is 32 bytes. `f32` and `f64` write one canonical `NaN` bit pattern and reject any other `NaN` bit pattern on read. |
| Fixed-width arrays | `[T; N]` (`N >= 1`) for **any** `T: Fixed` | Works for `[u8; N]`, `[u16; 4]`, `[Address; 2]`, `[bool; N]`, `[f32; N]`, `[FixedOption<u64>; N]`, and fixed structs/enums. Returns `[T; N]` directly when `T` accepts every bit pattern, or `Result<[T; N]>` otherwise. |
| Fixed-width composites & newtypes | `FixedOption<T>`, `#[blubber::record(fixed)]` structs (concrete or generic), `#[blubber::record(fixed[, padded])]` `#[repr(u8)]` enums up to 128 bytes, `#[blubber::newtype]` | `FixedOption<T>` zero-pads `None` and rejects non-zero padding with `ErrorKind::InvalidPadding`. Unequal-width fixed enums require `padded`. |
| Flat collections | `List<T>` (`FlatList<T>`), `FlatMap<K: FixedKey, V>`, `FlatSet<K: FixedKey>` | Zero extra overhead; ideal for fixed-width items, small variable lists/maps, and `get_disjoint_mut` / `extend_sorted` / `remove_sorted`. |
| Blocked & paged collections | `ChunkedList<T, B = 32>`, `Map<K: Key, V>` (`PagedMap<K, V, P = 2048>`), `Set<K: Key>` (`PagedSet<K, P = 2048>`) | `ChunkedList` cuts rent ~14% on large string lists and batches UTF-8 validation. `PagedMap` and `PagedSet` support **both fixed keys and `Str` keys**, start with 0% page waste under 2 KiB, and promote to a height 1 to 4 B+tree for local 2 KiB page edits. |
| Variable-width records & enums | `Str`, `Option<T>`, `#[blubber::record]` structs, `#[blubber::record]` `#[repr(u8)]` enums | `Option<T>` uses a single tag byte for `None`. Variable enums support unit, single- or multi-field tuple, and struct variants, and generate `as_<variant>_mut()` for in-place editing. |
| Not built in | Enum account roots, generic variable structs/enums, float map keys | Use fixed-width enums inside a wrapper account struct. |

Every nested type counts as one node towards schema depth, up to `MAX_DEPTH = 16`.

Two account structs in different modules with the same Rust name and identical layout share the default `<Name>` namespace and produce the same discriminator. Set an explicit `namespace = "my_program:module:Name"` whenever names can collide. Struct field names and enum variant names are hashed by default (catching accidental swaps like swapping two `u64` fields); add `#[blubber(wire_name = "old_name")]` to keep wire identity during pure Rust renames. See [Account identity](trust-model.md#account-identity).

Large enum `match` arms can push a handler past Solana's 4,096-byte SBF stack frame limit, so split heavy variant handlers into `#[inline(never)]` helpers.

## How the bytes are laid out

Every account starts with a **16-byte header**: an 8-byte discriminator, a 4-byte little-endian `used_len`, a 1-byte wire version, a 1-byte `flags` field (`FLAG_CLOSED` / `FLAG_CPI_LOCK`), and a 2-byte wrapping `edit_gen` counter. Total physical account length is `storage_len`, and spare capacity is the physical space after `used_len`.

```text
|<-------------------- storage_len (physical capacity) -------------------->|
+---------------------------+-----------------------+------------------------+
| Header (16 bytes)         | Root payload          | Spare capacity         |
| disc(8)|used(4)|v|f|gen(2)| (used_len - 16 bytes) | (storage_len - used)   |
+---------------------------+-----------------------+------------------------+
|<--------------- used_len ------------------------>|
```

When an edit opens, Blubber splits the slice into three non-overlapping parts: the 16-byte header, the fixed-width fields at the front, and the variable fields at the end. Fixed fields read and write straight to memory at compile-time offsets; variable edits go through Verus-verified `blubber-core` primitives.

Fixed-width lists (`List<u64>`) pack items right after a 4-byte count. Variable flat lists (`FlatList<Str>`) store a 4-byte relative end offset for every item except the last:

```text
Empty FlatList<Str>:
[ count = 0 (4B) ]

After pushing "old" (3B):
[ count = 1 (4B) ][ "old" (3B) ]

After pushing "new" (3B):
[ count = 2 (4B) ][ end_0 = 3 (4B) ][ "old" (3B) ][ "new" (3B) ]
```

Appending `"old"` to an empty `FlatList<Str>` adds 3 bytes. Appending `"new"` after `"old"` adds 7 bytes: 3 bytes for `"new"` plus 4 bytes in the offset table for `"old"`'s end offset. For larger variable lists, use `ChunkedList<Str>` (2-byte inner offsets in chunks of 32 items); for maps that grow past ~50 entries or need `Str` keys, use `Map<K, V>` (`PagedMap<K, V, 2048>`).

## Size and fund an edit

Before an edit grows an account, separate three numbers: spare bytes already sitting after `used_len`, requested spare capacity (`Grow`), and the rent in lamports required for the final physical size.

Blubber provides typed headroom helpers so you don't have to do manual byte arithmetic:

- `FlatList::<u64>::push_bytes(count)` / `FlatList::<Str>::push_var_bytes(item_len)`
- `ChunkedList::<Str>::push_bytes(item_len)`
- `FlatMap::<Address, u64>::insert_bytes(count)` / `FlatMap::<Address, Str>::insert_var_bytes(val_len)`
- `FlatSet::<Address>::insert_bytes(count)`
- `PagedMap::<Str, u64>::insert_bytes(max_entry_len)` / `PagedMap::<Str, u64>::promote_bytes()`
- `Str::delta_bytes(old_len, new_len)`

`Grow` has two explicit modes:

- **`Grow::None`** - Never resizes and never calls `Rent::get()`. Edits must fit within existing spare bytes.
- **`Grow::Spare { bytes, payer }`** - Ensures at least `bytes` of spare capacity beyond `used_len` before entering your edit closure, skipping both `resize` and `Rent::get()` whenever existing spare bytes suffice.

Solana caps an account at 10 MiB and caps growth per invocation at 10,240 bytes above the account's length at invocation entry.

Before an account exists, `Queue::space(reserve)` is a `const fn` returning `Result<u32>` (`MIN_ACCOUNT_LEN + reserve`), and `Queue::encoded_len_of(&init)` returns the exact byte length its 16-byte header and initial items will take.

Dropping an edit handle never writes bytes, resizes the account or moves rent. Shrinking a collection keeps freed bytes as spare capacity. To shrink down to `used_len` and refund rent safely, call `.trim(RefundPolicy::IfRentExempt(recipient))` explicitly; see [Trim and refund rent](recipes.md#trim-and-refund-rent) and [Close an account safely](recipes.md#close-an-account-safely).

## Read an account from a Rust client

When an off-chain Rust client fetches account bytes, `Queue::open_verified(bytes)` doesn't see RPC metadata. Verify the expected account address, program owner and that the account isn't executable before calling `Queue::open_verified`:

```rust
use blubber::prelude::*;

#[blubber::account]
pub struct Queue {
    pub authority: Address,
    pub values: List<u64>,
}

pub struct RpcAccount<'a> {
    pub owner: Address,
    pub executable: bool,
    pub data: &'a [u8],
}

pub fn read_queue<'a>(
    address: Address,
    expected_state: Address,
    program_id: Address,
    expected_authority: Address,
    account: &'a RpcAccount<'a>,
) -> Option<QueueRef<'a>> {
    if address != expected_state || account.owner != program_id || account.executable {
        return None;
    }
    let queue = Queue::open_verified(account.data).ok()?;
    (queue.authority() == expected_authority).then_some(queue)
}
```

`Queue::open_verified` validates the 16-byte header and scans all used bytes against `Queue`'s schema before returning `QueueRef`. For TypeScript clients, export `&[Queue::EXPORT]` with `blubber::export_schema_json` (requires `alloc`), generate `schema.ts` with [`blubber-codegen`](../tools/blubber-codegen/README.md) and decode with [`blubber-client`](../clients/typescript/README.md). For Rust indexers such as Carbon or Yellowstone Vixen, see [Index accounts in Carbon or Yellowstone Vixen](recipes.md#index-accounts-in-carbon-or-yellowstone-vixen).

## Fix a version mismatch

Blubber builds on Pinocchio 0.12 and re-exports it as `blubber::pinocchio_sdk`. Declare your program entrypoint with `blubber::entrypoint!` and import `AccountView`, `Address` and CPI types from `blubber::pinocchio_sdk` so your program never links two incompatible versions of Pinocchio.

Rust treats two copies of a crate at incompatible versions as distinct types. Run `cargo tree -d` to spot duplicates. Switch your imports to Blubber's re-export:

```rust,no_run
use blubber::pinocchio_sdk::{AccountView, Address, ProgramResult};
```

Schema keys use `blubber::Address` (Solana Address 2.x). If another crate hands you a 32-byte pubkey from an older crate version, copy the 32 raw bytes into `blubber::Address`:

```rust
use blubber::Address;

fn from_raw_pubkey(raw: [u8; 32]) -> Address {
    Address::new_from_array(raw)
}
```
