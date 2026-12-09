# Editing recipes

This page is for a developer who already has a typed account editor open and needs to size a growth budget, settle rent, edit nested fields, replace a collection in one pass, or call another program.

If you are setting up your first schema or loading an account, start with [`docs/guide.md`](guide.md). For benchmark numbers, see [`docs/performance.md`](performance.md). Coding agents should also read [`docs/agents.md`](agents.md).

## Grow an indexed string list

You want to call `push("new")` on a `List<Str>` that already contains `"old"`. How much extra room do you ask for in `EditOptions`?

Capacity is the physical storage available to the account. The account header takes 12<!-- num:wire.account.header_bytes --> bytes: an 8<!-- num:wire.account.discriminator_bytes -->-byte discriminator and a 4<!-- num:wire.account.used_len_bytes -->-byte little-endian `used_len`. Used length includes the header and the live payload. Spare is the physical space beyond `used_len`. `encoded_len_of` measures and checks an initializer with its header, and account creation uses that measured length.

Variable-width collections use a directory. A directory is an offset table that finds variable-sized items. An indexed list starts with a 4<!-- num:wire.list.count_bytes -->-byte count and stores one 4<!-- num:wire.list.end_bytes -->-byte relative end per item except the last. The parent gives the last item's end, so that implicit end needs no stored entry.

Appending to an empty indexed list adds only the item's payload bytes, because its end is implicit. When you append `"new"` after `"old"`, `"old"` stops being the last item and now needs a stored end word.

So appending `"new"` after `"old"` takes 7<!-- num:recipe.indexed_append.encoded_growth_bytes --> bytes. 3<!-- num:recipe.indexed_append.payload_bytes --> hold the text `"new"`. 4<!-- num:wire.list.end_bytes --> store the new end word for `"old"`. Existing parent end words may move or receive updated offsets when the list grows, which does not add bytes to the encoding. Verus checks the move contract: a byte move preserves every byte outside its destination range.

Peak encoded growth is the largest addition to used bytes during your edits, including structural directory bytes. To budget extra allocation, subtract the opening spare from the peak encoded growth, floored at zero.

Headroom is the extra physical space an edit session asks for. The default is `Headroom::UpTo(0)`<!-- num-code:"Headroom::UpTo({{num:runtime.headroom.default_bytes}})" -->, which uses the existing allocation when the edit opens. If your account opens with 4<!-- num:recipe.indexed_append.opening_spare_bytes --> spare bytes, appending `"new"` needs 3<!-- num:recipe.indexed_append.additional_room_bytes --> more physical bytes, so you pass `Headroom::UpTo(3)`<!-- num-code:"Headroom::UpTo({{num:recipe.indexed_append.additional_room_bytes}})" -->.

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

In this host test, the `SliceStore` opens with 7<!-- num:recipe.indexed_append.host_spare_bytes --> spare bytes, so the append fits `Headroom::UpTo(0)`<!-- num-code:"Headroom::UpTo({{num:runtime.headroom.default_bytes}})" --> on-chain. See [`docs/guide.md#how-the-bytes-are-laid-out`](guide.md#how-the-bytes-are-laid-out) for the full layout rules.

## Pay rent or refund excess

The rent-exempt minimum is the lamport balance required for the physical allocation. Pinocchio's `Rent::get()?.try_minimum_balance(len)?` quotes it under SIMD-0194. When an account grows, its lamports must cover the new rent-exempt minimum. When an account does not grow, both `Funding::TopUp` and `Funding::Prepaid` keep the grandfathered rent floor (the lower of the current minimum and the opening lamports), so a network rent-rate hike does not fail shrinks or same-size edits.

`EditOptions` is `#[non_exhaustive]`, so build it from `EditOptions::from(funding)` with `.with_headroom(...)`, `.with_refund(...)` and `.with_sweep_surplus(true)`:
- `Funding::Prepaid` uses the account's existing lamport balance. Growth that the balance cannot cover is rejected before the payload changes.
- `Funding::TopUp { payer, system_program }` transfers any net rent deficit from `payer` using at most one System Program transfer. The `payer` must be writable, a signer, System-owned, and data-empty, or Blubber rejects the payer.
- `.with_refund(recipient)` refunds only the shrink rent delta by default; chain `.with_sweep_surplus(true)` to also sweep surplus lamports above the final physical allocation's rent requirement. Passing the same account for `payer` and `refund` is allowed. Your handler must check that the recipient is authorised to receive those funds, and Blubber checks writability and aliasing.

Passing `EditOptions::from(funding)` keeps your `Funding` choice with `Headroom::UpTo(0)`<!-- num-code:"Headroom::UpTo({{num:runtime.headroom.default_bytes}})" --> and no refund recipient.

Commit finishes the edit session and releases the Pinocchio account borrow. A successful scoped edit commits once for you and returns your closure's result alongside `CommitInfo`. Direct `commit` consumes the root editor, closes the store, releases the borrow guard, preserves at least the opening physical length unless trimming is requested, and settles rent if needed at the actual final `storage_len`.

By default, shrinking the logical `used_len` keeps freed bytes as spare capacity instead of trimming the physical allocation. If a requested physical trim fails, the valid encoded bytes stay intact and `CommitInfo` reports it in `shrink_error` if commit otherwise succeeds. If your edit callback returns an error, Blubber skips rent settlement and only attempts physical trim on drop; dropping an uncommitted store skips physical trim when the account was never admitted or is poisoned. Always return edit errors from your handler; never swallow an edit error and return `Ok(())`.

When initialising a new account, `create` and `create_pda` handle already-prefunded addresses safely, and `create_with_options` accepts `CreateOptions` for `Funding::Prepaid` zero-payer creation, `Funding::TopUpSigned` PDA rent payers, spare reserves and PDA seeds (`allocate_account` and `allocate_pda` remain as deprecated aliases). See [`docs/guide.md#size-and-fund-an-edit`](guide.md#size-and-fund-an-edit) for the entry walkthrough.

## Create with options, PDA payers and spare headroom

Use `CreateOptions` with `T::create_with_options` when you want zero-payer prefunded creation (`Funding::Prepaid`), a System-owned PDA rent payer (`Funding::TopUpSigned`), extra initial spare bytes (`.with_reserve`), or PDA state seeds (`.with_pda_seeds`). When storing a PDA account, derive the canonical bump on creation, verify the address against your program ID, and store that bump in a fixed field so later instructions verify the PDA without repeating a full bump search.

When editing an account that may already hold spare capacity from earlier shrinks or reserves, call `EditOptions::with_spare` (`Headroom::EnsureSpare`) instead of `Headroom::UpTo`: Blubber reads `used_len` from the account header and skips `resize` altogether when existing spare already covers your request.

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
    state_seeds: &[&[u8]],
    treasury: &AccountView,
    system_program: &AccountView,
    treasury_seeds: &[&[u8]],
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

Blubber intentionally omits a program-owned payer variant from `Funding`. A System-owned payer (`Funding::TopUp` or `Funding::TopUpSigned`) relies on the System Program checking the payer's signature or PDA signer seeds; a program-owned account has no such System check, so blindly debiting a caller-supplied program-owned account could drain an unrelated account owned by your program.

When your protocol funds rent from a program-owned treasury PDA, authenticate the treasury explicitly (verify its owner, PDA seeds and authority rules, keep it above its own rent-exempt minimum, and reject aliasing with `state`), move the lamports in your handler, and then run Blubber with `Funding::Prepaid`:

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

Use `T::with_close` (or `T::close` when authority was already checked) to close a Blubber account and reclaim its lamports. `with_close` authenticates the account owner, non-executable state and nonzero lamport balance, validates the writable destination (rejecting aliasing with the state account, the System Program, and executable destinations), runs your authority closure on a typed view, and only on `Ok` scrubs the 12<!-- num:wire.account.header_bytes -->-byte account header to zero, drops the borrow guard, closes the account, and credits `destination`. If your closure returns `Err`, the account stays untouched.

Authenticated loads (`ReadStore`, `Store`, `with_read`, `with_edit`, `close`, and `with_close`) reject zero-lamport accounts with `ErrorKind::Closed`, preventing same-transaction re-use of a drained account even if another instruction re-credits lamports to a scrubbed account.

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

Blubber provides sorted maps (`Map<K, V>`), range removal (`remove_range`), non-growing filtering (`retain` and `try_retain`), read-only reborrows (`try_read`), endpoint helpers (`try_first`, `try_last`, `try_first_key_value`, `try_last_key_value`, `pop_first`, `pop_last`, `first_entry`, `last_entry`), and double-ended iterators (`try_range` and reverse iteration):

- **Sorted allowlist or set:** Model a set with `Map<Address, bool>` (inserting `true`, checking membership with `contains_key`, removing individual entries with `remove`, or pruning in place with `remove_range` and `retain`).
- **Back-deletion and avoiding stale handles:** Removing from the back of a `List` (`pop`, `truncate`, or `remove_range` at the tail) avoids shifting every remaining element, unlike `remove(0)`. Never carry an index across a collection edit that shifts elements; re-query through `try_read` or `try_get`, iterate with `cursor_mut`, or batch removals with `remove_range` and `retain`.
- **Descending order books:** Because `Map<K, V>` sorts keys in ascending canonical order, either read and pop bids from the high end with `try_last_key_value`, `pop_last`, `last_entry`, and reverse double-ended iteration over `try_iter`, or store inverted keys (`!price`) so the highest bid sits at the front for ascending prefix scans (`try_first_key_value`, `pop_first`, `try_range`).
- **Multi-part composite keys:** Pack fixed big-endian fields into a `[u8; N]` key (for signed integers, flip the sign bit by XORing the leading big-endian byte with `0x80` to match Blubber's signed key order). For example, `[u8; 16]` packs `(market_id: u64, inverted_price: u64)` so entries sort by market first and highest price second.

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

A selector names a field, key, or index. A child editor changes one selected value, and a scoped callback borrows that child temporarily.

<!-- code:nested-string-edit -->
```rust
acct.records_mut().at_mut(1)?.name_mut().set("longer")?;
```

Here `at_mut` selects an existing list record and `set` replaces its nested string in place. If the new string has a different length, Blubber shifts the following bytes and updates the enclosing directory offsets.

Only one child editor can be live under a parent at a time. A child editor cannot change its parent collection's count or map keys, because that would invalidate the parent directory while you are navigating it. To step through items one by one, use a lending cursor (`cursor_mut`) or `try_for_each_mut`. For the other selector methods (`get_mut`, `into_get_mut`, `with_mut`, `try_get`), see the `ListMut` and `MapMut` rustdoc.

## Handle absence and callback errors

Choose your selector based on whether a missing item is normal or a bug:
- `get_mut` returns `Ok(None)` when the index or key is absent, as does `into_get_mut` for a missing map key. `with_mut` on a list skips its closure and returns `Ok(None)` when the index is out of bounds.
- `at_mut` requires the target to exist. It returns `IndexOutOfBounds` for a missing list index and `MissingKey` for a missing map key.

Rollback is how the Solana runtime restores account data and lamports when the transaction fails. Partial progress is what happens inside your session before that. If a callback edits an account and returns `Err` later in the same pass, the bytes written before the error are already in the account buffer. `try_for_each_mut` also stops on the first selection or callback error and leaves earlier completed item writes in storage.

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

In an on-chain handler, return the callback error with `?` so the transaction fails and the runtime rolls back the partial writes. If you ignore the error and the transaction succeeds, those partial writes stay on-chain. See [`docs/trust-model.md#reopen-after-a-handoff-or-error`](trust-model.md#reopen-after-a-handoff-or-error) for recovery rules in host code.

## Replace a collection

Replacing items one by one in a loop can shift the tail of the account on each length change. When you replace every value in a list or map, use a bulk method so Blubber lays out the collection in one edit:

- Use `fill` on a `ListMut` or `fill_values` on a `MapMut` to set every existing item to the same value.
- Use `rewrite_from` on a `ListMut` or `rewrite_values` on a `MapMut` when you have a slice of replacement inputs, one per existing item in entry order. Both check that your slice length matches the collection count before writing any bytes.
- Use `rewrite_values_from` on a `MapMut` when your slice carries `(K, V::Init<'_>)` pairs. It checks the count and checks that the supplied keys match the map's current canonical key order before writing.
- Use `rewrite_values_with` on a `MapMut<K, Str>` (with the `alloc` feature) when each new string is computed from the old string.

Writing longer replacements straight into the packed payload can overwrite unread bytes. Instead, `rewrite_values_with` stages the new strings in temporary heap memory before updating the account. You pass an `output_capacity` in bytes for one shared staging buffer and a closure `FnMut(&str, &mut [u8]) -> Result<usize>`. For each entry in key order, the closure receives the old string and the remaining slice of the staging buffer, writes the replacement bytes at the start of that slice, and returns the length written. If replacement lengths differ, Blubber also allocates a temporary ends buffer on the heap.

Budget the staging heap and the account headroom separately. `output_capacity` comes from the SBF heap, while net growth in the encoded map comes from the account's spare capacity or `Headroom`.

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

If the callback returns an error, writes invalid UTF-8, or exceeds `output_capacity` (returning `Capacity`), `rewrite_values_with` stops before modifying the account bytes and leaves the session unpoisoned. On a lazy mutable path, a detected source fault instead poisons the session and prevents commit.

For measured bulk-edit CU and heap costs, see [`docs/performance.md#replace-many-values`](performance.md#replace-many-values) and [`benchmarks/TRAVERSAL.md#ordinary-caller-costs`](../benchmarks/TRAVERSAL.md#ordinary-caller-costs).

## Migrate a Borsh account

You can convert an existing Borsh account to Blubber in place at the same address. Instruction opcode 2 in [`programs/blubber-quickstart/src/lib.rs`](../programs/blubber-quickstart/src/lib.rs) converts a program-owned Borsh `Queue` to Blubber's `Queue` without a heap allocator, and [`tests/mollusk/tests/quickstart.rs`](../tests/mollusk/tests/quickstart.rs) runs it on both SBF architectures (v0 and v3). This example shifts the payload in place because Borsh `Vec<u64>` and Blubber `List<u64>` both store a little-endian `u32` count followed by packed `u64` values.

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

The caller passes four accounts in order: the writable queue, the authority (signer), a writable payer (signer), and the System Program. The queue address does not sign. The handler only validates and charges the payer when the account needs more rent; when it does, the payer must be a System-owned account with empty data and sign.

A valid queue with `n` values grows from `44 + 8n` bytes to `48 + 8n` bytes: 4<!-- num:wire.account.used_len_bytes --> more bytes for Blubber's used-length word, inside Solana's 10,240<!-- num:runtime.invocation.growth_bytes -->-byte per-instruction growth window. Moving the payload costs CU in proportion to its length; see [`docs/performance.md`](performance.md).

The handler runs in this order so a failure leaves no bad state:

1. Check the authority signature and account writability first, then check the account owner, the old discriminator and the exact Borsh length before any write (this example rejects all trailing bytes; if your old layout reserved padding, apply its own layout rules).
2. Compute the new length and confirm the payer can cover the rent deficit with Pinocchio's `Rent::get()` and `try_minimum_balance`, so you do not resize an account you cannot fund.
3. Resize the account and transfer the rent deficit from the payer.
4. Shift the validated payload 4<!-- num:wire.account.used_len_bytes --> bytes, write the used length, and validate the destination payload.
5. Write the new discriminator last, because until it is written, no normal handler can load the half-written account.
6. Reopen the account with a checked load, and return any error to the runtime so the whole instruction rolls back.

Running the migration a second time fails the old-discriminator check. The address and any PDA seeds stay the same. Clients that decode the account data must switch to the new format.

### When your layout differs

An in-place shift only works when the wire layouts match. Borsh strings carry a length word while Blubber gives `Str` an exact byte region, map key encodings and ordering can differ, and reordered fields change wire positions.

For those accounts, parse and validate the old values, build the new schema's typed input, and call `initialize` into a staging buffer. For schemas with variable-size fields, the generated `encoded_len_of` gives the staging length, while [`crates/blubber/tests/it/migration.rs`](../crates/blubber/tests/it/migration.rs) shows the staging and publish order in a fixed-size buffer. On chain, check growth and funding before writing, copy the verified encoding from byte 8<!-- num:wire.account.discriminator_bytes --> onward under an exclusive borrow, verify the destination, write the new discriminator last, and reopen with a checked load. Borsh enums use a variant index byte followed by Borsh-encoded fields, whereas Blubber variable enums use Format 1 nested framing (and fixed enums pad every variant to the enum's fixed width), so migrate Borsh enums through the decode-and-stage path above.

Blubber 0.3.0<!-- num:release.blubber.version --> has no allocator-free general converter; your program supplies the old decoder and the staging space. A larger conversion may need an allocator or a migration planned across instructions; see [`docs/trust-model.md#migrate-an-account`](trust-model.md#migrate-an-account).

## Call another program

A CPI is a call to another on-chain program, and a handoff is any point where your handler yields control over the account. A live Blubber editor can conflict with a CPI that reads or writes the account, and a borrowed read can conflict with a CPI that writes it.

Before making a CPI:
1. Finish your scoped edit (or call `commit` on a direct editor) and drop every borrowed view into the account data.
2. Invoke the other program.
3. Reload the account afterwards.

If the other program could have modified the account or broken your writer history, reopen with a checked load (`ReadStore::load_checked` or `with_edit_checked`) so Blubber scans the full encoding before you touch it again. See [`docs/trust-model.md#reopen-after-a-handoff-or-error`](trust-model.md#reopen-after-a-handoff-or-error) for the policy.

Closing, trimming, or making a CPI and reopening does not reset Solana's per-invocation growth budget. The tests in [`tests/mollusk/tests/tour.rs`](../tests/mollusk/tests/tour.rs) and [`tests/mollusk/tests/invocation_boundaries.rs`](../tests/mollusk/tests/invocation_boundaries.rs) exercise the 10,240<!-- num:runtime.invocation.growth_bytes -->-byte growth window above the account's length at the start of the top-level instruction. The separate account maximum is 10<!-- num:runtime.account.max_mib --> MiB.

## Decode raw account bytes across clients

Blubber accounts are plain Format 1 binary buffers, so any client (including Anchor frontends, raw RPC scripts, or `@solana/kit` apps) can decode them directly from raw bytes without a framework plugin:

```ts
import { b } from '@blubber/client';

const Queue = b.account('account:Queue', {
  authority: b.address(),
  values: b.list(b.u64()),
});

// Works on raw bytes from getAccountInfo, Anchor provider.connection, or @solana/kit:
const info = await connection.getAccountInfo(queuePubkey);
if (!info || !info.owner.equals(PROGRAM_ID) || info.executable) throw new Error('invalid account');
const queue = Queue.decode(new Uint8Array(info.data));
```

In Rust off-chain code, pass the raw `&[u8]` slice straight to `Queue::load(bytes)` after verifying the account address, owner and non-executable flag (see [`docs/guide.md#read-an-account-from-a-rust-client`](guide.md#read-an-account-from-a-rust-client)).

## Index accounts in Carbon or Yellowstone Vixen

Off-chain Rust indexers such as SevenLabs Carbon and Triton Yellowstone Vixen can decode Blubber accounts directly by depending on `blubber` with `features = ["alloc", "derive"]` (no `pinocchio` feature required). Check the account owner and the 8<!-- num:wire.account.discriminator_bytes -->-byte `AccountSchema::DISCRIMINATOR` prefix, validate with `T::load`, and call `to_owned` when forwarding owned structs to downstream processors:

<!-- doctest-ignore: demonstrates integration with external Carbon or Yellowstone Vixen indexer traits -->
```rust,ignore
use blubber::{AccountSchema, Address, List, OwnedSchema};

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
