# Editing recipes

Focused patterns for Anchor handlers, PDA (program-owned address) rent funding, trimming, closing, batch updates, CPI (cross-program call) locks, Borsh migrations and off-chain decoding. For your first schema, start with [`docs/guide.md`](guide.md); for open modes, see [`docs/trust-model.md`](trust-model.md#choose-an-open-mode).

## Use Blubber in an Anchor handler

Blubber operates on plain `&mut [u8]` with no wrapper types. Borrow raw account bytes via `try_borrow_mut_data()?` and call `init`, `open`, `verify`, or `edit` directly (use Anchor's `realloc` constraint or `AccountInfo::resize` when you need more spare bytes):

```rust
use blubber::prelude::*;

#[blubber::account]
pub struct Treasury {
    pub authority: Address,
    pub balances: Map<Address, u64>,
}

pub fn transfer_in_anchor(data: &mut [u8], signer: Address, to: Address, amount: u64) -> blubber::Result<()> {
    Treasury::edit(data, |mut treasury| {
        if treasury.authority() != signer {
            return Err(ErrorKind::Unauthorized.into());
        }
        let mut balances = treasury.balances();
        let [mut from, mut recipient] = balances.get_disjoint_mut([&signer, &to])?;
        from.set(from.get().checked_sub(amount).ok_or(ErrorKind::ArithmeticOverflow)?);
        recipient.set(recipient.get().checked_add(amount).ok_or(ErrorKind::ArithmeticOverflow)?);
        Ok(())
    })
}

fn main() -> blubber::Result<()> {
    let (authority, recipient) = (Address::new_from_array([1; 32]), Address::new_from_array([2; 32]));
    // In Anchor: let mut data = ctx.accounts.treasury.try_borrow_mut_data()?;
    let mut data = vec![0u8; 256];
    Treasury::init(&mut data, TreasuryInit { authority, balances: &[(authority, 1_000), (recipient, 50)] })?;
    transfer_in_anchor(&mut data, authority, recipient, 200)?;

    Treasury::verify(&data)?;
    let view = Treasury::open(&data)?;
    assert_eq!(view.balances()?.get(&authority)?, Some(800));
    assert_eq!(view.balances()?.get(&recipient)?, Some(250));
    Ok(())
}
```

## Create with PDA payers and spare capacity

`pinocchio::create` accepts `Payer::Prepaid`, `Payer::Signer`, or a System-owned `Payer::Pda` (seeds must end with the payer's bump byte), alongside initial `reserve` spare bytes and optional canonical PDA `pda_seeds`:

```rust,no_run
use blubber::{guard, pinocchio::{self, Payer}, pinocchio_sdk::{AccountView, ProgramResult}, prelude::*};

#[blubber::account]
pub struct Vault {
    pub bump: u8,
    pub authority: Address,
    pub entries: List<u64>,
}

pub fn create_with_pda_payer(
    program_id: &Address, state: &mut AccountView, authority: &Address, bump: u8,
    state_seeds: &[&[u8]], treasury: &AccountView, system_program: &AccountView, treasury_seeds: &[&[u8]],
) -> ProgramResult {
    let payer = Payer::Pda { payer: treasury, system_program, seeds: treasury_seeds };
    let _handle = pinocchio::create::<Vault>(state, program_id, payer, 64, Some(state_seeds), VaultInit { bump, authority: *authority, entries: &[] })?;
    Ok(())
}

pub fn append_prepaid(program_id: &Address, state: &mut AccountView, state_seeds: &[&[u8]], value: u64) -> ProgramResult {
    let state_addr = *state.address();
    let mut handle = pinocchio::open::<Vault>(state, program_id, |vault| {
        guard::require_pda(&state_addr, program_id, state_seeds, vault.bump())
    })?;
    handle.reserve(List::<u64>::entry_bytes(0)?, Payer::Prepaid)?;
    handle.edit(|mut vault| Ok(vault.entries().push(value)?))
}
```

## Trim and refund rent

Shrinking a collection only lowers `used_len`, turning freed space into spare bytes. Call `handle.trim(None)` to shrink without calling `Rent::get()`, or `handle.trim(Some(recipient))` to refund only the rent freed by shrinking (proved in Verus), keeping surplus SOL and CPI deposits untouched and keeping dust recipients rent-exempt:

```rust,no_run
use blubber::{guard, pinocchio, pinocchio_sdk::{AccountView, ProgramResult}, prelude::*};

#[blubber::account]
pub struct Log {
    pub authority: Address,
    pub items: List<u64>,
}

pub fn clear_and_refund(program_id: &Address, state: &mut AccountView, authority: &AccountView, recipient: &mut AccountView) -> ProgramResult {
    let signer = *guard::require_signer(authority)?;
    let mut handle = pinocchio::open::<Log>(state, program_id, |log| {
        guard::require_authority(log.authority(), &signer)
    })?;
    handle.edit(|mut log| Ok(log.items().clear()?))?;
    let _refunded = handle.trim(Some(recipient))?;
    Ok(())
}
```

## Close an account safely

Open the authenticated `Handle`, then call `.close(recipient)` (or `.tombstone(recipient)` for a permanent 16-byte tombstone). Blubber checks owner, writability, non-executable, non-zero lamports, exclusive borrow, header validity, and that `recipient` is writable, distinct, non-executable and ends rent-exempt. It writes the permanent closed marker (`[0xFF; 8]` plus `FLAG_CLOSED`) before draining lamports, blocking same-transaction revival with `ErrorKind::Closed`.

```rust,no_run
use blubber::{guard, pinocchio, pinocchio_sdk::{AccountView, ProgramResult}, prelude::*};

#[blubber::account]
pub struct CloseableQueue {
    pub authority: Address,
    pub values: List<u64>,
}

pub fn close_queue(program_id: &Address, state: &mut AccountView, authority: &AccountView, recipient: &mut AccountView) -> ProgramResult {
    let signer = *guard::require_signer(authority)?;
    pinocchio::open::<CloseableQueue>(state, program_id, |queue| {
        guard::require_authority(queue.authority(), &signer)
    })?
    .close(recipient)
}
```

## Pay from a program-owned treasury

`Payer` only accepts System-owned signers or PDAs because the System Program verifies their authority. When paying rent from a program-owned treasury PDA, verify the treasury's owner, seeds, writability, authority, distinctness from `state` and rent-exempt floor in your handler, move lamports directly, and pass `Payer::Prepaid`:

```rust,no_run
use blubber::{guard, pinocchio::Payer, pinocchio_sdk::{error::ProgramError, AccountView}, prelude::*};

pub fn fund_from_program_treasury(
    treasury: &mut AccountView, state: &mut AccountView, needed_lamports: u64, treasury_rent_floor: u64,
) -> core::result::Result<Payer<'static>, ProgramError> {
    guard::require_distinct(&[treasury.address(), state.address()])?;
    let next_treasury = treasury.lamports().checked_sub(needed_lamports)
        .filter(|&remaining| remaining >= treasury_rent_floor)
        .ok_or(Error::from(ErrorKind::RentShortfall))?;
    let next_state = state.lamports().checked_add(needed_lamports)
        .ok_or(Error::from(ErrorKind::ArithmeticOverflow))?;
    treasury.set_lamports(next_treasury);
    state.set_lamports(next_state);
    Ok(Payer::Prepaid)
}
```

## Grow an indexed string list

`List<Str>` automatically groups items into 32-item chunks with compact 2-byte inner end offsets ([byte layout](guide.md#how-the-bytes-are-laid-out)). Call `List::<Str>::entry_bytes(item_len)` to compute the worst-case spare bytes (including a possible chunk split) for `handle.reserve(...)` (or use `handle.edit_grow(...)`):

```rust
use blubber::prelude::*;

#[blubber::account]
pub struct Notes {
    pub messages: List<Str>,
    pub following: Str,
}

fn main() -> blubber::Result<()> {
    let init = NotesInit { messages: &["first"], following: "keep" };
    let used = Notes::encoded_len_of(&init)? as usize;
    let mut data = vec![0u8; used + List::<Str>::entry_bytes(6)? as usize];
    Notes::init(&mut data, init)?;

    let final_used = Notes::edit(&mut data, |mut notes| { notes.messages().push("second")?; Ok(notes.used_len() as usize) })?;
    assert_eq!(final_used - used, 8);
    Notes::verify(&data)?;
    let view = Notes::open(&data)?;
    assert_eq!(view.messages()?.get(1)?, Some("second"));
    assert_eq!(view.following()?, "keep");
    Ok(())
}
```

<a id="replace-a-collection"></a>
<a id="edit-disjoint-slots-and-batch-updates"></a>

## Edit non-overlapping slots and batch updates

- **`get_disjoint_mut([..])`:** Mutate several fixed slots on `List<T>` or `Map<K, V>` at once (`DuplicateIndex` on duplicates).
- **`extend(&[..])` / `set_<field>(&[..])`:** Append a fixed slice or replace an entire field in a single byte shift.
- **Uniform `&key` on `Map` and `Set`:** `get(&key)`, `contains_key(&key)`, `insert(&key, val)`, `upsert(&key, val)`, `remove(&key)`, `at_mut(&key)` and `contains(&key)` work uniformly across fixed keys (`&Address`, `&u64`) and `&str`.
- **`OptionMut::set(Some(v))` / `set_some(v)`:** Update variable `Option<T>` fields directly by value.
- **`as_<variant>_mut()` & `.rb()`:** Edit active variable enum variants in place; call `.rb()` before descending if you still need the parent handle.

```rust
use blubber::prelude::*;

#[blubber::record]
#[repr(u8)]
pub enum OrderStatus { Open = 0, PartialFill { filled: u64, memo: Str } = 1 }

#[blubber::account]
pub struct OrderBook {
    pub scores: List<u64>,
    pub labels: Map<Str, u64>,
    pub tag: Option<Str>,
    pub status: OrderStatus,
}

fn main() -> blubber::Result<()> {
    let mut data = [0u8; 512];
    OrderBook::init(&mut data, OrderBookInit {
        scores: &[10, 20, 30, 40],
        labels: &[("ask", 20), ("bid", 50)],
        tag: None,
        status: OrderStatusInit::PartialFill { filled: 10, memo: "init" },
    })?;

    OrderBook::edit(&mut data, |mut book| {
        book.scores().extend(&[50, 60])?;
        {
            let mut scores = book.scores();
            let [mut first, mut third, mut sixth] = scores.get_disjoint_mut([0, 2, 5])?;
            first.set(first.get() + 1); third.set(third.get() + 2); sixth.set(sixth.get() + 3);
        }
        book.labels().upsert("bid", 65)?;
        book.tag().set_some("live")?;
        if let Some(mut fill) = book.status().as_partial_fill_mut()? {
            fill.set_filled(25);
            fill.rb().memo()?.set("half")?;
        }
        Ok(())
    })?;

    OrderBook::verify(&data)?;
    let view = OrderBook::open(&data)?;
    assert_eq!((view.scores()?.get(0)?, view.scores()?.get(5)?, view.labels()?.get("bid")?), (Some(11), Some(63), Some(65)));
    assert_eq!(view.tag()?, Some("live"));
    assert!(matches!(view.status()?, OrderStatusRef::PartialFill { filled: 25, memo: "half" }));
    OrderBook::edit(&mut data, |mut book| book.set_scores(&[100, 200]))?;
    assert_eq!(OrderBook::open(&data)?.scores()?.len()?, 2);
    Ok(())
}
```

## Handle absence and callback errors

- `get`, `as_<variant>_mut()` and `some_mut()` return `Ok(None)` when absent; `at_mut(index_or_key)` consumes the child handle and returns `IndexOutOfBounds` or `MissingKey`.
- Each individual in-place edit validates before writing, leaving bytes untouched on `Err`. Inside a multi-step closure, earlier completed writes stay in the buffer until Solana rolls back the transaction, so propagate errors with `?`.

## Call another program

Wrap cross-program calls in `pinocchio::cpi_locked(&mut handle, |[state]| ...)` (or a tuple of 2 to 4 `&mut Handle` values of different account types). Blubber checks that no two handles share an address, sets `FLAG_CPI_LOCK` (`bytes[13] |= 0x02`) and drops borrows during the CPI, rejects re-entrant opens with `ErrorKind::CpiLocked`, and re-checks every account header before unlocking any handle on return.

To edit two Blubber accounts in one instruction, check `guard::require_distinct(&[first.address(), second.address()])?`, open both handles, and nest `first_handle.edit(|mut first| second_handle.edit(|mut second| ...))`. Closing, trimming or calling a CPI never resets Solana's 10,240-byte per-instruction growth cap.

## Migrate a Borsh account

Opcode 2 in [`programs/blubber-quickstart/src/migrate.rs`](../programs/blubber-quickstart/src/migrate.rs) migrates a Borsh `Queue` in place at the same address with zero heap allocation (tested in [`tests/mollusk/tests/quickstart.rs`](../tests/mollusk/tests/quickstart.rs)). Because Borsh `Vec<u64>` and Blubber `List<u64>` share the same `u32` count + packed `u64` layout, growth is +8 bytes (Blubber's 16-byte header replaces the 8-byte Borsh discriminator).

1. Verify authority signature, writability, owner, old discriminator and exact Borsh length before writing.
2. Resize by +8 bytes and fund any rent deficit (rolling back the resize if the transfer fails).
3. Call `blubber::transform::migrate_legacy::<Queue>` to shift trailing bytes via Verus-verified `blubber_core::transform`, write the exhaustive `QueuePrefix`, zero-fill trailing bytes, validate `Queue`, and write `Queue::DISCRIMINATOR` **last**.

For same-variable-tail schema upgrades (`Old -> New`), call `blubber::transform::migrate::<Old, New>` (or `handle.migrate::<New>(payer, ...)`). See [`docs/trust-model.md#migrate-an-account`](trust-model.md#migrate-an-account).

<a id="index-accounts-in-carbon-or-yellowstone-vixen"></a>

## Read and index accounts in Rust or TypeScript

Off-chain Rust clients and indexers (such as Carbon or Yellowstone Vixen) only need `blubber` with default features. Verify owner, non-executable flag (and expected address for single-account fetches), match `Queue::DISCRIMINATOR`, and call `Queue::verify` + `Queue::open`:

```rust
use blubber::prelude::*;

#[blubber::account]
pub struct Queue {
    pub authority: Address,
    pub values: List<u64>,
}

pub fn decode_queue(owner: &Address, program_id: &Address, executable: bool, data: &[u8]) -> Option<(Address, Vec<u64>)> {
    if owner != program_id || executable || data.len() < 8 {
        return None;
    }
    match data[..8].try_into().ok()? {
        Queue::DISCRIMINATOR => {
            Queue::verify(data).ok()?;
            let queue = Queue::open(data).ok()?;
            let values = queue.values().ok()?.iter().ok()?.collect::<blubber::Result<Vec<_>>>().ok()?;
            Some((queue.authority(), values))
        }
        _ => None,
    }
}
```

For TypeScript frontends and `@solana/kit`, export `&[Queue::EXPORT]` with `blubber::export_schema_json` (host `alloc`), generate `schema.ts` with [`blubber-codegen`](../tools/blubber-codegen/README.md) (`blubber-codegen --kit --out-ts ts/schema.ts blubber-schema.json`), and decode with [`blubber-client`](../clients/typescript/README.md#quickstart).

## Typed instruction payloads with `#[blubber::record]`

Define your program's instructions once as a `#[blubber::record]` `#[repr(u8)]` enum (reusing account state records and newtypes directly). Blubber encodes them as `[tag: u8][payload...]` with no 16-byte account header, zero heap allocation, and zero `unsafe`:

```rust
use blubber::prelude::*;

#[blubber::record(fixed)]
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
#[repr(u8)]
pub enum Side {
    Bid = 0,
    Ask = 1,
}

/// Put wide payloads (> 48 B) in a variable `#[blubber::record]` struct so
/// `MarketIxRef<'a>` stays small (`<= 40 B`) on Solana's 4 KiB SBF stack.
#[blubber::record]
pub struct OrderParams {
    pub market: Address,
    pub side: Side,
    pub price: u64,
    pub qty: u64,
    pub memo: Str,
}

#[blubber::record]
#[repr(u8)]
pub enum MarketIx {
    Close = 0,
    Deposit { amount: u64 } = 1,
    PlaceOrder(OrderParams) = 2,
    Execute { calldata: List<u8> } = 3,
}

fn main() -> blubber::Result<()> {
    // Host tests (`alloc`): encode straight to `Vec<u8>`
    let encoded = MarketIx::encode_vec(&MarketIxInit::Execute {
        calldata: &[0xDE, 0xAD, 0xBE, 0xEF],
    })?;

    // On-chain (Pinocchio): `guard::decode_ix::<MarketIx>(data)?` validates the full slice
    // and maps bad bytes to `ProgramError::InvalidInstructionData`.
    // Off-chain or generic `&[u8]`: `MarketIx::decode_slice(&encoded)?`
    match MarketIx::decode_slice(&encoded)? {
        MarketIxRef::Execute { calldata } => {
            assert_eq!(calldata.as_slice()?, &[0xDE, 0xAD, 0xBE, 0xEF]);
        }
        _ => unreachable!(),
    }

    // Zero-heap CPI encoding into a stack buffer (writes zero bytes if the buffer is too small)
    let mut buffer = [0u8; 64];
    let len = MarketIx::encode_slice(&MarketIxInit::Deposit { amount: 500 }, &mut buffer)?;
    assert_eq!(len, 9);
    assert!(matches!(
        MarketIx::decode_slice(&buffer[..len])?,
        MarketIxRef::Deposit { amount: 500 }
    ));
    Ok(())
}
```

- **Keep SBF stack frames small:** Mark each instruction handler `#[inline(never)]`, and put payloads with more than 48 bytes of fixed fields in a variable `#[blubber::record]` struct (its `Ref` view is only `24 B` on the stack).
- **TypeScript and Codama:** Export instruction enums alongside accounts with `blubber::export_schema_json_with_types(&[Market::EXPORT], &[MarketIx::WIRE_DESCRIPTOR])`, run `blubber-codegen --kit --out-ts ts/schema.ts --out-codama ts/codama.ts blubber-schema.json`, and encode or decode in TypeScript with `MarketIxSchema.encode({ __kind: 'Deposit', amount: 500n })` or `kitInstruction(MarketIxSchema, programAddress)` from `blubber-client/kit` (which checks the program address before decoding).
