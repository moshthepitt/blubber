# Guide

Build a Solana handler that stores a growable list inside an account and edits it in place. This guide walks through [`programs/blubber-quickstart/src/lib.rs`](../programs/blubber-quickstart/src/lib.rs) and [`tests/mollusk/tests/quickstart.rs`](../tests/mollusk/tests/quickstart.rs), then covers schema types, byte layout, sizing and funding.

For benchmarks and compute budgets, see [`benchmarks/CU.md`](../benchmarks/CU.md) and [`benchmarks/COMPARE.md`](../benchmarks/COMPARE.md). For open modes and safety rules, read [`docs/trust-model.md`](trust-model.md#choose-an-open-mode).

## Create an account

Add `blubber` with the `pinocchio` feature (Rust 1.89+):

```bash
cargo add blubber --features pinocchio
```

`blubber` is `no_std` by default with heap allocation off. Pick the feature flags your target needs:

- **`derive` (default):** Re-exports `#[blubber::account]`, `#[blubber::record]` (including `(fixed)` and `(fixed, padded)`), and `#[blubber::newtype]`.
- **`pinocchio`:** Adds `blubber::pinocchio` (`create`, `open`, `read`, `verify`, `cpi_locked`, `Handle`, `Payer`), `blubber::guard`, `blubber::entrypoint!`, and `blubber::pinocchio_sdk`.
- **`alloc` (host):** Enables host-side JSON schema export (`blubber::export_schema_json` and `blubber::export_schema_json_with_types`) and `Schema::encode_vec`.

Mark an account root with `#[blubber::account]` and nested fields or items with `#[blubber::record]`. `#[blubber::account]` generates `Queue` (constants and byte-slice entry points), `QueueInit<'a>` (borrowed creation input), `QueueRef<'a>` (`Copy` reader), and `QueueMut<'a>` (in-place editor):

```rust,no_run
use blubber::guard;
use blubber::pinocchio::{self, Payer};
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
    let _handle = pinocchio::create::<Queue>(
        state,
        program_id,
        Payer::Signer {
            payer,
            system_program,
        },
        0,
        None,
        QueueInit {
            authority: signer,
            values: &[],
        },
    )?;
    Ok(())
}
```

In [`programs/blubber-quickstart/src/lib.rs`](../programs/blubber-quickstart/src/lib.rs), `blubber::entrypoint!(process_instruction, 4)` wires the zero-heap Pinocchio 0.12 entrypoint for `[state, authority, payer, system_program]`. Always check `guard::require_signer(authority)?` before calling `pinocchio::create` so a caller cannot record an authority they do not control.

`pinocchio::create` measures `QueueInit`, allocates 52 bytes (16-byte header + 32-byte `authority` + 4-byte list count, plus any `reserve` spare bytes), assigns `state` to `program_id`, transfers only the rent shortfall from `payer` and writes the initial bytes.

For prepaid accounts (`Payer::Prepaid`), PDA (program-owned address) rent payers (`Payer::Pda`), initial spare bytes, or PDA state creation (`Some(&[b"seed"])`), see [Create with PDA payers and spare capacity](recipes.md#create-with-pda-payers-and-spare-capacity).

## Grow the queue

Opcode 1 reads a little-endian `u64` with `IxCursor` and appends it to `values`:

```rust,no_run
use blubber::guard;
use blubber::pinocchio::{self, Payer};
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
    let mut handle = pinocchio::open::<Queue>(state, program_id, |queue| {
        guard::require_authority(queue.authority(), &signer)
    })?;
    handle.reserve(8, Payer::Signer {
        payer,
        system_program,
    })?;
    handle.edit(|mut queue| Ok(queue.values().push(value)?))
}
```

`pinocchio::open` requires an authorization closure before returning a persistent `Handle<'a, A>`, enforcing authorise-before-grow and monotonic `(data_len, edit_gen)` tracking across edits, reservations, trims, and CPI locks. All `Handle` closures use concrete `Result<R, ProgramError>` return types, so you never need manual `-> ProgramResult` annotations. Blubber checks that `program_id` owns `state`, while the auth closure checks that `authority` signed and matches `queue.authority()`.

Fixed-width fields where every bit pattern is valid (integers, `Address`, `[u16; 4]`) return their value directly (`queue.authority()`). Types that reject some bit patterns (`bool`, `f32`, `f64`, `FixedOption`, fixed enums, `[bool; N]`) and all variable-width fields return `Result` so bad bytes return an error instead of panicking.

`handle.edit` uses a lazy open (16-byte header check plus on-demand field validation). Call `handle.verify()?` before editing to scan all used bytes up front; see [Choose an open mode](trust-model.md#choose-an-open-mode).

`handle.reserve(8, payer)` checks `data_len - used_len` (or use `handle.edit_grow(payer, ...)` for automatic elastic growth up to `+10 KiB`). When 8 spare bytes are already free, Blubber skips resizing (and skips `Rent::get()` for `Payer::Prepaid`). Otherwise it resizes to `used_len + 8`, transfers the net rent deficit from `payer`, and commits.

Build the quickstart for Solana and run the Mollusk smoke tests (verifying exact 52/60/68-byte lengths, rent, `Unauthorized` and `RentShortfall`):

```bash
bash scripts/reproduce.sh sbf smoke
```

Run `bash scripts/reproduce.sh sbf` to check every SBF program in the repository. See [errors and offsets](../SPEC.md#errors-and-offsets) for the 33 contiguous error codes (`0xB101`..`0xB121`).

## Define a schema

Use `#[blubber::account]` for an account root, `#[blubber::record]` for a nested variable struct or `#[repr(u8)]` enum, `#[blubber::record(fixed)]` (or `(fixed, padded)`) for a packed fixed struct or fixed enum, and `#[blubber::newtype]` for a domain-typed wrapper.

Fixed-width fields pack at the front of the struct at compile-time byte offsets (fixed prefix). Variable-width fields sit after the fixed prefix.

| Category | Supported types | Notes |
| --- | --- | --- |
| Fixed-width leaves | `u8`..`u128`, `i8`..`i128`, `bool`, `f32`, `f64`, `Address` | `Address` is 32 bytes; `f32`/`f64` write one standard `NaN` and reject others. |
| Fixed-width arrays | `[T; N]` (`N >= 1`) for any `T: Fixed` | Works for any fixed element; returns `Result` only when some bytes are invalid. |
| Fixed composites & newtypes | `FixedOption<T>`, `#[blubber::record(fixed[, padded])]` structs/enums (<= 128 B), `#[blubber::newtype]` | `FixedOption` zero-pads `None` and checks padding; unequal fixed enums require `padded`. |
| Unified collections | `List<T>`, `Map<K: Key, V>`, `Set<K: Key>` | Packed flat layout automatically for fixed types (`get_disjoint_mut`, `extend_sorted`, `remove_sorted`); 32-item chunked layout with compact 2-byte inner offsets automatically for variable types (`Str`, variable records). Uniform `&key` lookup/mutation across fixed keys and `&str`. |
| Variable records & enums | `Str`, `Option<T>`, `#[blubber::record]` structs and `#[repr(u8)]` enums | `Option<T>` uses 1 byte for `None` and edits by value via `set(Some(v))` / `set_some(v)`; enums generate `as_<variant>_mut()` for edits, and also work as standalone typed instruction payloads with `guard::decode_ix` ([recipe](recipes.md#typed-instruction-payloads-with-blubberrecord)). |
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

`List<u64>` (and every fixed-width `List<T>`, `Map<K, V>`, `Set<K>`) packs entries directly after a 4-byte count with zero extra per-item overhead.

Variable collections (`List<Str>`, `Map<Address, Str>`, `Map<Str, u64>`, `Set<Str>`) automatically group up to 32 items per chunk with compact 2-byte inner end offsets (widening to 4-byte offsets if a chunk exceeds 32,767 B):

```text
Empty:                [ count = 0 (4B) ]
After push("first"):  [ count = 1 (4B) ][ chunks = 1 (4B) ][ hdr (2B) ][ "first" (5B) ]
After push("second"): [ count = 2 (4B) ][ chunks = 1 (4B) ][ hdr (2B) ][ end_0 = 5 (2B) ][ "first" (5B) ][ "second" (6B) ]
```

Appending `"second"` (6 bytes) after `"first"` adds 8 bytes: 6 bytes for `"second"` plus 2 bytes for `"first"`'s inner end offset. At 1,000 x 8-byte strings, `List<Str>` uses 10,272 bytes (14% less rent than Borsh and 36% less than Star Frame).

## Size and fund an edit

For elastic variable-sized mutations, prefer `handle.edit_grow(payer, |mut acc| ...)`: it automatically resizes up to Solana's 10 KiB per-instruction growth cap, funds the net rent deficit from `payer`, and preserves pre-reserved spare bytes (`orig_len.max(new_used)`).

When you want explicit upfront capacity (or zero-resize prepaid edits), compute worst-case spare bytes with Blubber's typed helpers and pass them to `handle.reserve(spare, payer)`:

- `List::<T>::entry_bytes(item_len)` (pass `0` for fixed `T`)
- `Map::<K, V>::entry_bytes(key_len, val_len)`
- `Set::<K>::entry_bytes(key_len)`
- `Str::delta_bytes(old_len, new_len)` and `Account::CHUNK_OVERHEAD`

Solana caps accounts at 10 MiB and growth at 10,240 bytes per instruction. Before creation, `Queue::space(reserve)` (`const fn`) and `Queue::encoded_len_of(&init)` compute exact sizes. Dropping a handle or shrinking a collection never resizes the account or moves rent; call `handle.trim(Some(recipient))`, `handle.trim(None)`, `handle.close(recipient)`, or `handle.tombstone(recipient)` explicitly ([recipes](recipes.md#trim-and-refund-rent)).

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
