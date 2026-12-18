# Trust model

If you open untrusted bytes with an unchecked load, bad data can sit in fields you never touch. Pick checked loads by default, and use unchecked loads only when you know only Blubber has written to the account under this exact schema (its **writer history**).

For the wire specification and identity hashes, read [`SPEC.md`](../SPEC.md). For Verus proofs and test coverage, read [`ASSURANCE.md`](../ASSURANCE.md).

## Choose a load

Blubber uses the same explicit contract on both host `&mut [u8]` slices and Pinocchio accounts:

- **Checked (`read`, `edit`)** - Scans all used bytes against the schema before returning a view or calling your edit closure.
- **Unchecked (`read_unchecked`, `edit_unchecked`)** - Authenticates the account and checks the 12-byte header (`discriminator`, `used_len` and minimum length) up front, then checks each variable field as you touch it.

An account has a trusted writer history when your program created or migrated it under this exact schema and every writer since used Blubber's typed editor. Use an unchecked load only when you can establish that history - or for a fast authority check on a fixed field before opening a checked `edit`. After an unknown writer, a raw byte write, or a Cross-Program Invocation (CPI) that could modify the account, use a checked load.

| Account history and entry point | What to call | What it checks |
| --- | --- | --- |
| Default safe path (unknown writer, raw write, CPI, host slices, Anchor, Pinocchio) | `T::read`, `T::edit`, `pinocchio::read`, `pinocchio::edit` | On Pinocchio: owner, not executable, non-zero lamports (`ErrorKind::Closed`), writability for edits, exclusive borrow, 12-byte header and a full [format 1](../SPEC.md#wire-formats) scan of all used bytes. On slices: header and full scan. |
| Trusted writer history under this schema, or pre-growth fixed-field authority check | `T::read_unchecked`, `T::edit_unchecked`, `pinocchio::read_unchecked`, `pinocchio::edit_unchecked` | Same runtime and header checks (requiring `bytes.len() >= used_len`) without the full pre-scan. Call `.validate()?` on your view or edit handle (for example `q.validate()?`) to run a full scan later. |
| Truncated fixed-prefix slice only (for example RPC `dataSlice` of `T::FIXED_PREFIX_LEN` bytes) | `T::load_fixed_prefix` | Checks the 12-byte header and fixed prefix without requiring the variable tail (`bytes.len() >= T::FIXED_PREFIX_LEN`). Full validation requires the complete buffer and `T::read`. |

Checked versus unchecked loading is always chosen explicitly at the call site, never switched by a Cargo feature.

## Check who may write

Owner, identity, byte validity and application authority answer four separate questions:

- **Owner** - which program may write the account. Pass the runtime `program_id` or a trusted constant, never an address from instruction data.
- **Identity** - which schema and meaning version the bytes claim.
- **Byte validity** - whether the used bytes follow that schema's wire rules.
- **Application authority** - which user or Program Derived Address (PDA) is allowed to run this instruction.

Checking the owner or the bytes never proves a signer may act. Always verify that your authority account signed and matches the stored authority or expected PDA **before** calling `pinocchio::edit` with `Grow::Spare`, so unauthorised callers fail before any resize or rent CPI runs.

When closing or trimming an account, always use `pinocchio::close::<A>` or `pinocchio::trim::<A>`. Both check owner, discriminator, writability, destination identity and recipient rent exemption (`ErrorKind::RentShortfall` if a refund or close transfer would leave the recipient below its rent-exempt minimum) before changing state or lamports. Authenticated loads reject zero-lamport accounts with `ErrorKind::Closed`, so a closed account can't be revived in the same transaction.

## Reopen after a handoff or error

Return from your `read` or `edit` closure (releasing the borrow) before making a CPI. When the CPI returns, reopen the account with checked `read` or `edit` if the callee could have modified the account.

Blubber never locks an account handle into an unusable error state, and dropping a handle never writes or resizes bytes:

- **Failed single edit (`Err`)** - Every variable edit in `blubber_core::splice` checks bounds and capacity before writing. If it returns `Err`, it doesn't panic and leaves `used_len` and every byte untouched, so you can handle the error or propagate it with `?` (and on the host, reopen the buffer directly).
- **Proof coverage** - Verus proves this no-write-on-error guarantee and untouched-byte bounds, while Kani (`v05_splice.rs`) and `blubber-model` differential tests check layout validity across offset-table and count updates; see [`ASSURANCE.md#production-proofs-and-bounds`](../ASSURANCE.md#production-proofs-and-bounds).
- **Multi-step callbacks** - If your closure completes step 1 and then returns `Err` on step 2, step 1's valid write stays in the buffer. Always return errors with `?` so the Solana runtime rolls the whole transaction back.

## Account identity

Rename a struct or swap two `u64` fields, and deployed accounts either stop loading or decode with the wrong meaning. Blubber prevents silent misreads with a layout-bound 8-byte discriminator at the start of every account.

By default, `#[blubber::account]` sets `AccountSchema::NAMESPACE` to `account:<Name>` and `AccountSchema::SEMANTIC_EPOCH` to `0`. The automatic discriminator hashes the wire format version, `NAMESPACE`, `SEMANTIC_EPOCH` and `AccountSchema::WIRE_DESCRIPTOR_BYTES`. That byte slice is a canonical description of the field layout.

- **Same struct name in two modules** - Two account structs with the same Rust name and identical layout collide unless you set distinct `namespace = "..."` strings.
- **Renaming a struct** - Keep the old `namespace = "..."` so deployed accounts keep matching.
- **Swapping meaning without changing types** - Bump `semantic_epoch` so old accounts fail load instead of decoding backwards. For example, bump the epoch if you swap `debit: u64` and `credit: u64`.
- **Explicit discriminator override** - Setting `discriminator = [...]` turns off automatic layout hashing, so you have to update the discriminator yourself whenever the layout or field meanings change.

See [`SPEC.md#layout-bound-identity`](../SPEC.md#layout-bound-identity).

## Migrate an account

Migration converts existing accounts from an old schema or epoch to a new one. Use `pinocchio::migrate_prefix` / `session::migrate_from_prefix` for wire-compatible payload shifts, or `pinocchio::migrate` / `session::write_migrated_slice` for differing layouts:

1. Freeze the old schema struct and its identity (`namespace` and `semantic_epoch`, or explicit discriminator).
2. Authenticate the account owner and the authority allowed to migrate it.
3. Validate or decode existing bytes before mutating account data or resizing.
4. Measure the new encoding, grow and fund rent if needed, and write the replacement payload plus `used_len` (zeroing trailing spare bytes).
5. Write the new discriminator last so normal handlers never see half-migrated data.

If a migration spans multiple transactions, write into a new account or mark the account non-ready until conversion finishes. Because the all-zero discriminator is reserved, uninitialised accounts always fail identity checks. See [Migrate a Borsh account](recipes.md#migrate-a-borsh-account).

How enum changes affect existing accounts:

| Schema change | Auto discriminator changes? | Must rewrite stored bytes? |
| --- | --- | --- |
| Add a variant to a `#[blubber::record]` enum (automatic discriminator) | Yes | Yes, through migration. |
| Add a variant with a new tag to a `#[blubber::record]` enum (explicit `discriminator = [...]` set on the enclosing `#[blubber::account]`) | No (manual versioning) | No; existing bytes stay compatible. |
| Add a wider variant to a `#[derive(Fixed)]` enum, or toggle `#[blubber(padded)]` | Yes | Yes; fixed slot width or padding rule changed. |

## Use raw writes or custom codecs

Verus checks `blubber-core` under `--no-cheating` against its stated preconditions. SDK calls, compiler code generation, raw byte writes, custom codecs and application authority sit outside those proofs; see [`ASSURANCE.md#trust-boundaries`](../ASSURANCE.md#trust-boundaries).

Writing account bytes directly outside Blubber's typed editor breaks trusted writer history. Restore a valid layout and reopen with a checked load before using unchecked readers or editors again.

Under `alloc`, owned conversion methods live on `OwnedSchema`, which extends `Schema`, so handwritten `no_std` codecs still compile when another crate enables `alloc`. If you implement `Schema`, `OwnedSchema`, `Fixed` or `MapKey` by hand, uphold these rules:

- Measure exact byte length, reject bad input before writing, fill the entire selected region (`Fixed::encode_into` writes directly into the supplied slice) and produce identical bytes for the same input.
- Return the exact child byte range for selected fields.
- Encode custom `MapKey` types so distinct keys produce distinct byte sequences whose byte order matches the key's sort order, or binary search and uniqueness checks break.
- Leave the internal audit constants at their trait defaults (`Schema::__READ_REGION_NEEDS_LAYOUT = true`; all `__ENCODER_AUDITED`, `__MEASURE_REUSABLE`, `__PROJECT_FIELDS`, `__KEY_ENCODER_AUDITED` and `__ORDER_REUSABLE` constants `false`) unless you have audited the full codec contract in [`SPEC.md#handwritten-codec-obligations`](../SPEC.md#handwritten-codec-obligations).
- Give handwritten schemas a stable `WireDescriptor::Custom` (namespace, epoch and child descriptors) and custom map keys a `MapKey::KEY_DESCRIPTOR`, and bump the epoch whenever the encoding changes.

See [`SPEC.md#strict-raw-gateways`](../SPEC.md#strict-raw-gateways).
