# Editing recipes

Start here once you have a schema and handler running. Use these recipes to size spare capacity, trim and refund rent, close accounts, lock across CPIs, update several list or map slots at once, edit nested records and enum variants, use Blubber in Anchor, migrate from Borsh, or decode accounts in TypeScript or a Rust indexer.

If you're setting up your first schema or loading an account, start with [`docs/guide.md`](guide.md). For performance guidance, see [`docs/performance.md`](performance.md). Coding agents should check [`docs/agents.md`](agents.md).

## Grow an indexed string list

You want to call `push("new")` on a `FlatList<Str>` that already holds `"old"`. How much spare capacity do you pass to `Grow::Spare`?

Variable-width flat lists store a 4-byte end offset for every item except the last; see [`docs/guide.md#how-the-bytes-are-laid-out`](guide.md#how-the-bytes-are-laid-out). Appending `"new"` after `"old"` takes 7 encoded bytes: 3 bytes for `"new"` plus 4 bytes for `"old"`'s new end offset (`FlatList::<Str>::push_var_bytes(3)`). Pass `Grow::Spare { bytes: 7, payer }` on-chain; Blubber subtracts existing spare capacity automatically and skips resizing if at least 7 spare bytes are already free.

```rust
use blubber::prelude::*;

#[blubber::account]
pub struct Notes {
    pub messages: FlatList<Str>,
    pub following: Str,
}

fn main() -> blubber::Result<()> {
    let init = NotesInit {
        messages: &["old"],
        following: "keep",
    };
    let used = Notes::encoded_len_of(&init)? as usize;
    let extra = FlatList::<Str>::push_var_bytes(3)? as usize;
    let mut bytes = vec![0u8; used + extra];
    Notes::init(&mut bytes, init)?;

    let final_used = Notes::edit(&mut bytes, |mut notes| {
        notes.messages().push("new")?;
        Ok(notes.used_len() as usize)
    })?;
    assert_eq!(final_used - used, 7);

    let notes = Notes::open_verified(&bytes)?;
    assert_eq!(notes.messages()?.get(1)?, Some("new"));
    assert_eq!(notes.following()?, "keep");
    Ok(())
}
```

## Trim and refund rent

When an account grows, `Grow::Spare` queries `Rent::get()?.try_minimum_balance(target_len)?` only when physical resizing is actually needed, and transfers only the net deficit from `Payer::Signer` or `Payer::Pda` (or fails with `RentShortfall` under `Payer::Prepaid`). When an edit fits inside existing spare bytes, Blubber skips both `resize` and `Rent::get()`.

Shrinking a collection only lowers `used_len`, so the freed bytes become spare capacity. Dropping a handle never resizes or refunds. To physically shrink the account down to `used_len` and refund surplus lamports safely, call `.trim(...)` with a `RefundPolicy`:

- `RefundPolicy::Keep` - shrink data length without moving lamports (skips `Rent::get()`).
- `RefundPolicy::IfRentExempt(recipient)` - transfer surplus only if `recipient` ends rent-exempt; otherwise keep surplus so a 0-lamport recipient never fails the transaction.
- `RefundPolicy::Always(recipient)` - transfer surplus and fail with `RentShortfall` if `recipient` would end below rent exemption.

```rust,no_run
use blubber::guard;
use blubber::pinocchio::{self, RefundPolicy};
use blubber::pinocchio_sdk::{AccountView, ProgramResult};
use blubber::prelude::*;

#[blubber::account]
pub struct Log {
    pub authority: Address,
    pub items: List<u64>,
}

pub fn clear_and_refund(
    program_id: &Address,
    state: &mut AccountView,
    authority: &AccountView,
    recipient: &mut AccountView,
) -> ProgramResult {
    let signer = *guard::require_signer(authority)?;
    pinocchio::account::<Log>(state, program_id)
        .authorize(|log| guard::require_authority(log.authority(), &signer))?
        .edit(|mut log| log.items().clear())?;
    let _used = pinocchio::account::<Log>(state, program_id)
        .authorize(|log| guard::require_authority(log.authority(), &signer))?
        .trim(RefundPolicy::IfRentExempt(recipient))?;
    Ok(())
}
```

## Create with PDA payers and spare capacity

`pinocchio::create` supports prepaid creation (`Payer::Prepaid`), a System-owned signer (`Payer::Signer`), or a System-owned Program Derived Address (PDA) rent payer (`Payer::Pda`), alongside initial `reserve` spare bytes and `StateAuth`:

- `StateAuth::Signer` - the state account itself signed the transaction.
- `StateAuth::CanonicalPda { seeds }` - Blubber derives and verifies the canonical bump out-of-line so `find_program_address` doesn't bloat caller SBF stack.
- `StateAuth::PdaWithBump { seeds_with_bump }` - caller supplies full seeds ending with `&[bump]`.

`Payer::Pda { seeds, .. }` must end with the payer PDA's bump byte. `pinocchio::create` fails if `state` already holds data or isn't System-owned.

```rust,no_run
use blubber::pinocchio::{self, Grow, Payer, StateAuth};
use blubber::pinocchio_sdk::{AccountView, ProgramResult};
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
    state_seeds_with_bump: &[&[u8]], // Must end with &[bump].
    treasury: &AccountView,
    system_program: &AccountView,
    treasury_seeds: &[&[u8]], // Must end with &[treasury_bump].
) -> ProgramResult {
    pinocchio::create::<Vault>(
        state,
        program_id,
        Payer::Pda {
            payer: treasury,
            system_program,
            seeds: treasury_seeds,
        },
        64, // Reserve 64 initial spare bytes.
        StateAuth::PdaWithBump {
            seeds_with_bump: state_seeds_with_bump,
        },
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
    state_seeds_with_bump: &[&[u8]],
    value: u64,
) -> ProgramResult {
    pinocchio::account::<Vault>(state, program_id)
        .authorize_pda(StateAuth::PdaWithBump {
            seeds_with_bump: state_seeds_with_bump,
        })?
        .grow(Grow::Spare {
            bytes: FlatList::<u64>::push_bytes(1)?,
            payer: Payer::Prepaid,
        })?
        .edit(|mut vault| vault.entries().push(value))
}
```

## Pay from a program-owned treasury

Blubber leaves program-owned payers out of `Payer` on purpose. A System-owned payer (`Signer` or `Pda`) relies on the System Program checking the payer's signature or PDA seeds. A program-owned account has no such System check, so blindly debiting a caller-supplied program-owned account could drain an unrelated account owned by your program.

When your protocol pays rent from a program-owned treasury PDA, check the treasury yourself (owner, PDA seeds, writability, authority, distinctness from `state`, and rent-exempt floor), move the lamports in your handler, and then run Blubber with `Payer::Prepaid`:

```rust,no_run
use blubber::guard;
use blubber::pinocchio::{Grow, Payer};
use blubber::pinocchio_sdk::{error::ProgramError, AccountView};
use blubber::prelude::*;

pub fn fund_from_program_treasury(
    treasury: &mut AccountView,
    state: &mut AccountView,
    needed_lamports: u64,
    treasury_rent_floor: u64,
) -> core::result::Result<Grow<'static>, ProgramError> {
    // Caller must already have verified treasury's owner, PDA address and authority.
    guard::require_distinct(treasury, state)?;
    let next_treasury = treasury
        .lamports()
        .checked_sub(needed_lamports)
        .filter(|&rem| rem >= treasury_rent_floor)
        .ok_or(Error::from(ErrorKind::RentShortfall))?;
    let next_state = state
        .lamports()
        .checked_add(needed_lamports)
        .ok_or(Error::from(ErrorKind::ArithmeticOverflow))?;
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

Authorise the caller on `pinocchio::account`, then call `.close(recipient)`. Before changing anything, `close` checks owner, writability, non-executable, non-zero lamports, exclusive borrow, header validity, and that `recipient` is writable, distinct from `state` and the System Program, not executable, and ends rent-exempt. It then writes the permanent `[0xFF; 8]` discriminator plus `FLAG_CLOSED` into bytes `0..16`, transfers all lamports to `recipient`, and calls `AccountView::close()`.

Because both zero lamports and the `[0xFF; 8]` / `FLAG_CLOSED` tombstone are rejected with `ErrorKind::Closed`, another instruction cannot revive a closed account in the same transaction even if it sends lamports back.

```rust,no_run
use blubber::guard;
use blubber::pinocchio;
use blubber::pinocchio_sdk::{AccountView, ProgramResult};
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
    let signer = *guard::require_signer(authority)?;
    pinocchio::account::<CloseableQueue>(state, program_id)
        .authorize(|q| guard::require_authority(q.authority(), &signer))?
        .close(recipient)
}
```

Test that a missing signer returns `MissingRequiredSignature`, a wrong authority returns `Unauthorized`, a dust recipient below rent exemption returns `RentShortfall`, and a follow-up open on the closed account returns `Closed`.

## Use Blubber in an Anchor handler

Because Blubber works directly on `&mut [u8]` with no wrapper types required, any Anchor handler can borrow raw account data via `try_borrow_mut_data()` and call `init`, `open` / `open_verified`, or `edit` directly (use Anchor's `realloc` constraint or `AccountInfo::resize` when you need more spare bytes):

```rust
use blubber::prelude::*;

#[blubber::account]
pub struct AnchorVault {
    pub authority: Address,
    pub fees_bps: [u16; 4],
    pub balances: FlatMap<Address, u64>,
    pub notes: ChunkedList<Str>,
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

    AnchorVault::edit(&mut data, |mut v| {
        if v.read_authority() != auth {
            return Err(ErrorKind::Unauthorized.into());
        }
        let mut bal = v.balances();
        let [mut src, mut dst, mut fee] = bal.get_disjoint_mut([&auth, &to, &fee_vault])?;
        src.set(src.get() - 100);
        dst.set(dst.get() + 99);
        fee.set(fee.get() + 1);
        v.notes().push("anchor-transfer")?;
        Ok(())
    })?;

    let view = AnchorVault::open_verified(&data)?;
    assert_eq!(view.balances()?.get(&auth)?, Some(900));
    assert_eq!(view.balances()?.get(&to)?, Some(199));
    assert_eq!(view.balances()?.get(&fee_vault)?, Some(1));
    assert_eq!(view.notes()?.get(0)?, Some("anchor-transfer"));
    Ok(())
}
```

<a id="replace-a-collection"></a>

## Edit disjoint slots and batch updates

Blubber includes safe, heap-free helpers for fixed arrays, multi-slot edits, batch appends, whole-field replacements, string-keyed paged maps, typed enum variant edits and composite keys:

- **Update several slots at once (`get_disjoint_mut`)** - Call `get_disjoint_mut([..])` directly on `FlatListMut<T: Fixed>` (by index) or `FlatMapMut<K, V: Fixed>` (by key reference). It returns `Result<[FixedMut<'_, T>; N]>` and rejects duplicate indices or keys with `ErrorKind::DuplicateIndex`.
- **Batch fixed appends (`extend`)** - `list.extend(&[10, 20, 30])` appends a slice of `T: Fixed` in one splice instead of looping `push`.
- **Whole-field replacement (`set_<field>`)** - `acct.set_scores(&[100, 200])` replaces an entire list or map field in a single splice.
- **String-keyed paged maps (`Map<Str, V>`)** - `Map<Str, u64>` (`PagedMap<Str, u64, 2048>`) supports UTF-8 string keys with `upsert`, `get`, `remove` and `O(log n)` path-checked lookups.
- **In-place enum variant editing (`as_<variant>_mut`)** - Variable `#[blubber::record]` enums generate `as_<variant>_mut()` returning `Result<Option<...>>`, so you can mutate fields inside an active variant without re-encoding sibling fields.
- **Reuse a parent handle with `.rb()`** - Nested descent consumes `self`; call `handle.rb()` first if you still need `handle` afterwards.

```rust
use blubber::prelude::*;

#[blubber::record]
#[repr(u8)]
pub enum OrderStatus {
    Open = 0,
    PartialFill { filled: u64, memo: Str } = 1,
}

#[blubber::account]
pub struct OrderBook {
    pub fees_bps: [u16; 4],
    pub scores: List<u64>,
    pub labels: Map<Str, u64>,
    pub status: OrderStatus,
}

fn main() -> blubber::Result<()> {
    let mut buf = [0u8; 512];
    OrderBook::init(
        &mut buf,
        OrderBookInit {
            fees_bps: [5, 10, 25, 50],
            scores: &[10, 20, 30, 40],
            labels: &[("ask", 20), ("bid", 50)],
            status: OrderStatusInit::PartialFill {
                filled: 10,
                memo: "init",
            },
        },
    )?;

    OrderBook::edit(&mut buf, |mut book| {
        // One-splice batch append on List<u64>.
        book.scores().extend(&[50, 60])?;

        // Disjoint 3-slot mutation on List<u64> with zero unsafe.
        {
            let mut scores = book.scores();
            let [mut a, mut b, mut c] = scores.get_disjoint_mut([0, 2, 5])?;
            a.set(a.get() + 1);
            b.set(b.get() + 2);
            c.set(c.get() + 3);
        }

        // String-keyed PagedMap upsert.
        book.labels().upsert("bid", 65)?;

        // In-place enum variant edit (use .rb() to keep using `fill` after descending).
        if let Some(mut fill) = book.status().as_partial_fill_mut()? {
            fill.set_filled(25);
            fill.rb().memo()?.set("half")?;
        }
        Ok(())
    })?;

    let view = OrderBook::open_verified(&buf)?;
    assert_eq!(view.scores()?.get(0)?, Some(11));
    assert_eq!(view.scores()?.get(5)?, Some(63));
    assert_eq!(view.labels()?.get("bid")?, Some(65));
    assert!(matches!(
        view.status()?,
        OrderStatusRef::PartialFill {
            filled: 25,
            memo: "half"
        }
    ));

    // Replace the entire list in a single splice.
    OrderBook::edit(&mut buf, |mut book| book.set_scores(&[100, 200]))?;
    assert_eq!(OrderBook::open(&buf)?.scores()?.len()?, 2);
    Ok(())
}
```

## Handle absence and callback errors

Pick your selector based on whether a missing item is normal or an error:

- `get` on a list or map returns `Ok(None)` when the index or key is absent; `as_<variant>_mut()` on an enum returns `Ok(None)` when a different variant is active; `some_mut()` on an option returns `Ok(None)` when `None`.
- `at_mut(index_or_key)` consumes the child handle and requires the target to exist, returning `IndexOutOfBounds` for a list or `MissingKey` for a map.

Every individual splice validates before writing, so a failing operation leaves bytes unchanged. However, if a closure completes step 1 and then returns `Err` on step 2, step 1's completed write stays in the buffer until Solana rolls back the transaction. Always return errors with `?`:

```rust
use blubber::prelude::*;

#[blubber::account]
pub struct Notes {
    pub messages: FlatList<Str>,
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

    let err = Notes::edit(&mut bytes, |mut notes| {
        notes.messages().at_mut(0)?.set("written")?;
        Err::<(), blubber::Error>(ErrorKind::InvalidBoundary.into())
    });
    assert_eq!(err, Err(ErrorKind::InvalidBoundary.into()));

    // Earlier completed write stays in the buffer unless the runtime rolls back.
    let view = Notes::open_verified(&bytes)?;
    assert_eq!(view.messages()?.get(0)?, Some("written"));
    Ok(())
}
```

## Migrate a Borsh account

You can convert an existing Borsh account to Blubber in place at the same address. Opcode 2 in [`programs/blubber-quickstart/src/migrate.rs`](../programs/blubber-quickstart/src/migrate.rs) converts a program-owned Borsh `Queue` to Blubber's `Queue` without a heap allocator, and [`tests/mollusk/tests/quickstart.rs`](../tests/mollusk/tests/quickstart.rs) tests it on SBF v0 and v3. This shift works in place because Borsh `Vec<u64>` and Blubber `List<u64>` both store a little-endian `u32` count followed by packed `u64` values.

A queue with `n` values grows from `44 + 8n` bytes to `52 + 8n` bytes: 8 extra bytes because Blubber's 16-byte header replaces the 8-byte Borsh discriminator. Use `blubber::transform::migrate_from_prefix::<Queue, _>` so Blubber enforces the safe sequence:

1. Check authority signature, writability, account owner, old discriminator and exact Borsh length before writing.
2. Check payer rent deficit, resize the account by +8 bytes and transfer any deficit (rolling back the resize on transfer error).
3. Call `blubber::transform::migrate_from_prefix` to parse the old prefix, shift the trailing payload via Verus-verified `blubber_core::move_bytes` with zero heap allocation, write the new fixed prefix, and write `Queue::DISCRIMINATOR` **last** so no normal handler can load half-migrated bytes.

Running migration twice fails the old-discriminator check. The address and PDA seeds stay unchanged; off-chain clients just switch to decoding the Blubber layout.

### Stage a differing layout

An in-place shift only works when trailing wire layouts match. Borsh strings carry a length prefix while Blubber uses offset tables or chunks, and Borsh enums differ from Blubber's tagged enums.

For differing layouts, decode and validate the old bytes first, pre-grow the account if needed, and call `blubber::transform::write_migrated_slice::<NewAccount>(bytes, init)` - it measures and checks capacity before writing and writes `NewAccount::DISCRIMINATOR` last. Larger conversions may need a multi-instruction migration; see [`docs/trust-model.md#migrate-an-account`](trust-model.md#migrate-an-account).

## Call another program

A live Blubber edit closure holds an exclusive borrow on the account and conflicts with a Cross-Program Invocation (CPI) that reads or writes the same account. Use `.cpi_locked(...)` on `pinocchio::account` whenever you invoke another program while holding logical ownership of the account:

1. `.cpi_locked` sets `FLAG_CPI_LOCK` (`bytes[13] |= 0x02`, ~2 CU) and releases the account data borrow cleanly.
2. Your closure invokes the CPI. Any re-entrant attempt to open the account fails immediately with `ErrorKind::CpiLocked`.
3. When your closure returns (even on `Err`), Blubber clears `FLAG_CPI_LOCK` and runs `A::open_verified` on the bytes. If the callee corrupted the account, Blubber re-arms `FLAG_CPI_LOCK` fail-closed and returns the verification error.

When editing two Blubber accounts in one instruction, use `pinocchio::edit_pair::<A, B>(acc_a, acc_b, program_id, |mut a, mut b| ...)` - it checks distinctness (`DuplicateAccount`), owner, liveness, tombstones and CPI locks on both accounts together.

Closing, trimming or calling a CPI doesn't reset Solana's 10,240-byte per-invocation growth budget. [`tests/mollusk/tests/tour.rs`](../tests/mollusk/tests/tour.rs) and [`tests/mollusk/tests/pinocchio_lifecycle.rs`](../tests/mollusk/tests/pinocchio_lifecycle.rs) test the growth and lifecycle boundaries.

## Decode accounts in TypeScript or Rust indexers

Blubber accounts are plain byte buffers with a 16-byte header. Export your account metadata from Rust via `blubber::export_schema_json(&[Queue::EXPORT])` (requires `alloc`) and generate `schema.ts` with [`blubber-codegen`](../tools/blubber-codegen/README.md):

```bash
blubber-codegen --kit --out-ts ts/schema.ts schema.json
```

For the runnable TypeScript decode/fetch example, checked-by-default views (`viewAccount` / `viewAccountUnchecked`), `@solana/kit` helpers (`kitAccount` / `kitRegistry`) and lossless JSON (`blubber-client/json`), see [`clients/typescript/README.md#quickstart`](../clients/typescript/README.md#quickstart).

In off-chain Rust clients, pass `&[u8]` to `Queue::open_verified(bytes)` after verifying address, owner and that the account isn't executable; see [`docs/guide.md#read-an-account-from-a-rust-client`](guide.md#read-an-account-from-a-rust-client).

### Index accounts in Carbon or Yellowstone Vixen

Off-chain Rust indexers such as SevenLabs Carbon and Triton Yellowstone Vixen can decode Blubber accounts by depending on `blubber` with default features (`derive`, no `pinocchio` feature needed). Match the owner and the 8-byte `Queue::DISCRIMINATOR` prefix, validate with `Queue::open_verified`, and project the fields you need:

```rust
use blubber::prelude::*;

#[blubber::account]
pub struct Queue {
    pub authority: Address,
    pub values: List<u64>,
}

pub struct IndexedQueue {
    pub authority: Address,
    pub values: Vec<u64>,
}

pub fn decode_program_account(
    owner: &Address,
    program_id: &Address,
    executable: bool,
    data: &[u8],
) -> Option<IndexedQueue> {
    if owner != program_id || executable || data.len() < 8 {
        return None;
    }
    match data[..8].try_into().ok()? {
        Queue::DISCRIMINATOR => {
            let view = Queue::open_verified(data).ok()?;
            let values = view.values().ok()?.iter().ok()?.collect::<blubber::Result<Vec<_>>>().ok()?;
            Some(IndexedQueue {
                authority: view.authority(),
                values,
            })
        }
        _ => None,
    }
}
```
