# Editing recipes

Start here once you have a schema and handler running and need to size headroom, settle or refund rent, close accounts, prune collections, replace values in bulk, migrate from Borsh, call another program or decode accounts in an indexer.

If you are setting up your first schema or loading an account, start with [`docs/guide.md`](guide.md). For benchmark numbers, see [`docs/performance.md`](performance.md). Coding agents should check [`docs/agents.md`](agents.md).

## Grow an indexed string list

You want to call `push("new")` on a `List<Str>` that already holds `"old"`. How much headroom do you request in `EditOptions`?

Variable-width collections store a 4-byte end offset for every item except the last; see [`docs/guide.md#how-the-bytes-are-laid-out`](guide.md#how-the-bytes-are-laid-out). Appending `"new"` after `"old"` takes 7 encoded bytes: 3 bytes for `"new"` plus 4 bytes for `"old"`'s new end offset.

To budget extra allocation, subtract existing spare bytes from peak encoded growth, floored at zero. The default is `Headroom::UpTo(0)`. If your account opens with 4 spare bytes, appending `"new"` needs 3 more physical bytes, so pass `Headroom::UpTo(3)`.

<!-- code:indexed-append -->
```rust
#[test]
fn indexed_append_preserves_sibling() -> blubber::Result<()> {
    let init = NotesInit {
        messages: &["old"],
        following: "keep",
    };
    let used = Notes::encoded_len_of(&init)? as usize;
    let mut bytes = vec![0; used + 7];
    let mut store = SliceStore::new(&mut bytes);
    let mut notes = Notes::initialize(&mut store, init)?;
    let new = "new";
    notes.messages_mut().push(new)?;
    let growth = notes.commit()?.used_len as usize - used;
    assert_eq!(new.len(), 3);
    assert_eq!(growth, 7);
    let runtime_spare = 4;
    assert_eq!(growth - runtime_spare, 3);

    let notes = Notes::load(&bytes)?;
    assert_eq!(notes.messages().try_get(1)?, Some("new"));
    assert_eq!(notes.following(), "keep");
    Ok(())
}
```

In this host test, `SliceStore` opens with 7 spare bytes, so the append fits inside `Headroom::UpTo(0)` on-chain.

## Pay rent or refund excess

Pinocchio queries the current rent rate from the runtime with `Rent::get()?.try_minimum_balance(len)?`. When an account grows, its lamports must cover the new rent-exempt minimum. When it does not grow, both `Funding::TopUp` and `Funding::Prepaid` keep the lower of the current minimum and the account's opening lamports, so a network rent hike cannot break shrinks or same-size edits.

Build `EditOptions` from `EditOptions::new(funding)` (default `Headroom::UpTo(0)` and no refund recipient):

- **`Funding::Prepaid`** - uses existing account lamports and rejects growth before changing the payload if the balance is short.
- **`Funding::TopUp { payer, system_program }`** - transfers any net rent deficit from a writable, signing, System-owned, data-empty `payer` in at most one transfer.
- **`.with_refund(recipient)`** - returns rent freed when the account shrinks physically. Passing the same account for `payer` and `recipient` is allowed. Your handler checks that `recipient` is authorised to receive those funds; Blubber checks writability and aliasing.
- **`.with_sweep_surplus(true)`** - also sweeps any surplus lamports above the final rent requirement to `recipient`.

Shrinking a collection only frees logical `used_len` into spare capacity. Commit keeps at least the opening physical length by default, so **`.with_refund(recipient)` refunds nothing unless your edit calls `shrink_to_fit()`**:

```rust,no_run
use blubber::{
    pinocchio::{EditOptions, Funding},
    pinocchio_sdk::AccountView,
    Address, List,
};

#[blubber::schema(account)]
pub struct Log {
    pub items: List<u64>,
}

fn trim_and_refund(
    program_id: &Address,
    state: &mut AccountView,
    recipient: &mut AccountView,
) -> blubber::Result<u64> {
    let (_trimmed, info) = Log::with_edit_options(
        state,
        program_id,
        EditOptions::new(Funding::Prepaid).with_refund(recipient),
        |log| {
            log.items_mut().clear()?;
            log.shrink_to_fit()
        },
    )?;
    Ok(info.refunded)
}
```

If a physical trim fails, valid encoded bytes stay intact and `CommitInfo::shrink_error` reports the error when commit succeeds. If your callback returns `Err`, Blubber skips rent settlement; dropping an uncommitted store skips physical trim when the load failed before opening or the session is poisoned. Always return edit errors with `?` so the runtime rolls back the transaction.

## Create with options, PDA payers and spare headroom

Use `T::create_with_options` with `CreateOptions` when you want zero-payer prefunded creation (`Funding::Prepaid`), a System-owned PDA rent payer (`Funding::TopUpSigned`), initial spare bytes (`.with_reserve`) or PDA state seeds (`.with_pda_seeds`).

Both `state_seeds` and `PdaPayer.seeds` **must include the bump byte as the final seed slice**. Derive the canonical bump on creation, verify the address against your program ID and store the bump in a fixed field so later instructions skip a full bump search. `create_with_options` fails if `state` already holds data or is not System-owned.

When editing an account that may already hold spare bytes from earlier shrinks or reserves, call `EditOptions::with_spare(n)` (`Headroom::EnsureSpare(n)`). Blubber reads `used_len` from the header and skips `resize` whenever existing spare already covers `n`.

```rust,no_run
use blubber::{
    pinocchio::{CreateOptions, EditOptions, Funding, PdaPayer},
    pinocchio_sdk::AccountView,
    Address, List,
};

#[blubber::schema(account)]
pub struct Vault {
    pub bump: u8,
    pub authority: Address,
    pub entries: List<u64>,
}

fn create_with_pda_payer(
    program_id: &Address,
    state: &mut AccountView,
    authority: &Address,
    bump: u8,
    state_seeds: &[&[u8]], // Must end with &[bump].
    treasury: &AccountView,
    system_program: &AccountView,
    treasury_seeds: &[&[u8]], // Must end with &[treasury_bump].
) -> blubber::Result<()> {
    let pda_payer = PdaPayer {
        payer: treasury,
        system_program,
        seeds: treasury_seeds,
    };
    Vault::create_with_options(
        state,
        program_id,
        CreateOptions::new(Funding::TopUpSigned(&pda_payer))
            .with_reserve(64)
            .with_pda_seeds(state_seeds),
        VaultInit {
            bump,
            authority: *authority,
            entries: &[],
        },
    )?;
    Ok(())
}

fn append_with_spare(
    program_id: &Address,
    state: &mut AccountView,
    value: u64,
) -> blubber::Result<()> {
    Vault::with_edit_options(
        state,
        program_id,
        EditOptions::new(Funding::Prepaid).with_spare(8),
        |vault| vault.entries_mut().push(value),
    )?;
    Ok(())
}
```

## Pay from a program-owned treasury

Blubber intentionally omits a program-owned payer from `Funding`. A System-owned payer (`TopUp` or `TopUpSigned`) relies on the System Program checking the payer's signature or PDA seeds. A program-owned account has no such System check, so blindly debiting a caller-supplied program-owned account could drain an unrelated account owned by your program.

When your protocol pays rent from a program-owned treasury PDA, authenticate the treasury yourself (check owner, PDA seeds, writability, authority, no aliasing with `state`, and that it stays above its rent-exempt minimum), move the lamports in your handler, and then run Blubber with `Funding::Prepaid`:

```rust,no_run
use blubber::{
    pinocchio::{EditOptions, Funding},
    pinocchio_sdk::{AccountView, Address},
    ErrorKind,
};

fn fund_from_program_treasury(
    treasury: &mut AccountView,
    state: &mut AccountView,
    needed_lamports: u64,
    treasury_rent_floor: u64,
) -> blubber::Result<()> {
    // Caller must already have verified treasury's owner, PDA address, and authority.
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
    // Now call State::with_edit_options(state, program_id, EditOptions::new(Funding::Prepaid)..., ...).
    let _ = EditOptions::new(Funding::Prepaid);
    Ok(())
}
```

## Close an account safely

Use `T::with_close` when the authority lives inside the account, or `T::close` when you already verified authority externally. `with_close` checks the account owner, `!executable`, nonzero lamports and destination validity (writable, not `state`, not the System Program, not executable). It runs your closure on a typed view, and only on `Ok` zeroes the 12-byte header, drops the borrow guard, closes the account and credits `destination`. If your closure returns `Err`, the account stays untouched.

Authenticated loads (`ReadStore`, `Store`, `with_read`, `with_edit`, `close` and `with_close`) reject zero-lamport accounts with `ErrorKind::Closed`, so another instruction cannot revive a scrubbed account in the same transaction.

```rust,no_run
use blubber::{pinocchio_sdk::AccountView, Address, ErrorKind, List};

#[blubber::schema(account)]
pub struct CloseableQueue {
    pub authority: Address,
    pub values: List<u64>,
}

fn close_queue(
    program_id: &Address,
    state: &mut AccountView,
    authority: &AccountView,
    destination: &mut AccountView,
) -> blubber::Result<u64> {
    if !authority.is_signer() {
        return Err(ErrorKind::Unauthorized.into());
    }
    let signer = *authority.address();
    let ((), drained) = CloseableQueue::with_close(state, program_id, destination, |queue| {
        if queue.try_authority()? != signer {
            return Err(ErrorKind::Unauthorized.into());
        }
        Ok(())
    })?;
    Ok(drained)
}
```

## Navigate, prune and model sets or order books

`Map<K, V>` keeps keys sorted, and both lists and maps support in-place pruning without heap allocation:

- **Sorted allowlist or set** - Model a set as `Map<Address, bool>`. Check membership with `contains_key`, delete single entries with `remove`, or prune ranges and predicates in place with `remove_range`, `retain` and `try_retain`. Batch sorted inserts or deletions in one pass with `extend_sorted` and `remove_sorted` (both require strictly ascending unique keys).
- **Tail removal and swaps** - Removing from the tail (`pop`, `truncate` or `remove_range` on a `List`, or `pop_last` and `pop_last_n` on a `Map`) avoids shifting every remaining element, unlike `remove(0)`. On fixed-width lists, when element order does not matter, call `swap_remove` to replace the removed slot with the last item in O(1); it returns `InvalidSchema` on variable-width lists.
- **Random access and cursor walks** - Never hold an index across a shifting edit at the front or middle of a collection. Re-query through `try_read` or `try_get`, or walk with `cursor_mut` (which also supports `next_back` on fixed lists and maps). For repeated random-access reads, in-place field writes and disjoint `get_two_mut` swaps without re-walking the account header, open `fixed_mut()` (`FixedListMut` or `FixedMapMut`).
- **Descending order books** - Because `Map<K, V>` sorts keys ascending, you can work from the high end or invert keys so the highest bid sits at the front. For reads on `MapRef` (or via `try_read()?` on `MapMut`), use `try_last_key_value` and `.rev()` on `try_iter` at the high end, or `try_first_key_value` and `try_range` with inverted keys (`!price`). For edits on `MapMut`, use `pop_last`, `pop_last_n` and `last_entry` at the high end, or `pop_first` and `pop_first_n` with inverted keys.
- **Multi-part composite keys** - Pack fixed big-endian fields into `[u8; N]`. For signed integers, XOR the leading big-endian byte with `0x80` so byte order matches signed order. For example, `[u8; 16]` packs `(market_id: u64, !price: u64)` so entries sort by market first and highest price second.

```rust
use blubber::{Map, SliceStore};

#[blubber::schema(account)]
pub struct OrderBook {
    pub allowlist: Map<u64, bool>,
    pub bids: Map<[u8; 16], u64>,
}

fn composite_bid_key(market_id: u64, price: u64) -> [u8; 16] {
    let mut key = [0u8; 16];
    key[..8].copy_from_slice(&market_id.to_be_bytes());
    key[8..].copy_from_slice(&(!price).to_be_bytes());
    key
}

fn main() -> blubber::Result<()> {
    let mut buf = [0u8; 512];
    let mut store = SliceStore::new(&mut buf);
    let mut book = OrderBook::initialize(
        &mut store,
        OrderBookInit {
            allowlist: &[(1, true), (2, true), (3, true), (4, true)],
            bids: &[
                (composite_bid_key(7, 250), 20),
                (composite_bid_key(7, 100), 50),
            ],
        },
    )?;

    // Prune allowlist in place without allocating.
    book.allowlist_mut().remove_range(2..4)?;
    book.allowlist_mut().retain(|id, _| id != 1)?;
    assert_eq!(book.allowlist_mut().try_read()?.len(), 1);

    // Highest bid for market 7 sits at the front under inverted price keys.
    let (best_key, best_qty) = book.bids_mut().pop_first()?.unwrap();
    let best_price = !u64::from_be_bytes(best_key[8..].try_into().unwrap());
    assert_eq!((best_price, best_qty), (250, 20));
    book.commit()?;
    Ok(())
}
```

## Edit a selected value

A child editor changes one selected field, index or map entry, and a scoped callback borrows that child temporarily:

<!-- code:nested-string-edit -->
```rust
acct.records_mut().at_mut(1)?.name_mut().set("longer")?;
```

`at_mut` selects an existing record and `set` replaces its nested string in place, shifting following bytes and updating enclosing directory offsets if the length changes. Only one child editor can be live under a parent at a time, and a child editor cannot change its parent's item count or map keys. To walk items one by one, use `cursor_mut` or `try_for_each_mut`.

## Handle absence and callback errors

Pick your selector based on whether a missing item is normal or an error:

- `get_mut(&mut self)` borrows and returns `Ok(None)` when an index, key or `Option` payload is absent; `into_get_mut(self)` does the same while consuming the parent handle. `with_mut` on a list skips its closure and returns `Ok(None)` when the index is out of bounds.
- `at_mut(self)` and `some_mut(self)` consume the handle and require the target to exist, returning `IndexOutOfBounds` for a list, `MissingKey` for a map or `MissingValue` for an option.

If a callback edits the account and then returns `Err`, the bytes written before the error stay in the buffer until transaction rollback. `try_for_each_mut` also stops on the first error and leaves earlier item writes in storage:

<!-- code:callback-progress -->
```rust
#[test]
fn list_callback_absence_and_partial_progress() -> blubber::Result<()> {
    let mut bytes = [0; 96];
    let mut store = SliceStore::new(&mut bytes);
    let mut notes = Notes::initialize(
        &mut store,
        NotesInit {
            messages: &["old"],
            following: "keep",
        },
    )?;
    let absent = notes.messages_mut().with_mut(9, |_| {
        Err::<(), blubber::Error>(ErrorKind::InvalidBoundary.into())
    })?;
    assert_eq!(absent, None);

    let edit = notes.messages_mut().with_mut(0, |message| {
        message.set("written")?;
        Err::<(), blubber::Error>(ErrorKind::InvalidBoundary.into())
    });
    assert_eq!(edit, Err(ErrorKind::InvalidBoundary.into()));
    assert_eq!(notes.messages().try_get(0)?, Some("written"));
    Ok(())
}
```

Always propagate callback errors with `?` so the runtime rolls back partial writes. See [`docs/trust-model.md#reopen-after-a-handoff-or-error`](trust-model.md#reopen-after-a-handoff-or-error) for host recovery.

## Replace a collection

Replacing variable-width items in a loop shifts the tail on every length change. Use a bulk method to lay out the collection in one pass:

- **`fill` (`ListMut`) and `fill_values` (`MapMut`)** - set every existing item to the same value.
- **`rewrite_from` (`ListMut`) and `rewrite_values` (`MapMut`)** - pass a slice of replacement inputs matching the existing count. Both verify the slice length before writing.
- **`rewrite_values_from` (`MapMut`)** - pass `(K, V::Init<'_>)` pairs; verifies count and canonical key order before writing.
- **`rewrite_with` (`ListMut<Str>`, requires `alloc`) and `rewrite_values_with` (`MapMut<K, Str>`, requires `alloc`)** - compute each new string from its old string without overwriting unread bytes. For same-length in-place UTF-8 edits on a single `StrMut`, call `as_str_mut` instead of copying and calling `set`.

`rewrite_values_with` stages new strings in a heap buffer of `output_capacity` bytes before updating the account. Your closure `FnMut(&str, &mut [u8]) -> Result<usize>` receives each old string and the remaining staging slice in key order, writes the replacement at the start of the slice and returns the length written. If the replacement strings have unequal byte lengths, Blubber also allocates a temporary end-offset buffer on the heap.

Budget staging heap (`output_capacity`) and account headroom (`Headroom` and spare bytes) separately:

<!-- code:map-transform -->
```rust
#[test]
fn doc_map_transform_and_short_output() -> blubber::Result<()> {
    let mut bytes = [0; 64];
    initialized(&mut bytes, &[(1, "aa"), (3, "bb")]);
    let before = bytes;
    let mut store = SliceStore::new(&mut bytes);
    let mut root = OldStrings::load_checked_mut(&mut store)?;
    let upper = |old: &str, output: &mut [u8]| {
        let output = output.get_mut(..old.len()).ok_or(ErrorKind::Capacity)?;
        output.copy_from_slice(old.as_bytes());
        output.make_ascii_uppercase();
        Ok(output.len())
    };
    let short = root.values_mut().rewrite_values_with(3, upper);
    assert_eq!(short, Err(ErrorKind::Capacity.into()));
    root.commit()?;
    assert_eq!(bytes, before);

    let mut store = SliceStore::new(&mut bytes);
    let mut root = OldStrings::load_checked_mut(&mut store)?;
    root.values_mut().rewrite_values_with(4, upper)?;
    root.commit()?;
    let root = OldStrings::load(&bytes)?;
    assert_eq!(
        root.values().iter().collect::<Vec<_>>(),
        [(1, "AA"), (3, "BB")]
    );
    Ok(())
}
```

If the callback returns an error, writes invalid UTF-8 or exceeds `output_capacity` (`ErrorKind::Capacity`), `rewrite_values_with` stops before changing account bytes and leaves the session unpoisoned. On a lazy mutable path, finding corrupt bytes already in the account poisons the session and blocks commit. See [`docs/performance.md#replace-many-values`](performance.md#replace-many-values) and [`benchmarks/TRAVERSAL.md#staging-and-heap`](../benchmarks/TRAVERSAL.md#staging-and-heap).

## Migrate a Borsh account

You can convert an existing Borsh account to Blubber in place at the same address. Opcode 2 in [`programs/blubber-quickstart/src/lib.rs`](../programs/blubber-quickstart/src/lib.rs) converts a program-owned Borsh `Queue` to Blubber's `Queue` without a heap allocator, and [`tests/mollusk/tests/quickstart.rs`](../tests/mollusk/tests/quickstart.rs) tests it on SBF v0 and v3. This shift works in place because Borsh `Vec<u64>` and Blubber `List<u64>` both store a little-endian `u32` count followed by packed `u64` values:

<!-- code:borsh-migrate -->
```rust
fn migrate(
    program_id: &Address,
    state: &mut AccountView,
    authority: &AccountView,
    payer: &AccountView,
    system_program: &AccountView,
) -> blubber::Result<()> {
    if !authority.is_signer() {
        return Err(ProgramError::MissingRequiredSignature.into());
    }
    if !state.is_writable() {
        return Err(ErrorKind::NotWritable.into());
    }
    let new_len = checked_migration_len(state, program_id, authority.address())?;
    let top_up = migration_top_up(state, payer, system_program, new_len)?;
    state.resize(new_len as usize)?;
    if top_up != 0 {
        Transfer {
            from: payer,
            to: state,
            lamports: top_up,
        }
        .invoke()?;
    }
    publish_queue(state, new_len)?;
    Queue::with_read_checked(state, program_id, |_| Ok(()))
}
```

The caller passes four accounts in order: the writable queue, the signing authority, a writable signing payer and the System Program. The queue address does not sign. The handler validates and charges `payer` only when rent increases; when it does, `payer` must be a signing, System-owned account with empty data.

A queue with `n` values grows from `44 + 8n` bytes to `48 + 8n` bytes: 4 extra bytes for `used_len`, well inside Solana's 10,240-byte per-instruction growth window. Moving the payload costs CU proportional to its length; see [`docs/performance.md`](performance.md).

The handler runs in this order so a failure leaves no bad state:

1. Check authority signature, writability, account owner, old discriminator and exact Borsh length before writing.
2. Compute the new length and verify `payer` can cover the rent deficit before resizing.
3. Resize the account and transfer any rent deficit.
4. Shift the validated payload 4 bytes, write `used_len` and validate the destination payload.
5. Write the new discriminator last so no normal handler can load half-migrated bytes.
6. Reopen with a checked load and return any error so the instruction rolls back.

Running migration twice fails the old-discriminator check. The address and PDA seeds stay unchanged; off-chain clients must switch to decoding Blubber's layout.

### Stage a differing layout

An in-place shift only works when wire layouts match. Borsh strings carry a length prefix while Blubber stores a directory of end offsets, map key encodings can differ, and Borsh enums differ from Blubber's variable and padded fixed enums.

For differing layouts, decode and validate the old bytes, build the new schema's input and write into a staging buffer sized with `encoded_len_of`. See [`crates/blubber/tests/it/migration.rs`](../crates/blubber/tests/it/migration.rs) for a fixed-buffer staging example. On-chain, check growth and funding before writing, copy the verified encoding from byte 8 onward under an exclusive borrow, validate the destination, write the new discriminator last and reopen with a checked load.

Blubber 0.4.1 has no allocator-free general converter; your program supplies the old decoder and staging space. Larger conversions may need an allocator or a multi-instruction migration; see [`docs/trust-model.md#migrate-an-account`](trust-model.md#migrate-an-account).

## Call another program

A live Blubber editor conflicts with a CPI that reads or writes the same account, and a borrowed view conflicts with a CPI that writes it. Before making a CPI:

1. Finish your scoped edit (or call `.commit()` on a direct editor) and drop every borrowed view into the account.
2. Invoke the other program.
3. Reload the account afterwards.

If the callee could have modified the account, reopen with a checked load (`ReadStore::load_checked` or `with_edit_checked`) so Blubber scans all used bytes before you touch it again; see [`docs/trust-model.md#reopen-after-a-handoff-or-error`](trust-model.md#reopen-after-a-handoff-or-error).

Closing, trimming or calling a CPI does not reset Solana's per-invocation growth budget. [`tests/mollusk/tests/tour.rs`](../tests/mollusk/tests/tour.rs) and [`tests/mollusk/tests/invocation_boundaries.rs`](../tests/mollusk/tests/invocation_boundaries.rs) test the 10,240-byte window above the account's length at top-level instruction entry (and the separate 10 MiB account cap).

## Decode accounts in TypeScript or Rust indexers

Blubber accounts are plain byte buffers with a fixed 12-byte header. In TypeScript, generate `schema.ts` from your Rust structs with [`blubber-codegen`](../tools/blubber-codegen/README.md):

```bash
blubber-codegen --kit --out-ts ts/schema.ts src/
```

Or declare the schema by hand with [`blubber-client`](../clients/typescript/README.md) and fetch it via `@solana/kit` (if you decode raw bytes from another RPC client, verify the owner and `!executable` yourself):

```ts
import { b } from 'blubber-client';
import { fetchBlubberAccount } from 'blubber-client/kit';

const Queue = b.account('account:Queue', {
  authority: b.address(),
  values: b.list(b.u64()),
}).assertContract({
  discriminatorHex: 'cbb2afe96ff51a18',
  minAccountLen: 48,
});

const account = await fetchBlubberAccount(rpc, queueAddress, Queue, { programAddress });
```

In off-chain Rust clients, pass `&[u8]` to `Queue::load(bytes)` after verifying address, owner and `!executable` (or `Queue::load_fixed_prefix(bytes)` when reading only fixed fields); see [`docs/guide.md#read-an-account-from-a-rust-client`](guide.md#read-an-account-from-a-rust-client). In TypeScript, see [`blubber-client/view`](../clients/typescript/README.md#lazy-zero-copy-views-blubber-clientview) for reading large accounts without decoding every item, and [`blubber-client/kit`](../clients/typescript/README.md#fetch-accounts-with-solanakit) for chunked multi-account fixed-prefix fetches.

### Index accounts in Carbon or Yellowstone Vixen

Off-chain Rust indexers such as SevenLabs Carbon and Triton Yellowstone Vixen can decode Blubber accounts by depending on `blubber` with `features = ["alloc", "derive"]` (no `pinocchio` feature needed). Match the owner and the 8-byte `AccountSchema::DISCRIMINATOR` prefix, validate with `T::load` and call `to_owned` to forward owned structs:

<!-- doctest-ignore: demonstrates integration with external Carbon or Yellowstone Vixen indexer traits -->
```rust,ignore
use blubber::{AccountSchema, Address, List};

#[blubber::schema(account)]
pub struct Queue {
    pub authority: Address,
    pub values: List<u64>,
}

pub enum IndexedAccount {
    Queue(QueueOwned),
}

pub fn decode_program_account(owner: &Address, program_id: &Address, data: &[u8]) -> Option<IndexedAccount> {
    if owner != program_id || data.len() < 8 {
        return None;
    }
    match data[..8].try_into().ok()? {
        Queue::DISCRIMINATOR => {
            let view = Queue::load(data).ok()?;
            Some(IndexedAccount::Queue(view.to_owned().ok()?))
        }
        _ => None,
    }
}
```

See [`examples/03-launchpad/indexer`](https://github.com/moshthepitt/blubber-examples/tree/main/examples/03-launchpad/indexer) in `blubber-examples` for a discriminator-dispatch Rust indexer example.
