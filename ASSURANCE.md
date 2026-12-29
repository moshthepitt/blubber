# Assurance

This file maps Blubber `0.6.0`'s assurance claims to their automated verification gates in [`scripts/verify.py`](scripts/verify.py) and states where that evidence stops. For the binary layout and runtime contract, see [`SPEC.md#find-a-contract`](SPEC.md#find-a-contract).

`blubber-core` is the allocation-free byte engine underneath `blubber` (every schema compiles directly to static Rust calls, with no runtime layout interpreter). [Verus](https://github.com/verus-lang/verus) checks `blubber-core` under `--no-cheating --rlimit 60` with **669 verified items** and 0 errors, [Kani](https://github.com/model-checking/kani) runs **102 bounded model-checking harnesses**, and Miri checks aliasing and strict provenance under both Stacked Borrows and Tree Borrows. Every Blubber crate root enforces `#![forbid(unsafe_code)]`, and `scripts/verify.py` enforces `0` `copy_within` calls outside `crates/blubber-core/`. Dependencies and the comparison workspace sit outside those rules. There is no external audit yet; see [`SECURITY.md#external-review`](https://github.com/moshthepitt/blubber/blob/v0.6.0/SECURITY.md#external-review).

## Assurance boundary matrix (0.6.0)

| Surface | Verus (`--no-cheating`) | Kani (CBMC) | Miri (Stacked & Tree) | Host & fuzz | SBF v3/v0 & Mollusk |
| --- | --- | --- | --- | --- | --- |
| `blubber-core` | 669 items, 0 errors | 4 modules | All unit & integration | Unit + fuzz replay | `<= 3,840 B` stack (v3 & v0) |
| `blubber` slices, collections & transforms | Routes shifts/trees through `blubber-core` | 2 modules (102 total) | 6-shard full suite | `traits_identity`, `handles_collections`, `derive_e2e`, `guard`, `ts_parity` | 8 Mollusk suites + 22 CU ceilings |
| `blubber::pinocchio` & `blubber::guard` | Header/lock in `envelope` (SDK unverified) | No | Host slice/guard paths | Unit + Mollusk suites | 4 ELFs v3 & v0 + 3 ELFs v3 |
| `blubber-derive` | Compile-time layout assertions | `derive` | Expanded tests | Compile-fail UI + runtime | `stack-matrix-16-wide` |
| `blubber-client` & `blubber-codegen` | No | No | No | Parity vectors, Codama, `tsc` + Node | Live LiteSVM E2E (`BLUBBER_REQUIRE_LITESVM=1`) |

*Core modules covered: `envelope`, `splice` + `proofs/preservation.rs`, `moves`, `chunked_list`, `paged_map`, `map_ops`, `disjoint`, `utf8`, `search`, `words`, `encode`, `arithmetic`, `error`. Kani modules: `arithmetic`, `codecs`, `derive`, `envelope`, `error_codes`, `splice` in [`verification/kani/src/`](verification/kani/src/).*

<a id="find-a-claim"></a>
## Production proofs and bounds

Verus checks the production `crates/blubber-core` executable bodies directly under `--no-cheating --rlimit 60` (0 local `external_body`, `assume` or `admit`, `no_unwind` on verified entry points). `python3 scripts/verify.py verus` also runs two live negative canaries (`false_canary` asserting `1 == 2`, and `cheat_canary` using `#[verifier::external_body]`) to confirm both fail.

- **16-byte account header (`envelope.rs`)** — Proves exact if-and-only-if acceptance and error ordering for `parse_header`, `init_header`, `set_cpi_lock`, `clear_cpi_lock`, `write_tombstone` and `bump_edit_gen`, with zero writes on `Err` and exact byte-frame preservation outside modified bytes.
- **Directional byte mover (`moves.rs`)** — Overlap-safe byte shifting with zero heap and zero `unsafe`, proving exact destination bytes, outside-range preservation and panic-free execution in both directions.
- **Unified `splice` & unbounded preservation (`splice.rs` + [`proofs/preservation.rs`](crates/blubber-core/src/proofs/preservation.rs))** — Proves `preflight_dir_runs`, `splice_reserve`, `splice_region`, `splice_indexed_reserve` and `splice_indexed` never unwind and leave `used_len` and `var` unchanged on `Err` (so failed edits never lock a handle). Directly wires `lemma_splice_region_preserves_valid` and `lemma_splice_indexed_preserves_valid` (with non-vacuity witnesses) to prove unbounded-depth (`<= MAX_DEPTH = 16`), unbounded-length (`<= u32::MAX`) schema-validity preservation across `splice`.
- **Chunked lists (`chunked_list.rs`, `utf8.rs`)** — Proves outer `(cum_items, end)` and inner `u16` / bit-15 `u32` directory validation, lookup, push, replace, remove, chunk splitting and chunk-batched UTF-8 checks.
- **Paged B+tree maps and sets (`paged_map.rs`)** — Proves inline-root and height `1..=4` B+tree invariants, cycle freedom via strict level decrement, backward payload allocation (`12 <= free_lo <= free_hi <= P`), zero-heap compaction, splits, `upsert`/`remove`, and `O(log n)` path-checked lookup soundness (`open_path_checked` checks the traversed path; `open_verified` checks all `n` entries).
- **Sorted batch ops & disjoint indexing (`map_ops.rs`, `disjoint.rs`, `search.rs`)** — Proves sorted-key preservation and zero-write-on-error for `remove_sorted_fixed_entries` and `merge_sorted_fixed_entries`, pairwise non-overlap for `check_disjoint_indices`, and 64-bit key comparisons.
- **Static invariants** — `scripts/verify.py` enforces `#![forbid(unsafe_code)]` on every Blubber crate root, `0` `copy_within` calls outside `crates/blubber-core/`, `0` legacy files/symbols, and live wiring of `proofs/preservation.rs`.

### Model checking

The **102 Kani harnesses** in [`verification/kani/src/`](verification/kani/src/) run CBMC default bounds, overflow, pointer, safety and unwind checks across explicit finite bounds: full-width arithmetic, error-code/offset rebasing, 16-byte header transitions, fixed codecs (`bool`, canonical NaN `f32`/`f64`, `[T; N]`, `FixedOption`, keys), macro-expanded structs/enums/newtypes, `splice` directory/count patches, `get_disjoint_mut`, `ChunkedList` and `PagedMap`. Timeout, OOM or unknown results fail the gate. Arbitrary-length data sits outside bounded model checking and is covered by Verus, property tests and fuzzing.

### Native, exhaustive and runtime testing

- **Host & corrupt-byte tests:** Integration suites in [`crates/blubber-core/tests/`](crates/blubber-core/tests/), [`crates/blubber/tests/handles_collections.rs`](crates/blubber/tests/handles_collections.rs) and [`tests/fuzz-replay/`](tests/fuzz-replay/) test every trait, collection, transform, guard, Pinocchio helper and corrupt-byte path. Continuous libFuzzer (`validate` and `edit`) runs in `nightly.yml`; see [`fuzz/README.md#choose-a-target`](fuzz/README.md#choose-a-target).
- **Miri (strict provenance):** `verify.py ci` runs focused Stacked Borrows Miri; `verify.py release-check` and `release.yml` run 6-shard full Miri under both Stacked Borrows and Tree Borrows.
- **SBF stack, `.text` & Mollusk:** Builds 7 SBF programs (4 on v3 & v0: `blubber-quickstart`, `blubber-demo`, `borrow-resize`, `stack-matrix-16-wide`; 3 on v3: `cu-fixture`, `cu-fixture-enums`, `policy`). `verify.py sbf` enforces unstripped `.stack_sizes <= 3,840 B` on v3 & v0, `.text` caps, negative stack-overflow and thin-LTO checks, 8 Mollusk v3 runtime suites, and all 22 CU ceilings in [`benchmarks/budgets.toml`](benchmarks/budgets.toml).
- **Mutation testing:** `cargo-mutants` runs `--in-diff` in `ci`, boundary sweeps in `release-check`, and full-file sweeps in `nightly.yml`. Exemptions in [`mutants-exemptions.toml`](mutants-exemptions.toml) are capped at 25 and fail if caught or drifted.
- **TypeScript & LiteSVM E2E:** Exports Rust `Account::EXPORT` via `blubber::export_schema_json`, runs `blubber-codegen --kit`, executes live transactions against `blubber_quickstart.so` and `blubber_demo.so` in LiteSVM (`BLUBBER_REQUIRE_LITESVM=1`, 0 skipped), and enforces bundle ceilings (`dist/index.js` `< 12 KiB` gz, `kit.js` / `json.js` `< 2 KiB` gz).

### Encoders and initialisation

Account initialisation (`T::init` and `pinocchio::create`) measures the complete input before writing, checks capacity and header preconditions, writes fixed fields directly and encodes variable collections canonically, and rejects pre-initialised or closed buffers (`AlreadyInitialized` / `Closed`). Built-in codecs and sealed traits are checked across unit suites, `traits_identity`, `derive_e2e` and Kani.

## Trust boundaries

A Verus theorem or Kani harness holds only inside its stated preconditions. Your program must check application authority itself; see [`docs/trust-model.md#choose-an-open-mode`](docs/trust-model.md#choose-an-open-mode).

| Boundary | Assumption and evidence limit |
| --- | --- |
| Rust, `core`, `alloc` | Correct safe slice, integer, UTF-8, fallible allocation, borrow and panic semantics. |
| Verus, `vstd`, SMT | Correct verifier, erasure, solver and pinned primitive contracts (`--no-cheating --rlimit 60` + 2 live negative canaries). |
| `rustc`, LLVM, SBF tools | Correct macro expansion, compilation and lowering; digests bind source and ELFs, machine code is not proved. |
| Kani, CBMC | Correct symbolic execution and solver within each harness's explicit width and unwind bound. |
| Pinocchio `AccountView` | Genuine runtime memory, borrow exclusion, resize and close/lamport APIs under Pinocchio 0.12's `RuntimeAccount.padding` ABI ([`SPEC.md#pinocchio-012-runtimeaccountpadding-abi`](SPEC.md#pinocchio-012-runtimeaccountpadding-abi)). |
| Solana runtime & System | Correct CPI/borrow enforcement, rent, growth caps and transaction rollback. |
| Application handler | Authority checks before growth, `?` error propagation, and choosing `open_verified` / `open_path_checked` on untrusted bytes. |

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
| Verus core proofs (669 items) & negative canaries | `python3 scripts/verify.py verus` |
| Bounded Kani harnesses (102 harnesses) | `python3 scripts/verify.py kani --no-cache` |
| 6-shard full Miri (Stacked & Tree Borrows) | `python3 scripts/verify.py miri --full --no-cache` |
| SBF v3/v0 stack, `.text`, 8 Mollusk suites & 22 CU budgets | `python3 scripts/verify.py sbf` (`sbf smoke` for quick check) |
| Mutation testing & `mutants-exemptions.toml` | `python3 scripts/verify.py mutants [--boundary]` |
| Full cold release gate & receipt | `python3 scripts/verify.py release-check --no-cache` |
| TypeScript client tests & package lint | `(cd clients/typescript && npm ci --ignore-scripts && npm test && npm run lint:pkg)` |

Public CI runs `ci.yml` (`rust`, `typescript`, `codegen`, `sbf-smoke`, `verus`), `nightly.yml` (full-file mutants + continuous fuzzing) and `security.yml` (`cargo-deny` + `npm audit`). On `v*.*.*` tags, `release.yml` verifies [`verification/results/release/crates.json`](verification/results/release/crates.json), runs 6-shard Miri and all 102 Kani harnesses, checks docs/links, and publishes `blubber-core`, `blubber-derive` and `blubber` via OIDC Trusted Publishing (`release-npm.yml` and `release-codegen.yml` publish `blubber-client` and `blubber-codegen`).
