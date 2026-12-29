# Specification

Normative binary layout, validation, identity, editing, byte-splice, error-code and Pinocchio runtime contract for Blubber `0.6.0`. For choosing an open mode, see [`docs/trust-model.md#choose-an-open-mode`](docs/trust-model.md#choose-an-open-mode); for proof and test scope, see [`ASSURANCE.md#find-a-claim`](ASSURANCE.md#find-a-claim). Source-level APIs are documented in rustdoc (`cargo doc --no-deps --workspace --all-features --locked`), [`crates/blubber-derive/src/lib.rs`](crates/blubber-derive/src/lib.rs) and [`crates/blubber/src/pinocchio.rs`](crates/blubber/src/pinocchio.rs).

## Find a contract

| Topic | Section |
| --- | --- |
| Header, scalars, `[T; N]`, enums, `Flat*`, `ChunkedList`, `Paged*` and depth budget | [`#wire-formats`](#wire-formats), [`#schemas-and-generated-types`](#schemas-and-generated-types) |
| Canonical `WireDescriptor` tags (`1..=14`), `wire_name` and SHA-256 discriminators | [`#layout-bound-identity`](#layout-bound-identity) |
| Lazy, path-checked and verified open modes | [`#reading-and-validation`](#reading-and-validation) |
| Split-borrow edits, `.rb()`, `EnumMut`, migrations and `splice` publication | [`#editing-and-failure-atomicity`](#editing-and-failure-atomicity), [`#physical-splice-and-publication`](#physical-splice-and-publication) |
| Low-level byte primitives and sealed traits | [`#strict-raw-gateways`](#strict-raw-gateways) |
| Error kinds, custom codes (`0xB101..=0xB126`) and byte offsets | [`#errors-and-offsets`](#errors-and-offsets) |
| Pinocchio `create`, `account()`, `Grow::Spare`, `cpi_locked`, `trim`, `close` and ABI | [`#runtime-headroom-and-settlement`](#runtime-headroom-and-settlement) |

## Crates and feature flags

- **`blubber-core`** — `no_std`, allocation-free byte engine (`envelope`, `words`, `arithmetic`, `error`, `utf8`, `search`, `moves`, `splice`, `chunked_list`, `paged_map`, `map_ops`, `disjoint`, `encode`). Compiles under Verus and Rust (including SBF v3/v0); no runtime layout interpreter.
- **`blubber`** — Sealed codec traits (`Fixed`, `PodFixed`, `Key`, `FixedKey`), `Schema`/`Account`, collections, handles, SHA-256 identity, `blubber::transform`, `blubber::export_schema_json` (`alloc`), and optional `pinocchio` (`blubber::pinocchio`, `blubber::guard`, `blubber::entrypoint!`, `blubber::pinocchio_sdk`). Default feature: `derive`.
- **`blubber-derive`** — `#[blubber::account]`, `#[blubber::record]` (`(fixed)`, `(fixed, padded)`), `#[blubber::newtype]`.
- **`tools/blubber-codegen` & `clients/typescript`** — Schema JSON to TypeScript (`blubber-client`, `blubber-client/kit`) and Codama adapters.

All published Rust crates and generated code enforce `#![forbid(unsafe_code)]`, route all variable shifts through `blubber_core::splice` / `move_bytes` (`0` external `copy_within`), never allocate hidden heap on-chain, and never mutate or resize in `Drop`.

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
| `ver` | `12` | 1 B | Wire format version. Must equal **`2`** (`UnsupportedVersion` at offset 12 otherwise). |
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

- **`Str`** (Variable, `MIN_SIZE = 0`) — Raw UTF-8 bytes filling the parent-delimited region (no length prefix or NUL). Invalid UTF-8 reports `InvalidUtf8` at the first bad byte. Implements `Key` for `PagedMap<Str, V>` and `PagedSet<Str>`.
- **`Option<T>`** (Variable, `MIN_SIZE = 1`) — `0x00` alone (exact length 1; trailing bytes -> `InvalidBoundary` at 1), or `0x01` + exact `T` in `1..`. Tag `> 1` -> `InvalidTag` at 0.

### Field order and packed widths

Structs must have `1..=65,535` (`u16::MAX`) fields, partitioned into two groups preserving declaration order within each:

1. **Fixed prefix (`F` bytes)** — All `Kind::Fixed` fields tightly packed with no padding.
2. **Variable offset table and payload (`V` variable fields):**
   - `V == 0`: `Kind::Fixed` struct of width `F > 0`, no offset table.
   - `V == 1`: `0` offset words; sole variable field spans `bytes[F..]`.
   - `V >= 2`: `V - 1` cumulative `u32` LE end offsets at `bytes[F .. F + 4*(V - 1)]`, relative to `payload_start = F + 4*(V - 1)`. Field `i` spans `start = if i == 0 { 0 } else { dir[i - 1] }` to `end = if i + 1 < V { dir[i] } else { bytes.len() - payload_start }`. Last end is omitted; requires `0 <= dir[0] <= ... <= dir[V - 2] <= bytes.len() - payload_start` (`InvalidBoundary` otherwise).

### Flat collections (`FlatList`, `FlatMap`, `FlatSet`)

`MIN_SIZE = 4`; `List<T>` aliases `FlatList<T>`:

- **`FlatList<T>`** — `[count: u32 LE]` followed by:
  - Fixed `T` (`W = T::FIXED_SIZE`): `count * W` packed bytes (exact length `4 + count * W`).
  - Variable `T`: exact length `4` when `count == 0`; else `(count - 1)` cumulative `u32` LE end offsets relative to `4 + 4*(count - 1)` (last end omitted) + concatenated payloads.
- **`FlatMap<K: FixedKey, V>`** — `[count: u32 LE]` + strictly ascending canonical keys (`UnsortedKeys` / `DuplicateKey` otherwise):
  - Fixed `V`: `count` interleaved `(K, V)` entries of stride `K::SIZE + V::SIZE` (exact length `4 + count * stride`).
  - Variable `V`: `count` entries `(K, end: u32 LE)` of stride `K::SIZE + 4` (final `end` explicit and `== payload_len`) + concatenated values.
- **`FlatSet<K: FixedKey>`** — `[count: u32 LE]` + `count` strictly ascending canonical keys (exact length `4 + count * K::SIZE`).

Canonical key byte order (`Key` / `FixedKey`): `Unsigned` = big-endian; `Signed` = big-endian with sign bit XOR `0x80`; `Bool` = `0x00 < 0x01` (`InvalidBool` on `> 1`); `Address` = raw 32 bytes unsigned; `[T; N]` = concatenated element canonical bytes; `Str` (`Paged*` only) = raw UTF-8 unsigned bytes; `#[blubber::newtype]` = inner `FixedKey` bytes (unless `no_key`).

### Chunked lists (`ChunkedList<T, const B: usize = 32>`)

Blocked variable-element list (`1 <= B <= 32_767`, default `B = 32`, `MIN_SIZE = 4`):

- **Empty (`count == 0`):** exact length `4` (`[0u32 LE]`, `chunk_count` omitted).
- **Non-empty (`count >= 1`):**
  ```text
  [count: u32 LE][chunk_count: u32 LE]
  + (chunk_count - 1) outer entries: (cum_items: u32 LE, end: u32 LE) [last end omitted]
  + chunk_0 || chunk_1 || ... || chunk_{chunk_count - 1}
  ```
- **Chunk (`1 <= n <= B` items):** `[chunk_hdr: u16 LE] + (n - 1) inner end offsets + item_0 .. item_{n - 1}`. Bits `0..14` hold `n`; bit `15` (`0x8000`) selects inner offset width (`0` = `u16` LE for payload `<= 32,767 B`, `1` = `u32` LE fallback above `32,767 B`). For `ChunkedList<Str, B>`, `validate_str_batched` checks UTF-8 once per chunk and verifies each inner boundary satisfies `(b & 0xC0) != 0x80`.

### Paged maps and sets (`PagedMap<K, V, P = 2048>`, `PagedSet<K, P = 2048>`)

`Map<K, V>` aliases `PagedMap<K, V, 2048>`; `Set<K>` aliases `PagedSet<K, 2048>` (`64 <= P <= 4096`, `MIN_SIZE = 4`). Supports fixed and `Str` keys (`PagedSet` uses 0-byte values).

1. **Inline root (`height == 0`, length `<= P`):**
   ```text
   [height: u8 (= 0)][flags: u8 (= 0)][count: u16 LE]
   + count sorted 6-byte slots: (off: u16 LE, key_len: u16 LE, val_len: u16 LE)
   + key || val payloads
   ```
   Empty encodes as `[0, 0, 0, 0]` (4 bytes).
2. **Paged B+tree (`1 <= height <= 4`, auto-promoted above `P`):**
   ```text
   Header (16 B):
     [height: u8 (1..=4)][flags: u8 (= 0)][page_size: u16 LE][count: u32 LE][page_count: u32 LE][root_page: u32 LE]
   Pages (page_count * P bytes, page i at offset 16 + i * P):
     Internal page (kind = 1):
       [kind: u8 (= 1)][level: u8 (1..=height)][n_keys: u16 LE][leftmost_child: u32 LE]
       + n_keys sorted 8-byte separator slots: (key_off: u16 LE, key_len: u16 LE, right_child: u32 LE)
       + backward-growing separator key bytes
     Leaf page (kind = 3):
       [kind: u8 (= 3)][level: u8 (= 0)][n_entries: u16 LE][free_lo: u16 LE][free_hi: u16 LE][next_leaf: u32 LE]
       + forward-growing sorted 6-byte slots: (off: u16 LE, key_len: u16 LE, val_len: u16 LE) at [12 .. free_lo]
       + free interior [free_lo .. free_hi]
       + backward-growing key || val payloads at [free_hi .. P]
   ```
   Every child pointer at `level = L` must satisfy `page_id < page_count` and `child.level == L - 1` (leaves have `level == 0`), enforcing cycle freedom in `O(1)` per hop. Single-entry limit: `key_len + val_len <= P - 18` (`2,030 B` for `P = 2048`; else `PageCapacity`).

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
| `#[blubber::account]` | Top-level account (`namespace`, `semantic_epoch`, `discriminator`) | `Foo`, `FooInit<'a>`, `FooRef<'a>` (`Copy`), `FooMut<'a>`, plus `Schema`, `Account` and host `const EXPORT: AccountExport`. |
| `#[blubber::record]` | Nested variable struct or `#[repr(u8)]` enum | `Bar`, `BarInit<'a>`, `BarRef<'a>`, `BarMut<'a>` (variable enums add `as_<variant>_mut()` and `<Enum><Variant>Mut<'a>`). |
| `#[blubber::record(fixed[, padded])]` | Packed fixed struct (concrete/generic) or fixed/padded enum | `Baz` (`Fixed` + `Schema`, plus `PodFixed` when all fields accept all bit patterns). |
| `#[blubber::newtype]` | Domain wrapper (`repr = T`, `epoch`, `wire_name`, `no_key`) | `OrderId` (`Fixed`, optional `PodFixed`, and `Key` + `FixedKey` unless `no_key`). |

Expansions assert fixed-prefix widths, ascending enum tags, `DEPTH <= MAX_DEPTH`, descriptor agreement, and `DISCRIMINATOR != [0x00; 8] && != [0xFF; 8]`. Under `alloc` off-chain, `blubber::export_schema_json(&[Account::EXPORT, ...])` writes schema JSON (`version: 2`, `max_depth: 16`) for `blubber-codegen`.

## Layout-bound identity

Unless overridden with `discriminator = [...]`, `#[blubber::account]` derives `DISCRIMINATOR` at compile time as the first 8 bytes of `SHA-256(preimage)` (compile error if all `0x00` or `0xFF` — bump `semantic_epoch`):

```text
b"blubber\0schema\0v2\0"
  || 2u32.to_le_bytes()
  || (namespace.len() as u32).to_le_bytes() || namespace.as_bytes()
  || semantic_epoch.to_le_bytes()
  || (descriptor.len() as u32).to_le_bytes() || descriptor
```

Defaults: `namespace = "<StructName>"`, `semantic_epoch = 0`. Canonical `WireDescriptor` tags (`1..=14`, zero gaps):

| Tag | Node | Body in canonical preimage |
| --- | --- | --- |
| `1` | `Unsigned(width)` | `width: u8` (`1 \| 2 \| 4 \| 8 \| 16`) |
| `2` | `Signed(width)` | `width: u8` (`1 \| 2 \| 4 \| 8 \| 16`) |
| `3` | `Bool` | (none) |
| `4` | `Address` | (none) |
| `5` | `Str` | (none) |
| `6` | `Option` | `rule: u8` (`1` = `Option`, `2` = `FixedOption`), `len_prefixed(child)` |
| `7` | `List` | `rule: u8` (`1` = `FlatList`, `2` = `ChunkedList`), `[block_size: u16 LE if rule == 2]`, `len_prefixed(elem)` |
| `8` | `Map` | `rule: u8` (`1` = `FlatMap`, `2` = `PagedMap`, `3` = `FlatSet`, `4` = `PagedSet`), `[page_size: u16 LE if rule in {2, 4}]`, `len_prefixed(key_desc)`, `[len_prefixed(val_desc) if rule in {1, 2}]` |
| `9` | `Struct` | `fixed_bytes: u32 LE`, `field_count: u16 LE`, per field in decl order: `(kind: u8 [0=fixed, 1=var], offset_or_ord: u32 LE, len_prefixed(wire_name), len_prefixed(child))` |
| `10` | `Newtype` | `len_prefixed(wire_name)`, `epoch: u32 LE`, `len_prefixed(repr_desc)` |
| `11` | `Enum` | `rule: u8` (`1` = variable, `2` = equal fixed, `3` = padded fixed), `count: u16 LE`, per variant in ascending tag order: `(tag: u8, len_prefixed(wire_name), has_payload: u8, [len_prefixed(child)])` |
| `12` | `Array` | `len: u32 LE` (`>= 1`), `len_prefixed(elem_desc)` |
| `13` | `F32` | (none) |
| `14` | `F64` | (none) |

Field and variant names hash via `wire_name` by default to catch semantic swaps; use `#[blubber(wire_name = "old_name")]` to keep wire identity across pure Rust renames.

## Reading and validation

1. **Lazy open (`open`, `edit`, `.read`, `.edit`)** — Validates the 16-byte header (`discriminator`, `ver == 2`, `!FLAG_CLOSED`, `!FLAG_CPI_LOCK`, `MIN_ACCOUNT_LEN <= used_len <= len`) in `O(1)`. Touched paths are bounds- and domain-checked on access, never panic, and failed edits write zero bytes.
2. **Path-checked open (`open_path_checked`, `.read_path_checked`)** — Lazy open plus full root-to-leaf structural, separator-key, sorted-key, slot-bound and value-domain checks on `PagedMap` / `PagedSet` lookups in `O(log n)`.
3. **Verified open (`open_verified`, `edit_verified`, `.read_verified`, `.edit_verified`)** — Header check plus full `O(n)` recursive schema scan over `bytes[16..used_len]` before returning a handle or running your closure.

## Editing and failure atomicity

Mutable sessions split `&mut [u8]` once at open into three non-overlapping slices: `envelope` (`&mut [u8; 16]`), `fixed` (`FIXED_PREFIX_LEN` bytes), and `var` (`[16 + FIXED_PREFIX_LEN ..]` via `VarRegion<'a>`). On `Ok`, `edit` / `edit_verified` persists `used_len` and increments `edit_gen` (wrapping `u16`).

### Handle borrowing and `.rb()`

- **Terminal mutations take `&mut self`** (`push`, `set`, `insert`, `upsert`, `remove`, `append`, `clear`), allowing sequential root edits without extra ceremony.
- **Nested descent consumes `self`** (`at_mut`, `some_mut`, `as_<variant>_mut`, nested variable accessors) to avoid `E0716`; call **`.rb()`** to reborrow before descending when the parent handle is needed afterwards.
- **Disjoint fixed slots** — `FlatListMut<T: Fixed>::get_disjoint_mut([i, j, ...])` and `FlatMapMut<K, V: Fixed>::get_disjoint_mut([&k1, &k2, ...])` return `Result<[FixedMut<'_, T>; N]>` with zero `unsafe`, rejecting duplicates with `DuplicateIndex`.
- **Headroom helpers** — `FlatList::{push_bytes, push_var_bytes}`, `ChunkedList::push_bytes`, `FlatMap::{insert_bytes, insert_var_bytes}`, `FlatSet::insert_bytes`, `PagedMap::{insert_bytes, promote_bytes}`, `PagedSet::{insert_bytes, promote_bytes}`, and `Str::delta_bytes` compute spare bytes for `Grow::Spare`.

### Failure atomicity and migrations

- **Single-operation atomicity:** Every variable-region edit validates inputs, measures exact sizes, checks parent offset tables and verifies spare capacity before writing byte `0`. On `Err`, `used_len` and all bytes stay unchanged, and the handle never enters a locked error state.
- **Multi-operation atomicity:** On Solana, propagate errors with `?` so runtime rollback reverts earlier steps; on host slices, earlier succeeded writes persist if a later step returns `Err`.
- **In-place migrations (`blubber::transform`):** `transform_in_place` shifts a preserved suffix via `blubber_core::move_bytes`, runs `write_fixed_prefix`, and writes the discriminator **last**; `migrate_from_prefix::<A, T>` migrates a legacy prefix + suffix in place; `write_migrated_slice::<A>` encodes `A` over an existing slice and publishes `A::DISCRIMINATOR` **last**.

## Physical splice and publication

All variable-region resizes route through Verus-verified `blubber_core::splice` (`preflight_dir_runs`, `splice_reserve`, `splice_region`, `splice_indexed_reserve`, `splice_indexed`), `chunked_list`, and `paged_map`:

1. **Unconditional preflight** — Checks `used_len <= var.len()`, `new_used_len <= var.len()` (`Capacity`), `u32` bounds (`ArithmeticOverflow`), non-overlapping directory/count patches, and monotonic offsets before touching any byte. Zero writes and `no_unwind` on `Err`.
2. **Directional byte movement** — Overlap-safe, panic-free `blubber_core::move_bytes` (zero `unsafe`).
3. **Directory and count patching** — Adjusts affected parent offset words by `delta` and patches any collection count word.
4. **Preservation** — `crates/blubber-core/src/proofs/preservation.rs` proves unbounded-length (`<= u32::MAX`), unbounded-depth (`<= MAX_DEPTH`) validity preservation across `splice`.
5. **Shrink tail** — Shrinking updates `used_len` and leaves `[new_used_len .. old_used_len)` unzeroed.

<a id="strict-raw-gateways"></a>
## Low-level byte primitives and sealed traits

- `blubber-core` exposes standalone Verus-verified primitives that check all preconditions and never panic on arbitrary slices.
- `Fixed`, `PodFixed`, `Key` (`MapKey`), `FixedKey`, and `Schema` are **sealed** traits implemented only by Blubber's built-ins and macros (`#[blubber::account]`, `#[blubber::record]`, `#[blubber::newtype]`).

## Errors and offsets

Every failure is `Error::Fault { kind: ErrorKind, offset: u32 }` (`offset == Error::NO_OFFSET == u32::MAX` when unlocated) or `Error::Program { code: u64 }` (lossless native `ProgramError`). On Solana (`pinocchio`), five unlocated faults map to native `ProgramError`: `WrongOwner` -> `InvalidAccountOwner`, `BorrowConflict` -> `AccountBorrowFailed`, `GrowthLimit` -> `InvalidRealloc`, `RentShortfall` -> `AccountNotRentExempt`, `AlreadyInitialized` -> `AccountAlreadyInitialized`. All other faults (and any located fault) map to `ProgramError::Custom(0xB100 + kind as u32)`. Offsets count from account byte `0` (payload starts at `16`) and are rebased at most once per nesting boundary.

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
| `MissingValue` | 13 | `0xB10D` | Requested optional value or variant payload is absent |
| `Utf8Boundary` | 14 | `0xB10E` | String truncation splits a UTF-8 code point |
| `Capacity` | 15 | `0xB10F` | Backing buffer lacks spare capacity (or target exceeds 10 MiB `MAX_ACCOUNT_DATA_LEN`) |
| `Allocation` | 16 | `0xB110` | Fallible allocation failed under `alloc` |
| `DepthExceeded` | 17 | `0xB111` | Active nesting depth exceeds `MAX_DEPTH` (`16`) |
| `WrongOwner` | 18 | `0xB112` | Solana account owner does not match expected `program_id` |
| `NotWritable` | 19 | `0xB113` | Account required for mutation is read-only |
| `BorrowConflict` | 20 | `0xB114` | Runtime account data or lamport borrow conflicts |
| `GrowthLimit` | 21 | `0xB115` | Growth exceeds Solana's 10 KiB per-instruction `MAX_PERMITTED_DATA_INCREASE` (or fixed-account growth) |
| `RentShortfall` | 22 | `0xB116` | State, payer or recipient lacks lamports for rent exemption |
| `Unauthorized` | 23 | `0xB117` | Application authority check failed or state account is executable |
| `InvalidPayer` | 24 | `0xB118` | Payer or System Program failed preflight checks |
| `DuplicateAccount` | 25 | `0xB119` | Distinct accounts required (state/payer, recipient, or `edit_pair` targets) share an address |
| `AlreadyInitialized` | 26 | `0xB11A` | `init` on non-zero `bytes[..8]`, or `pinocchio::create` on a non-System or non-empty account |
| `Closed` | 27 | `0xB11B` | Account has `0` lamports, `[0xFF; 8]` tombstone discriminator, or `FLAG_CLOSED` set |
| *(retired)* | 28, 29 | — | Retired codes from `0.4.x`; never emitted |
| `InvalidSchema` | 30 | `0xB11E` | Malformed descriptor, zero width, reserved discriminator (`[0x00; 8]` / `[0xFF; 8]`), or wrong kind |
| `WrongVariant` | 31 | `0xB11F` | Operation expected a different active enum variant |
| `InvalidFloat` | 32 | `0xB120` | Non-canonical NaN bit pattern in `f32` or `f64` |
| `InvalidPadding` | 33 | `0xB121` | Non-zero byte in inactive padding of `FixedOption` or `padded` fixed enum |
| `DuplicateIndex` | 34 | `0xB122` | Duplicate index or key passed to `get_disjoint_mut` |
| `UnsupportedVersion` | 35 | `0xB123` | Header byte `12` (`ver`) is not `2` |
| `InvalidFlags` | 36 | `0xB124` | Header byte `13` (`flags`) has unknown/reserved bits set or invalid lock state |
| `CpiLocked` | 37 | `0xB125` | Account has `FLAG_CPI_LOCK` set during an in-flight CPI |
| `PageCapacity` | 38 | `0xB126` | Single `PagedMap` / `PagedSet` entry exceeds page payload limit (`P - 18` bytes) |

<a id="runtime-headroom-and-settlement"></a>
## Runtime resizing and rent

`blubber::pinocchio` provides explicit, zero-`Drop` Solana lifecycle operations returning `ProgramResult` / `Result<R, ProgramError>`:

- **`blubber::entrypoint!(process_instruction [, max_accounts])`** — Wraps Pinocchio 0.12's `program_entrypoint!`, `no_allocator!()` and `nostd_panic_handler!()`.
- **`blubber::guard`** — Security guards (`require_signer`, `require_writable`, `require_signer_writable`, `require_authority`, `require_distinct`, `require_all_distinct`, `require_program`, `require_system_program`, `require_canonical_pda`, `require_pda_with_bump`, `check_spl_token_account`, `parse_spl_token_account_bytes`) and LE `IxCursor`.
- **`pinocchio::create::<A>(state, owner, payer, reserve, auth, init)`** — Measures `init`, checks `space = 16 + payload_len + reserve` (rejects `reserve > 0` on fixed accounts), verifies `StateAuth::{Signer, CanonicalPda { seeds }, PdaWithBump { seeds_with_bump }}` (out-of-line bump derivation keeps caller stack small), funds via `Payer::{Prepaid, Signer, Pda}`, and writes header + payload atomically.
- **`pinocchio::account::<A>(state, owner)`** (and `account_readonly`) — Type-state builder enforcing auth before growth/mutation:
  - Read-only: `.read`, `.read_path_checked`, `.read_verified`.
  - Auth (runs in `O(1)` lazy mode before `Rent::get()`, transfer CPI, or `resize`): `.authorize`, `.authorize_pda`, or explicit `.skip_auth()`.
  - Growth: `.grow(Grow::None)` (no `Rent::get()` / `resize`) or `.grow(Grow::Spare { bytes, payer })` (skips `Rent::get()` / `resize` when spare suffices; rolls back `resize` if transfer CPI fails).
  - Edit / CPI / lifecycle: `.edit`, `.edit_verified`, `.edit_and_trim`, `.edit_verified_and_trim`; `.cpi_locked` (sets `FLAG_CPI_LOCK`, drops borrow, clears and runs `open_verified` on return, re-locking on tampering); `.trim(RefundPolicy::{Keep, Always(r), IfRentExempt(r)})`; `.close(r)` (writes `[0xFF; 8]` + `FLAG_CLOSED` before draining lamports).
- **`pinocchio::edit_pair::<A, B>(a, b, owner, |mut a, mut b| ...)`** — Dual-account mutable open with `guard::require_distinct(a, b)` and full owner/liveness/tombstone/CPI-lock checks.

### Pinocchio 0.12 `RuntimeAccount.padding` ABI

`blubber::pinocchio` targets Pinocchio 0.12 (`solana-account-view` 3.x), which stores `original_data_len: u32` LE in `RuntimeAccount.padding` to enforce Solana's 10 KiB per-instruction growth cap inside `AccountView::resize`. Older `pinocchio` 0.9.x, Star Frame and Quasar entrypoints zero `padding` or store a signed `resize_delta: i32` in those 4 bytes. Programs using `blubber::pinocchio` must enter via `blubber::entrypoint!` (or Pinocchio 0.12's `program_entrypoint!`) and never mix incompatible entrypoints on the same account in one instruction.
