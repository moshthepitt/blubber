# Guide

You are writing a Solana handler that stores a growable list inside an account and appends to it in place. This guide walks through the quickstart program (`programs/blubber-quickstart/src/lib.rs`) and its Mollusk test (`tests/mollusk/tests/quickstart.rs`), then explains the layout, sizing and funding rules for your own accounts.

If you're deciding whether Blubber fits your program, read the [README](../README.md) and the [performance numbers](performance.md#find-the-numbers). If you're choosing between checked and unchecked loads, read the [trust model](trust-model.md#choose-a-load).

## Create an account

The crates require Rust 1.89.0 or newer. Raising the minimum supported Rust version is a minor version change, never a patch release. Add `blubber` with the `pinocchio` feature:

```bash
cargo add blubber --features pinocchio
```

`blubber` is `no_std` by default and leaves heap allocation off. Pick the feature flags your target needs:

- **`derive` (default)** - Re-exports `#[blubber::account]`, `#[blubber::record]`, `#[derive(blubber::Fixed)]` and the low-level `#[blubber::schema]` macro.
- **`pinocchio`** - Adds `blubber::pinocchio` (`create`, `read`, `edit`, `trim`, `close`, migrations and `_unchecked`/`_with` variants), `Grow`, `Payer`, `PrefixMigration` and `blubber::pinocchio_sdk`.
- **`alloc` (host)** - Enables owned decoded structs (`OwnedSchema`) and JSON schema export (`blubber::meta::export_schema_json`).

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

`#[blubber::account]` generates `QueueInit`, `QueueView`, `QueueEdit`, `QueueFixedMut`, `QueueVarEdit` and `QueueRef` (plus `QueueOwned` when `alloc` is enabled). `QueueInit` borrows strings and slices from the caller - here it takes a 32-byte `Address` and a `&[u64]`.

Next, write the creation handler:

```rust,no_run
use blubber::pinocchio::{self, Payer};
use blubber::pinocchio_sdk::{error::ProgramError, AccountView, ProgramResult};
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
    if !authority.is_signer() {
        return Err(ProgramError::MissingRequiredSignature);
    }
    pinocchio::create::<Queue>(
        state,
        program_id,
        Payer::Signer {
            payer,
            system_program,
        },
        0,
        None,
        QueueInit {
            authority: *authority.address(),
            values: &[],
        },
    )?;
    Ok(())
}
```

In `programs/blubber-quickstart/src/lib.rs`, `process_instruction` takes four accounts in order: the writable queue, the read-only authority signer, the writable payer signer and the System Program. Opcode 0 runs `create` and requires the queue account to sign as well.

Check `authority.is_signer()` before calling `pinocchio::create`, or a caller can record an authority address they don't control. `pinocchio::create` measures `QueueInit`, allocates the 48 bytes an empty `Queue` needs (plus any `reserve` spare bytes), assigns the account to `program_id`, transfers only the rent shortfall from `payer` and writes the header and payload.

Pass `Payer::Prepaid` for zero-payer prefunded accounts, `Payer::Pda` for a System-owned Program Derived Address (PDA) rent payer, a non-zero `reserve` for initial spare bytes, or `Some(pda_seeds)` for PDA state creation; see [Create with PDA payers and spare capacity](recipes.md#create-with-pda-payers-and-spare-capacity).

## Grow the queue

Opcode 1 reads a little-endian `u64` from instruction data and calls `push` with the authority and payer signatures:

```rust,no_run
use blubber::pinocchio::{self, Grow, Payer};
use blubber::pinocchio_sdk::{error::ProgramError, AccountView, ProgramResult};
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
    if !authority.is_signer() {
        return Err(ProgramError::MissingRequiredSignature);
    }
    // 1. Authorise before any resize or rent transfer CPI.
    pinocchio::read_unchecked::<Queue>(state, program_id, |q| {
        if q.authority() != *authority.address() {
            return Err(ErrorKind::Unauthorized.into());
        }
        Ok(())
    })?;
    // 2. Make sure 8 spare bytes (one u64) are free, then push the value in place.
    pinocchio::edit::<Queue>(
        state,
        program_id,
        Grow::Spare {
            bytes: 8,
            payer: Payer::Signer {
                payer,
                system_program,
            },
        },
        |q| q.values().push(value),
    )?;
    Ok(())
}
```

`blubber::pinocchio_sdk` exports `AccountView` and its runtime borrow guard. Owner checks and application authority answer two different questions: Blubber checks that `program_id` owns `state`, while your handler checks that `authority` signed and matches `q.authority()`. Checking `q.authority()` inside `read_unchecked` first means an unauthorised caller fails before any `resize` or rent `Transfer` Cross-Program Invocation (CPI) runs.

Fixed-width fields where every bit pattern is valid (integers, `Address`, `[u16; 4]`) return their value directly (`q.authority()`). Types that reject some bit patterns (`bool`, `f32`, `f64`, `FixedOption`, fixed enums) and every variable-width field (`q.values()?`, `get`) return a `Result` so bad bytes return an error instead of panicking.

`pinocchio::edit` runs a checked load up front, scanning all used bytes before entering your closure. Use `pinocchio::edit_unchecked` only when you know only Blubber has written to the account under this schema; see [Choose a load](trust-model.md#choose-a-load).

Because `create` sized the account to 48 bytes with zero spare bytes, appending one `u64` needs 8 new bytes. `Grow::Spare { bytes: 8, payer }` checks `data_len - used_len`: when spare bytes already cover 8 bytes, Blubber skips both `resize` and `Rent::get()`. When spare is short, Blubber validates the account and payer first, resizes to `used_len + 8`, transfers the net rent deficit from `payer` and runs the closure directly on the account bytes.

SBF is Solana's on-chain bytecode target; v3 is the primary target and v0 stays supported for compatibility. Build the quickstart for SBF v3 and v0 and run the Mollusk smoke tests with:

```bash
bash scripts/reproduce.sh sbf smoke
```

Run `bash scripts/reproduce.sh sbf` to run the full v3 and v0 builds and checks across every SBF program in the repository.

In `tests/mollusk/tests/quickstart.rs`, `creates_and_pushes_with_exact_lengths_and_rent` checks that creating the queue produces 48 bytes, the first push grows it to 56 bytes and the second grows it to 64 bytes, with signer-funded rent and the expected values. The same test checks that a wrong authority returns `Unauthorized` and an empty payer returns `RentShortfall` without changing the account. See [errors and offsets](../SPEC.md#errors-and-offsets) for the runtime error mapping.

## Define a schema

Mark an account root with `#[blubber::account]` and a nested schema with `#[blubber::record]` (or low-level `#[blubber::schema]` when you only want traits and readers without generated edit handles). Account roots must be concrete structs so their layout determines the account discriminator. Nested structs may use type and const generics.

Every schema type is either fixed-width or variable-width, checked at compile time. Fixed-width types pack consecutively at the front of the struct with compile-time byte offsets and no offset table. Variable-width types use an offset table so items can grow or shrink.

| Category | Supported types | Notes |
| --- | --- | --- |
| Fixed-width leaves | `u8`..`u128`, `i8`..`i128`, `bool`, `f32`, `f64`, `Address` | `Address` is 32 bytes. `f32` and `f64` write one standard `NaN` bit pattern and reject any other `NaN` bit pattern on read. |
| Fixed-width arrays | `[T; N]` (`N > 0`): `Fixed` for any `T: Fixed`; `Schema` when every bit pattern of `T` is valid (`T::UNCONSTRAINED`) | Covers `[u8; N]`, `[u16; 4]`, `[Address; 2]`, and `[MyFixedStruct; N]` where every field accepts all bit patterns. Types that validate bit patterns (`bool`, `f32`, `f64`, `FixedOption`, fixed enums) implement `Fixed` only, not `Schema`. |
| Fixed-width composites | `FixedOption<T>`, `#[derive(Fixed)]` structs, `#[derive(Fixed)]` `#[repr(u8)]` enums up to 128 bytes | `FixedOption<T>` zero-pads `None` and rejects non-zero padding with `ErrorKind::InvalidPadding`. Unequal-width fixed enums require `#[blubber(padded)]`. |
| Variable-width types | `Str`, `Option<T>`, `List<T>`, `Map<K, V>`, `#[blubber::record]` structs with variable fields, non-generic `#[blubber::record]` `#[repr(u8)]` enums | `Option<T>` uses a single tag byte for `None`, which makes an enclosing struct or collection variable-width. Enums are nested-only and support unit, single- or multi-field tuple, and struct variants. |
| Not built in | Enum account roots, generic enums, float or `Str` map keys | Pack composite map keys into `[u8; N]`. |

Use `FixedOption<T>` when the inner type is fixed-width and you want to avoid offset-table overhead in a struct, list or map. Use `Option<T>` when the inner type is variable-width or when `None` should occupy only a single tag byte.

In a `Map<K, V>`, keys stay sorted so lookups binary-search the key table without scanning every entry. Map keys must implement `MapKey`, which covers integers, `bool`, `[u8; N]` (`N > 0`) and `Address`. See [Edit disjoint slots and batch updates](recipes.md#edit-disjoint-slots-and-batch-updates) for composite keys packed into `[u8; N]`.

Every nested type counts as one node towards schema depth, and an enum and its variant payload each count as a node. Maximum schema depth is fixed at 16 nodes across all crates with no Cargo feature toggles.

Two account structs in different modules with the same Rust name and identical layout share the default `account:<Name>` namespace and produce the same discriminator. Set an explicit `namespace = "my_program:module:Name"` whenever names can collide, and bump `semantic_epoch` if field meanings swap without changing types. See [Account identity](trust-model.md#account-identity) and [Migrate an account](trust-model.md#migrate-an-account).

Large enum `match` arms can push a handler past Solana's 4,096-byte per-function stack limit (the SBF stack frame), so split heavy variant handlers into `#[inline(never)]` helpers.

## How the bytes are laid out

Every account starts with a 12-byte header (called the envelope in `SPEC.md`): an 8-byte discriminator followed by a 4-byte little-endian `used_len` counting the header plus the root payload. Total physical account length is `storage_len`, and spare capacity is the physical space after `used_len`.

```text
|<------------------ storage_len (physical capacity) ------------------>|
+----------------------+-----------------------+------------------------+
| Header (12 bytes)    | Root payload          | Spare capacity         |
| disc (8) | used (4)  | (used_len - 12 bytes) | (storage_len - used)   |
+----------------------+-----------------------+------------------------+
|<------------- used_len --------------------->|
```

When an edit session opens, Blubber splits the slice into three non-overlapping parts: the 12-byte header, the fixed-width fields at the front (`&mut [u8; FIXED]`), and the variable fields at the end (`&mut [u8]`). Fixed fields read and write straight to memory at compile-time offsets; variable edits go through `blubber_core::splice`.

Fixed-width lists such as `List<u64>` pack items right after a 4-byte little-endian count. Variable-width collections such as `List<Str>` start with a directory - an offset table locating each item. After the 4-byte item count, the table stores one 4-byte relative end offset for each item except the last. The last item needs no end offset because the parent region's boundary already marks where it stops.

Here is how a `List<Str>` changes across the first two appends:

```text
Empty List<Str>:
[ count = 0 (4B) ]

After pushing "old" (3B):
[ count = 1 (4B) ][ "old" (3B) ]
(No end offset: the list's own end marks the end of the payload.)

After pushing "new" (3B):
[ count = 2 (4B) ][ end_0 = 3 (4B) ][ "old" (3B) ][ "new" (3B) ]
```

Appending `"old"` to an empty `List<Str>` adds only its payload bytes. Appending `"new"` after `"old"` adds 7 bytes: 3 bytes for `"new"` and 4 bytes in the offset table to record where `"old"` ends.

Inserting that 4-byte end offset shifts `"old"` forward by 4 bytes. Bytes after the list move by the full 7 bytes, and `blubber_core::splice` updates existing end offsets in enclosing parent fields without adding new offsets there. Verus checks that moving bytes leaves every byte outside the edited range untouched and that failed edits write zero bytes.

## Size and fund an edit

Before an edit grows an account, separate three numbers: spare bytes already sitting after `used_len`, requested spare capacity (`Grow`) and the rent in lamports required for the final physical size.

In the second append above (`"new"` after `"old"`), encoded growth is 7 bytes. Pass `Grow::Spare { bytes: 7, payer }` to `pinocchio::edit`. If the account already has 7 or more spare bytes, Blubber skips both `resize` and `Rent::get()`. If it has 4 spare bytes, Blubber resizes by the 3-byte shortfall and transfers only the rent difference.

`Grow` has two explicit modes:

- **`Grow::None`** - Never resizes and never calls `Rent::get()`. Edits must fit within existing spare bytes.
- **`Grow::Spare { bytes, payer }`** - Ensures at least `bytes` of spare capacity beyond `used_len` before entering your edit closure.

Solana caps an account at 10 MiB and caps growth per invocation at 10,240 bytes above the account's length at invocation entry. Earlier growth of the same account in the same transaction can leave less room.

Before an account exists, `Queue::space(reserve)` is a `const fn` that adds `reserve` to `MIN_ACCOUNT_LEN` with checked arithmetic and returns `Result<usize>`. `Queue::encoded_len_of(&init)` validates a `QueueInit` value and returns the exact byte length its header and initial items will take.

Dropping an edit handle never writes bytes, resizes the account or moves rent. By default, shrinking a collection keeps freed bytes as spare capacity. To trim the physical account down to `used_len` and refund freed rent, call `pinocchio::trim::<Queue>(state, program_id, Some(recipient))` explicitly after your edit.

`Payer::Prepaid` uses existing lamports, `Payer::Signer` transfers any rent deficit from a signing System account, and `Payer::Pda` transfers it from a System-owned PDA. See [Trim and refund rent](recipes.md#trim-and-refund-rent) and [Close an account safely](recipes.md#close-an-account-safely). Every account also works straight on any host `&mut [u8]` slice or `Vec<u8>` - see the runnable example in [`crates/blubber/README.md`](../crates/blubber/README.md#try-it-on-the-host).

## Read an account from a Rust client

When an off-chain Rust client fetches account bytes, `Queue::read(bytes)` doesn't see RPC metadata. Verify the expected account address, program owner and that the account isn't executable before calling `Queue::read`, or an RPC response can feed you bytes from an unrelated account:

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
) -> Option<QueueView<'a>> {
    if address != expected_state || account.owner != program_id || account.executable {
        return None;
    }
    let queue = Queue::read(account.data).ok()?;
    (queue.authority() == expected_authority).then_some(queue)
}
```

`Queue::read` checks the 12-byte header and scans all used bytes against `Queue`'s schema before returning `QueueView`, so bad bytes return an error immediately. For TypeScript clients, export `&[Queue::META]` with `blubber::meta::export_schema_json` (requires `alloc`), generate `schema.ts` with [`blubber-codegen`](../tools/blubber-codegen/README.md) and decode with [`blubber-client`](../clients/typescript/README.md). For Rust indexers such as Carbon or Yellowstone Vixen, see [Index accounts in Carbon or Yellowstone Vixen](recipes.md#index-accounts-in-carbon-or-yellowstone-vixen). See [`blubber-examples`](https://github.com/moshthepitt/blubber-examples) for complete Pinocchio + Blubber programs.

## Fix a version mismatch

Blubber builds on Pinocchio 0.12 and re-exports it as `blubber::pinocchio_sdk`. Import entrypoint macros, `AccountView`, `Address` and CPI types from `blubber::pinocchio_sdk` so your program never links two major versions of Pinocchio.

Rust treats two copies of a crate at incompatible versions as distinct types. Run `cargo tree -d` to spot duplicates. Passing a Pinocchio 0.11 `AccountView` to `blubber::pinocchio::read` fails like this:

```text
error[E0308]: mismatched types
expected `blubber::pinocchio_sdk::AccountView`, found `pinocchio::AccountView`
note: there are multiple different versions of crate `solana_account_view` in the dependency graph
```

Switch your imports to Blubber's re-export:

```rust,no_run
use blubber::pinocchio_sdk::{program_entrypoint, AccountView, Address};
```

If a CPI crate supplies account views, match the same Pinocchio version.

Schema keys use `blubber::Address` (Solana Address 2.x), which matches Pinocchio 0.11 and 0.12 and `solana-pubkey` 4. If another crate hands you a 32-byte pubkey from an older crate version, copy the 32 raw bytes into `blubber::Address`:

```rust
use blubber::Address;

fn from_raw_pubkey(raw: [u8; 32]) -> Address {
    Address::new_from_array(raw)
}
```
