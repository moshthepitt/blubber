# Assurance

## Use this assurance record

This file maps Blubber's assurance claims to their proof or test records and states where that evidence stops. For the wire and runtime rules themselves, see [`SPEC.md#find-a-contract`](SPEC.md#find-a-contract).

`blubber-core` is the low-level byte-moving and validation crate. Verus is the formal verifier that checks those functions against their specifications, with 1,932<!-- num:proof.verus.verified --> verified items and 0<!-- num:proof.verus.errors --> errors in the pinned run. Kani is the bounded model checker for finite widths and unwind bounds. Miri checks Rust aliasing and provenance on the host under both Stacked Borrows and Tree Borrows. A ground truth model is an independent owned implementation that computes expected values or bytes. A differential test feeds the same edits to the model and to production storage, then compares the results. A benchmark or proof receipt records the inputs, tools, hashes and output for a pinned run. SBF is Solana's on-chain bytecode target (v3 primary, v0 compatibility).

First-party production, test and generated crate roots forbid `unsafe` Rust. Dependencies and the comparison workspace sit outside that rule. There has been no external audit yet, and I plan an external review; see [`SECURITY.md#external-review`](https://github.com/moshthepitt/blubber/blob/main/SECURITY.md#external-review).

## Find a claim

- **Validation and byte-splice postconditions (`blubber-core`):** Verus checks under `--no-cheating` that valid encodings are accepted, byte moves preserve bytes outside the target range, and the specified destructive phases do not unwind under their stated premises. See [`#production-proofs-and-bounds`](#production-proofs-and-bounds).
- **Payload writer and account initialisation:** Under trusted projected input, an exact measurement matching the input byte length, and a destination range that holds that slot, Verus checks that the payload writer succeeds without unwinding, splices the input into the exact slot and preserves outside bytes. Differential tests in `crates/blubber/tests/it/prepared.rs` compare full initialised account bytes against the independent model at and above the minimum size, detect a no-op encoder, and check that nothing is written below the minimum. See [`#encoders-and-initialization`](#encoders-and-initialization).
- **Bounded typed widths and unwind limits:** Kani checks finite harness widths and unwind bounds with required coverage. Variable typed graphs and callback wrappers beyond those bounds have separate proof and execution-test coverage. See [`#model-checking`](#model-checking).
- **In-place edits, rent settlement, growth caps, allocation behaviour, schema identity and error rollback:** Native exhaustive tests, Miri, SBF runs, differential tests and fuzz targets exercise these paths in their recorded setups. See [`#native-exhaustive-and-runtime-testing`](#native-exhaustive-and-runtime-testing), [`#corrupted-byte-qa-evidence`](#corrupted-byte-qa-evidence) and [`fuzz/README.md#check-what-the-run-covered`](fuzz/README.md#check-what-the-run-covered).

## Check the limits and rerun

A Verus theorem or Kani harness holds only inside its premises. Compiler lowering, solver soundness, Pinocchio and Solana runtime behaviour, derived schema projection, custom codecs, writer history and application authority checks sit outside the byte-kernel proofs. They carry their own obligations; see [`#trust-boundaries`](#trust-boundaries) and [`docs/trust-model.md#use-raw-writes-or-custom-codecs`](docs/trust-model.md#use-raw-writes-or-custom-codecs).

Every recorded result is tied to the pinned toolchain and inputs in [`#reproduce`](#reproduce) and [`benchmarks/CU.md#reproduce`](benchmarks/CU.md#reproduce). Run `bash scripts/reproduce.sh` with `test`, `docs`, `inventories`, `verus`, `kani`, `miri`, `sbf`, `fuzz validate`, `fuzz edit`, `cu` or `cu compare`.

## Coverage by API area

The [public implementation inventory](verification/public-api.tsv) maps every
typed implementation and derive template to named checks. The generated
[declaration listing](verification/public-api.txt) checks exact API signatures.
The [core executable inventory](verification/core-proofs.tsv) accounts for
annotated production bodies. The [root theorem inventory](verification/root-theorems.tsv)
binds theorem identity, parameter types, requires/ensures and concrete witness
bodies using normalised-token hashes. Each required theorem must verify;
there are no open obligations. The [core receipt](verification/results/core/all.log)
records the production proof run.

<!-- assurance-counts:start -->
- 224 required root theorem queries, each bound to a concrete premise witness; no open obligations.
- 638 inventoried executable bodies in the production core.
- 372 Kani harnesses across 9 harness groups; per-harness widths, unwind limits and covers are inventoried.
- 13 source invariant markers and 72 directed mutation controls.
- 56 classified Miri integration modules.
<!-- assurance-counts:end -->

The 56 classified Cargo test targets in the Miri inventory comprise 2 included integration suites (`blubber::it` and `blubber::ergonomics_03`) plus library unit tests, and 54 excluded targets covered by native tests or proofs. All 372 Kani harnesses across 9 harness groups carry at least one non-vacuity cover (576 covers total, 0 uncovered).

The [Kani receipt](verification/results/kani/all.log) binds the individual logs
for [arithmetic](verification/results/kani/arithmetic.log),
[leaves](verification/results/kani/leaf.log),
[derived encoders](verification/results/kani/derive_encode.log),
[error codes](verification/results/kani/error_codes.log),
[map keys](verification/results/kani/map_key.log),
[fixed structs](verification/results/kani/fixed_struct.log),
[records](verification/results/kani/record.log),
[tagged enums](verification/results/kani/tagged.log) and
[typed plans](verification/results/kani/typed_plan.log).

| Public operations | Proof/test connection and limits |
|---|---|
| Core arithmetic, spans, words, moves, descriptor certification and partition selectors | Every executable body is inventoried in `core-proofs.tsv`; exact arithmetic, iff partitions, failure frames and no-unwind contracts. Core integration suites check boundaries and overlap. `Display`/error marker and optional SDK error conversions are outside Verus; host/Kani check stable errors and conversions. |
| Full validation, root `verify()`, UTF-8, key order and binary search | Verus proves acceptance iff schema validity, depth limits under the default 8-node configuration (`MAX_DEPTH = 8`), exact search on ordered input and bounded access on invalid input. Host, Kani and SBF depth-matrix suites check the opt-in `max-depth-16` feature. `validation`, `leaves`, `utf8`, `search`, `verification_policy` and the runtime CU rows exercise the production paths. Root verification excludes spare bytes and preserves poison; selected `validate()` retains subtree scope. Local selectors prove conditional selection. |
| Generic replacement, fixed/indexed list/map plans, Prepared/Apply and bulk slots | Kernel refinement/frame/error/phase contracts and the pinned theorem inventory include nested and fast admissions, exact walks and streamed rewrites. Bulk validity assumes each encoded new element satisfies its schema, never whole replacement validity. `fixed_list`, `indexed_insert`, `indexed_remove`, `fixed_map`, `indexed_map`, `prepared` and typed exhaustive suites compare actual results. |
| `Fixed` (`encode_into`), `MapKey`, `Schema`, `OwnedSchema`, `RootSchema`; scalar/string/bytes/list/map/option/`FixedOption`/enum/padded fixed enum codecs | `codecs`, `fixed_derive`, `schema_encode`, `identity` and the Kani leaf, map-key, fixed, tagged and derive harness groups cover built-ins and representative derives, including canonical zero-padding (`InvalidPadding`) and a dual independent IEEE-754 float NaN oracle. Native padding is excluded. Arbitrary handwritten codecs remain caller obligations; Rust trait implementation alone establishes no semantic proof. |
| `View::new/load/load_trusted`, fields, read/read_fixed/read_str/validate; collection constructors, get/try_get/contains, first/last/range, len/is_empty, double-ended iterators and validation | `readers`, `corrupt_reads`, `schema_read` and `flat_schema` check account headers, exact child regions, absolute faults, spare bytes, fused and double-ended iteration, O(1) `nth`/`nth_back` and distant corruption. Miri covers the generic host paths; runtime matrix cases check copied values, fallible/shared reads and iterator exhaustion. |
| Generated root `load/load_mut/load_checked_mut/load_trusted`, initialization, field projections, reborrow, lengths, validate/verify, reserve, shrink_to_fit and commit; untyped `raw::Edit` | `schema_read`, `projections`, `prepared`, `fast_edits`, `storage`, `relocation` and `verification_policy` check lifecycle, failure bytes, poison, policy and forced relocation. Raw/host loads are checked; authenticated SDK mutable loads use the lazy default. Only explicit successful checked mutable recovery clears poison. Untyped raw edits are outside typed preservation; no universal Rust-wrapper refinement theorem is claimed. |
| `ScalarMut` get/try_get/set; `StrMut` set/push_str/truncate/clear; `OptionMut` get/try_get/set/get_mut/some_mut; reborrow | `projections`, `fast_edits`, negative histories and runtime scalar/option/depth-eight fixtures cover unchanged/grow/shrink/regrow and UTF-8 boundaries. Root theorems compose valid input bytes; malformed untouched bytes may survive a lazy edit. |
| `ListMut` `try_read`/reads, push/insert/replace/remove/pop/truncate/clear/`remove_range`/`retain`/`try_retain`, bulk insert/extend, remove_into, get_mut/at_mut | `list_edits`, `remove_into`, `exhaustive_record`, `exhaustive_typed_plan`, differential histories and runtime matrix assertions check result bytes, removed values, empty transitions, range removals, non-growing compaction (`retain`/`try_retain`) and extraction failures. Verus proves fixed and indexed `remove_range` and `retain` compaction frames and non-overlap invariants; bulk exact-slot encoder errors and short/long writes poison the store. |
| `MapMut` `try_read`/reads, insert/remove/clear/`remove_range`/`retain`/`try_retain`/`pop_first`/`pop_last`/remove_into, borrowed get_mut/entry/`first_entry`/`last_entry`, consuming into_get_mut/into_entry/at_mut; occupied/vacant key/get/get_mut/insert/remove/remove_entry/into_mut and or_insert/or_insert_with/or_default/and_modify | `map_edits`, `entry`, entry-combinator call-count/borrow/unwind controls, `remove_into`, exhaustive typed plans and runtime cases check ordering, duplicate replacement, absent removal, range removal, `retain`/`try_retain` compaction, copied keys and return values. Fast fixed-map front/middle selection, `remove_range` and `retain` are among the pinned root contracts. |
| List/map cursors and try_for_each_mut; shared-Mut IntoIterator | `cursor`, `projections`, UI borrow failures and traversal/runtime cases check lending lifetimes, exact fixed slots, indexed coordinates after growth/relocation, repeated exhaustion, full key/value checksums and partial progress after callback errors. A callback error keeps prior successful edits. Growing packed collections in a loop can still move bytes quadratically; no sub-quadratic movement bound is claimed for item-by-item growth. |
| List fill/rewrite_from and map fill_values/rewrite_values/rewrite_values_from | `rewrite_kernel`, `list_edits`, `map_edits`, tractable Kani controls, both Miri models, targeted mutants and SBF oracles check exact count/keys, empty transitions, capacity/overflow, nested frames and sticky error/unwind poison. Production Verus proves slot, prefix, frame, geometry and root publication and keyless preflight and typed encode-slot composition, conditional on individual codec validity. Independent byte histories and counter assertions cover the wrappers; no universal handwritten-codec or variable typed-graph Kani claim. |
| `OwnedSchema` and derived mirrors, to_owned, owned list/map insert/replace/remove/pop/`pop_first_owned`/`pop_last_owned`/push | `owned`, private allocation controls and both Miri models check roundtrips, sorted Vec maps, allocation errors and returned content. Moving owned items into `OwnedSchema: Schema` keeps non-`alloc` manual `Schema` implementations safe under Cargo feature unification. Allocating SBF helpers use n=1/2/10 with the default 32 KiB heap. Larger owned workloads have no runtime claim. |
| `ReadStorage`, `Resize`, `SliceStore`, `VecStore`, `CommitInfo` and trait defaults | Host storage/relocation suites and private Miri controls cover object safety, initialized storage, zeroed regrowth, poison, first-commit closure, returned `CommitInfo` trim diagnostics, Drop/forget/swap and allocation failure. Safe Vec allocation is a trust boundary. |
| Pinocchio ReadStore/Store typed `load/load_checked`, Funding (`Prepaid`/`TopUp`/`TopUpSigned(&PdaPayer)`), Headroom (`UpTo`/`EnsureSpare`/`Max`/`OnDemand`), `CreateOptions`/`create_with_options`, refund binding, `close`/`with_close` and zero-lamport `Closed` guard; generated lazy/checked scoped helpers | `borrow_resize`, `rent`, `initialize`, `scoped`, `verification_policy` and `policy` exercise genuine guards, owner, zero-lamport closed rejection, identity and header checks, lazy touched checks, full checked scans, net rent/refund, PDA payers, leases, trim failures, safe close scrubbing, rollback and aliases with `verify-on-load` off and on. SDK/runtime behaviour remains outside the Verus/Kani adapter claim. |
| Off-chain TypeScript client (`blubber-client` and `blubber-client/kit`) | Tested against `verification/identity-vectors.json`, `verification/codec-vectors.json`, `demo.hex`, live `@codama/renderers-js` generation, and in-process LiteSVM execution of `blubber-demo.so` under Node's test runner, with static guards against Node builtins. Outside Verus, Kani and Miri. |
| `schema`/`Fixed` macros, generated constructors/accessors, constants, Ref/Mut/Init/Owned families and metadata support | `ui`, `derive_hygiene`, `review_hygiene`, encoding/reader/projection suites, host/MSRV consumers, real rust-analyzer and SBF depth/width matrix check representative expansions and diagnostics. Generated guards compile under forbid(unsafe_code). No proof quantifies over every macro input. |
| `AccountSchema` and `space` | `identity` and `schema_encode` check identity/override. `schema_encode` and `ui` cover fixed aliases, and `schema_encode` checks fixed markers. `schema_encode` runs both the generated and `AccountSchema` `space` functions, checking the packed minimum, added reserve, the `u32::MAX` size limit and the overflow error above it. `ui` compiles (without running) a call to the `AccountSchema` sizing function with the runtime adapter disabled. |


## Production proofs and bounds

Verus verifies the same production executable bodies compiled by Rust, with
`--no-cheating`. No assumed specification, assumed proposition, admitted proof
or external-body escape is allowed. Complete report checks reject absent,
empty, cached-only, partial or failed query output and stale source bindings.
Every named executable contract and legal destructive-phase no-unwind query
is required. Concrete premise witnesses have no arguments or assumptions,
call their production theorem and have independently pinned bodies.

The schema relation is independently specified. It covers exact scalar widths,
bool/UTF-8 domains, option tags, complete directories, strict map keys and
recursive child validity. Validation proves acceptance iff that relation.
Nested splice reconstruction derives ancestor/sibling frames from actual
movement and patched boundaries. Fixed/indexed list/map root compositions
include admissions, exact selected elements, ordered keys, bulk slots and
publication. New slots require individually schema-valid encodings; proofs do
not assume the whole replacement already valid.

Physical containment/progress on arbitrary admitted geometry is separate from
logical preservation from a valid root. Lazy patch passes can report detected
source errors after movement under sticky poison. A checked load retains its
pre-write error frame. All caller-input, capacity and funding rejection precedes
destructive writes. Negative controls weaken premises, alter destinations,
remove frames/publication checks and change concrete witnesses; each must fail
its intended obligation. Parse, installation and resource failures do not count
as negative-control success.

Movement uses direct copies for disjoint ranges and captures original source bytes in bounded chunks of at most 1,024 bytes in `move_bytes` and up to 3,072 bytes in `move_bytes_prefer_large` before writing. Direction preserves unread overlapping sources. The proofs cover both directions, exact destination, outside-byte frames and legal no-unwind phases. The copy implementation adds no trusted copy contract.

### Model checking

[Kani harnesses](verification/kani/harnesses.tsv) independently list each name,
full symbolic width, unwind bound and required non-vacuity covers (every harness
is required to carry at least one cover; 372/372 harnesses, 576 covers, 0 uncovered). The
[record families](verification/kani/record-families.tsv) account for composed
cohorts. Bounds are per harness, not inferred from a representative example.
Kani/CBMC runs all default bounds, overflow, pointer, safety and unwinding
checks. Each harness has one CBMC process and a 600-second limit. Record
concurrency is at most four and respects the runner's allocated CPUs; other
cohorts run one worker. Timeout, exhausted memory, unknown, missing covers or
missing harnesses fail.

Full-width arithmetic, key codecs/order, float canonical-NaN checks (bound by a
dual independent oracle combining explicit IEEE-754 bit-field extraction with
CBMC's native `is_nan` theory), fixed derives, `FixedOption`, padded fixed enums, load policy,
geometry, exact slot frames and publication have tractable production checks.
Variable list/map ends use partitioned cases or small production byte wrappers
with arbitrary words and admitted numeric bounds. Their byte/poison/frame
oracles remain independent of the implementation.

Successful arbitrary variable typed splice graphs, general-validator
compositions and virtual callback wrappers are excluded where they do not
finish within these bounds. This is a model-checking limit, not an exception
to production proof or test obligations. Generic proofs, native exhaustive
histories, both Miri models and property/fuzz tests cover those paths separately.
No representative Kani fixture certifies every derived graph or custom codec.

### Native, exhaustive and runtime testing

The independent `blubber-model` uses owned values and complete re-encoding;
it shares no production move or directory-update algorithm. Golden bytes,
deterministic generated schemas, property histories and exhaustive finite
geometries compare success/errors, complete used bytes, spare bytes and poison.
Nested fixtures include depth limits, both branches, empty/one/two-element
transitions, UTF-8 and absent options. Source inventories and retained reports
state the finite cases; they do not supply symbolic arbitrary-content claims.

Both Miri alias models run with strict provenance. The
[Miri inventory](verification/miri-modules.tsv) classifies every Cargo-discovered
integration target; exclusions name their native or proof coverage. Forced Vec
relocation, live child borrows, callback errors, encoded extraction, allocation
failure and safe host guard transitions exercise real paths. Compile-fail UI
cases check escaping children, parent reuse while a child lives and cursor
exclusion. Miri tests host stores and safe guard facades, not invented SDK
account memory.

Runtime fixtures use real SDK accounts and SBF v3/v0 in every configured memory
mapping (leading with SBF v3 while retaining v0 compatibility). They check exact independent bytes after scalar, collection, option,
owned and depth-limit edits; lease/resize, signer/PDA initialization, rent,
prefunding, aliases, Drop/forget, CPI and rollback. Host injected failures cover
returned-error/reacquisition paths unavailable in the pinned runtime. Some
callee failures abort an invocation instead of returning to cleanup; runtime
assertions require rollback. Allocating owned SBF examples use bounded small
counts and the default 32 KiB heap. Their results do not establish affordable
arbitrary-sized owned decoding.

The devnet replay compared 1,284<!-- num:devnet.replay.base_cases --> base cases with their local runtime results.
[Devnet receipt](verification/results/devnet/summary.log) ·
[Structured results](verification/results/devnet/summary.json)

The local validator matched Mollusk on 1,294<!-- num:localnet.replay.base_cases --> base cases and 24<!-- num:localnet.replay.large_cases --> near-10 MiB
cases (1,318<!-- num:localnet.replay.total_cases --> total), including the resulting account bytes and fixture CU in every case.
[Local validator receipt](verification/results/localnet/summary.log) ·
[Structured results](verification/results/localnet/summary.json)

Mutation controls retain the complete viable inventory, baseline and expected
outcomes. [Directed controls](verification/mutant-controls.tsv) and
[source controls](verification/control-markers.tsv) are independent quality
gates. Renaming a harness must preserve its inventory row, widths, unwind and
covers. Control markers stay beside their guarded transition.

The main mutation cohort runs the `blubber` library test executable, including
the folded prepared-initialization controls for matching bytes, minimum size
and handwritten measurement replay. The gate checks each control cohort in
cargo-mutants' own library baseline. The search progress mutation uses its
dedicated point-read test.

## Encoders and initialization

The generic encoder proofs start at projected inputs satisfying their contracts.
They cover leaf/key bytes, products, options, struct descriptor coherence,
fixed/indexed lists/maps, complete graph validity, exact destination frames,
measurement purity, replay observations, prepared input transport and native
publication. Applications need no verifier job, enrollment or proof receipt.

Derive/type projection glue remains trusted and tested. Equal-width field swaps
can remain schema-valid and retain the same wire identity; the exact-byte
projection-swap negative test demonstrates why validity alone cannot certify
field selection. Metadata flattening and proc macro expansion are not proved.
The verified table checker establishes witness soundness independently.
Generic nested schema encoding is supported and tested in
[schema_encode.rs](crates/blubber/tests/it/schema_encode.rs), including nested
lists, empty children, complete bytes and neighbouring frames.

Account initialization writes the payload through the verified
`encoding_replay::write` after measurement and preflight. The writer's splice
and `no_unwind` guarantees apply under the projected input contract. The
folded `prepared_initialization_matches_independent_bytes_at_and_above_minimum`
test compares the full account bytes and catches a no-op `InitSource::encode`.

Schema/Fixed/MapKey audit, replay and order markers default conservatively.
Derives combine every relevant child; map keys have an independent encoder
audit. A handwritten true marker is an implementer promise, not proof of custom
code. Opaque/default-false graphs retain checked publication and required
measurement calls. Tests check first-error/call order, exact bytes and spare,
short/long encoding, changed widths, partial panic and successful fallback.
Mutation runs compile and exercise these helpers.

## Trust boundaries

| Boundary | Assumption and evidence limit |
| --- | --- |
| Rust, core, alloc | Correct safe slice/integer/UTF-8/fallible Vec contracts, borrowing and panic semantics. Both Miri models support host integration; allocation failures use safe injected controls. |
| Verus, vstd, SMT | Correct verifier, erasure and solver plus the pinned primitive contracts. The production source is checked without proof escapes. Negative queries and witness pins detect specified gaps. |
| rustc, LLVM, SBF tools | Correct macro expansion, compilation and lowering. Digests bind source/ELFs; machine code is not proved. Fresh/cached stack controls require fatal frame diagnostics at 4,096 bytes. |
| Kani, CBMC | Correct symbolic execution/solver within each inventoried width/unwind bound. Model-checking exclusions above remain explicit. |
| SDK account guards | Genuine runtime memory, shared/exclusive exclusion, copied handle identity, rejection-before-write resize and safe close/lamport APIs. Accounts must originate from Pinocchio 0.12's `account-resize` entrypoint ABI (see cross-SDK `RuntimeAccount.padding` boundary below). Host tests do not manufacture SDK account memory. |
| Runtime, System Program | Correct encoding, CPI/borrow enforcement, rent, growth accounting and transaction rollback in the pinned run setup. These are runtime tests, not Verus theorems. |
| Schemas, encoders, application | Matching metadata/encoding, semantic field selection, correct application authorisation, callback behaviour and valid writer history. Arbitrary custom code and upgrades are outside the functional claim. |

### Cross-SDK `RuntimeAccount.padding` ABI

Pinocchio 0.12 (`solana-account-view` 3.0) stores unsigned `original_data_len: u32` (little-endian) in `RuntimeAccount.padding` and enforces `new_len.saturating_sub(original_data_len) <= 10,240` inside `AccountView::resize`. Older `pinocchio` 0.9.x, Star Frame and Quasar entrypoints leave `padding` zeroed or write a signed `resize_delta: i32` into the same 4 bytes. Mixing those crates with `blubber::pinocchio` on the same account causes false `InvalidRealloc` above 10 KiB and, after a prior shrink (negative `i32` read as ~4 GiB `u32`), defeats Pinocchio's 10 KiB bounds check and risks out-of-bounds memory corruption. Programs using `blubber::pinocchio` must enter via Pinocchio 0.12's entrypoint (or an ABI-identical entrypoint that writes `original_data_len: u32` LE into `padding`) and never mix `pinocchio` 0.9.x, Star Frame or Quasar on the same account within an instruction.

All local production/test/generated roots forbid unsafe code. The isolated
competitor workspace is excluded and cannot enter a published crate's dependency
graph. Dependency implementation correctness remains a trust boundary.
Authenticated lazy loads check the owner, identity and account header, then validate
paths as they are touched. Raw writes and external handoffs require a checked
load. A successful `verify()` preserves poison. After a
destructive error, propagate failure or perform successful explicit checked
recovery; dropping a volatile flag is not recovery.

## Measured verification capacity

The [`verify-on-load` off](verification/results/policy/verify-capacity-off.log) and
[`verify-on-load` on](verification/results/policy/verify-capacity-on.log) receipts measure `PolicyState`, a fixture account containing
a fixed bool, `"ok"`, two bool-valued map entries and a list of n bools.
Each cell below is v0/v3 CU on the pinned runtime. Delta subtracts matched
lazy load CU from the whole instruction.

| n | Feature off whole CU | Feature off delta CU | Feature on whole CU | Feature on delta CU |
| ---: | ---: | ---: | ---: | ---: |
| 0 | 2463/2453 | 2014/2006 | 4784/4766 | 2014/2006 |
| 1 | 2542/2531 | 2093/2084 | 4942/4922 | 2093/2084 |
| 10 | 2758/2747 | 2309/2300 | 5374/5354 | 2309/2300 |
| 100 | 4918/4907 | 4469/4460 | 9694/9674 | 4469/4460 |
| 1000 | 26518/26507 | 26069/26060 | 52894/52874 | 26069/26060 |

With `verify-on-load` enabled, the fixture scans at load and again at explicit verification. These fixture sizes
establish neither a maximum affordable account size nor a general per-byte
rate. Wider keys, long strings and nested collections need their own budgets.

## Corrupted-byte QA evidence

The recorded receipt binds the source, corpus and runtime artefacts for the
checks below. [Corrupted-byte receipt](verification/results/policy/corrupt-qa.log)

<!-- assurance-qa:start -->
- 8 production negative controls rejected; 6 include a named replay with a digest.
- `policy_read` and `policy_edit` each had a 300-second budget, started from the committed corpus and recorded zero crashes or timeouts.
- Replay corpus: `policy_read` 61 inputs; `policy_edit` 62 inputs in each feature/architecture replay.
- `verify-on-load` off, SBF v0: 366 directed seed inputs.
- `verify-on-load` off, SBF v3: 366 directed seed inputs.
- `verify-on-load` on, SBF v0: 366 directed seed inputs.
- `verify-on-load` on, SBF v3: 366 directed seed inputs.
<!-- assurance-qa:end -->

The host targets `validate` and `edit` each had a 300-second budget, started
from the committed corpus and completed with zero crashes or timeouts.
[Host fuzz receipt](verification/results/fuzz/smoke.log)

Inputs are bounded to 65,536 bytes and 32 operations per root, one worker per
read/edit job. An independent valid-root model checks success, error kinds,
every byte and poison. Checked loads must reject invalid roots. Replay
includes reopen and self-CPI reopen across lazy/checked policy, both feature
states, both SBF architectures and configured memory mappings. Some controls
are host-only or SDK/host policy checks; their receipt states that distinction.
The QA exploration uses a labelled CU bound above the production budget; production acceptance
meters and the 4,096-byte SBF frame limit still apply. Successful lazy
operations may leave unvisited corrupted bytes intact.

## Pinned toolchain

| Component | Version and setup |
| --- | --- |
| Host Rust | 1.100.0<!-- num:toolchain.rust.host --> |
| Minimum supported Rust | 1.89.0, edition 2021 (raising MSRV is a minor version change, never a patch release) |
| Verus | 0.2026.10.18.7d82994, commit `7d829946231d6413a398f6e4160cdfe951261dad`, isolated Rust 1.99.1 |
| vstd | 0.0.0-2026-10-18-0147, default features disabled |
| Kani / CBMC | 0.68.0 / 6.11.0, nightly-2026-08-21 |
| Miri | nightly-2025-12-08, Stacked Borrows and Tree Borrows, strict provenance |
| SBF | cargo-build-sbf 4.0.0, platform-tools v1.53, LLVM 20.1.7, v3/v0 (peak frame <= 4,032 bytes across all 52 checked builds, >= 64 bytes headroom) |
| Runtime | Mollusk/bencher 0.17.1<!-- num:runtime.mollusk.version -->, Agave 4.4.1<!-- num:runtime.agave.version --> |
| Account runtime SDK | Pinocchio 0.12.0 with copy, account-view and instruction-view 3.x, pinocchio-system 0.7.0 |
| Fuzz | cargo-fuzz 0.12.0, libfuzzer-sys 0.4.13; SDK-backed ASan jobs use host Rust 1.100.0<!-- num:toolchain.rust.host --> |
| IDE | Standalone rust-analyzer 0.3.3081, host Rust 1.100.0<!-- num:toolchain.rust.host --> |

The published crates (`blubber`, `blubber-core`, `blubber-derive`) use caret
requirements for every external versioned dependency except `vstd` in
`blubber-core`, which is pinned with `=`, and the inter-crate workspace library
dependencies (`blubber-core`, `blubber`, `blubber-derive`), which are also
pinned with `=`; lockfiles bind resolved dependency versions.
Tool wrappers enforce the verification and compiler
versions independently. [Toolchain receipts](verification/results/toolchains/)
record availability, same-source smoke checks and binary/fixture hashes.
Smoke checks establish tool operation; they do not prove production containers.

## Reproduce

Put the pinned tools above on `PATH` and run these commands from the
repository root. The scripts verify tool versions before running.

| Evidence | Command |
| --- | --- |
| Host and documentation tests | `bash scripts/reproduce.sh test` |
| Documentation markers, API mentions and doctests | `bash scripts/reproduce.sh docs` |
| Published inventories and source-bound receipts | `bash scripts/reproduce.sh inventories` |
| Packaged archive install check | `bash scripts/reproduce.sh install` |
| Production core (`blubber-core`) and root theorems | `bash scripts/reproduce.sh verus` |
| Bounded harnesses and the map key identity proof | `bash scripts/reproduce.sh kani` |
| Miri (Stacked Borrows, Tree Borrows and strict provenance) | `bash scripts/reproduce.sh miri` |
| SBF stack checks and Mollusk runtime tests (`smoke` for quickstart only) | `bash scripts/reproduce.sh sbf` or `bash scripts/reproduce.sh sbf smoke` |
| Host fuzz targets (15-second setup check: `fuzz validate smoke`) | `bash scripts/reproduce.sh fuzz validate` or `bash scripts/reproduce.sh fuzz edit` |
| SBF SDK corrupt-policy fuzz targets | `bash scripts/reproduce.sh fuzz policy_read` or `bash scripts/reproduce.sh fuzz policy_edit` |
| Instruction measurements | `bash scripts/reproduce.sh cu` |
| Comparison and enum comparison measurements | `bash scripts/reproduce.sh cu compare` or `bash scripts/reproduce.sh cu compare-enums` |
| TypeScript client tests | `(cd clients/typescript && npm ci && npm test)` |

Public CI runs five jobs in the main workflow (`rust`, `typescript`,
`sbf-smoke`, `fuzz-smoke` and `verus`) plus a dedicated security workflow:
- `rust`: formatting, Clippy, documentation checks, published inventory checks, install smoke, workspace and doctests on Rust 1.100.0<!-- num:toolchain.rust.host -->, the minimum Rust 1.89.0 build, package checks for `blubber-core` and `blubber-derive`, and local link checks.
- `typescript`: `blubber-client` typechecking, build, wire identity and codec vector tests, live Codama generation, and in-process LiteSVM SBF tests.
- `sbf-smoke`: pinned `platform-tools` SBF stack checks and Mollusk smoke tests.
- `fuzz-smoke`: pinned `cargo-fuzz` host validation smoke run.
- `verus`: full Verus verification of `blubber-core` under `--no-cheating`.
- Security workflow: scheduled and change-triggered dependency advisory, licence and ban checks (`cargo-deny` and `npm audit`).

The release gate also runs Kani, both Miri models, full SBF and CU, mutation
controls and fuzzing. Both public CI (`bash scripts/reproduce.sh inventories`)
and the release gate enforce the published inventories and source-bound
receipts. The commands above rerun the public proof, model, runtime and
measurement inputs. Mutation controls run in the release gate. Their inventory
records the changed condition and the expected rejection.

The three library packages exclude the unpublished archive test oracle.
`blubber-model` and the program, test, benchmark,
fuzz, tooling and verification crates are unpublished.
