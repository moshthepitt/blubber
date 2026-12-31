# Changelog

## 0.8.1

Adds typed instruction payloads across Rust, SBF, Mollusk tests, TypeScript `@solana/kit`, and Codama with no new macros, no code or proof changes in `blubber-core` (all `699` core Verus proofs unchanged), and full backward compatibility with wire format v2 and schema JSON v3.

### Rust (`blubber`, `blubber-derive`)

- **Standalone `Schema` slice codecs & `guard::decode_ix`**: Added `Schema::{decode_slice, encode_slice, encode_vec}` (validating and decoding in one pass for `Fixed`, `Str`, `Option<T>`, and `#[blubber::record]` variable enums) and `blubber::guard::decode_ix::<T>(data)`, which maps bad instruction bytes to `ProgramError::InvalidInstructionData`. `encode_slice` checks buffer length before writing so a short buffer stays untouched.
- **Byte-list slices & collection `Debug`**: Added `ListRef<'a, u8>::as_slice(&self) -> Result<&'a [u8]>` and `ListMut<'a, u8>::as_slice(&self) -> Result<&[u8]>` for raw byte payloads without copying, plus `core::fmt::Debug` on `ListRef`, `MapRef`, and `SetRef`.
- **Standalone type export & safer JSON export**: Added `blubber::export_schema_json_with_types(accounts, types)` so you can export standalone instruction enums, records, and newtypes alongside accounts (or without any accounts). Schema export now returns errors instead of panicking on cyclic or invalid descriptors, catches TypeScript name collisions across nested types, and emits struct-variant fields directly (rejecting fields named `"__kind"` at compile time and during export).
- **Verus `#[cfg(...)]` UI coverage on `#[blubber::record]` enums**: Added UI test coverage confirming `#[cfg(not(verus_only))]` compiles cleanly on `#[blubber::record]` instruction enums.

### Codegen & TypeScript (`blubber-codegen`, `blubber-client`)

- **Flat enum variants & Codama type adapters**: `blubber-codegen` now emits flat `b.variant(...)` for struct variants and multi-field `b.tuple(...)` for tuple variants (still reading `0.8.0` schema JSON unchanged), skips unused `kitAccount` imports on types-only schemas (while typing `PROGRAM_ADDRESS as AddressLike` when `--kit --program-id` is set), and exports Codama `get<Type>Codec` / `Decoder` / `Encoder` and `<Type>Args` for every exported standalone type.
- **Standalone schema methods & `kitInstruction`**: Every `blubber-client` schema now exposes `.encode`, `.decode`, `.tryDecode`, and `.codec` (compatible with `@solana/codecs` and Codama, with exact-length `decode`, offset-advancing `read` on fixed types, and bounds-checked `write` that leaves the target buffer untouched on error). Added opt-in `kitInstruction(schema, programAddress)` (`build`, `decode`, `tryDecode`) in `blubber-client/kit`, checking the program address before decoding. Bundles stay within budget (`dist/index.js` under `10 KiB` / `<= 10,240 B` gz; `dist/kit.js` under `2 KiB` / `<= 2,048 B` gz; `36/36` TS tests).

## 0.8.0

Cut the public API nearly in half (~72 items, `-47%` vs `0.7.0`) around one persistent authenticated `Handle<'a, A>`, one separate `verify` call, domain-agnostic guards, stale-byte-proof migrations, surplus-safe rent refunds, full `chunked_list` preservation proofs, and opt-in `#[blubber::account(verus)]` so downstream Solana programs verify their own transitions straight on `&mut [u8]` bytes with zero mirror structs. Wire Format v2 (`WIRE_VERSION = 2`) and `SCHEMA_IR_VERSION = 3` remain 100% byte-for-byte compatible with `0.7.0`.

### Breaking changes

- **Persistent `Handle<'a, A>` (`40 B`) with mandatory authorization (deleted `.skip_auth()`, `AccountOp`, `ReadonlyOp`, `StateAuth`, `Grow`, `RefundPolicy`, `edit_pair`)**: Replaced the multi-type Pinocchio builder with 5 free functions (`create`, `open`, `read`, `verify`, `cpi_locked`) and one persistent `Handle<'a, A>` opened once via `pinocchio::open::<A>(state, program_id, |view| { ... })`. Mutations split into two clean pairs: `edit` / `edit_grow` (plus `edit_bytes` / `edit_grow_bytes` for Verus `&mut [u8]` functions) and `reserve` / `trim(Option<&mut AccountView>) -> Result<u64, ProgramError>`. Multi-account edits nest cleanly (`first_handle.edit(|mut first| second_handle.edit(|mut second| ...))`); `cpi_locked` accepts 1 to 4 `&mut Handle`s (same or different account types), checks all handles are distinct, and re-checks every header in `O(1)` before clearing any lock.
- **One separate `verify` call (deleted `*_verified` twins)**: Removed `open_verified`, `edit_verified`, `.read_verified`, and `.edit_verified`. Compose `A::verify(&bytes)?; A::open(&bytes)?`, `pinocchio::verify::<A>(view, program_id)?`, or `handle.verify()?` when scanning untrusted bytes.
- **Domain-agnostic `blubber::guard` (deleted SPL Token parsing)**: Removed `check_spl_token_account` and `parse_spl_token_account_bytes` from core so Blubber stays strictly token- and DeFi-agnostic (use Anza's `pinocchio-token` and `pinocchio-token-2022` directly). Consolidated guards to 7 primitives (`require_signer`, `require_writable`, `require_authority`, `require_distinct(&[&Address])`, `require_program`, `require_pda`, `require_canonical_pda`) plus generic `IxCursor::take::<T: Fixed>()`.
- **Stale-byte-proof migrations (`blubber::transform`)**: Deleted `transform_in_place` and `write_migrated_slice` in favour of `migrate::<Old, New>` (and `Handle::migrate::<New>`) and `migrate_legacy::<New>`, enforcing compile-time `wire_var_tail_eq`, exhaustive `Account::Prefix` construction, zero-filled prefix and trailing spare bytes, full `New::validate`, `edit_gen++`, and discriminator-last publication.
- **Deleted `AccountEdit::drop` and unsealed raw constructors**: Removed `UsedLen::Owned`, `RawAccountRef`, `impl Drop for AccountEdit`, and public `AccountEdit::open_mut` behind an inline sealed `#[doc(hidden)] pub mod __private`.

### Security, Verus & core engine

- **Opt-in stateless Verus proofs (`#[blubber::account(verus)]`, `#[blubber::record(fixed, verus)]`, `#[blubber::newtype(verus)]`)**: Emits Verus-verified stateless `&[u8]` / `&mut [u8]` accessors, collection mutators (`List`, `Map`, `Set`, `Str`, 1-level chunked `List`), `open_edit_with_disc`, `commit_edit`, and mathematical specs directly on user account types with zero mirror structs. Added `WireAddress` and `FixedOption` in `blubber_core::codec` (Tag 4 wire parity with `Address`) and `#[blubber(var[, min_size = N])]` for aliased variable fields.
- **6 new Verus-verified core modules + full `chunked_list` preservation (`827` verified items total)**: Added verified `codec`, `transform`, `rent_math`, `struct_dir` (replacing quadratic `rotate_suffix` with `sol_memmove` parking), `strided` (canonical wire-key fixed collections replacing custom-`Ord` desync), expanded `envelope`, and closed `chunked_list` with 2-layer opaque chunk framing (`lemma_chunk_frame`). Verus verifies **699 items** in `blubber-core` + **128 items** in `tests/verus-consumer` (**827 total**, `--no-cheating --rlimit 60`, `0` errors).
- **Surplus-safe `trim` and elastic `edit_grow`**: Verus-verified `rent_math` enforces a `u64` `funded_lamports` refund cap so `trim(Some(recipient))` can never siphon unsolicited SOL donations or CPI deposits, while monotonic `(data_len, edit_gen)` latching stops reentrant double refunds. `Handle::edit_grow` preserves pre-reserved spare capacity (`orig_len.max(new_used)`) and bounds per-instruction growth cleanly up to `+10 KiB` / `10 MiB`.
- **Leaner verification stack**: Pruned 63 redundant Kani harnesses superseded by unbounded Verus proofs (`100 -> 37`, `0` failures), unified `fuzz/src/lib.rs` onto `tests/fuzz-replay` (`-1,100 LOC`), and added `MapRef::binary_search`, `MapMut::at_mut_by_index`, and `entry_bytes` helpers.
- **TypeScript client & codegen (`blubber-client` & `blubber-codegen` 0.8.0)**: `kitRegistry.fetchProgram` filters closed tombstones by default (`includeClosed?: false`), `blubber-client/json` emits maps in canonical wire order, `blubber-codegen` sanitizes `newtype(wire_name)` TS identifiers, fixed `schema.ts` codec offset and `core.ts` double leaf decode, and tightened `dist/index.js` to **`10,090 B` gzipped** (`<= 10,240 B` cap, `35/35` TS tests incl. 3 live LiteSVM E2E).

## 0.7.0

Unified `blubber`, `blubber-core`, `blubber-derive`, `blubber-client` and `blubber-codegen` around three auto-specialising collections (`List`, `Map`, `Set`), two open modes (`open`, `open_verified`), lazy-by-default TypeScript views, and a `vstd`-verified `copy_within` byte mover (`blubber` pins `blubber-core` and `blubber-derive` at `=0.7.0`). All published Rust crates keep `#![forbid(unsafe_code)]`, `no_std`, zero hidden heap allocation and Rust 1.89.0 MSRV.

### Breaking changes

- **Unified `List<T>`, `Map<K, V>`, and `Set<K>` (deleted `PagedMap` / `PagedSet`)**: Replaced the six `0.6.0` collection types (`FlatList`, `ChunkedList`, `FlatMap`, `PagedMap`, `FlatSet`, `PagedSet`) with three auto-specialising types. Fixed-element `List<T>`, fixed-key/fixed-value `Map<K, V>`, and fixed-key `Set<K>` pack flat; variable `List<Var>`, `Map<K, V>` with a variable key or value, and `Set<Str>` share one `B = 32` chunked layout (`u16` inner ends up to `32,767 B`, bit-15 `u32` fallback above) with three zero-overhead chunked map entry framings (`(Fixed, Var)`, `(Var, Fixed)`, and `(Var, Var)` with a `1 B`/`5 B` key-length prefix). Deleted `blubber_core::paged_map` (-7,334 LOC), `page_size` parameters, and `ErrorKind::PageCapacity`.
- **Updated `WireDescriptor` tags (`1..=15`) and `SCHEMA_IR_VERSION = 3`**: `WIRE_VERSION = 2` and the 16-byte account header stay unchanged, while `WireDescriptor` unifies Tag `7` (`List`), Tag `8` (`Map`), and adds Tag `15` (`Set`), updating derived SHA-256 account discriminators. `blubber::export_schema_json` emits `SCHEMA_IR_VERSION = 3` (`"list"`, `"map"`, `"set"`).
- **Two open modes**: Removed `open_path_checked` and `.read_path_checked`. Rust accounts expose lazy open (`open`, `edit`, `.read`, `.edit`) and full verified open (`open_verified`, `edit_verified`, `.read_verified`, `.edit_verified`).
- **Lazy-by-default TypeScript views**: `blubber-client` makes lazy views the default (`view`, `viewAccount`, `viewValue`) alongside full-scan `viewVerified`, `viewAccountVerified`, and `viewValueVerified` (replacing `viewAccountUnchecked`).
- **Pinocchio `ProgramError` closures**: `pinocchio::account` closures (`.read`, `.read_verified`, `.authorize`, `.edit`, `.edit_verified`, `.edit_and_trim`, `.edit_verified_and_trim`, `.cpi_locked`) and `pinocchio::edit_pair` now return `Result<R, ProgramError>` directly, removing manual `-> ProgramResult` closure annotations and error adapters.
- **Uniform `&key` and by-value `OptionMut::set`**: `Map` and `Set` lookups, edits, and removals take `&key` uniformly across fixed and `Str` keys; `OptionMut::set` takes `Option<T::Init<'_>>` by value.
- **Compacted `ErrorKind` (`0xB101..=0xB121`)**: Compacted `ErrorKind` to 33 contiguous variants `1..=33` (`0xB101..=0xB121`), removing retired gaps (`28`, `29`) and unused `MissingValue`, `Allocation`, and `PageCapacity`.

### Performance, proofs and verification

- **`vstd`-verified `copy_within` mover and core proofs**: `blubber_core::move_bytes` now delegates directly to `vstd`-verified `slice::copy_within` after exact precondition checks (`0` `unsafe`, `0` external `copy_within`). Verus verifies **429 items** under `--no-cheating --rlimit 60` (`0` errors, `0` skipped, after pruning unused helpers alongside `paged_map.rs`), adding `DirRun::is_u16`, `patch_dir_runs`, `reserve_insert_item_at`, `widen_chunk_in_place`, `narrow_chunk_in_place`, `preflight_widen_chunk`, and `preflight_narrow_chunk`. Kani verifies **100 harnesses** (`0` failures) covering live zero-copy primitives; 6-shard Miri runs under both Stacked and Tree Borrows; [`mutants-exemptions.toml`](mutants-exemptions.toml) holds `1` entry (hard cap `25`).
- **SBF v3 CU, stack frames and `.text` budgets**: Across the 22 headline SBF v3 scenarios in [`benchmarks/CU.md`](benchmarks/CU.md), `scalar` runs in `103` CU, `string_same8` `211` CU, `string_grow32` `468` CU, `list1000_fixed_mut_set` `182` CU, `map1000_fixed_mut_get_set` `308` CU, and `tour` `70,050` CU. In [`benchmarks/COMPARE.md`](benchmarks/COMPARE.md) at `n = 1,000` (lazy open, identical `wrapping_add` accumulators across all 12 libraries), Blubber leads all tested peers on all 5 variable-string read and growth ops (`List<Str> read_all` `143,502` CU, `grow_one` `3,577` CU, `grow_all` `114,691` CU, `grow_all_old` `403,626` CU, and `Map<Address, Str> grow_all_old` `649,054` CU, 26% less CU than Zeropod and 50% less than Star Frame), matches raw `Bytemuck` / `Zeropod` within 0.6% to 1.0% on fixed scans (`6,351` / `6,348` CU with 0 `unsafe`), and cuts `Map<Address, u64> insert_middle` to `1,159` CU, `remove` to `863` CU, and `Map<Address, Str> insert_middle` to `8,401` CU. Headline SBF stack frames stay `<= 1,792 B` (thin-LTO `blubber-quickstart` `896 B`, gate `<= 3,840 B` on both v3 and v0), with `.text` ceilings tightened in [`benchmarks/budgets.toml`](benchmarks/budgets.toml) (`blubber-quickstart` `<= 50,720 B`, `borrow-resize` `<= 178,610 B`, `stack-matrix-16-wide` `<= 408,165 B`, `blubber-demo` `<= 417,245 B`).
- **TypeScript client (`blubber-client` 0.7.0)**: `35/35` tests passing (Rust-to-TS parity, 250-case fuzz roundtrips, Codama checks, and 3 live LiteSVM E2E tests), `dist/index.js` at `10,197 B` gzipped (`~9.9 KiB`), `publint --strict` and `attw` clean.

## 0.6.0

Redesigned `blubber`, `blubber-core`, `blubber-derive`, `blubber-client` and `blubber-codegen` for `0.6.0` (`blubber` pins `blubber-core` and `blubber-derive` at `=0.6.0`). All published Rust crates keep `#![forbid(unsafe_code)]`, `no_std`, zero hidden heap allocation and Rust 1.89.0 MSRV.

### Account header and layout-bound identity

- **Unified 16-byte account header** - Every account (both variable and all-fixed) starts with `[discriminator: 8][used_len: u32 LE][ver: u8 (= 2)][flags: u8][edit_gen: u16 LE]`. Adds permanent `[0xFF; 8]` + `FLAG_CLOSED` tombstones to block same-transaction account revival, a 2-CU `FLAG_CPI_LOCK` reentrancy guard, wire version checks (`ErrorKind::UnsupportedVersion`), reserved-flags checks (`ErrorKind::InvalidFlags`), and a wrapping `edit_gen` counter bumped on every `edit` commit.
- **Layout-bound SHA-256 account identity** - Adds dedicated `Address` (replacing `Raw(N)`), recursive `Array` (`[T; N]` works as a full `Schema` for any `T: Fixed`, including `[bool; N]` and `[f32; N]`), and domain-separated `Newtype`. Hashes struct field and enum variant `wire_name`s by default (overridable via `#[blubber(wire_name = "...")]`) to catch accidental field swaps.

### New collections (`ChunkedList`, `PagedMap`, `FlatSet`, `PagedSet`)

- **`ChunkedList<T, const B: usize = 32>`** - Blocked variable-element list using compact 2-byte `u16` inner offsets (widening automatically via bit 15 to 4-byte `u32` offsets for chunks past 32,767 B) and per-chunk UTF-8 batching (`validate_str_batched`), reducing rent on large string lists by ~14%.
- **`PagedMap<K, V, const P: usize = 2048>` (`Map<K, V>`) and `PagedSet<K, const P: usize = 2048>` (`Set<K>`)** - Supports both fixed keys and variable `Str` keys. Uses a zero-padding inline root while `<= P` bytes and promotes automatically to a level-stratified height 1 to 4 B+tree of `P`-byte pages (`kind = 1` internal, `kind = 3` leaf) with local in-page mutation, zero-heap compaction, and `O(log n)` checked lookups. Entries exceeding `P - 18` bytes return `ErrorKind::PageCapacity`.
- **`FlatList<T>` (`List<T>`), `FlatMap<K, V>` and `FlatSet<K>`** - Compact zero-overhead flat collections for fixed-width items and small maps/sets, with `get_disjoint_mut`, `extend_sorted` and `remove_sorted` on fixed flat collections.

### Simpler Rust API and Pinocchio 0.12 adapter

- **Minimal macros and sealed traits** - Consolidated 4 macros into `#[blubber::account]`, `#[blubber::record]` (with `(fixed)` and `(fixed, padded)`), and `#[blubber::newtype]`. `#[blubber::account]` and `#[blubber::record]` emit 4 types (`Foo`, `FooInit`, `FooRef`, `FooMut`); fixed records and newtypes emit 1 type. Sealed `Fixed`, `PodFixed`, `Key` (`MapKey`), `FixedKey`, `Schema` and `Account` remove all legacy `__*_AUDITED` flags and runtime layout tables.
- **Simpler handles and typed enum editing** - Terminal mutations take `&mut self`; nested descent consumes `self` while every handle offers `.rb()` to reborrow the parent; variable enums generate `as_<variant>_mut()` for in-place variant field edits; `blubber::transform::{transform_in_place, migrate_from_prefix, write_migrated_slice}` provide zero-heap in-place migrations; collections expose typed headroom helpers (`push_bytes`, `insert_bytes`, `promote_bytes`, `delta_bytes`).
- **Three explicit open modes** - Lazy open default (`open` / `edit`), `O(log n)` checked map/set lookups (`open_path_checked` / `.read_path_checked`), and `O(n)` checked open (`open_verified` / `edit_verified`).
- **Pinocchio 0.12 adapter, built-in `guard` and `entrypoint!`** - `pinocchio::create` (with out-of-line `StateAuth::CanonicalPda` bump derivation), chained `pinocchio::account().authorize().grow().edit()` enforcing authorise-before-grow at compile time, `.cpi_locked(...)` reentrancy guard, `.trim(RefundPolicy::{Keep, Always, IfRentExempt})`, tombstone `.close(recipient)`, `pinocchio::edit_pair`, `blubber::guard` (`require_*`, `check_spl_token_account`, `IxCursor`), and `blubber::entrypoint!`.

### Formal verification, codegen and TypeScript client

- **End-to-end Verus proofs and 102 Kani harnesses** - Deleted the runtime `Layout`/`FlatTable` interpreter from `blubber-core`. Verus verifies **669 items** under `--no-cheating --rlimit 60` (0 errors), wiring `crates/blubber-core/src/proofs/preservation.rs` directly into `splice_region` and `splice_indexed` to prove unbounded schema-validity preservation across edits, alongside **102 Kani harnesses**, 6-shard Miri (Stacked and Tree Borrows) and static repository checks in `scripts/verify.py`.
- **Simpler `blubber-codegen` and `blubber-client`** - `blubber::export_schema_json(&[Account::EXPORT, ...])` exports pre-resolved schema JSON straight from `rustc`. `blubber-client` bundles decoding, encoding, checked-by-default views (`viewAccount` / `viewAccountUnchecked`) and SHA-256 identity into one portable ESM entrypoint (`dist/index.js` `< 12 KiB` gzipped; `blubber-client/kit` and `blubber-client/json` each `< 2 KiB` gzipped).

## 0.5.0

Released 2026-12-18.

`blubber`, `blubber-core`, `blubber-derive`, `blubber-client` and `blubber-codegen` move to `0.5.0`, with `blubber` pinning `blubber-core` and `blubber-derive` at `=0.5.0`. Wire [format 1](SPEC.md#wire-formats) (`[disc:8][used_len:4][payload]`) and schema discriminators stay byte-for-byte compatible, and all Blubber Rust crates keep `#![forbid(unsafe_code)]`.

### Direct `&mut [u8]` sessions and unified Verus byte splicer

- **Unified `blubber_core::splice` and `Layout::Flat`** - Replaced 13 legacy edit pipelines with five Verus-verified `splice` functions over non-overlapping `envelope`, `fixed` and `var` byte slices, backed by a bounded directional mover and 0 `copy_within` calls outside `crates/blubber-core/`. Consolidated `blubber-core` encoding into `encode/{primitives,product,list,map}` and merged `CheckedLayout` into `Layout::Flat`. Verus checks `blubber-core` under `--no-cheating` (proving panic-free no-write-on-error splices, untouched-byte bounds, and exact format 1 `validate` equivalence), alongside Kani harnesses and `blubber-model` differential tests; see [`ASSURANCE.md`](ASSURANCE.md).
- **Direct `&mut [u8]` accounts with no wrapper traits or locked error state** - Removed `ReadStorage`, `WriteStorage`, `SliceStore`, `VecStore`, `Headroom`, `EditOptions`, `CommitInfo`, `verify-on-load`, `max-depth-16` and the old poisoned-session state machine. Accounts operate directly on `&mut [u8]` (working in Pinocchio, Anchor `try_borrow_mut_data()` and host slices) with fixed schema depth `MAX_DEPTH = 16` and no mutation or resize in `Drop`.
- **Explicit checked and unchecked loads** - `T::read`, `T::edit` and `blubber::pinocchio::{read, edit}` run full format 1 validation up front; `read_unchecked` and `edit_unchecked` check only the 12-byte header. Fixed-prefix getters on types where every byte pattern is valid are infallible; constrained fixed and variable getters return `Result`.
- **New primitives, split borrows and multi-field tuple enums** - Added generic `[T; N]: Fixed` (and `Schema` when `T::UNCONSTRAINED`), arbitrary-`N` disjoint fixed borrows (`get_disjoint_mut<const N>` on fixed lists and maps, plus `get_disjoint_by_index_mut<const N>` on fixed maps, rejecting duplicates with `ErrorKind::DuplicateIndex`), `split_fixed_mut()` and `split_mut()` for simultaneous disjoint fixed and variable edits, multi-field enum tuple variants `Variant(A, B, ...)` across Rust, codegen and TypeScript, migration helpers (`session::{write_migrated_slice, migrate_from_prefix}` and `pinocchio::{migrate_prefix, migrate}`), single-splice `extend(&[T: Fixed])`, in-place `upsert` and `blubber::prelude::*`.
- **Closure-scoped Pinocchio adapter** - `blubber::pinocchio::{create, read, edit, read_unchecked, edit_unchecked, migrate_prefix, migrate, trim, close}` with `Grow::{None, Spare { bytes, payer }}` and `Payer::{Prepaid, Signer, Pda}`. Skips both `resize` and `Rent::get()` whenever existing spare capacity covers the edit, and supports checking authority before resizing.

### Schema IR export and TypeScript client updates (`blubber-codegen` and `blubber-client` 0.5.0)

- **Metadata-driven schema export** - `#[blubber::account]` and `#[blubber::record]` emit `const META` (stripped on `target_os = "solana"`). Host programs export Schema IR v1 JSON via `blubber::meta::export_schema_json(&[Account::META, ...])` (requires `alloc`), replacing the legacy `syn` source parser (`parser.rs` and `verify.rs` deleted from `blubber-codegen`).
- **Two-pass TypeScript encoder, zero-copy Kit view fetchers and snapshot decoding** - `blubber-client` replaces intermediate output-buffer allocations with a unified two-pass encoder (`getSizeFromValue` allocates no output buffers), replaces exception-based UTF-8 error scanning with a linear RFC 3629 scanner, copies input bytes before decoding so concurrent callers cannot mutate bytes mid-check, adds `fetchBlubberAccountView` and `fetchMaybeBlubberAccountView` in `blubber-client/kit` alongside multi-field `b.tuple`, checks `Object.hasOwn` on decoded objects and keeps `dist/index.js` under 8 KiB gzipped.
- **Live end-to-end Rust -> SBF -> codegen -> TypeScript -> LiteSVM gate** - `scripts/verify.py` compiles `blubber_quickstart.so` and `blubber_demo.so`, exports `Queue::META` and `MyAccount::META`, runs `blubber-codegen --kit` and executes live LiteSVM transactions with `BLUBBER_REQUIRE_LITESVM=1` (0 skipped).

### Budgets, docs and release assurance

- Tightened all 22 headline SBF v3 CU budgets and 4 SBF v3/v0 `.text` ceilings in [`benchmarks/budgets.toml`](benchmarks/budgets.toml) to measured v0.5 + 5% (with peak stack frames `<= 3,840 B` across v3 and v0, plus overflow and thin-LTO canaries).
- Rewrote `SPEC.md`, `README.md`, `docs/*.md` and crate READMEs for v0.5, added root `llms.txt` for agents, kept 18/18 compiling doctests (0 ignored), added a 3-item handler checklist in `docs/agents.md` and `crates/blubber/README.md`, and added an Anchor `&mut [u8]` recipe.
- Wired 6-shard full Miri (Stacked and Tree Borrows) and the full Kani suite into `release.yml` alongside cold `--no-cache` release receipts.

## 0.4.1

Released 2026-12-15.

`blubber`, `blubber-core`, `blubber-derive`, `blubber-client` and `blubber-codegen` move to `0.4.1`, with `blubber` pinning `blubber-core` and `blubber-derive` at `=0.4.1`. Existing account bytes and schema identities stay byte-for-byte compatible under [wire format 1](SPEC.md#wire-formats), and all workspace crates keep `#![forbid(unsafe_code)]`.

### Lazy sorted-map fast paths and core correctness (`blubber` 0.4.1)

- Restored the `O(K log(N/K))` sparse fixed-value tail path for `MapMut::extend_sorted` and `MapMut::remove_sorted` on lazy loads (`load_trusted_mut` and Pinocchio `with_edit*`). On SBF v3 at 1,000 entries, single-key `extend_sorted` drops to 2,443 CU and single-key `remove_sorted` drops to 1,969 CU. Empty batches skip the full-map key scan (768 CU for `extend_sorted` and 751 CU for `remove_sorted`).
- Added endpoint, monotone binary-search probe, immediate-neighbour and matched-value checks across lazy `extend_sorted`, `remove_sorted`, `try_fixed_tail_map_upsert`, wide fixed-value `try_fixed_map`, `FixedMapMut::search_encoded` and `MapMut::remove_range`. This aligns `DuplicateKey` and `UnsortedKeys` error parity and covers half-unbounded range bounds.
- Eliminated partial-mutation races on multi-entry fallback batches in `MapMut::{extend_sorted, remove_sorted}` by pre-validating stored keys and directory spans before mutating, and skipped premature `grow_to` calls on single-entry batches.
- Enforced restricted `MapKey::decode_key` checks on caller keys across `MapMut::{insert, remove, remove_into, insert_owned, remove_owned, entry, into_entry, get_mut, into_get_mut, extend_sorted, remove_sorted}`, and on probed stored keys across `entry`, `into_entry`, `get_mut`, `into_get_mut`, `extend_sorted`, `remove_sorted` and lazy fixed-tail `insert` in both lazy and checked modes, and verified element layout (`Leaf::Unsigned(1)` or flat tag `1` with width `1`) in `ListRef<u8>::try_as_slice`.
- Guarded post-resize storage lengths across `apply_detached_list`, `initialize_encoding` and `grow_to`, and guarded all 5 detached-resize error paths with `!store.is_closed()` before inspecting storage.

### Pinocchio adapter (`blubber::pinocchio` 0.4.1)

- Re-checked account and destination preflight conditions after the `authorize` callback in `with_close_account`.
- Fixed `Store::commit_closed` so newly initialised pre-allocated accounts settle `Funding::TopUp` rent deficits instead of skipping settlement when the byte length did not change, and re-authenticated the account on unchanged same-size commits.

### TypeScript client and codegen (`blubber-client` and `blubber-codegen` 0.4.1)

- `blubber-client` rejects `__proto__` field names in `b.struct` and `b.variant`, enforces exact `usedLen === minAccountLen` in `decodeFixedPrefix` on all-fixed accounts, aligns `decodeValue` struct shape-before-leaves error precedence with Rust `blubber-core` and `blubber-client/view`, adds eager struct `DepthExceeded` and `U32_MAX` guards in `viewAccount` and `viewValue`, preserves error `path` on fixed-prefix `DepthExceeded`, validates `epoch` unconditionally in `b.account`, and bounds map key domains (`1..=4`) in `encodeWireDescriptor`. `dist/index.js` stays under 8 KiB gzipped (`8,072 B`).
- `blubber-codegen` emits `maxDepth` automatically for accounts of depth `9..=16`, escapes Codama import specifiers and control or line-separator characters via `js_string`, honours file-level `#![cfg(test)]` and 3-valued `#[cfg(...)]` test filtering, rejects `#[cfg(...)]` on tuple enum variant fields and malformed `#[blubber::schema = ...]`, normalises `r#` raw identifiers, rejects type aliases shadowing built-ins or Blubber types (while deferring unused duplicate non-Blubber alias conflicts until referenced), rejects collisions between `NamedType` definitions and account names, emitted TypeScript identifier collisions, JavaScript and TypeScript reserved type names and `__proto__` fields, and fixes `assert_ts_contract` when multiple accounts share a `namespace` across epochs.

### Benchmarks, verification and CI

- Added 12 `N = 1,000` SBF v3 CU regression gates for v0.4 primitives in [`benchmarks/budgets.toml`](benchmarks/budgets.toml) (33 headline SBF v3 CU budgets total, with all checked ELFs at or below `3,840 B` on SBF v3 and v0).
- Updated `scripts/verify.py` with `--in-diff` mutation checks (excluding SBF-only `pinocchio.rs` and `pinocchio/*`), a dead or drifted `mutants-exemptions.toml` guard, shallow-clone and untracked-file diff support, timeout exit-code `3` and `Baseline` checks, offline `cargo-semver-checks --baseline-rev`, `~/.cargo` precedence and `security.yml`-aligned `cargo deny`.
- Updated `nightly.yml` rotating mutation targets to 5 host-tested files with 100% caught mutants, and bumped yanked `serde 1.0.229` to `1.0.230` across all lockfiles.

## 0.4.0

Released 2026-12-15.

`blubber`, `blubber-core`, `blubber-derive`, `blubber-client` and `blubber-codegen` move to `0.4.0`. Existing account bytes and schema identities stay byte-for-byte compatible under [wire format 1](SPEC.md#wire-formats), and all workspace crates keep `#![forbid(unsafe_code)]`.

### Breaking changes in `0.4.0`

- Unified borrowing `get_mut(&mut self)` across `OptionMut`, `ListMut` and `MapMut`, alongside symmetric consuming `into_get_mut(self)` and consuming `some_mut(self)` and `at_mut(self)` for temporary chains.
- Renamed `blubber::Resize` to `blubber::WriteStorage` (pairing with `ReadStorage`), `blubber::raw::Resize` to `blubber::raw::Backend`, and `ListMut::{replace, replace_owned}` to `ListMut::{set, set_owned}`.
- Removed redundant `try_read()` and `as_ref()` aliases on generated mutable enum handles; use `get()` or `try_get()`.
- Aligned `fetchAllBlubberAccounts` in `blubber-client/kit` with `@solana/kit` by asserting every requested account exists (use `fetchAllMaybeBlubberAccounts` when missing accounts are expected).
- `blubber` requires exact matching versions (`=0.4.0`) of `blubber-core` and `blubber-derive`.

### Rust performance and collection primitives (`blubber`, `blubber-core` and `blubber-derive` 0.4.0)

- Added scoped fixed-width guards `FixedListMut` (`len`, `is_empty`, `try_get`, `get`, `get_mut`, `get_two_mut`, `set`, `swap`, `copy_within`) and `FixedMapMut` (`len`, `is_empty`, `search`, `key_at`, `value_at`, `value_at_mut`, `try_get`, `get`, `get_mut`, `get_two_mut`, `set`) via `ListMut::fixed_mut` and `MapMut::fixed_mut`, keeping sticky poison across panics and `mem::forget`.
- Added batch sorted map operations (`MapMut::{pop_first_n, pop_last_n, extend_sorted, remove_sorted}` with sparse monotone binary-search and dense merge dispatch), `ListMut::swap_remove` and `ListMut<Str>::rewrite_with` (under `alloc`).
- Added read, rent and cursor helpers: `ListRef<u8>::{as_slice, try_as_slice}`, `StrMut::as_str_mut`, `T::load_fixed_prefix` (`View::load_fixed_prefix`, `T::FIXED_PREFIX_LEN`), `Store::{seed_rent, cached_rent}`, and `next_back` on fixed `ListCursorMut` and `MapCursorMut`.
- Accelerated verified `blubber-core` kernels (64-bit word key comparisons, 64-byte unrolled copy loops, 32-byte ASCII UTF-8 validation and direct fixed-tail collection fast paths) with all 1,937 Verus obligations verified and 0 errors.

### TypeScript client and codegen (`blubber-client` and `blubber-codegen` 0.4.0)

- Added `blubber-client/view` (`viewAccount`, `tryViewAccount`, `viewValue`, `StructView`, `ListView.typedArray`, `MapView` raw-wire binary search) and Kit helpers (`viewBlubberAccount`, chunked `fetchAllBlubberFixedPrefixes`).
- Optimised core TypeScript codec hot paths while keeping `dist/index.js` under 8 KiB gzipped.
- Aligned `blubber-codegen` output with `blubber-client@0.4.0`.

### Correctness fixes and verification

- Rejected zero-width fixed schemas (`FIXED_SIZE == Some(0)` or `K::SIZE == 0`) with `ErrorKind::InvalidSchema` in `fixed_mut()`, `fill`, `swap_remove` and fixed-tail paths.
- Kept checked edit sessions validating full account bytes on fixed-tail paths after prior validation state is cleared, and re-validated post-resize bounds and prefix integrity on fixed-tail map growth.
- Added two-phase preflight validation to `MapMut::remove_sorted`, so a mid-batch error leaves the map untouched, and added key-order validation to `MapMut::extend_sorted` on lazy non-tail maps.
- Added eager `DepthExceeded` checks on non-empty lists and maps in `blubber-client/view`.
- Lowered the enforced SBF stack-frame ceiling from 4,032 B to 3,840 B on both SBF v3 and v0 in `benchmarks/budgets.toml` and consolidated verification under `scripts/verify.py`.

## 0.3.1

Released 2026-12-10.

`blubber`, `blubber-core` and `blubber-derive` stay at `0.3.0`. This release updates the off-chain TypeScript client and ships the Rust-to-TypeScript schema code generator.

### Rust-to-TypeScript codegen (`blubber-codegen` 0.3.1)

- Added `blubber-codegen` under `tools/blubber-codegen/` (published via crates.io Trusted Publishing). Install the CLI with `cargo install blubber-codegen` or add it as a dev-dependency with `cargo add --dev blubber-codegen@0.3.1`.
- Generates `blubber-client` TypeScript schemas (`--out-ts`), canonical `blubber-schema.json` schema descriptions (`--out-json`), Codama custom-account-data adapters (`--out-codama`) and typed `@solana/kit` decode and fetch helpers (`--kit`) from Rust `#[blubber::schema]` and `#[derive(blubber::Fixed)]` definitions.
- Emits `.assertContract({ discriminatorHex, minAccountLen })` on every account and provides `blubber-codegen --check` plus `blubber_codegen::assert_ts_contract::<MyAccount>(ts)` so CI catches any drift between `rustc` and TypeScript.
- Rejects unsupported constructs with an error instead of guessing layouts: cross-crate types, generic schemas, const-generic array lengths, `#[cfg(...)]` fields or variants, implicit enum tags and nesting depth above 16.

### TypeScript client (`blubber-client` 0.3.1)

- Added `blubber-client/json` (`toJsonValue`, `fromJsonValue`, `InferJson`) for lossless JSON round-trips of `bigint`, `Uint8Array`, `ReadonlyMap` and non-finite floats without touching string fields.
- Added synchronous Kit account decoders (`decodeBlubberAccount`, `decodeBlubberFixedPrefix`, `decodeBlubberRegistryAccount`), fixed-prefix RPC fetches (`fetchProgramBlubberFixedPrefixes`, `fixedPrefixDataSlice`), coalesced fixed-field `where` filters (`memcmpFilters`) and multi-account `AccountRegistry` fetch helpers (`fetchAllMaybeBlubberRegistryAccounts`, `fetchAllBlubberRegistryAccounts`, `fetchProgramBlubberRegistryAccounts`).
- Added `b.byteList()` for `List<u8>`, `b.taggedOption(T)` (with `some`, `none`, `isSome`, `isNone`, `unwrapOption`) for nested options and `{ as: 'map' }` on primitive-key maps (`ReadonlyMap<K, V>`).
- Widened `@solana/kit` peer support to `>=8.0.0 <10.0.0`, accepted Kit or Gill `.rpc` clients and `.address` signers or accounts across helpers and published from GitHub Actions without long-lived npm tokens.

## 0.3.0

Released 2026-12-08.

### Upgrading from 0.2.0

Install the Rust crate with `cargo add blubber@0.3.0 --features pinocchio` and the TypeScript package with `npm install blubber-client@0.3.0`. Note: the `v0.3.0` git tag predates the unscoped npm package name; `blubber-client@0.3.0` is published from `main`.

Breaking changes in `0.3.0`:

- Split `alloc`-gated owned codec methods out of `Schema` into `OwnedSchema: Schema` (re-exported at `blubber::OwnedSchema`) so handwritten `Schema` types compile cleanly under feature unification with `alloc` enabled. Inherent `.to_owned()` and `*_owned()` methods stay unchanged.
- Marked `Layout`, `LayoutHead`, `KeyDomain`, `ListEdit` and `MapEdit` `#[non_exhaustive]`.
- Replaced `Fixed::Encoded` and `Fixed::encode(self)` with `Fixed::encode_into(self, destination: &mut [u8])` to encode directly without intermediate stack buffers.
- `pinocchio` authentication now rejects zero-lamport accounts with `ErrorKind::Closed` to block same-transaction revival of closed accounts.
- `blubber` now requires exact matching versions (`=0.3.0`) of `blubber-core` and `blubber-derive`.

### Off-chain TypeScript client (`blubber-client`)

- Added `blubber-client` under `clients/typescript/`: a pure-ESM TypeScript decoder, encoder and optional `@solana/kit` client (`blubber-client/kit`) with two runtime dependencies (`@noble/hashes` and `@scure/base`) and no Node built-ins.
- Supports every Blubber type, `account.assertContract`, `account.memcmp`, `account.fieldOffset`, `b.registry`, Codama hooked adapters, and `BlubberErrorCode` (`0xB101` through `0xB121`).
- Tested against shared Rust identity and codec vectors, live Codama code generation, and in-process LiteSVM execution of `blubber_demo.so`.

### `FixedOption<T>` and padded fixed enums

- Added `FixedOption<T>` for fixed-stride optional values inside fixed structs, lists and maps, using zeroed payload bytes for `None`. Existing `Option<T>` stays variable-width.
- Added opt-in `#[blubber(padded)]` on `#[derive(blubber::Fixed)]` enums for unequal-width fixed enums up to 128 bytes, zero-padding shorter variants and rejecting redundant `#[blubber(padded)]` on equal-width enums at compile time.
- Added `ErrorKind::InvalidPadding` (`0xB121`), checking tag, active payload, then zero padding, and poisoning lazy mutable sessions on invalid padding.
- Existing `0.1.x` and `0.2.x` account bytes and schema identities remain byte-for-byte identical under [wire format 1](SPEC.md#wire-formats).

### Pinocchio ergonomics and verified collection operations

- Added safe account closing (`T::close` and `T::with_close`), which authenticates the account and refund recipient, checks the header (and all used bytes under `verify-on-load`), runs optional authorisation logic, scrubs the 12-byte header, releases the borrow, closes the account and credits the destination.
- Added `CreateOptions` (`new`, `with_reserve`, `with_pda_seeds`) and `T::create_with_options`, so you can create already-prefunded accounts with `Funding::Prepaid` and no payer. `T::create` and `T::create_pda` remain thin wrappers; `T::allocate_account` and `T::allocate_pda` are deprecated.
- Added `PdaPayer` and `Funding::TopUpSigned(&PdaPayer)` for PDA-signed rent top-ups, plus `Headroom::EnsureSpare(usize)` and `EditOptions::with_spare(usize)` to avoid unnecessary resize calls when existing spare bytes cover the request.
- Added `ListMut::try_read` and `MapMut::try_read`, `first`/`last`/`range` readers, `DoubleEndedIterator` with constant-time `nth`/`nth_back`, `MapMut::{pop_first, pop_last, first_entry, last_entry, pop_first_owned, pop_last_owned}`, and `Entry::key` / `OccupiedEntry::{try_get, get, get_mut, remove_entry}`.
- Added Verus-verified, non-growing `ListMut::remove_range`, `MapMut::remove_range`, `ListMut::{retain, try_retain}`, and `MapMut::{retain, try_retain}` across fixed and variable collection layouts.

### Performance, verification and auditability

- Reduced single-operation SBF compute units for map lookups, equal-size string overwrites, borrowed map entries, prepaid rent checks and small fixed lists while keeping all 52 SBF v0 and v3 program builds at or below 4,032 bytes (`>= 64` bytes below the 4,096-byte frame limit). See [`benchmarks/COMPARE.md`](benchmarks/COMPARE.md).
- Expanded Verus, Kani (100% cover coverage plus a dual independent IEEE-754 float NaN oracle), fuzzing and differential testing across floats, `FixedOption<T>`, padded fixed enums, `remove_range` and `retain`. See [`ASSURANCE.md`](ASSURANCE.md) for pinned counts and receipts.
- Added `bash scripts/reproduce.sh inventories` to verify committed proof receipts against shipped sources, updated [`SECURITY.md`](SECURITY.md), and added `deny.toml` and `security.yml` supply-chain checks (`cargo-deny` and `npm audit`).

## 0.2.0

Released 2026-12-03.

### Tagged enums and canonical floats

- `#[blubber::schema]` now supports `#[repr(u8)]` tagged enums in Blubber's binary layout with unit, single-field tuple and struct variants. It generates lazy readers, borrowed variant editors and opt-in owned mirrors under `alloc`. Whole-value replacement updates the tag and payload in one edit, and mismatched variant access returns `ErrorKind::WrongVariant`. Wide enum match dispatch shields SBF call frames (tested at 32+ variants).
- `#[derive(blubber::Fixed)]` supports fixed-size `#[repr(u8)]` enums up to 128 bytes.
- `f32` and `f64` are now built-in `Fixed` and `Schema` leaves (`WireDescriptor::F32` and `WireDescriptor::F64`). Encoding writes the canonical quiet NaN (`0x7fc0_0000` for `f32`, `0x7ff8_0000_0000_0000` for `f64`). Signed zero, subnormals and infinities stay bit-exact. Checked loads, reads and validation reject non-canonical NaN values with `ErrorKind::InvalidFloat` (custom code `0xB120`) at the exact byte offset, and encountering one during a lazy mutable session sets sticky poison. Floats do not implement `MapKey`.
- Existing `0.1.x` account bytes and existing schema identities remain byte-for-byte identical under Blubber's binary layout.

### Breaking changes and migration

- The licence switched from MIT to Apache-2.0. `0.1.x` releases remain under MIT.
- Nine public types are now `#[non_exhaustive]`: `Error`, `ErrorKind`, `Leaf`, `Step`, `WireDescriptor`, `Headroom`, `Funding`, `EditOptions`, and `CommitInfo`. Add wildcard arms (`_`) when matching on these enums and `..` when destructuring `EditOptions` or `CommitInfo`. `EditOptions` now implements `Default`. Build `EditOptions` with `EditOptions::new`, `EditOptions::default()`, `.with_headroom(...)`, `.with_refund(...)`, and `.with_sweep_surplus(...)` instead of struct literals.
- `Headroom::OnDemand` is now always present regardless of the `alloc` feature. Opening an edit session with `Headroom::OnDemand` without `alloc` returns `ErrorKind::Allocation`.
- Raw path selector `Step::Some` is replaced by `Step::Variant(1)`.
- `blubber` now requires exact matching versions (`=0.2.0`) of `blubber-core` and `blubber-derive`.
- The parked Anchor adapter (`blubber-anchor`) and its generated account prefix API (`AccountSchema::Prefix`, `AccountSchema::read_prefix`, `MAX_CONSTRAINT_PREFIX_SIZE`, derived `NamePrefix` structs, and the `constraint_fields` macro option) are removed. Remove `constraint_fields` from `#[blubber::schema(account)]` attributes. Accounts with wide fixed fields no longer hit the old 1,024-byte prefix cap. Pinocchio remains the native integration.

### Pinocchio adapter and reliability fixes

- `create_pda` now handles already-prefunded PDA addresses safely. `allocate_pda` stays available beside it.
- `EditOptions` keeps the opening physical account length by default and trims only when requested. Refunds cover only the shrink rent delta unless you opt into sweeping surplus lamports with `.with_sweep_surplus(true)`. `payer == refund` is now allowed.
- Dropping an uncommitted mutable `Store` skips physical trim when the account was never admitted or is poisoned.
- `with_edit_options` and `with_edit_checked_options` validate account type and refund eligibility before any speculative headroom resize. Non-growing accounts under rent-rate increases keep the grandfathered rent floor in both `Funding::TopUp` and `Funding::Prepaid`.
- Fallible `try_replace_with` stops before publishing `used_len` or ancestor framing if the encoder returns an error.
- Lazy `overwrite_fixed` destination failures and `InvalidTag`/`InvalidUtf8` errors follow the uniform sticky-poison contract.
- `SPEC.md` clarifies `Fixed::decode` boundary wording: trailing bytes return `InvalidBoundary` at `SIZE`, and short inputs return `Truncated` at their length.

### Performance

One tiered `move_bytes` kernel replaces per-path byte-moving helpers. `MapMut<K, Str>::rewrite_values_with` now writes staged payloads in one contiguous copy plus directory fill instead of replaying items one by one.

SBF stack frames and compute units were tightened across direct string and tagged writers, in-place map entry path validation, scalar overwrites, storage read and open paths, and commit, drop and funding checks. Every checked SBF v0 and v3 program build keeps its peak stack frame at or below 4,032 bytes with zero LLVM stack diagnostics.

## 0.1.2

Released 2026-11-29.

### Dependency pin

`blubber-core` 0.1.0 and 0.1.1 declared `vstd = "0.0.0-2026-10-18-0147"`. Cargo reads that as a caret requirement and accepts any newer `0.0.0-<date>` prerelease. Before 0.1.2, a fresh `cargo add blubber` or a `cargo update` could resolve a newer `vstd` snapshot than the one Blubber was verified and tested against. Existing `Cargo.lock` files keep the old resolution until updated.

0.1.2 pins `vstd = "=0.0.0-2026-10-18-0147"` in `blubber-core`. `blubber` now requires `blubber-core` at `=0.1.2`, and with the default `derive` feature on it also requires `blubber-derive` at `=0.1.2`. No library code changed, so when both are built with the same `vstd`, behaviour, wire format and the public API match 0.1.1.

### Upgrading

Run `cargo update -p blubber` (or `cargo add blubber@0.1.2`). Projects that already resolved a newer `vstd` use `0.0.0-2026-10-18-0147` after upgrading to 0.1.2.

## 0.1.1

Released 2026-11-23.

### Smaller SBF stack frames

`blubber::edit::list_pass::stage_checked_map` and `blubber::edit::stage_bytes` are generic functions, so they compile into your program. In 0.1.0, on SBF v3, both sat at the 4,096-byte SBF frame limit. That leaves no room when your own types or call sites add stack use.

Checked list and map edits now resolve preparation errors before handing the edit plan to the next stage. On v3, `stage_checked_map` drops from 4,096 to 3,520 bytes and `stage_bytes` drops from 4,096 to 4,032 bytes. On v0, `stage_checked_map` drops from 4,032 to 3,456 bytes. Every one of the 50 checked program builds in the repository now keeps at least 64 bytes below the limit, and a repository build check fails if a frame comes closer or grows past its recorded size.

Compared against 0.1.0's code rebuilt and measured the same way, none of the 9,924 whole-instruction CU measurements got more expensive on v0 or v3.

### Docs and publishing

- In the 0.1.0 rustdoc, the CU figures for `MapMut::try_iter` were wrong and the figures for `ListMut::get_mut` were slightly out of date. At 1,000 entries in an indexed map, `MapMut::try_iter` said the callback read pass took 158,109 CU instead of 210,109 CU, and the cursor read pass took 176,229 CU instead of 224,103 CU. It also said the iterator's own read pass took 660,767 CU on v0 instead of 477,370 CU. These figures are now generated from the benchmark tables and checked.
- `blubber`, `blubber-core` and `blubber-derive` are now published by [`.github/workflows/release.yml`](.github/workflows/release.yml) from a version tag such as `v0.1.1` through crates.io Trusted Publishing, with no long-lived crates.io token. Before publishing, the workflow checks each package digest against the release record committed in the repository.

### Upgrading

No public API, wire encoding or account identity changed, and `cargo-semver-checks` passes against 0.1.0. Existing accounts read and edit as before.

```sh
cargo add blubber@0.1.1 --features pinocchio
```

## 0.1.0

Released 2026-11-21.

### What ships

`blubber`, `blubber-core` and `blubber-derive` 0.1.0 are on crates.io and docs.rs. The package check passes an external archive consumer check with the package inventory's feature selections. See [`README.md#release-status`](README.md#release-status).

- Account schemas via `#[blubber::schema]` and `Fixed`, with encodings for scalars, `Str`, `List` and `Map`. Tests check that the default account identity depends on the canonical encoding description, namespace and application-controlled epoch.
- Typed borrowed views and in-place editors over account bytes, so edits do not decode the account into a `Vec`.
- Authenticated Pinocchio lifecycle and editing helpers. You can request extra bytes beyond the current length when an edit opens with `Headroom::UpTo`. Commit settles rent on the final physical size.

### Edits and initialisation

With `alloc`, `MapMut<K, Str>::rewrite_values_with` stages replacements computed from the old strings in one caller-sized byte buffer before rewriting the map. A callback error or insufficient output buffer leaves the account bytes untouched. See [`docs/recipes.md#replace-a-collection`](docs/recipes.md#replace-a-collection).

Verus is a formal verification tool for Rust. It checks the byte-moving core and the shared initialisation payload writer under their stated premises, including trusted projected input, an exact byte measurement and a destination slot of that size for the payload writer. See [`ASSURANCE.md#encoders-and-initialisation`](ASSURANCE.md#encoders-and-initialisation).
