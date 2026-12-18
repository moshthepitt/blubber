# Benchmark comparison

## Reproduce the comparison

Raw measurements are in [`compare/results/all.csv`](compare/results/all.csv). The benchmark receipt in [`compare/results/receipt.json`](compare/results/receipt.json) records the inputs, tools, binary hashes and evidence for this run setup. SBF is Solana's on-chain bytecode target; v3 is the primary target and v0 stays measured alongside it.

To reproduce the whole-instruction runs on SBF v3 from the repository root, build the three comparison programs into one output directory and run `compare-harness`:

```bash
cargo-build-sbf --tools-version v1.53 --skip-tools-install --no-rustup-override --arch v3 \
  --manifest-path benchmarks/compare/program/Cargo.toml --sbf-out-dir target/compare-sbf-v3 \
  --features baselines,zeropod,wincode,pinapod,light,manifest -- --locked
cargo-build-sbf --tools-version v1.53 --skip-tools-install --no-rustup-override --arch v3 \
  --manifest-path benchmarks/compare/star/Cargo.toml --sbf-out-dir target/compare-sbf-v3 -- --locked
cargo-build-sbf --tools-version v1.53 --skip-tools-install --no-rustup-override --arch v3 \
  --manifest-path benchmarks/compare/slab/Cargo.toml --sbf-out-dir target/compare-sbf-v3 -- --locked

SBF_OUT_DIR=target/compare-sbf-v3 COMPARE_ARCH=v3 \
  COMPARE_LIBS=0,1,2,3,4,5,6,7,8,9,10,11,12,13,14 COMPARE_OUT=target/compare-v3.json \
  cargo +1.100.0 run --manifest-path benchmarks/compare/Cargo.toml -p compare-harness \
  --features competitors --release --locked
```

For SBF v0, pass `--arch v0`, `COMPARE_ARCH=v0` and a v0 output path. To measure heap watermarks, rebuild the three programs with the `heap` feature enabled (`--features baselines,zeropod,wincode,pinapod,light,manifest,heap` on `program` and `--features heap` on `star` and `slab`) and run `compare-harness` with `COMPARE_HEAP=1`. To run the mainnet 32 KiB default-heap cohort (`n=100, 1000`), pass `COMPARE_HEAP_LIMIT=32768 COMPARE_SIZES=100,1000` with `COMPARE_OUT=benchmarks/compare/results/mainnet-32k-v3.json` (or `v0`).

On SBF v3 at 1,000 items, Blubber v0.5 lazy `List<u64>` sum takes 6,488 CU versus 10,294 for Bytemuck. `List<u64>` per-element `set_all` takes 10,523 CU, and bulk `set_all_fill` (`fixed_mut().fill(...)`) takes 4,518 CU (down from v0.4's 4,716 CU). `Map<Address, u64>` `set_all` drops to 4,526 CU (down 11% from v0.4's 5,069 CU, via `fixed_mut().fill_values(...)`), and `Map<Address, u64>` lookup takes 628 CU versus 425 for Zeropod.

For string collections at 1,000 items, growing every string in a list takes 87,117 CU versus 202,917 for Star Frame (57% less CU). Rewriting every string in a map from its old value takes 555,783 CU versus 878,112 for Zeropod (37% less CU; Borsh runs out of heap).

These are whole-instruction totals for the measured methods and load policies; SBF v0 totals sit alongside them in [`compare/results/all.csv`](compare/results/all.csv). In `all.csv`, the 15 library IDs (`0..=14`) match the rows in [`#source-inventory`](#source-inventory), where `blubber_trusted` (ID `13`) is "Blubber lazy", `blubber_checked` (ID `14`) is "Blubber checked", and `blubber` (ID `1`) is a mixed checked-read / unchecked-edit baseline.

## Method

The harness runs on Mollusk 0.17.1, Agave 4.4.1 and platform-tools 1.53. The main tables configure an instruction meter of 40,000,000 CU and a 256 KiB heap so large whole-collection rewrites finish instead of hitting Solana's default 32 KiB limit. A separate [`#mainnet-32-kib-heap-cohort`](#mainnet-32-kib-heap-cohort) runs the same ELFs at 32 KiB (`32,768` B) heap so mainnet survival is measured directly alongside the 256 KiB tables.

Each run starts with one fresh, writable program-owned account with enough prepaid rent for growth, so no rent-transfer CPI runs. Mollusk enables all runtime features (`all_enabled()`) and uses the default rent rate of 6,960 lamports per byte; see [`benchmarks/CU.md#reproduce`](CU.md#reproduce) for the one-time mainnet feature check.

Whole CU, idle and delta follow the definitions in [`docs/performance.md#measure-the-whole-handler`](../docs/performance.md#measure-the-whole-handler); see [`benchmarks/CU.md#read-a-row`](CU.md#read-a-row) for column details. A separate diagnostic build measures dynamic heap memory as forward bump consumption before a sentinel; OOM means a run exhausted that heap.

String lists start with 8-byte hexadecimal strings, and constant fill replaces every item with one 17-byte string. Rewriting from the old value computes a distinct replacement per item.

In Blubber v0.5, both [`blubber_adapter.rs`](compare/program/src/blubber_adapter.rs) and [`blubber_checked_adapter.rs`](compare/program/src/blubber_checked_adapter.rs) use the unified public Pinocchio closure API (`pinocchio::read_with` / `pinocchio::edit` for checked, `pinocchio::read_unchecked_with` / `pinocchio::edit_unchecked` for lazy), `Grow::None` for equal-size or shrinking operations, exact `Grow::Spare { bytes, payer: Payer::Prepaid }` for growth, `pinocchio::trim` on shrinks, per-element `fixed_mut().set(i, v)` for `List<u64> set_all`, `fixed_mut().fill(...)` for `List<u64> set_all_fill`, `fixed_mut().fill_values(...)` for `Map<Address, u64> set_all`, and `replace(...)` for whole-collection string rewrites.

A sorted map stores keys in canonical order. Middle-key fixtures derive ordered keys from even ordinals and use an absent odd key for insertion, so a middle-key lookup hits Blubber's first binary-search probe. Critbit maps those fixture keys to a smaller integer representation. For other lookup positions and shared prefixes, see [`benchmarks/CU.md#read-a-row`](CU.md#read-a-row).

An independent host oracle checks logical results, read checksums and full expected bytes where supported, and requires idle and failed runs to leave every byte untouched. For Sokoban, Light Zero Copy and PinaPod, the harness checks decoded logical values because inactive fixed slots differ across libraries.

## Load policy and scope

Blubber's lazy (`read_unchecked` / `edit_unchecked`) and checked (`read` / `edit`) load modes follow [`docs/trust-model.md#choose-a-load`](../docs/trust-model.md#choose-a-load). The Bytemuck fixture reserves all 1,000 slots up front (8,008 bytes at 100 items, versus 816 bytes for lazy Blubber) and fails when pushed past capacity.

The [`#source-inventory`](#source-inventory) table counts pre-expansion `unsafe` tokens in pinned `src/` files, excluding dependencies and expanded derives, and records the Apache-2.0 licence for all three Blubber rows. See [`ASSURANCE.md#trust-boundaries`](../ASSURANCE.md#trust-boundaries).

## Find losses and failed runs

Compare successful rows by whole CU. Unsupported cases have no result, and [`#failed-observations`](#failed-observations) lists recorded failures. Read each number alongside its load policy, account byte size and run status. For the loss shortlist within the same load policy, see [`benchmarks/compare/GAPS.md#gaps-within-the-same-load-policy`](compare/GAPS.md#gaps-within-the-same-load-policy).

## Source inventory

The source review and measurements cover the pinned commits (`12559a8c3238` is the v0.5.0 benchmark snapshot recorded in [`compare/results/receipt.json`](compare/results/receipt.json); later red-team and doc commits post-date those snapshot numbers - rerun `compare-harness` above to measure `HEAD`). This comparison includes Star Frame, which I helped build. Unsafe counts are pre-expansion `unsafe` syntax tokens in `src/`, including macro bodies and test modules, after stripping comments and literals. They exclude dependencies and expanded derives. Counts describe source, not safety.

| CSV ID | Library | Version | Pinned commit | Pinned date | Licence | Unsafe syntax |
|---:|---|---|---|---|---|---|
| 0 | Borsh | 1.8.1 | [fe778bec428d](https://github.com/near/borsh-rs/tree/fe778bec428d5b44cd4922c896af0a7c39a863dd) | 2026-08-26 | MIT OR Apache-2.0 | 6 |
| 1 | Blubber mixed (`blubber` in `all.csv`, checked reads / unchecked edits) | 0.5.0 | [12559a8c3238](../README.md) | 2026-12-17 | Apache-2.0 | 0 |
| 2 | Star Frame | 0.30.0 | [6936d582a942](https://github.com/staratlasmeta/star_frame/tree/6936d582a942760b67728059be651473645ee099) | 2026-02-26 | Apache-2.0 | 164 |
| 3 | Bytemuck | 1.25.2 | [f363643e951a](https://github.com/Lokathor/bytemuck/tree/f363643e951a7ac9e4b9921de982f2b0918902e3) | 2026-07-19 | Zlib OR Apache-2.0 OR MIT | 332 |
| 4 | Sokoban | 0.3.3 | [f8ecce2c50c1](https://github.com/Ellipsis-Labs/sokoban/tree/f8ecce2c50c12e6b8731b59ecdb3a1f43769a094) | 2024-08-23 | MIT OR Apache-2.0 | 29 |
| 5 | Zeropod | 0.4.0 | [8a607caf7861](https://github.com/blueshift-gg/zeropod/tree/8a607caf7861c932786e3f7d8759a7c066671b25) | 2026-10-14 | Apache-2.0 | 173 |
| 6 | Wincode | 0.6.3 | [2d9cc7a2e974](https://github.com/anza-xyz/wincode/tree/2d9cc7a2e974d726ced31ac1ad3c645113f685f0) | 2026-10-19 | Apache-2.0 | 457 |
| 7 | PinaPod | 0.4.7 | [c1b89cc19693](https://github.com/pina-rs/pinapod/tree/c1b89cc19693f0952eb9990e23e48acbd992f2c7) | 2026-10-21 | Apache-2.0 | 84 |
| 8 | Light | 0.6.0 | [b0fe3f2ed33a](https://github.com/Lightprotocol/light-protocol/tree/b0fe3f2ed33acaf4b2ad7e025a2dccefdd0e0515) | 2026-01-20 | Apache-2.0 | 0 |
| 9 | Anchor slab | 2.0.0-rc.2 | [7d68eb325f29](https://github.com/otter-sec/anchor/tree/7d68eb325f297013a5e0903ddd698fe26218f5a3) | 2026-10-22 | Apache-2.0 | 112 |
| 10 | Critbit | 0.3.3 | [f8ecce2c50c1](https://github.com/Ellipsis-Labs/sokoban/tree/f8ecce2c50c12e6b8731b59ecdb3a1f43769a094) | 2024-08-23 | MIT OR Apache-2.0 | 29 |
| 11 | Manifest | 1.2.0 | [5f4272ec0674](https://github.com/CKS-Systems/manifest/tree/5f4272ec067459dc6ed761331319678edcd25f51) | 2026-10-22 | GPLv3 (repository `LICENSE`; declared `lib/LICENSE` absent) | 7 |
| 12 | Manifest checked | 1.2.0 | [5f4272ec0674](https://github.com/CKS-Systems/manifest/tree/5f4272ec067459dc6ed761331319678edcd25f51) | 2026-10-22 | GPLv3 (repository `LICENSE`; declared `lib/LICENSE` absent) | 7 |
| 13 | Blubber lazy (`blubber_trusted` in `all.csv`) | 0.5.0 | [12559a8c3238](../README.md) | 2026-12-17 | Apache-2.0 | 0 |
| 14 | Blubber checked (`blubber_checked` in `all.csv`) | 0.5.0 | [12559a8c3238](../README.md) | 2026-12-17 | Apache-2.0 | 0 |

## Storage and load policy

| Library | Storage | Normal load validation |
|---|---|---|
| Borsh | dynamic owned | whole decode; lengths and UTF-8; default BTreeMap does not enforce input key order |
| Blubber lazy | unsized borrowed | O(1) header and discriminator (`read_unchecked` / `edit_unchecked`); touched paths checked lazily |
| Blubber checked | unsized borrowed | explicit checked reads and edits (`read` / `edit`): complete root, strict keys and UTF-8 |
| Star Frame | unsized borrowed | fixed bit patterns and geometry; indexed children and UTF-8 checked on access; no map key-order scan |
| Bytemuck | fixed 1000 | POD size and alignment; adapter length <= 1000; u64 has no invalid bit patterns |
| Sokoban | fixed 1000 | POD size and alignment; no tree-link, colour, or key-order validation |
| Zeropod | unsized borrowed | whole value lengths and UTF-8; map ordering not checked |
| Wincode | dynamic owned and borrowed | checked lengths, allocation limits, UTF-8, alignment; borrowed numeric map assumes key order |
| PinaPod | compact vector bound 1001; `List<Str>` fixed 17-byte strings | whole compact schema: lengths, allocation geometry and UTF-8 |
| Light | fixed runtime 1000 | extent, alignment and length <= capacity; u64 has no invalid bit patterns |
| Anchor slab | growable contiguous slab of fixed-size entries | owner, discriminator, header and tail extent and alignment, len <= capacity; genuine SDK exclusion; default guardrails on |
| Critbit | fixed 1000 leaves + 2000 tree nodes; projected 128-bit keys | configured POD size and alignment; short inputs can panic; links and prefixes unchecked |
| Manifest | growable arena; 56-byte slots, 32-byte caller header | caller header geometry only; native tree constructor assumes a well-formed graph |
| Manifest checked | growable arena; 56-byte slots, 32-byte caller header | upstream reachable-graph bounds and alignment, cycles, parents, colours, black height, ordering and cached max; equal keys allowed; free list remains caller trust |

## Verification, growth and integration

The upstream entries describe source review at each pinned commit. The comparison ran the measured operations. Blubber verification is covered in [`ASSURANCE.md`](../ASSURANCE.md). "Raw bytes" means the caller supplies account ownership, discriminators, rent and borrow lifetimes.

| Library | Formal verification evidence | Reallocation handling | Account integration |
|---|---|---|---|
| Borsh | No proof inventory found in inspected crate | exact resize, encode on mutation | raw bytes |
| Blubber lazy | Verus `--no-cheating`, Kani and Miri (see [`ASSURANCE.md`](../ASSURANCE.md)) | explicit `Grow::None` or exact `Grow::Spare`; `pinocchio::trim` on shrink | native Pinocchio closure adapter |
| Blubber checked | Verus `--no-cheating`, Kani and Miri (see [`ASSURANCE.md`](../ASSURANCE.md)) | explicit `Grow::None` or exact `Grow::Spare`; `pinocchio::trim` on shrink | native Pinocchio closure adapter |
| Star Frame | Miri tests present; no formal proof inventory found | native SDK resizes during edits; no reserve | native older SDK or custom integration |
| Bytemuck | No formal proof inventory found in inspected crate | none; full capacity reserved | raw bytes |
| Sokoban | No formal proof inventory found in inspected crate | none; full capacity reserved | raw bytes |
| Zeropod | Kani field-move harness and Miri present; not rerun | owned replacement; exact resize before root edit | raw bytes |
| Wincode | Audits and fuzzing documented; no formal proof inventory found | exact resize and encode; numeric slice set in place | raw bytes |
| PinaPod | Kani including generated compact schemas; Miri present; not rerun | count changes resize; `List<Str>` String<17> has a fixed 18-byte slot | raw bytes |
| Light | No container proof inventory found in inspected crate | none; capacity fixed at initialisation | raw bytes |
| Anchor slab | Kani capacity and length harnesses and Miri regression suites present; not rerun | resize_to_capacity(n+1) before push; truncate keeps capacity; rent prepaid | native SDK and native Slab<H,T> |
| Critbit | Fuzz targets present; no formal proof inventory found | none; full capacity reserved | raw bytes |
| Manifest | Certora hypertree and RB specs with proof-build modelling; not rerun | exact one-slot realloc on exhaustion; free-list reuse; no shrink; rent prepaid | raw bytes |
| Manifest checked | same Certora evidence; upstream graph validator measured | same exact slot growth and free-list policy as native view | raw bytes |

## Lazy and checked columns

Both Blubber columns run the same operation bodies, allocation rules and output checks under the two load policies in [`docs/trust-model.md#choose-a-load`](../docs/trust-model.md#choose-a-load). Cells below are whole CU (signed delta from the matching idle); every matching idle and size (`n=0, 1, 10, 100, 1000` on v0 and v3) is recorded in [`all.csv`](compare/results/all.csv).

### SBF v3 load policies

| Workload | Operation | n | Checked | Lazy |
|---|---|---|---|---|
| List<u64> | read_all | 10 | 816 (+76) | 548 (+76) |
| List<u64> | read_all | 100 | 1,356 (+616) | 1,088 (+616) |
| List<u64> | read_all | 1000 | 6,756 (+6,016) | 6,488 (+6,016) |
| List<u64> | get_middle | 10 | 759 (+19) | 491 (+19) |
| List<u64> | get_middle | 100 | 759 (+19) | 491 (+19) |
| List<u64> | get_middle | 1000 | 759 (+19) | 491 (+19) |
| List<u64> | set_all | 10 | 899 (+240) | 623 (+230) |
| List<u64> | set_all | 100 | 1,799 (+1,140) | 1,523 (+1,130) |
| List<u64> | set_all | 1000 | 10,799 (+10,140) | 10,523 (+10,130) |
| List<u64> | push | 10 | 1,474 (+815) | 1,193 (+800) |
| List<u64> | push | 100 | 1,474 (+815) | 1,193 (+800) |
| List<u64> | push | 1000 | 1,474 (+815) | 1,193 (+800) |
| List<u64> | remove_front | 10 | 1,497 (+838) | 1,226 (+833) |
| List<u64> | remove_front | 100 | 1,497 (+838) | 1,226 (+833) |
| List<u64> | remove_front | 1000 | 1,685 (+1,026) | 1,414 (+1,021) |
| Map<Address, u64> | lookup | 10 | 1,239 (+125) | 628 (+125) |
| Map<Address, u64> | lookup | 100 | 3,129 (+125) | 628 (+125) |
| Map<Address, u64> | lookup | 1000 | 22,029 (+125) | 628 (+125) |
| Map<Address, u64> | insert_middle | 10 | 2,385 (+1,383) | 1,761 (+1,367) |
| Map<Address, u64> | insert_middle | 100 | 4,714 (+1,822) | 2,200 (+1,806) |
| Map<Address, u64> | insert_middle | 1000 | 24,575 (+2,783) | 3,161 (+2,767) |
| Map<Address, u64> | remove | 10 | 2,240 (+1,238) | 1,628 (+1,234) |
| Map<Address, u64> | remove | 100 | 3,983 (+1,091) | 1,481 (+1,087) |
| Map<Address, u64> | remove | 1000 | 23,353 (+1,561) | 1,951 (+1,557) |
| Map<Address, u64> | set_all | 10 | 1,184 (+182) | 566 (+172) |
| Map<Address, u64> | set_all | 100 | 3,434 (+542) | 926 (+532) |
| Map<Address, u64> | set_all | 1000 | 25,934 (+4,142) | 4,526 (+4,132) |
| Map<Address, u64> | iterate_sum | 10 | 1,192 (+78) | 581 (+78) |
| Map<Address, u64> | iterate_sum | 100 | 3,622 (+618) | 1,121 (+618) |
| Map<Address, u64> | iterate_sum | 1000 | 27,922 (+6,018) | 6,521 (+6,018) |
| List<Str> | read_all | 10 | 4,053 (+3,030) | 3,380 (+3,029) |
| List<Str> | read_all | 100 | 30,776 (+28,500) | 28,850 (+28,499) |
| List<Str> | read_all | 1000 | 298,076 (+283,200) | 283,550 (+283,199) |
| List<Str> | set_equal | 10 | 1,947 (+891) | 1,273 (+890) |
| List<Str> | set_equal | 100 | 3,200 (+891) | 1,273 (+890) |
| List<Str> | set_equal | 1000 | 15,800 (+891) | 1,273 (+890) |
| List<Str> | grow_one | 10 | 2,570 (+1,514) | 1,884 (+1,501) |
| List<Str> | grow_one | 100 | 6,270 (+3,961) | 4,331 (+3,948) |
| List<Str> | grow_one | 1000 | 42,836 (+27,927) | 28,297 (+27,914) |
| List<Str> | grow_all | 10 | 2,635 (+1,579) | 1,951 (+1,568) |
| List<Str> | grow_all | 100 | 11,628 (+9,319) | 9,691 (+9,308) |
| List<Str> | grow_all | 1000 | 101,654 (+86,745) | 87,117 (+86,734) |
| List<Str> | grow_all_old | 10 | 6,693 (+5,637) | 6,012 (+5,629) |
| List<Str> | grow_all_old | 100 | 50,183 (+47,874) | 48,249 (+47,866) |
| List<Str> | grow_all_old | 1000 | 484,323 (+469,414) | 469,789 (+469,406) |
| Map<Address, Str> | lookup | 10 | 1,822 (+497) | 852 (+497) |
| Map<Address, Str> | lookup | 100 | 5,145 (+497) | 852 (+497) |
| Map<Address, Str> | lookup | 1000 | 38,445 (+497) | 852 (+497) |
| Map<Address, Str> | insert_middle | 10 | 3,312 (+1,960) | 2,331 (+1,948) |
| Map<Address, Str> | insert_middle | 100 | 9,493 (+4,818) | 5,189 (+4,806) |
| Map<Address, Str> | insert_middle | 1000 | 67,343 (+29,368) | 29,739 (+29,356) |
| Map<Address, Str> | grow_all_old | 10 | 7,843 (+6,491) | 6,866 (+6,483) |
| Map<Address, Str> | grow_all_old | 100 | 61,143 (+56,468) | 56,843 (+56,460) |
| Map<Address, Str> | grow_all_old | 1000 | 593,383 (+555,408) | 555,783 (+555,400) |

## SBF v3, n=10

Cells are whole CU (signed operation delta from the matching load-only idle). "Full" is a failed capacity-limited operation.

### List<u64>

| Library | read_all | get_middle | set_all | push | remove_front |
|---|---|---|---|---|---|
| Borsh | 642 (+107) | 545 (+10) | 990 (+466) | 1,134 (+610) | 956 (+432) |
| Blubber lazy | 548 (+76) | 491 (+19) | 623 (+230) | 1,193 (+800) | 1,226 (+833) |
| Blubber checked | 816 (+76) | 759 (+19) | 899 (+240) | 1,474 (+815) | 1,497 (+838) |
| Star Frame | 511 (+178) | 343 (+10) | 482 (+50) | 539 (+107) | 564 (+132) |
| Bytemuck | 394 (+117) | 285 (+8) | 321 (+42) | 288 (+9) | 304 (+25) |
| Zeropod | 415 (+118) | 305 (+8) | 547 (+189) | 719 (+361) | 588 (+230) |
| Wincode | 431 (+112) | 324 (+5) | 321 (+41) | 747 (+306) | 635 (+194) |
| PinaPod | 402 (+102) | 306 (+6) | 616 (+317) | 762 (+463) | 673 (+374) |
| Light | 396 (+113) | 296 (+13) | 330 (+45) | 300 (+15) | 479 (+194) |
| Anchor slab | 377 (+113) | 278 (+14) | 333 (+59) | 356 (+82) | 329 (+55) |

### Map<Address, u64>

| Library | lookup | insert_middle | remove | set_all | iterate_sum |
|---|---|---|---|---|---|
| Borsh | 2,472 (+158) | 3,824 (+1,526) | 3,570 (+1,272) | 3,616 (+1,318) | 2,617 (+303) |
| Blubber lazy | 628 (+125) | 1,761 (+1,367) | 1,628 (+1,234) | 566 (+172) | 581 (+78) |
| Blubber checked | 1,239 (+125) | 2,385 (+1,383) | 2,240 (+1,238) | 1,184 (+182) | 1,192 (+78) |
| Star Frame | 537 (+199) | 955 (+520) | 758 (+323) | 502 (+67) | 515 (+177) |
| Sokoban | 353 (+85) | 548 (+278) | 730 (+460) | 1,280 (+1,010) | 1,350 (+1,082) |
| Zeropod | 425 (+127) | 4,235 (+1,344) | 4,020 (+1,129) | 3,996 (+1,105) | 419 (+121) |
| Wincode | 517 (+155) | 3,361 (+904) | 3,239 (+782) | 383 (+44) | 473 (+111) |
| Critbit | 707 (+441) | 981 (+713) | 708 (+440) | 1,473 (+1,205) | 1,540 (+1,274) |
| Manifest | 440 (+94) | 679 (+366) | 701 (+388) | 723 (+410) | 808 (+462) |
| Manifest checked | 7,958 (+94) | 8,197 (+366) | 8,219 (+388) | 8,241 (+410) | 8,326 (+462) |

### List<Str>

| Library | read_all | set_equal | grow_one | grow_all | grow_all_old |
|---|---|---|---|---|---|
| Borsh | 4,275 (+1,075) | 4,146 (+964) | 4,188 (+1,006) | 4,457 (+1,275) | 5,456 (+2,274) |
| Blubber lazy | 3,380 (+3,029) | 1,273 (+890) | 1,884 (+1,501) | 1,951 (+1,568) | 6,012 (+5,629) |
| Blubber checked | 4,053 (+3,030) | 1,947 (+891) | 2,570 (+1,514) | 2,635 (+1,579) | 6,693 (+5,637) |
| Star Frame | 3,154 (+2,795) | 847 (+368) | 1,212 (+733) | 2,857 (+2,378) | 6,329 (+5,850) |
| Zeropod | 2,937 (+1,157) | 5,446 (+2,621) | 5,546 (+2,721) | 5,815 (+2,990) | 6,814 (+3,989) |
| Wincode | 2,772 (+1,084) | 4,607 (+1,491) | 4,649 (+1,533) | 4,918 (+1,802) | 5,917 (+2,801) |
| PinaPod | 2,854 (+1,101) | 7,807 (+6,060) | 7,956 (+6,209) | 8,881 (+7,134) | 9,866 (+8,119) |

### Map<Address, Str>

| Library | lookup | insert_middle | grow_all_old |
|---|---|---|---|
| Borsh | 5,895 (+250) | 7,737 (+2,103) | 8,730 (+3,096) |
| Blubber lazy | 852 (+497) | 2,331 (+1,948) | 6,866 (+6,483) |
| Blubber checked | 1,822 (+497) | 3,312 (+1,960) | 7,843 (+6,491) |
| Star Frame | 759 (+402) | 1,679 (+1,198) | 9,057 (+8,576) |
| Zeropod | 2,119 (+307) | 8,570 (+3,781) | 9,588 (+4,799) |
| Wincode | 3,794 (+278) | 8,077 (+2,458) | 9,043 (+3,424) |

## SBF v3, n=100

Cells are whole CU (signed operation delta from the matching load-only idle). "Full" is a failed capacity-limited operation.

### List<u64>

| Library | read_all | get_middle | set_all | push | remove_front |
|---|---|---|---|---|---|
| Borsh | 3,072 (+1,007) | 2,075 (+10) | 5,850 (+3,796) | 5,634 (+3,580) | 5,456 (+3,402) |
| Blubber lazy | 1,088 (+616) | 491 (+19) | 1,523 (+1,130) | 1,193 (+800) | 1,226 (+833) |
| Blubber checked | 1,356 (+616) | 759 (+19) | 1,799 (+1,140) | 1,474 (+815) | 1,497 (+838) |
| Star Frame | 2,041 (+1,708) | 343 (+10) | 842 (+410) | 539 (+107) | 564 (+132) |
| Bytemuck | 1,294 (+1,017) | 285 (+8) | 681 (+402) | 288 (+9) | 304 (+25) |
| Zeropod | 1,405 (+1,108) | 305 (+8) | 907 (+549) | 719 (+361) | 588 (+230) |
| Wincode | 1,331 (+1,012) | 324 (+5) | 681 (+401) | 747 (+306) | 635 (+194) |
| PinaPod | 1,302 (+1,002) | 306 (+6) | 976 (+677) | 762 (+463) | 673 (+374) |
| Light | 1,296 (+1,013) | 296 (+13) | 690 (+405) | 300 (+15) | 1,559 (+1,274) |
| Anchor slab | 1,277 (+1,013) | 278 (+14) | 693 (+419) | 356 (+82) | 329 (+55) |

### Map<Address, u64>

| Library | lookup | insert_middle | remove | set_all | iterate_sum |
|---|---|---|---|---|---|
| Borsh | 19,814 (+218) | 30,754 (+11,174) | 30,132 (+10,552) | 32,141 (+12,561) | 22,632 (+3,036) |
| Blubber lazy | 628 (+125) | 2,200 (+1,806) | 1,481 (+1,087) | 926 (+532) | 1,121 (+618) |
| Blubber checked | 3,129 (+125) | 4,714 (+1,822) | 3,983 (+1,091) | 3,434 (+542) | 3,622 (+618) |
| Star Frame | 537 (+199) | 1,210 (+775) | 758 (+323) | 1,042 (+607) | 2,045 (+1,707) |
| Sokoban | 495 (+227) | 670 (+400) | 1,197 (+927) | 9,049 (+8,779) | 9,749 (+9,481) |
| Zeropod | 425 (+127) | 33,706 (+8,583) | 33,111 (+7,988) | 35,050 (+9,927) | 1,409 (+1,111) |
| Wincode | 574 (+212) | 48,461 (+4,170) | 48,337 (+4,046) | 743 (+404) | 1,373 (+1,011) |
| Critbit | 987 (+721) | 1,256 (+988) | 885 (+617) | 10,758 (+10,490) | 11,455 (+11,189) |
| Manifest | 518 (+172) | 754 (+441) | 921 (+608) | 4,314 (+4,001) | 5,389 (+5,043) |
| Manifest checked | 70,259 (+172) | 70,495 (+441) | 70,662 (+608) | 74,055 (+4,001) | 75,130 (+5,043) |

### List<Str>

| Library | read_all | set_equal | grow_one | grow_all | grow_all_old |
|---|---|---|---|---|---|
| Borsh | 39,375 (+10,705) | 37,086 (+8,434) | 37,128 (+8,476) | 40,097 (+11,445) | 50,096 (+21,444) |
| Blubber lazy | 28,850 (+28,499) | 1,273 (+890) | 4,331 (+3,948) | 9,691 (+9,308) | 48,249 (+47,866) |
| Blubber checked | 30,776 (+28,500) | 3,200 (+891) | 6,270 (+3,961) | 11,628 (+9,319) | 50,183 (+47,874) |
| Star Frame | 28,174 (+27,815) | 847 (+368) | 1,518 (+1,039) | 21,037 (+20,558) | 54,839 (+54,360) |
| Zeropod | 26,607 (+11,507) | 49,186 (+23,951) | 49,286 (+24,051) | 52,255 (+27,020) | 62,254 (+37,019) |
| Wincode | 23,742 (+10,714) | 40,067 (+13,191) | 40,109 (+13,233) | 43,078 (+16,202) | 53,077 (+26,201) |
| PinaPod | 25,624 (+10,911) | 69,679 (+54,972) | 69,828 (+55,121) | 79,455 (+64,748) | 89,080 (+74,373) |

### Map<Address, Str>

| Library | lookup | insert_middle | grow_all_old |
|---|---|---|---|
| Borsh | 52,911 (+310) | 68,913 (+16,323) | 82,613 (+30,023) |
| Blubber lazy | 852 (+497) | 5,189 (+4,806) | 56,843 (+56,460) |
| Blubber checked | 5,145 (+497) | 9,493 (+4,818) | 61,143 (+56,468) |
| Star Frame | 789 (+432) | 2,354 (+1,873) | 106,465 (+105,984) |
| Zeropod | 16,699 (+1,297) | 75,275 (+31,801) | 88,987 (+45,513) |
| Wincode | 55,880 (+276) | 95,770 (+18,807) | 110,019 (+33,056) |

## SBF v3, n=1000

Cells are whole CU (signed operation delta from the matching load-only idle). "Full" is a failed capacity-limited operation.

### List<u64>

| Library | read_all | get_middle | set_all | push | remove_front |
|---|---|---|---|---|---|
| Borsh | 27,480 (+10,007) | 17,483 (+10) | 54,558 (+37,096) | 50,641 (+33,179) | 50,585 (+33,123) |
| Blubber lazy | 6,488 (+6,016) | 491 (+19) | 10,523 (+10,130) | 1,193 (+800) | 1,414 (+1,021) |
| Blubber checked | 6,756 (+6,016) | 759 (+19) | 10,799 (+10,140) | 1,474 (+815) | 1,685 (+1,026) |
| Star Frame | 17,341 (+17,008) | 343 (+10) | 4,442 (+4,010) | 539 (+107) | 585 (+153) |
| Bytemuck | 10,294 (+10,017) | 285 (+8) | 4,281 (+4,002) | full | 325 (+46) |
| Zeropod | 11,305 (+11,008) | 305 (+8) | 4,551 (+4,171) | 785 (+405) | 652 (+272) |
| Wincode | 10,331 (+10,012) | 324 (+5) | 4,281 (+4,001) | 813 (+350) | 699 (+236) |
| PinaPod | 10,302 (+10,002) | 306 (+6) | 4,598 (+4,299) | 828 (+529) | 737 (+438) |
| Light | 10,296 (+10,013) | 296 (+13) | 4,290 (+4,005) | full | 12,380 (+12,095) |
| Anchor slab | 10,277 (+10,013) | 278 (+14) | 4,293 (+4,019) | 356 (+82) | 350 (+76) |

### Map<Address, u64>

| Library | lookup | insert_middle | remove | set_all | iterate_sum |
|---|---|---|---|---|---|
| Borsh | 188,940 (+458) | 292,445 (+103,979) | 291,440 (+102,974) | 313,377 (+124,911) | 218,818 (+30,336) |
| Blubber lazy | 628 (+125) | 3,161 (+2,767) | 1,951 (+1,557) | 4,526 (+4,132) | 6,521 (+6,018) |
| Blubber checked | 22,029 (+125) | 24,575 (+2,783) | 23,353 (+1,561) | 25,934 (+4,142) | 27,922 (+6,018) |
| Star Frame | 537 (+199) | 1,535 (+1,100) | 827 (+392) | 6,442 (+6,007) | 17,345 (+17,007) |
| Sokoban | 582 (+314) | full | 1,524 (+1,254) | 85,668 (+85,398) | 92,668 (+92,400) |
| Zeropod | 425 (+127) | 319,828 (+77,175) | 318,838 (+76,185) | 340,705 (+98,052) | 11,309 (+11,011) |
| Wincode | 631 (+269) | 708,400 (+37,144) | 708,263 (+37,007) | 4,343 (+4,004) | 10,373 (+10,011) |
| Critbit | 1,266 (+1,000) | full | 1,062 (+794) | 102,663 (+102,395) | 109,660 (+109,394) |
| Manifest | 572 (+226) | 811 (+498) | 1,161 (+848) | 40,710 (+40,397) | 51,685 (+51,339) |
| Manifest checked | 835,564 (+226) | 835,803 (+498) | 836,153 (+848) | 875,702 (+40,397) | 886,677 (+51,339) |

### List<Str>

| Library | read_all | set_equal | grow_one | grow_all | grow_all_old |
|---|---|---|---|---|---|
| Borsh | 390,945 (+107,005) | 367,056 (+83,134) | 367,098 (+83,176) | 397,093 (+113,171) | 497,092 (+213,170) |
| Blubber lazy | 283,550 (+283,199) | 1,273 (+890) | 28,297 (+27,914) | 87,117 (+86,734) | 469,789 (+469,406) |
| Blubber checked | 298,076 (+283,200) | 15,800 (+891) | 42,836 (+27,927) | 101,654 (+86,745) | 484,323 (+469,414) |
| Star Frame | 278,374 (+278,015) | 847 (+368) | 4,268 (+3,789) | 202,917 (+202,438) | 540,019 (+539,540) |
| Zeropod | 263,307 (+115,007) | 486,586 (+237,251) | 486,686 (+237,351) | 516,681 (+267,346) | 616,680 (+367,345) |
| Wincode | 233,442 (+107,014) | 394,667 (+130,191) | 394,709 (+130,233) | 424,704 (+160,228) | 524,703 (+260,227) |
| PinaPod | 253,324 (+109,011) | 689,003 (+544,696) | 689,152 (+544,845) | 786,917 (+642,610) | 883,004 (+738,697) |

### Map<Address, Str>

| Library | lookup | insert_middle | grow_all_old |
|---|---|---|---|
| Borsh | 516,914 (+550) | 670,744 (+154,391) | heap exhausted |
| Blubber lazy | 852 (+497) | 29,739 (+29,356) | 555,783 (+555,400) |
| Blubber checked | 38,445 (+497) | 67,343 (+29,368) | 593,383 (+555,408) |
| Star Frame | 843 (+486) | 8,003 (+7,522) | 1,287,238 (+1,286,757) |
| Zeropod | 161,350 (+10,048) | 733,279 (+307,731) | 878,112 (+452,564) |
| Wincode | 783,388 (+491) | 1,181,954 (+182,659) | 1,328,840 (+329,545) |

### SBF v0 load policies

| Workload | Operation | n | Checked | Lazy |
|---|---|---|---|---|
| List<u64> | read_all | 1000 | 6,758 (+6,016) | 6,491 (+6,017) |
| List<u64> | get_middle | 1000 | 761 (+19) | 494 (+20) |
| List<u64> | set_all | 1000 | 10,802 (+10,143) | 10,528 (+10,133) |
| List<u64> | push | 1000 | 1,486 (+827) | 1,204 (+809) |
| List<u64> | remove_front | 1000 | 1,689 (+1,030) | 1,420 (+1,025) |
| Map<Address, u64> | lookup | 1000 | 22,031 (+125) | 630 (+125) |
| Map<Address, u64> | insert_middle | 1000 | 24,586 (+2,792) | 3,170 (+2,774) |
| Map<Address, u64> | remove | 1000 | 23,362 (+1,568) | 1,957 (+1,561) |
| Map<Address, u64> | set_all | 1000 | 25,939 (+4,145) | 4,531 (+4,135) |
| Map<Address, u64> | iterate_sum | 1000 | 27,924 (+6,018) | 6,523 (+6,018) |
| List<Str> | read_all | 1000 | 298,079 (+283,199) | 283,553 (+283,200) |
| List<Str> | set_equal | 1000 | 15,826 (+912) | 1,297 (+911) |
| List<Str> | grow_one | 1000 | 42,361 (+27,447) | 27,817 (+27,431) |
| List<Str> | grow_all | 1000 | 101,667 (+86,753) | 87,125 (+86,739) |
| List<Str> | grow_all_old | 1000 | 484,338 (+469,424) | 469,799 (+469,413) |
| Map<Address, Str> | lookup | 1000 | 38,449 (+497) | 854 (+497) |
| Map<Address, Str> | insert_middle | 1000 | 68,854 (+30,874) | 31,246 (+30,861) |
| Map<Address, Str> | grow_all_old | 1000 | 593,394 (+555,414) | 555,790 (+555,405) |

## SBF v0, n=1000

Cells are whole CU (signed operation delta from the matching load-only idle). "Full" is a failed capacity-limited operation.

### List<u64>

| Library | read_all | get_middle | set_all | push | remove_front |
|---|---|---|---|---|---|
| Borsh | 27,481 (+10,007) | 17,484 (+10) | 54,559 (+37,096) | 50,642 (+33,179) | 50,586 (+33,123) |
| Blubber lazy | 6,491 (+6,017) | 494 (+20) | 10,528 (+10,133) | 1,204 (+809) | 1,420 (+1,025) |
| Blubber checked | 6,758 (+6,016) | 761 (+19) | 10,802 (+10,143) | 1,486 (+827) | 1,689 (+1,030) |
| Star Frame | 17,341 (+17,008) | 343 (+10) | 4,442 (+4,010) | 539 (+107) | 585 (+153) |
| Bytemuck | 10,295 (+10,017) | 286 (+8) | 4,282 (+4,002) | full | 326 (+46) |
| Zeropod | 11,306 (+11,008) | 306 (+8) | 4,552 (+4,171) | 786 (+405) | 653 (+272) |
| Wincode | 10,332 (+10,012) | 325 (+5) | 4,282 (+4,001) | 814 (+350) | 700 (+236) |
| PinaPod | 10,303 (+10,002) | 307 (+6) | 4,602 (+4,302) | 832 (+532) | 744 (+444) |
| Light | 10,297 (+10,013) | 297 (+13) | 4,291 (+4,005) | full | 12,381 (+12,095) |
| Anchor slab | 10,277 (+10,013) | 278 (+14) | 4,293 (+4,019) | 356 (+82) | 350 (+76) |

### Map<Address, u64>

| Library | lookup | insert_middle | remove | set_all | iterate_sum |
|---|---|---|---|---|---|
| Borsh | 188,944 (+458) | 292,449 (+103,979) | 291,444 (+102,974) | 313,381 (+124,911) | 218,822 (+30,336) |
| Blubber lazy | 630 (+125) | 3,170 (+2,774) | 1,957 (+1,561) | 4,531 (+4,135) | 6,523 (+6,018) |
| Blubber checked | 22,031 (+125) | 24,586 (+2,792) | 23,362 (+1,568) | 25,939 (+4,145) | 27,924 (+6,018) |
| Star Frame | 537 (+199) | 1,535 (+1,100) | 827 (+392) | 6,442 (+6,007) | 17,345 (+17,007) |
| Sokoban | 583 (+314) | full | 1,525 (+1,254) | 85,669 (+85,398) | 92,669 (+92,400) |
| Zeropod | 426 (+127) | 319,832 (+77,175) | 318,842 (+76,185) | 340,709 (+98,052) | 11,310 (+11,011) |
| Wincode | 632 (+269) | 708,401 (+37,144) | 708,264 (+37,007) | 4,344 (+4,004) | 10,374 (+10,011) |
| Critbit | 1,267 (+1,000) | full | 1,063 (+794) | 102,664 (+102,395) | 109,661 (+109,394) |
| Manifest | 573 (+226) | 812 (+498) | 1,162 (+848) | 40,711 (+40,397) | 51,686 (+51,339) |
| Manifest checked | 835,565 (+226) | 835,804 (+498) | 836,154 (+848) | 875,703 (+40,397) | 886,678 (+51,339) |

### List<Str>

| Library | read_all | set_equal | grow_one | grow_all | grow_all_old |
|---|---|---|---|---|---|
| Borsh | 390,946 (+107,005) | 367,057 (+83,134) | 367,099 (+83,176) | 397,094 (+113,171) | 497,093 (+213,170) |
| Blubber lazy | 283,553 (+283,200) | 1,297 (+911) | 27,817 (+27,431) | 87,125 (+86,739) | 469,799 (+469,413) |
| Blubber checked | 298,079 (+283,199) | 15,826 (+912) | 42,361 (+27,447) | 101,667 (+86,753) | 484,338 (+469,424) |
| Star Frame | 278,374 (+278,015) | 847 (+368) | 4,268 (+3,789) | 202,917 (+202,438) | 540,019 (+539,540) |
| Zeropod | 263,308 (+115,007) | 486,587 (+237,251) | 486,687 (+237,351) | 516,682 (+267,346) | 616,681 (+367,345) |
| Wincode | 233,443 (+107,014) | 394,668 (+130,191) | 394,710 (+130,233) | 424,705 (+160,228) | 524,704 (+260,227) |
| PinaPod | 253,325 (+109,011) | 689,005 (+544,697) | 689,154 (+544,846) | 786,919 (+642,611) | 883,006 (+738,698) |

### Map<Address, Str>

| Library | lookup | insert_middle | grow_all_old |
|---|---|---|---|
| Borsh | 516,918 (+550) | 670,748 (+154,391) | heap exhausted |
| Blubber lazy | 854 (+497) | 31,246 (+30,861) | 555,790 (+555,405) |
| Blubber checked | 38,449 (+497) | 68,854 (+30,874) | 593,394 (+555,414) |
| Star Frame | 843 (+486) | 8,003 (+7,522) | 1,287,238 (+1,286,757) |
| Zeropod | 161,351 (+10,048) | 733,283 (+307,731) | 878,116 (+452,564) |
| Wincode | 783,389 (+491) | 1,181,955 (+182,659) | 1,328,841 (+329,545) |

## Enum workloads

Whole-instruction CU for single-enum reads, in-place updates and variant switches (exact-size accounts, prepaid rent, zero CPIs).

To reproduce the enum workloads on SBF v3 from the repository root, build `compare-program` and `compare-star` with enum support and run `compare-harness` with `COMPARE_ENUMS=1`:

```bash
cargo-build-sbf --tools-version v1.53 --skip-tools-install --no-rustup-override --arch v3 \
  --manifest-path benchmarks/compare/program/Cargo.toml --sbf-out-dir target/compare-enums-v3 \
  --features enums,zeropod,pinapod -- --locked
cargo-build-sbf --tools-version v1.53 --skip-tools-install --no-rustup-override --arch v3 \
  --manifest-path benchmarks/compare/star/Cargo.toml --sbf-out-dir target/compare-enums-v3 \
  --features enums -- --locked

SBF_OUT_DIR=target/compare-enums-v3 COMPARE_ARCH=v3 COMPARE_ENUMS=1 \
  COMPARE_OUT=target/compare-v3-enums.json \
  cargo +1.100.0 run --manifest-path benchmarks/compare/Cargo.toml -p compare-harness \
  --features enums --release --locked
```

For SBF v0, pass `--arch v0`, `COMPARE_ARCH=v0` and a v0 output path. The harness checks the return value, exact account bytes and allocation length, and absence of CPI for each row.

| Shape | Read or match | Update | Switch |
|---|---|---|---|
| Variable | Sum the bytes of `Label("resting")` | Grow the label to `"replacement"` | Replace the label with the unit arm |
| Fixed width | Read the amount in `Bid(42)` | Replace it with `Bid(89)` | Replace it with `Ask(89)` |

Rows start from exact-size accounts with prepaid rent. The fixed-arm payloads both occupy 8 bytes. Blubber uses a typed account header, lazy authenticated loads and `pinocchio::trim` on the switch to the unit arm. Star Frame uses native account wrappers and its unsized enum API for both shapes. Zeropod uses validated borrowed reads and typed root replacement with an owned replacement value. Borsh decodes the owned enum and encodes the replacement on writes. PinaPod uses validated compact enum reads and patches with a 1-byte length prefix for the bounded label.

Star Frame's unsized enum and PinaPod's compact enum support unit arms and one tuple payload per arm; a named record with multiple fields takes a separate payload type in those APIs. PinaPod's fixed enum derive supports unit arms, so its fixed-width result here uses equal-width payloads in a compact enum. Borsh and Zeropod also use their general enum codecs for the fixed-width row. Anchor slab's adapter in this workspace covers only the fixed integer list.

### SBF v3 enums

| Library | Variable read/match | Variable update | Variable switch | Fixed read/match | Fixed update | Fixed switch |
|---|---|---|---|---|---|---|
| Borsh | 611 | 706 | 593 | 257 | 330 | 329 |
| Blubber lazy | 1,001 | 911 | 811 | 299 | 255 | 254 |
| Star Frame | 496 | 694 | 594 | 271 | 469 | 471 |
| Zeropod | 444 | 614 | 501 | 241 | 236 | 235 |
| PinaPod | 464 | 703 | 642 | 239 | 267 | 266 |

### SBF v0 enums

| Library | Variable read/match | Variable update | Variable switch | Fixed read/match | Fixed update | Fixed switch |
|---|---|---|---|---|---|---|
| Borsh | 615 | 710 | 597 | 261 | 334 | 333 |
| Blubber lazy | 1,005 | 918 | 816 | 303 | 259 | 258 |
| Star Frame | 496 | 694 | 594 | 271 | 469 | 471 |
| Zeropod | 447 | 618 | 505 | 244 | 240 | 239 |
| PinaPod | 467 | 707 | 646 | 242 | 271 | 270 |

## Account bytes and format limits

Initial physical account bytes, before each independent operation. Dynamic formats have no spare tail bytes; fixed baselines reserve 1,000 slots even when empty. PinaPod `List<Str>` reserves 17 payload bytes within each active string slot. Max `n` is a format-size calculation for the initial 8-byte strings within a 10 MiB account, capped by the configured collection bound. It is not a measured maximum executable `n`: heap, CU, per-invocation growth and framework limits can bind first. The variable list format has a separate empty case; the calculation uses the non-empty stride.

| Library | Workload | n=0 | n=1 | n=10 | n=100 | n=1000 | Max n in 10 MiB |
|---|---|---|---|---|---|---|---|
| Borsh | List<u64> | 4 | 12 | 84 | 804 | 8004 | 1,310,719 |
| Borsh | Map<Address, u64> | 4 | 44 | 404 | 4004 | 40004 | 262,143 |
| Borsh | List<Str> | 4 | 16 | 124 | 1204 | 12004 | 873,813 |
| Borsh | Map<Address, Str> | 4 | 48 | 444 | 4404 | 44004 | 238,312 |
| Blubber lazy | List<u64> | 16 | 24 | 96 | 816 | 8016 | 1,310,718 |
| Blubber lazy | Map<Address, u64> | 16 | 56 | 416 | 4016 | 40016 | 262,143 |
| Blubber lazy | List<Str> | 16 | 24 | 132 | 1212 | 12012 | 873,812 |
| Blubber lazy | Map<Address, Str> | 16 | 60 | 456 | 4416 | 44016 | 238,312 |
| Blubber checked | List<u64> | 16 | 24 | 96 | 816 | 8016 | 1,310,718 |
| Blubber checked | Map<Address, u64> | 16 | 56 | 416 | 4016 | 40016 | 262,143 |
| Blubber checked | List<Str> | 16 | 24 | 132 | 1212 | 12012 | 873,812 |
| Blubber checked | Map<Address, Str> | 16 | 60 | 456 | 4416 | 44016 | 238,312 |
| Star Frame | List<u64> | 4 | 12 | 84 | 804 | 8004 | 1,310,719 |
| Star Frame | Map<Address, u64> | 4 | 44 | 404 | 4004 | 40004 | 262,143 |
| Star Frame | List<Str> | 12 | 28 | 172 | 1612 | 16012 | 655,359 |
| Star Frame | Map<Address, Str> | 12 | 60 | 492 | 4812 | 48012 | 218,453 |
| Bytemuck | List<u64> | 8008 | 8008 | 8008 | 8008 | 8008 | 1,000 |
| Sokoban | Map<Address, u64> | 56032 | 56032 | 56032 | 56032 | 56032 | 1,000 |
| Zeropod | List<u64> | 4 | 12 | 84 | 804 | 8004 | 1,310,719 |
| Zeropod | Map<Address, u64> | 4 | 44 | 404 | 4004 | 40004 | 262,143 |
| Zeropod | List<Str> | 4 | 16 | 124 | 1204 | 12004 | 873,813 |
| Zeropod | Map<Address, Str> | 4 | 48 | 444 | 4404 | 44004 | 238,312 |
| Wincode | List<u64> | 8 | 16 | 88 | 808 | 8008 | 1,310,719 |
| Wincode | Map<Address, u64> | 8 | 48 | 408 | 4008 | 40008 | 262,143 |
| Wincode | List<Str> | 8 | 24 | 168 | 1608 | 16008 | 655,359 |
| Wincode | Map<Address, Str> | 8 | 56 | 488 | 4808 | 48008 | 218,453 |
| PinaPod | List<u64> | 2 | 10 | 82 | 802 | 8002 | 1,001 |
| PinaPod | List<Str> | 2 | 20 | 182 | 1802 | 18002 | 1,001 |
| Light | List<u64> | 8016 | 8016 | 8016 | 8016 | 8016 | 1,000 |
| Anchor slab | List<u64> | 16 | 24 | 96 | 816 | 8016 | 1,310,718 |
| Critbit | Map<Address, u64> | 120048 | 120048 | 120048 | 120048 | 120048 | 1,000 |
| Manifest | Map<Address, u64> | 32 | 88 | 592 | 5632 | 56032 | 187,245 |
| Manifest checked | Map<Address, u64> | 32 | 88 | 592 | 5632 | 56032 | 187,245 |

## Heap high water

Separate diagnostic ELFs measure total bump-allocator bytes handed out during the instruction (including freed allocations and alignment padding) rather than live memory at any single instant. Every successful row has its own heap and idle-heap values in [`all.csv`](compare/results/all.csv). OOM rows have no final watermark and stay recorded as failures.

| Arch | Library | Largest successful n=1000 heap, bytes | Operation |
|---|---|---|---|
| v3 | Borsh | 251,008 | Map<Address, Str> insert_middle |
| v3 | Blubber lazy | 97,000 | Map<Address, Str> grow_all_old |
| v3 | Blubber checked | 97,000 | Map<Address, Str> grow_all_old |
| v3 | Star Frame | 132,928 | Map<Address, Str> grow_all_old |
| v3 | Bytemuck | 0 | List<u64> read_all |
| v3 | Sokoban | 200 | Map<Address, u64> set_all |
| v3 | Zeropod | 195,912 | Map<Address, Str> grow_all_old |
| v3 | Wincode | 132,848 | Map<Address, Str> grow_all_old |
| v3 | PinaPod | 24,000 | List<u64> push |
| v3 | Light | 7,992 | List<u64> remove_front |
| v3 | Anchor slab | 0 | List<u64> read_all |
| v3 | Critbit | 200 | Map<Address, u64> set_all |
| v3 | Manifest | 0 | Map<Address, u64> lookup |
| v3 | Manifest checked | 27,376 | Map<Address, u64> lookup |
| v0 | Borsh | 251,008 | Map<Address, Str> insert_middle |
| v0 | Blubber lazy | 97,000 | Map<Address, Str> grow_all_old |
| v0 | Blubber checked | 97,000 | Map<Address, Str> grow_all_old |
| v0 | Star Frame | 132,928 | Map<Address, Str> grow_all_old |
| v0 | Bytemuck | 0 | List<u64> read_all |
| v0 | Sokoban | 200 | Map<Address, u64> set_all |
| v0 | Zeropod | 195,912 | Map<Address, Str> grow_all_old |
| v0 | Wincode | 132,848 | Map<Address, Str> grow_all_old |
| v0 | PinaPod | 24,000 | List<u64> push |
| v0 | Light | 7,992 | List<u64> remove_front |
| v0 | Anchor slab | 0 | List<u64> read_all |
| v0 | Critbit | 200 | Map<Address, u64> set_all |
| v0 | Manifest | 0 | Map<Address, u64> lookup |
| v0 | Manifest checked | 27,376 | Map<Address, u64> lookup |

## Mainnet 32 KiB heap cohort

Solana's default on-chain heap is 32 KiB (`32,768` bytes) unless a transaction requests extra heap via `ComputeBudgetInstruction::request_heap_frame`. The tables below re-run the exact same SBF v3 and v0 ELFs at `COMPARE_HEAP_LIMIT=32768` for `n=100` and `n=1000` (raw outputs in [`mainnet-32k-v3.json`](compare/results/mainnet-32k-v3.json) and [`mainnet-32k-v0.json`](compare/results/mainnet-32k-v0.json)).

At `n=100`, every library completes all of its supported operations within 32 KiB. At `n=1000`, Blubber lazy and Blubber checked pass 16 of 18 core operations (and 17 of 19 including `List<u64> set_all_fill`): all fixed-width and single-element operations use 0 B heap, and `List<Str> grow_all` uses 16,000 B heap for its `Vec<&str>` slice argument. Only the two caller-materialised `grow_all_old` rewrites exceed 32 KiB because the benchmark adapter collects 1,000 derived 17-byte strings in a `Vec<[u8; 17]>` before replacing the collection.

For comparison at `n=1000`, Star Frame passes 15 of 18 (hitting OOM on `List<Str> grow_all` and both `grow_all_old` rewrites), Zeropod and Wincode pass 11 of 18 (7 OOM each), and Borsh passes 5 of 18 (13 OOM, failing every map and string operation). Fixed-capacity baselines (`Bytemuck`, `Sokoban`, `Light`, `Critbit`) use 0 B heap and fail only their capacity-limited growth op (`full`).

### SBF v3, 32 KiB heap

| Library | n=100 passed | n=1000 passed | n=1000 heap OOM | Failed n=1000 operations |
|---|---|---|---|---|
| Borsh | 18/18 | 5/18 | 13 | `Map<Address, u64> lookup` (OOM), `Map<Address, u64> insert_middle` (OOM), `Map<Address, u64> remove` (OOM), `Map<Address, u64> set_all` (OOM), `Map<Address, u64> iterate_sum` (OOM), `List<Str> read_all` (OOM), `List<Str> set_equal` (OOM), `List<Str> grow_one` (OOM), `List<Str> grow_all` (OOM), `List<Str> grow_all_old` (OOM), `Map<Address, Str> lookup` (OOM), `Map<Address, Str> insert_middle` (OOM), `Map<Address, Str> grow_all_old` (OOM) |
| Blubber lazy | 18/18 | 16/18 | 2 | `List<Str> grow_all_old` (OOM), `Map<Address, Str> grow_all_old` (OOM) |
| Blubber checked | 18/18 | 16/18 | 2 | `List<Str> grow_all_old` (OOM), `Map<Address, Str> grow_all_old` (OOM) |
| Star Frame | 18/18 | 15/18 | 3 | `List<Str> grow_all` (OOM), `List<Str> grow_all_old` (OOM), `Map<Address, Str> grow_all_old` (OOM) |
| Bytemuck | 5/5 | 4/5 | 0 | `List<u64> push` (full) |
| Sokoban | 5/5 | 4/5 | 0 | `Map<Address, u64> insert_middle` (full) |
| Zeropod | 18/18 | 11/18 | 7 | `Map<Address, u64> insert_middle` (OOM), `Map<Address, u64> remove` (OOM), `Map<Address, u64> set_all` (OOM), `List<Str> grow_all` (OOM), `List<Str> grow_all_old` (OOM), `Map<Address, Str> insert_middle` (OOM), `Map<Address, Str> grow_all_old` (OOM) |
| Wincode | 18/18 | 11/18 | 7 | `Map<Address, u64> insert_middle` (OOM), `Map<Address, u64> remove` (OOM), `List<Str> grow_all` (OOM), `List<Str> grow_all_old` (OOM), `Map<Address, Str> lookup` (OOM), `Map<Address, Str> insert_middle` (OOM), `Map<Address, Str> grow_all_old` (OOM) |
| PinaPod | 10/10 | 10/10 | 0 | none |
| Light | 5/5 | 4/5 | 0 | `List<u64> push` (full) |
| Anchor slab | 5/5 | 5/5 | 0 | none |
| Critbit | 5/5 | 4/5 | 0 | `Map<Address, u64> insert_middle` (full) |
| Manifest | 5/5 | 5/5 | 0 | none |
| Manifest checked | 5/5 | 5/5 | 0 | none |

### SBF v0, 32 KiB heap

| Library | n=100 passed | n=1000 passed | n=1000 heap OOM | Failed n=1000 operations |
|---|---|---|---|---|
| Borsh | 18/18 | 5/18 | 13 | `Map<Address, u64> lookup` (OOM), `Map<Address, u64> insert_middle` (OOM), `Map<Address, u64> remove` (OOM), `Map<Address, u64> set_all` (OOM), `Map<Address, u64> iterate_sum` (OOM), `List<Str> read_all` (OOM), `List<Str> set_equal` (OOM), `List<Str> grow_one` (OOM), `List<Str> grow_all` (OOM), `List<Str> grow_all_old` (OOM), `Map<Address, Str> lookup` (OOM), `Map<Address, Str> insert_middle` (OOM), `Map<Address, Str> grow_all_old` (OOM) |
| Blubber lazy | 18/18 | 16/18 | 2 | `List<Str> grow_all_old` (OOM), `Map<Address, Str> grow_all_old` (OOM) |
| Blubber checked | 18/18 | 16/18 | 2 | `List<Str> grow_all_old` (OOM), `Map<Address, Str> grow_all_old` (OOM) |
| Star Frame | 18/18 | 15/18 | 3 | `List<Str> grow_all` (OOM), `List<Str> grow_all_old` (OOM), `Map<Address, Str> grow_all_old` (OOM) |
| Bytemuck | 5/5 | 4/5 | 0 | `List<u64> push` (full) |
| Sokoban | 5/5 | 4/5 | 0 | `Map<Address, u64> insert_middle` (full) |
| Zeropod | 18/18 | 11/18 | 7 | `Map<Address, u64> insert_middle` (OOM), `Map<Address, u64> remove` (OOM), `Map<Address, u64> set_all` (OOM), `List<Str> grow_all` (OOM), `List<Str> grow_all_old` (OOM), `Map<Address, Str> insert_middle` (OOM), `Map<Address, Str> grow_all_old` (OOM) |
| Wincode | 18/18 | 11/18 | 7 | `Map<Address, u64> insert_middle` (OOM), `Map<Address, u64> remove` (OOM), `List<Str> grow_all` (OOM), `List<Str> grow_all_old` (OOM), `Map<Address, Str> lookup` (OOM), `Map<Address, Str> insert_middle` (OOM), `Map<Address, Str> grow_all_old` (OOM) |
| PinaPod | 10/10 | 10/10 | 0 | none |
| Light | 5/5 | 4/5 | 0 | `List<u64> push` (full) |
| Anchor slab | 5/5 | 5/5 | 0 | none |
| Critbit | 5/5 | 4/5 | 0 | `Map<Address, u64> insert_middle` (full) |
| Manifest | 5/5 | 5/5 | 0 | none |
| Manifest checked | 5/5 | 5/5 | 0 | none |

## Failed observations

| Arch | Library | Workload | n | Operation | Result |
|---|---|---|---|---|---|
| v0 | Borsh | Map<Address, Str> | 1000 | grow_all_old | heap_exhausted |
| v0 | Bytemuck | List<u64> | 1000 | push | capacity_exhausted |
| v0 | Sokoban | Map<Address, u64> | 1000 | insert_middle | capacity_exhausted |
| v0 | Light | List<u64> | 1000 | push | capacity_exhausted |
| v0 | Critbit | Map<Address, u64> | 1000 | insert_middle | capacity_exhausted |
| v3 | Borsh | Map<Address, Str> | 1000 | grow_all_old | heap_exhausted |
| v3 | Bytemuck | List<u64> | 1000 | push | capacity_exhausted |
| v3 | Sokoban | Map<Address, u64> | 1000 | insert_middle | capacity_exhausted |
| v3 | Light | List<u64> | 1000 | push | capacity_exhausted |
| v3 | Critbit | Map<Address, u64> | 1000 | insert_middle | capacity_exhausted |
