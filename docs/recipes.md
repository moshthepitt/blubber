# Editing recipes

Start here once you have a schema and handler running. Use these recipes to size spare capacity, trim and refund rent, close accounts, update several list or map slots at once, use Blubber in Anchor, migrate from Borsh, call another program or decode accounts in TypeScript or an indexer.

If you're setting up your first schema or loading an account, start with [`docs/guide.md`](guide.md). For benchmark numbers, see [`docs/performance.md`](performance.md). Coding agents should check [`docs/agents.md`](agents.md).

## Grow an indexed string list

You want to call `push("new")` on a `List<Str>` that already holds `"old"`. How much spare capacity do you pass to `Grow::Spare`?

Variable-width collections store a 4-byte end offset for every item except the last; see [`docs/guide.md#how-the-bytes-are-laid-out`](guide.md#how-the-bytes-are-laid-out). Appending `"new"` after `"old"` takes 7 encoded bytes: 3 bytes for `"new"` plus 4 bytes for `"old"`'s new end offset. Pass `Grow::Spare { bytes: 7, payer }` on-chain; Blubber subtracts existing spare capacity automatically and skips resizing if at least 7 spare bytes are already free.

```rust
use blubber::prelude::*;

#[blubber::account]
pub struct Notes {
    pub messages: List<Str>,
    pub following: Str,
}

fn main() -> blubber::Result<()> {
    let init = NotesInit {
        messages: &["old"],
        following: "keep",
    };
    let used = Notes::encoded_len_of(&init)? as usize;
    let mut bytes = vec![0u8; used + 7];
    Notes::init(&mut bytes, init)?;

    let final_used = Notes::edit(&mut bytes, |notes| {
        notes.messages().push("new")?;
        Ok(notes.used_len() as usize)
    })?;
    assert_eq!(final_used - used, 7);

    let notes = Notes::read(&bytes)?;
    assert_eq!(notes.messages()?.get(1)?, Some("new"));
    assert_eq!(notes.following()?, "keep");
    Ok(())
}
```

## Trim and refund rent

When an account grows, `Grow::Spare` queries `Rent::get()?.try_minimum_balance(target_len)?` only when physical resizing is actually needed, and transfers only the net deficit from `Payer::Signer` or `Payer::Pda` (or fails with `RentShortfall` under `Payer::Prepaid`). When an edit fits inside existing spare bytes, Blubber skips both `resize` and `Rent::get()`.

Shrinking a collection only lowers `used_len`, so the freed bytes become spare capacity. Dropping a handle never resizes or refunds. To physically shrink the account down to `used_len` and refund any surplus lamports above the new rent-exempt minimum, call `pinocchio::trim` explicitly:

```rust,no_run
use blubber::pinocchio::{self, Grow};
use blubber::pinocchio_sdk::AccountView;
use blubber::prelude::*;

#[blubber::account]
pub struct Log {
    pub items: List<u64>,
}

pub fn clear_and_refund(
    program_id: &Address,
    state: &mut AccountView,
    recipient: &mut AccountView,
) -> blubber::Result<u32> {
    pinocchio::edit::<Log>(state, program_id, Grow::None, |log| log.items().clear())?;
    pinocchio::trim::<Log>(state, program_id, Some(recipient))
}
```

Your handler checks that `recipient` is authorised to receive those funds. Before calling `state.resize`, `pinocchio::trim` checks that `state` is owned by `program_id`, writable, not executable, has non-zero lamports, matches `Log::DISCRIMINATOR` and has an exclusive borrow, and that `recipient` is writable, distinct from `state` and the System Program, not executable, has an exclusive borrow, stays rent-exempt and doesn't overflow lamport arithmetic. Pass `None` as the recipient to shrink physical bytes without moving lamports.

## Create with PDA payers and spare capacity

`pinocchio::create` supports prepaid creation (`Payer::Prepaid`), a System-owned signer (`Payer::Signer`), or a System-owned Program Derived Address (PDA) rent payer (`Payer::Pda`), alongside initial `reserve` spare bytes and optional PDA state seeds.

Both state `pda_seeds` and `Payer::Pda { seeds, .. }` **must include the bump byte as the final seed slice**. Derive the canonical bump on creation, verify the address against your program ID and store the bump in a fixed field so later instructions skip a full bump search. `pinocchio::create` fails if `state` already holds data or isn't System-owned.

```rust,no_run
use blubber::pinocchio::{self, Grow, Payer};
use blubber::pinocchio_sdk::AccountView;
use blubber::prelude::*;

#[blubber::account]
pub struct Vault {
    pub bump: u8,
    pub authority: Address,
    pub entries: List<u64>,
}

pub fn create_with_pda_payer(
    program_id: &Address,
    state: &mut AccountView,
    authority: &Address,
    bump: u8,
    state_seeds: &[&[u8]], // Must end with &[bump].
    treasury: &AccountView,
    system_program: &AccountView,
    treasury_seeds: &[&[u8]], // Must end with &[treasury_bump].
) -> blubber::Result<u32> {
    pinocchio::create::<Vault>(
        state,
        program_id,
        Payer::Pda {
            payer: treasury,
            system_program,
            seeds: treasury_seeds,
        },
        64, // Reserve 64 initial spare bytes.
        Some(state_seeds),
        VaultInit {
            bump,
            authority: *authority,
            entries: &[],
        },
    )
}

pub fn append_prepaid(
    program_id: &Address,
    state: &mut AccountView,
    value: u64,
) -> blubber::Result<()> {
    pinocchio::edit::<Vault>(
        state,
        program_id,
        Grow::Spare {
            bytes: 8,
            payer: Payer::Prepaid,
        },
        |vault| vault.entries().push(value),
    )
}
```

## Pay from a program-owned treasury

Blubber leaves program-owned payers out of `Payer` on purpose. A System-owned payer (`Signer` or `Pda`) relies on the System Program checking the payer's signature or PDA seeds. A program-owned account has no such System check, so blindly debiting a caller-supplied program-owned account could drain an unrelated account owned by your program.

When your protocol pays rent from a program-owned treasury PDA, check the treasury yourself (owner, PDA seeds, writability, authority, that it isn't the same account as `state`, and that it stays above its rent-exempt minimum), move the lamports in your handler, and then run Blubber with `Payer::Prepaid`:

```rust,no_run
use blubber::pinocchio::{Grow, Payer};
use blubber::pinocchio_sdk::AccountView;
use blubber::prelude::*;

pub fn fund_from_program_treasury(
    treasury: &mut AccountView,
    state: &mut AccountView,
    needed_lamports: u64,
    treasury_rent_floor: u64,
) -> blubber::Result<Grow<'static>> {
    // Caller must already have verified treasury's owner, PDA address and authority.
    if treasury.address() == state.address() {
        return Err(ErrorKind::DuplicateAccount.into());
    }
    let next_treasury = treasury
        .lamports()
        .checked_sub(needed_lamports)
        .filter(|&rem| rem >= treasury_rent_floor)
        .ok_or(ErrorKind::RentShortfall)?;
    let next_state = state
        .lamports()
        .checked_add(needed_lamports)
        .ok_or(ErrorKind::ArithmeticOverflow)?;
    treasury.set_lamports(next_treasury);
    state.set_lamports(next_state);
    Ok(Grow::Spare {
        bytes: 64,
        payer: Payer::Prepaid,
    })
}
```

Test this path against three failure cases: `treasury == state` (`DuplicateAccount`), draining below `treasury_rent_floor` (`RentShortfall`), and passing a non-treasury account owned by your program.

## Close an account safely

Authorise the caller first (for example with `pinocchio::read_unchecked`), then call `pinocchio::close::<A>`. `close` checks owner, not executable, non-zero lamports, writability, exclusive borrow, discriminator, and `recipient` (writable, distinct from `state` and the System Program, not executable, and rent-exempt after the transfer) before draining all lamports to `recipient` and calling `AccountView::close()`.

Authenticated loads reject zero-lamport accounts with `ErrorKind::Closed`, so another instruction can't revive a closed account in the same transaction.

```rust,no_run
use blubber::pinocchio;
use blubber::pinocchio_sdk::{error::ProgramError, AccountView, ProgramResult};
use blubber::prelude::*;

#[blubber::account]
pub struct CloseableQueue {
    pub authority: Address,
    pub values: List<u64>,
}

pub fn close_queue(
    program_id: &Address,
    state: &mut AccountView,
    authority: &AccountView,
    recipient: &mut AccountView,
) -> ProgramResult {
    if !authority.is_signer() {
        return Err(ProgramError::MissingRequiredSignature);
    }
    pinocchio::read_unchecked::<CloseableQueue>(state, program_id, |q| {
        if q.authority() != *authority.address() {
            return Err(ErrorKind::Unauthorized.into());
        }
        Ok(())
    })?;
    pinocchio::close::<CloseableQueue>(state, program_id, recipient)?;
    Ok(())
}
```

Test that a missing signer returns `MissingRequiredSignature`, a wrong authority returns `Unauthorized`, a dust recipient below rent exemption returns `RentShortfall`, and a follow-up load on the closed account returns `Closed`.

## Use Blubber in an Anchor handler

Because Blubber works directly on `&mut [u8]` with no wrapper types required, any Anchor handler can borrow raw account data via `try_borrow_mut_data()` and call `init`, `read` or `edit` directly (use `realloc` in Anchor or `AccountInfo::realloc` when you need more spare bytes):

```rust
use blubber::prelude::*;

#[blubber::account]
pub struct AnchorVault {
    pub authority: Address,
    pub fees_bps: [u16; 4],
    pub balances: Map<Address, u64>,
    pub notes: List<Str>,
}

fn main() -> blubber::Result<()> {
    let auth = Address::new_from_array([1u8; 32]);
    let to = Address::new_from_array([2u8; 32]);
    let fee_vault = Address::new_from_array([3u8; 32]);

    // In Anchor, pass `&mut account_info.try_borrow_mut_data()?` as `data`.
    let mut data = vec![0u8; 512];
    AnchorVault::init(
        &mut data,
        AnchorVaultInit {
            authority: auth,
            fees_bps: [5, 10, 25, 50],
            balances: &[(auth, 1_000), (to, 100), (fee_vault, 0)],
            notes: &[],
        },
    )?;

    AnchorVault::edit(&mut data, |v| {
        if v.authority() != auth {
            return Err(ErrorKind::Unauthorized.into());
        }
        let mut bal = v.balances().fixed_mut()?;
        let [mut src, mut dst, mut fee] = bal.get_disjoint_mut([&auth, &to, &fee_vault])?;
        src.update(|x| *x -= 100)?;
        dst.update(|x| *x += 99)?;
        fee.update(|x| *x += 1)?;
        v.notes().push("anchor-transfer")?;
        Ok(())
    })?;

    let view = AnchorVault::read(&data)?;
    assert_eq!(view.balances()?.get(&auth)?, Some(900));
    assert_eq!(view.balances()?.get(&to)?, Some(199));
    assert_eq!(view.balances()?.get(&fee_vault)?, Some(1));
    assert_eq!(view.notes()?.get(0)?, Some("anchor-transfer"));
    Ok(())
}
```

<a id="replace-a-collection"></a>

## Edit disjoint slots and batch updates

Blubber includes safe, heap-free helpers for fixed arrays, multi-slot edits, batch appends, whole-collection replacements, map upserts and composite keys:

- **Update several slots at once (`get_disjoint_mut`)** - Open `fixed_mut()` on any `List<T: Fixed>` or `Map<K, V: Fixed>` and pass an array of indices (lists) or key references (maps) to `get_disjoint_mut`, or sorted zero-based entry positions to `get_disjoint_by_index_mut` on maps. It returns `Result<[FixedCell<'_, T>; N]>` and rejects duplicate indices or keys with `ErrorKind::DuplicateIndex`. Drop `fixed_mut()` before any resizing edit.
- **Batch fixed appends (`extend`, `insert_slice`)** - `list.extend(&[10, 20, 30])` appends a slice of `T: Fixed` in one pass instead of looping `push`.
- **Replace a whole collection (`replace`)** - `list.replace(&[..])` or `map.replace(&[..])` replaces all entries in a single splice.
- **Safe map `upsert`** - `map.upsert(key, default, |val| { ... })` updates a stack copy of `V: Fixed` first and writes to the account only if your closure returns `Ok`, so an error inside your closure leaves account bytes untouched.
- **Tail removal and swaps** - `pop`, `truncate` and `swap_remove` (on `List<T: Fixed>`) avoid shifting every remaining element.
- **Composite keys for descending order books** - Pack big-endian fields into `[u8; N]` (`!price` inverts descending prices to ascending byte order; XOR the leading byte of signed integers with `0x80`).

```rust
use blubber::prelude::*;

#[blubber::account]
pub struct OrderBook {
    pub fees_bps: [u16; 4],
    pub scores: List<u64>,
    pub bids: Map<[u8; 16], u64>,
}

fn bid_key(market_id: u64, price: u64) -> [u8; 16] {
    let mut key = [0u8; 16];
    key[..8].copy_from_slice(&market_id.to_be_bytes());
    key[8..].copy_from_slice(&(!price).to_be_bytes());
    key
}

fn main() -> blubber::Result<()> {
    let mut buf = [0u8; 512];
    OrderBook::init(
        &mut buf,
        OrderBookInit {
            fees_bps: [5, 10, 25, 50],
            scores: &[10, 20, 30, 40],
            bids: &[(bid_key(7, 250), 20), (bid_key(7, 100), 50)],
        },
    )?;

    OrderBook::edit(&mut buf, |book| {
        // One-splice batch append on List<u64>.
        book.scores().extend(&[50, 60])?;

        // Disjoint 3-slot mutation on List<u64> with zero unsafe.
        {
            let mut scores = book.scores().fixed_mut()?;
            let [mut a, mut b, mut c] = scores.get_disjoint_mut([0, 2, 5])?;
            a.update(|x| *x += 1)?;
            b.update(|x| *x += 2)?;
            c.update(|x| *x += 3)?;
        }

        // In-place map upsert (writes to the account only if the closure returns Ok).
        let k = bid_key(7, 250);
        book.bids().upsert(k, 0, |qty| {
            *qty += 15;
            Ok(())
        })?;
        Ok(())
    })?;

    let view = OrderBook::read(&buf)?;
    assert_eq!(view.scores()?.get(0)?, Some(11));
    assert_eq!(view.scores()?.get(5)?, Some(63));
    assert_eq!(view.bids()?.get(&bid_key(7, 250))?, Some(35));

    // Replace the entire list in a single splice.
    OrderBook::edit(&mut buf, |book| book.scores().replace(&[100, 200]))?;
    assert_eq!(OrderBook::read(&buf)?.scores()?.len(), 2);
    Ok(())
}
```

## Handle absence and callback errors

Pick your selector based on whether a missing item is normal or an error:

- `get` on a list, map or view returns `Ok(None)` when the index or key is absent; `get_mut` on `fixed_mut()` does the same for fixed collections.
- `at_mut(index_or_key)` and `some_mut()` consume the child handle and require the target to exist, returning `IndexOutOfBounds` for a list, `MissingKey` for a map or `MissingValue` for an option.

Every individual splice validates before writing, so a failing operation leaves bytes unchanged. However, if a closure completes one edit and then returns `Err` later, the earlier completed write stays in the buffer until Solana rolls back the transaction. Always propagate errors with `?`:

```rust
use blubber::prelude::*;

#[blubber::account]
pub struct Notes {
    pub messages: List<Str>,
    pub following: Str,
}

fn main() -> blubber::Result<()> {
    let mut bytes = [0u8; 96];
    Notes::init(
        &mut bytes,
        NotesInit {
            messages: &["old"],
            following: "keep",
        },
    )?;

    let err = Notes::edit(&mut bytes, |notes| {
        notes.messages().at_mut(0)?.set("written")?;
        Err::<(), blubber::Error>(ErrorKind::InvalidBoundary.into())
    });
    assert_eq!(err, Err(ErrorKind::InvalidBoundary.into()));

    // Earlier completed write stays in the buffer unless the runtime rolls back.
    let view = Notes::read(&bytes)?;
    assert_eq!(view.messages()?.get(0)?, Some("written"));
    Ok(())
}
```

## Migrate a Borsh account

You can convert an existing Borsh account to Blubber in place at the same address. Opcode 2 in [`programs/blubber-quickstart/src/lib.rs`](../programs/blubber-quickstart/src/lib.rs) converts a program-owned Borsh `Queue` to Blubber's `Queue` without a heap allocator, and [`tests/mollusk/tests/quickstart.rs`](../tests/mollusk/tests/quickstart.rs) tests it on SBF v0 and v3. This shift works in place because Borsh `Vec<u64>` and Blubber `List<u64>` both store a little-endian `u32` count followed by packed `u64` values.

A queue with `n` values grows from `44 + 8n` bytes to `48 + 8n` bytes: 4 extra bytes for `used_len`, well inside Solana's 10,240-byte per-instruction growth window. Use `blubber::pinocchio::migrate_prefix::<Queue>` (and `PrefixMigration`, or `blubber::session::migrate_from_prefix` on bare `&mut [u8]`) so Blubber enforces the exact safe sequence:

1. Check authority signature, writability, account owner, old discriminator and exact Borsh length in `check_old` before writing.
2. Validate the legacy payload against `Queue`'s wire layout and check that `payer` can cover the rent deficit before resizing.
3. Resize the account and transfer any rent deficit (`Payer::{Prepaid, Signer, Pda}`).
4. Shift the validated payload to offset 12 via `blubber_core::move_bytes`, zero trailing spare bytes, write `used_len`, and write `Queue::DISCRIMINATOR` last so no normal handler can load half-migrated bytes.

Running migration twice fails the old-discriminator check. The address and PDA seeds stay unchanged; off-chain clients must switch to decoding Blubber's layout.

### Stage a differing layout

An in-place shift only works when wire layouts match. Borsh strings carry a length prefix while Blubber stores an offset table of end offsets, map key encodings can differ, and Borsh enums differ from Blubber's variable and padded fixed enums.

For differing layouts, use `blubber::pinocchio::migrate::<NewAccount, OldState>` (or `blubber::session::write_migrated_slice` on bare `&mut [u8]`): decode and validate the old bytes into `OldState`, build `NewAccount::Init`, let Blubber measure, check growth and rent funding before mutating data, encode from byte 8 onward, zero trailing spare bytes, and write `NewAccount::DISCRIMINATOR` last. Larger conversions may need an allocator or a multi-instruction migration; see [`docs/trust-model.md#migrate-an-account`](trust-model.md#migrate-an-account).

## Call another program

A live Blubber edit closure holds an exclusive borrow on the account and conflicts with a Cross-Program Invocation (CPI) that reads or writes the same account. Before making a CPI:

1. Return from your `pinocchio::read` or `pinocchio::edit` closure (or drop your `&mut [u8]` borrow).
2. Invoke the other program.
3. Reopen the account afterwards.

If the callee could have modified the account, reopen with checked `pinocchio::read` or `pinocchio::edit` so Blubber scans all used bytes before you touch it again; see [`docs/trust-model.md#reopen-after-a-handoff-or-error`](trust-model.md#reopen-after-a-handoff-or-error).

Closing, trimming or calling a CPI doesn't reset Solana's 10,240-byte per-invocation growth budget. [`tests/mollusk/tests/tour.rs`](../tests/mollusk/tests/tour.rs) and [`tests/mollusk/tests/pinocchio_lifecycle.rs`](../tests/mollusk/tests/pinocchio_lifecycle.rs) test the growth and lifecycle boundaries.

## Decode accounts in TypeScript or Rust indexers

Blubber accounts are plain byte buffers with a fixed 12-byte header. Export your account metadata from Rust via `blubber::meta::export_schema_json` (requires the `alloc` feature) and generate `schema.ts` with [`blubber-codegen`](../tools/blubber-codegen/README.md):

```bash
blubber-codegen --kit --out-ts ts/schema.ts schema.json
```

For the runnable TypeScript decode/fetch example, lazy zero-copy views (`blubber-client/view`), chunked fixed-prefix fetches (`blubber-client/kit`) and raw-byte owner checks, see [`clients/typescript/README.md#quickstart`](../clients/typescript/README.md#quickstart).

In off-chain Rust clients, pass `&[u8]` to `Queue::read(bytes)` after verifying address, owner and that the account isn't executable (or `Queue::read_unchecked(bytes)` when reading fixed-prefix fields where every bit pattern is valid and you know only Blubber wrote the account); see [`docs/guide.md#read-an-account-from-a-rust-client`](guide.md#read-an-account-from-a-rust-client).

### Index accounts in Carbon or Yellowstone Vixen

Off-chain Rust indexers such as SevenLabs Carbon and Triton Yellowstone Vixen can decode Blubber accounts by depending on `blubber` with `features = ["alloc", "derive"]` (no `pinocchio` feature needed). Match the owner and the 8-byte `AccountSchema::DISCRIMINATOR` prefix, validate with `View::load` and decode into owned structs via `OwnedSchema::decode_owned`:

```rust
use blubber::{AccountSchema, Address, List, OwnedSchema, View};

#[blubber::account]
pub struct Queue {
    pub authority: Address,
    pub values: List<u64>,
}

pub enum IndexedAccount {
    Queue(QueueOwned),
}

pub fn decode_program_account(
    owner: &Address,
    program_id: &Address,
    executable: bool,
    data: &[u8],
) -> Option<IndexedAccount> {
    if owner != program_id || executable || data.len() < 8 {
        return None;
    }
    match data[..8].try_into().ok()? {
        Queue::DISCRIMINATOR => {
            let view = View::load::<Queue>(data, Queue::DISCRIMINATOR).ok()?;
            Some(IndexedAccount::Queue(Queue::decode_owned(view).ok()?))
        }
        _ => None,
    }
}
```
