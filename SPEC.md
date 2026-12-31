# Specification

Normative binary layout, validation, identity, editing, byte-splice, error-code and Pinocchio runtime contract for Blubber `0.8.1`. For choosing an open mode, see [`docs/trust-model.md#choose-an-open-mode`](docs/trust-model.md#choose-an-open-mode); for proof and test scope, see [`ASSURANCE.md#find-a-claim`](ASSURANCE.md#find-a-claim). Source-level APIs are documented in rustdoc (`cargo doc --no-deps --workspace --all-features --locked`), [`crates/blubber-derive/src/lib.rs`](crates/blubber-derive/src/lib.rs) and [`crates/blubber/src/pinocchio.rs`](crates/blubber/src/pinocchio.rs).

## Find a contract

| Topic | Section |
| --- | --- |
| Header, scalars, `[T; N]`, enums, unified `List`/`Map`/`Set` (`B = 32` chunked) and depth budget | [`#wire-formats`](#wire-formats), [`#schemas-and-generated-types`](#schemas-and-generated-types) |
| Canonical `WireDescriptor` tags (`1..=15`), `wire_name` and SHA-256 discriminators | [`#layout-bound-identity`](#layout-bound-identity) |
| Lazy open and explicit `verify` | [`#reading-and-validation`](#reading-and-validation) |
| Split-borrow edits, `.rb()`, `EnumMut`, migrations and `splice` publication | [`#editing-and-failure-atomicity`](#editing-and-failure-atomicity), [`#physical-splice-and-publication`](#physical-splice-and-publication) |
| Low-level byte primitives and sealed traits | [`#strict-raw-gateways`](#strict-raw-gateways) |
| Error kinds, custom codes (`0xB101..=0xB121`) and byte offsets | [`#errors-and-offsets`](#errors-and-offsets) |
| Pinocchio `create`, `open`, `Handle`, `edit_grow`, `cpi_locked`, `trim`, `close` and ABI | [`#runtime-headroom-and-settlement`](#runtime-headroom-and-settlement) |

## Crates and feature flags

- **`blubber-core`**: `no_std`, allocation-free byte engine (`envelope`, `codec`, `transform`, `rent_math`, `struct_dir`, `strided`, `words`, `arithmetic`, `error`, `utf8`, `search`, `moves`, `splice`, `chunked_list`, `map_ops`, `disjoint`, `encode`). Compiles under Verus and Rust (including SBF v3/v0); no runtime layout interpreter.
- **`blubber`**: Sealed codec traits (`Fixed`, `PodFixed`, `Key`, `FixedKey`), `Schema`/`Account`, unified collections (`List`, `Map`, `Set`), handles, SHA-256 identity, `blubber::transform`, `blubber::export_schema_json` / `export_schema_json_with_types` (`alloc`), and optional `pinocchio` (`blubber::pinocchio`, `blubber::guard`, `blubber::entrypoint!`, `blubber::pinocchio_sdk`). Default feature: `derive`.
- **`blubber-derive`**: `#[blubber::account([verus])]`, `#[blubber::record([fixed][, padded][, verus])]`, `#[blubber::newtype([verus])]`, plus `#[blubber(var[, min_size = N])]`.
- **`tools/blubber-codegen` & `clients/typescript`**: Schema JSON (`SCHEMA_IR_VERSION = 3`) to TypeScript (`blubber-client`, `blubber-client/kit`) and Codama adapters.

All published Rust crates and generated code enforce `#![forbid(unsafe_code)]`, route all variable byte shifts through `blubber_core::splice` / `chunked_list` / `move_bytes` (`0` `copy_within` calls outside `crates/blubber-core/`), never allocate hidden heap on-chain, and never mutate or resize in `Drop`.

## Wire formats

All multi-byte integers and offset-table entries are **little-endian** and **unaligned**. Every region length and wire offset must fit in `u32` (`<= u32::MAX` bytes).

### Account header

Every account (fixed or variable) begins with a **16-byte header**, followed by the root struct payload and optional trailing spare bytes:

```text
+-----------------+-----------------+--------+---------+--------------+--------------------+---------------+
| discriminator   | used_len        | ver    | flags   | edit_gen     | root struct payload| spare bytes   |
| [u8; 8] (0..8)  | u32 LE (8..12)  | u8(12) | u8 (13) | u16 LE(14..16)| bytes 16..used_len | used_len..len |
+-----------------+-----------------+--------+---------+--------------+--------------------+---------------+
```

| Field | Offset | Width | Contract |
| --- | --- | --- | --- |
| `discriminator` | `0..8` | 8 B | Layout-bound SHA-256 identity. `[0x00; 8]` (uninitialised) and `[0xFF; 8]` (closed tombstone) are rejected on open/edit and at compile time for any schema. |
| `used_len` | `8..12` | 4 B | Active bytes including header (`MIN_ACCOUNT_LEN <= used_len <= bytes.len()`). All-fixed accounts require `used_len == MIN_ACCOUNT_LEN` (`UsedLength` at offset 8 otherwise). |
| `ver` | `12` | 1 B | Wire format version (`WIRE_VERSION`). Must equal **`2`** (`UnsupportedVersion` at offset 12 otherwise). |
| `flags` | `13` | 1 B | Bit `0` (`0x01`): `FLAG_CLOSED` (`Closed` at 13). Bit `1` (`0x02`): `FLAG_CPI_LOCK` (`CpiLocked` at 13). Bits `2..7`: reserved, must be `0` (`InvalidFlags` at 13). |
| `edit_gen` | `14..16` | 2 B | Wrapping `u16` LE incremented on every top-level `edit` commit for `O(1)` off-chain change detection. |

Payload begins at byte 16 (8-byte aligned for off-chain typed arrays). Spare bytes (`bytes[used_len..]`) are ignored by validation and reads; shrinking leaves `[new_used_len .. old_used_len)` unzeroed.

### Primitives, fixed arrays and newtypes

| Type | Kind | Width (B) | Wire encoding and valid values |
| --- | --- | --- | --- |
| `u8`, `u16`, `u32`, `u64`, `u128` | Fixed (`Pod`) | 1, 2, 4, 8, 16 | Unsigned LE; all bit patterns valid |
| `i8`, `i16`, `i32`, `i64`, `i128` | Fixed (`Pod`) | 1, 2, 4, 8, 16 | Two's-complement LE; all bit patterns valid |
| `bool` | Fixed (`Constrained`) | 1 | `0x00` (`false`) or `0x01` (`true`); `> 1` is `InvalidBool` |
| `f32` | Fixed (`Constrained`) | 4 | IEEE-754 binary32 LE; quiet NaN must be canonical `0x7fc0_0000` (`InvalidFloat` otherwise) |
| `f64` | Fixed (`Constrained`) | 8 | IEEE-754 binary64 LE; quiet NaN must be canonical `0x7ff8_0000_0000_0000` (`InvalidFloat` otherwise) |
| `Address` | Fixed (`Pod`) | 32 | Raw 32-byte Solana address; all bit patterns valid |
| `[T; N]` (`T: Fixed`, `N >= 1`) | Fixed | `N * T::SIZE` | `N` packed elements in order (`N == 0` is a compile error). Full `Schema` for any `T: Fixed` (including `Constrained` types). Returns `[T; N]` for `Pod` or `Result<[T; N]>` for `Constrained`. |
| `FixedOption<T>` (`T: Fixed`) | Fixed (`Constrained`) | `1 + T::SIZE` | `0x00` + `T::SIZE` zero bytes (`InvalidPadding` if non-zero), or `0x01` + `T`; tag `> 1` is `InvalidTag` |
| `#[blubber::newtype]` | Fixed | `Repr::SIZE` | Identical wire bytes to inner `Fixed` type; distinct domain name and epoch in identity hashing |

### Variable strings and options

- **`Str`** (Variable, `MIN_SIZE = 0`): Raw UTF-8 bytes filling the parent-delimited region (no length prefix or NUL). Invalid UTF-8 reports `InvalidUtf8` at the first bad byte. Implements `Key` for `Map<Str, V>` and `Set<Str>`.
- **`Option<T>`** (Variable, `MIN_SIZE = 1`): `0x00` alone (exact length 1; trailing bytes return `InvalidBoundary` at 1), or `0x01` + exact `T` in `1..`. Tag `> 1` returns `InvalidTag` at 0.

### Field order and packed widths

Structs must have `1..=65,535` (`u16::MAX`) fields, partitioned into two groups preserving declaration order within each:

1. **Fixed prefix (`F` bytes)**: All `Kind::Fixed` fields tightly packed with no padding.
2. **Variable offset table and payload (`V` variable fields):**
   - `V == 0`: `Kind::Fixed` struct of width `F > 0`, no offset table.
   - `V == 1`: `0` offset words; sole variable field spans `bytes[F..]`.
   - `V >= 2`: `V - 1` cumulative `u32` LE end offsets at `bytes[F .. F + 4*(V - 1)]`, relative to `payload_start = F + 4*(V - 1)`. Field `i` spans `start = if i == 0 { 0 } else { dir[i - 1] }` to `end = if i + 1 < V { dir[i] } else { bytes.len() - payload_start }`. Last end is omitted; requires `0 <= dir[0] <= ... <= dir[V - 2] <= bytes.len() - payload_start` (`InvalidBoundary` otherwise).

### Unified collections (`List`, `Map`, `Set`)

Blubber provides three collection types (`MIN_SIZE = 4` for all three). Each selects its wire layout automatically from the fixed-width property of its type parameters:

#### Flat fixed layouts

- **`List<T>` (`T: Fixed`, `W = T::SIZE`)**: `[count: u32 LE]` followed by `count * W` packed bytes (exact length `4 + count * W`).
- **`Map<K: FixedKey, V: Fixed>`**: `[count: u32 LE]` followed by `count` interleaved `(K, V)` entries of stride `K::SIZE + V::SIZE` in strictly ascending canonical key order (`UnsortedKeys` / `DuplicateKey` otherwise; exact length `4 + count * stride`).
- **`Set<K: FixedKey>`**: `[count: u32 LE]` followed by `count` strictly ascending canonical keys (exact length `4 + count * K::SIZE`).

#### Shared `B = 32` chunked variable layout

Used automatically for `List<T>` when `T` is variable, `Map<K, V>` when `K` or `V` (or both) is variable, and `Set<Str>`:

- **Empty (`count == 0`):** exact length `4` (`[0u32 LE]`, `chunk_count` omitted).
- **Non-empty (`count >= 1`):**
  ```text
  [count: u32 LE][chunk_count: u32 LE]
  [outer_dir: (chunk_count - 1) * (cum_items: u32 LE, byte_end: u32 LE)]
  [chunk_0 || chunk_1 || ... || chunk_{chunk_count - 1}]
  ```
  The final outer entry is omitted (`cum_items == count`, `byte_end == total_chunks_len`). `byte_end` values are cumulative byte offsets relative to the start of `chunk_0`.
- **Chunk (`1 <= n_items <= 32`):**
  ```text
  [hdr: u16 LE][inner_ends: (n_items - 1) * (u16 LE | u32 LE)][payload]
  ```
  - Bit `15` (`0x8000`, `wide`) is `1` iff `payload_len > 32_767` (`0` selects `u16` LE inner ends for `payload_len <= 32_767`; `1` selects `u32` LE inner ends above `32_767`).
  - Bits `0..15` (`0x7FFF`) hold `n_items` in `1..=32`. The final inner end is omitted (`== payload_len`).
- **`List<Str>` and `Set<Str>`**: Share byte-for-byte chunk layout (`Set<Str>` additionally enforces strictly ascending canonical UTF-8 key order across chunks). For narrow chunks of `Str`, `validate_utf8_u16_boundaries` validates UTF-8 once per chunk and checks that every inner boundary byte satisfies `(b & 0xC0) != 0x80`.
- **Chunked `Map<K, V>` entry framings**: Entries are strictly ascending in canonical key order across all chunks and searched via zero-separator-key `O(log M + log B)` binary search (`M = chunk_count`, `B = 32`). Each item payload uses one of three framings determined by `(K::FIXED_SIZE, V::FIXED_SIZE)`:
  1. `(Fixed K, Var V)`: `[key_bytes][val_bytes]`, split at offset `K::SIZE`.
  2. `(Var K, Fixed V)`: `[key_bytes][val_bytes]`, split from the end at `item.len() - V::SIZE`.
  3. `(Var K, Var V)`: `[klen_hdr][key_bytes][val_bytes]`, where `klen_hdr` is `1 B` (`0..=254`) for `klen <= 254`, or `5 B` (`0xFF` + `klen: u32 LE` with `klen >= 255`; values `< 255` following `0xFF` return `InvalidBoundary`).

#### Canonical key byte order (`Key` / `FixedKey`)

`Unsigned` = big-endian; `Signed` = big-endian with sign bit XOR `0x80`; `Bool` = `0x00 < 0x01` (`InvalidBool` on `> 1`); `Address` = raw 32 bytes unsigned; `[T; N]` = concatenated element canonical bytes; `Str` = raw UTF-8 unsigned bytes; `#[blubber::newtype]` = inner `FixedKey` bytes (unless `no_key`).

### Tagged enums (`#[repr(u8)]`)

Requires `#[repr(u8)]`, `1..=256` variants, and explicit strictly ascending tags `0..=255`. Supports unit, single/multi-field tuple, and named-field struct variants (multi-field payloads follow struct packing rules):

1. **Variable (`#[blubber::record]`, rule 1):** `tag: u8` + exact active payload (0 B for unit).
2. **Equal-width fixed (`#[blubber::record(fixed)]`, rule 2):** every variant has fixed width `W`, `1 + W <= 128`, total `1 + W`.
3. **Zero-padded fixed (`#[blubber::record(fixed, padded)]`, rule 3):** unequal fixed widths (`min_w < max_w`, `1 + max_w <= 128`), total `1 + max_w`; inactive tail `bytes[1 + active_w .. 1 + max_w]` must be `0x00` (`InvalidPadding` otherwise).

### Schema depth budget (`MAX_DEPTH`)

`blubber_core::MAX_DEPTH = 16`. Every nested struct, enum, array, option, list, map, set or newtype adds 1. Exceeding 16 fails at compile time (concrete schemas) and runtime (`InvalidSchema` / `DepthExceeded`).

## Schemas and generated types

| Macro | Purpose | Generated types |
| --- | --- | --- |
| `#[blubber::account]` | Top-level account (`namespace`, `semantic_epoch`, `discriminator`) | `Vault`, `VaultInit<'a>`, `VaultPrefix`, `VaultRef<'a>` (`Copy`), `VaultMut<'a>`, plus `Schema`, `Account` and host `const EXPORT: AccountExport`. |
| `#[blubber::record]` | Variable struct or `#[repr(u8)]` enum (nested fields or standalone instructions) | `Entry`, `EntryInit<'a>`, `EntryRef<'a>`, `EntryMut<'a>` (variable enums add `as_<variant>_mut()` and `<Enum><Variant>Mut<'a>`). |
| `#[blubber::record(fixed[, padded])]` | Packed fixed struct (concrete/generic) or fixed/padded enum | `Slot` (`Fixed` + `Schema`, plus `PodFixed` when all fields accept all bit patterns). |
| `#[blubber::newtype]` | Domain wrapper (`repr = T`, `epoch`, `wire_name`, `no_key`) | `OrderId` (`Fixed`, optional `PodFixed`, and `Key` + `FixedKey` unless `no_key`). |

Expansions assert fixed-prefix widths, ascending enum tags, `DEPTH <= MAX_DEPTH`, descriptor agreement, and `DISCRIMINATOR != [0x00; 8] && != [0xFF; 8]` (and reject struct-variant fields named `__kind`). Under `alloc` off-chain, `blubber::export_schema_json(&[Account::EXPORT, ...])` and `blubber::export_schema_json_with_types(accounts, types)` write schema JSON (`SCHEMA_IR_VERSION = 3`, `max_depth: 16`, unified `"list"`, `"map"`, and `"set"` nodes, including types-only exports when `accounts` is empty) for `blubber-codegen`.

## Layout-bound identity

Unless overridden with `discriminator = [...]`, `#[blubber::account]` derives `DISCRIMINATOR` at compile time as the first 8 bytes of `SHA-256(preimage)` (compile error if all `0x00` or `0xFF`; bump `semantic_epoch` if hit):

```text
b"blubber\0schema\0v2\0"
  || 2u32.to_le_bytes()
  || (namespace.len() as u32).to_le_bytes() || namespace.as_bytes()
  || semantic_epoch.to_le_bytes()
  || (descriptor.len() as u32).to_le_bytes() || descriptor
```

Defaults: `namespace = "<StructName>"`, `semantic_epoch = 0`, `WIRE_VERSION = 2`. Canonical `WireDescriptor` tags (`1..=15`, zero gaps, no `Raw(N)`):

| Tag | Node | Body in canonical preimage |
| --- | --- | --- |
| `1` | `Unsigned(width)` | `width: u8` (`1 \| 2 \| 4 \| 8 \| 16`) |
| `2` | `Signed(width)` | `width: u8` (`1 \| 2 \| 4 \| 8 \| 16`) |
| `3` | `Bool` | (none) |
| `4` | `Address` | (none) |
| `5` | `Str` | (none) |
| `6` | `Option` | `rule: u8` (`1` = `Option`, `2` = `FixedOption`), `len_prefixed(child)` |
| `7` | `List` | `len_prefixed(elem)` |
| `8` | `Map` | `len_prefixed(key_desc)`, `len_prefixed(val_desc)` |
| `9` | `Struct` | `fixed_bytes: u32 LE`, `field_count: u16 LE`, per field in decl order: `(kind: u8 [0=fixed, 1=var], offset_or_ord: u32 LE, len_prefixed(wire_name), len_prefixed(child))` |
| `10` | `Newtype` | `len_prefixed(wire_name)`, `epoch: u32 LE`, `len_prefixed(repr_desc)` |
| `11` | `Enum` | `rule: u8` (`1` = variable, `2` = equal fixed, `3` = padded fixed), `count: u16 LE`, per variant in ascending tag order: `(tag: u8, len_prefixed(wire_name), has_payload: u8, [len_prefixed(child)])` |
| `12` | `Array` | `len: u32 LE` (`>= 1`), `len_prefixed(elem_desc)` |
| `13` | `F32` | (none) |
| `14` | `F64` | (none) |
| `15` | `Set` | `len_prefixed(key_desc)` |

Field and variant names hash via `wire_name` by default to catch semantic swaps; use `#[blubber(wire_name = "old_name")]` to keep wire identity across pure Rust renames.

## Reading and validation

Blubber separates opening from full-buffer scanning with a single `verify` call on both `&[u8]` / `&mut [u8]` (`Account`) and `blubber::pinocchio`:

1. **Lazy open (`A::open`, `A::edit`, `pinocchio::open`, `pinocchio::read`, `Handle::edit`)**: Validates the 16-byte header (`discriminator`, `ver == 2`, `!FLAG_CLOSED`, `!FLAG_CPI_LOCK`, `MIN_ACCOUNT_LEN <= used_len <= len`) in `O(1)`. Touched paths are bounds- and domain-checked on access, never panic, and failed core edits write zero bytes.
2. **Explicit `verify` (`A::verify`, `pinocchio::verify`, `Handle::verify`)**: Header check plus full `O(n)` recursive schema scan over `bytes[16..used_len]`. Compose `A::verify(&bytes)?; A::open(&bytes)?` or `handle.verify()?` on untrusted bytes.
3. **Standalone slice codecs (`Schema::{decode_slice, encode_slice, encode_vec}`, `guard::decode_ix`, `ListRef<u8>::as_slice`)**: Validate and decode exact raw slices with no 16-byte account header (used for `[tag: u8][payload...]` instruction enums and raw byte payloads). `encode_slice` checks buffer length before writing so short buffers stay untouched.

## Editing and failure atomicity

Mutable sessions split `&mut [u8]` once at open into three non-overlapping slices: `envelope` (`&mut [u8; 16]`), `fixed` (`FIXED_PREFIX_LEN` bytes), and `var` (the variable-region slice `[16 + FIXED_PREFIX_LEN ..]`). On `Ok`, `edit` commits `used_len` and increments `edit_gen` (wrapping `u16`) via Verus-verified `blubber_core::envelope::commit_edit_header`.

### Handle borrowing and `.rb()`

- **Terminal mutations take `&mut self`**: `push`, `set`, `insert`, `upsert`, `remove`, `append`, and `clear` allow sequential root edits without extra ceremony. `OptionMut::set` takes `Option<T::Init<'_>>` by value.
- **Uniform `&key` access**: `Map` and `Set` lookups, edits, and removals take keys by reference (`&key` for fixed keys and `&str` for `Str` keys); fixed maps also expose `binary_search(&key)` and `at_mut_by_index(idx)`.
- **Nested descent consumes `self`**: `at_mut`, `some_mut`, `as_<variant>_mut`, and nested variable accessors consume `self` to avoid `E0716`; call **`.rb()`** to reborrow before descending when the parent handle is needed afterwards.
- **Disjoint fixed slots**: `ListMut<T: Fixed>::get_disjoint_mut([i, j, ...])` and `MapMut<K: FixedKey, V: Fixed>::get_disjoint_mut([&k1, &k2, ...])` return `Result<[FixedMut<'_, T>; N]>` with zero `unsafe`, rejecting duplicates with `DuplicateIndex`.
- **Headroom helpers**: `List::entry_bytes`, `Map::entry_bytes`, `Set::entry_bytes`, `Account::CHUNK_OVERHEAD`, and `Str::delta_bytes` compute exact worst-case spare bytes for `Handle::reserve` (or use `Handle::edit_grow` for automatic elastic growth).

### Failure atomicity and migrations

- **Single-operation atomicity:** Every variable-region edit validates inputs, measures exact sizes, checks parent offset tables and verifies spare capacity before writing byte `0`. On `Err`, `used_len` and all bytes stay unchanged, and the handle never enters a locked error state.
- **Multi-operation atomicity:** On Solana, propagate errors with `?` so runtime rollback reverts earlier steps; on host slices, earlier succeeded writes persist if a later step returns `Err`.
- **Stale-byte-proof migrations (`blubber::transform`):** `migrate::<Old, New>` (and `Handle::migrate::<New>`) checks at compile time that `Old` and `New` have the exact same variable-field tail and requires exhaustive `Old::Prefix` -> `New::Prefix` construction, rejects tombstones/`FLAG_CLOSED`/`FLAG_CPI_LOCK`, shifts preserved tails via Verus-verified `blubber_core::transform`, zero-fills `[16..new_fixed_bytes)` and trailing spare bytes, runs `New::validate`, bumps `edit_gen`, and writes `New::DISCRIMINATOR` **last**. `migrate_legacy::<New>` provides the same zero-fill, validate, discriminator-last contract for non-Blubber legacy accounts.

## Physical splice and publication

All variable-region resizes route through Verus-verified `blubber_core::splice` (`preflight_dir_runs`, `patch_dir_runs`, `splice_reserve`, `splice_region`, `splice_indexed_reserve`, `splice_indexed`, supporting both narrow `u16` and wide `u32` directory runs) and `chunked_list` (`reserve_insert_item_at`, `widen_chunk_in_place`, `narrow_chunk_in_place`, `preflight_widen_chunk`, `preflight_narrow_chunk`):

1. **Unconditional preflight**: Checks `used_len <= var.len()`, `new_used_len <= var.len()` (`Capacity`), `u32` bounds (`ArithmeticOverflow`), non-overlapping directory/count patches, and monotonic offsets before touching any byte. Zero writes and `no_unwind` on `Err`.
2. **Directional byte movement**: Overlap-safe, panic-free `blubber_core::move_bytes` delegating to `vstd`-verified `slice::copy_within` (zero `unsafe`).
3. **Directory and count patching**: Adjusts affected parent offset words (`u32` or narrow `u16`) by `delta` and patches any collection count word.
4. **Preservation**: `crates/blubber-core/src/proofs/preservation.rs` proves unbounded-length (`<= u32::MAX`), unbounded-depth (`<= MAX_DEPTH`) validity preservation across `splice`.
5. **Shrink tail**: Shrinking updates `used_len` and leaves `[new_used_len .. old_used_len)` unzeroed.

<a id="strict-raw-gateways"></a>
## Low-level byte primitives and sealed traits

- `blubber-core` exposes standalone Verus-verified primitives that check all preconditions and never panic on arbitrary slices.
- `Fixed`, `PodFixed`, `Key`, `FixedKey`, and `Schema` are **sealed** traits implemented only by Blubber's built-ins and macros (`#[blubber::account]`, `#[blubber::record]`, `#[blubber::newtype]`).

## Errors and offsets

Every failure is `Error::Fault { kind: ErrorKind, offset: u32 }` (`offset == Error::NO_OFFSET == u32::MAX` when unlocated) or `Error::Program { code: u64 }` (lossless native `ProgramError`). On Solana (`pinocchio`), five unlocated faults map to native `ProgramError`: `WrongOwner` -> `InvalidAccountOwner`, `BorrowConflict` -> `AccountBorrowFailed`, `GrowthLimit` -> `InvalidRealloc`, `RentShortfall` -> `AccountNotRentExempt`, `AlreadyInitialized` -> `AccountAlreadyInitialized`. All other faults (and any located fault) map to `ProgramError::Custom(0xB100 + kind as u32)`. Offsets count from account byte `0` (payload starts at `16`) and are rebased at most once per nesting boundary.

`ErrorKind` defines 33 contiguous variants (`1..=33`, custom codes `0xB101..=0xB121`):

| `ErrorKind` | Discriminant | Custom code | Meaning |
| --- | ---: | --- | --- |
| `Truncated` | 1 | `0xB101` | Required header, directory or fixed value extends past supplied bytes |
| `Discriminator` | 2 | `0xB102` | `bytes[0..8]` does not match expected account discriminator |
| `UsedLength` | 3 | `0xB103` | `used_len < MIN_ACCOUNT_LEN`, `used_len > bytes.len()`, or mismatched exact fixed length |
| `ArithmeticOverflow` | 4 | `0xB104` | Size, stride product, delta or adjusted offset overflows `u32` (or hits `u32::MAX`) |
| `InvalidBoundary` | 5 | `0xB105` | Trailing bytes in an exact region, out-of-order directory entry, or end past payload |
| `InvalidBool` | 6 | `0xB106` | Boolean byte is `> 1` |
| `InvalidUtf8` | 7 | `0xB107` | Invalid UTF-8 byte sequence in `Str` (offset is first invalid byte) |
| `InvalidTag` | 8 | `0xB108` | Unknown enum tag or option tag `> 1` |
| `UnsortedKeys` | 9 | `0xB109` | Map or set keys descend in canonical wire order |
| `DuplicateKey` | 10 | `0xB10A` | Adjacent map or set keys are equal |
| `IndexOutOfBounds` | 11 | `0xB10B` | Requested list index or field ordinal is out of range |
| `MissingKey` | 12 | `0xB10C` | Requested map key is absent |
| `Utf8Boundary` | 13 | `0xB10D` | String edit splits a UTF-8 code point |
| `Capacity` | 14 | `0xB10E` | Backing storage lacks spare capacity (or target exceeds 10 MiB `MAX_ACCOUNT_DATA_LEN`) |
| `DepthExceeded` | 15 | `0xB10F` | Active nesting depth exceeds `MAX_DEPTH` (`16`) |
| `WrongOwner` | 16 | `0xB110` | Solana account owner does not match expected `program_id` |
| `NotWritable` | 17 | `0xB111` | Account required for mutation is read-only |
| `BorrowConflict` | 18 | `0xB112` | Runtime account data or lamport borrow conflicts |
| `GrowthLimit` | 19 | `0xB113` | Growth exceeds Solana's 10 KiB per-instruction `MAX_PERMITTED_DATA_INCREASE` (or fixed-account growth) |
| `RentShortfall` | 20 | `0xB114` | State, payer or recipient lacks lamports for rent exemption |
| `Unauthorized` | 21 | `0xB115` | Application authority check failed or state account is executable |
| `InvalidPayer` | 22 | `0xB116` | Payer or System Program failed preflight checks |
| `DuplicateAccount` | 23 | `0xB117` | Distinct accounts required (state/payer, recipient, `cpi_locked`, or `require_distinct` targets) share an address |
| `AlreadyInitialized` | 24 | `0xB118` | `init` on non-zero `bytes[..8]`, or `pinocchio::create` on a non-System or non-empty account |
| `Closed` | 25 | `0xB119` | Account has `0` lamports, `[0xFF; 8]` tombstone discriminator, or `FLAG_CLOSED` set |
| `InvalidSchema` | 26 | `0xB11A` | Malformed descriptor, zero width, reserved discriminator (`[0x00; 8]` / `[0xFF; 8]`), or wrong kind |
| `WrongVariant` | 27 | `0xB11B` | Operation expected a different active enum variant |
| `InvalidFloat` | 28 | `0xB11C` | Non-canonical NaN bit pattern in `f32` or `f64` |
| `InvalidPadding` | 29 | `0xB11D` | Non-zero byte in inactive padding of `FixedOption` or `padded` fixed enum |
| `DuplicateIndex` | 30 | `0xB11E` | Duplicate index or key passed to `get_disjoint_mut` |
| `UnsupportedVersion` | 31 | `0xB11F` | Header byte `12` (`ver`) is not `2` |
| `InvalidFlags` | 32 | `0xB120` | Header byte `13` (`flags`) has unknown/reserved bits set or invalid lock state |
| `CpiLocked` | 33 | `0xB121` | Account has `FLAG_CPI_LOCK` set during an in-flight CPI |

<a id="runtime-headroom-and-settlement"></a>
## Runtime resizing and rent

`blubber::pinocchio` provides explicit, zero-`Drop` Solana lifecycle operations returning `Result<R, ProgramError>` (`ProgramResult` when `R = ()`), so `?` converts both `blubber::Error` and `ProgramError` directly:

- **`blubber::entrypoint!(process_instruction [, max_accounts])`**: Wraps Pinocchio 0.12's `program_entrypoint!`, `no_allocator!()` and `nostd_panic_handler!()`.
- **`blubber::guard`**: 7 domain-agnostic guards (`require_signer`, `require_writable`, `require_authority`, `require_distinct(&[&Address])`, `require_program`, `require_pda`, `require_canonical_pda`), `guard::decode_ix::<T>(data)` for validated `#[blubber::record]` instruction enums, and generic LE `IxCursor::take::<T: Fixed>()`.
- **`pinocchio::create::<A>(state, owner, payer, reserve, pda_seeds, init) -> Result<Handle<'a, A>, ProgramError>`**: Measures `init`, checks `space = 16 + payload_len + reserve` (rejects `reserve > 0` on fixed accounts), verifies optional canonical PDA `pda_seeds` out-of-line, funds via `Payer::{Prepaid, Signer, Pda}`, writes header + payload atomically, and returns an authenticated `Handle<'a, A>`.
- **`pinocchio::open::<A>(state, owner, auth) -> Result<Handle<'a, A>, ProgramError>`**: Runs owner/liveness/header validation and mandatory application `auth` closure upfront (no auth bypass), returning a persistent `40 B` `Handle<'a, A>` that latches `(data_len, edit_gen)` and `resize_ceiling`:
  - Read / verify: `pinocchio::read`, `pinocchio::verify`, `handle.read`, `handle.verify`.
  - Mutate: `handle.edit`, `handle.edit_grow` (elastic growth preserving pre-reserved spare capacity `orig_len.max(new_used)`), `handle.edit_bytes`, `handle.edit_grow_bytes` (for Verus `&mut [u8]` functions).
  - Capacity & lifecycle: `handle.reserve(spare, payer)` (eager funding check), `handle.trim(Option<&mut AccountView>) -> Result<u64, ProgramError>` (Verus-verified refund cap that leaves surplus SOL and CPI deposits untouched), `handle.migrate::<New>(payer, map_prefix)`, `handle.close(recipient)` and `handle.tombstone(recipient)` (writing `[0xFF; 8]` + `FLAG_CLOSED` before moving lamports).
- **`pinocchio::cpi_locked(handles, f)`**: Accepts 1 to 4 distinct `&mut Handle`s, sets `FLAG_CPI_LOCK` and drops all borrows across the CPI, and re-checks all 8 header and latch invariants across every handle before clearing any lock bit on return. Multi-account edits nest directly via `first_handle.edit(|mut first| second_handle.edit(|mut second| ...))`.

### Pinocchio 0.12 `RuntimeAccount.padding` ABI

`blubber::pinocchio` targets Pinocchio 0.12 (`solana-account-view` 3.x), which stores `original_data_len: u32` LE in `RuntimeAccount.padding` to enforce Solana's 10 KiB per-instruction growth cap inside `AccountView::resize`. Older `pinocchio` 0.9.x, Star Frame and Quasar entrypoints zero `padding` or store a signed `resize_delta: i32` in those 4 bytes. Programs using `blubber::pinocchio` must enter via `blubber::entrypoint!` (or Pinocchio 0.12's `program_entrypoint!`) and never mix incompatible entrypoints on the same account in one instruction.
