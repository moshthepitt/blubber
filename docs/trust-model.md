# Trust model

Every Blubber access makes validation explicit at the call site: **lazy open** for trusted program-owned accounts, and the single orthogonal **`verify` verb** (`A::verify`, `pinocchio::verify`, `handle.verify()`) whenever bytes may have come from outside Blubber.

For binary layouts and identity hashes, read [`SPEC.md`](../SPEC.md). For Verus proofs and test coverage, read [`ASSURANCE.md`](../ASSURANCE.md).

<a id="choose-a-load"></a>

## Choose an open mode

Blubber separates opening from full-buffer scanning with one orthogonal `verify` verb (and mirrors lazy `view`/`viewAccount` vs `viewVerified`/`viewAccountVerified` in TypeScript):

- **Lazy open (`A::open`, `A::edit`, `pinocchio::open`, `pinocchio::read`, `Handle::edit`):** Default. Checks the 16-byte header (type tag, format version, not closed, not CPI-locked, valid `used_len`) in `O(1)` without scanning untouched fields. Every touched field or element is bounds- and domain-checked on demand, never panics, and failed core edits write zero bytes.
- **Explicit `verify` (`A::verify`, `pinocchio::verify`, `Handle::verify`):** Checks the 16-byte header and scans every used byte in `data[16..used_len]` against the full recursive schema in `O(n)`. Compose `A::verify(&bytes)?; let v = A::open(&bytes)?;` whenever bytes come from untrusted sources.

| Account history and entry point | What to call | What it checks |
| --- | --- | --- |
| Program-owned account written only by Blubber | `A::open`, `A::edit`, `pinocchio::open`, `pinocchio::read`, `Handle::edit` / `edit_grow` | On Pinocchio: owner, non-executable, non-zero lamports, writability and exclusive borrow, 16-byte header, monotonic `(data_len, edit_gen)` latch, plus on-demand checks on touched paths. |
| Untrusted bytes, RPC responses, raw-write recovery | `A::verify` + `A::open` / `A::edit`, `pinocchio::verify`, `Handle::verify` | Full `O(n)` recursive [account byte format](../SPEC.md#wire-formats) check over every active byte. |

The open mode is always chosen explicitly at the call site, never hidden behind a Cargo feature flag.

## Check who may write

Owner, identity, byte validity and application authority answer four separate questions:

- **Owner:** Which program may write the account. Pass the runtime `program_id` or a trusted constant, never an address from instruction data.
- **Identity:** Which schema and meaning version the bytes claim.
- **Byte validity:** Whether the used bytes follow that schema's account byte format.
- **Application authority:** Which signer or PDA (program-owned address) may run this instruction.

Checking the owner or bytes never proves a signer may act. `pinocchio::open::<A>(state, program_id, |view| { ... })` enforces authorization upfront before returning a persistent `Handle<'a, A>` (`40 B`), with no auth bypass. All subsequent mutations (`edit`, `edit_grow`, `edit_bytes`, `reserve`, `trim`, `migrate`, `close`, `tombstone`) operate on that single authenticated handle while latching `(data_len, edit_gen)` and capping rent refunds via Verus-verified `blubber_core::rent_math` so unsolicited SOL donations or CPI deposits can never be siphoned.

Always shrink or close via `Handle::trim(Option<&mut AccountView>)`, `Handle::close(recipient)`, or `Handle::tombstone(recipient)`. Closing writes the permanent tombstone (`[0xFF; 8]` plus `FLAG_CLOSED`) before draining lamports, blocking same-transaction revival forever.

## Reopen after a handoff or error

Wrap cross-program calls in `pinocchio::cpi_locked` (accepting `1..=4` pairwise-distinct `&mut Handle`s). `cpi_locked` sets `FLAG_CPI_LOCK` on every locked handle, drops all data borrows during the CPI, rejects re-entrant opens with `ErrorKind::CpiLocked`, and executes a 2-phase fail-closed `O(1)` unlock on return: all 8 header/latch invariants are preflight-checked across every handle **before** any `FLAG_CPI_LOCK` bit is cleared, so tampering leaves every handle locked and overrides the CPI's return value. See [Call another program](recipes.md#call-another-program).

Blubber never locks an account handle into an unusable error state, and dropping a handle never writes or resizes bytes:

- **Failed single edit (`Err`):** Every variable in-place edit in `blubber_core` validates bounds and capacity before writing. On `Err`, it never panics and leaves `used_len` and every byte untouched.
- **Proof coverage:** Verus proves zero-writes-on-error, `chunked_list` 2-layer framing, `envelope`, `rent_math`, `transform`, `struct_dir`, `strided`, and `codec` in `blubber-core` + `blubber-verus-consumer` under `--no-cheating --rlimit 60` (`827` verified items, plus `37` Kani harnesses and 6-shard Miri); see [`ASSURANCE.md#production-proofs-and-bounds`](../ASSURANCE.md#production-proofs-and-bounds).
- **Multi-step callbacks:** If step 1 succeeds and step 2 returns `Err`, step 1's valid write stays in the buffer. Always return errors with `?` so Solana rolls back the transaction atomically.

## Account identity

Every account starts with a layout-bound 8-byte SHA-256 discriminator (account type tag) at bytes `0..8`. By default, `#[blubber::account]` hashes the schema domain prefix, format version, `NAMESPACE`, `SEMANTIC_EPOCH` (`0`), and the full layout including each field and variant name:

- **Accidental field swaps caught automatically:** Swapping two `u64` fields changes the hashed name order and changes the discriminator.
- **Pure Rust renames:** Add `#[blubber(wire_name = "old_name")]` on a renamed field or variant to preserve stored identity.
- **Same struct name in two modules:** Set distinct `namespace = "..."` strings to avoid collisions; keep the old `namespace` when renaming an account struct.
- **Meaning changes with identical layout:** Bump `semantic_epoch = N` (e.g. changing a `u64` price from 6 to 9 decimals) so old accounts fail to open instead of misreading.
- **Explicit override:** Setting `discriminator = [...]` disables automatic layout hashing; you must update it manually on breaking changes.

See [`SPEC.md#layout-bound-identity`](../SPEC.md#layout-bound-identity).

## Migrate an account

Use `blubber::transform::migrate::<Old, New>` (or `Handle::migrate::<New>` on-chain) for Blubber-to-Blubber upgrades and `blubber::transform::migrate_legacy::<New>` for non-Blubber legacy accounts:

1. Compile-time `wire_var_tail_eq` enforces identical ordered variable-field tails between `Old` and `New`, and `Old::Prefix` / `New::Prefix` require exhaustive field mapping (eliminating uninitialized or stale prefix fields).
2. Verus-verified `blubber_core::transform` rejects tombstones, `FLAG_CLOSED`, and `FLAG_CPI_LOCK` before any write, shifts variable tails overlap-safely via `sol_memmove`, and **zero-fills** `[16..new_prefix_len)` and `[new_used_len..]`.
3. `New::validate` runs over the complete migrated payload BEFORE `publish_migrated_header` increments `edit_gen` and writes `New::DISCRIMINATOR` strictly **last**.

| Schema change | Auto discriminator changes? | Must rewrite stored bytes? |
| --- | --- | --- |
| Add or rename a variant on a `#[blubber::record]` enum | Yes | Yes, through migration. |
| Rename a variant in Rust with `#[blubber(wire_name = "OldName")]` | No | No; stored identity is unchanged. |
| Add a variant with a new tag under explicit `discriminator = [...]` | No (manual) | No; existing bytes stay compatible. |
| Add a wider variant to a `#[blubber::record(fixed)]` enum, or toggle `padded` | Yes | Yes; fixed slot width or padding changed. |

## Raw writes and sealed traits

Verus checks `blubber-core` and opt-in `#[blubber::account(verus)]` schemas under `--no-cheating` against their preconditions; SDK calls, compiler codegen, raw byte writes and application authority sit outside those proofs ([`ASSURANCE.md#trust-boundaries`](../ASSURANCE.md#trust-boundaries)).

Writing account bytes outside Blubber's typed editor breaks trusted writer history. Restore a valid layout and run `A::verify` / `Handle::verify` before relying on lazy open again.

`Fixed`, `Key`, `FixedKey`, and `Schema` are **sealed** traits implemented only by Blubber's built-ins and macros. Use `#[blubber::newtype(repr = T)]` for domain-typed wrappers instead of manual trait implementations. See [`SPEC.md#strict-raw-gateways`](../SPEC.md#strict-raw-gateways).
