# Guide

Build a Solana handler that stores a growable list inside an account and edits it in place. This guide walks through [`programs/blubber-quickstart/src/lib.rs`](../programs/blubber-quickstart/src/lib.rs) and [`tests/mollusk/tests/quickstart.rs`](../tests/mollusk/tests/quickstart.rs), then covers schema types, byte layout, sizing and funding.

For benchmarks and compute budgets, see [`benchmarks/CU.md`](../benchmarks/CU.md) and [`benchmarks/COMPARE.md`](../benchmarks/COMPARE.md). For open modes and safety rules, read [`docs/trust-model.md`](trust-model.md#choose-an-open-mode).

## Create an account

Add `blubber` with the `pinocchio` feature (Rust 1.89+):

```bash
cargo add blubber --features pinocchio
```

`blubber` is `no_std` by default with heap allocation off. Pick the feature flags your target needs:

- **`derive` (default)** - Re-exports `#[blubber::account]`, `#[blubber::record]` (including `(fixed)` and `(fixed, padded)`), and `#[blubber::newtype]`.
- **`pinocchio`** - Adds `blubber::pinocchio` (`create`, `account`, `account_readonly`, `edit_pair`, `Grow`, `Payer`, `StateAuth`, `RefundPolicy`), `blubber::guard`, `blubber::entrypoint!`, and `blubber::pinocchio_sdk`.
- **`alloc` (host)** - Enables host-side JSON schema export (`blubber::export_schema_json`).

Mark an account root with `#[blubber::account]` and nested fields or items with `#[blubber::record]`. `#[blubber::account]` generates `Queue` (constants and byte-slice entry points), `QueueInit<'a>` (borrowed creation input), `QueueRef<'a>` (`Copy` reader), and `QueueMut<'a>` (in-place editor):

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

In [`programs/blubber-quickstart/src/lib.rs`](../programs/blubber-quickstart/src/lib.rs), `blubber::entrypoint!(process_instruction, 4)` wires the zero-heap Pinocchio 0.12 entrypoint for `[state, authority, payer, system_program]`. Always check `guard::require_signer(authority)?` before calling `pinocchio::create` so a caller cannot record an authority they do not control.

`pinocchio::create` measures `QueueInit`, allocates 52 bytes (16-byte header + 32-byte `authority` + 4-byte list count, plus any `reserve` spare bytes), assigns `state` to `program_id`, transfers only the rent shortfall from `payer` and writes the initial bytes.

For prepaid accounts (`Payer::Prepaid`), PDA (program-owned address) rent payers (`Payer::Pda`), initial spare bytes, or PDA state creation (`StateAuth::CanonicalPda` / `StateAuth::PdaWithBump`), see [Create with PDA payers and spare capacity](recipes.md#create-with-pda-payers-and-spare-capacity).

## Grow the queue

Opcode 1 reads a little-endian `u64` with `IxCursor` and appends it to `values`:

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
        .authorize(|queue| guard::require_authority(queue.authority(), &signer))?
        .grow(Grow::Spare {
            bytes: 8,
            payer: Payer::Signer {
                payer,
                system_program,
            },
        })?
        .edit(|mut queue| queue.values().push(value))
}
```

`pinocchio::account` enforces authorise-before-grow at compile time: `.grow(...)` and `.edit(...)` won't compile until `.authorize(...)`, `.authorize_pda(...)` or `.skip_auth()` succeeds. Blubber checks that `program_id` owns `state`, while `.authorize` checks that `authority` signed and matches `queue.authority()`.

Fixed-width fields where every bit pattern is valid (integers, `Address`, `[u16; 4]`) return their value directly (`queue.authority()`). Types that reject some bit patterns (`bool`, `f32`, `f64`, `FixedOption`, fixed enums, `[bool; N]`) and all variable-width fields return `Result` so bad bytes return an error instead of panicking.

`.edit` uses a lazy open (16-byte header check plus checked field access). Use `.edit_verified` to scan all used bytes up front; see [Choose an open mode](trust-model.md#choose-an-open-mode).

`Grow::Spare { bytes: 8, payer }` checks `data_len - used_len`. When 8 spare bytes are already free, Blubber skips both `resize` and `Rent::get()`. Otherwise it resizes to `used_len + 8`, transfers the net rent deficit from `payer` and runs the closure on the account bytes.

Build the quickstart for Solana and run the Mollusk smoke tests (verifying exact 52/60/68-byte lengths, rent, `Unauthorized` and `RentShortfall`):

```bash
bash scripts/reproduce.sh sbf smoke
```

Run `bash scripts/reproduce.sh sbf` to check every SBF program in the repository. See [errors and offsets](../SPEC.md#errors-and-offsets) for the runtime error mapping.

## Define a schema

Use `#[blubber::account]` for an account root, `#[blubber::record]` for a nested variable struct or `#[repr(u8)]` enum, `#[blubber::record(fixed)]` (or `(fixed, padded)`) for a packed fixed struct or fixed enum, and `#[blubber::newtype]` for a domain-typed wrapper.

Fixed-width fields pack at the front of the struct at compile-time byte offsets (fixed prefix). Variable-width fields sit after the fixed prefix.

| Category | Supported types | Notes |
| --- | --- | --- |
| Fixed-width leaves | `u8`..`u128`, `i8`..`i128`, `bool`, `f32`, `f64`, `Address` | `Address` is 32 bytes; `f32`/`f64` write one standard `NaN` and reject others. |
| Fixed-width arrays | `[T; N]` (`N >= 1`) for any `T: Fixed` | Works for any fixed element; returns `Result` only when some bytes are invalid. |
| Fixed composites & newtypes | `FixedOption<T>`, `#[blubber::record(fixed[, padded])]` structs/enums (<= 128 B), `#[blubber::newtype]` | `FixedOption` zero-pads `None` and checks padding; unequal fixed enums require `padded`. |
| Flat collections | `List<T>` (`FlatList<T>`), `FlatMap<K: FixedKey, V>`, `FlatSet<K: FixedKey>` | Zero extra overhead; supports `get_disjoint_mut`, `extend_sorted` and `remove_sorted`. |
| Blocked & paged collections | `ChunkedList<T, B = 32>`, `Map<K: Key, V>` (`PagedMap`), `Set<K: Key>` (`PagedSet`) | `ChunkedList` trims string rent ~14%; `Map`/`Set` add `Str` keys and local edits. |
| Variable records & enums | `Str`, `Option<T>`, `#[blubber::record]` structs and `#[repr(u8)]` enums | `Option<T>` uses 1 byte for `None`; enums generate `as_<variant>_mut()` for edits. |
| Not built in | Enum account roots, generic variable structs/enums, float map keys | Wrap fixed enums inside an account struct instead. |

Schema nesting depth is capped at `MAX_DEPTH = 16`. Two account structs in different modules with the same name and layout produce the same discriminator (8-byte account type tag) unless you set `namespace = "my_program:module:Name"`. Field and variant names are hashed by default; add `#[blubber(wire_name = "old_name")]` to keep stored identity across pure Rust renames. See [Account identity](trust-model.md#account-identity).

Large enum `match` arms can exceed Solana's 4 KiB stack limit, so move heavy variant handlers into `#[inline(never)]` helpers.

## How the bytes are laid out

Every account starts with a **16-byte header**, followed by the payload (`used_len - 16` bytes) and any spare bytes (`storage_len - used_len`):

```text
| type tag (8) | used_len (4) | ver (1) | flags (1) | edit_count (2) | payload ... | spare bytes ... |
|<------------------------- used_len --------------------------------------------->|
```

When an edit opens, Blubber splits the slice into the 16-byte header, the fixed prefix, and the variable fields. Fixed fields read and write directly at compile-time offsets; variable edits run through Verus-proved `blubber-core` primitives.

`List<u64>` packs items right after a 4-byte count. `FlatList<Str>` stores a 4-byte relative end offset for every item except the last:

```text
Empty:               [ count = 0 (4B) ]
After push("first"): [ count = 1 (4B) ][ "first" (5B) ]
After push("next"):  [ count = 2 (4B) ][ end_0 = 5 (4B) ][ "first" (5B) ][ "next" (4B) ]
```

Appending `"next"` after `"first"` adds 8 bytes: 4 bytes for `"next"` plus 4 bytes for `"first"`'s end offset. Use `ChunkedList<Str>` for larger string lists (2-byte offsets in 32-item chunks) and `Map<K, V>` (`PagedMap`) for maps past ~50 entries or with `Str` keys.

## Size and fund an edit

Use Blubber's typed spare-byte helpers instead of hand-calculating growth:

- `FlatList::<u64>::push_bytes(count)` / `FlatList::<Str>::push_var_bytes(item_len)`
- `ChunkedList::<Str>::push_bytes(item_len)`
- `FlatMap::<Address, u64>::insert_bytes(count)` / `FlatMap::<Address, Str>::insert_var_bytes(val_len)`
- `FlatSet::<Address>::insert_bytes(count)`
- `PagedMap::<Str, u64>::insert_bytes(max_entry_len)` / `PagedMap::<Str, u64>::promote_bytes()`
- `Str::delta_bytes(old_len, new_len)`

`Grow` has two modes:

- **`Grow::None`** - Never resizes and never calls `Rent::get()`. Edits must fit in existing spare bytes.
- **`Grow::Spare { bytes, payer }`** - Ensures at least `bytes` spare bytes after `used_len`, skipping `resize` and `Rent::get()` whenever existing spare bytes are enough.

Solana caps accounts at 10 MiB and growth at 10,240 bytes per instruction. Before creation, `Queue::space(reserve)` (`const fn`) and `Queue::encoded_len_of(&init)` compute exact sizes. Dropping a handle or shrinking a collection never resizes the account or moves rent; call `.trim(RefundPolicy::IfRentExempt(recipient))` or `.close(recipient)` explicitly ([recipes](recipes.md#trim-and-refund-rent)).

To decode accounts off-chain in Rust clients, Carbon/Vixen indexers, or TypeScript, see [Read and index accounts in Rust or TypeScript](recipes.md#read-and-index-accounts-in-rust-or-typescript).

## Fix a version mismatch

Blubber builds on Pinocchio 0.12 and re-exports it as `blubber::pinocchio_sdk`. Declare entrypoints with `blubber::entrypoint!` and import `AccountView`, `Address` and CPI (cross-program call) types from `blubber::pinocchio_sdk` so `cargo tree -d` shows no duplicate Pinocchio versions:

```rust,no_run
use blubber::pinocchio_sdk::{AccountView, Address, ProgramResult};
```

Schema keys use `blubber::Address` (Solana Address 2.x). Convert a 32-byte pubkey from an older crate via raw bytes:

```rust
use blubber::Address;

fn from_raw_pubkey(raw: [u8; 32]) -> Address {
    Address::new_from_array(raw)
}
```
