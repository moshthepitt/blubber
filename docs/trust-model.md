# Trust model

Every Blubber account open makes the validation trade-off explicit at the call site. Pick lazy open for trusted program-owned accounts, path-checked open for `O(log n)` lookups on `PagedMap`/`PagedSet`, and checked open whenever bytes may have been written outside Blubber.

For the binary layout and identity hashes, read [`SPEC.md`](../SPEC.md). For Verus proofs and test coverage, read [`ASSURANCE.md`](../ASSURANCE.md).

## Choose a load

Blubber exposes three open modes on both `&[u8]`/`&mut [u8]` (`Account`) and `blubber::pinocchio`:

- **Lazy open (default: `open`, `edit`, `.read`, `.edit`)** - Checks the 16-byte account header (discriminator, wire version, not closed, not CPI-locked, valid `used_len`) in `O(1)` time without scanning unvisited fields. Every field you touch is bounds-checked and domain-checked, never panics, and failed edits write zero bytes.
- **Path-checked open (`open_path_checked`, `.read_path_checked`)** - Lazy open plus full root-to-leaf page, separator-key, sorted-key, slot-bound and value checks on every `PagedMap` / `PagedSet` lookup in `O(log n)` time. Checks the traversed path without scanning unrelated pages.
- **Checked open (`open_verified`, `edit_verified`, `.read_verified`, `.edit_verified`)** - Checks the 16-byte header and scans every used byte in `bytes[16..used_len]` against the full recursive schema in `O(n)` time before returning a view or running your closure.

| Account history and entry point | What to call | What it checks |
| --- | --- | --- |
| Program-owned account with Blubber writer history (normal on-chain reads and edits) | `T::open`, `T::edit`, `pinocchio::account().read`, `.edit` | On Pinocchio: owner, not executable, non-zero lamports, writability and exclusive borrow for edits, 16-byte header (version, not closed, not CPI-locked, `used_len`), plus bounds/domain checks on touched paths. |
| Large `PagedMap` / `PagedSet` lookup needing path integrity without an `O(n)` scan | `T::open_path_checked`, `pinocchio::account().read_path_checked` | Lazy open plus every page, level step, separator key bound, sorted key order, slot bound and decoded value along the root-to-leaf lookup path. |
| Untrusted bytes, RPC responses, post-CPI checks, or raw-write recovery | `T::open_verified`, `T::edit_verified`, `pinocchio::account().read_verified`, `.edit_verified` | Full `O(n)` recursive [wire-format](../SPEC.md#wire-formats) check over every active byte. |

The open mode is always chosen explicitly at the call site, never hidden behind a Cargo feature flag.

## Check who may write

Owner, identity, byte validity and application authority answer four separate questions:

- **Owner** - which program may write the account. Pass the runtime `program_id` or a trusted constant, never an address from instruction data.
- **Identity** - which schema and meaning version the bytes claim.
- **Byte validity** - whether the used bytes follow that schema's wire rules.
- **Application authority** - which user or Program Derived Address (PDA) is allowed to run this instruction.

Checking the owner or the bytes never proves a signer may act. `pinocchio::account` enforces this order at compile time: you must call `.authorize(...)`, `.authorize_pda(...)`, or an explicit auditable `.skip_auth()` **before** `.grow(Grow::Spare { .. })`, `.edit(...)`, `.cpi_locked(...)`, `.trim(...)`, or `.close(...)`. That guarantees unauthorised callers fail before any resize or rent CPI runs.

When closing or trimming an account, always use `.close(recipient)` or `.trim(RefundPolicy::...)`. Both verify owner, header, writability, distinctness and recipient rent rules before changing state or lamports. `.close(recipient)` writes the permanent `[0xFF; 8]` discriminator and `FLAG_CLOSED` before draining lamports, blocking same-transaction revival even if a later instruction refunds lamports to the closed address.

## Reopen after a handoff or error

When invoking another program via CPI, wrap the call in `.cpi_locked(|state, _lock| ...)`:

- Blubber sets `FLAG_CPI_LOCK` (`bytes[13] |= 0x02`, ~2 CU) and releases the data borrow before your closure runs.
- Any re-entrant open on the account fails immediately with `ErrorKind::CpiLocked`.
- When the CPI returns, Blubber clears `FLAG_CPI_LOCK` and runs `A::open_verified` automatically (re-locking fail-closed if tampering is detected).

Blubber never locks an account handle into an unusable error state, and dropping a handle never writes or resizes bytes:

- **Failed single edit (`Err`)** - Every variable edit in `blubber_core` checks bounds and capacity before writing. If it returns `Err`, it doesn't panic and leaves `used_len` and every byte untouched, so you can inspect the error or propagate it with `?`.
- **Proof coverage** - Verus proves both zero-writes-on-error and end-to-end unbounded schema-validity preservation across `splice` in `crates/blubber-core/src/proofs/preservation.rs`; see [`ASSURANCE.md#production-proofs-and-bounds`](../ASSURANCE.md#production-proofs-and-bounds).
- **Multi-step callbacks** - If your closure completes step 1 and then returns `Err` on step 2, step 1's valid write stays in the buffer. Always return errors with `?` so the Solana runtime rolls the whole transaction back.

## Account identity

Rename a struct or swap two `u64` fields, and deployed accounts could otherwise decode with the wrong meaning. Blubber prevents silent misreads with a layout-bound 8-byte SHA-256 discriminator at bytes `0..8` of every account.

By default, `#[blubber::account]` sets `Account::NAMESPACE` to `<StructName>` and `Account::SEMANTIC_EPOCH` to `0`, and hashes the schema domain prefix, wire version, `NAMESPACE`, `SEMANTIC_EPOCH`, and the full `WireDescriptor` (including each struct field's and enum variant's `wire_name`).

- **Accidental field swaps caught automatically** - Swapping `bid_price: u64` and `ask_price: u64` changes the hashed `wire_name` order and changes the discriminator automatically.
- **Pure Rust identifier refactors** - Add `#[blubber(wire_name = "old_name")]` on a renamed field or variant to preserve wire identity while refactoring Rust names.
- **Same struct name in two modules** - Two account structs with the same Rust name and identical layout collide unless you set distinct `namespace = "..."` strings.
- **Renaming an account struct** - Keep the old `namespace = "..."` so deployed accounts keep matching.
- **Semantic changes with identical names and types** - Bump `semantic_epoch = N` so old accounts fail load instead of being misread (for example switching a `price: u64` field from 6 decimals to 9 decimals).
- **Explicit discriminator override** - Setting `discriminator = [...]` turns off automatic layout hashing, so you must update it manually whenever layout or meaning changes.

See [`SPEC.md#layout-bound-identity`](../SPEC.md#layout-bound-identity).

## Migrate an account

Migration converts existing accounts from an old schema or epoch to a new one. Use `blubber::transform::migrate_from_prefix` for wire-compatible trailing payloads, `blubber::transform::write_migrated_slice` for differing layouts, or `blubber::transform::transform_in_place` for custom low-level transforms:

1. Freeze the old schema struct and its identity (`namespace` and `semantic_epoch`, or explicit discriminator).
2. Authenticate the account owner and the authority allowed to migrate it.
3. Validate or decode existing bytes before mutating account data or resizing.
4. Measure the new encoding, grow and fund rent if needed, and write the replacement payload and 16-byte header.
5. Write the new 8-byte discriminator **last** so normal handlers never see half-migrated data.

If a migration spans multiple transactions, write into a new account or mark the account non-ready until conversion finishes. Because `[0x00; 8]` and `[0xFF; 8]` are reserved, uninitialised and closed accounts always fail identity checks. See [Migrate a Borsh account](recipes.md#migrate-a-borsh-account).

How enum changes affect existing accounts:

| Schema change | Auto discriminator changes? | Must rewrite stored bytes? |
| --- | --- | --- |
| Add or rename a variant on a `#[blubber::record]` enum (automatic discriminator) | Yes | Yes, through migration. |
| Rename a variant in Rust while keeping `#[blubber(wire_name = "OldName")]` | No | No; wire identity stays identical. |
| Add a variant with a new tag on an account using explicit `discriminator = [...]` | No (manual versioning) | No; existing bytes stay compatible. |
| Add a wider variant to a `#[blubber::record(fixed)]` enum, or toggle `padded` | Yes | Yes; fixed slot width or padding rule changed. |

<a id="use-raw-writes-or-custom-codecs"></a>
## Raw writes and sealed traits

Verus checks `blubber-core` under `--no-cheating` against its stated preconditions. SDK calls, compiler code generation, raw byte writes and application authority sit outside those proofs; see [`ASSURANCE.md#trust-boundaries`](../ASSURANCE.md#trust-boundaries).

Writing account bytes directly outside Blubber's typed editor breaks trusted writer history. Restore a valid layout and reopen with `open_verified` / `edit_verified` before relying on lazy opens again.

In `0.6.0`, `Fixed`, `PodFixed`, `Key` (`MapKey`), `FixedKey`, and `Schema` are **sealed** traits implemented only by Blubber's built-ins and macros (`#[blubber::account]`, `#[blubber::record]`, `#[blubber::newtype]`). Use `#[blubber::newtype(repr = T)]` for domain-typed wrappers over fixed/key types instead of writing manual trait implementations. See [`SPEC.md#strict-raw-gateways`](../SPEC.md#strict-raw-gateways).
