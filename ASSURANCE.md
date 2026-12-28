# Assurance

## Use this assurance record

This file maps Blubber's assurance claims to their automated gate records and states where that evidence stops. Every claim below is checked directly by [`scripts/verify.py`](scripts/verify.py) or public CI workflows. For the wire and runtime rules themselves, see [`SPEC.md#find-a-contract`](SPEC.md#find-a-contract).

`blubber-core` is the low-level, allocation-free byte-moving and collection engine underneath `blubber`. There is no runtime layout interpreter in `0.6.0` - every schema compiles straight to static Rust calls over verified `blubber-core` primitives. [Verus](https://github.com/verus-lang/verus) checks `blubber-core` under `--no-cheating --rlimit 60` with **669 verified items** and 0 errors, including end-to-end unbounded schema-validity preservation across `splice`. [Kani](https://github.com/model-checking/kani) runs **102 bounded model-checking harnesses** across `blubber-core`, codecs, derives, headers and `splice`. Miri checks Rust aliasing and pointer provenance on the host under both Stacked Borrows and Tree Borrows.

SBF is Solana's on-chain bytecode target; SBF v3 is the primary target, and v0 stays supported for compatibility. Every Blubber production, test and generated crate root enforces `#![forbid(unsafe_code)]`, and [`scripts/verify.py`](scripts/verify.py) enforces 0 `copy_within` calls outside `crates/blubber-core/`, 0 legacy files or symbols, and live wiring of the preservation proofs. Dependencies and the comparison workspace sit outside those rules. There isn't an external audit yet; see [`SECURITY.md#external-review`](https://github.com/moshthepitt/blubber/blob/v0.6.0/SECURITY.md#external-review).

## Find a claim

- **Failed edits never panic or write partial bytes** - Verus checks the 16-byte account header functions (`envelope`), all five `splice` functions (`preflight_dir_runs`, `splice_reserve`, `splice_region`, `splice_indexed_reserve`, `splice_indexed`), `chunked_list`, `paged_map` and `map_ops`: they never panic or unwind (`no_unwind`), and on `Err` both `used_len` and the account byte slice stay 100% unchanged. Because failed edits write zero bytes and `Drop` never mutates or resizes, Blubber never locks a handle after an error. See [`#production-proofs-and-bounds`](#production-proofs-and-bounds).
- **End-to-end unbounded validity preservation across `splice`** - Verus proves in [`crates/blubber-core/src/proofs/preservation.rs`](crates/blubber-core/src/proofs/preservation.rs) (`lemma_splice_region_preserves_valid` and `lemma_splice_indexed_preserves_valid`) directly wired to `splice_region` and `splice_indexed`, with concrete non-vacuity witnesses: valid ancestor offset tables and valid replacement bytes always yield a valid post-splice account for unbounded byte lengths (`<= u32::MAX`) and depth `<= MAX_DEPTH` (`16`). See [`#production-proofs-and-bounds`](#production-proofs-and-bounds).
- **Verified 16-byte headers and `ChunkedList`** - Verus checks header parsing, init, tombstones, CPI locks and `edit_gen`, plus `ChunkedList` outer/inner directories (2-byte `u16` and bit-15 `u32` fallback) and chunk-batched UTF-8 validation.
- **Verified `PagedMap` and sorted batch ops** - Verus checks inline roots, cycle-free B+tree pages (height 1 to 4), zero-heap leaf compaction, splits, `O(log n)` checked lookups, sorted batch merge/remove (`map_ops`) and disjoint index checks (`disjoint`). `open_path_checked` checks only the traversed root-to-leaf path; `open_verified` checks all `n` entries globally.
- **Bounded model checking across 102 Kani harnesses** - 102 Kani harnesses check finite harness widths and unwind bounds across 6 modules (`arithmetic`, `codecs`, `derive`, `envelope`, `error_codes`, `splice`). See [`#model-checking`](#model-checking).
- **In-place edits, rent settlement, growth caps, schema identity, codegen and TypeScript E2E** - Native host suites, Miri (Stacked and Tree Borrows), SBF v3 and v0 stack checks, Mollusk runtime suites, `cargo-mutants`, fuzz replay and live LiteSVM TypeScript E2E exercise these paths. See [`#native-exhaustive-and-runtime-testing`](#native-exhaustive-and-runtime-testing).

## Check the limits and rerun

A Verus theorem or Kani harness holds only inside its stated preconditions. Compiler lowering, solver soundness, Pinocchio and Solana runtime behaviour, proc-macro expansion and application authority checks sit outside the byte-engine proofs. Your program has to check application authority itself; see [`#trust-boundaries`](#trust-boundaries) and [`docs/trust-model.md#check-who-may-write`](docs/trust-model.md#check-who-may-write).

Every recorded result is tied to the pinned toolchain and inputs in [`#reproduce`](#reproduce) and [`benchmarks/CU.md#reproduce`](benchmarks/CU.md#reproduce). Run `python3 scripts/verify.py` (or `bash scripts/reproduce.sh`) with `dev`, `ci`, `verus`, `kani`, `miri`, `sbf`, `mutants` or `release-check`.

## Assurance boundary matrix (0.6.0)

| Surface | Verus (`--no-cheating --rlimit 60`) | Kani (CBMC) | Miri (Stacked and Tree) | Native and adversarial tests | SBF v3 and v0 stack and Mollusk |
| --- | --- | --- | --- | --- | --- |
| `blubber-core` (`envelope`, `splice` + wired `preservation.rs`, `moves`, `chunked_list`, `paged_map`, `map_ops`, `disjoint`, `utf8`, `search`, `words`, `encode`, `arithmetic`, `error`) | Yes (669 verified items, 0 errors: no-write-on-error, exact byte frames, unbounded `splice` preservation, `ChunkedList`, `PagedMap`, header & CPI lock) | `arithmetic`, `error_codes`, `envelope`, `splice` | Yes (`--lib`, `foundations`, `chunked_list`, `paged_map`, `search_map_ops`, `splice_preservation`, `splice`, `words`) | Yes (`crates/blubber-core/tests/`, `tests/fuzz-replay/`) | Yes (`<= 3,840 B` on v3 and v0) |
| `blubber` `&mut [u8]` traits, collections, handles, transforms (`Schema`, `Account`, `Fixed`/`PodFixed`/`Key`, `FlatList`, `ChunkedList`, `FlatMap`, `PagedMap`, `FlatSet`, `PagedSet`, `EnumMut`, `transform_in_place`; 0 external `copy_within`) | Routes all variable shifts, chunked lists, paged maps, sorted batches and disjoint checks through verified `blubber-core` | `codecs`, `derive`, `envelope`, `splice` (102 harnesses total) | Yes (6-shard Stacked + Tree Borrows) | Yes (`traits_identity`, `handles_collections`, `derive_e2e`, `guard`, `ts_parity`) | Yes (8 runtime Mollusk suites on v3 + `schema_export` driving codegen/LiteSVM; `.text` and all 22 headline SBF v3 CU ceilings locked and enforced) |
| `blubber::pinocchio` & `blubber::guard` (`create`, `account()`, `authorize`, `grow`, `edit`, `cpi_locked`, `trim`, `close`, `edit_pair`, `entrypoint!`) | Header lock/tombstone/parse verified in `envelope` (runtime SDK boundary itself unverified) | No | Host slice/guard paths (`pinocchio`, `guard`) | Unit and Mollusk suites (`pinocchio_lifecycle`, `quickstart`, `tour`, `policy`) | Yes (4 headline ELFs stack-checked on v3 & v0 + 3 extra ELFs on v3; 8 runtime Mollusk suites on v3; v0 smoke Mollusk in `sbf smoke`) |
| `blubber-derive` (`#[blubber::account]`, `#[blubber::record]`, `#[blubber::record(fixed[, padded])]`, `#[blubber::newtype]`) | No (compile-time layout assertions emitted per expansion) | `derive` | Host expanded tests (`derive_e2e`) | Compile-fail UI, consumer and runtime suites | Yes (`stack-matrix-16-wide`) |
| `clients/typescript` (`blubber-client`, `< 12 KiB` gz core, `< 2 KiB` gz `kit`/`json`) and `tools/blubber-codegen` | No | No | No | Cross-language vectors (`identity-vectors.json`, `codec-vectors.json`), Codama, `tsc` + Node roundtrip | Live `blubber_quickstart.so` + `blubber_demo.so` LiteSVM E2E (`BLUBBER_REQUIRE_LITESVM=1`) |

## Production proofs and bounds

Verus checks the production `crates/blubber-core` executable bodies directly under `--no-cheating --rlimit 60` (0 local `external_body`, `assume` or `admit`, `no_unwind` on verified entry points). `scripts/verify.py verus` also runs two live negative canaries (`false_canary` asserting `1 == 2`, and `cheat_canary` using `#[verifier::external_body]`) confirming that both fail verification.

- **16-byte account header (`envelope.rs`)** - Proves exact if-and-only-if acceptance and error ordering for `parse_header`, `init_header`, `set_cpi_lock`, `clear_cpi_lock`, `write_tombstone` and `bump_edit_gen`, with zero writes on `Err` and exact byte-frame preservation outside modified header bytes.
- **Directional byte mover (`moves.rs`)** - Copies overlapping byte ranges with no heap allocation and no `unsafe`, proving exact destination bytes, outside-range preservation and panic-free execution in both directions.
- **Unified `splice` + end-to-end preservation (`splice.rs` + `proofs/preservation.rs`)** - Proves `preflight_dir_runs`, `splice_reserve`, `splice_region`, `splice_indexed_reserve` and `splice_indexed` never unwind, leave `used_len` and `var` byte-for-byte unchanged on `Err`, and directly wires `lemma_splice_region_preserves_valid` and `lemma_splice_indexed_preserves_valid` to prove unbounded-depth (`<= MAX_DEPTH`), unbounded-length (`<= u32::MAX`) schema-validity preservation, backed by concrete non-vacuity witnesses.
- **Chunked lists (`chunked_list.rs`)** - Proves outer `(cum_items, end)` and inner `u16` / bit-15 `u32` directory validation, lookup, push, replace, remove, chunk splitting, and chunk-batched UTF-8 validation (`utf8.rs`).
- **Paged B+tree maps and sets (`paged_map.rs`)** - Proves inline-root and level-stratified height `1..=4` B+tree invariants, cycle-freedom via strict level decrement, backward payload allocation (`12 <= free_lo <= free_hi <= P`), zero-heap in-page compaction, splits, `upsert`/`remove`, and `O(log n)` path-checked lookup soundness.
- **Batch map ops and disjoint indexing (`map_ops.rs`, `disjoint.rs`, `search.rs`)** - Proves sorted-key preservation and zero-write-on-error for `remove_sorted_fixed_entries` and `merge_sorted_fixed_entries`, pairwise non-overlap for `check_disjoint_indices`, and register-cached 64-bit key comparison.
- **No bypasses** - `scripts/verify.py` enforces `#![forbid(unsafe_code)]` on every Blubber crate root, `0` `copy_within` calls outside `crates/blubber-core/`, `0` legacy files or symbols, and live wiring of `proofs/preservation.rs`.

### Model checking

The **102 Kani harnesses** live in [`verification/kani/src/`](verification/kani/src/) across 6 modules (`arithmetic`, `codecs`, `derive`, `envelope`, `error_codes`, `splice`). Bounds are explicit per harness, and Kani/CBMC run all default bounds, overflow, pointer, safety and unwinding checks. Timeout, exhausted memory, unknown or failed assertions fail the gate.

Kani checks full-width arithmetic, error code and offset rebasing, 16-byte header state transitions (including tombstones and CPI lock), fixed codecs (`bool`, canonical NaN `f32`/`f64`, `[T; N]` including constrained element arrays, `FixedOption`, fixed and variable keys), macro-expanded structs/enums/newtypes, `splice` with active offset-table and count patches, `get_disjoint_mut`, `ChunkedList`, and `PagedMap` transitions. Arbitrary-length variable data sits outside bounded model checking and is covered by Verus proofs, property tests and fuzzing.

### Native, exhaustive and runtime testing

Host integration suites cover every trait, handle, collection, transform, guard, Pinocchio helper and macro expansion across `crates/blubber-core/tests/` (`foundations`, `chunked_list`, `paged_map`, `search_map_ops`, `splice_preservation`, `moves`, `search`, `splice`, `utf8`, `words`, `program_error`), `crates/blubber/tests/` (`traits_identity`, `handles_collections`, `derive_e2e`, `pinocchio`, `guard`), and `tests/fuzz-replay/`.

Both Miri alias models run with strict provenance:

- `scripts/verify.py ci` runs focused Stacked Borrows Miri (`--lib` with `alloc,derive,pinocchio` plus `traits_identity`, `handles_collections`, `pinocchio`, `guard`, `derive_e2e`).
- `scripts/verify.py release-check` and `release.yml` run 6-shard full Miri across Stacked Borrows and Tree Borrows covering all `blubber` and `blubber-core` suites.

Runtime fixtures build 7 real SBF programs: 4 headline programs on both SBF v3 and v0 (`blubber-quickstart`, `blubber-demo`, `borrow-resize`, `stack-matrix-16-wide`) plus 3 additional programs on SBF v3 (`cu-fixture`, `cu-fixture-enums`, `policy`).

`scripts/verify.py sbf` checks unstripped `.stack_sizes` and `.text` ceilings against [`benchmarks/budgets.toml`](benchmarks/budgets.toml) (`<= 3,840 B` stack frame hard-enforced on both v3 and v0, plus a deliberate stack-overflow check and a thin-LTO consumer canary), runs the 8 runtime Mollusk suites on v3 (`enums`, `identity`, `pinocchio_lifecycle`, `policy`, `quickstart`, `schema_digest`, `stack_matrix`, `tour`, with `schema_export` driving codegen + LiteSVM E2E), and enforces all 22 locked SBF v3 headline CU ceilings (+5% headroom). `scripts/verify.py sbf smoke` runs the quick v0 and v3 smoke Mollusk checks.

`cargo-mutants` runs in `scripts/verify.py ci` (`--in-diff` against `HEAD~1`, excluding SBF-only Pinocchio adapter files), `scripts/verify.py release-check` (boundary mutation gate), and `nightly.yml`. Exemptions in [`mutants-exemptions.toml`](mutants-exemptions.toml) are capped at 25 entries and fail immediately if caught by tests or drifted to zero matches.

Live end-to-end TypeScript verification exports real Rust `Account::EXPORT` metadata via `blubber::export_schema_json`, runs `blubber-codegen --kit`, imports the generated schema module, and executes live transactions against compiled `blubber_quickstart.so` and `blubber_demo.so` in LiteSVM with `BLUBBER_REQUIRE_LITESVM=1` (0 skipped) while asserting `blubber-client` bundle ceilings (`dist/index.js` `< 12 KiB` gz, `kit.js` `< 2 KiB` gz, `json.js` `< 2 KiB` gz).

### Encoders and initialisation

Account initialisation (`T::init` and `pinocchio::create`) measures the complete input before writing, checks capacity and header preconditions, writes fixed fields directly and encodes variable collections canonically, and rejects pre-initialised or tombstoned buffers (`AlreadyInitialized` / `Closed`). Built-in codecs and sealed traits are checked across unit suites, `traits_identity`, `derive_e2e` and Kani harnesses.

## Trust boundaries

| Boundary | Assumption and evidence limit |
| --- | --- |
| Rust, `core`, `alloc` | Correct safe slice, integer, UTF-8 and fallible allocation contracts, borrowing and panic semantics. |
| Verus, `vstd`, SMT | Correct verifier, erasure and solver plus the pinned primitive contracts. Production source is checked under `--no-cheating --rlimit 60` with two live failing canaries. |
| `rustc`, LLVM, SBF tools | Correct macro expansion, compilation and lowering. Digests bind source and ELFs; machine code is not proved. |
| Kani, CBMC | Correct symbolic execution and solver within each harness's explicit width and unwind bound. |
| Pinocchio `AccountView` guards | Genuine runtime memory, borrow exclusion, resize and close/lamport APIs under Pinocchio 0.12's `RuntimeAccount.padding` entrypoint ABI (see [`SPEC.md#pinocchio-012-runtimeaccountpadding-abi`](SPEC.md#pinocchio-012-runtimeaccountpadding-abi)). |
| Solana runtime, System Program | Correct CPI and borrow enforcement, rent, growth caps and transaction rollback in the pinned runtime setup. |
| Application handler | Semantic field selection, application authority checks before growth, error propagation with `?`, and choosing `open_verified` / `open_path_checked` when bytes may come from untrusted writers. |

## Corrupted-byte QA evidence

Host corrupt-byte and validate-before-write checks run on every test run in [`crates/blubber/tests/handles_collections.rs`](crates/blubber/tests/handles_collections.rs), [`crates/blubber-core/tests/`](crates/blubber-core/tests/) and [`tests/fuzz-replay/`](tests/fuzz-replay/), while continuous libFuzzer runs (`validate` and `edit`) execute asynchronously in `nightly.yml`; see [`fuzz/README.md#choose-a-target`](fuzz/README.md#choose-a-target).

## Pinned toolchain

| Component | Version and setup |
| --- | --- |
| Host Rust | 1.100.0 |
| Minimum supported Rust | 1.89.0, edition 2021 (raising MSRV is a minor version change, never a patch release) |
| Verus | 0.2026.10.18.7d82994, commit `7d829946231d6413a398f6e4160cdfe951261dad`, isolated Rust 1.99.1 |
| `vstd` | 0.0.0-2026-10-18-0147, default features disabled |
| Kani and CBMC | 0.68.0 and 6.11.0, nightly-2026-08-21 |
| Miri | nightly-2025-12-08, Stacked Borrows and Tree Borrows, strict provenance |
| SBF | `cargo-build-sbf` 4.0.0, `platform-tools` v1.53, LLVM 20.1.7, SBF v3 and v0 (max stack frame `<= 3,840 B` on checked v3 and v0 builds) |
| Runtime | Mollusk and `mollusk-svm-bencher` 0.17.1, Agave 4.4.1 |
| Account runtime SDK | Pinocchio 0.12.0 with `copy`, `account-view` and `instruction-view` 3.x, `pinocchio-system` 0.7.0 |
| Fuzz | `cargo-fuzz` 0.12.0, `libfuzzer-sys` 0.4.13, Rust `nightly-2025-12-08` |

The published crates (`blubber`, `blubber-core`, `blubber-derive`) use caret requirements for every external versioned dependency except `vstd` in `blubber-core` (pinned with `=`) and inter-crate workspace library dependencies (pinned with `=`).

## Reproduce

Put the pinned tools above on `PATH` and run these commands from the repository root via [`scripts/verify.py`](scripts/verify.py) or [`scripts/reproduce.sh`](scripts/reproduce.sh):

| Evidence | Command |
| --- | --- |
| Inner loop (static checks, fmt, clippy, host tests, TypeScript) | `python3 scripts/verify.py dev` |
| PR and push CI (matrix, MSRV, codegen, Verus, SBF v3 and v0, live LiteSVM TS E2E, diff mutants, focused Miri) | `python3 scripts/verify.py ci` |
| Rustdoc (`-D warnings`) and compiling doc examples | `bash scripts/reproduce.sh docs && cargo test -p blubber-doc-examples --doc` |
| Production core (`blubber-core`) Verus proof (669 items) and negative canaries | `python3 scripts/verify.py verus` |
| Bounded Kani model-checking harnesses (102 harnesses) | `python3 scripts/verify.py kani --no-cache` |
| 6-shard full Miri (Stacked and Tree Borrows) | `python3 scripts/verify.py miri --full --no-cache` |
| SBF v3 and v0 `.stack_sizes <= 3,840 B`, stack-overflow and thin-LTO checks, 8 runtime Mollusk suites and CU bench | `python3 scripts/verify.py sbf` (`sbf smoke` for a quick smoke check) |
| Mutation testing and `mutants-exemptions.toml` | `python3 scripts/verify.py mutants [--boundary]` |
| Cold full release gate (runs every lane `--no-cache`, export dry-run and writes `crates.json`) | `python3 scripts/verify.py release-check --no-cache` |
| TypeScript client tests and package lint | `(cd clients/typescript && npm ci --ignore-scripts && npm test && npm run lint:pkg)` |

Public CI runs fast PR jobs in `ci.yml` (`rust`, `typescript`, `codegen`, `sbf-smoke` and `verus`), full-file mutation sweeps and continuous fuzzing in `nightly.yml`, and `cargo-deny` plus `npm audit` in `security.yml`.

The broader local and release lanes - full SBF v3 and v0, 8 runtime Mollusk suites, live LiteSVM TypeScript E2E, diff and boundary mutants, focused and 6-shard Miri, and all 102 Kani harnesses - run via `scripts/verify.py ci` and `release-check`.

On `v*.*.*` tags, `release.yml` checks [`verification/results/release/crates.json`](verification/results/release/crates.json), runs 6-shard full Miri and all 102 Kani harnesses, checks docs and links, and publishes `blubber-core`, `blubber-derive` and `blubber` via crates.io OIDC Trusted Publishing. Separate release workflows handle `blubber-client` in `release-npm.yml` and `blubber-codegen` in `release-codegen.yml`.

The three published library crates exclude tests and Kani helper modules. Program, test, benchmark, fuzz, tooling and verification crates are unpublished.
