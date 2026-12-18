# Specification

This document defines format 1, the wire contract for Blubber `v0.5.0` accounts, along with byte validation, canonical layout identity, in-place editing, byte-splice updates, low-level byte functions, error codes and Pinocchio runtime resizing and rent. If you're choosing a load policy for an application, start with [`docs/trust-model.md#choose-a-load`](docs/trust-model.md#choose-a-load).

## Use this specification

A schema describes the fields of an account or nested type and how they are encoded. An account starts with a 12-byte header (`[discriminator: 8][used_len: 4]`) followed by its root struct payload. A codec reads and writes a type's bytes. A stable schema namespace and semantic epoch feed into the default layout-bound identity, and the 8-byte discriminator stores that identity at the start of the account.

Source-level traits and types (`Schema`, `AccountSchema`, `Account`, `Fixed`, `MapKey`, `OwnedSchema`, `View`) are documented in rustdoc (`cargo doc --no-deps --workspace --all-features`). For generated macro output, see [`crates/blubber-derive/src/lib.rs`](crates/blubber-derive/src/lib.rs) and [`crates/blubber/src/session/mod.rs`](crates/blubber/src/session/mod.rs).

## Find a contract

| Topic | Contract sections |
| --- | --- |
| Built-in scalar, enum and collection encodings, field order, `MapKey` ordering and depth budgets | [`#wire-formats`](#wire-formats), [`#field-order-and-packed-widths`](#field-order-and-packed-widths), [`#schemas-and-generated-types`](#schemas-and-generated-types) |
| Canonical layout descriptors, semantic epochs and SHA-256 account discriminators | [`#layout-bound-identity`](#layout-bound-identity) |
| Checked scan rules, unchecked load preconditions and writer history | [`#reading-and-validation`](#reading-and-validation) |
| Split-borrow `&mut [u8]` edits, `split_mut`, migrations and failure atomicity | [`#editing-and-failure-atomicity`](#editing-and-failure-atomicity), [`#physical-splice-and-publication`](#physical-splice-and-publication) |
| Low-level byte functions, `Layout::Flat` and custom codec obligations | [`#strict-raw-gateways`](#strict-raw-gateways) |
| Error kinds, custom codes (`0xB101..=0xB122`), byte offsets and rollback rules | [`#errors-and-offsets`](#errors-and-offsets) |
| Pinocchio runtime growth, `Grow::Spare`, `Payer`, `migrate_prefix`, `trim` and `close` | [`#runtime-headroom-and-settlement`](#runtime-headroom-and-settlement) |

## Find supporting evidence

This file defines the contract. [`ASSURANCE.md#find-a-claim`](ASSURANCE.md#find-a-claim) records the scope of the Verus proofs, Kani harnesses, Miri alias checks, mutation tests, fuzzing and SBF runtime suites.

## Crates and ownership

- `blubber-core` is an allocation-free `no_std` byte engine. Its Verus-verified modules (`layout`, `flat_layout`, `validation`, `moves`, `splice`, `encode/{primitives,product,list,map}`, `utf8`, `search`, `words`) compile both under Verus and in ordinary Rust, including Solana SBF v3 and v0.
- `blubber` contains the `&mut [u8]` account session layer (`Account`, `AccountBuf`, `AccountViewBuf`, `FixedCell`, `VarStrMut`, `VarListMut`, `VarMapMut`, `VarOptionMut`, `VarValueMut`, `SliceFixedListMut`, `SliceFixedMapMut`, plus `RecordBuf` and `SchemaFixedCell` in `blubber::session`), read-only `View`, built-in codecs, canonical SHA-256 identity, `blubber::meta` off-chain schema export and the optional `pinocchio` Solana runtime adapter.
- `blubber-derive` expands `#[blubber::account]`, `#[blubber::record]`, `#[blubber::schema]` and `#[derive(Fixed)]`.
- `tools/blubber-codegen` compiles JSON exported by `blubber::meta::export_schema_json` into deterministic TypeScript (`blubber-client` and `blubber-client/kit`), normalised canonical Schema IR JSON (`--out-json`) and Codama adapters.
- `clients/typescript` (`blubber-client`) implements format 1 off-chain with a core under 8 KiB gzipped, plus `blubber-client/kit`, `blubber-client/view` and `blubber-client/json`.

The `derive` feature is enabled by default. `alloc` enables `OwnedSchema` mirrors and `blubber::meta::export_schema_json`. `pinocchio` enables `blubber::pinocchio` and re-exports the Pinocchio SDK as `blubber::pinocchio_sdk`.

Every published Blubber crate and generated implementation enforces `#![forbid(unsafe_code)]`. All variable byte shifts outside `blubber-core` route through Verus-verified `blubber_core::splice` and `blubber_core::move_bytes` (0 `copy_within` calls outside `crates/blubber-core/`). Blubber doesn't fall back to the heap, never locks a handle after a failed edit, and never mutates or resizes an account in `Drop`.

## Wire formats

All multi-byte integers and offset-table entries are **little-endian** and **unaligned**. Every region length and wire offset must fit in `u32` (at most `u32::MAX` bytes).

### Account envelope

Every format 1 account starts with a 12-byte header followed by its root struct payload and optional trailing spare bytes:

```text
+--------------------+--------------------+------------------------+------------------+
| discriminator [8]  | used_len (u32 LE)  | root struct payload    | spare bytes ...  |
| bytes 0..8         | bytes 8..12        | bytes 12..used_len     | used_len..len    |
+--------------------+--------------------+------------------------+------------------+
```

- `discriminator` (`bytes[0..8]`) - non-zero 8-byte account identifier. An all-zero discriminator `[0; 8]` is reserved for uninitialised accounts and is always rejected (`InvalidSchema` on definition, `Discriminator` on read or edit).
- `used_len` (`bytes[8..12]`) - total active byte length including the 12-byte header. Must satisfy `MIN_ACCOUNT_LEN <= used_len <= bytes.len()`. For all-fixed accounts (`FIXED_SIZE.is_some()`), `used_len` must equal `MIN_ACCOUNT_LEN` exactly.
- `spare bytes` (`bytes[used_len..]`) - excluded from validation and reads. Initialisation (`init_slice`, `write_migrated_slice`, `migrate_from_prefix`) zeroes trailing spare bytes; shrinking splices leave `[new_used_len, old_used_len)` unzeroed (see [`#physical-splice-and-publication`](#physical-splice-and-publication)).

### Primitives and fixed arrays

| Type | Kind | Width (bytes) | Wire encoding and valid values |
| --- | --- | --- | --- |
| `u8`, `u16`, `u32`, `u64`, `u128` | Fixed | 1, 2, 4, 8, 16 | Unsigned little-endian; every byte pattern is valid |
| `i8`, `i16`, `i32`, `i64`, `i128` | Fixed | 1, 2, 4, 8, 16 | Two's-complement little-endian; every byte pattern is valid |
| `bool` | Fixed | 1 | `0x00` (`false`) or `0x01` (`true`); any byte `> 1` is `InvalidBool` |
| `f32` | Fixed | 4 | IEEE-754 binary32 LE; quiet NaN must be canonical `0x7fc0_0000` (`InvalidFloat` otherwise) |
| `f64` | Fixed | 8 | IEEE-754 binary64 LE; quiet NaN must be canonical `0x7ff8_0000_0000_0000` (`InvalidFloat` otherwise) |
| `Address` | Fixed | 32 | 32 raw bytes; every byte pattern is valid |
| `[T; N]` (`T: Fixed`, `N >= 1`) | Fixed | `N * T::SIZE` | `N` tightly packed elements in index order; `N == 0` fails at compile time. `Schema` requires `T::UNCONSTRAINED` (integers, `Address`, `[U; M]` or `#[derive(Fixed)]` structs where every field accepts all bit patterns) |
| `FixedOption<T>` (`T: Fixed`) | Fixed | `1 + T::SIZE` | `0x00` followed by `T::SIZE` zero bytes (`InvalidPadding` if any trailing byte is non-zero), or `0x01` followed by `T`; any tag `> 1` is `InvalidTag` |

### Variable strings and options

- `Str` (Variable, `MIN_SIZE = 0`) - raw UTF-8 bytes filling the entire parent-delimited region with no length prefix or NUL terminator. Invalid UTF-8 reports `InvalidUtf8` at the first invalid byte offset.
- `Option<T>` (Variable, `MIN_SIZE = 1`) - `0x00` alone (exact length 1; trailing bytes return `InvalidBoundary` at offset 1), or `0x01` followed by `T`'s exact encoding in bytes `1..`. Any tag `> 1` returns `InvalidTag` at offset 0.

### Field order and packed widths

Structs (`#[blubber::account]`, `#[blubber::record]`, `#[blubber::schema]`, `#[derive(Fixed)]`) must have between `1` and `65,535` fields (`u16::MAX`). A struct separates its fields into two groups while keeping declaration order within each group:

1. **Fixed prefix** (`F` bytes) - all `Kind::Fixed` fields packed tightly in declaration order with no alignment padding.
2. **Variable offset table and payload** (`V` variable fields):
   - If `V == 0` - the struct is `Kind::Fixed` with width `F > 0` and no offset table.
   - If `V == 1` - no offset-table words (`0` bytes). The sole variable field occupies `bytes[F..]`.
   - If `V >= 2` - `V - 1` cumulative `u32` LE end offsets sit at `bytes[F .. F + 4*(V - 1)]`, measured relative to `payload_start = F + 4*(V - 1)`. Variable field `i` (`0 <= i < V`) spans:
     - `start = if i == 0 { 0 } else { dir[i - 1] }`
     - `end = if i + 1 < V { dir[i] } else { bytes.len() - payload_start }`
     - The last field's end is omitted because it equals the remaining payload length.
     - Table entries must be ordered and in bounds: `0 <= dir[0] <= dir[1] <= ... <= dir[V - 2] <= bytes.len() - payload_start` (`InvalidBoundary` at the offending offset-table entry otherwise).

### Lists (`List<T>`)

Every `List<T>` begins with a `count: u32` LE word (`MIN_SIZE = 4`):

- **Fixed-element list** (`T::FIXED_SIZE = Some(W)`) - `count` elements packed tightly at `bytes[4 .. 4 + count * W]`. Exact length must equal `4 + count * W` (`Truncated` if shorter, `InvalidBoundary` if longer, `ArithmeticOverflow` if `4 + count * W > u32::MAX`).
- **Variable-element list** (`T::FIXED_SIZE = None`):
  - If `count == 0` - exact length 4 (trailing bytes return `InvalidBoundary` at offset 4).
  - If `count >= 1` - `count - 1` cumulative `u32` LE end offsets sit at `bytes[4 .. 4 + 4*(count - 1)]` relative to `payload_start = 4 + 4*(count - 1)`. The last element's end is omitted and equals `bytes.len() - payload_start`.

### Maps (`Map<K, V>`)

Every `Map<K, V>` begins with `count: u32` LE (`MIN_SIZE = 4`). Keys must be strictly increasing under `K`'s canonical wire order (`UnsortedKeys` when `key[i] < key[i - 1]`, `DuplicateKey` when `key[i] == key[i - 1]`). Key ordering for built-in `MapKey` types:

- `Unsigned` (`u8..u128`) - ascending numeric value (stored in big-endian key order).
- `Signed` (`i8..i128`) - ascending signed two's-complement value (big-endian with the sign bit flipped).
- `Bool` - `false (0) < true (1)` (with `InvalidBool` on bytes `> 1`).
- `Raw` (`Address`, `[u8; N]`) - ascending unsigned byte-by-byte order.

Map entry layout:

- **Fixed-value map** (`V::FIXED_SIZE = Some(W)`) - `count` interleaved `(key: K, value: V)` entries of stride `K::SIZE + W` at `bytes[4 .. 4 + count * (K::SIZE + W)]`.
- **Variable-value map** (`V::FIXED_SIZE = None`) - `count` directory entries of stride `K::SIZE + 4` at `bytes[4 .. payload_start]`, each storing `(key: K, end: u32 LE)` where `end` is cumulative relative to `payload_start = 4 + count * (K::SIZE + 4)`. Unlike `List` and structs, maps store the final entry's end explicitly, and that final `end` must equal `bytes.len() - payload_start` (`InvalidBoundary` otherwise). If `count == 0`, exact length must be `4`.

### Tagged enums (`#[repr(u8)]`)

All format 1 enums require `#[repr(u8)]`, at least one variant (`1..=256`) and explicit unique integer discriminants `0..=255`. Variants may be unit (`Idle = 0`), single-field tuple (`Single(u16) = 1`), multi-field tuple (`Pair(u16, Str, bool) = 2`) or named-field struct (`Transfer { amount: u64, memo: Str } = 3`). Multi-field tuple and named-field variants pack their payload using the struct rules above (fixed fields packed first in declaration order, then variable offset table and payload).

Three wire rules apply:

1. **Variable enum (`#[blubber::schema]` / `#[blubber::record]`, rule 1)** - `tag: u8` followed immediately by the active variant's exact payload (0 bytes for unit variants).
2. **Equal-width fixed enum (`#[derive(Fixed)]`, rule 2)** - every variant must have identical payload width `W` (`W >= 0`) with `1 + W <= 128`. Encoded width is `1 + W`.
3. **Zero-padded fixed enum (`#[derive(Fixed)] #[blubber(padded)]`, rule 3)** - variants must have unequal fixed payload widths (`min_w < max_w`, `1 + max_w <= 128`). Encoded width is `1 + max_w`. Active payloads occupy `bytes[1 .. 1 + active_w]`, and every inactive trailing byte `bytes[1 + active_w .. 1 + max_w]` must be `0x00` (`InvalidPadding` at the first non-zero byte offset otherwise).

### Schema depth budget (`MAX_DEPTH`)

`blubber_core::MAX_DEPTH` is `16`. The root schema node uses 1 depth unit; every nested struct, enum, list, map, option or fixed-option child uses 1 additional unit. Schemas deeper than 16 fail at compile time (for concrete derives) and at runtime (`InvalidSchema` or `DepthExceeded`).

## Schemas and generated types

### Account roots (`#[blubber::account]`)

`#[blubber::account]` accepts optional `namespace = "..."`, `semantic_epoch = N` and explicit `discriminator = [b0, ..., b7]` (`discriminator` overrides the hashed `DISCRIMINATOR` bytes while keeping `NAMESPACE`, `SEMANTIC_EPOCH` and `META` intact). For `struct Foo`, it generates:

- `FooInit<'a>` - borrowed initialisation input struct.
- `FooView<'a>` - `Copy` immutable view over `&'a [u8]` (`used_len()`, `validate()`, direct getters returning values with no `Result` for fixed fields where every byte pattern is valid, `Result` getters for constrained fixed and variable fields).
- `FooEdit<'a>` - mutable split-borrow session (`used_len()`, `spare_len()`, `validate()`, fixed getters/setters, variable field editors, `split_fixed_mut()`, `split_mut()`).
- `FooFixedMut<'a>` - disjoint `FixedCell<'a, T>` / `SchemaFixedCell<'a, S>` handle per fixed-prefix field (returned by `split_fixed_mut()` and `split_mut()`).
- `FooVarEdit<'a>` - disjoint variable-region editor paired with `FooFixedMut<'a>` by `split_mut()`.
- `FooRef<'a>` (low-level `View`-backed reader) and, with `alloc`, `FooOwned`.
- `Account` and `AccountSchema` trait impls and inherent items: `Foo::init`, `Foo::read`, `Foo::read_unchecked`, `Foo::edit`, `Foo::edit_unchecked`, `Foo::load_fixed_prefix`, `Foo::space`, `Foo::encoded_len_of`, `Foo::FIXED_PREFIX_LEN`, `Foo::DISCRIMINATOR`, `Foo::NAMESPACE`, `Foo::SEMANTIC_EPOCH`, `Foo::WIRE_DESCRIPTOR_BYTES`, `Foo::MIN_ACCOUNT_LEN`, and off-chain `Foo::META: AccountMeta`.

### Nested records (`#[blubber::record]`) and schemas (`#[blubber::schema]`)

- `#[blubber::record]` on a concrete struct generates `Schema`, `RootSchema`, `OwnedSchema` (under `alloc`), `VarMutSchema`, `<Name>Init<'a>`, `<Name>Ref<'a>`, `<Name>Edit<'a>` (including `replace()`, field editors, consuming `into_<field>(self)` / `into_<field>_mut(self)` descent and `split_fixed_mut()` returning `<Name>FixedMut<'_>`) and off-chain `const META: &'static SchemaMeta`. Generic `#[blubber::record]` structs delegate to `#[blubber::schema]`, omitting `RootSchema`, `<Name>Edit<'a>` and `<Name>FixedMut<'a>`, and implementing `VarMutSchema<VarMut<'a> = VarValueMut<'a, Self>>`. `<Name>Edit` omits `split_mut()` because a nested record's fixed prefix sits inside the parent's variable region where splices shift bytes.
- Both `#[blubber::record]` and `#[blubber::schema]` on a `#[repr(u8)] enum` emit the same output: `Schema`, `RootSchema`, `OwnedSchema` (under `alloc`), `VarMutSchema<VarMut<'a> = VarValueMut<'a, Self>>` (with `get`, `set`, `tag`, `into_variant_payload` and `into_variant_record`), `<Name>Init` (`<'a>` when any variant carries a payload), `<Name>Ref` (`<'a>` when any variant carries a payload), `<Name>Owned` (under `alloc`), off-chain `const META: &'static SchemaMeta`, and for each multi-field variant a `<Enum><Variant>Ref<'a>` whose accessors match declared field names (or `f0`, `f1`, ... for multi-field tuple variants, overridable per field via `#[blubber(accessor = "...")]`). Enums don't generate a separate `<Name>Edit`.
- `#[derive(Fixed)]` on a struct or `#[repr(u8)] enum` generates `Fixed`, `Schema`, `RootSchema`, `VarMutSchema` (`VarMut<'a> = VarValueMut<'a, Self>`), `OwnedSchema` (under `alloc`) and off-chain `const META: &'static SchemaMeta`.

### Off-chain schema export (`blubber::meta`)

Outside `target_os = "solana"`, every built-in and derived schema exposes `const META: &'static SchemaMeta`, and every `#[blubber::account]` exposes `const META: AccountMeta`. Under `alloc`, `blubber::meta::export_schema_json(&[Account::META, ...])` writes the resolved schema graph (including resolved type aliases, discriminators and fixed offsets) to Schema IR v1 JSON for `blubber-codegen`. Multi-field tuple enum variants export as `VariantPayloadMeta::Struct` with field names `"0"`, `"1"`, ..., which `blubber-codegen` emits as `b.tuple('Name', tag, s0, s1, ...)`.

## Layout-bound identity

When `discriminator` isn't overridden, `#[blubber::account]` computes its 8-byte `DISCRIMINATOR` at compile time from:

1. Namespace string (default `"account:<StructName>"`, or explicit `namespace = "..."`).
2. `semantic_epoch: u32` (default `0`, or explicit `semantic_epoch = N`).
3. Canonical format 1 `WireDescriptor` byte encoding (version `1u32` LE followed by the nested field descriptors).

The SHA-256 preimage is:

```text
b"blubber\0schema\0"
  || 1u32.to_le_bytes()
  || (namespace.len() as u32).to_le_bytes() || namespace.as_bytes()
  || semantic_epoch.to_le_bytes()
  || (descriptor.len() as u32).to_le_bytes() || descriptor
```

`DISCRIMINATOR` is the first 8 bytes of `SHA-256(preimage)`. If all 8 bytes are `0x00`, compilation fails and you must pick a different `semantic_epoch`.

Canonical `WireDescriptor` node tags:

| Tag | Node | Body |
| --- | --- | --- |
| `1` | `Unsigned(width)` | `width: u32 LE` (`1, 2, 4, 8, 16`) |
| `2` | `Signed(width)` | `width: u32 LE` (`1, 2, 4, 8, 16`) |
| `3` | `Bool` | (none) |
| `4` | `Raw(width)` | `width: u32 LE` (`width > 0`) |
| `5` | `Str` | (none) |
| `6` | `Option` / `FixedOption` | `rule: u8` (`1` = variable `Option`, `2` = `FixedOption`), `len_prefixed(child)` |
| `7` | `List` | `rule: u8` (`1`), `len_prefixed(element)` |
| `8` | `Map` | `rule: u8` (`1`), `len_prefixed(key_desc)`, `len_prefixed(value)` |
| `9` | `Struct` | `fixed_bytes: u32`, `fixed_count: u32`, `var_count: u32`, `field_count: u32`, then per field in declaration order: `(decl: u32, kind: u8 [0=fixed, 1=var], ordinal: u32, offset_or_zero: u32, len_prefixed(child))` |
| `10` | `Custom` | `codec_ns_len: u32`, `codec_ns`, `codec_epoch: u32`, `len_prefixed(wire)` |
| `11` | `Enum` / `PaddedEnum` | `rule: u8` (`1` = variable, `2` = equal fixed, `3` = padded fixed), `count: u32`, then per variant in strictly increasing tag order: `(tag: u8, has_payload: u8, [len_prefixed(child)])` |
| `13` | `F32` | (none) |
| `14` | `F64` | (none) |

Field names and Rust type names do **not** enter the canonical descriptor; changing a field type, order, fixed/variable kind, enum tag or `semantic_epoch` changes the discriminator automatically. Cross-language test vectors live in [`verification/identity-vectors.json`](verification/identity-vectors.json).

<a id="loads-and-writer-history"></a>
## Reading and validation

Blubber has two explicit open modes on both `&[u8]`/`&mut [u8]` (`Account`) and `blubber::pinocchio`:

1. **Checked default (`read`, `edit`, `pinocchio::read`, `pinocchio::edit`)** - checks the 12-byte header (discriminator, `used_len`, `MIN_ACCOUNT_LEN`) and runs full recursive format 1 validation (`blubber_core::validate`) over `bytes[12..used_len]` before returning a view or running your edit callback. No unvisited byte can violate format 1.
2. **Unchecked lazy (`read_unchecked`, `edit_unchecked`, `pinocchio::read_unchecked`, `pinocchio::edit_unchecked`)** - checks owner and liveness (in Pinocchio), discriminator, `used_len` and `MIN_ACCOUNT_LEN` in `O(1)` time without scanning unvisited variable collections or constrained leaves. Touched paths are still bounds-checked and domain-checked on access and never panic or trigger undefined behaviour, though malformed unvisited offset tables can overlap sibling spans until validated.

Use unchecked loads only when you know only Blubber has written to the account under this schema (or for read-only authority checks before calling `pinocchio::edit` with `Grow::Spare`). Calling `.validate()` on a view or edit handle runs full format 1 validation at any point.

<a id="typed-edits-and-atomicity"></a>
## Editing and failure atomicity

Mutable sessions split `&mut [u8]` once at open into three non-overlapping slices:

1. `envelope` - `&mut [u8; 12]` (`[disc: 8][used_len: 4]`)
2. `fixed` - `&mut [u8; FIXED]` (packed fixed-prefix fields)
3. `var` - `VarRegion<'a>` (variable bytes `[12 + FIXED ..]`, plus header `used_len` updates and a fixed-size `[AncestorRun; MAX_DEPTH]` scratch buffer)

### Fixed-prefix edits and disjoint borrows

- Direct fixed setters (`acct.set_counter(v)`, `rec.set_id(v)`) write straight into the fixed prefix without calling the byte splicer.
- `acct.split_fixed_mut()` splits the entire fixed prefix into a `<Name>FixedMut<'_>` struct of disjoint `FixedCell<'_, T>` and `SchemaFixedCell<'_, S>` cells so you can borrow and update several fixed fields at once.
- `acct.split_mut()` returns `(<Name>FixedMut<'_>, <Name>VarEdit<'_>)`, so you can hold mutable borrows to every fixed field alongside variable-region edits. `<Name>VarEdit` also has consuming `into_<field>(self)` / `into_<field>_mut(self)` descent so chained calls don't trip borrow-checker temporary lifetimes (`E0716`).
- `rec.split_fixed_mut()?` splits a nested `<Record>Edit`'s fixed prefix into disjoint cells, and `<Record>Edit` has consuming `into_<field>(self)` / `into_<field>_mut(self)` descent for every variable field.
- Fixed lists and maps (`SliceFixedListMut::get_disjoint_mut<const N>` and `SliceFixedMapMut::get_disjoint_mut<const N>` / `get_disjoint_by_index_mut<const N>`, opened via `.fixed_mut()?`) reject duplicate indices or keys before returning disjoint `FixedCell` handles (`DuplicateIndex` on duplicates, `IndexOutOfBounds` or `MissingKey` on missing entries).

### Variable-region edits and failure atomicity

Every variable-region mutation (`VarStrMut::set`/`append`/`push_str`/`truncate`/`clear`, `VarListMut::push`/`extend`/`insert`/`insert_slice`/`set`/`pop`/`remove`/`truncate`/`swap_remove`/`replace`/`clear`, `VarMapMut::insert`/`upsert`/`entry_or_insert`/`extend_sorted`/`remove`/`remove_sorted`/`remove_if`/`pop_last_n`/`replace`/`clear`, `VarOptionMut::set`/`set_none`/`set_some`/`some_mut`, `VarValueMut::set`, `<Record>Edit::replace`) validates all inputs, measures exact encoded sizes, resolves parent offset-table runs and checks spare capacity **before** changing a single byte.

- **Single-operation atomicity** - if any operation returns `Err`, zero bytes in `var` and `used_len` were changed. The handle never locks into an unusable error state; you can inspect the error and either return it with `?` (rolling back the Solana transaction) or continue cleanly.
- **Multi-operation transaction atomicity** - on Solana, returning `Err` from an instruction rolls back all prior account writes and lamport transfers atomically. On host byte slices without transaction rollback, earlier edits that succeeded remain in the slice if a later edit returns `Err`.

### Migrations (`session` and `pinocchio`)

- `session::write_migrated_slice::<A>(bytes, init)` measures and checks capacity before writing, encodes `A`, zeroes trailing spare bytes and writes `A::DISCRIMINATOR` **last**.
- `session::migrate_from_prefix::<A>(bytes, old_prefix_len, payload_len)` validates the legacy payload against `A`'s full format 1 schema **before** modifying any bytes (no writes on `Err`), shifts it in place to offset `12` via `blubber_core::move_bytes`, zeroes trailing spare bytes and writes `used_len` and `A::DISCRIMINATOR` last.

## Physical splice and publication

All variable-region resizes run through five Verus-verified functions in `blubber_core::splice`:

- `preflight_dir_runs` - checks parent offset-table runs and that offsets never decrease before any multi-step splice begins.
- `splice_reserve` / `splice_region` - single-region byte replacement with parent offset-table patching (`DirRun`) and optional element-count patching (`CountPatch`).
- `splice_indexed_reserve` / `splice_indexed` - simultaneous directory-slot and payload-region splice for variable-element lists and maps (insert, remove, remove-range, replace).

Exact splice contract (proved in Verus under `--no-cheating`):

1. **Unconditional preflight** - checks `used_len <= var.len()`, `new_used_len <= var.len()` (`Capacity`), `u32` bounds (`ArithmeticOverflow`), non-overlapping offset-table and count-patch ranges, valid span ordering and non-decreasing values for every patched offset word before writing any byte. On `Err`, `used_len` and every byte of `var` stay byte-for-byte unchanged, and the splice never panics or unwinds.
2. **Directional byte movement** - shifts the suffix `[span.end .. old_var_used]` to `span.start + replacement_len` using `blubber_core::move_bytes` (safe bounded chunk copy in the non-overlapping direction).
3. **Offset-table and count patching** - updates affected parent offset words by `delta = replacement_len - old_span_len` and updates the collection count if present.
4. **Header update** - writes the new `used_len` (`fixed_base + new_var_used`) in little-endian to `envelope[8..12]`.
5. **Tail bytes on shrink** - shrinking shifts active suffix bytes down, writes `new_used_len`, and leaves the newly freed bytes `[new_var_used .. old_var_used)` **unzeroed** (they sit past `used_len` and format 1 readers ignore them). Bytes past `max(old_var_used, new_var_used)` stay untouched.

<a id="strict-raw-gateways"></a>
## Low-level byte functions (`blubber-core`)

`blubber-core` exposes raw byte functions for custom integrations and independent verifiers:

- `Layout` is the single layout descriptor type. Concrete compiled schemas check and wrap a static array of descriptor integers at compile time into `Layout::Flat` (built only through `Layout::from_words` or `blubber_core::certify`, with `'static` word storage checked against every structural rule). `Layout::check_words` validates non-`'static` tables without allocating. Primitive leaves (`u8..u128`, `i8..i128`, `bool`, `f32`, `f64`, `Address`, `[T; N]`) and `Str` use inline zero-pointer `Layout::Leaf` and `Layout::Str`.
- `check_layout(&layout, max_depth)` validates descriptor metadata up to `MAX_DEPTH` without touching payload bytes.
- `validate(bytes, &layout, max_depth)` certifies full recursive format 1 structural and value validity.
- `partition_struct`, `partition_list`, `partition_map`, `partition_option`, `partition_enum`, `fixed_region`, `validate_fixed`, `validate_utf8`, `find_map_key`, `move_bytes` and `splice::*` check their preconditions and never panic on arbitrary untrusted byte slices.

### Handwritten codec obligations

Any handwritten `Schema`, `Fixed` or `MapKey` implementation outside `blubber`'s built-ins and derives must:

1. Supply an explicit `WireDescriptor::Custom` (with non-empty `namespace`) before participating in automatic account identity derivation.
2. Implement pure, deterministic `measure` and exact-length `encode` (matching `FIXED_SIZE` for `Kind::Fixed`).
3. Reject all invalid byte patterns in `read` and `decode`, and adjust error byte offsets once via `Error::rebase` so they count from byte `0` of the account.
4. Leave the internal audit defaults untouched unless you have audited the full codec contract: `Schema::{__ENCODER_AUDITED, __MEASURE_REUSABLE, __PROJECT_FIELDS}` (`false`), `Schema::__READ_REGION_NEEDS_LAYOUT` (`true`), `Fixed::__ENCODER_AUDITED` (`false`), and `MapKey::{__KEY_ENCODER_AUDITED, __ORDER_REUSABLE}` (`false`).

## Errors and offsets

Every Blubber failure is `Error::Fault { kind: ErrorKind, offset: u32 }` (with `offset == Error::NO_OFFSET == u32::MAX` when no byte location applies) or `Error::Program { code: u64 }` (preserving native Solana SDK `ProgramError` codes losslessly).

On Solana (`pinocchio`), five runtime errors that have no byte offset (`offset == Error::NO_OFFSET`) map to native `ProgramError` variants: `WrongOwner` -> `InvalidAccountOwner`, `BorrowConflict` -> `AccountBorrowFailed`, `GrowthLimit` -> `InvalidRealloc`, `RentShortfall` -> `AccountNotRentExempt`, and `AlreadyInitialized` -> `AccountAlreadyInitialized`. All other `Error::Fault { kind, .. }` values (and any located fault with `offset != Error::NO_OFFSET`) map to `ProgramError::Custom(0xB100 + kind as u32)`. Byte offsets count from byte `0` of the account slice (so payload faults start at offset `12`) and are adjusted **at most once** per nesting boundary.

| `ErrorKind` | Discriminant | Custom code | Meaning |
| --- | --- | --- | --- |
| `Truncated` | 1 | `0xB101` | Required header, offset table or fixed value extends past supplied bytes |
| `Discriminator` | 2 | `0xB102` | `bytes[0..8]` doesn't match expected account discriminator |
| `UsedLength` | 3 | `0xB103` | `used_len < MIN_ACCOUNT_LEN`, `used_len > bytes.len()`, or mismatched exact fixed length |
| `ArithmeticOverflow` | 4 | `0xB104` | Size, stride product, delta or adjusted offset overflows `u32` (or hits `u32::MAX` sentinel) |
| `InvalidBoundary` | 5 | `0xB105` | Trailing bytes in an exact region, out-of-order offset-table entry, or end past payload |
| `InvalidBool` | 6 | `0xB106` | Boolean byte is `> 1` |
| `InvalidUtf8` | 7 | `0xB107` | Invalid UTF-8 byte sequence in `Str` (offset is first invalid byte) |
| `InvalidTag` | 8 | `0xB108` | Unknown enum tag or option tag `> 1` |
| `UnsortedKeys` | 9 | `0xB109` | Map keys descend in canonical wire order |
| `DuplicateKey` | 10 | `0xB10A` | Adjacent map keys are equal |
| `IndexOutOfBounds` | 11 | `0xB10B` | Requested list index or field ordinal is out of range |
| `MissingKey` | 12 | `0xB10C` | Requested map key is absent |
| `MissingValue` | 13 | `0xB10D` | Requested optional value or variant payload is absent |
| `Utf8Boundary` | 14 | `0xB10E` | String truncation or edit splits a UTF-8 code point |
| `Capacity` | 15 | `0xB10F` | Backing buffer lacks spare capacity (or target exceeds 10 MiB `MAX_STORAGE`) |
| `Allocation` | 16 | `0xB110` | Fallible owned allocation (`try_reserve`) failed under `alloc` |
| `DepthExceeded` | 17 | `0xB111` | Active nesting depth exceeds budget (`MAX_DEPTH = 16`) |
| `WrongOwner` | 18 | `0xB112` | Solana account owner doesn't match expected `program_id` |
| `NotWritable` | 19 | `0xB113` | Account required for mutation is read-only |
| `BorrowConflict` | 20 | `0xB114` | Runtime account data or lamport borrow conflicts |
| `GrowthLimit` | 21 | `0xB115` | Requested growth exceeds Solana's 10 KiB per-instruction `MAX_PERMITTED_DATA_INCREASE` (or fixed-account growth) |
| `RentShortfall` | 22 | `0xB116` | State or payer lacks lamports for rent exemption (or recipient below rent exemption on trim/close) |
| `Unauthorized` | 23 | `0xB117` | Application authority check failed or state account is executable |
| `InvalidPayer` | 24 | `0xB118` | Payer or System Program failed preflight checks (signer/writable/owner/empty-data/executable) |
| `DuplicateAccount` | 25 | `0xB119` | Distinct accounts required (such as state and payer or recipient) share an address |
| `AlreadyInitialized` | 26 | `0xB11A` | `init` called on bytes with non-zero `bytes[..8]`, or `pinocchio::create` called on an account not owned by the System Program or with non-empty data (prefunded lamports on an empty System-owned account are allowed) |
| `Closed` | 27 | `0xB11B` | Account has `0` lamports (closed) |
| *(retired)* | 28, 29 | - | Retired codes (`Poisoned` and `InvalidPlan` from `0.4.x`); never emitted in `v0.5.0` |
| `InvalidSchema` | 30 | `0xB11E` | Malformed descriptor, zero width, zero discriminator or wrong schema kind |
| `WrongVariant` | 31 | `0xB11F` | Operation expected a different active enum variant |
| `InvalidFloat` | 32 | `0xB120` | Non-canonical NaN bit pattern in `f32` or `f64` |
| `InvalidPadding` | 33 | `0xB121` | Non-zero byte in inactive padding of `FixedOption` or `#[blubber(padded)]` enum |
| `DuplicateIndex` | 34 | `0xB122` | Duplicate index or key passed to `get_disjoint_mut<const N>` or `get_disjoint_by_index_mut<const N>` |

<a id="runtime-headroom-and-settlement"></a>
## Runtime resizing and rent

`blubber::pinocchio` exposes explicit, closure-scoped account lifecycle operations with no `Drop` side effects:

- **`pinocchio::create::<A>(state, owner, payer, reserve, pda_seeds, init)`** - measures `init` once, computes `space = 12 + payload_len + reserve`, creates or allocates/assigns `state` (supporting `Payer::Prepaid`, `Payer::Signer`, `Payer::Pda` and optional PDA `state` seeds) and writes the format 1 account straight into the freshly zeroed data.
- **`pinocchio::read` / `read_with` / `read_unchecked` / `read_unchecked_with`** - verifies `state.owned_by(owner)`, `!state.executable()`, `state.lamports() > 0` and `state.data_len() <= MAX_STORAGE` (10 MiB) before borrowing and opening `A::View`.
- **`pinocchio::edit` / `edit_with` / `edit_unchecked` / `edit_unchecked_with`** - verifies owner, writability, liveness, exclusive borrow and account header (plus full payload scan in checked mode) **before** any rent check, transfer CPI or `AccountView::resize`:
  - `Grow::None` - never calls `Rent::get()` or `resize`. Edits must fit in existing spare bytes.
  - `Grow::Spare { bytes, payer }` - if current spare bytes already cover `bytes`, skips `Rent::get()` and `resize`. Otherwise verifies `target_len <= MAX_STORAGE` and `target_len - current_len <= MAX_PERMITTED_DATA_INCREASE` (10,240 B), checks payer and rent deficit, calls `state.resize(target_len)` before invoking the lamport transfer (rolling back the resize if the transfer fails) and then opens the edit session.
- **`pinocchio::migrate_prefix::<A>` and `pinocchio::migrate::<A, T>`** - check writability, owner, liveness, legacy bytes and format 1 validity (or `A::measure`) before any rent transfer or resize; grow and fund via the same `Payer` policy (`Prepaid`, `Signer`, `Pda`); never shrink implicitly; write `A::DISCRIMINATOR` last.
- **`pinocchio::trim::<A>(state, owner, refund_to)`** - shrinks `state` to `used_len` and, when `refund_to` is `Some`, refunds surplus lamports above rent exemption after checking recipient rent exemption and that `state` and `refund_to` aren't the same account (`DuplicateAccount`).
- **`pinocchio::close::<A>(state, owner, recipient)`** - checks owner, writability, discriminator, recipient rent exemption and that `state` and `recipient` aren't the same account before draining all lamports to `recipient` and calling `state.close()`.

### Pinocchio 0.12 `RuntimeAccount.padding` ABI

`blubber::pinocchio` targets Pinocchio 0.12 (`solana-account-view` 3.0), which stores `original_data_len: u32` (little-endian) in `RuntimeAccount.padding` to enforce Solana's 10 KiB per-instruction growth cap inside `AccountView::resize`. Older `pinocchio` 0.9.x, Star Frame and Quasar entrypoints leave `padding` zeroed or store a signed `resize_delta: i32` in those same 4 bytes. Mixing those crates with `blubber::pinocchio` on the same account causes false `InvalidRealloc` errors above 10 KiB and, after a prior shrink, breaks Pinocchio's 10 KiB bounds check. Programs using `blubber::pinocchio` must enter through Pinocchio 0.12's entrypoint (or an ABI-identical entrypoint that writes `original_data_len: u32` LE into `padding`) and never mix incompatible SDK entrypoints on the same account within an instruction.
