# Changelog

## 0.3.0<!-- num:release.blubber.v0_3_0 -->

Released 2026-12-08.

### Off-chain TypeScript client (`@blubber/client`)

- Added `@blubber/client` under `clients/typescript/`: a strict, pure-ESM TypeScript codec and account client with two audited runtime dependencies (`@noble/hashes` and `@scure/base`), optional `@solana/kit` peer support (`@blubber/client/kit`), and live-tested Codama hooked-account and LiteSVM end-to-end tests.
- Supports every Format 1 type (strict `bigint` for 64/128-bit integers, strict `bool`, canonical `f32`/`f64`, strict UTF-8 with byte-offset reporting, `Address`, `.slice()` byte copies, `Option<T>`, `FixedOption<T>`, sorted `Map<K, V>` with `mapGet`, structs, variable enums, and equal-width or padded fixed enums), `account.assertContract`, `account.memcmp`, `account.fieldOffset`, `b.registry`, and 1:1 `BlubberError` codes (`0xB101`-`0xB121`).
- Checked against shared `verification/identity-vectors.json` and production-Rust `verification/codec-vectors.json` for exact value, round-trip byte, and `(ErrorKind, offset)` parity.

### Fixed-size `FixedOption<T>` and padded fixed enums

- Added `FixedOption<T>` (`Fixed`, `Schema`, `OwnedSchema`, `RootSchema`) for fixed-stride optional values inside fixed structs, lists, and maps with canonical zero padding when `None` (flat tag `15`, wire descriptor Node 6 Rule 2). Existing `Option<T>` stays variable-width (Node 6 Rule 1).
- Added opt-in `#[blubber(padded)]` on `#[derive(blubber::Fixed)]` enums for mixed-width fixed enums up to 128 bytes (wire descriptor Node 11 Rule 3), zero-padding shorter variants and rejecting redundant `#[blubber(padded)]` on equal-width enums at compile time.
- Added `ErrorKind::InvalidPadding` (`0xB121`), with exact fault precedence (tag, then active payload, then zero padding) and sticky-poison handling on lazy mutable sessions.
- Existing `0.1.x` and `0.2.x` account bytes and schema identities remain byte-for-byte identical under Format 1.

### Pinocchio ergonomics and verified collection operations

- Added safe account closing (`T::close` and `T::with_close`) that authenticates the account and refund recipient, validates the envelope (and full root under `verify-on-load`), runs optional authorization logic, scrubs the 12-byte envelope, drops the data guard, closes the account, and credits the destination without revival or PDA-bricking hazards.
- Added unified `CreateOptions` (`new`, `with_reserve`, `with_pda_seeds`) and `T::create_with_options`, unlocking zero-payer prefunded account creation with `Funding::Prepaid`. `T::create` and `T::create_pda` remain thin wrappers; `T::allocate_account` and `T::allocate_pda` are deprecated.
- Added `PdaPayer` and `Funding::TopUpSigned(&PdaPayer)` for PDA-signed rent top-ups without growing `Funding`, plus `Headroom::EnsureSpare(usize)` and `EditOptions::with_spare(usize)` to avoid unnecessary resize calls when existing spare covers the requested bytes.
- Added `ListMut::try_read` and `MapMut::try_read`, `first`/`last`/`range` readers, `DoubleEndedIterator` with constant-time `nth`/`nth_back`, `MapMut::{pop_first, pop_last, first_entry, last_entry, pop_first_owned, pop_last_owned}`, and `Entry::key` / `OccupiedEntry::{try_get, get, get_mut, remove_entry}`.
- Added Verus-verified, strictly non-growing `ListMut::remove_range`, `MapMut::remove_range`, `ListMut::{retain, try_retain}`, and `MapMut::{retain, try_retain}` across all four collection layouts with sticky-poison arming only on actual byte writes.

### Breaking changes and migration

- Split the `alloc`-gated owned codec methods out of `Schema` into `OwnedSchema: Schema` (re-exported at `blubber::OwnedSchema`) so handwritten `Schema` types compile cleanly under feature unification with `alloc` enabled. Inherent `.to_owned()` and `*_owned()` methods stay unchanged.
- Marked `Layout`, `LayoutHead`, `KeyDomain`, `ListEdit`, and `MapEdit` `#[non_exhaustive]`.
- Replaced `Fixed::Encoded` / `Fixed::encode(self)` with `Fixed::encode_into(self, destination: &mut [u8])` to encode directly without intermediate stack buffers.
- `pinocchio` authentication now rejects zero-lamport accounts with `ErrorKind::Closed` to block same-transaction revival of closed accounts.
- `blubber` now requires exact matching versions (`=0.3.0`) of `blubber-core` and `blubber-derive`.
- `0.3.0` is the active release line.

### Performance, verification, and public auditability

- Reduced single-operation SBF compute units across `View::field_tail`, `MapRef` lookups (4x`u64` key comparison and direct fixed/indexed value reads), equal-size `StrMut::set` (affine exact-span overwrite with zero `AccountEdit` growth), borrowed `MapMut::entry`, `RentCheck` prepaid-minimum caching (preserving `authenticate()` on settlement), and small fixed list-child encoding, while keeping all 52 SBF v0 and v3 program builds at or below 4,032 bytes (`>= 64` bytes headroom).
- Hardened formal verification: Verus `--no-cheating` checks 632 required executable bodies (`1,921` verified items, `224` root theorem queries, `0` errors); Kani covers 100% of harnesses (`372` harnesses across `9` cohorts, `576` covers, `0` uncovered) with a dual independent IEEE-754 float NaN oracle; fuzzing and differential testing cover `f32`/`f64`, padded fixed enums, `FixedOption<T>`, `remove_range`, `retain`, and richer SBF corrupt-policy targets.
- Added standalone public auditability via `bash scripts/reproduce.sh inventories` (stdlib-only, binding committed proof receipts to `public-source-sha256`), tightened `SECURITY.md`, added `deny.toml`, and added a SHA-pinned `security.yml` supply-chain workflow (`cargo-deny` + `npm audit`).

## 0.2.0<!-- num:release.blubber.v0_2_0 -->

Released 2026-12-03.

### Tagged enums and canonical floats

- `#[blubber::schema]` now supports Format 1 `#[repr(u8)]` tagged enums with unit, single-field tuple, and struct variants. It generates lazy readers, borrowed variant editors, and opt-in owned mirrors under `alloc`. Whole-value replacement updates the tag and payload in one edit, and mismatched variant access returns `ErrorKind::WrongVariant`. Wide enum match dispatch shields SBF call frames (tested at 32+ variants).
- `#[derive(blubber::Fixed)]` supports fixed-size `#[repr(u8)]` enums up to 128 bytes.
- `f32` and `f64` are now built-in `Fixed` and `Schema` leaves (`WireDescriptor::F32` and `WireDescriptor::F64`). Encoding writes the canonical quiet NaN (`0x7fc0_0000` for `f32`, `0x7ff8_0000_0000_0000` for `f64`). Signed zero, subnormals, and infinities stay bit-exact. Checked loads, reads, and validation reject non-canonical NaN values with `ErrorKind::InvalidFloat` (custom code `0xB120`) at the exact byte offset, and encountering one during a lazy mutable session sets sticky poison. Floats do not implement `MapKey`.
- Existing `0.1.x` account bytes and existing schema identities remain byte-for-byte identical under Format 1.

### Breaking changes and migration

- The licence switched from MIT to Apache-2.0. `0.1.x` releases remain under MIT.
- Nine public types are now `#[non_exhaustive]`: `Error`, `ErrorKind`, `Leaf`, `Step`, `WireDescriptor`, `Headroom`, `Funding`, `EditOptions`, and `CommitInfo`. Add wildcard arms (`_`) when matching on these enums and `..` when destructuring `EditOptions` or `CommitInfo`. `EditOptions` now implements `Default`. Build `EditOptions` with `EditOptions::new`, `EditOptions::default()`, `.with_headroom(...)`, `.with_refund(...)`, and `.with_sweep_surplus(...)` instead of struct literals.
- `Headroom::OnDemand` is now always present regardless of the `alloc` feature. Opening an edit session with `Headroom::OnDemand` without `alloc` returns `ErrorKind::Allocation`.
- Raw path selector `Step::Some` is replaced by `Step::Variant(1)`.
- `blubber` now requires exact matching versions (`=0.2.0`) of `blubber-core` and `blubber-derive`.
- The parked Anchor adapter (`blubber-anchor`) and its generated account prefix API (`AccountSchema::Prefix`, `AccountSchema::read_prefix`, `MAX_CONSTRAINT_PREFIX_SIZE`, derived `NamePrefix` structs, and the `constraint_fields` macro option) are removed. Remove `constraint_fields` from `#[blubber::schema(account)]` attributes. Accounts with wide fixed fields no longer hit the old 1,024-byte prefix cap. Pinocchio remains the native integration.
- `0.2.0` is the active release line.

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

SBF stack frames and compute units were tightened across direct string and tagged writers, in-place map entry path validation, scalar overwrites, storage read/open paths, and commit/drop/funding checks. Every checked SBF v0 and v3 program build keeps its peak stack frame at or below 4,032 bytes with zero LLVM stack diagnostics.

## 0.1.2<!-- num:release.blubber.v0_1_2 -->

Released 2026-11-29.

### Dependency pin

`blubber-core` 0.1.0 and 0.1.1 declared `vstd = "0.0.0-2026-10-18-0147"`. Cargo reads that as a caret requirement and accepts any newer `0.0.0-<date>` prerelease. Before 0.1.2, a fresh `cargo add blubber` or a `cargo update` could resolve a newer `vstd` snapshot than the one Blubber was verified and tested against. Existing `Cargo.lock` files keep the old resolution until updated.

0.1.2 pins `vstd = "=0.0.0-2026-10-18-0147"` in `blubber-core`. `blubber` now requires `blubber-core` at `=0.1.2`, and with the default `derive` feature on it also requires `blubber-derive` at `=0.1.2`. No library code changed, so when both are built with the same `vstd`, behaviour, wire format and the public API match 0.1.1.

### Upgrading

Run `cargo update -p blubber` (or `cargo add blubber@0.1.2`). Projects that already resolved a newer `vstd` use `0.0.0-2026-10-18-0147` after upgrading to 0.1.2.

## 0.1.1<!-- num:release.blubber.v0_1_1 -->

Released 2026-11-23.

### Smaller SBF stack frames

`blubber::edit::list_pass::stage_checked_map` and `blubber::edit::stage_bytes` are generic functions, so they compile into your program. In 0.1.0<!-- num:release.blubber.v0_1_0 -->, on SBF v3, both sat at the 4,096<!-- num:release011.frame.sbf_limit -->-byte SBF frame limit. That leaves no room when your own types or call sites add stack use.

Checked list and map edits now resolve preparation errors before handing the edit plan to the next stage. On v3, `stage_checked_map` drops from 4,096<!-- num:release011.frame.stage_checked_map.v3.before --> to 3,520<!-- num:release011.frame.stage_checked_map.v3.after --> bytes and `stage_bytes` drops from 4,096<!-- num:release011.frame.stage_bytes.v3.before --> to 4,032<!-- num:release011.frame.stage_bytes.v3.after --> bytes. On v0, `stage_checked_map` drops from 4,032<!-- num:release011.frame.stage_checked_map.v0.before --> to 3,456<!-- num:release011.frame.stage_checked_map.v0.after --> bytes. Every one of the 50<!-- num:release011.frame.checked_builds --> checked program builds in the repository now keeps at least 64<!-- num:release011.frame.headroom_floor --> bytes below the limit, and a repository build check fails if a frame comes closer or grows past its recorded size.

Compared against 0.1.0<!-- num:release.blubber.v0_1_0 -->'s code rebuilt and measured the same way, none of the 9,924<!-- num:release011.cu.compared_count --> whole-instruction CU measurements got more expensive on v0 or v3.

### Docs and publishing

- In the 0.1.0<!-- num:release.blubber.v0_1_0 --> rustdoc, the CU figures for `MapMut::try_iter` were wrong and the figures for `ListMut::get_mut` were slightly out of date. At 1,000 entries in an indexed map, `MapMut::try_iter` said the callback read pass took 158,109<!-- num:release011.rustdoc.callback_read.was --> CU instead of 215,055<!-- num:rustdoc.map_indexed.callback_read --> CU, and the cursor read pass took 176,229<!-- num:release011.rustdoc.cursor_read.was --> CU instead of 224,079<!-- num:rustdoc.map_indexed.cursor_read --> CU. It also said the iterator's own read pass took 660,767<!-- num:release011.rustdoc.iter_read_v0.was --> CU on v0 instead of 477,378<!-- num:rustdoc.map_indexed.iter_read_v0 --> CU. These figures are now generated from the benchmark tables and checked.
- `blubber`, `blubber-core` and `blubber-derive` are now published by [`.github/workflows/release.yml`](.github/workflows/release.yml) from a version tag such as `v0.1.1`<!-- num-code:"v{{num:release.blubber.v0_1_1}}" --> through crates.io Trusted Publishing, with no long-lived crates.io token. Before publishing, the workflow checks each package digest against the release record committed in the repository.

### Upgrading

No public API, wire encoding or account identity changed, and `cargo-semver-checks` passes against 0.1.0<!-- num:release.blubber.v0_1_0 -->. Existing accounts read and edit as before.

```sh
cargo add blubber@0.1.1 --features pinocchio
```
<!-- num-fence:{"1": "cargo add blubber@{{num:release.blubber.v0_1_1}} --features pinocchio"} -->

## 0.1.0<!-- num:release.blubber.v0_1_0 -->

Released 2026-11-21.

### What ships

`blubber`, `blubber-core` and `blubber-derive` 0.1.0<!-- num:release.blubber.v0_1_0 --> are on crates.io and docs.rs. The package check passes an external archive consumer check with the package inventory's feature selections. See [`README.md#release-status`](README.md#release-status).

- Account schemas via `#[blubber::schema]` and `Fixed`, with encodings for scalars, `Str`, `List` and `Map`. Tests check that the default account identity depends on the canonical encoding description, namespace and application-controlled epoch.
- Typed borrowed views and in-place editors over account bytes, so edits do not decode the account into a `Vec`.
- Authenticated Pinocchio lifecycle and editing helpers. You can request extra bytes beyond the current length when an edit opens with `Headroom::UpTo`. Commit settles rent on the final physical size.

### Edits and initialisation

With `alloc`, `MapMut<K, Str>::rewrite_values_with` stages replacements computed from the old strings in one caller-sized byte buffer before rewriting the map. A callback error or insufficient output buffer leaves the account bytes untouched. See [`docs/recipes.md#replace-a-collection`](docs/recipes.md#replace-a-collection).

Verus is a formal verification tool for Rust. It checks the byte-moving core and the shared initialisation payload writer under their stated premises, including trusted projected input, an exact byte measurement and a destination slot of that size for the payload writer. See [`ASSURANCE.md#encoders-and-initialization`](ASSURANCE.md#encoders-and-initialization).
