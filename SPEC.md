# Specification

This document defines the binary wire layout for Blubber `0.6.0` accounts, along with byte validation, account identity, in-place editing, byte-splice updates, error codes and Pinocchio runtime resizing and rent. If you're choosing a load mode for an application, start with [`docs/trust-model.md#choose-a-load`](docs/trust-model.md#choose-a-load).

## Use this specification

A schema describes the fields of an account or nested record and how they are laid out in bytes. Every account starts with a **16-byte header** followed by its root struct payload and optional trailing spare bytes. A stable namespace, semantic epoch, wire field/variant names and layout descriptor feed into the default 8-byte SHA-256 account discriminator.

Source-level traits and types (`Schema`, `Account`, `Fixed`, `PodFixed`, `Key`, `FixedKey`, `FixedOption`) are documented in rustdoc (`cargo doc --no-deps --workspace --all-features`). For macro rules, see [`crates/blubber-derive/src/lib.rs`](crates/blubber-derive/src/lib.rs); for the Pinocchio adapter, see [`crates/blubber/src/pinocchio.rs`](crates/blubber/src/pinocchio.rs).

## Find a contract

| Topic | Contract sections |
| --- | --- |
| Built-in scalars, `[T; N]`, enums, `FlatList`, `ChunkedList`, `FlatMap`, `PagedMap`, `FlatSet`, `PagedSet` and depth budgets | [`#wire-formats`](#wire-formats), [`#field-order-and-packed-widths`](#field-order-and-packed-widths), [`#schemas-and-generated-types`](#schemas-and-generated-types) |
| Canonical identity descriptors, `wire_name` hashing, `newtype` and SHA-256 discriminators | [`#layout-bound-identity`](#layout-bound-identity) |
| Lazy, path-checked and checked open modes | [`#reading-and-validation`](#reading-and-validation) |
| Split-borrow `&mut [u8]` edits, `.rb()`, `EnumMut`, in-place transforms and failure atomicity | [`#editing-and-failure-atomicity`](#editing-and-failure-atomicity), [`#physical-splice-and-publication`](#physical-splice-and-publication) |
| Low-level byte primitives and sealed trait rules | [`#strict-raw-gateways`](#strict-raw-gateways) |
| Error kinds, custom codes (`0xB101..=0xB126`), byte offsets and rollback rules | [`#errors-and-offsets`](#errors-and-offsets) |
| Pinocchio `create`, `account()` builder, `Grow::Spare`, `cpi_locked`, `trim`, `close` and `edit_pair` | [`#runtime-headroom-and-settlement`](#runtime-headroom-and-settlement) |

## Find supporting evidence

This file defines the contract. [`ASSURANCE.md#find-a-claim`](ASSURANCE.md#find-a-claim) records the scope of the Verus proofs, Kani harnesses, Miri alias checks, mutation tests, fuzzing and SBF runtime suites.

## Crates and ownership

- `blubber-core` is an allocation-free `no_std` byte engine. Its Verus-verified modules (`envelope`, `words`, `arithmetic`, `error`, `utf8`, `search`, `moves`, `splice`, `chunked_list`, `paged_map`, `map_ops`, `disjoint`, `encode`) compile both under Verus and in ordinary Rust, including Solana SBF v3 and v0. There is no runtime layout interpreter; every schema compiles directly to static Rust calls.
- `blubber` provides the sealed codec traits (`Fixed`, `PodFixed`, `Key`, `FixedKey`), the `Schema` and `Account` traits, collection handles (`FlatList`, `ChunkedList`, `FlatMap`, `PagedMap`, `FlatSet`, `PagedSet`), account/record/enum handles, SHA-256 identity derivation, `blubber::transform` in-place migrations, `blubber::export_schema_json` (host-only under `alloc`), and the optional `pinocchio` feature (`blubber::pinocchio`, `blubber::guard`, `blubber::entrypoint!` and `blubber::pinocchio_sdk`).
- `blubber-derive` expands `#[blubber::account]`, `#[blubber::record]` (including `(fixed)` and `(fixed, padded)`), and `#[blubber::newtype]`.
- `tools/blubber-codegen` compiles exported schema JSON into deterministic TypeScript (`blubber-client` and `blubber-client/kit`), normalised schema JSON (`--out-json`) and Codama custom-account-data adapters (`--out-codama`).
- `clients/typescript` (`blubber-client`) implements the binary format off-chain in a single portable ESM entrypoint (`dist/index.js` under 12 KiB gzipped; zero Node built-ins), plus `blubber-client/kit` and `blubber-client/json` (each under 2 KiB gzipped).

The `derive` feature is enabled by default. `alloc` enables host-side `blubber::export_schema_json` and large scratch fallbacks. `pinocchio` enables `blubber::pinocchio`, `blubber::guard`, `blubber::entrypoint!` and re-exports Pinocchio 0.12 as `blubber::pinocchio_sdk`.

Every published Blubber crate and generated implementation enforces `#![forbid(unsafe_code)]`. All variable byte shifts outside `blubber-core` route through Verus-verified `blubber_core::splice` and `blubber_core::move_bytes` (0 `copy_within` calls outside `crates/blubber-core/`). Blubber never falls back to a hidden heap on-chain, never locks a handle after a failed edit, and never mutates or resizes an account in `Drop`.

## Wire formats

All multi-byte integers and offset-table entries are **little-endian** and **unaligned**. Every region length and wire offset must fit in `u32` (at most `u32::MAX` bytes).

### Account header

Every account (both variable-width and all-fixed accounts) starts with a **16-byte header** followed by its root struct payload and optional trailing spare bytes:

```text
+-----------------+-----------------+--------+---------+--------------+--------------------+---------------+
| discriminator   | used_len        | ver    | flags   | edit_gen     | root struct payload| spare bytes   |
| [u8; 8] (0..8)  | u32 LE (8..12)  | u8(12) | u8 (13) | u16 LE(14..16)| bytes 16..used_len | used_len..len |
+-----------------+-----------------+--------+---------+--------------+--------------------+---------------+
```

| Field | Offset | Width | Contract |
| --- | --- | --- | --- |
| `discriminator` | `0..8` | 8 B | Layout-bound SHA-256 account identity. `[0x00; 8]` is reserved for uninitialised accounts and `[0xFF; 8]` is reserved for permanently closed accounts (tombstones). Both are rejected on open/edit and rejected at compile time for any schema. |
| `used_len` | `8..12` | 4 B | Total active bytes including the 16-byte header (`MIN_ACCOUNT_LEN <= used_len <= bytes.len()`). All-fixed accounts require `used_len == MIN_ACCOUNT_LEN` exactly (`UsedLength` at byte 8 otherwise). |
| `ver` | `12` | 1 B | Wire format version. Must equal **`2`** (`UnsupportedVersion` at byte 12 otherwise). |
| `flags` | `13` | 1 B | Bit `0` (`0x01`): `FLAG_CLOSED` (permanently closed tombstone -> `Closed` at byte 13). Bit `1` (`0x02`): `FLAG_CPI_LOCK` (active CPI reentrancy lock -> `CpiLocked` at byte 13). Bits `2..7`: reserved, must be `0` (`InvalidFlags` at byte 13 otherwise). |
| `edit_gen` | `14..16` | 2 B | Wrapping little-endian `u16` incremented on every top-level `edit` commit, enabling `O(1)` off-chain cache checks and mutation detection. |

Payload starts at byte 16 (divisible by 8), which also allows aligned `BigUint64Array` / `Float64Array` access off-chain. Spare bytes (`bytes[used_len..]`) are excluded from validation and reads; shrinking splices leave `[new_used_len .. old_used_len)` unzeroed.

### Primitives, fixed arrays and newtypes

| Type | Kind | Width (bytes) | Wire encoding and valid values |
| --- | --- | --- | --- |
| `u8`, `u16`, `u32`, `u64`, `u128` | Fixed (`Pod`) | 1, 2, 4, 8, 16 | Unsigned little-endian; every byte pattern is valid |
| `i8`, `i16`, `i32`, `i64`, `i128` | Fixed (`Pod`) | 1, 2, 4, 8, 16 | Two's-complement little-endian; every byte pattern is valid |
| `bool` | Fixed (`Constrained`) | 1 | `0x00` (`false`) or `0x01` (`true`); any byte `> 1` is `InvalidBool` |
| `f32` | Fixed (`Constrained`) | 4 | IEEE-754 binary32 LE; quiet NaN must be canonical `0x7fc0_0000` (`InvalidFloat` otherwise) |
| `f64` | Fixed (`Constrained`) | 8 | IEEE-754 binary64 LE; quiet NaN must be canonical `0x7ff8_0000_0000_0000` (`InvalidFloat` otherwise) |
| `Address` | Fixed (`Pod`) | 32 | Dedicated 32-byte Solana address; every byte pattern is valid |
| `[T; N]` (`T: Fixed`, `N >= 1`) | Fixed | `N * T::SIZE` | `N` tightly packed elements in index order; `N == 0` fails at compile time. Works as a full `Schema` for **any** `T: Fixed` (including `[bool; N]`, `[f32; N]`, `[FixedOption<u64>; N]`, and fixed structs/enums). Reads return `[T; N]` directly when `T` is `Pod`, or `Result<[T; N]>` when `T` is `Constrained`. |
| `FixedOption<T>` (`T: Fixed`) | Fixed (`Constrained`) | `1 + T::SIZE` | `0x00` followed by `T::SIZE` zero bytes (`InvalidPadding` if any trailing byte is non-zero), or `0x01` followed by `T`; any tag `> 1` is `InvalidTag` |
| `#[blubber::newtype]` | Fixed | `Repr::SIZE` | Same wire bytes as its inner `Fixed` type, tagged with a distinct domain name and epoch in account identity derivation |

### Variable strings and options

- `Str` (Variable, `MIN_SIZE = 0`) - raw UTF-8 bytes filling the parent-delimited region with no length prefix or NUL terminator. Invalid UTF-8 reports `InvalidUtf8` at the first invalid byte offset. Also implements `Key` for use as keys in `PagedMap<Str, V>` and `PagedSet<Str>`.
- `Option<T>` (Variable, `MIN_SIZE = 1`) - `0x00` alone (exact length 1; trailing bytes return `InvalidBoundary` at offset 1), or `0x01` followed by `T`'s exact encoding in bytes `1..`. Any tag `> 1` returns `InvalidTag` at offset 0.

### Field order and packed widths

Structs (`#[blubber::account]`, `#[blubber::record]`, `#[blubber::record(fixed)]`) must have between `1` and `65,535` fields (`u16::MAX`). A struct separates its fields into two groups while keeping declaration order within each group:

1. **Fixed prefix** (`F` bytes) - all `Kind::Fixed` fields packed tightly in declaration order with no alignment padding.
2. **Variable offset table and payload** (`V` variable fields):
   - If `V == 0` - the struct is `Kind::Fixed` with width `F > 0` and no offset table.
   - If `V == 1` - no offset-table words (`0` bytes). The sole variable field occupies `bytes[F..]`.
   - If `V >= 2` - `V - 1` cumulative `u32` LE end offsets sit at `bytes[F .. F + 4*(V - 1)]`, measured relative to `payload_start = F + 4*(V - 1)`. Variable field `i` (`0 <= i < V`) spans `start = if i == 0 { 0 } else { dir[i - 1] }` to `end = if i + 1 < V { dir[i] } else { bytes.len() - payload_start }`. The last field's end is omitted. Entries must satisfy `0 <= dir[0] <= ... <= dir[V - 2] <= bytes.len() - payload_start` (`InvalidBoundary` otherwise).

### Flat collections (`FlatList`, `FlatMap`, `FlatSet`)

Used for fixed-width items, small collections, and zero-overhead compact tables (`MIN_SIZE = 4`; `List<T>` is an alias for `FlatList<T>`):

- **`FlatList<T>`** - `[count: u32 LE]` followed by:
  - Fixed `T` (`W = T::FIXED_SIZE`): `count * W` tightly packed bytes (exact length `4 + count * W`).
  - Variable `T`: if `count == 0`, exact length `4`; otherwise `(count - 1)` cumulative `u32` LE end offsets relative to `payload_start = 4 + 4*(count - 1)` (last end omitted) followed by concatenated element payloads.
- **`FlatMap<K: FixedKey, V>`** - `[count: u32 LE]` followed by strictly increasing canonical keys (`UnsortedKeys` / `DuplicateKey` otherwise):
  - Fixed `V`: `count` interleaved `(K, V)` entries of stride `K::SIZE + V::SIZE` (exact length `4 + count * stride`).
  - Variable `V`: `count` directory entries `(K, end: u32 LE)` of stride `K::SIZE + 4` (final `end` stored explicitly and must equal `payload_len`) followed by concatenated values.
- **`FlatSet<K: FixedKey>`** - `[count: u32 LE]` followed by `count` tightly packed strictly increasing canonical keys (exact length `4 + count * K::SIZE`, 0-byte values).

Canonical key byte order (`Key` / `FixedKey`):

- `Unsigned` (`u8..u128`) - big-endian bytes (ascending numeric order).
- `Signed` (`i8..i128`) - big-endian bytes with the top sign bit XORed with `0x80` (ascending signed order).
- `Bool` - `0x00 < 0x01` (`InvalidBool` on `> 1`).
- `Address` - raw 32 bytes in unsigned byte-by-byte order.
- `[T; N]` (`T: FixedKey`) - concatenation of each element's canonical key bytes.
- `Str` (`PagedMap` / `PagedSet` only) - raw UTF-8 bytes in unsigned byte-by-byte (code-point) order.
- `#[blubber::newtype]` - same canonical key bytes as its inner `FixedKey` (unless marked `no_key`).

### Chunked lists (`ChunkedList<T, const B: usize = 32>`)

Blocked variable-element list (`1 <= B <= 32_767`, default `B = 32`, `MIN_SIZE = 4`):

- **Empty (`count == 0`)** - exact length `4` (`[0u32 LE]`, `chunk_count` omitted).
- **Non-empty (`count >= 1`)**:
  ```text
  [count: u32 LE][chunk_count: u32 LE]
  + (chunk_count - 1) outer entries: (cum_items: u32 LE, end: u32 LE) [last end omitted]
  + chunk_0 || chunk_1 || ... || chunk_{chunk_count - 1}
  ```
- **Each chunk (`1 <= n <= B` items)**:
  ```text
  [chunk_hdr: u16 LE] + (n - 1) inner end offsets + item_0 .. item_{n - 1}
  ```
  - Bits `0..14` of `chunk_hdr` store `n` (`1..=B`).
  - Bit `15` (`0x8000`) selects inner offset width: `0` = `u16` LE (when chunk payload `<= 32,767 B`), `1` = `u32` LE (automatic fallback when chunk payload `> 32,767 B`).
  - For `ChunkedList<Str, B>`, all strings in a chunk are contiguous, so `validate_str_batched` validates UTF-8 once per chunk and verifies each inner boundary byte satisfies `(b & 0xC0) != 0x80`.

### Paged maps and sets (`PagedMap<K, V, P = 2048>`, `PagedSet<K, P = 2048>`)

`Map<K, V>` aliases `PagedMap<K, V, 2048>` and `Set<K>` aliases `PagedSet<K, 2048>` (`64 <= P <= 4096`, `MIN_SIZE = 4`). Both support fixed keys and `Str` keys; `PagedSet` uses 0-byte values.

1. **Inline root mode (`height == 0`, total length `<= P`)** - zero page padding for small maps:
   ```text
   [height: u8 (= 0)][flags: u8 (= 0)][count: u16 LE]
   + count sorted 6-byte slots: (off: u16 LE, key_len: u16 LE, val_len: u16 LE)
   + key || val payloads
   ```
   Empty maps and sets encode as `[0, 0, 0, 0]` (4 bytes).
2. **Paged B+tree mode (`1 <= height <= 4`)** - promotes automatically when inline bytes exceed `P`:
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
       + free interior bytes [free_lo .. free_hi]
       + backward-growing key || val payloads at [free_hi .. P]
   ```
   - Every child pointer in an internal page at `level = L` must point to `page_id < page_count` with `child.level == L - 1` (leaves have `level == 0`), guaranteeing cycle freedom in `O(1)` per hop with no visited set.
   - Single-entry limit: `key_len + val_len <= P - 18` (`2,030 B` for default `P = 2048`; larger entries return `ErrorKind::PageCapacity`). Store multi-kilobyte blobs in `ChunkedList` or top-level `Str` fields.

### Tagged enums (`#[repr(u8)]`)

All enums require `#[repr(u8)]`, `1..=256` variants, and explicit strictly ascending integer tags `0..=255`. Variants may be unit (`Idle = 0`), single-field tuple (`Single(u16) = 1`), multi-field tuple (`Pair(u16, Str) = 2`) or named-field struct (`Fill { qty: u64, memo: Str } = 3`). Multi-field variants pack their payload using the struct rules above.

Three wire rules apply:

1. **Variable enum (`#[blubber::record]`, rule 1)** - `tag: u8` followed by the active variant's exact payload (0 bytes for unit variants).
2. **Equal-width fixed enum (`#[blubber::record(fixed)]`, rule 2)** - every variant has identical fixed payload width `W` with `1 + W <= 128`. Encoded width is `1 + W`.
3. **Zero-padded fixed enum (`#[blubber::record(fixed, padded)]`, rule 3)** - variants have unequal fixed payload widths (`min_w < max_w`, `1 + max_w <= 128`). Encoded width is `1 + max_w`. Inactive trailing bytes `bytes[1 + active_w .. 1 + max_w]` must be `0x00` (`InvalidPadding` otherwise).

### Schema depth budget (`MAX_DEPTH`)

`blubber_core::MAX_DEPTH` is `16`. Every nested struct, enum, array, option, list, map, set or newtype node adds 1 to the depth. Schemas deeper than 16 fail at compile time (for concrete schemas) and at runtime (`InvalidSchema` or `DepthExceeded`).

## Schemas and generated types

| Macro | Purpose | Generated types |
| --- | --- | --- |
| `#[blubber::account]` | Top-level account (optional `namespace = "..."`, `semantic_epoch = N`, `discriminator = [...]`) | **4 types:** `Foo` (marker, constants, slice entry points), `FooInit<'a>`, `FooRef<'a>` (`Copy`), `FooMut<'a>`, plus `Schema`, `Account` and off-chain `const EXPORT: AccountExport`. |
| `#[blubber::record]` | Nested variable struct or `#[repr(u8)]` enum | **4 types:** `Bar`, `BarInit<'a>`, `BarRef<'a>`, `BarMut<'a>` (variable enums also generate `as_<variant>_mut()` and `<Enum><Variant>Mut<'a>` for multi-field variants). |
| `#[blubber::record(fixed)]` / `#[blubber::record(fixed, padded)]` | Packed fixed struct (concrete or generic) or fixed/padded `#[repr(u8)]` enum | **1 type:** `Baz` itself (implements `Fixed` + `Schema`, and `PodFixed` automatically when every field accepts all bit patterns). |
| `#[blubber::newtype]` | Domain-separated fixed/key wrapper (`#[blubber::newtype(repr = T, epoch = N, wire_name = "...", no_key)]`) | **1 type:** `OrderId` itself (implements `Fixed`, `PodFixed` when `T: PodFixed`, and `Key` + `FixedKey` when `T: FixedKey` unless `no_key` is set). |

Every macro expansion runs compile-time assertions verifying exact fixed-prefix widths, strictly ascending enum tags, `DEPTH <= MAX_DEPTH`, descriptor width agreement, and `DISCRIMINATOR != [0x00; 8] && DISCRIMINATOR != [0xFF; 8]`.

### Off-chain schema export (`blubber::export_schema_json`)

Outside `target_os = "solana"`, every `#[blubber::account]` exposes `const EXPORT: AccountExport`. Under `alloc`, `blubber::export_schema_json(&[Account::EXPORT, ...])` writes pre-resolved schema JSON (`version: 2`, `max_depth: 16`, resolved discriminators, offsets, widths, `wire_name`s and collection rules) for `blubber-codegen`.

## Layout-bound identity

When `discriminator` isn't overridden, `#[blubber::account]` computes its 8-byte `DISCRIMINATOR` at compile time from:

1. Namespace string (default `"<StructName>"`, or explicit `namespace = "..."`).
2. `semantic_epoch: u32` (default `0`, or explicit `semantic_epoch = N`).
3. Canonical `WireDescriptor` byte encoding.

The domain-separated SHA-256 preimage is:

```text
b"blubber\0schema\0v2\0"
  || 2u32.to_le_bytes()
  || (namespace.len() as u32).to_le_bytes() || namespace.as_bytes()
  || semantic_epoch.to_le_bytes()
  || (descriptor.len() as u32).to_le_bytes() || descriptor
```

`DISCRIMINATOR` is the first 8 bytes of `SHA-256(preimage)`. If all 8 bytes are `0x00` or `0xFF`, compilation fails and you must pick a different `semantic_epoch`.

Canonical `WireDescriptor` tags (`1..=14`, zero gaps):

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

Struct field names and enum variant names are hashed by default via `wire_name`, catching accidental semantic swaps (such as swapping `bid_price: u64` and `ask_price: u64`). Add `#[blubber(wire_name = "old_name")]` on a field or variant to preserve wire identity across pure Rust renames.

<a id="loads-and-writer-history"></a>
## Reading and validation

Blubber exposes three open modes on both `&[u8]`/`&mut [u8]` (`Account`) and `blubber::pinocchio`:

1. **Lazy open (default: `open`, `edit`, `.read`, `.edit`)** - validates the 16-byte header (`discriminator`, `ver == 2`, `!FLAG_CLOSED`, `!FLAG_CPI_LOCK`, `MIN_ACCOUNT_LEN <= used_len <= len`) in `O(1)` time without scanning unvisited fields. Touched paths are bounds-checked and domain-checked on access, never panic, and failed edits write zero bytes.
2. **Path-checked open (`open_path_checked`, `.read_path_checked`)** - lazy open plus full root-to-leaf structural, separator-key-bound, sorted-key, slot-bound and value-domain verification on every `PagedMap` / `PagedSet` lookup in `O(log n)` time.
3. **Checked open (`open_verified`, `edit_verified`, `.read_verified`, `.edit_verified`)** - validates the 16-byte header and scans every used byte in `bytes[16..used_len]` against the complete recursive schema in `O(n)` time before returning a view or running your closure.

<a id="typed-edits-and-atomicity"></a>
## Editing and failure atomicity

Mutable sessions split `&mut [u8]` once at open into three non-overlapping slices:

1. `envelope` - `&mut [u8; 16]` (`[disc: 8][used_len: 4][ver: 1][flags: 1][edit_gen: 2]`)
2. `fixed` - `&mut [u8]` (packed fixed-prefix fields, `FIXED_PREFIX_LEN` bytes)
3. `var` - `&mut [u8]` (variable bytes `[16 + FIXED_PREFIX_LEN ..]` managed through `VarRegion<'a>`)

On `Ok`, `edit` / `edit_verified` persists `used_len` and increments `edit_gen` (wrapping `u16`).

### Handle borrowing and `.rb()`

- **Terminal mutations take `&mut self`** (`push`, `set`, `insert`, `upsert`, `remove`, `append`, `clear`), so sequential root edits need no extra syntax (`acct.notes().push("a")?; acct.balances().insert(k, 1)?;`).
- **Nested descent consumes `self`** (`at_mut`, `some_mut`, `as_<variant>_mut`, nested record variable accessors), avoiding Rust temporary-lifetime errors (`E0716`). Every mutable handle provides **`.rb()`** (reborrow) when you want to keep using the parent handle afterwards.
- **Typed enum editing** - variable enums generate `as_<variant>_mut()` returning `Result<Option<...>>`, so you can edit a variant's fields in place without re-encoding sibling fields.
- **Disjoint fixed slots** - `FlatListMut<T: Fixed>::get_disjoint_mut([i, j, ...])` and `FlatMapMut<K, V: Fixed>::get_disjoint_mut([&k1, &k2, ...])` return `Result<[FixedMut<'_, T>; N]>` with zero `unsafe` and reject duplicate indices or keys with `ErrorKind::DuplicateIndex`.
- **Auto-headroom helpers** - `FlatList::push_bytes`, `FlatList::push_var_bytes`, `ChunkedList::push_bytes`, `FlatMap::insert_bytes`, `FlatMap::insert_var_bytes`, `FlatSet::insert_bytes`, `PagedMap::insert_bytes`, `PagedMap::promote_bytes`, `PagedSet::insert_bytes`, `PagedSet::promote_bytes`, and `Str::delta_bytes` calculate exact or worst-case spare bytes for `Grow::Spare`.

### Failure atomicity

- **Single-operation atomicity** - every variable-region edit validates inputs, measures exact sizes, checks parent offset tables and verifies spare capacity **before** writing byte 0. On `Err`, `used_len` and every byte remain 100% unchanged, and the handle never enters a poisoned state.
- **Multi-operation transaction atomicity** - on Solana, returning `Err` with `?` rolls back all prior account writes and lamport transfers atomically. On host byte slices without transaction rollback, earlier writes that already succeeded remain in the slice if a later step returns `Err`.

### In-place migrations (`blubber::transform`)

- `transform::transform_in_place` - validates preconditions up front, shifts a preserved suffix via Verus-verified `blubber_core::move_bytes` with zero heap allocation, invokes `write_fixed_prefix`, and writes the 8-byte discriminator **last**.
- `transform::migrate_from_prefix::<A, T>` - same-PDA migration from a legacy prefix + preserved trailing payload into account `A`.
- `transform::write_migrated_slice::<A>` - measures and checks capacity up front, encodes `A` over an existing slice, and publishes `A::DISCRIMINATOR` **last**.

## Physical splice and publication

All variable-region resizes route through Verus-verified functions in `blubber_core::splice` (`preflight_dir_runs`, `splice_reserve`, `splice_region`, `splice_indexed_reserve`, `splice_indexed`), `blubber_core::chunked_list`, and `blubber_core::paged_map`:

1. **Unconditional preflight** - verifies `used_len <= var.len()`, `new_used_len <= var.len()` (`Capacity`), `u32` bounds (`ArithmeticOverflow`), non-overlapping offset-table and count-patch ranges, and non-decreasing offsets before modifying any byte. On `Err`, `used_len` and every byte stay unchanged, and execution never unwinds.
2. **Directional byte movement** - shifts suffixes via Verus-verified `blubber_core::move_bytes` (overlap-safe, panic-free, zero `unsafe`).
3. **Offset-table and count patching** - updates affected parent offset words by `delta` and patches any collection count word.
4. **End-to-end validity preservation** - Verus proves in `crates/blubber-core/src/proofs/preservation.rs` that valid ancestor offset tables and valid replacement bytes yield a valid post-splice account for unbounded byte lengths (`<= u32::MAX`) and depth `<= MAX_DEPTH`.
5. **Tail bytes on shrink** - shrinking updates `used_len` and leaves freed bytes `[new_used_len .. old_used_len)` unzeroed past `used_len`.

<a id="strict-raw-gateways"></a>
## Low-level byte primitives and sealed traits

- `blubber-core` exposes standalone Verus-verified byte primitives (`envelope`, `words`, `utf8`, `search`, `moves`, `splice`, `chunked_list`, `paged_map`, `map_ops`, `disjoint`, `encode`) that check all preconditions and never panic on arbitrary byte slices.
- In `blubber`, `Fixed`, `PodFixed`, `Key` (`MapKey`), `FixedKey`, and `Schema` are **sealed** traits. Only Blubber's built-ins and the `#[blubber::account]`, `#[blubber::record]`, and `#[blubber::newtype]` macros implement them, removing the need for manual audit flags or custom layout tables.

## Errors and offsets

Every Blubber failure is `Error::Fault { kind: ErrorKind, offset: u32 }` (`offset == Error::NO_OFFSET == u32::MAX` when no byte location applies) or `Error::Program { code: u64 }` (preserving native Solana SDK `ProgramError` codes losslessly).

On Solana (`pinocchio`), five unlocated faults (`offset == Error::NO_OFFSET`) map to native `ProgramError` variants: `WrongOwner` -> `InvalidAccountOwner`, `BorrowConflict` -> `AccountBorrowFailed`, `GrowthLimit` -> `InvalidRealloc`, `RentShortfall` -> `AccountNotRentExempt`, and `AlreadyInitialized` -> `AccountAlreadyInitialized`. All other `Error::Fault { kind, .. }` values (and any located fault) map to `ProgramError::Custom(0xB100 + kind as u32)`. Byte offsets count from byte `0` of the account slice (payload faults start at offset `16`) and are rebased **at most once** per nesting boundary.

| `ErrorKind` | Discriminant | Custom code | Meaning |
| --- | --- | --- | --- |
| `Truncated` | 1 | `0xB101` | Required header, directory or fixed value extends past supplied bytes |
| `Discriminator` | 2 | `0xB102` | `bytes[0..8]` doesn't match expected account discriminator |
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
| `WrongOwner` | 18 | `0xB112` | Solana account owner doesn't match expected `program_id` |
| `NotWritable` | 19 | `0xB113` | Account required for mutation is read-only |
| `BorrowConflict` | 20 | `0xB114` | Runtime account data or lamport borrow conflicts |
| `GrowthLimit` | 21 | `0xB115` | Growth exceeds Solana's 10 KiB per-instruction `MAX_PERMITTED_DATA_INCREASE` (or fixed-account growth) |
| `RentShortfall` | 22 | `0xB116` | State, payer or recipient lacks lamports for rent exemption |
| `Unauthorized` | 23 | `0xB117` | Application authority check failed or state account is executable |
| `InvalidPayer` | 24 | `0xB118` | Payer or System Program failed preflight checks |
| `DuplicateAccount` | 25 | `0xB119` | Distinct accounts required (such as state and payer, recipient, or `edit_pair` targets) share an address |
| `AlreadyInitialized` | 26 | `0xB11A` | `init` called on non-zero `bytes[..8]`, or `pinocchio::create` called on a non-System or non-empty account |
| `Closed` | 27 | `0xB11B` | Account has `0` lamports, `[0xFF; 8]` tombstone discriminator, or `FLAG_CLOSED` set |
| *(retired)* | 28, 29 | - | Retired codes from `0.4.x`; never emitted |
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

`blubber::pinocchio` provides explicit, zero-`Drop` Solana account lifecycle operations (all returning `ProgramResult` / `Result<R, ProgramError>`):

- **`blubber::entrypoint!(process_instruction [, max_accounts])`** - wraps Pinocchio 0.12's `program_entrypoint!`, `no_allocator!()` and `nostd_panic_handler!()`.
- **`blubber::guard`** - built-in security guards (`require_signer`, `require_writable`, `require_signer_writable`, `require_authority`, `require_distinct`, `require_all_distinct`, `require_program`, `require_system_program`, `require_canonical_pda`, `require_pda_with_bump`, `check_spl_token_account`, `parse_spl_token_account_bytes`) and exact little-endian instruction decoding (`IxCursor`).
- **`pinocchio::create::<A>(state, owner, payer, reserve, auth, init)`** - measures `init`, checks `space = 16 + payload_len + reserve` (rejecting `reserve > 0` on fixed accounts), verifies `StateAuth::{Signer, CanonicalPda { seeds }, PdaWithBump { seeds_with_bump }}` (canonical bump derivation runs out-of-line so caller SBF stack stays small), creates/funds the account via `Payer::{Prepaid, Signer, Pda}` (prefunded empty System accounts supported), and writes the 16-byte header and payload atomically.
- **`pinocchio::account::<A>(state, owner)`** (and `account_readonly::<A>(state, owner)`) - chained builder enforcing authorisation before growth or mutation at compile time:
  - Read-only without auth: `.read(|v| ...)`, `.read_path_checked(|v| ...)`, `.read_verified(|v| ...)`.
  - Authorisation step (runs in `O(1)` lazy mode **before** any `Rent::get()`, transfer CPI, or `resize`): `.authorize(|v| ...)`, `.authorize_pda(StateAuth)`, or explicit auditable `.skip_auth()` for permissionless cranks.
  - Growth step: `.grow(Grow::None)` (never calls `Rent::get()` or `resize`) or `.grow(Grow::Spare { bytes, payer })` (skips `Rent::get()` and `resize` whenever existing spare bytes suffice; rolls back `resize` if the transfer CPI fails).
  - Edit finalizers: `.edit(|mut v| ...)` (lazy), `.edit_verified(|mut v| ...)` (checked), plus single-pass `.edit_and_trim(...)` / `.edit_verified_and_trim(...)`.
  - CPI lock: `.cpi_locked(|state, lock| ...)` sets `FLAG_CPI_LOCK` and drops the borrow before CPI, then clears the lock and runs `A::open_verified` on return (re-locking fail-closed on tampering).
  - Shrink and close: `.trim(RefundPolicy::{Keep, Always(recipient), IfRentExempt(recipient)})` shrinks to `used_len` and refunds surplus rent; `.close(recipient)` writes `[0xFF; 8]` + `FLAG_CLOSED` before draining lamports and closing.
- **`pinocchio::edit_pair::<A, B>(a, b, owner, |mut a, mut b| ...)`** - atomic dual-account mutable open with built-in `guard::require_distinct(a, b)` and full owner/liveness/tombstone/CPI-lock checks on both accounts.

### Pinocchio 0.12 `RuntimeAccount.padding` ABI

`blubber::pinocchio` targets Pinocchio 0.12 (`solana-account-view` 3.x), which stores `original_data_len: u32` (little-endian) in `RuntimeAccount.padding` to enforce Solana's 10 KiB per-instruction growth cap inside `AccountView::resize`. Older `pinocchio` 0.9.x, Star Frame and Quasar entrypoints leave `padding` zeroed or store a signed `resize_delta: i32` in those same 4 bytes. Programs using `blubber::pinocchio` must enter through `blubber::entrypoint!` (or Pinocchio 0.12's `program_entrypoint!`) and never mix incompatible SDK entrypoints on the same account within an instruction.
