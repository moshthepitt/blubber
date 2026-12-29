# Trust model

Every Blubber open makes the validation trade-off explicit at the call site: **lazy open** for trusted program-owned accounts, **path-checked open** for `O(log n)` `PagedMap`/`PagedSet` lookups, and **verified open** whenever bytes may have come from outside Blubber.

For binary layouts and identity hashes, read [`SPEC.md`](../SPEC.md). For Verus proofs and test coverage, read [`ASSURANCE.md`](../ASSURANCE.md).

<a id="choose-a-load"></a>

## Choose an open mode

Blubber exposes three open modes on both `&[u8]`/`&mut [u8]` (`Account`) and `blubber::pinocchio`:

- **Lazy open (`open`, `edit`, `.read`, `.edit`)** - Default. Checks the 16-byte header (type tag, format version, not closed, not CPI-locked, valid `used_len`) in `O(1)` without scanning untouched fields. Every touched field is bounds- and domain-checked, never panics, and failed edits write zero bytes.
- **Path-checked open (`open_path_checked`, `.read_path_checked`)** - Lazy open plus full root-to-leaf page, page-boundary key, sorted-key, slot-bound and value checks on every `PagedMap` / `PagedSet` lookup in `O(log n)` without scanning unrelated pages.
- **Verified open (`open_verified`, `edit_verified`, `.read_verified`, `.edit_verified`)** - Checks the 16-byte header and scans every used byte in `data[16..used_len]` against the full recursive schema in `O(n)` before returning a view or running your closure.

| Account history and entry point | What to call | What it checks |
| --- | --- | --- |
| Program-owned account written only by Blubber | `T::open`, `T::edit`, `pinocchio::account().read`, `.edit` | On Pinocchio: owner, non-executable, non-zero lamports, writability and exclusive borrow for edits, 16-byte header, plus checks on touched paths. |
| Large `PagedMap` / `PagedSet` lookup needing path integrity | `T::open_path_checked`, `pinocchio::account().read_path_checked` | Lazy open plus every page, level step, page-boundary key, sorted order, slot bound and value along the lookup path. |
| Untrusted bytes, RPC responses, post-CPI checks, raw-write recovery | `T::open_verified`, `T::edit_verified`, `pinocchio::account().read_verified`, `.edit_verified` | Full `O(n)` recursive [account byte format](../SPEC.md#wire-formats) check over every active byte. |

The open mode is always chosen explicitly at the call site, never hidden behind a Cargo feature flag.

## Check who may write

Owner, identity, byte validity and application authority answer four separate questions:

- **Owner** - Which program may write the account. Pass the runtime `program_id` or a trusted constant, never an address from instruction data.
- **Identity** - Which schema and meaning version the bytes claim.
- **Byte validity** - Whether the used bytes follow that schema's account byte format.
- **Application authority** - Which signer or PDA (program-owned address) may run this instruction.

Checking the owner or bytes never proves a signer may act. `pinocchio::account` enforces this at compile time: you must call `.authorize(...)`, `.authorize_pda(...)`, or an explicit `.skip_auth()` **before** `.grow(Grow::Spare { .. })`, `.edit(...)`, `.cpi_locked(...)`, `.trim(...)`, or `.close(...)`, so unauthorised callers fail before any resize or rent CPI (cross-program call).

Always shrink or close via `.trim(RefundPolicy::...)` or `.close(recipient)`. `.close(recipient)` writes the permanent closed marker (`[0xFF; 8]` plus `FLAG_CLOSED`) before draining lamports, blocking same-transaction revival even if a later instruction refunds lamports.

## Reopen after a handoff or error

Wrap cross-program calls in `.cpi_locked(|state, _lock| ...)` so Blubber sets `FLAG_CPI_LOCK`, drops the data borrow during the CPI, rejects re-entrant opens with `ErrorKind::CpiLocked`, and runs `open_verified` on return (re-locking if the callee tampered with the account). See [Call another program](recipes.md#call-another-program).

Blubber never locks an account handle into an unusable error state, and dropping a handle never writes or resizes bytes:

- **Failed single edit (`Err`)** - Every variable in-place edit in `blubber_core` validates bounds and capacity before writing. On `Err`, it never panics and leaves `used_len` and every byte untouched.
- **Proof coverage** - Verus proves zero-writes-on-error and unbounded schema-validity preservation across in-place byte shifts in [`crates/blubber-core/src/proofs/preservation.rs`](../crates/blubber-core/src/proofs/preservation.rs); see [`ASSURANCE.md#production-proofs-and-bounds`](../ASSURANCE.md#production-proofs-and-bounds).
- **Multi-step callbacks** - If step 1 succeeds and step 2 returns `Err`, step 1's valid write stays in the buffer. Always return errors with `?` so Solana rolls back the transaction.

## Account identity

Every account starts with a layout-bound 8-byte SHA-256 discriminator (account type tag) at bytes `0..8`. By default, `#[blubber::account]` hashes the schema domain prefix, format version, `NAMESPACE` (`<StructName>`), `SEMANTIC_EPOCH` (`0`), and the full layout including each field and variant name:

- **Accidental field swaps caught automatically** - Swapping two `u64` fields changes the hashed name order and changes the discriminator.
- **Pure Rust renames** - Add `#[blubber(wire_name = "old_name")]` on a renamed field or variant to preserve stored identity.
- **Same struct name in two modules** - Set distinct `namespace = "..."` strings to avoid collisions; keep the old `namespace` when renaming an account struct.
- **Meaning changes with identical layout** - Bump `semantic_epoch = N` (e.g. changing a `u64` price from 6 to 9 decimals) so old accounts fail to open instead of misreading.
- **Explicit override** - Setting `discriminator = [...]` disables automatic layout hashing; you must update it manually on breaking changes.

See [`SPEC.md#layout-bound-identity`](../SPEC.md#layout-bound-identity).

## Migrate an account

Use `blubber::transform::migrate_from_prefix` for matching trailing layouts, `blubber::transform::write_migrated_slice` for differing layouts, or `blubber::transform::transform_in_place` for low-level transforms:

1. Freeze the old schema struct and identity (`namespace` / `semantic_epoch` or explicit discriminator).
2. Verify account owner and migration authority, then validate or decode existing bytes before mutating or resizing.
3. Measure the new layout, grow and fund rent if needed, write the replacement payload and 16-byte header, and write the new 8-byte discriminator **last**.

For multi-transaction migrations, write into a new account or mark the account non-ready until finished. Reserved tags `[0x00; 8]` and `[0xFF; 8]` ensure uninitialised and closed accounts are always rejected. See [Migrate a Borsh account](recipes.md#migrate-a-borsh-account).

| Schema change | Auto discriminator changes? | Must rewrite stored bytes? |
| --- | --- | --- |
| Add or rename a variant on a `#[blubber::record]` enum | Yes | Yes, through migration. |
| Rename a variant in Rust with `#[blubber(wire_name = "OldName")]` | No | No; stored identity is unchanged. |
| Add a variant with a new tag under explicit `discriminator = [...]` | No (manual) | No; existing bytes stay compatible. |
| Add a wider variant to a `#[blubber::record(fixed)]` enum, or toggle `padded` | Yes | Yes; fixed slot width or padding changed. |

## Raw writes and sealed traits

Verus checks `blubber-core` under `--no-cheating` against its preconditions; SDK calls, compiler codegen, raw byte writes and application authority sit outside those proofs ([`ASSURANCE.md#trust-boundaries`](../ASSURANCE.md#trust-boundaries)).

Writing account bytes outside Blubber's typed editor breaks trusted writer history. Restore a valid layout and reopen with verified open (`open_verified` / `edit_verified`) before relying on lazy open again.

`Fixed`, `Key` (`MapKey`), `FixedKey`, and `Schema` are **sealed** traits implemented only by Blubber's built-ins and macros. Use `#[blubber::newtype(repr = T)]` for domain-typed wrappers instead of manual trait implementations. See [`SPEC.md#strict-raw-gateways`](../SPEC.md#strict-raw-gateways).
