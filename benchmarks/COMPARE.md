# Benchmark comparison

## TL;DR

Measured on Solana SBF v3 across 11 peer libraries (15 benchmarked modes) at `n = 1,000` (Mollusk 0.17.1, Agave 4.4.1, platform-tools v1.53):

- **Where Blubber wins:** Blubber v0.6 lazy open leads all tested peers on **7 of 18** core operations: `List<u64> read_all` (`6,353` CU, 38% less than Anchor slab / Bytemuck), `Map<Address, u64> iterate_sum` (`6,352` CU, 39% less than Wincode), `List<Str> read_all` (`207,725` CU, 11% less than Wincode), `List<Str> grow_one` (`4,255` CU vs Star Frame `4,268`, in `10,272 B` vs `16,012 B`), `List<Str> grow_all` (`107,789` CU, 47% less than Star Frame), `List<Str> grow_all_old` (`403,664` CU, 19% less than Borsh), and `Map<Address, Str> grow_all_old` (`475,099` CU — **46% less CU** than Zeropod's `878,112` and **63% less CU** than Star Frame's `1,287,238`; Borsh hits heap OOM).
- **Where peers win:** Single-item fixed inserts/removals (`List<u64> push`/`remove_front`, `Map<Address, u64> insert_middle`/`remove`, `Map<Address, Str> insert_middle`) and `O(n)` verified open against lazy peers. Every SBF v3 loss above 1.5x is listed in [`#where-blubber-trails`](#where-blubber-trails).
- **Mainnet 32 KiB heap survival:** Blubber passes **16 / 18** ops at `n = 1,000` (`0 B` heap on all fixed and single-item ops) versus Star Frame `15 / 18`, Zeropod and Wincode `11 / 18`, and Borsh `5 / 18` (13 heap OOMs).
- **Zero `unsafe`:** `0` `unsafe` tokens in Blubber (`#![forbid(unsafe_code)]`) versus Wincode `457`, Bytemuck `332`, Zeropod `173`, Star Frame `164`, and Anchor slab `112`.

Raw rows for all sizes (`n = 0, 1, 10, 100, 1000`) and both SBF v3 and v0 (which differs by `< 0.5%`) live in [`compare/results/all.csv`](compare/results/all.csv) and [`compare/results/all.json`](compare/results/all.json), with inputs and binary hashes in [`compare/results/receipt.json`](compare/results/receipt.json). In `all.csv`, `blubber_trusted` (ID `13`) is **Blubber lazy**, `blubber_checked` (ID `14`) is **Blubber verified**, and `blubber` (ID `1`) is a mixed verified-read / lazy-edit baseline.

## SBF v3, n=1000

Whole-instruction CU with signed delta from the matching load-only idle in parentheses. `full` marks a capacity-limited failure. See [`all.csv`](compare/results/all.csv) and [`all.json`](compare/results/all.json) for SBF v0 and `n = 0, 1, 10, 100`.

### List<u64>

| Library | read_all | get_middle | set_all | push | remove_front |
|---|---|---|---|---|---|
| Borsh | 27,480 (+10,007) | 17,483 (+10) | 54,558 (+37,096) | 50,641 (+33,179) | 50,585 (+33,123) |
| Blubber lazy | 6,353 (+6,023) | 400 (+70) | 4,474 (+4,079) | 870 (+475) | 1,067 (+672) |
| Blubber verified | 6,468 (+6,023) | 513 (+68) | 4,574 (+4,079) | 966 (+471) | 1,157 (+662) |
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
| Blubber lazy | 488 (+157) | 2,095 (+1,700) | 1,511 (+1,116) | 4,476 (+4,081) | 6,352 (+6,021) |
| Blubber verified | 21,607 (+154) | 23,198 (+1,695) | 22,609 (+1,106) | 25,584 (+4,081) | 27,472 (+6,019) |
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
| Blubber lazy | 207,725 (+207,406) | 1,147 (+769) | 4,255 (+3,877) | 107,789 (+107,411) | 403,664 (+403,286) |
| Blubber verified | 251,807 (+207,406) | 45,221 (+769) | 48,321 (+3,869) | 151,855 (+107,403) | 447,730 (+403,278) |
| Star Frame | 278,374 (+278,015) | 847 (+368) | 4,268 (+3,789) | 202,917 (+202,438) | 540,019 (+539,540) |
| Zeropod | 263,307 (+115,007) | 486,586 (+237,251) | 486,686 (+237,351) | 516,681 (+267,346) | 616,680 (+367,345) |
| Wincode | 233,442 (+107,014) | 394,667 (+130,191) | 394,709 (+130,233) | 424,704 (+160,228) | 524,703 (+260,227) |
| PinaPod | 253,324 (+109,011) | 689,003 (+544,696) | 689,152 (+544,845) | 786,917 (+642,610) | 883,004 (+738,697) |

### Map<Address, Str>

| Library | lookup | insert_middle | grow_all_old |
|---|---|---|---|
| Borsh | 516,914 (+550) | 670,744 (+154,391) | heap exhausted |
| Blubber lazy | 852 (+531) | 13,333 (+12,950) | 475,099 (+474,716) |
| Blubber verified | 45,696 (+530) | 58,157 (+12,951) | 519,923 (+474,717) |
| Star Frame | 843 (+486) | 8,003 (+7,522) | 1,287,238 (+1,286,757) |
| Zeropod | 161,350 (+10,048) | 733,279 (+307,731) | 878,112 (+452,564) |
| Wincode | 783,388 (+491) | 1,181,954 (+182,659) | 1,328,840 (+329,545) |

## Where Blubber trails

Every SBF v3 case at `n = 100` or `n = 1,000` where Blubber costs strictly more than **1.5x** the fastest peer in the same open-mode class (lazy vs lazy, verified vs verified; `u64` list ops have no invalid bit patterns so fixed-type dynamic slabs share the class):

| Blubber mode | Operation | n | Blubber CU | Fastest same-class peer | Ratio | Why Blubber trails |
|---|---|---:|---:|---|---:|---|
| Lazy | `List<u64> push` | 100 | 870 | Anchor slab 356 | 2.44x | 16-byte header + Pinocchio grow/preflight checks vs direct slab append |
| Lazy | `List<u64> push` | 1000 | 870 | Anchor slab 356 | 2.44x | Same constant per-instruction header and grow-check overhead |
| Lazy | `List<u64> remove_front` | 100 | 1,019 | Anchor slab 329 | 3.10x | Single-pass `edit_and_trim` resize + verified splice vs in-place slab shift without shrink |
| Lazy | `List<u64> remove_front` | 1000 | 1,067 | Anchor slab 350 | 3.05x | Same resize/trim overhead; Anchor slab keeps tail capacity |
| Lazy | `Map<Address, u64> insert_middle` | 100 | 1,458 | Manifest 754 | 1.93x | Sorted `FlatMap` shifts upper half; Manifest links a tree slot without shifting |
| Lazy | `Map<Address, u64> insert_middle` | 1000 | 2,095 | Manifest 811 | 2.58x | Shifting 500 entries costs more than Manifest's RB-tree node insert (down from 3.9x in v0.5) |
| Lazy | `Map<Address, u64> remove` | 1000 | 1,511 | Star Frame 827 | 1.83x | Verified splice + `edit_and_trim` resize vs Star Frame's native unsized shift |
| Lazy | `List<Str> grow_one` | 100 | 3,499 | Star Frame 1,518 | 2.31x | `ChunkedList` chunk directory update + trim overhead at small `n` (Blubber wins at `n = 1000`: 4,255 vs 4,268) |
| Lazy | `Map<Address, Str> insert_middle` | 1000 | 13,333 | Star Frame 8,003 | 1.67x | Shifting 500 variable string entries + directory offsets (down from 3.7x in v0.5) |
| Verified | `List<u64> get_middle` | 100 | 513 | Anchor slab 278 | 1.85x | Header + schema open overhead vs raw fixed-slice index |
| Verified | `List<u64> get_middle` | 1000 | 513 | Anchor slab 278 | 1.85x | Same constant overhead |
| Verified | `List<u64> push` | 100 | 966 | Anchor slab 356 | 2.71x | Verified open + grow/preflight checks |
| Verified | `List<u64> push` | 1000 | 966 | Anchor slab 356 | 2.71x | Same constant overhead |
| Verified | `List<u64> remove_front` | 100 | 1,109 | Anchor slab 329 | 3.37x | Verified open + `edit_verified_and_trim` shrink |
| Verified | `List<u64> remove_front` | 1000 | 1,157 | Anchor slab 350 | 3.31x | Same shrink overhead |
| Verified | `Map<Address, u64> lookup` | 100 | 2,707 | Zeropod 425 | 6.37x | Blubber verified scans all 100 keys for strict sort order; Zeropod skips map key-order check |
| Verified | `Map<Address, u64> lookup` | 1000 | 21,607 | Zeropod 425 | 50.84x | Same full `O(n)` strict key-order scan vs Zeropod's unchecked map ordering |
| Verified | `Map<Address, u64> set_all` | 100 | 3,084 | Wincode 743 | 4.15x | Full key-order verification before write; Wincode borrowed numeric map assumes key order |
| Verified | `Map<Address, u64> set_all` | 1000 | 25,584 | Wincode 4,343 | 5.89x | Same `O(n)` key-order scan before `fill_values` |
| Verified | `Map<Address, u64> iterate_sum` | 100 | 3,172 | Wincode 1,373 | 2.31x | Full key-order scan before summing values |
| Verified | `Map<Address, u64> iterate_sum` | 1000 | 27,472 | Wincode 10,373 | 2.65x | Same `O(n)` key-order scan before summing |

**Cross-class context (unequal guarantees):** Fixed-capacity arrays (`Bytemuck`, `Sokoban`) reserve all 1,000 slots up front and fail with `full` at capacity, so they run `List<u64> push` (`288` CU) and `remove_front` (`325` CU) 3.0–3.6x faster than Blubber's growable `FlatList`. Similarly, comparing Blubber **verified** (`O(n)` global key-order and UTF-8 scan) against **lazy** peers (`Star Frame`, `Manifest`, `Sokoban`) produces 4–54x ratios on single-item ops at `n = 1,000` (e.g., `Map<Address, Str> lookup` `45,696` vs Star Frame `843` = `54.2x`), because lazy peers skip full-account validation; for untrusted map bytes without paying `O(n)`, use `PagedMap` with `open_path_checked` (`O(log n)`). SBF v0 gaps match v3 within `< 0.5%` in [`all.csv`](compare/results/all.csv).

## Enum workloads

Whole-instruction SBF v3 CU for single-enum reads, in-place updates and variant switches from exact-size accounts with prepaid rent and zero CPIs (raw results in [`enums-v3.json`](compare/results/enums-v3.json); SBF v0 is in [`enums-v0.json`](compare/results/enums-v0.json)).

| Shape | Read / match | Update | Switch |
|---|---|---|---|
| Variable | Sum bytes of `Label("resting")` | Grow label to `"replacement"` | Replace label with unit arm |
| Fixed width | Read `Bid(42)` (8 B payload) | Replace with `Bid(89)` | Replace with `Ask(89)` |

| Library | Variable read | Variable update | Variable switch | Fixed read | Fixed update | Fixed switch |
|---|---|---|---|---|---|---|
| Borsh | 611 | 705 | 592 | 257 | 330 | 329 |
| Blubber lazy | 483 | 665 | 409 | 295 | 256 | 255 |
| Star Frame | 496 | 694 | 594 | 271 | 469 | 471 |
| Zeropod | 444 | 614 | 501 | 241 | 236 | 235 |
| PinaPod | 464 | 703 | 642 | 239 | 267 | 266 |

Blubber uses its 16-byte header, lazy open and single-pass `edit_and_trim` on the variable switch. Star Frame and PinaPod compact enums take one tuple payload per arm; PinaPod's fixed-width row uses equal-width arms in a compact enum.

## Mainnet 32 KiB heap cohort

Solana's default on-chain heap is 32 KiB (`32,768` B). The table below re-runs the exact same SBF v3 ELFs at `COMPARE_HEAP_LIMIT=32768` ([`mainnet-32k-v3.json`](compare/results/mainnet-32k-v3.json); SBF v0 is identical in [`mainnet-32k-v0.json`](compare/results/mainnet-32k-v0.json)). Every library passes 100% of supported ops at `n = 100`.

| Library | n=100 passed | n=1000 passed | n=1000 OOM | Peak n=1000 heap (256 KiB run) | Failed n=1000 operations at 32 KiB |
|---|---|---|---|---:|---|
| Borsh | 18/18 | 5/18 | 13 | 251,008 B | Every map and string op (13 OOMs) |
| Blubber lazy | 18/18 | 16/18 | 2 | 97,000 B | `List<Str> grow_all_old`, `Map<Address, Str> grow_all_old` |
| Blubber verified | 18/18 | 16/18 | 2 | 97,000 B | `List<Str> grow_all_old`, `Map<Address, Str> grow_all_old` |
| Star Frame | 18/18 | 15/18 | 3 | 132,928 B | `List<Str> grow_all`, both `grow_all_old` ops |
| Bytemuck | 5/5 | 4/5 | 0 | 0 B | `List<u64> push` (full) |
| Sokoban | 5/5 | 4/5 | 0 | 200 B | `Map<Address, u64> insert_middle` (full) |
| Zeropod | 18/18 | 11/18 | 7 | 195,912 B | 3 `Map<Address, u64>` writes, 2 `List<Str>` writes, 2 `Map<Address, Str>` writes |
| Wincode | 18/18 | 11/18 | 7 | 132,848 B | 2 `Map<Address, u64>` writes, 2 `List<Str>` writes, all 3 `Map<Address, Str>` ops |
| PinaPod | 10/10 | 10/10 | 0 | 24,000 B | none |
| Light | 5/5 | 4/5 | 0 | 7,992 B | `List<u64> push` (full) |
| Anchor slab | 5/5 | 5/5 | 0 | 0 B | none |
| Critbit | 5/5 | 4/5 | 0 | 200 B | `Map<Address, u64> insert_middle` (full) |
| Manifest | 5/5 | 5/5 | 0 | 0 B | none |
| Manifest checked | 5/5 | 5/5 | 0 | 27,376 B | none |

Blubber's fixed-width and single-element ops allocate `0 B` of heap; `List<Str> grow_all` uses `16,000 B` for its `Vec<&str>` argument. Its only two 32 KiB OOMs are the caller-materialised `grow_all_old` fixtures where the benchmark adapter collects 1,000 derived 17-byte strings in a `Vec<[u8; 17]>` before replacing the collection. Full per-row bump-allocator watermarks live in [`heap-v3.json`](compare/results/heap-v3.json) and [`all.csv`](compare/results/all.csv).

## Account bytes and format limits

Initial physical account bytes before each op (dynamic formats have no spare tail; fixed baselines reserve 1,000 slots even at `n = 0`). Blubber `List<Str>` uses `ChunkedList<Str>` (`10,272 B` at 1,000 × 8-byte strings: 14% smaller than Borsh/Zeropod's `12,004 B`, 36% smaller than Star Frame's `16,012 B`). `Max n in 10 MiB` is a format-size calculation for 8-byte strings, not a measured executable limit. `n = 1` and `n = 10` sizes are in [`all.csv`](compare/results/all.csv).

| Library | Workload | n=0 | n=100 | n=1000 | Max n in 10 MiB |
|---|---|---:|---:|---:|---:|
| Borsh / Zeropod | `List<u64>` | 4 | 804 | 8,004 | 1,310,719 |
| Borsh / Zeropod | `Map<Address, u64>` | 4 | 4,004 | 40,004 | 262,143 |
| Borsh / Zeropod | `List<Str>` | 4 | 1,204 | 12,004 | 873,813 |
| Borsh / Zeropod | `Map<Address, Str>` | 4 | 4,404 | 44,004 | 238,312 |
| Blubber (lazy & verified) | `List<u64>` | 20 | 820 | 8,020 | 1,310,717 |
| Blubber (lazy & verified) | `Map<Address, u64>` | 20 | 4,020 | 40,020 | 262,143 |
| Blubber (lazy & verified) | `List<Str>` | 20 | 1,048 | 10,272 | 1,022,999 |
| Blubber (lazy & verified) | `Map<Address, Str>` | 20 | 4,420 | 44,020 | 238,312 |
| Star Frame | `List<u64>` | 4 | 804 | 8,004 | 1,310,719 |
| Star Frame | `Map<Address, u64>` | 4 | 4,004 | 40,004 | 262,143 |
| Star Frame | `List<Str>` | 12 | 1,612 | 16,012 | 655,359 |
| Star Frame | `Map<Address, Str>` | 12 | 4,812 | 48,012 | 218,453 |
| Wincode | `List<u64>` | 8 | 808 | 8,008 | 1,310,719 |
| Wincode | `Map<Address, u64>` | 8 | 4,008 | 40,008 | 262,143 |
| Wincode | `List<Str>` | 8 | 1,608 | 16,008 | 655,359 |
| Wincode | `Map<Address, Str>` | 8 | 4,808 | 48,008 | 218,453 |
| PinaPod | `List<u64>` / `List<Str>` | 2 / 2 | 802 / 1,802 | 8,002 / 18,002 | 1,001 / 1,001 |
| Bytemuck | `List<u64>` | 8,008 | 8,008 | 8,008 | 1,000 |
| Light | `List<u64>` | 8,016 | 8,016 | 8,016 | 1,000 |
| Anchor slab | `List<u64>` | 16 | 816 | 8,016 | 1,310,718 |
| Sokoban | `Map<Address, u64>` | 56,032 | 56,032 | 56,032 | 1,000 |
| Critbit | `Map<Address, u64>` | 120,048 | 120,048 | 120,048 | 1,000 |
| Manifest (native & checked) | `Map<Address, u64>` | 32 | 5,632 | 56,032 | 187,245 |

## Source inventory

Pinned commits recorded in [`receipt.json`](compare/results/receipt.json) (I helped build Star Frame). `Unsafe` counts pre-expansion `unsafe` syntax tokens in each crate's `src/` (including macro bodies and tests, excluding dependencies and expanded derives); counts describe source, not safety. See [`ASSURANCE.md#trust-boundaries`](../ASSURANCE.md#trust-boundaries).

| ID | Library | Version | Pinned commit | Licence | Unsafe | Storage & open validation |
|---:|---|---|---|---|---:|---|
| 0 | Borsh | 1.8.1 | [fe778bec428d](https://github.com/near/borsh-rs/tree/fe778bec428d5b44cd4922c896af0a7c39a863dd) | MIT OR Apache-2.0 | 6 | Dynamic owned; whole decode + UTF-8; BTreeMap does not enforce input key order |
| 1 | Blubber mixed (`blubber`) | 0.6.0 | [6b33840dbef8](../README.md) | Apache-2.0 | 0 | Unsized borrowed; verified reads / lazy edits baseline |
| 2 | Star Frame | 0.30.0 | [6936d582a942](https://github.com/staratlasmeta/star_frame/tree/6936d582a942760b67728059be651473645ee099) | Apache-2.0 | 164 | Unsized borrowed; fixed geometry + indexed children/UTF-8 on access; no map key-order scan |
| 3 | Bytemuck | 1.25.2 | [f363643e951a](https://github.com/Lokathor/bytemuck/tree/f363643e951a7ac9e4b9921de982f2b0918902e3) | Zlib OR Apache-2.0 OR MIT | 332 | Fixed 1,000 slots; POD size/align + `len <= 1000` |
| 4 | Sokoban | 0.3.3 | [f8ecce2c50c1](https://github.com/Ellipsis-Labs/sokoban/tree/f8ecce2c50c12e6b8731b59ecdb3a1f43769a094) | MIT OR Apache-2.0 | 29 | Fixed 1,000 slots; POD size/align; no tree-link or key-order validation |
| 5 | Zeropod | 0.4.0 | [8a607caf7861](https://github.com/blueshift-gg/zeropod/tree/8a607caf7861c932786e3f7d8759a7c066671b25) | Apache-2.0 | 173 | Unsized borrowed; whole lengths + UTF-8; map ordering unchecked |
| 6 | Wincode | 0.6.3 | [2d9cc7a2e974](https://github.com/anza-xyz/wincode/tree/2d9cc7a2e974d726ced31ac1ad3c645113f685f0) | Apache-2.0 | 457 | Dynamic owned/borrowed; lengths, limits, UTF-8; borrowed numeric map assumes key order |
| 7 | PinaPod | 0.4.7 | [c1b89cc19693](https://github.com/pina-rs/pinapod/tree/c1b89cc19693f0952eb9990e23e48acbd992f2c7) | Apache-2.0 | 84 | Compact vector bound 1,001 (`List<Str>` fixed 17-byte slot); whole schema + UTF-8 |
| 8 | Light | 0.6.0 | [b0fe3f2ed33a](https://github.com/Lightprotocol/light-protocol/tree/b0fe3f2ed33acaf4b2ad7e025a2dccefdd0e0515) | Apache-2.0 | 0 | Fixed runtime 1,000 slots; extent, align, `len <= capacity` |
| 9 | Anchor slab | 2.0.0-rc.2 | [7d68eb325f29](https://github.com/otter-sec/anchor/tree/7d68eb325f297013a5e0903ddd698fe26218f5a3) | Apache-2.0 | 112 | Growable contiguous fixed slab; owner, discriminator, extent/align, default guardrails on |
| 10 | Critbit | 0.3.3 | [f8ecce2c50c1](https://github.com/Ellipsis-Labs/sokoban/tree/f8ecce2c50c12e6b8731b59ecdb3a1f43769a094) | MIT OR Apache-2.0 | 29 | Fixed 1,000 leaves + 2,000 nodes (128-bit keys); POD size/align; links unchecked |
| 11 | Manifest | 1.2.0 | [5f4272ec0674](https://github.com/CKS-Systems/manifest/tree/5f4272ec067459dc6ed761331319678edcd25f51) | GPLv3 (`lib/LICENSE` absent) | 7 | Growable 56 B arena + 32 B header; caller header geometry only; free-list reuse, no shrink |
| 12 | Manifest checked | 1.2.0 | [5f4272ec0674](https://github.com/CKS-Systems/manifest/tree/5f4272ec067459dc6ed761331319678edcd25f51) | GPLv3 (`lib/LICENSE` absent) | 7 | Same arena + upstream reachable-graph cycle/parent/colour/order validator (free list trusted) |
| 13 | Blubber lazy (`blubber_trusted`) | 0.6.0 | [6b33840dbef8](../README.md) | Apache-2.0 | 0 | Unsized borrowed; `O(1)` 16 B header/discriminator; touched paths checked lazily |
| 14 | Blubber verified (`blubber_checked`) | 0.6.0 | [6b33840dbef8](../README.md) | Apache-2.0 | 0 | Unsized borrowed; full `O(n)` recursive check (strict keys + UTF-8) before read/edit |

Formal verification noted in source review (upstream suites not rerun): Blubber ships 669 Verus `--no-cheating` proofs, 102 Kani harnesses and 6-shard Miri ([`ASSURANCE.md`](../ASSURANCE.md)); Zeropod, PinaPod and Anchor slab ship Kani + Miri suites; Manifest ships Certora hypertree/RB specs; Star Frame ships Miri; Wincode documents audits and fuzzing; Critbit ships fuzz targets.

## Method

- **Runtime:** Mollusk 0.17.1, Agave 4.4.1, platform-tools v1.53, `all_enabled()` runtime features and 6,960 lamports/byte rent (see [`CU.md#reproduce`](CU.md#reproduce) for the mainnet feature check). Main tables use a 40,000,000 CU meter and 256 KiB heap so large rewrites finish; [`#mainnet-32-kib-heap-cohort`](#mainnet-32-kib-heap-cohort) runs the same ELFs at Solana's default 32 KiB heap. Each run starts with one fresh writable account with prepaid rent (no transfer CPI).
- **Columns & open modes:** Whole CU, idle and delta follow [`CU.md#budgeting-your-handler`](CU.md#budgeting-your-handler). Blubber's lazy (`read` / `edit`) and verified (`read_verified` / `edit_verified`) open modes follow [`docs/trust-model.md#choose-an-open-mode`](../docs/trust-model.md#choose-an-open-mode) and [`SPEC.md#reading-and-validation`](../SPEC.md#reading-and-validation).
- **Adapter & fixtures:** [`blubber_adapter.rs`](compare/program/src/blubber_adapter.rs) uses the public Pinocchio builder (`FlatList<u64>`, `FlatMap<Address, u64>`, `ChunkedList<Str>`, `FlatMap<Address, Str>`), `edit_and_trim(RefundPolicy::Keep)` on shrinks and `List<Str>` growth, `FlatListMut::fill`, `FlatMapMut::fill_values`, `FlatMapRef::values`, `ChunkedListRef::iter_str`, and `set_value`. String fixtures start with 8-byte hex strings; `grow_all` writes one 17-byte constant and `grow_all_old` derives a distinct replacement per item. Map fixtures use even-ordinal keys and insert an absent odd middle key (first binary-search probe); Critbit projects keys to 128 bits.
- **Oracle & failures:** An independent host oracle checks return values, read checksums and post-op logical/byte equality, and requires idle/failed runs to leave payload bytes unchanged (an empty Blubber edit bumps only `edit_gen`). Across the 256 KiB runs on each arch (v3 and v0), 5 `n = 1,000` rows fail: Borsh `Map<Address, Str> grow_all_old` (`heap_exhausted`) and 4 fixed-capacity growth ops (`Bytemuck`/`Light` `List<u64> push`, `Sokoban`/`Critbit` `Map<Address, u64> insert_middle` — `capacity_exhausted`).

## Reproduce the comparison

Build the three SBF v3 comparison ELFs into one output directory and run `compare-harness`:

```bash
cd benchmarks/compare
cargo-build-sbf --tools-version v1.53 --skip-tools-install --no-rustup-override --arch v3 \
  --manifest-path program/Cargo.toml --sbf-out-dir ../../target/compare-sbf-v3 \
  --features baselines,zeropod,wincode,pinapod,light,manifest -- --locked
cargo-build-sbf --tools-version v1.53 --skip-tools-install --no-rustup-override --arch v3 \
  --manifest-path star/Cargo.toml --sbf-out-dir ../../target/compare-sbf-v3 -- --locked
cargo-build-sbf --tools-version v1.53 --skip-tools-install --no-rustup-override --arch v3 \
  --manifest-path slab/Cargo.toml --sbf-out-dir ../../target/compare-sbf-v3 -- --locked

cd ../..
SBF_OUT_DIR=target/compare-sbf-v3 COMPARE_ARCH=v3 \
  COMPARE_LIBS=0,1,2,3,4,5,6,7,8,9,10,11,12,13,14 COMPARE_OUT=target/compare-v3.json \
  cargo +1.100.0 run --manifest-path benchmarks/compare/Cargo.toml -p compare-harness \
  --features competitors --release --locked
```

For SBF v0, pass `--arch v0` and `COMPARE_ARCH=v0`. For the 32 KiB mainnet cohort, add `COMPARE_HEAP_LIMIT=32768 COMPARE_SIZES=100,1000`. For heap watermarks, rebuild all three programs with `,heap` / `--features heap` and set `COMPARE_HEAP=1`. For enum workloads, build `program` (`--features enums,zeropod,pinapod`) and `star` (`--features enums`) and run `compare-harness` with `COMPARE_ENUMS=1 --features enums`.
