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

For SBF v0, pass `--arch v0`, `COMPARE_ARCH=v0` and a v0 output path. To measure heap watermarks, rebuild the three programs with the `heap` feature enabled (`--features baselines,zeropod,wincode,pinapod,light,manifest,heap` on `program` and `--features heap` on `star` and `slab`) and run `compare-harness` with `COMPARE_HEAP=1`. The calibration replay in `benchmarks/compare/harness/src/calibrate.rs` is not self-contained because it expects `traversal-mixed-v0.csv` and `traversal-mixed-v3.csv` baseline files under `benchmarks/` that are not shipped in this repository.

On SBF v3 at 1,000 items, Blubber lazy list sum costs 10,529 CU versus 10,294 for Bytemuck; map lookup costs 666 versus 425 for Zeropod. Growing every string in a list costs 48,756 CU versus 202,917 for Star Frame. Rewriting every string in a map from its old value costs 172,971 CU versus 878,112 for Zeropod. These are whole-instruction totals for the measured methods and load policies; SBF v0 totals sit alongside them in [`compare/results/all.csv`](compare/results/all.csv).

## Method

The harness runs on Mollusk 0.17.1, Agave 4.4.1 and platform-tools 1.53. It configures an instruction meter of 40,000,000 CU and a 256 KiB heap so large rewrites finish instead of hitting the default 32 KiB production limit. Each run starts with one fresh, writable program-owned account with enough prepaid rent for growth, so no rent-transfer CPI runs. Mollusk enables all runtime features (`all_enabled()`) and uses the default rent rate of 6,960 lamports per byte; see [`benchmarks/CU.md#reproduce`](CU.md#reproduce) for the one-time mainnet feature check.

Whole CU, idle and delta follow the definitions in [`docs/performance.md#measure-the-whole-handler`](../docs/performance.md#measure-the-whole-handler); see [`benchmarks/CU.md#read-a-row`](CU.md#read-a-row) for column details. A separate diagnostic build measures dynamic heap memory as forward bump consumption before a sentinel; OOM means a run exhausted that heap.

Calibration replays the primary traversal fixtures, while the comparison fixtures include their own dispatch and checksum work. String lists start with 8-byte hexadecimal strings, and constant fill replaces every item with one 17-byte string. Rewriting from the old value computes a distinct replacement per item.

In the map rewrite, both [`blubber_adapter.rs`](compare/program/src/blubber_adapter.rs) and [`blubber_checked_adapter.rs`](compare/program/src/blubber_checked_adapter.rs) call `MapMut<K, Str>::rewrite_values_with`. On SBF v0 at 1,000 items, lazy Blubber uses fewer whole CU than Zeropod (172,976 CU versus 878,116 CU), a lower delta (172,331 CU versus 452,564 CU), and less heap (17,000 bytes versus 195,912 bytes). Borsh hits OOM on both v3 and v0. For the separate checked caller, see [`benchmarks/TRAVERSAL.md#staging-and-heap`](TRAVERSAL.md#staging-and-heap).

A sorted map stores keys in canonical order. Middle-key fixtures derive ordered keys from even ordinals and use an absent odd key for insertion, so a middle-key lookup hits Blubber's first binary-search probe. Critbit maps those fixture keys to a smaller integer representation. For other lookup positions and shared prefixes, see [`benchmarks/CU.md#read-a-row`](CU.md#read-a-row).

An independent host oracle checks logical results, read checksums and full expected bytes where supported, and requires idle and failed runs to leave every byte untouched. For Sokoban, Light Zero Copy and PinaPod, the harness checks decoded logical values because inactive fixed slots differ across libraries.

## Load policy and scope

A lazy load checks the account header up front and checks fields as you read them. A checked load scans all used bytes before returning a view or calling your edit closure. The Bytemuck fixture reserves all 1,000 slots up front (8,008 bytes at 100 items, versus 816 bytes for lazy Blubber) and fails when pushed past capacity.

The [`#source-inventory`](#source-inventory) table counts pre-expansion `unsafe` tokens in pinned `src/` files, excluding dependencies and expanded derives, and records the Apache-2.0 licence for both Blubber rows. See [`ASSURANCE.md#trust-boundaries`](../ASSURANCE.md#trust-boundaries).

## Find losses and failed runs

Compare successful rows by whole CU. Unsupported cases have no result, and [`#failed-observations`](#failed-observations) lists recorded failures. Read each number alongside its load policy, account byte size and run status. For the loss shortlist within the same load policy, see [`benchmarks/compare/GAPS.md#gaps-within-the-same-load-policy`](compare/GAPS.md#gaps-within-the-same-load-policy).

## Source inventory

The source review and measurements refer to the pinned commits. This comparison includes Star Frame, which I helped build. Unsafe counts are pre-expansion `unsafe` syntax tokens in `src/`, including macro bodies and test modules, after stripping comments and literals. They exclude dependencies and expanded derives. Counts describe source, not safety.

| Library | Version | Pinned commit | Pinned date | Licence | Unsafe syntax |
|---|---|---|---|---|---|
| Borsh | 1.8.1 | [fe778bec428d](https://github.com/near/borsh-rs/tree/fe778bec428d5b44cd4922c896af0a7c39a863dd) | 2026-08-26 | MIT OR Apache-2.0 | 6 |
| Blubber lazy | 0.4.0 | [1747bc258293](../README.md) | 2026-12-14 | Apache-2.0 | 0 |
| Blubber checked | 0.4.0 | [1747bc258293](../README.md) | 2026-12-14 | Apache-2.0 | 0 |
| Star Frame | 0.30.0 | [6936d582a942](https://github.com/staratlasmeta/star_frame/tree/6936d582a942760b67728059be651473645ee099) | 2026-02-26 | Apache-2.0 | 164 |
| Bytemuck | 1.25.2 | [f363643e951a](https://github.com/Lokathor/bytemuck/tree/f363643e951a7ac9e4b9921de982f2b0918902e3) | 2026-07-19 | Zlib OR Apache-2.0 OR MIT | 332 |
| Sokoban | 0.3.3 | [f8ecce2c50c1](https://github.com/Ellipsis-Labs/sokoban/tree/f8ecce2c50c12e6b8731b59ecdb3a1f43769a094) | 2024-08-23 | MIT OR Apache-2.0 | 29 |
| Zeropod | 0.4.0 | [8a607caf7861](https://github.com/blueshift-gg/zeropod/tree/8a607caf7861c932786e3f7d8759a7c066671b25) | 2026-10-14 | Apache-2.0 | 173 |
| Wincode | 0.6.3 | [2d9cc7a2e974](https://github.com/anza-xyz/wincode/tree/2d9cc7a2e974d726ced31ac1ad3c645113f685f0) | 2026-10-19 | Apache-2.0 | 457 |
| PinaPod | 0.4.7 | [c1b89cc19693](https://github.com/pina-rs/pinapod/tree/c1b89cc19693f0952eb9990e23e48acbd992f2c7) | 2026-10-21 | Apache-2.0 | 84 |
| Light | 0.6.0 | [b0fe3f2ed33a](https://github.com/Lightprotocol/light-protocol/tree/b0fe3f2ed33acaf4b2ad7e025a2dccefdd0e0515) | 2026-01-20 | Apache-2.0 | 0 |
| Anchor slab | 2.0.0-rc.2 | [7d68eb325f29](https://github.com/otter-sec/anchor/tree/7d68eb325f297013a5e0903ddd698fe26218f5a3) | 2026-10-22 | Apache-2.0 | 112 |
| Critbit | 0.3.3 | [f8ecce2c50c1](https://github.com/Ellipsis-Labs/sokoban/tree/f8ecce2c50c12e6b8731b59ecdb3a1f43769a094) | 2024-08-23 | MIT OR Apache-2.0 | 29 |
| Manifest | 1.2.0 | [5f4272ec0674](https://github.com/CKS-Systems/manifest/tree/5f4272ec067459dc6ed761331319678edcd25f51) | 2026-10-22 | GPLv3 (repository LICENSE; declared lib/LICENSE absent) | 7 |
| Manifest checked | 1.2.0 | [5f4272ec0674](https://github.com/CKS-Systems/manifest/tree/5f4272ec067459dc6ed761331319678edcd25f51) | 2026-10-22 | GPLv3 (repository LICENSE; declared lib/LICENSE absent) | 7 |

## Storage and load policy

| Library | Storage | Normal load validation |
|---|---|---|
| Borsh | dynamic owned | whole decode; lengths and UTF-8; default BTreeMap does not enforce input key order |
| Blubber lazy | unsized borrowed | O(1) header and discriminator; caller guarantees valid program-written bytes; touched paths checked lazily |
| Blubber checked | unsized borrowed | explicit checked reads and mutable loads: complete root, strict keys and UTF-8 |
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
| Blubber lazy | Verus kernel; bounded Kani typed checks (repository gates) | default UpTo(0); these mutable rows explicitly select Max; commit trims | native Pinocchio lazy and checked managed lifecycle |
| Blubber checked | Verus kernel; bounded Kani typed checks (repository gates) | default UpTo(0); these mutable rows explicitly select Max; commit trims | native Pinocchio lazy and checked managed lifecycle |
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

Blubber checked scans all used bytes on reads and edits. Blubber lazy checks touched paths after account authentication. Both columns keep the same operation bodies, allocation and successful-work contract. Cells below are whole CU (signed delta); every matching idle and size (`n=0, 1, 10, 100, 1000` on v0 and v3) is recorded in [all.csv](compare/results/all.csv).

### SBF v3 load policies

| Workload | Operation | n | Checked | Lazy |
|---|---|---|---|---|
| List<u64> | read_all | 10 | 930 (+122) | 629 (+120) |
| List<u64> | read_all | 100 | 1,830 (+1,022) | 1,529 (+1,020) |
| List<u64> | read_all | 1000 | 10,830 (+10,022) | 10,529 (+10,020) |
| List<u64> | get_middle | 10 | 839 (+31) | 533 (+24) |
| List<u64> | get_middle | 100 | 839 (+31) | 533 (+24) |
| List<u64> | get_middle | 1000 | 839 (+31) | 533 (+24) |
| List<u64> | set_all | 10 | 1,255 (+277) | 923 (+277) |
| List<u64> | set_all | 100 | 1,795 (+817) | 1,463 (+817) |
| List<u64> | set_all | 1000 | 7,195 (+6,217) | 6,863 (+6,217) |
| List<u64> | push | 10 | 1,671 (+693) | 1,339 (+693) |
| List<u64> | push | 100 | 1,671 (+693) | 1,339 (+693) |
| List<u64> | push | 1000 | 1,671 (+693) | 1,339 (+693) |
| List<u64> | remove_front | 10 | 1,258 (+280) | 911 (+265) |
| List<u64> | remove_front | 100 | 1,258 (+280) | 911 (+265) |
| List<u64> | remove_front | 1000 | 1,343 (+365) | 996 (+350) |
| Map<Address, u64> | lookup | 10 | 1,304 (+123) | 666 (+128) |
| Map<Address, u64> | lookup | 100 | 3,194 (+123) | 666 (+128) |
| Map<Address, u64> | lookup | 1000 | 22,094 (+123) | 666 (+128) |
| Map<Address, u64> | insert_middle | 10 | 2,855 (+1,520) | 2,164 (+1,517) |
| Map<Address, u64> | insert_middle | 100 | 5,228 (+2,003) | 2,647 (+2,000) |
| Map<Address, u64> | insert_middle | 1000 | 24,681 (+2,556) | 3,200 (+2,553) |
| Map<Address, u64> | remove | 10 | 2,541 (+1,206) | 1,847 (+1,200) |
| Map<Address, u64> | remove | 100 | 4,431 (+1,206) | 1,847 (+1,200) |
| Map<Address, u64> | remove | 1000 | 23,607 (+1,482) | 2,123 (+1,476) |
| Map<Address, u64> | set_all | 10 | 1,800 (+465) | 1,109 (+462) |
| Map<Address, u64> | set_all | 100 | 4,050 (+825) | 1,469 (+822) |
| Map<Address, u64> | set_all | 1000 | 26,550 (+4,425) | 5,069 (+4,422) |
| Map<Address, u64> | iterate_sum | 10 | 1,320 (+139) | 682 (+144) |
| Map<Address, u64> | iterate_sum | 100 | 4,110 (+1,039) | 1,582 (+1,044) |
| Map<Address, u64> | iterate_sum | 1000 | 32,010 (+10,039) | 10,582 (+10,044) |
| List<Str> | read_all | 10 | 4,164 (+3,143) | 3,430 (+3,107) |
| List<Str> | read_all | 100 | 31,157 (+28,883) | 28,720 (+28,397) |
| List<Str> | read_all | 1000 | 301,157 (+286,283) | 281,620 (+281,297) |
| List<Str> | set_equal | 10 | 2,302 (+916) | 1,557 (+916) |
| List<Str> | set_equal | 100 | 3,555 (+916) | 1,557 (+916) |
| List<Str> | set_equal | 1000 | 16,155 (+916) | 1,557 (+916) |
| List<Str> | grow_one | 10 | 3,679 (+2,293) | 2,965 (+2,324) |
| List<Str> | grow_one | 100 | 5,788 (+3,149) | 3,416 (+2,775) |
| List<Str> | grow_one | 1000 | 27,009 (+11,770) | 7,989 (+7,348) |
| List<Str> | grow_all | 10 | 2,661 (+1,275) | 2,226 (+1,585) |
| List<Str> | grow_all | 100 | 7,154 (+4,515) | 6,456 (+5,815) |
| List<Str> | grow_all | 1000 | 52,154 (+36,915) | 48,756 (+48,115) |
| List<Str> | grow_all_old | 10 | 7,636 (+6,250) | 7,175 (+6,534) |
| List<Str> | grow_all_old | 100 | 51,306 (+48,667) | 50,222 (+49,581) |
| List<Str> | grow_all_old | 1000 | 487,220 (+471,981) | 479,836 (+479,195) |
| Map<Address, Str> | lookup | 10 | 1,883 (+555) | 872 (+548) |
| Map<Address, Str> | lookup | 100 | 5,206 (+555) | 872 (+548) |
| Map<Address, Str> | lookup | 1000 | 38,506 (+555) | 872 (+548) |
| Map<Address, Str> | insert_middle | 10 | 5,521 (+3,830) | 4,019 (+3,377) |
| Map<Address, Str> | insert_middle | 100 | 10,687 (+5,673) | 5,772 (+5,130) |
| Map<Address, Str> | insert_middle | 1000 | 60,009 (+21,695) | 20,898 (+20,256) |
| Map<Address, Str> | grow_all_old | 10 | 4,847 (+3,156) | 4,509 (+3,867) |
| Map<Address, Str> | grow_all_old | 100 | 20,371 (+15,357) | 19,770 (+19,128) |
| Map<Address, Str> | grow_all_old | 1000 | 176,272 (+137,958) | 172,971 (+172,329) |

## SBF v3, n=10

Cells are whole CU (signed operation delta from the matching load-only idle). "Full" is a failed capacity-limited operation.

### List<u64>

| Library | read_all | get_middle | set_all | push | remove_front |
|---|---|---|---|---|---|
| Borsh | 642 (+107) | 545 (+10) | 990 (+466) | 1,134 (+610) | 956 (+432) |
| Blubber lazy | 629 (+120) | 533 (+24) | 923 (+277) | 1,339 (+693) | 911 (+265) |
| Blubber checked | 930 (+122) | 839 (+31) | 1,255 (+277) | 1,671 (+693) | 1,258 (+280) |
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
| Blubber lazy | 666 (+128) | 2,164 (+1,517) | 1,847 (+1,200) | 1,109 (+462) | 682 (+144) |
| Blubber checked | 1,304 (+123) | 2,855 (+1,520) | 2,541 (+1,206) | 1,800 (+465) | 1,320 (+139) |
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
| Blubber lazy | 3,430 (+3,107) | 1,557 (+916) | 2,965 (+2,324) | 2,226 (+1,585) | 7,175 (+6,534) |
| Blubber checked | 4,164 (+3,143) | 2,302 (+916) | 3,679 (+2,293) | 2,661 (+1,275) | 7,636 (+6,250) |
| Star Frame | 3,154 (+2,795) | 847 (+368) | 1,212 (+733) | 2,857 (+2,378) | 6,329 (+5,850) |
| Zeropod | 2,937 (+1,157) | 5,446 (+2,621) | 5,546 (+2,721) | 5,815 (+2,990) | 6,814 (+3,989) |
| Wincode | 2,772 (+1,084) | 4,607 (+1,491) | 4,649 (+1,533) | 4,918 (+1,802) | 5,917 (+2,801) |
| PinaPod | 2,854 (+1,101) | 7,807 (+6,060) | 7,956 (+6,209) | 8,881 (+7,134) | 9,866 (+8,119) |

### Map<Address, Str>

| Library | lookup | insert_middle | grow_all_old |
|---|---|---|---|
| Borsh | 5,895 (+250) | 7,737 (+2,103) | 8,730 (+3,096) |
| Blubber lazy | 872 (+548) | 4,019 (+3,377) | 4,509 (+3,867) |
| Blubber checked | 1,883 (+555) | 5,521 (+3,830) | 4,847 (+3,156) |
| Star Frame | 759 (+402) | 1,679 (+1,198) | 9,057 (+8,576) |
| Zeropod | 2,119 (+307) | 8,570 (+3,781) | 9,588 (+4,799) |
| Wincode | 3,794 (+278) | 8,077 (+2,458) | 9,043 (+3,424) |

## SBF v3, n=100

Cells are whole CU (signed operation delta from the matching load-only idle). "Full" is a failed capacity-limited operation.

### List<u64>

| Library | read_all | get_middle | set_all | push | remove_front |
|---|---|---|---|---|---|
| Borsh | 3,072 (+1,007) | 2,075 (+10) | 5,850 (+3,796) | 5,634 (+3,580) | 5,456 (+3,402) |
| Blubber lazy | 1,529 (+1,020) | 533 (+24) | 1,463 (+817) | 1,339 (+693) | 911 (+265) |
| Blubber checked | 1,830 (+1,022) | 839 (+31) | 1,795 (+817) | 1,671 (+693) | 1,258 (+280) |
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
| Blubber lazy | 666 (+128) | 2,647 (+2,000) | 1,847 (+1,200) | 1,469 (+822) | 1,582 (+1,044) |
| Blubber checked | 3,194 (+123) | 5,228 (+2,003) | 4,431 (+1,206) | 4,050 (+825) | 4,110 (+1,039) |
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
| Blubber lazy | 28,720 (+28,397) | 1,557 (+916) | 3,416 (+2,775) | 6,456 (+5,815) | 50,222 (+49,581) |
| Blubber checked | 31,157 (+28,883) | 3,555 (+916) | 5,788 (+3,149) | 7,154 (+4,515) | 51,306 (+48,667) |
| Star Frame | 28,174 (+27,815) | 847 (+368) | 1,518 (+1,039) | 21,037 (+20,558) | 54,839 (+54,360) |
| Zeropod | 26,607 (+11,507) | 49,186 (+23,951) | 49,286 (+24,051) | 52,255 (+27,020) | 62,254 (+37,019) |
| Wincode | 23,742 (+10,714) | 40,067 (+13,191) | 40,109 (+13,233) | 43,078 (+16,202) | 53,077 (+26,201) |
| PinaPod | 25,624 (+10,911) | 69,679 (+54,972) | 69,828 (+55,121) | 79,455 (+64,748) | 89,080 (+74,373) |

### Map<Address, Str>

| Library | lookup | insert_middle | grow_all_old |
|---|---|---|---|
| Borsh | 52,911 (+310) | 68,913 (+16,323) | 82,613 (+30,023) |
| Blubber lazy | 872 (+548) | 5,772 (+5,130) | 19,770 (+19,128) |
| Blubber checked | 5,206 (+555) | 10,687 (+5,673) | 20,371 (+15,357) |
| Star Frame | 789 (+432) | 2,354 (+1,873) | 106,465 (+105,984) |
| Zeropod | 16,699 (+1,297) | 75,275 (+31,801) | 88,987 (+45,513) |
| Wincode | 55,880 (+276) | 95,770 (+18,807) | 110,019 (+33,056) |

## SBF v3, n=1000

Cells are whole CU (signed operation delta from the matching load-only idle). "Full" is a failed capacity-limited operation.

### List<u64>

| Library | read_all | get_middle | set_all | push | remove_front |
|---|---|---|---|---|---|
| Borsh | 27,480 (+10,007) | 17,483 (+10) | 54,558 (+37,096) | 50,641 (+33,179) | 50,585 (+33,123) |
| Blubber lazy | 10,529 (+10,020) | 533 (+24) | 6,863 (+6,217) | 1,339 (+693) | 996 (+350) |
| Blubber checked | 10,830 (+10,022) | 839 (+31) | 7,195 (+6,217) | 1,671 (+693) | 1,343 (+365) |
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
| Blubber lazy | 666 (+128) | 3,200 (+2,553) | 2,123 (+1,476) | 5,069 (+4,422) | 10,582 (+10,044) |
| Blubber checked | 22,094 (+123) | 24,681 (+2,556) | 23,607 (+1,482) | 26,550 (+4,425) | 32,010 (+10,039) |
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
| Blubber lazy | 281,620 (+281,297) | 1,557 (+916) | 7,989 (+7,348) | 48,756 (+48,115) | 479,836 (+479,195) |
| Blubber checked | 301,157 (+286,283) | 16,155 (+916) | 27,009 (+11,770) | 52,154 (+36,915) | 487,220 (+471,981) |
| Star Frame | 278,374 (+278,015) | 847 (+368) | 4,268 (+3,789) | 202,917 (+202,438) | 540,019 (+539,540) |
| Zeropod | 263,307 (+115,007) | 486,586 (+237,251) | 486,686 (+237,351) | 516,681 (+267,346) | 616,680 (+367,345) |
| Wincode | 233,442 (+107,014) | 394,667 (+130,191) | 394,709 (+130,233) | 424,704 (+160,228) | 524,703 (+260,227) |
| PinaPod | 253,324 (+109,011) | 689,003 (+544,696) | 689,152 (+544,845) | 786,917 (+642,610) | 883,004 (+738,697) |

### Map<Address, Str>

| Library | lookup | insert_middle | grow_all_old |
|---|---|---|---|
| Borsh | 516,914 (+550) | 670,744 (+154,391) | heap exhausted |
| Blubber lazy | 872 (+548) | 20,898 (+20,256) | 172,971 (+172,329) |
| Blubber checked | 38,506 (+555) | 60,009 (+21,695) | 176,272 (+137,958) |
| Star Frame | 843 (+486) | 8,003 (+7,522) | 1,287,238 (+1,286,757) |
| Zeropod | 161,350 (+10,048) | 733,279 (+307,731) | 878,112 (+452,564) |
| Wincode | 783,388 (+491) | 1,181,954 (+182,659) | 1,328,840 (+329,545) |

### SBF v0 load policies

| Workload | Operation | n | Checked | Lazy |
|---|---|---|---|---|
| List<u64> | read_all | 1000 | 10,833 (+10,022) | 10,532 (+10,020) |
| List<u64> | get_middle | 1000 | 842 (+31) | 536 (+24) |
| List<u64> | set_all | 1000 | 7,198 (+6,217) | 6,866 (+6,217) |
| List<u64> | push | 1000 | 1,677 (+696) | 1,345 (+696) |
| List<u64> | remove_front | 1000 | 1,346 (+365) | 1,005 (+356) |
| Map<Address, u64> | lookup | 1000 | 22,097 (+123) | 669 (+128) |
| Map<Address, u64> | insert_middle | 1000 | 24,689 (+2,561) | 3,208 (+2,558) |
| Map<Address, u64> | remove | 1000 | 23,613 (+1,485) | 2,129 (+1,479) |
| Map<Address, u64> | set_all | 1000 | 26,553 (+4,425) | 5,072 (+4,422) |
| Map<Address, u64> | iterate_sum | 1000 | 32,013 (+10,039) | 10,585 (+10,044) |
| List<Str> | read_all | 1000 | 301,162 (+286,283) | 281,623 (+281,297) |
| List<Str> | set_equal | 1000 | 16,162 (+918) | 1,562 (+918) |
| List<Str> | grow_one | 1000 | 27,019 (+11,775) | 8,000 (+7,356) |
| List<Str> | grow_all | 1000 | 48,171 (+32,927) | 44,771 (+44,127) |
| List<Str> | grow_all_old | 1000 | 487,225 (+471,981) | 479,840 (+479,196) |
| Map<Address, Str> | lookup | 1000 | 38,511 (+555) | 875 (+548) |
| Map<Address, Str> | insert_middle | 1000 | 60,051 (+21,732) | 20,915 (+20,270) |
| Map<Address, Str> | grow_all_old | 1000 | 176,277 (+137,958) | 172,976 (+172,331) |

## SBF v0, n=1000

Cells are whole CU (signed operation delta from the matching load-only idle). "Full" is a failed capacity-limited operation.

### List<u64>

| Library | read_all | get_middle | set_all | push | remove_front |
|---|---|---|---|---|---|
| Borsh | 27,481 (+10,007) | 17,484 (+10) | 54,559 (+37,096) | 50,642 (+33,179) | 50,586 (+33,123) |
| Blubber lazy | 10,532 (+10,020) | 536 (+24) | 6,866 (+6,217) | 1,345 (+696) | 1,005 (+356) |
| Blubber checked | 10,833 (+10,022) | 842 (+31) | 7,198 (+6,217) | 1,677 (+696) | 1,346 (+365) |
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
| Blubber lazy | 669 (+128) | 3,208 (+2,558) | 2,129 (+1,479) | 5,072 (+4,422) | 10,585 (+10,044) |
| Blubber checked | 22,097 (+123) | 24,689 (+2,561) | 23,613 (+1,485) | 26,553 (+4,425) | 32,013 (+10,039) |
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
| Blubber lazy | 281,623 (+281,297) | 1,562 (+918) | 8,000 (+7,356) | 44,771 (+44,127) | 479,840 (+479,196) |
| Blubber checked | 301,162 (+286,283) | 16,162 (+918) | 27,019 (+11,775) | 48,171 (+32,927) | 487,225 (+471,981) |
| Star Frame | 278,374 (+278,015) | 847 (+368) | 4,268 (+3,789) | 202,917 (+202,438) | 540,019 (+539,540) |
| Zeropod | 263,308 (+115,007) | 486,587 (+237,251) | 486,687 (+237,351) | 516,682 (+267,346) | 616,681 (+367,345) |
| Wincode | 233,443 (+107,014) | 394,668 (+130,191) | 394,710 (+130,233) | 424,705 (+160,228) | 524,704 (+260,227) |
| PinaPod | 253,325 (+109,011) | 689,005 (+544,697) | 689,154 (+544,846) | 786,919 (+642,611) | 883,006 (+738,698) |

### Map<Address, Str>

| Library | lookup | insert_middle | grow_all_old |
|---|---|---|---|
| Borsh | 516,918 (+550) | 670,748 (+154,391) | heap exhausted |
| Blubber lazy | 875 (+548) | 20,915 (+20,270) | 172,976 (+172,331) |
| Blubber checked | 38,511 (+555) | 60,051 (+21,732) | 176,277 (+137,958) |
| Star Frame | 843 (+486) | 8,003 (+7,522) | 1,287,238 (+1,286,757) |
| Zeropod | 161,351 (+10,048) | 733,283 (+307,731) | 878,116 (+452,564) |
| Wincode | 783,389 (+491) | 1,181,955 (+182,659) | 1,328,841 (+329,545) |

## Blubber fixed-list alternatives

The main `List<u64>` `set_all` row uses the callback setter. `fill` remains a separate measured operation with the same logical output; the table records which method is cheaper.

| Arch | n | Callback whole CU | Fill whole CU | Fill versus callback |
|---|---|---|---|---|
| v3 | 100 | 1,463 | 1,116 | 0.76x |
| v3 | 1000 | 6,863 | 4,716 | 0.69x |
| v0 | 100 | 1,466 | 1,122 | 0.77x |
| v0 | 1000 | 6,866 | 4,722 | 0.69x |

## Account bytes and format limits

Initial physical account bytes, before each independent operation. Dynamic formats have no spare account-tail bytes; fixed baselines reserve 1000 slots even when empty. PinaPod `List<Str>` reserves 17 payload bytes within each active string slot. Max n is a format-size calculation for the initial 8-byte strings within a 10 MiB account, capped by the configured collection bound. It is not a measured maximum executable n: heap, CU, per-invocation growth and framework limits can bind first. The list indexed format has a separate empty case; the calculation uses the nonempty stride.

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

Separate diagnostic ELFs report forward bump consumption, including abandoned allocations and alignment, before a final one-byte sentinel. The reported value excludes the allocator's initial eight-byte cursor and the sentinel. It is not live allocation size. Every successful row has its own heap and idle-heap values in [all.csv](compare/results/all.csv). OOM rows have no successful final watermark and remain failures.

| Arch | Library | Largest successful n=1000 heap, bytes | Operation |
|---|---|---|---|
| v3 | Borsh | 251,008 | Map<Address, Str> insert_middle |
| v3 | Blubber lazy | 33,000 | List<Str> grow_all_old |
| v3 | Blubber checked | 33,000 | List<Str> grow_all_old |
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
| v0 | Blubber lazy | 33,000 | List<Str> grow_all_old |
| v0 | Blubber checked | 33,000 | List<Str> grow_all_old |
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

## Published Blubber calibration

These replay the original published mixed fixture, including its original inputs, in this comparison harness. The comparison workloads use different input values and caller code, so their totals need not equal these calibration totals. Every calibration must be within 1% of the published row.

| Arch | Published case | Published CU | Observed CU | Difference |
|---|---|---|---|---|
| v3 | list_fixed_n1000_ref_iter_plain | 10,833 | 10,833 | 0.000% |
| v3 | list_fixed_n1000_callback_equal_set_plain | 6,943 | 6,943 | 0.000% |
| v3 | map_fixed_n1000_ref_iter_plain | 75,020 | 75,020 | 0.000% |
| v3 | map_fixed_n1000_callback_equal_set_plain | 63,723 | 63,723 | 0.000% |
| v3 | list_indexed_n1000_fill_plain | 52,048 | 52,048 | 0.000% |
| v3 | map_indexed_n1000_fill_plain | 73,172 | 73,172 | 0.000% |
| v3 | map_indexed_n1000_map_grow_from_old_values_plain | 476,719 | 476,719 | 0.000% |
| v0 | list_fixed_n1000_ref_iter_plain | 10,837 | 10,837 | 0.000% |
| v0 | list_fixed_n1000_callback_equal_set_plain | 6,947 | 6,947 | 0.000% |
| v0 | map_fixed_n1000_ref_iter_plain | 75,023 | 75,023 | 0.000% |
| v0 | map_fixed_n1000_callback_equal_set_plain | 63,727 | 63,727 | 0.000% |
| v0 | list_indexed_n1000_fill_plain | 48,064 | 48,064 | 0.000% |
| v0 | map_indexed_n1000_fill_plain | 73,182 | 73,182 | 0.000% |
| v0 | map_indexed_n1000_map_grow_from_old_values_plain | 476,728 | 476,728 | 0.000% |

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
