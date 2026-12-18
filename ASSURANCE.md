# Assurance

## Use this assurance record

This file maps Blubber's assurance claims to their automated gate records and states where that evidence stops. Every claim below is checked directly by [`scripts/verify.py`](scripts/verify.py) or public CI workflows. For the wire and runtime rules themselves, see [`SPEC.md#find-a-contract`](SPEC.md#find-a-contract).

`blubber-core` is the low-level, allocation-free byte-moving and validation crate underneath `blubber`. [Verus](https://github.com/verus-lang/verus) checks `blubber-core` under `--no-cheating` with 762 verified items and 0 errors in the pinned run. Kani runs 100 bounded model-checking harnesses across `blubber-core`, codecs, derives and `v05_splice`. Miri checks Rust aliasing and pointer provenance on the host under both Stacked Borrows and Tree Borrows (Rust's two pointer-aliasing models).

A ground-truth model (`blubber-model`) is an independent owned implementation that computes expected values or bytes. A differential test feeds the same edits to the model and to production `&mut [u8]` sessions, then compares the results. SBF is Solana's on-chain bytecode target; SBF v3 is the primary target, and v0 stays supported for compatibility.

Every Blubber production, test and generated crate root enforces `#![forbid(unsafe_code)]`, and CI enforces `0` `copy_within` calls outside `crates/blubber-core/`. Dependencies and the comparison workspace sit outside those rules. There isn't an external audit yet; see [`SECURITY.md#external-review`](https://github.com/moshthepitt/blubber/blob/v0.5.0/SECURITY.md#external-review).

## Find a claim

- **Failed splices never panic or write partial bytes** - Verus checks all five functions in `blubber_core::splice` (`preflight_dir_runs`, `splice_reserve`, `splice_region`, `splice_indexed_reserve`, `splice_indexed`) for both checked and unchecked callers: they never panic or unwind, and on `Err` both `used_len` and the variable byte slice stay 100% unchanged. Because failed splices write zero bytes and `Drop` never mutates or resizes, Blubber never locks a handle after a failed edit. See [`#production-proofs-and-bounds`](#production-proofs-and-bounds).
- **Exact validation and untouched-byte bounds** - Verus proves exact format 1 acceptance (`validate(bytes)` accepts if and only if the independent format 1 specification holds), directional byte-move bounds, and exact splice placement - bytes outside the modified range and past `max(old_var_used, new_var_used)` stay unchanged. End-to-end schema-validity preservation across patched offset-table and count words in `splice` is checked by Kani (`v05_splice.rs`) and `blubber-model` differential tests (`v05_differential.rs`), not yet inside Verus itself. See [`#production-proofs-and-bounds`](#production-proofs-and-bounds).
- **Bounded typed widths and unwind limits** - 100 Kani harnesses check finite harness widths and unwind bounds across 8 modules (`arithmetic`, `derive_encode`, `error_codes`, `fixed_struct`, `leaf`, `map_key`, `tagged`, `v05_splice`). See [`#model-checking`](#model-checking).
- **In-place edits, rent settlement, growth caps, schema identity, codegen and TypeScript E2E** - Native suites, Miri (Stacked and Tree Borrows), SBF v3 and v0 stack/CU gates, 8 Mollusk runtime suites, `cargo-mutants`, fuzz replay and live LiteSVM TypeScript E2E exercise these paths. See [`#native-exhaustive-and-runtime-testing`](#native-exhaustive-and-runtime-testing).

## Check the limits and rerun

A Verus theorem or Kani harness holds only inside its stated preconditions. Compiler lowering, solver soundness, Pinocchio and Solana runtime behaviour, proc-macro expansion, custom codecs, writer history and application authority checks sit outside the byte-engine proofs. Your program has to check those itself; see [`#trust-boundaries`](#trust-boundaries) and [`docs/trust-model.md#use-raw-writes-or-custom-codecs`](docs/trust-model.md#use-raw-writes-or-custom-codecs).

Every recorded result is tied to the pinned toolchain and inputs in [`#reproduce`](#reproduce) and [`benchmarks/CU.md#reproduce`](benchmarks/CU.md#reproduce). Run `python3 scripts/verify.py` (or `bash scripts/reproduce.sh`) with `dev`, `ci`, `verus`, `kani`, `miri`, `sbf`, `mutants` or `release-check`.

## Assurance boundary matrix (v0.5.0)

| Surface | Verus (`--no-cheating`) | Kani (CBMC) | Miri (Stacked and Tree) | Model diff and adversarial tests | SBF v3 and v0 stack and Mollusk |
| --- | --- | --- | --- | --- | --- |
| `blubber-core` (`splice`, directional mover, unified `Layout::Flat`, `encode/{primitives,product,list,map}`, validation, UTF-8, search, spans, arithmetic) | Yes (762 verified items, 0 errors: no-write-on-error + exact splice/suffix/upper-tail bounds + exact `validate`) | `arithmetic`, `leaf`, `error_codes`, `map_key`, `v05_splice` | Yes (`--lib`, `splice`, `words`) | Yes (`blubber-model`, `v05_differential.rs`, `fuzz-replay`) | Yes (`<= 3,840 B` on v3 and v0) |
| `blubber` `&mut [u8]` split-borrow sessions (`split_fixed_mut`, `split_mut`, `write_migrated_slice`, `migrate_from_prefix`, `[T; N]`, `get_disjoint_mut<N>`, `extend`, `upsert`, `remove_sorted`, `extend_sorted`, `remove_if`; 0 external `copy_within`) | Routes all variable shifts through verified `blubber_core::splice` and `blubber_core::move_bytes` | `fixed_struct`, `tagged`, `derive_encode`, `v05_splice` (100 harnesses total) | Yes (6-shard Stacked + Tree Borrows) | Yes (`session_05.rs`, `primitives_05.rs`, `anchor_recipe_05.rs`, `v05_differential.rs`, `it/`) | Yes (22 headline v3 CU budgets + 8 Mollusk suites) |
| `blubber::pinocchio` (`create`, `read`, `edit`, `read_unchecked`, `edit_unchecked`, `migrate_prefix`, `migrate`, `trim`, `close`, `Grow::Spare`, `Payer`) | No (runtime boundary) | No | Host slice paths only | Unit and Mollusk suites (`pinocchio_lifecycle.rs`, `quickstart.rs`, `tour.rs`, `policy.rs`) | Yes (4 headline ELFs stack-checked on v3 & v0 + 3 extra ELFs on v3; full 8-suite Mollusk + 22 CU bench on v3; v0 smoke Mollusk in `sbf smoke`) |
| `blubber-derive` (`#[blubber::account]`, `#[blubber::record]`, `#[derive(Fixed)]`, multi-field tuple enums, `const META`) | No | `derive_encode`, `fixed_struct`, `tagged` | Host expanded tests | Compile-fail UI, consumer and runtime suites | Yes (`stack-matrix-16-wide`) |
| `clients/typescript` (`blubber-client`, `<= 8 KiB` gzipped core) and `tools/blubber-codegen` (exported schema IR) | No | No | No | Cross-language vectors (`identity-vectors.json`, `codec-vectors.json`), Codama, `tsc` + Node roundtrip | Live `blubber_quickstart.so` + `blubber_demo.so` LiteSVM E2E (`BLUBBER_REQUIRE_LITESVM=1`) |

## Production proofs and bounds

Verus checks the production `crates/blubber-core` executable bodies directly under `--no-cheating` (0 local `external_body`, `assume` or `admit`). `scripts/verify.py verus` also runs a deliberate failing test confirming that an unproven axiom fails verification.

- **Format 1 validation** - Independently specifies exact scalar widths, `bool` and UTF-8 domains, option tags, complete offset tables, strictly ordered map keys, fixed schema depth (`MAX_DEPTH = 16`) and recursive child validity. Proves `validate` accepts if and only if that specification holds.
- **Directional byte mover** - Copies bounded stack chunks without heap allocation or `unsafe`, and proves exact destination bytes, outside-range preservation and panic-free execution in both directions.
- **Unified `splice` functions** - Proves that `preflight_dir_runs`, `splice_reserve`, `splice_region`, `splice_indexed_reserve` and `splice_indexed` never panic or unwind, leave `used_len` and `var` byte-for-byte unchanged on `Err`, and place replacement, shifted suffix and upper-tail bytes (`p >= max(old_var_used, new_var_used)`) accurately on `Ok`. End-to-end schema-validity preservation across patched offset-table and count words in `splice` is checked by Kani (`v05_splice.rs`) and `blubber-model` differential tests (`v05_differential.rs`); the structural `nested_schema_join` lemma in `crates/blubber-core/src/proofs/preservation.rs` is standalone and not yet wired into `splice.rs`.
- **No bypasses** - `scripts/verify.py` enforces `#![forbid(unsafe_code)]` on every Blubber crate root and `0` `copy_within` calls outside `crates/blubber-core/`.

### Model checking

The 100 Kani harnesses live in [`verification/kani/src/`](verification/kani/src/) across 8 modules (`arithmetic`, `derive_encode`, `error_codes`, `fixed_struct`, `leaf`, `map_key`, `tagged`, `v05_splice`). Bounds are explicit per harness, and Kani/CBMC run all default bounds, overflow, pointer, safety and unwinding checks. Timeout, exhausted memory, unknown or failed assertions fail the gate.

Kani checks full-width arithmetic, map-key codecs and ordering, and float canonical-NaN rules (using two independent NaN checks: explicit IEEE-754 bit checks and CBMC's native `is_nan`). It also covers fixed derives, `[T; N]` (including `[bool; 3]`), `FixedOption`, equal-width and padded fixed enums, `#[blubber::schema]` variable enums, `#[blubber::record]` and bounded `v05_splice` transitions (`splice_region` with active offset-table and count patches, `splice_indexed_reserve` on `List<Str>`, rejecting overlapping ranges and `get_disjoint_mut`).

Arbitrary-length variable data sits outside bounded model checking and is covered by Verus proofs, differential property tests and fuzzing.

### Native, exhaustive and runtime testing

The independent `blubber-model` uses owned values and complete re-encoding, sharing no production move or offset-update algorithm. `crates/blubber/tests/v05_differential.rs`, `crates/blubber/tests/session_05.rs`, `crates/blubber/tests/primitives_05.rs`, `crates/blubber/tests/anchor_recipe_05.rs`, `crates/blubber/tests/it/` and `tests/fuzz-replay/` compare results, error kinds and offsets, used bytes and spare bytes against `blubber-model`.

Both Miri alias models run with strict provenance:

- `scripts/verify.py ci` runs focused Stacked Borrows Miri (`--lib` with `pinocchio`, `session_05`, `primitives_05`, `anchor_recipe_05`).
- `scripts/verify.py release-check` and `release.yml` run 6-shard full Miri across Stacked Borrows (`--lib` with `pinocchio`, `primitives_05`, and `map_ref_range_keys_first_last_exhaustive` in `it`) and Tree Borrows (`session_05`, `anchor_recipe_05`, and `blubber-core` `--lib`, `splice`, `words`).

Runtime fixtures build 7 real SBF programs: 4 headline programs on both SBF v3 and v0 (`blubber-quickstart`, `blubber-demo`, `borrow-resize`, `stack-matrix-16-wide`) plus 3 additional programs on SBF v3 (`cu-fixture`, `cu-fixture-enums`, `policy`).

`scripts/verify.py sbf` checks unstripped `.stack_sizes` and `.text` ELF sections against [`benchmarks/budgets.toml`](benchmarks/budgets.toml) (`<= 3,840 B` stack frame on both v3 and v0, plus a known stack-overflow test and a caller built with `lto = "thin"`). It then runs all 8 Mollusk test suites on v3 (`enums`, `identity`, `pinocchio_lifecycle`, `policy`, `quickstart`, `schema_digest`, `stack_matrix`, `tour`) and enforces all 22 headline SBF v3 CU ceilings locked to measured v0.5 + 5%. `scripts/verify.py sbf smoke` runs the quick v0 and v3 smoke Mollusk checks.

`cargo-mutants` runs in three places: `scripts/verify.py ci` runs `--in-diff` against `HEAD~1` (excluding SBF-only Pinocchio adapter files), `scripts/verify.py release-check` runs the boundary mutation gate, and `nightly.yml` rotates across 14 host-tested boundary and session files (`codecs.rs`, `identity.rs`, `meta.rs`, `product.rs`, `readers.rs`, `schema.rs`, `view.rs` and `session/*.rs`). Exemptions in [`mutants-exemptions.toml`](mutants-exemptions.toml) are capped at 25 entries, and `scripts/verify.py` and `nightly.yml` fail immediately if any exempted mutant is caught by tests or drifts to zero matches.

Live end-to-end TypeScript verification (`scripts/verify.py ci` and `release-check`) exports real Rust `AccountMeta` via `blubber::meta::export_schema_json`, runs `blubber-codegen --kit`, imports the generated schema module, and executes live transactions against compiled `blubber_quickstart.so` and `blubber_demo.so` in LiteSVM with `BLUBBER_REQUIRE_LITESVM=1` (0 skipped) while asserting `blubber-client`'s `dist/index.js` stays under 8,192 B gzipped.

### Encoders and initialisation

Account initialisation (`T::init` and `pinocchio::create`) measures the complete input before writing, checks capacity and header preconditions, writes fixed fields directly and encodes variable collections canonically, and rejects pre-initialised buffers with `ErrorKind::AlreadyInitialized`. Built-in codecs (`Fixed`, `[T; N]`, `FixedOption`, `MapKey`, `Schema`, `OwnedSchema`) are checked across `codecs`, `fixed_derive`, `schema_encode`, `identity`, `primitives_05` and Kani harnesses; custom handwritten codecs remain caller obligations.

## Trust boundaries

| Boundary | Assumption and evidence limit |
| --- | --- |
| Rust, `core`, `alloc` | Correct safe slice, integer, UTF-8 and fallible `Vec` contracts, borrowing and panic semantics. |
| Verus, `vstd`, SMT | Correct verifier, erasure and solver plus the pinned primitive contracts. Production source is checked under `--no-cheating` with a deliberate failing test. |
| `rustc`, LLVM, SBF tools | Correct macro expansion, compilation and lowering. Digests bind source and ELFs; machine code is not proved. |
| Kani, CBMC | Correct symbolic execution and solver within each inventoried width and unwind bound. |
| Pinocchio `AccountView` guards | Genuine runtime memory, borrow exclusion, resize and close/lamport APIs under Pinocchio 0.12's `RuntimeAccount.padding` entrypoint ABI (see [`SPEC.md#pinocchio-012-runtimeaccountpadding-abi`](SPEC.md#pinocchio-012-runtimeaccountpadding-abi)). |
| Solana runtime, System Program | Correct CPI and borrow enforcement, rent, growth caps and transaction rollback in the pinned runtime setup. |
| Schemas, custom codecs, application | Matching metadata and encoding, semantic field selection, application authority checks before growth, error propagation with `?` and valid writer history for unchecked loads. |

## Corrupted-byte QA evidence

Host corrupt-byte and validate-before-write checks run on every test run in [`crates/blubber/tests/session_05.rs`](crates/blubber/tests/session_05.rs), [`crates/blubber/tests/v05_differential.rs`](crates/blubber/tests/v05_differential.rs) and [`tests/fuzz-replay/`](tests/fuzz-replay/), while continuous libFuzzer runs (`validate` and `edit`) execute asynchronously in `nightly.yml`. Inputs are bounded to 65,536 bytes and 32 operations per root across 24 representative schemas up to depth 8 (plus corrupt-root `read`, `read_unchecked` and `edit_unchecked` checks); see [`fuzz/README.md#choose-a-target`](fuzz/README.md#choose-a-target).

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
| Inner loop (fmt, clippy, host tests, TypeScript) | `python3 scripts/verify.py dev` |
| PR and push CI (matrix, MSRV, codegen, Verus, SBF v3 and v0, live LiteSVM TS E2E, diff mutants, focused Miri) | `python3 scripts/verify.py ci` |
| Rustdoc (`-D warnings`) and compiling doc examples | `bash scripts/reproduce.sh docs && cargo test -p blubber-doc-examples --doc` |
| Production core (`blubber-core`) Verus proof and deliberate failing test | `python3 scripts/verify.py verus` |
| Bounded Kani model-checking harnesses (100 harnesses) | `python3 scripts/verify.py kani --no-cache` |
| 6-shard full Miri (Stacked and Tree Borrows) | `python3 scripts/verify.py miri --full --no-cache` |
| SBF v3 and v0 `.stack_sizes <= 3,840 B`, `.text`, stack-overflow and thin-LTO checks, 8 Mollusk suites and 22 CU budgets | `python3 scripts/verify.py sbf` (`sbf smoke` for a quick smoke check) |
| Mutation testing and `mutants-exemptions.toml` | `python3 scripts/verify.py mutants [--boundary]` |
| Cold full release gate (runs every lane `--no-cache`, export dry-run and writes `crates.json`) | `python3 scripts/verify.py release-check --no-cache` |
| TypeScript client tests and package lint | `(cd clients/typescript && npm ci --ignore-scripts && npm test && npm run lint:pkg)` |

Public CI runs five fast PR jobs in `ci.yml` (`rust`, `typescript`, `codegen`, `sbf-smoke` and `verus`), rotating mutation sweeps (14 files) and continuous fuzzing in `nightly.yml`, and `cargo-deny` plus `npm audit` in `security.yml`.

The broader local and release lanes - full SBF v3 and v0, 22 CU budgets, 8 Mollusk suites, live LiteSVM TypeScript E2E, diff and boundary mutants, focused and 6-shard Miri, and all 100 Kani harnesses - run via `scripts/verify.py ci` and `release-check`.

On `v*.*.*` tags, `release.yml` checks [`verification/results/release/crates.json`](verification/results/release/crates.json), runs 6-shard full Miri and all 100 Kani harnesses, checks docs and links, and publishes `blubber-core`, `blubber-derive` and `blubber` via crates.io OIDC Trusted Publishing. Separate release workflows handle `blubber-client` in `release-npm.yml` and `blubber-codegen` in `release-codegen.yml`.

The three published library crates exclude tests, `blubber-model` and Kani helper modules. `blubber-model` and the program, test, benchmark, fuzz, tooling and verification crates are unpublished.
