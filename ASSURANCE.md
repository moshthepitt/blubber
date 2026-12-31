# Assurance

This file maps Blubber `0.8.1`'s formal proofs and automated verification gates in [`scripts/verify.py`](scripts/verify.py) to exact commands, and states cleanly where each layer's guarantees begin and end. For binary layouts and runtime contracts, see [`SPEC.md#find-a-contract`](SPEC.md#find-a-contract).

`blubber-core` is the allocation-free byte engine underneath `blubber` (every schema compiles straight to static Rust calls with no runtime layout interpreter). [Verus](https://github.com/verus-lang/verus) checks `blubber-core` (`699` verified items) and the stateless `#[blubber::account(verus)]` consumer crate `tests/verus-consumer` (`128` verified items) under `--no-cheating --rlimit 60`: **827 verified items total**, `0` errors, `0` skipped proofs, `0` `assume`, `0` `admit`, `0` local `external_body`. [Kani](https://github.com/model-checking/kani) runs **37 bounded model-checking harnesses** (`0` failures, after pruning 63 harnesses superseded by unbounded Verus proofs), and Miri checks aliasing and strict provenance across 6 shards under both Stacked Borrows and Tree Borrows. Every Blubber crate root enforces `#![forbid(unsafe_code)]`, and `scripts/verify.py` enforces `0` `copy_within` calls outside `crates/blubber-core/`.

## Assurance boundary matrix (0.8.1)

| Surface | Verus (`--no-cheating`) | Kani (CBMC) | Miri (Stacked & Tree) | Host & fuzz | SBF v3/v0 & Mollusk |
| --- | --- | --- | --- | --- | --- |
| `blubber-core` | 699 items, 0 errors, 0 skipped | `error_codes`, `splice` (boundary checks) | Unit & 8 core suites (incl. `codecs_and_transforms`, `chunked_list`, `splice`) | Unit + `codecs_and_transforms` + fuzz replay | `<= 1,664 B` headline (`<= 3,840 B` gate, v3 & v0) |
| `blubber` slices, collections, transforms & rent maths | Core codecs, envelope, transforms, strided ops, chunked framing & rent maths in `blubber-core` | `codecs`, `splice`, `error_codes` (37 harnesses total) | 6-shard full suite | `traits_identity`, `handles_collections`, `derive_e2e`, `guard`, `ts_parity`, `regressions` | 8 Mollusk suites + 22 CU ceilings |
| `blubber::pinocchio` & `blubber::guard` | Header, lock, `transform` & `rent_math` proved in `blubber-core` (Pinocchio syscalls outside Verus) | No | Host slice/guard paths | Unit + Mollusk suites | 4 ELFs v3 & v0 + 3 ELFs v3 |
| `blubber-derive` (`account`/`record`/`newtype` + `verus`) | 128 consumer proof items (`tests/verus-consumer`) | `derive` harnesses | Expanded tests | Compile-fail UI + runtime + wire parity | `stack-matrix-16-wide` |
| `blubber-client` & `blubber-codegen` | No | No | No | `36/36` TS tests, 250-case fuzz, parity, Codama | 3 live LiteSVM E2E (`BLUBBER_REQUIRE_LITESVM=1`) |

*Core Verus modules: `envelope`, `codec`, `transform`, `rent_math`, `struct_dir`, `strided`, `splice` + `proofs/preservation.rs`, `moves`, `chunked_list`, `map_ops`, `disjoint`, `utf8`, `search`, `words`, `encode`, `arithmetic`, `error`. Kani modules: `codecs`, `derive`, `error_codes`, `splice` in [`verification/kani/src/`](verification/kani/src/).*

<a id="find-a-claim"></a>
## Production proofs and bounds

Verus verifies the production `crates/blubber-core` executable bodies and `tests/verus-consumer` directly under `--no-cheating --rlimit 60` (`827` verified items total, `0` errors, `0` skipped, `0` local `external_body`, `assume` or `admit`, `no_unwind` on verified entry points). `python3 scripts/verify.py verus` also executes two live negative canaries (`false_canary` asserting `1 == 2`, and `cheat_canary` using `#[verifier::external_body]`) and fails if either passes.

- **16-byte account header (`envelope.rs`)**: Proves exact if-and-only-if acceptance and error precedence for `parse_header`, `init_header`, `commit_edit_header`, `set_cpi_lock`, `clear_cpi_lock`, `write_tombstone` and `bump_edit_gen`, with zero writes on `Err`, header re-checks before clearing any CPI lock, and exact byte-frame preservation outside modified bytes.
- **Verified codecs & stateless Verus wire traits (`codec.rs` + `tests/verus-consumer`)**: Proves unaligned LE primitives, canonical NaN `f32`/`f64`, `WireAddress`, `FixedOption<T>`, and offset-indexed `WireFixed` / `WireKey` traits (`no_unwind`), backing opt-in `#[blubber::account(verus)]`, `#[blubber::record(fixed, verus)]`, and `#[blubber::newtype(verus)]` with `128` consumer proof items verifying direct `&mut [u8]` account transitions with zero mirror structs.
- **Stale-byte-proof migrations & surplus-safe rent maths (`transform.rs`, `rent_math.rs`)**: Proves zero-filling of `[16..new_fixed_bytes)` and trailing spare bytes, rejection of tombstones/`FLAG_CLOSED`/`FLAG_CPI_LOCK`, discriminator-last publication, and `u64` `funded_lamports` refund caps that keep unsolicited SOL or CPI deposits from being siphoned on `trim`.
- **Single-call `vstd`-verified mover & struct directory (`moves.rs`, `struct_dir.rs`)**: `move_bytes` checks all source, destination and `u32` bounds before delegating to `vstd`-verified `slice::copy_within` (zero `unsafe`, zero heap), and `struct_dir` proves `sol_memmove`-backed field parking (replacing quadratic suffix rotation) with exact outside-range frame preservation and zero writes on `Err`.
- **Unified `splice` & unbounded preservation (`splice.rs` + [`proofs/preservation.rs`](crates/blubber-core/src/proofs/preservation.rs))**: Proves narrow `u16` and wide `u32` directory runs, `preflight_dir_runs`, `patch_dir_runs`, `splice_reserve`, `splice_region` and `splice_indexed` never unwind and leave `used_len` and `var` untouched on `Err`. Directly wires `lemma_splice_region_preserves_valid` and `lemma_splice_indexed_preserves_valid` (with non-vacuity witnesses) to prove unbounded-depth (`<= MAX_DEPTH = 16`), unbounded-length (`<= u32::MAX`) schema-validity preservation across `splice`.
- **Unified `B = 32` chunked engine (`chunked_list.rs`, `utf8.rs`)**: Backs variable `List<T>`, variable `Map<K, V>`, and `Set<Str>`. Proves outer `(cum_items, byte_end)` and inner `u16` / bit-15 `u32` directory validation, lookup, `reserve_push_item`, `reserve_replace_chunk_item`, `reserve_insert_item_at`, `remove_chunk_item`, `remove_item`, `widen_chunk_in_place`, `narrow_chunk_in_place`, `preflight_widen_chunk`, `preflight_narrow_chunk`, chunk splitting, chunk-batched UTF-8 checks (`validate_utf8_u16_boundaries`), and full 2-layer item-preservation framing (`lemma_chunk_frame`) across every mutator.
- **Canonical strided collections, sorted batch ops & word primitives (`strided.rs`, `map_ops.rs`, `disjoint.rs`, `search.rs`, `words.rs`, `encode.rs`, `arithmetic.rs`, `error.rs`)**: Proves canonical wire-key strided `List`/`Map`/`Set` operations, sorted-key preservation and zero-write-on-error for `remove_sorted_fixed_entries`, duplicate-index rejection for `check_disjoint_indices`, lexicographic key comparisons, checked arithmetic, and exact error-offset rebasing across all 33 contiguous `ErrorKind` variants (`0xB101..=0xB121`).
- **Static invariants**: `scripts/verify.py` enforces `#![forbid(unsafe_code)]` on every Blubber crate root, `0` `copy_within` calls outside `crates/blubber-core/`, `0` legacy files/symbols, `0` `#[allow(dead_code)]` suppressions in core/runtime/model, and live wiring of `proofs/preservation.rs`.

### Model checking

The **37 Kani harnesses** (`0` failures) in [`verification/kani/src/`](verification/kani/src/) run CBMC bounds, overflow, pointer, safety and unwind checks over finite-width surfaces complementing Verus: fixed codecs (`bool`, canonical NaN `f32`/`f64`, `[T; N]`, `FixedOption`, keys), macro-expanded structs/enums/newtypes (`derive`), error-code/offset rebasing, `splice`, `get_disjoint_mut`, chunked widen/insert, and unified `Map<Str, u64>`, `Map<Str, Str>`, and `Set<Str>` ordering. Timeout, OOM or unknown results fail the gate. Unbounded lengths and depths are proved in Verus and exercised by property tests and fuzzing.

### Native, exhaustive and runtime testing

- **Host & corrupt-byte tests:** Integration suites in [`crates/blubber-core/tests/`](crates/blubber-core/tests/), [`crates/blubber/tests/`](crates/blubber/tests/) and [`tests/fuzz-replay/`](tests/fuzz-replay/) test every trait, unified collection, migration, guard, Pinocchio helper, `regressions` and corrupt-byte path. Continuous libFuzzer (`validate` and `edit`) runs in `nightly.yml` sharing the exact `tests/fuzz-replay` oracle; see [`fuzz/README.md#choose-a-target`](fuzz/README.md#choose-a-target).
- **Miri (strict provenance):** `verify.py ci` runs focused Stacked Borrows Miri; `verify.py release-check` and `release.yml` run the 6-shard full Miri suite under both Stacked Borrows and Tree Borrows.
- **SBF stack, `.text` & Mollusk:** Builds 7 SBF programs (4 on v3 & v0: `blubber-quickstart`, `blubber-demo`, `borrow-resize`, `stack-matrix-16-wide`; 3 on v3: `cu-fixture`, `cu-fixture-enums`, `policy`). Headline programs stay at `<= 1,664 B` peak stack frame (hard gate `<= 3,840 B` on both v3 and v0; thin-LTO `blubber-quickstart` canary `640 B`, plus negative stack-overflow canary). `verify.py sbf` checks unstripped `.stack_sizes`, `.text` ceilings, 8 Mollusk v3 runtime suites, and all 22 CU ceilings in [`benchmarks/budgets.toml`](benchmarks/budgets.toml).
- **Mutation testing:** `cargo-mutants` runs `--in-diff` in `ci`, boundary sweeps in `release-check` (`46` caught, `1` exempted), and full-file sweeps in `nightly.yml`. [`mutants-exemptions.toml`](mutants-exemptions.toml) holds `5` active entries (`1` in `codecs.rs`, `4` in `schema.rs`; hard cap `25`) and fails immediately if any exempted mutant is caught or drifts.
- **TypeScript & LiteSVM E2E:** Exports Rust `Account::EXPORT` and standalone types via `blubber::export_schema_json` / `export_schema_json_with_types`, runs `blubber-codegen --kit`, passes `36/36` TypeScript tests (Rust-to-TS parity vectors, 250-case fuzz roundtrips, standalone schema codecs, `kitInstruction`, Codama checks, and 3 live LiteSVM E2E tests against `blubber_quickstart.so` and `blubber_demo.so` with `BLUBBER_REQUIRE_LITESVM=1`), enforces bundle ceilings (`dist/index.js <= 10,240 B` / `10 KiB` gzipped; `kit.js` and `json.js <= 2,048 B` / `2 KiB` gzipped), and passes `publint --strict` + `attw --pack --profile esm-only`.

### Encoders and initialisation

Account initialisation (`T::init` and `pinocchio::create`) measures the complete input before writing, checks capacity and header preconditions, writes fixed fields directly and encodes unified collections canonically, and rejects pre-initialised or closed buffers (`AlreadyInitialized` / `Closed`).

## Trust boundaries

A Verus theorem or Kani harness holds inside its stated preconditions. Your program owns its application authority rules inside `pinocchio::open`'s mandatory auth closure; see [`docs/trust-model.md#choose-an-open-mode`](docs/trust-model.md#choose-an-open-mode).

| Boundary | Scope and evidence limit |
| --- | --- |
| Rust, `core`, `alloc` | Safe slice, integer, UTF-8, fallible allocation, borrow and panic semantics. |
| Verus, `vstd`, SMT | Verifier, erasure, Z3 solver and pinned primitive contracts (`--no-cheating --rlimit 60` + 2 live negative canaries). |
| `rustc`, LLVM, SBF tools | Macro expansion, compilation and lowering; digests bind source and ELFs, machine code itself is not proved. |
| Kani, CBMC | Symbolic execution and solver within each harness's explicit width and unwind bound. |
| Pinocchio `AccountView` | Runtime memory, borrow exclusion, resize and close/lamport APIs under Pinocchio 0.12's `RuntimeAccount.padding` ABI ([`SPEC.md#pinocchio-012-runtimeaccountpadding-abi`](SPEC.md#pinocchio-012-runtimeaccountpadding-abi)). |
| Solana runtime & System | CPI/borrow enforcement, rent, 10 KiB growth caps and atomic transaction rollback. |
| Application handler | Authority checks inside `pinocchio::open`, `?` error propagation, and calling `verify` on untrusted bytes. |

## Pinned toolchain

| Component | Version and setup |
| --- | --- |
| Host Rust / MSRV | 1.100.0 host; MSRV 1.89.0, edition 2021 (raising MSRV is a minor version change) |
| Verus / `vstd` | Verus `0.2026.10.18.7d82994` (`7d829946231d6413a398f6e4160cdfe951261dad`, Rust 1.99.1); `vstd` `=0.0.0-2026-10-18-0147` (`no-default-features`) |
| Kani / CBMC | 0.68.0 / 6.11.0, `nightly-2026-08-21` |
| Miri / Fuzz | `nightly-2025-12-08` (Stacked & Tree Borrows, strict provenance); `cargo-fuzz` 0.12.0, `libfuzzer-sys` 0.4.13 |
| SBF / Runtime | `cargo-build-sbf` 4.0.0, `platform-tools` v1.53 (LLVM 20.1.7), SBF v3 & v0 (`<= 3,840 B` stack); Mollusk 0.17.1, Agave 4.4.1 |
| Pinocchio SDK | Pinocchio 0.12.0 (`copy`, `account-view` / `instruction-view` 3.x), `pinocchio-system` 0.7.0 |

Published crates (`blubber`, `blubber-core`, `blubber-derive`) use caret requirements for external deps except `vstd` (`=`) and inter-crate workspace deps (`=`), and exclude tests and Kani modules.

## Reproduce

Run from the repository root with the pinned tools on `PATH` (see [`benchmarks/CU.md#reproduce`](benchmarks/CU.md#reproduce) for direct CU benches):

| Evidence | Command |
| --- | --- |
| Inner loop (static checks, fmt, clippy, host tests, TypeScript) | `python3 scripts/verify.py dev` |
| PR & push CI (matrix, MSRV, codegen, Verus, SBF v3/v0, LiteSVM TS E2E, diff mutants, focused Miri) | `python3 scripts/verify.py ci` |
| Rustdoc (`-D warnings`) & doc examples | `RUSTDOCFLAGS="-D warnings" cargo doc --no-deps --workspace --all-features --locked && cargo test -p blubber-doc-examples --doc --locked` |
| Verus proofs (827 items: 699 core + 128 consumer) & negative canaries | `python3 scripts/verify.py verus` |
| Bounded Kani harnesses (37 harnesses) | `python3 scripts/verify.py kani --no-cache` |
| 6-shard full Miri (Stacked & Tree Borrows) | `python3 scripts/verify.py miri --full --no-cache` |
| SBF v3/v0 stack, `.text`, 8 Mollusk suites & 22 CU budgets | `python3 scripts/verify.py sbf` (`sbf smoke` for quick check) |
| Mutation testing & `mutants-exemptions.toml` | `python3 scripts/verify.py mutants [--boundary]` |
| Full cold release gate & receipt | `python3 scripts/verify.py release-check --no-cache` |
| TypeScript client tests (36/36) & package lint (`publint --strict` + `attw`) | `(cd clients/typescript && npm ci --ignore-scripts && npm test && npm run lint:pkg)` |

Public CI runs `ci.yml` (`rust`, `typescript`, `codegen`, `sbf-smoke`, `verus`), `nightly.yml` (full-file mutants + continuous fuzzing) and `security.yml` (`cargo-deny` + `npm audit`). On `v*.*.*` tags, `release.yml` verifies [`verification/results/release/crates.json`](verification/results/release/crates.json), runs 6-shard Miri and all 37 Kani harnesses, checks docs/links, and publishes `blubber-core`, `blubber-derive` and `blubber` via OIDC Trusted Publishing (`release-npm.yml` and `release-codegen.yml` publish `blubber-client` and `blubber-codegen`).
