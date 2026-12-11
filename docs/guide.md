# Guide

You are writing a Pinocchio handler that stores a growable list inside a Solana account and appends to it in place. This guide walks through the quickstart program (`programs/blubber-quickstart/src/lib.rs`) and its Mollusk test (`tests/mollusk/tests/quickstart.rs`), then explains the layout, sizing and funding rules for your own accounts.

If you are deciding whether Blubber fits your program, read the [README](../README.md) and the [performance numbers](performance.md#find-the-numbers). If you are checking load safety or writer history, read the [trust model](trust-model.md#choose-a-load).

## Create an account

The crates require Rust 1.89.0<!-- num:release.rust.minimum --> or newer. Raising the minimum supported Rust version is treated as a minor version change, never a patch release. Add `blubber` 0.3.0<!-- num:release.blubber.version --> with the `pinocchio` feature:

`cargo add blubber@0.3.0 --features pinocchio`<!-- num-code:"cargo add blubber@{{num:release.blubber.version}} --features pinocchio" -->

The crate is `no_std` by default and leaves heap allocation off. The default `derive` feature re-exports `#[blubber::schema]` and `#[derive(blubber::Fixed)]`. Enabling `pinocchio` adds the `AccountView` borrow guards, account creation and closing helpers, sizing options and rent settlement. Enable `alloc` if you need `VecStore`, `OwnedSchema` mirrors or owned values.

First, declare the account schema. A schema describes your fields and how Blubber encodes them. An account root covers the whole account, while a nested schema covers a field or collection item inside it.

<!-- code:schema -->
```rust
use blubber::{Address, List};

/// An append-only queue of numbers.
#[blubber::schema(account)]
pub struct Queue {
    /// Signer allowed to append.
    pub authority: Address,
    /// Values in insertion order.
    pub values: List<u64>,
}
```

`#[blubber::schema(account)]` generates `QueueInit`, `QueueRef` and `QueueMut`. `QueueInit` is the input struct for writing a new account; it borrows strings and slices from the caller, and here takes a 32<!-- num:wire.address.bytes -->-byte `Address` and a `&[u64]`.

Next, write the creation handler:

<!-- code:create -->
```rust
fn create(
    program_id: &Address,
    state: &mut AccountView,
    authority: &AccountView,
    payer: &AccountView,
    system_program: &AccountView,
) -> ProgramResult {
    if !authority.is_signer() {
        return Err(ProgramError::MissingRequiredSignature);
    }
    Queue::create(
        state,
        payer,
        system_program,
        program_id,
        QueueInit {
            authority: *authority.address(),
            values: &[],
        },
    )?;
    Ok(())
}
```

In `programs/blubber-quickstart/src/lib.rs`, `process_instruction` takes four accounts in order: the writable queue, the read-only authority signer, the writable payer signer and the System Program. Opcode 0<!-- num:quickstart.opcode.create --> runs `create` and requires the queue account to sign as well.

Check `authority.is_signer()` before calling `Queue::create`, or a caller can record an authority address they do not control. `Queue::create` measures `QueueInit`, allocates the 48<!-- num:quickstart.queue.empty_bytes --> bytes an empty `Queue` needs, assigns the account to `program_id`, transfers rent from `payer` and writes the header and payload.

`Queue::create` and `Queue::create_pda` preserve any lamports already sitting in an empty System account and top up only the rent shortfall. For prepaid creation without a payer, PDA rent payers, initial spare reserves or PDA seeds, call `Queue::create_with_options` with `CreateOptions`; see [Create with options, PDA payers and spare headroom](recipes.md#create-with-options-pda-payers-and-spare-headroom).

## Grow the queue

Opcode 1<!-- num:quickstart.opcode.push --> reads a little-endian `u64` from instruction data and calls `push` with the authority and payer signatures:

<!-- code:push -->
```rust
fn push(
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
    let signer = *authority.address();
    // This program initializes the queue and is its only writer.
    Queue::with_edit_options(
        state,
        program_id,
        EditOptions::new(Funding::TopUp {
            payer,
            system_program,
        })
        .with_headroom(Headroom::UpTo(8)), // One u64, with no spare bytes at opening.
        |queue| {
            if queue.try_authority()? != signer {
                return Err(ErrorKind::Unauthorized.into());
            }
            queue.values_mut().push(value)
        },
    )?;
    Ok(())
}
```

`blubber::pinocchio_sdk` provides `AccountView` and its runtime borrow guard. `Queue::with_edit_options` checks that `program_id` owns `state`, takes an exclusive borrow, checks the account header and runs the closure on a temporary `QueueMut` editor without decoding the list into a `Vec`.

Owner authentication and authority checks answer two different questions. `with_edit_options` checks that your program owns `state`. Your handler still checks that `authority` signed and matches `queue.try_authority()?`, or any caller can append to someone else's queue.

`try_authority()` and `try_get` return a `Result`, and `try_iter` yields a `Result` per item, so corrupt bytes become an error instead of a panic. On a list or map, `try_get` returns `Ok(None)` when the index or key is absent in valid bytes.

This handler uses a lazy load (`with_edit_options`) because this program creates `Queue` and is its only writer. Switch to a checked load (`with_edit_checked` or `with_edit_checked_options`) when you cannot vouch for every program version that wrote the account; see [Choose a load](trust-model.md#choose-a-load).

Because `create` sized the account to 48<!-- num:quickstart.queue.empty_bytes --> bytes with zero spare bytes, appending one `u64` needs 8<!-- num:quickstart.queue.append_bytes --> new bytes. `Headroom::UpTo(8)` asks the runtime to resize the account by up to 8<!-- num:quickstart.queue.append_bytes --> bytes when the edit opens. `Funding::TopUp` transfers the extra rent from `payer` when the closure commits.

SBF is Solana's on-chain bytecode target; v3 is the primary target and v0 stays supported for compatibility. Build the quickstart for both targets and run its Mollusk tests with:

```bash
bash scripts/reproduce.sh sbf smoke
```

Run `bash scripts/reproduce.sh sbf` to build and test every SBF program in the repository.

In `tests/mollusk/tests/quickstart.rs`, `creates_and_pushes_with_exact_lengths_and_rent` checks that creating the queue produces 48<!-- num:quickstart.queue.empty_bytes --> bytes, the first push grows it to 56<!-- num:quickstart.queue.first_append_bytes --> bytes and the second grows it to 64<!-- num:quickstart.queue.second_append_bytes --> bytes, with signer-funded rent and the expected values. The same test checks that a wrong authority returns `Unauthorized` and an empty payer returns `ProgramError::AccountNotRentExempt` without changing the account. See [errors and offsets](../SPEC.md#errors-and-offsets) for the runtime error mapping.

## Define a schema

Mark an account root with `#[blubber::schema(account)]` and a nested schema with `#[blubber::schema]`. Account roots must be concrete structs so their layout determines the account discriminator. Nested structs may use type and const generics.

Every schema type is either fixed-width or variable-width, checked at compile time. Fixed-width types pack consecutively with no offset directory. Variable-width types use an offset table so items can grow or shrink.

| Category | Supported types | Notes |
| --- | --- | --- |
| Fixed-width leaves | `u8`..`u128`, `i8`..`i128`, `bool`, `f32`, `f64`, `[u8; N]` (`N > 0`), `Address` | `Address` is 32<!-- num:wire.address.bytes --> bytes. `f32` and `f64` write a canonical quiet NaN and reject non-canonical NaN bit patterns. |
| Fixed-width composites | `FixedOption<T>`, `#[derive(Fixed)]` structs, `#[derive(Fixed)]` `#[repr(u8)]` enums up to 128<!-- num:schema.fixed_enum.max_bytes --> bytes | `FixedOption<T>` zero-pads `None` and rejects nonzero padding with `ErrorKind::InvalidPadding`. Unequal-width fixed enums require `#[blubber(padded)]`. |
| Variable-width types | `Str`, `Option<T>`, `List<T>`, `Map<K, V>`, `#[blubber::schema]` structs with variable fields, non-generic `#[blubber::schema]` `#[repr(u8)]` enums | `Option<T>` uses a single tag byte for `None`, which turns an enclosing struct or collection variable-width. Enums are nested-only and support unit, single-field tuple and struct variants with borrowed views. |
| Not built in | `[u64; N]`, `[Address; N]`, enum account roots, generic enums, float or `Str` map keys | Use `List<u64>`, `List<Address>` or a `#[derive(Fixed)]` struct for arrays; pack composite keys into `[u8; N]` for maps. |

Use `FixedOption<T>` when the inner type is fixed-width and you want to avoid directory overhead in a struct, list or map. Use `Option<T>` when the inner type is variable-width or when `None` should occupy only a single tag byte.

In a `Map<K, V>`, keys stay sorted so lookups binary-search the key table without scanning every entry. Map keys must implement `MapKey` (integers, `bool`, `[u8; N]` and `Address`). See [Navigate, prune and model sets or order books](recipes.md#navigate-prune-and-model-sets-or-order-books) for composite keys packed into `[u8; N]`.

Every nested type counts as one node towards schema depth, and an enum and its variant payload each count as a node. Default schema depth is 8<!-- num:schema.default.depth --> nodes. Enable `max-depth-16` to raise the limit to 16<!-- num:schema.depth16.depth --> nodes without changing the encoded bytes. Enable `verify-on-load` or `max-depth-16` only in final program crates, never in libraries, because Cargo unifies features across dependencies.

Two account structs in different modules with the same Rust name and identical layout share the default `account:<Name>` namespace and produce the same discriminator. Set an explicit `namespace = "my_program:module:Name"` whenever names can collide, and bump `semantic_epoch` if field meanings swap without changing types. See [Account identity](trust-model.md#account-identity) and [Migrate an account](trust-model.md#migrate-an-account).

Large enum `match` arms can push a handler past the 4,096<!-- num:runtime.sbf.stack_frame_bytes -->-byte SBF stack frame limit, so split heavy variant handlers into `#[inline(never)]` helpers.

## How the bytes are laid out

Every account starts with a 12<!-- num:wire.account.header_bytes -->-byte header: an 8<!-- num:wire.account.discriminator_bytes -->-byte discriminator followed by a 4<!-- num:wire.account.used_len_bytes -->-byte little-endian `used_len` counting the header plus the root payload. Total physical account length is `storage_len`, and spare capacity is the physical space after `used_len`.

```text
|<------------------ storage_len (physical capacity) ------------------>|
+----------------------+-----------------------+------------------------+
| Header (12 bytes)    | Root payload          | Spare capacity         |
| disc (8) | used (4)  | (used_len - 12 bytes) | (storage_len - used)   |
+----------------------+-----------------------+------------------------+
|<------------- used_len --------------------->|
```

Fixed-width lists such as `List<u64>` pack items right after a 4<!-- num:wire.list.count_bytes -->-byte little-endian count. Variable-width collections such as `List<Str>` start with a directory, which is an offset table locating each item. After the 4<!-- num:wire.list.count_bytes -->-byte item count, the directory stores one 4<!-- num:wire.list.end_bytes -->-byte relative end offset for each item except the last. The last item needs no end offset because the parent region's boundary already marks where it stops.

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

Appending `"old"` to an empty `List<Str>` adds only its payload bytes. Appending `"new"` after `"old"` adds 7<!-- num:recipe.indexed_append.encoded_growth_bytes --> bytes: 3<!-- num:recipe.indexed_append.payload_bytes --> bytes for `"new"` and 4<!-- num:wire.list.end_bytes --> bytes in the directory to record where `"old"` ends.

Inserting that 4<!-- num:wire.list.end_bytes -->-byte end offset shifts `"old"` forward by 4<!-- num:wire.list.end_bytes --> bytes. Bytes after the list move by the full 7<!-- num:recipe.indexed_append.encoded_growth_bytes --> bytes, and Blubber updates existing end offsets in enclosing parent fields without adding new offsets there. That is why an in-place edit still moves bytes after the edit point. Verus checks that moving bytes leaves every byte outside the destination untouched.

## Size and fund an edit

Before an edit grows an account, separate three numbers: spare bytes already sitting after `used_len`, headroom (extra bytes your handler asks the runtime to reserve) and the rent in lamports required for the final physical size.

In the second append above (`"new"` after `"old"`), encoded growth is 7<!-- num:recipe.indexed_append.encoded_growth_bytes --> bytes. If the account opens with 4<!-- num:recipe.indexed_append.opening_spare_bytes --> spare bytes, you need 3<!-- num:recipe.indexed_append.additional_room_bytes --> more physical bytes, so request `Headroom::UpTo(3)` (see [Grow an indexed string list](recipes.md#grow-an-indexed-string-list)). If 7<!-- num:recipe.indexed_append.host_spare_bytes --> spare bytes are already free, it fits inside the default `Headroom::UpTo(0)`<!-- num-code:"Headroom::UpTo({{num:runtime.headroom.default_bytes}})" -->.

`Queue::with_edit` and `EditOptions::from(funding)` default to `Headroom::UpTo(0)`. Pass `EditOptions` to `with_edit_options` or `with_edit_checked_options` to pick a `Headroom` policy:

- **`Headroom::UpTo(bytes)`** - asks the runtime to grow the account by up to `bytes` when the edit session opens.
- **`Headroom::EnsureSpare(bytes)`** (or `EditOptions::with_spare(bytes)`) - reads `used_len` from the header and grows only by the shortfall needed to reach `bytes` of spare space, skipping `resize` when existing spare already covers it.
- **`Headroom::Max`** - requests the largest growth window the runtime borrow guard allows in this instruction.
- **`Headroom::OnDemand`** - requires `alloc` and a global allocator, resizing mid-edit when a write runs out of room. Without an allocator on Solana, do not use `OnDemand`.

Do not treat `Headroom` as a guarantee that the runtime will grant that many bytes. Solana caps an account at 10<!-- num:runtime.account.max_mib --> MiB and caps growth per invocation at 10,240<!-- num:runtime.invocation.growth_bytes --> bytes above the account's length at invocation entry. Earlier growth of the same account in the same transaction can leave less room.

Before an account exists, `Queue::space(reserve)` is a `const fn` that adds `reserve` to the minimum empty account size. `Queue::encoded_len_of(&init)` validates a `QueueInit` value and returns the exact byte length its header and initial items will take.

Commit finishes a mutable session, drops the borrow guard, attempts physical trim if requested and settles rent. Scoped helpers (`with_edit*`) commit when your closure returns `Ok(value)` and return `(value, CommitInfo)`. Direct sessions (`Queue::load_mut`, `Queue::load_checked_mut`, `Queue::initialize`) require you to call `.commit()`, because dropping an uncommitted session on-chain skips rent settlement. Return callback errors with `?` so the Solana runtime rolls back partial writes.

By default, shrinking a collection keeps freed bytes as spare capacity instead of resizing the account down. To trim the physical account and refund freed rent, call `root.shrink_to_fit()?` inside the edit closure and pass `.with_refund(recipient)` on `EditOptions`. `CommitInfo` returns `used_len`, `storage_len`, `topped_up`, `refunded` and `shrink_error: Option<Error>` if a trim failed while keeping the logical shrink valid.

`Funding::Prepaid` uses existing lamports, `Funding::TopUp` transfers any rent deficit from a signing payer, and `Funding::TopUpSigned` transfers it from a System-owned `PdaPayer`. See [Pay rent or refund excess](recipes.md#pay-rent-or-refund-excess) and [Close an account safely](recipes.md#close-an-account-safely).

## Try it on the host

Host storage lets you test schemas and edits on your machine without a Solana runtime. `SliceStore::new(&mut buf)` wraps a mutable byte slice for `no_std` tests, and `VecStore::new(&mut vec)` (with `alloc`) wraps a `Vec<u8>`. See the runnable 12-line host round trip in [`crates/blubber/README.md`](../crates/blubber/README.md#try-it-on-the-host).

## Read an account from a Rust client

When an off-chain Rust client fetches account bytes, `Queue::load(bytes)` does not see `AccountView` metadata. Verify the expected account address, program owner and `!account.executable` before calling `Queue::load`, or an RPC response can feed you bytes from an unrelated account:

<!-- code:queue-client-read -->
```rust
fn read_queue(address: Pubkey, account: &Account) -> Option<QueueRef<'_>> {
    if address != STATE || account.owner != PROGRAM {
        return None;
    }
    let queue = Queue::load(&account.data).ok()?;
    (queue.authority().to_bytes() == AUTHORITY.to_bytes()).then_some(queue)
}
```

`Queue::load` checks the 12<!-- num:wire.account.header_bytes -->-byte header and scans all used bytes against `Queue`'s schema before returning `QueueRef`, so bad bytes return an error immediately. For TypeScript clients, generate `schema.ts` with [`blubber-codegen`](../tools/blubber-codegen/README.md) and decode with [`blubber-client`](../clients/typescript/README.md). For Rust indexers such as Carbon or Yellowstone Vixen, see [Index accounts in Carbon or Yellowstone Vixen](recipes.md#index-accounts-in-carbon-or-yellowstone-vixen). See [`blubber-examples`](https://github.com/moshthepitt/blubber-examples) for three complete Pinocchio + Blubber programs with generated TypeScript schemas, Mollusk tests and a Verus-checked vault.

## Fix a version mismatch

Blubber 0.3.0<!-- num:release.blubber.version --> builds on Pinocchio 0.12 and re-exports it as `blubber::pinocchio_sdk`. Import entrypoint macros, `AccountView`, `Address` and CPI types from `blubber::pinocchio_sdk` so your program never links two major versions of Pinocchio.

Rust treats two copies of a crate at different major versions as incompatible types. Run `cargo tree -d` to spot duplicates. Passing a Pinocchio 0.11 `AccountView` to `ReadStore::new` fails like this:

```text
error[E0308]: mismatched types
expected `blubber::pinocchio::AccountView`, found `pinocchio::AccountView`
note: there are multiple different versions of crate `solana_account_view` in the dependency graph
```

Switch your imports to Blubber's re-export:

```rust,no_run
use blubber::pinocchio_sdk::{program_entrypoint, AccountView, Address};
```

If a CPI crate supplies account views, align it to the same Pinocchio version.

Schema keys use `blubber::Address` (Solana Address 2.x), which matches Pinocchio 0.11/0.12 and `solana-pubkey` 4. A value from `solana-address = "=1.0.0"` fails to compile:

```text
error[E0308]: mismatched types
expected `blubber::Address`, found `solana_address::Address`
note: there are multiple different versions of crate `solana_address` in the dependency graph
```

Copy the 32<!-- num:wire.address.bytes --> raw bytes into `blubber::Address`:

<!-- doctest-ignore: old_key is a value from solana-address 1.0.0, checked in the version-mismatch reproduction. -->
```rust,ignore
let key = Address::from(old_key.to_bytes());
```
