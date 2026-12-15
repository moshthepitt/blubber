# Trust model

When your handler opens an account, you choose how much of it to scan and what you assume about the code that wrote it before you. Pick the wrong load, or ignore an error mid-edit, and bad bytes can hide in untouched fields or stay on-chain.

For the wire specification and identity hashes, read [`SPEC.md`](../SPEC.md). For Verus proofs and test coverage, read [`ASSURANCE.md`](../ASSURANCE.md).

## Choose a load

A **lazy load** authenticates the runtime account and checks its header up front, then checks each field as you read or edit it. A **checked load** scans all used bytes against the schema before returning a view or calling your edit closure.

An account has a valid **writer history** when your program created or migrated it under this exact schema and every writer since used Blubber's typed editor (with a checked reopen after migration). Use a lazy load only when you can establish that writer history. Otherwise - after an unknown writer, a raw byte write, or a CPI that could modify the account - use a checked load. A lazy load skips untouched fields, so it can miss a key in an unsorted map or follow bad directory offsets into sibling data.

| Account history and entry point | What to call | What it checks |
| --- | --- | --- |
| Valid writer history under this schema | `with_read`, `with_edit`, `with_edit_options` | Owner, `!executable`, nonzero lamports (`ErrorKind::Closed` on zero-lamport accounts), writability for edits, header and borrow exclusion up front. Checks fields as touched. |
| Unknown writer, raw write, recovery, or modifying CPI | `with_read_checked`, `with_edit_checked`, `with_edit_checked_options`, `ReadStore::load_checked`, `Store::load_checked` | Everything above, plus a full scan of all used bytes before your code runs. |
| Raw byte slice or host store (`&[u8]`, `SliceStore` or `VecStore`) | `T::load`, `View::load`, `T::load_mut`, `T::load_checked_mut` | Full scan of all used bytes before returning. |
| Fixed prefix bytes only (`&[u8]`) | `T::load_fixed_prefix` | Checks discriminator, minimum `used_len`, prefix length and fixed-prefix leaf domains (`used_len <= full_storage_len` is not checked). Fallible `try_*` variable getters return `Truncated` (infallible ones panic) and `verify()` returns `InvalidBoundary`. |
| Explicit trusted byte slice or host store where you vouch for writer history | `T::load_trusted`, `T::load_trusted_mut` | Header only by default. You guarantee the bytes match the schema and come from valid writers. |

Watch the `load_mut` asymmetry across host and Pinocchio.

- On host stores (`SliceStore`, `VecStore`), `T::load_mut` runs a **full checked scan**. Call `T::load_trusted_mut` for a lazy host load.
- On a Pinocchio `Store`, `T::load_mut` and `Store::load` are **lazy**. Call `T::load_checked_mut` or `Store::load_checked` for a full scan.

In raw byte APIs (`load_trusted`, `load_trusted_mut`), `trusted` means a lazy load where you vouch for writer history.

You can also scan on demand: `verify()` on the account root scans all used bytes, and `validate()` on a selected child scans that subtree. Enabling `verify-on-load` turns lazy loads and creation into full scans regardless of debug assertions. See [`SPEC.md#loads-and-writer-history`](../SPEC.md#loads-and-writer-history).

## Check who may write

Owner, identity, byte validity and application authority answer four separate questions:

- **Owner** - which program may write the account. Pass the runtime `program_id` or a trusted constant, never an address from instruction data.
- **Identity** - which schema and meaning version the bytes claim.
- **Byte validity** - whether the used bytes follow that schema's wire rules.
- **Application authority** - which user or PDA is allowed to run this instruction.

Checking the owner or the bytes never proves a signer may act. Always verify that your authority account signed and matches the stored authority or expected PDA.

When closing an account, always use `T::close` or `T::with_close`. They zero the account header before draining lamports, and authenticated loads reject zero-lamport accounts with `ErrorKind::Closed` so a closed account cannot be revived in the same transaction.

## Reopen after a handoff or error

Drop every reader and editor borrow before making a CPI. When the CPI returns, reopen the account with the load policy that matches what the callee could have done.

If an edit fails because of bad input, too little capacity or too few lamports, Blubber writes nothing to the payload and leaves the session unpoisoned. When `Headroom::OnDemand` grows an account mid-edit, it releases the borrow, asks the runtime to resize, re-borrows the bytes and checks account readiness again before writing. If that check fails, physical storage may already be larger, while the old used bytes stay intact.

**Poison** blocks further typed reads or writes on the current editor after certain failures. If a lazy mutable session hits corrupt bytes during a read or edit, it poisons the session even before writing. A late corruption or custom encoder failure can also leave a partial write in storage.

Always return callback and commit errors with `?` so the Solana runtime rolls the whole transaction back. If you catch an error and return `Ok(())`, any bytes written before the error stay on-chain.

In recoverable host storage, neither a fresh lazy session nor `verify()` fixes corrupt bytes: `verify()` preserves poison, and dropping a store (`SliceStore`, `VecStore` or `Store`) clears the in-memory poison flag without repairing storage. Restore or repair the bytes, then reopen with an explicit checked mutable load (`with_edit_checked`, `Store::load_checked` or `load_checked_mut`). `verify-on-load` does not replace an explicit checked reopen for recovery. See [`SPEC.md#typed-edits-and-atomicity`](../SPEC.md#typed-edits-and-atomicity).

## Account identity

Rename a struct or swap two `u64` fields, and deployed accounts either stop loading or decode with the wrong meaning. Blubber prevents silent misreads with a layout-bound 8-byte discriminator at the start of every account.

By default, `#[blubber::schema(account)]` sets `AccountSchema::NAMESPACE` to `account:<Name>` and `AccountSchema::SEMANTIC_EPOCH` to `0`. The automatic discriminator hashes the wire format version, `NAMESPACE`, `SEMANTIC_EPOCH` and `AccountSchema::WIRE_DESCRIPTOR_BYTES`. That byte slice is a canonical description of the field layout.

- **Same struct name in two modules** - two account structs with the same Rust name and identical layout collide unless you set distinct `namespace = "..."` strings.
- **Renaming a struct** - keep the old `namespace = "..."` so deployed accounts keep matching.
- **Swapping meaning without changing types** - bump `semantic_epoch` so old accounts fail load instead of decoding backwards. For example, bump the epoch if you swap `debit: u64` and `credit: u64`.
- **Explicit discriminator override** - opts out of automatic layout hashing, so you own manual versioning whenever the layout or meaning changes.

See [`SPEC.md#layout-bound-identity`](../SPEC.md#layout-bound-identity).

## Migrate an account

Migration converts existing accounts from an old schema or epoch to a new one:

1. Freeze the old schema struct and its identity (`namespace` and `semantic_epoch`, or explicit discriminator).
2. Authenticate the account owner and the authority allowed to migrate it.
3. Decode existing bytes with the old schema's checked loader.
4. Build the new schema's input and write the complete replacement encoding.
5. Validate the new bytes, then write the new discriminator last so normal handlers never see half-migrated data.
6. Reopen the account with a checked load.

If a migration spans multiple transactions, write into a new account or mark the account non-ready until conversion finishes. Because the all-zero discriminator is reserved, uninitialised accounts always fail identity checks. See [`crates/blubber/tests/it/migration.rs`](../crates/blubber/tests/it/migration.rs) for an epoch-swap example and [Migrate a Borsh account](recipes.md#migrate-a-borsh-account).

How enum changes affect existing accounts:

| Schema change | Auto discriminator changes? | Must rewrite stored bytes? |
| --- | --- | --- |
| Add a variant to a `#[blubber::schema]` enum (automatic discriminator) | Yes | Yes, through migration. |
| Add a variant with a new tag to a `#[blubber::schema]` enum (explicit discriminator override) | No (manual versioning) | No; existing bytes stay compatible. |
| Add a wider variant to a `#[derive(Fixed)]` enum, or toggle `#[blubber(padded)]` | Yes | Yes; fixed slot width or padding rule changed. |

## Use raw writes or custom codecs

Verus checks that `blubber-core` preserves untouched bytes and keeps layouts valid under its stated preconditions. SDK calls, compiler code generation, raw byte writes, custom codecs and application authority sit outside those proofs; see [`ASSURANCE.md#trust-boundaries`](../ASSURANCE.md#trust-boundaries).

Writing account bytes directly outside Blubber's typed editor ends valid writer history. Restore a valid layout and reopen with a checked load before using lazy readers or editors again.

Under `alloc`, owned conversion methods live on `OwnedSchema`, which extends `Schema`, so handwritten `no_std` codecs still compile when another crate enables `alloc`. If you implement `Schema`, `OwnedSchema`, `Fixed` or `MapKey` by hand, uphold these rules:

- Measure exact byte length, reject bad input before writing, fill the entire selected region (`Fixed::encode_into` writes directly into the supplied slice) and replay deterministically.
- Return the exact child byte range for selected fields.
- Encode custom `MapKey` types so distinct keys produce distinct byte sequences whose byte order matches the key's sort order, or binary search and uniqueness checks break.
- Leave the hidden completeness and replay constants at `false` unless your encoder guarantees exact deterministic writes. Setting them `true` lets lazy creation skip post-write scans, while checked loads and `verify-on-load` still scan in full.
- Give handwritten schemas a stable `WireDescriptor::Custom` (namespace, epoch and child descriptors) and custom map keys a `MapKey::KEY_DESCRIPTOR`, bumping the epoch whenever the encoding changes.

See [`SPEC.md#strict-raw-gateways`](../SPEC.md#strict-raw-gateways).
