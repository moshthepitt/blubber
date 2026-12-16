# Assurance

## Use this assurance record

This file maps Blubber's assurance claims to their proof or test records and states where that evidence stops. For the wire and runtime rules themselves, see [`SPEC.md#find-a-contract`](SPEC.md#find-a-contract).

`blubber-core` is the low-level byte-moving and validation crate. Verus is the formal verifier that checks those functions against their specifications, with 1,937 verified items and 0 errors in the pinned run. Kani is the bounded model checker for finite widths and unwind bounds. Miri checks Rust aliasing and provenance on the host under both Stacked Borrows and Tree Borrows.

A ground truth model is an independent owned implementation that computes expected values or bytes. A differential test feeds the same edits to the model and to production storage, then compares the results. A benchmark or proof receipt records the inputs, tools, hashes and output for a pinned run. SBF is Solana's on-chain bytecode target. SBF v3 is the primary target, and v0 stays supported for compatibility.

First-party production, test and generated crate roots forbid `unsafe` Rust. Dependencies and the comparison workspace sit outside that rule. There has been no external audit yet, and I plan an external review; see [`SECURITY.md#external-review`](https://github.com/moshthepitt/blubber/blob/main/SECURITY.md#external-review).

## Find a claim

- **Validation and byte-splice postconditions (`blubber-core`)** - Verus checks under `--no-cheating` that valid encodings are accepted, byte moves preserve bytes outside the target range, and the specified destructive phases do not unwind under their stated premises. See [`#production-proofs-and-bounds`](#production-proofs-and-bounds).
- **Payload writer and account initialisation** - Under trusted projected input, an exact measurement matching the input byte length, and a destination range that holds that slot, Verus checks that the payload writer succeeds without unwinding, splices the input into the exact slot and preserves outside bytes. Differential tests in `crates/blubber/tests/it/prepared.rs` compare full initialised account bytes against the independent model at and above the minimum size, detect a no-op encoder, and check that nothing is written below the minimum. See [`#encoders-and-initialisation`](#encoders-and-initialisation).
- **Bounded typed widths and unwind limits** - Kani checks finite harness widths and unwind bounds with required coverage. Variable typed graphs and callback wrappers beyond those bounds have separate proof and execution-test coverage. See [`#model-checking`](#model-checking).
- **In-place edits, rent settlement, growth caps, allocation behaviour, schema identity and error rollback** - Native exhaustive tests, Miri, SBF runs, differential tests and fuzz targets exercise these paths in their recorded setups. See [`#native-exhaustive-and-runtime-testing`](#native-exhaustive-and-runtime-testing), [`#corrupted-byte-qa-evidence`](#corrupted-byte-qa-evidence) and [`fuzz/README.md#check-what-the-run-covered`](fuzz/README.md#check-what-the-run-covered).

## Check the limits and rerun

A Verus theorem or Kani harness holds only inside its premises. Compiler lowering, solver soundness, Pinocchio and Solana runtime behaviour, derived schema projection, custom codecs, writer history and application authority checks sit outside the byte-kernel proofs. They carry their own obligations; see [`#trust-boundaries`](#trust-boundaries) and [`docs/trust-model.md#use-raw-writes-or-custom-codecs`](docs/trust-model.md#use-raw-writes-or-custom-codecs).

Every recorded result is tied to the pinned toolchain and inputs in [`#reproduce`](#reproduce) and [`benchmarks/CU.md#reproduce`](benchmarks/CU.md#reproduce). Run `python3 scripts/verify.py` (or `bash scripts/reproduce.sh`) with `dev`, `ci`, `verus`, `sbf`, `mutants`, or `release-check`.

## Assurance boundary matrix (v0.4.1)

| Surface | Verus (`--no-cheating`) | Kani (CBMC) | Miri (Stacked and Tree) | Model diff and adversarial tests | SBF v3 and v0 stack and Mollusk |
|---|---|---|---|---|---|
| `blubber-core` validation, planning, moves, UTF-8, search, rewrite | Yes (1,937 verified items, 0 escapes) | Arithmetic, leaf, NaN, map keys and error codes | Yes | Yes (`blubber-model`) | Yes (`<= 3,840 B` on v3 and v0) |
| `blubber` typed handles, `SliceStore`, `VecStore`, `IndexedWalk`, poison and loading | No (safe Rust only) | Yes (134 harnesses in `record.rs` and `typed_plan.rs`; 226 total across 9 modules) | Yes | Yes (`adversarial.rs` and `it/`) | Yes |
| `blubber` v0.4.x fixed-tail fast paths (16 `copy_within` sites in `edit.rs` and `fixed_mut.rs`) | Not yet (I plan to move these 16 `copy_within` sites into Verus `blubber-core/src/fixed_tail.rs` in v0.5.0) | Partial (`FixedListMut` and `FixedMapMut` guards) | Yes | Yes (`adversarial.rs` and `blubber-model` v0.4 diff) | Yes |
| `blubber::pinocchio` lifecycle, headroom, rent, close | No (runtime boundary) | No | Host storage mocks only | Unit and Mollusk suites | Yes (v3 and v0 ELFs, real SVM) |
| `blubber-derive` proc macros | No | `derive_encode`, `fixed_struct` and `tagged` | Host expanded tests | `ui` compile-fail and runtime suites | Yes (`stack-matrix-16-wide`) |
| `clients/typescript` (`blubber-client`) and `tools/blubber-codegen` | No | No | No | Cross-language vectors (`identity-vectors.json`, `codec-vectors.json`), Codama and LiteSVM | Live `blubber_demo.so` E2E |

## Coverage by API area

All release verification runs through [`scripts/verify.py`](scripts/verify.py), backed by [`benchmarks/budgets.toml`](benchmarks/budgets.toml), [`mutants-exemptions.toml`](mutants-exemptions.toml) and the 10-line crate digest receipt [`verification/results/release/crates.json`](verification/results/release/crates.json) that GitHub Actions checks on release tags. Exemptions in `mutants-exemptions.toml` are capped at 25 entries, with 4 active today, and the runner fails if tests catch any exempted mutant or if an exemption drifts to zero matches.

| Public operations | Proof and test connection and limits |
|---|---|
| Core arithmetic, spans, words, moves, descriptor checks and partition selectors | `scripts/verify.py verus` checks all of `blubber-core` under `--no-cheating` (1,937 verified items, 0 errors): exact arithmetic, if-and-only-if partitions, failure frames and no-unwind contracts. Core integration suites check boundaries and overlap. `Display`, error markers and optional SDK error conversions sit outside Verus; host and Kani tests check stable errors and conversions. |
| Full validation, root `verify()`, UTF-8, key order and binary search | Verus proves acceptance if and only if the input is schema-valid, depth limits under the default 8-node configuration (`MAX_DEPTH = 8`), exact search on ordered input and bounded access on invalid input. Host, Kani and SBF depth-matrix suites check the opt-in `max-depth-16` feature. `validation`, `leaves`, `utf8`, `search`, `verification_policy` and the runtime CU rows exercise the production paths. Root verification excludes spare bytes and preserves poison; selected `validate()` keeps subtree scope. Local selectors prove conditional selection. |
| Generic replacement, fixed and indexed list and map plans, `Prepared` and `Apply`, and bulk slots | Kernel refinement, frame, error and phase contracts cover nested and fast layout checks, exact walks and streamed rewrites. Bulk validity assumes each encoded new element satisfies its schema, never whole replacement validity. `fixed_list`, `indexed_insert`, `indexed_remove`, `fixed_map`, `indexed_map`, `prepared` and typed exhaustive suites compare actual results. |
| `Fixed` (`encode_into`), `MapKey`, `Schema`, `OwnedSchema`, `RootSchema`; scalar, string, bytes, list, map, option, `FixedOption`, enum and padded fixed enum codecs | `codecs`, `fixed_derive`, `schema_encode`, `identity` and the Kani leaf, map-key, fixed, tagged and derive harness groups cover built-ins and representative derives, including canonical zero-padding (`InvalidPadding`) and a dual independent IEEE-754 float NaN oracle. Native padding is excluded. Arbitrary handwritten codecs remain caller obligations; Rust trait implementation alone establishes no semantic proof. |
| `View::new`, `load` and `load_trusted`, fields, `read`, `read_fixed`, `read_str` and `validate`; collection constructors, `get`, `try_get`, `contains_key`, `first`, `last`, `range`, `len`, `is_empty`, double-ended iterators and validation | `readers`, `corrupt_reads`, `schema_read` and `flat_schema` check account headers, exact child regions, absolute faults, spare bytes, fused and double-ended iteration, O(1) `nth` and `nth_back` and distant corruption. Miri covers the generic host paths; runtime matrix cases check copied values, fallible and shared reads and iterator exhaustion. |
| Generated root `load`, `load_mut`, `load_checked_mut` and `load_trusted`, initialisation, field projections, reborrow, lengths, `validate`, `verify`, `reserve`, `shrink_to_fit` and `commit`; untyped `raw::Edit` | `schema_read`, `projections`, `prepared`, `fast_edits`, `storage`, `relocation` and `verification_policy` check lifecycle, failure bytes, poison, policy and forced relocation. Raw and host loads are checked; authenticated SDK mutable loads use the lazy default. Only explicit successful checked mutable recovery clears poison. Untyped raw edits sit outside typed preservation; no universal Rust-wrapper refinement theorem is claimed. |
| `ScalarMut` `get`, `try_get` and `set`; `StrMut` `set`, `push_str`, `truncate` and `clear`; `OptionMut` `get`, `try_get`, `set`, `get_mut` and `some_mut`; reborrow | `projections`, `fast_edits`, negative histories and runtime scalar, option and depth-eight fixtures cover unchanged, grow, shrink and regrow transitions and UTF-8 boundaries. Root theorems compose valid input bytes; malformed untouched bytes may survive a lazy edit. |
| `ListMut` `try_read` and reads, `push`, `insert`, `set`, `remove`, `swap_remove`, `pop`, `truncate`, `clear`, `remove_range`, `retain`, `try_retain`, `fixed_mut` (`FixedListMut`), `insert_from_slice` and `extend_from_slice`, `remove_into`, `get_mut` and `at_mut` | `list_edits`, `remove_into`, `exhaustive_record`, `exhaustive_typed_plan`, differential histories and runtime matrix assertions check result bytes, removed values, empty transitions, range removals, non-growing compaction (`retain` and `try_retain`) and extraction failures. Verus proves fixed and indexed `remove_range` and `retain` compaction frames and non-overlap invariants; bulk exact-slot encoder errors and short or long writes poison the store. |
| `MapMut` `try_read` and reads, `insert`, `remove`, `clear`, `remove_range`, `retain`, `try_retain`, `extend_sorted`, `remove_sorted`, `pop_first`, `pop_last`, `pop_first_n`, `pop_last_n`, `fixed_mut` (`FixedMapMut`), `remove_into`, borrowed `get_mut`, `entry`, `first_entry` and `last_entry`, consuming `into_get_mut`, `into_entry` and `at_mut`; occupied and vacant `key`, `get`, `get_mut`, `insert`, `remove`, `remove_entry`, `into_mut`, `or_insert`, `or_insert_with`, `or_default` and `and_modify` | `map_edits`, `entry`, entry-combinator call-count, borrow and unwind controls, `remove_into`, exhaustive typed plans and runtime cases check ordering, duplicate replacement, absent removal, range removal, `retain` and `try_retain` compaction, copied keys and return values. Fast fixed-map front and middle selection, `remove_range` and `retain` are among the pinned root contracts. |
| List and map cursors and `try_for_each_mut`; shared-Mut `IntoIterator` | `cursor`, `projections`, UI borrow failures and traversal and runtime cases check lending lifetimes, exact fixed slots, indexed coordinates after growth and relocation, repeated exhaustion, full key and value checksums and partial progress after callback errors. A callback error keeps prior successful edits. Growing packed collections in a loop can still move bytes quadratically; no sub-quadratic movement bound is claimed for item-by-item growth. |
| List `fill`, `rewrite_from` and `rewrite_with`; map `fill_values`, `rewrite_values`, `rewrite_values_from` and `rewrite_values_with` | `rewrite_kernel`, `list_edits`, `map_edits`, tractable Kani controls, both Miri models, targeted mutants and SBF oracles check exact counts and keys, empty transitions, capacity and overflow, nested frames and sticky error and unwind poison. Production Verus proves slot, prefix, frame, geometry and length-commit contracts, keyless preflight and typed encode-slot composition, conditional on individual codec validity. Independent byte histories and counter assertions cover the wrappers; no universal handwritten-codec or variable typed-graph Kani claim. |
| `OwnedSchema` and derived mirrors, `to_owned`, owned list and map `insert_owned`, `set_owned`, `remove_owned`, `pop_owned`, `pop_first_owned`, `pop_last_owned` and `push_owned` | `owned`, private allocation controls and both Miri models check roundtrips, sorted `Vec` maps, allocation errors and returned content. Moving owned items into `OwnedSchema: Schema` keeps non-`alloc` manual `Schema` implementations safe under Cargo feature unification. Allocating SBF helpers use n=1, 2 and 10 with the default 32 KiB heap. Larger owned workloads have no runtime claim. |
| `ReadStorage`, `WriteStorage`, `SliceStore`, `VecStore`, `CommitInfo` and trait defaults | Host storage and relocation suites and private Miri controls cover object safety, initialised storage, zeroed regrowth, poison, first-commit closure, returned `CommitInfo` trim diagnostics, `Drop`, `forget`, `swap` and allocation failure. Safe `Vec` allocation is a trust boundary. |
| Pinocchio `ReadStore` and `Store` typed `load` and `load_checked`, `Funding` (`Prepaid`, `TopUp`, `TopUpSigned(&PdaPayer)`), `Headroom` (`UpTo`, `EnsureSpare`, `Max`, `OnDemand`), `CreateOptions` and `create_with_options`, refund binding, `close`, `with_close` and zero-lamport `Closed` guard; generated lazy and checked scoped helpers | `borrow_resize`, `rent`, `initialize`, `scoped`, `verification_policy` and `policy` exercise genuine guards, owner, zero-lamport closed rejection, identity and header checks, lazy touched checks, full checked scans, net rent and refund, PDA payers, leases, trim failures, safe close scrubbing, rollback and aliases with `verify-on-load` off and on. SDK and runtime behaviour remains outside the Verus and Kani adapter claim. |
| Off-chain TypeScript client (`blubber-client` and `blubber-client/kit`) | Tested against `verification/identity-vectors.json`, `verification/codec-vectors.json`, `demo.hex`, live `@codama/renderers-js` generation, and in-process LiteSVM execution of `blubber_demo.so` under Node's test runner, with static guards against Node builtins. Outside Verus, Kani and Miri. |
| `schema` and `Fixed` macros, generated constructors and accessors, constants, `Ref`, `Mut`, `Init` and `Owned` families and metadata support | `ui`, `derive_hygiene`, `review_hygiene`, encoding, reader and projection suites, host and MSRV consumers, real rust-analyzer and SBF depth and width matrix check representative expansions and diagnostics. Generated guards compile under `forbid(unsafe_code)`. No proof quantifies over every macro input. |
| `AccountSchema` and `space` | `identity` and `schema_encode` check identity and override. `schema_encode` and `ui` cover fixed aliases, and `schema_encode` checks fixed markers. `schema_encode` runs both the generated and `AccountSchema` `space` functions, checking the packed minimum, added reserve, the `u32::MAX` size limit and the overflow error above it. `ui` compiles (without running) a call to the `AccountSchema` sizing function with the runtime adapter disabled. |

## Production proofs and bounds

Verus verifies the same production executable bodies compiled by Rust, with `--no-cheating`. No assumed specification, assumed proposition, admitted proof or external-body escape is allowed. Complete report checks reject absent, empty, cached-only, partial or failed query output and stale source bindings. Every named executable contract and legal destructive-phase no-unwind query is required. Concrete premise witnesses have no arguments or assumptions, call their production theorem and have independently pinned bodies.

The schema relation is independently specified. It covers exact scalar widths, bool and UTF-8 domains, option tags, complete directories, strict map keys and recursive child validity. Validation proves acceptance if and only if that relation holds. Nested splice reconstruction derives ancestor and sibling frames from actual movement and patched boundaries. Fixed and indexed list and map root compositions include layout checks, exact selected elements, ordered keys, bulk slots and committing the updated length. New slots require individually schema-valid encodings; proofs do not assume the whole replacement is already valid.

Physical containment and progress on arbitrary checked geometry are separate from logical preservation from a valid root. Lazy patch passes can report detected source errors after movement under sticky poison. A checked load keeps its pre-write error frame. All caller-input, capacity and funding rejection precedes destructive writes. Negative controls weaken premises, alter destinations, remove frames or length-commit checks and change concrete witnesses; each must fail its intended obligation. Parse, installation and resource failures do not count as negative-control success.

Movement uses direct copies for disjoint ranges and captures original source bytes in bounded chunks of at most 1,024 bytes in `move_bytes` and up to 3,072 bytes in `move_bytes_prefer_large` before writing. Direction preserves unread overlapping sources. The proofs cover both directions, exact destination, outside-byte frames and legal no-unwind phases. The copy implementation adds no trusted copy contract.

### Model checking

The 226 Kani harnesses live in [`verification/kani/src/`](verification/kani/src/) across 9 modules (`arithmetic`, `leaf`, `derive_encode`, `error_codes`, `map_key`, `fixed_struct`, `tagged`, `typed_plan` and `record`). `record.rs` keeps the `crates/blubber` harnesses and omits `blubber_core`-only unrolls that Verus already proves unbounded. Bounds are per harness, not inferred from a representative example. Kani and CBMC run all default bounds, overflow, pointer, safety and unwinding checks. Timeout, exhausted memory, unknown, or failed assertions fail the gate.

Full-width arithmetic, key codecs and order, float canonical-NaN checks (bound by a dual independent oracle combining explicit IEEE-754 bit-field extraction with CBMC's native `is_nan` theory), fixed derives, `FixedOption`, padded fixed enums, load policy, geometry, exact slot frames and committing the updated length have tractable production checks. Variable list and map ends use partitioned cases or small production byte wrappers with arbitrary words and checked numeric bounds. Their byte, poison and frame oracles remain independent of the implementation.

Successful arbitrary variable typed splice graphs, general-validator compositions and virtual callback wrappers are excluded where they do not finish within these bounds. This is a model-checking limit, not an exception to production proof or test obligations. Generic proofs, native exhaustive histories, both Miri models and property and fuzz tests cover those paths separately. No representative Kani fixture proves every derived graph or custom codec.

### Native, exhaustive and runtime testing

The independent `blubber-model` uses owned values and complete re-encoding; it shares no production move or directory-update algorithm. Golden bytes, deterministic generated schemas, property histories and exhaustive finite geometries compare success and errors, complete used bytes, spare bytes and poison. Nested fixtures include depth limits, both branches, empty, one and two-element transitions, UTF-8 and absent options. The test suites themselves define the finite cases; they do not supply symbolic arbitrary-content claims.

Both Miri alias models run with strict provenance. `scripts/verify.py ci` runs focused Stacked Borrows Miri (`storage::tests`, `edit::indexed_walk::tests` and `adversarial`), and `scripts/verify.py release-check` runs four shards (`--lib` and `perf_primitives_031` under Stacked Borrows; `adversarial` and `ergonomics_03` under Tree Borrows). Forced `Vec` relocation, live child borrows, callback errors, encoded extraction, allocation failure and safe host guard transitions exercise real paths. Compile-fail UI cases check escaping children, parent reuse while a child lives and cursor exclusion. Miri tests host stores and safe guard facades, not invented SDK account memory.

Runtime fixtures use real SDK accounts and SBF v3 and v0 in every configured memory mapping, leading with SBF v3 while keeping v0 compatibility. They check exact independent bytes after scalar, collection, option, owned and depth-limit edits; lease and resize, signer and PDA initialisation, rent, prefunding, aliases, `Drop` and `forget`, CPI and rollback. Host injected failures cover returned-error and reacquisition paths unavailable in the pinned runtime. Some callee failures abort an invocation instead of returning to cleanup; runtime assertions require rollback. Allocating owned SBF examples use bounded small counts and the default 32 KiB heap. Their results do not establish affordable arbitrary-sized owned decoding.

Prior devnet replay compared 1,284 base cases with their local runtime results, and local validator replay matched Mollusk on 1,294 base cases and 24 near-10 MiB cases (1,318 total), including resulting account bytes and fixture CU.

`cargo-mutants` runs in three places: `scripts/verify.py ci` runs `--in-diff` against `HEAD~1` (excluding SBF-only Pinocchio adapter files), `scripts/verify.py release-check` checks `crates/blubber/src/fixed_mut.rs`, and `nightly.yml` rotates across 5 host-tested boundary files (`edit/bulk_pass.rs`, `list_bulk.rs`, `list_bounds.rs`, `edit_routes.rs` and `edit/retain_pass.rs`). Each run executes fast unit and adversarial tests first, then runs broader integration tests against any surviving mutants. Exemptions in [`mutants-exemptions.toml`](mutants-exemptions.toml) are capped at 25 (currently 4), and the runner fails if any exempted mutant is caught by tests or drifts to zero matches.

## Encoders and initialisation

The generic encoder proofs start at projected inputs satisfying their contracts. They cover leaf and key bytes, products, options, struct descriptor coherence, fixed and indexed lists and maps, complete graph validity, exact destination frames, measurement purity, replay observations, prepared input transport and native length commits. Applications need no verifier job, enrolment or proof receipt.

Derive and type projection glue remains trusted and tested. Equal-width field swaps can remain schema-valid and keep the same wire identity; the exact-byte projection-swap negative test demonstrates why validity alone cannot prove field selection. Metadata flattening and proc macro expansion are not proved. The verified table checker establishes witness soundness independently. Generic nested schema encoding is supported and tested in [`schema_encode.rs`](crates/blubber/tests/it/schema_encode.rs), including nested lists, empty children, complete bytes and neighbouring frames.

Account initialisation writes the payload through the verified `encoding_replay::write` after measurement and preflight. The writer's splice and `no_unwind` guarantees apply under the projected input contract. The folded `prepared_initialization_matches_independent_bytes_at_and_above_minimum` test compares the full account bytes and catches a no-op `InitSource::encode`.

`Schema`, `Fixed` and `MapKey` audit, replay and order markers default conservatively. Derives combine every relevant child; map keys have an independent encoder audit. A handwritten true marker is an implementer promise, not proof of custom code. Opaque and default-false graphs keep checked length commits and required measurement calls. Tests check first-error and call order, exact bytes and spare, short and long encoding, changed widths, partial panic and successful fallback. Mutation runs compile and exercise these helpers.

## Trust boundaries

| Boundary | Assumption and evidence limit |
| --- | --- |
| Rust, core, alloc | Correct safe slice, integer, UTF-8 and fallible `Vec` contracts, borrowing and panic semantics. Both Miri models support host integration; allocation failures use safe injected controls. |
| Verus, vstd, SMT | Correct verifier, erasure and solver plus the pinned primitive contracts. The production source is checked without proof escapes. Negative queries and witness pins detect specified gaps. |
| rustc, LLVM, SBF tools | Correct macro expansion, compilation and lowering. Digests bind source and ELFs; machine code is not proved. Fresh and cached stack controls require fatal frame diagnostics at 4,096 bytes. |
| Kani, CBMC | Correct symbolic execution and solver within each inventoried width and unwind bound. Model-checking exclusions above remain explicit. |
| SDK account guards | Genuine runtime memory, shared and exclusive exclusion, copied handle identity, rejection-before-write resize and safe close and lamport APIs. Accounts must originate from Pinocchio 0.12's `account-resize` entrypoint ABI (see cross-SDK `RuntimeAccount.padding` boundary below). Host tests do not manufacture SDK account memory. |
| Runtime, System Program | Correct encoding, CPI and borrow enforcement, rent, growth accounting and transaction rollback in the pinned run setup. These are runtime tests, not Verus theorems. |
| Schemas, encoders, application | Matching metadata and encoding, semantic field selection, correct application authorisation, callback behaviour and valid writer history. Arbitrary custom code and upgrades are outside the functional claim. |

### Cross-SDK `RuntimeAccount.padding` ABI

Pinocchio 0.12 (`solana-account-view` 3.0) stores unsigned `original_data_len: u32` (little-endian) in `RuntimeAccount.padding` and enforces `new_len.saturating_sub(original_data_len) <= 10,240` inside `AccountView::resize`. Older `pinocchio` 0.9.x, Star Frame and Quasar entrypoints leave `padding` zeroed or write a signed `resize_delta: i32` into the same 4 bytes. Mixing those crates with `blubber::pinocchio` on the same account causes false `InvalidRealloc` above 10 KiB and, after a prior shrink (negative `i32` read as ~4 GiB `u32`), defeats Pinocchio's 10 KiB bounds check and risks out-of-bounds memory corruption. Programs using `blubber::pinocchio` must enter via Pinocchio 0.12's entrypoint (or an ABI-identical entrypoint that writes `original_data_len: u32` LE into `padding`) and never mix `pinocchio` 0.9.x, Star Frame or Quasar on the same account within an instruction.

All local production, test and generated roots forbid unsafe code. The isolated competitor workspace is excluded and cannot enter a published crate's dependency graph. Dependency implementation correctness remains a trust boundary. Authenticated lazy loads check the owner, identity and account header, then validate paths as they are touched. Raw writes and external handoffs require a checked load. A successful `verify()` preserves poison. After a destructive error, propagate failure or perform successful explicit checked recovery; dropping a volatile flag is not recovery.

## Measured verification capacity

`PolicyState` is a fixture account containing a fixed bool, `"ok"`, two bool-valued map entries and a list of `n` bools. The table below measures it with `verify-on-load` off and on. Each cell shows v0 and v3 CU on the pinned runtime. Delta subtracts matched lazy load CU from the whole instruction.

| n | Feature off whole CU (v0 / v3) | Feature off delta CU (v0 / v3) | Feature on whole CU (v0 / v3) | Feature on delta CU (v0 / v3) |
| ---: | ---: | ---: | ---: | ---: |
| 0 | 2,491 / 2,468 | 2,291 / 2,270 | 4,839 / 4,795 | 2,290 / 2,269 |
| 1 | 2,583 / 2,546 | 2,383 / 2,348 | 5,023 / 4,951 | 2,382 / 2,347 |
| 10 | 2,808 / 2,762 | 2,608 / 2,564 | 5,473 / 5,383 | 2,607 / 2,563 |
| 100 | 5,058 / 4,922 | 4,858 / 4,724 | 9,973 / 9,703 | 4,857 / 4,723 |
| 1000 | 27,558 / 26,522 | 27,358 / 26,324 | 54,973 / 52,903 | 27,357 / 26,323 |

With `verify-on-load` enabled, the fixture scans at load and again at explicit verification. These fixture sizes establish neither a maximum affordable account size nor a general per-byte rate. Wider keys, long strings and nested collections need their own budgets.

## Corrupted-byte QA evidence

Host corrupt-history invariants and lazy source-poisoning regressions are verified on every test run in [`crates/blubber/tests/adversarial.rs`](crates/blubber/tests/adversarial.rs) and [`crates/blubber/tests/it/corrupt_histories.rs`](crates/blubber/tests/it/corrupt_histories.rs), while continuous libFuzzer runs (`validate` and `edit`) execute asynchronously in the nightly workflow (`nightly.yml`).

Inputs are bounded to 65,536 bytes and 32 operations per root, one worker per read and edit job. An independent valid-root model checks success, error kinds, every byte and poison. Checked loads must reject invalid roots. Replay includes reopen and self-CPI reopen across lazy and checked policy, both feature states, both SBF architectures and configured memory mappings. Some controls are host-only or SDK and host policy checks; see [`fuzz/README.md#choose-a-target`](fuzz/README.md#choose-a-target) and [`fuzz/src/corrupt.rs`](fuzz/src/corrupt.rs) for the exact scope. The QA exploration uses a labelled CU bound above the production budget; production acceptance meters and the 4,096-byte SBF frame limit still apply. Successful lazy operations may leave unvisited corrupted bytes intact.

## Pinned toolchain

| Component | Version and setup |
| --- | --- |
| Host Rust | 1.100.0 |
| Minimum supported Rust | 1.89.0, edition 2021 (raising MSRV is a minor version change, never a patch release) |
| Verus | 0.2026.10.18.7d82994, commit `7d829946231d6413a398f6e4160cdfe951261dad`, isolated Rust 1.99.1 |
| vstd | 0.0.0-2026-10-18-0147, default features disabled |
| Kani and CBMC | 0.68.0 and 6.11.0, nightly-2026-08-21 |
| Miri | nightly-2025-12-08, Stacked Borrows and Tree Borrows, strict provenance |
| SBF | cargo-build-sbf 4.0.0, platform-tools v1.53, LLVM 20.1.7, SBF v3 and v0 (max stack frame <= 3,840 bytes on checked v3 and v0 builds, at least 256 bytes below the 4,096-byte hardware limit) |
| Runtime | Mollusk and `mollusk-svm-bencher` 0.17.1, Agave 4.4.1 |
| Account runtime SDK | Pinocchio 0.12.0 with copy, account-view and instruction-view 3.x, pinocchio-system 0.7.0 |
| Fuzz | cargo-fuzz 0.12.0, libfuzzer-sys 0.4.13; SDK-backed ASan jobs use host Rust 1.100.0 |
| IDE | Standalone rust-analyzer 0.3.3081, host Rust 1.100.0 |

The published crates (`blubber`, `blubber-core`, `blubber-derive`) use caret requirements for every external versioned dependency except `vstd` in `blubber-core`, which is pinned with `=`, and the inter-crate workspace library dependencies (`blubber-core`, `blubber`, `blubber-derive`), which are also pinned with `=`; lockfiles bind resolved dependency versions.

## Reproduce

Put the pinned tools above on `PATH` and run these commands from the repository root via [`scripts/verify.py`](scripts/verify.py) or [`scripts/reproduce.sh`](scripts/reproduce.sh):

| Evidence | Command |
| --- | --- |
| Inner loop (fmt, clippy, host tests, TypeScript) | `python3 scripts/verify.py dev` |
| PR and push CI (matrix, MSRV, Verus, SBF v3 and v0, diff mutants, focused Miri) | `python3 scripts/verify.py ci` |
| Rustdoc (`-D warnings`) | `bash scripts/reproduce.sh docs` |
| Production core (`blubber-core`) Verus proof and false-assertion check | `python3 scripts/verify.py verus` |
| SBF v3 and v0 `.stack_sizes <= 3,840 B`, negative stack-overflow and thin-LTO build checks, Mollusk tests and all 33 `budgets.toml` CU budgets | `python3 scripts/verify.py sbf` (`sbf smoke` for a quick smoke check) |
| Mutation testing and `mutants-exemptions.toml` | `python3 scripts/verify.py mutants [--boundary]` |
| Full release gate (adds Kani, 4-shard Miri, boundary mutants, export dry-run and `crates.json`) | `python3 scripts/verify.py release-check` |
| TypeScript client tests | `(cd clients/typescript && npm ci && npm test)` |

Public CI runs five jobs in `ci.yml` (`rust`, `typescript`, `codegen`, `sbf-smoke` and `verus`), rotating mutation sweeps and continuous fuzzing in `nightly.yml`, and `cargo-deny` plus `npm audit` in `security.yml`. On `v*.*.*` tags, `release.yml` verifies [`verification/results/release/crates.json`](verification/results/release/crates.json) before publishing `blubber-core`, `blubber-derive` and `blubber` via crates.io OIDC Trusted Publishing. Separate release workflows handle `blubber-client` in `release-npm.yml` on `ts-v*.*.*` and `v*.*.*` tags via npm OIDC, and `blubber-codegen` in `release-codegen.yml` on `codegen-v*.*.*` tags via crates.io OIDC.

The three published library crates exclude tests, `blubber-model` and Kani helper modules. `blubber-model` and the program, test, benchmark, fuzz, tooling and verification crates are unpublished.
