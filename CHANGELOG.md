# Changelog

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

- In the 0.1.0<!-- num:release.blubber.v0_1_0 --> rustdoc, the CU figures for `MapMut::try_iter` were wrong and the figures for `ListMut::get_mut` were slightly out of date. At 1,000 entries in an indexed map, `MapMut::try_iter` said the callback read pass took 158,109<!-- num:release011.rustdoc.callback_read.was --> CU instead of 233,063<!-- num:rustdoc.map_indexed.callback_read --> CU, and the cursor read pass took 176,229<!-- num:release011.rustdoc.cursor_read.was --> CU instead of 240,083<!-- num:rustdoc.map_indexed.cursor_read --> CU. It also said the iterator's own read pass took 660,767<!-- num:release011.rustdoc.iter_read_v0.was --> CU on v0 instead of 510,435<!-- num:rustdoc.map_indexed.iter_read_v0 --> CU. These figures are now generated from the benchmark tables and checked.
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
