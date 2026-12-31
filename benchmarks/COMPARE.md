# Benchmark comparison

Measured on Solana SBF v3 (Mollusk 0.17.1, Agave 4.4.1, platform-tools v1.53) across 11 peer Solana libraries at `n = 1,000` items. Raw rows for `n = 0, 1, 10, 100, 1000` and SBF v0 live in [`compare/results/all.csv`](compare/results/all.csv) and [`compare/results/all.json`](compare/results/all.json).

## The short answer

If your Solana account holds growable lists, maps, or strings, Blubber edits them straight in place with `0 B` heap on fixed and single-item ops and `0` `unsafe` code.

- **Survives mainnet's 32 KiB heap:** Passes **16 of 18** core ops at `n = 1,000` (`0 B` heap on 15 of 18). Borsh crashes with out-of-memory on 13 of 18; Zeropod and Wincode crash on 7 of 18; Star Frame crashes on 3 of 18.
- **Lowest rent on variable data:** At 1,000 x 8-byte strings, Blubber packs `List<Str>` into **10,272 B** (`0.071 SOL`), 14% smaller than Borsh/Zeropod and 36% smaller than Star Frame/Wincode (`0.040 SOL` saved per account). At 100 map entries, `Map<Address, u64>` takes **4,020 B** vs `56,032 B` for a 1,000-slot Sokoban map (~93% less rent).
- **Leads every variable-string scan and grow:** #1 across all tested libraries on all 5 string read and growth ops (`List<Str>` read all `143,502 CU`, grow 1 `3,577 CU`, grow all same `114,691 CU`, grow all unique `403,626 CU`; `Map<Address, Str>` grow all unique `649,054 CU`), and #1 on variable enum grow (`592 CU`) and switch (`486 CU`).
- **Matches raw fixed slices with `0` `unsafe`:** `List<u64>` sum (`6,351 CU`) and `Map<Address, u64>` sum (`6,348 CU`) land within `0.6%` to `1.0%` of raw `Bytemuck` / `Zeropod` (and 44% faster than Star Frame) while keeping `#![forbid(unsafe_code)]`, `827` Verus proofs, `37` Kani harnesses, and 6-shard Miri.

### Full-stack scorecard (SBF v3, `n = 1,000`)

Only 5 of the 12 tested libraries handle all four collection shapes (`List<u64>`, `Map<Address, u64>`, `List<Str>`, `Map<Address, Str>`). Narrow single-shape libraries appear in the per-workload tables below.

| Library | 32 KiB heap passes | `List<Str>` size (data rent) | `Map<Address, Str>` size (data rent) | Core ops #1 (of 18) | `unsafe` in `src/` | Formal checks |
|---|---:|---:|---:|---:|---:|---|
| **Blubber** (v0.8.1) | **16 / 18** | **10,272 B** (`0.071 SOL`) | **42,272 B** (`0.294 SOL`) | **5** | **0** | 827 Verus proofs, 37 Kani, Miri |
| Star Frame (v0.30.0) | 15 / 18 | 16,012 B (`0.111 SOL`) | 48,012 B (`0.334 SOL`) | 4 | 164 | Miri |
| Zeropod (v0.4.0) | 11 / 18 | 12,004 B (`0.084 SOL`) | 44,004 B (`0.306 SOL`) | 2 | 173 | Kani, Miri |
| Wincode (v0.6.3) | 11 / 18 | 16,008 B (`0.111 SOL`) | 48,008 B (`0.334 SOL`) | 1 | 457 | Audits, fuzzing |
| Borsh (v1.8.1) | 5 / 18 | 12,004 B (`0.084 SOL`) | 44,004 B (`0.306 SOL`) | 0 | 6 | none |

*The other 6 of 18 core ops are won by single-shape peers: Anchor slab (3 fixed-list ops), Bytemuck (2 fixed-list ops), and Manifest (1 fixed-map op). Blubber is within `0.6%` to `6.4%` of #1 on 7 more ops.*

## Mainnet 32 KiB heap survival

Solana gives every transaction a default **32 KiB (`32,768 B`)** heap. Every library passes 100% of supported ops at `n = 100`; at `n = 1,000`, heap-heavy decoders hit out-of-memory ([`mainnet-32k-v3.json`](compare/results/mainnet-32k-v3.json), [`heap-v3.json`](compare/results/heap-v3.json); SBF v0 pass/fail is identical).

| Full-stack library | Passes (`n = 1,000`) | `0 B` heap ops | Single-item peak | Bulk-op peak | Fails on 32 KiB heap |
|---|---:|---:|---:|---:|---|
| **Blubber** | **16 / 18** | **15 / 18** | **0 B** | **97,000 B** | Only bulk unique string rewrites (2 ops)* |
| Star Frame | 15 / 18 | 0 / 18 | 113 B | 132,928 B | `List<Str>` grow all (same & unique), `Map<Address, Str>` grow all |
| Zeropod | 11 / 18 | 6 / 18 | 180,280 B | 195,912 B | 3 fixed-map writes, 2 string-list writes, 2 string-map writes |
| Wincode | 11 / 18 | 6 / 18 | 115,856 B | 132,848 B | 2 fixed-map writes, 2 string-list writes, all 3 string-map ops |
| Borsh | 5 / 18 | 0 / 18 | 251,008 B | > 256 KiB (OOM) | Every map and string op (13 OOMs) |

*\*Blubber allocates `0 B` of heap on every fixed-width and single-item op, and `16,000 B` on `List<Str>` grow all (same) for the `&[&str]` slice argument (where Star Frame OOMs). Its only two 32 KiB OOMs happen when the benchmark adapter builds a `Vec` of 1,000 distinct 17-byte strings on the heap before calling Blubber.*

Narrow peers at `n = 1,000`: Anchor slab (`5/5`, `0 B` heap), Manifest (`5/5`, `0 B`; verified mode `27,376 B`), and PinaPod (`10/10`, `24,000 B` peak, capped at 1,001 items) pass all supported ops. Fixed-capacity peers (Bytemuck, Light, Sokoban, Critbit) use `0` to `7,992 B` heap and fail with `full` on growth ops.

## Account size and rent

Tightly packed account bytes at `n = 1,000` (8-byte strings) and data rent at `6,960` lamports/byte (every Solana account adds a constant `128 B` / `0.00089 SOL` header). Blubber's 32-item chunks with 2-byte inner offsets save **14% vs Borsh/Zeropod** and **36% vs Star Frame/Wincode** on `List<Str>` (`40 SOL` saved per 1,000 accounts).

| Full-stack library | `List<u64>` | `Map<Address, u64>` | `List<Str>` | `Map<Address, Str>` | Max `List<Str>` in 10 MiB |
|---|---:|---:|---:|---:|---:|
| **Blubber** | 8,020 B (`0.056 SOL`) | 40,020 B (`0.279 SOL`) | **10,272 B (`0.071 SOL`)** | **42,272 B (`0.294 SOL`)** | **1,022,999** |
| Borsh / Zeropod | **8,004 B** (`0.056 SOL`) | **40,004 B** (`0.278 SOL`) | 12,004 B (`0.084 SOL`) | 44,004 B (`0.306 SOL`) | 873,813 |
| Wincode | 8,008 B (`0.056 SOL`) | 40,008 B (`0.278 SOL`) | 16,008 B (`0.111 SOL`) | 48,008 B (`0.334 SOL`) | 655,359 |
| Star Frame | **8,004 B** (`0.056 SOL`) | **40,004 B** (`0.278 SOL`) | 16,012 B (`0.111 SOL`) | 48,012 B (`0.334 SOL`) | 655,359 |

**Narrow and fixed-capacity peers (showing pre-allocation rent at `n = 0`):**

| Library | Supported shape | Size at `n = 0` | Size at `n = 1,000` (data rent) | Max `n` in 10 MiB |
|---|---|---:|---:|---:|
| Anchor slab | `List<u64>` (growable) | 16 B | 8,016 B (`0.056 SOL`) | 1,310,718 |
| Bytemuck / Light | `List<u64>` (fixed 1k) | 8,008 / 8,016 B | 8,008 / 8,016 B (`0.056 SOL`) | 1,000 |
| PinaPod | `List<u64>` / `List<Str>` | 2 B | 8,002 / 18,002 B (`0.056` / `0.125 SOL`) | 1,001 |
| Manifest | `Map<Address, u64>` (growable) | 32 B | 56,032 B (`0.390 SOL`, +40% vs Blubber) | 187,245 |
| Sokoban / Critbit | `Map<Address, u64>` (fixed 1k) | 56,032 / 120,048 B | 56,032 / 120,048 B (`0.390` / `0.836 SOL`) | 1,000 |

## Compute units (SBF v3, `n = 1,000`)

All numbers are **whole-instruction SBF v3 compute units (CU)**; lower is better. **Bold** marks the fastest library in each column. `†` marks ops that crash with out-of-memory on Solana's default 32 KiB mainnet heap (measured here on a 256 KiB heap so all runs finish). Blubber rows use default lazy open (`open` / `edit`); opt-in full-account verification (`A::verify` / `pinocchio::verify` / `handle.verify()`) is broken out right below. SBF v0 matches v3 within `2.1%` across all `n = 1,000` ops (see [`all.csv`](compare/results/all.csv)).

### `List<u64>` (1,000 x 8-byte numbers)

| Library | Model | Sum all | Read 1 | Fill all | Push | Pop front |
|---|---|---:|---:|---:|---:|---:|
| **Blubber** | Dynamic | 6,351 | 386 | 4,462 | 769 | 738 |
| Anchor slab | Dynamic slab | **6,276** | **278** | 4,293 | **356** | 350 |
| Zeropod | Dynamic | 6,304 | 305 | 4,549 | 783 | 650 |
| Wincode | Dynamic | 6,322 | 324 | 4,282 | 812 | 698 |
| Star Frame | Dynamic | 11,341 | 343 | 4,441 | 538 | 584 |
| Borsh | Dynamic | 23,479 | 17,483 | 54,558 | 50,641 | 50,585 |
| PinaPod | Capped 1,001 | 6,301 | 306 | 4,598 | 828 | 737 |
| Bytemuck | Fixed 1k | 6,287 | 285 | **4,281** | full | **325** |
| Light | Fixed 1k | 6,295 | 296 | 4,290 | full | 12,380 |

### `Map<Address, u64>` (1,000 x 32 B keys + 8 B values)

| Library | Model | Lookup 1 | Insert 1 | Remove 1 | Fill all | Sum all |
|---|---|---:|---:|---:|---:|---:|
| **Blubber** | Dynamic | 452 | 1,159 | 863 | 4,464 | 6,348 |
| Star Frame | Dynamic | 536 | 1,534 | **826** | 6,441 | 11,343 |
| Manifest | Dynamic tree | 572 | **811** | 1,161 | 40,710 | 45,685 |
| Zeropod | Dynamic | **425** | 319,827† | 318,837† | 340,704† | **6,308** |
| Wincode | Dynamic | 631 | 708,399† | 708,262† | **4,342** | 6,370 |
| Borsh | Dynamic | 188,940† | 292,445† | 291,440† | 313,377† | 212,818† |
| Sokoban | Fixed 1k | 581 | full | 1,490 | 85,668 | 87,668 |
| Critbit | Fixed 1k | 1,266 | full | 1,062 | 102,660 | 105,661 |

### `List<Str>` (1,000 x 8-byte strings)

| Library | Model | Read all | Edit 1 (same len) | Grow 1 | Grow all (same 17 B) | Grow all (unique 17 B) |
|---|---|---:|---:|---:|---:|---:|
| **Blubber** | Dynamic | **143,502** | 1,517 | **3,577** | **114,691** | **403,626†** |
| Star Frame | Dynamic | 223,375 | **846** | 4,267 | 202,916† | 539,019† |
| Wincode | Dynamic | 178,439 | 394,664 | 394,706 | 424,701† | 524,700† |
| Zeropod | Dynamic | 208,307 | 487,587 | 487,687 | 517,682† | 617,681† |
| Borsh | Dynamic | 336,945† | 367,056† | 367,098† | 397,093† | 497,092† |
| PinaPod | Capped 17 B x 1,001 | 199,323 | 689,001 | 689,150 | 786,916 | 883,002 |

### `Map<Address, Str>` (1,000 x 32 B keys + 8 B strings)

| Library | Lookup 1 | Insert 1 | Grow all (unique 17 B) |
|---|---:|---:|---:|
| **Blubber** | 1,966 | 8,401 | **649,054†** |
| Star Frame | **826** | **8,003** | 1,287,238† |
| Zeropod | 161,682 | 733,278† | 878,111† |
| Wincode | 783,331† | 1,181,953† | 1,328,839† |
| Borsh | 516,865† | 670,744† | OOM (256 KiB) |

### Opt-in full-account verification (`verify`, `n = 1,000`)

Blubber defaults to `O(1)` lazy open (`~320` to `378 CU`), checking the 16-byte header and validating each field as you read or edit it. When opening untrusted bytes, calling `A::verify` / `pinocchio::verify` / `handle.verify()` adds one fixed upfront `O(n)` scan:

| Collection (`n = 1,000`) | Lazy open | Verified open | Added scan cost | What verified checks |
|---|---:|---:|---:|---|
| `List<u64>` | 328 to 378 CU | 440 to 478 CU | **+~100 CU** | Header, discriminator, exact byte length |
| `Map<Address, u64>` | 329 to 378 CU | 17,436 to 17,472 CU | **+~17,100 CU** | Above + strict sort order across all 1,000 keys (Manifest checked adds `+835,000 CU`, 49x slower) |
| `List<Str>` | 320 to 361 CU | 44,397 to 44,436 CU | **+~44,100 CU** | Above + all chunk offsets + UTF-8 across all 1,000 strings |
| `Map<Address, Str>` | 321 to 370 CU | 108,820 to 108,853 CU | **+~108,500 CU** | Above + strict key order + chunk offsets + UTF-8 |

### Enum workloads (SBF v3)

Single-enum accounts tightly packed with pre-funded rent and no transfer CPI ([`enums-v3.json`](compare/results/enums-v3.json), [`enums-v0.json`](compare/results/enums-v0.json)). Variable enum reads `"resting"`, grows to `"replacement"`, or switches to an empty variant; fixed enum reads `Bid(42)`, updates to `Bid(89)`, or switches to `Ask(89)`.

| Library | Variable read | Variable grow | Variable switch | Fixed read | Fixed update | Fixed switch |
|---|---:|---:|---:|---:|---:|---:|
| **Blubber** | 437 | **592** | **486** | 288 | 256 | 255 |
| Zeropod | **402** | 614 | 501 | 242 | **236** | **235** |
| PinaPod | 421 | 703 | 642 | **239** | 267 | 266 |
| Star Frame | 452 | 694 | 594 | 271 | 469 | 471 |
| Borsh | 568 | 705 | 592 | 257 | 330 | 329 |

## Where Blubber trails

Every `n = 1,000` SBF v3 case where Blubber's default lazy open trails a growable peer by more than `1.5x`:

| Operation (`n = 1,000`) | Blubber | Fastest growable peer | Delta | Why |
|---|---:|---|---:|---|
| `List<u64>` push | 769 CU | Anchor slab (`356`) | +413 CU (`2.16x`) | Checks the 16-byte header and resize headroom before writing |
| `List<u64>` pop front | 738 CU | Anchor slab (`350`) | +388 CU (`2.11x`) | `handle.edit` + `handle.trim(None)` shrinks the account; Anchor slab keeps tail capacity |
| `List<Str>` edit 1 (same len) | 1,517 CU | Star Frame (`846`) | +671 CU (`1.79x`) | Looks up a 32-item chunk instead of a flat offset array (which costs 56% more rent) |
| `Map<Address, Str>` lookup 1 | 1,966 CU | Star Frame (`826`) | +1,140 CU (`2.38x`) | Two-level binary search across 32 chunks instead of one flat offset table |

- **Small `n = 100` string writes:** At `n = 100`, chunk overhead puts Blubber behind Star Frame on `List<Str>` grow 1 (`2,661` vs `1,517 CU`) and `Map<Address, Str>` insert 1 (`5,767` vs `2,354 CU`). By `n = 1,000`, Blubber beats Star Frame on `List<Str>` grow 1 (`3,577` vs `4,267 CU`) and lands within `5%` on `Map<Address, Str>` insert 1 (`8,401` vs `8,003 CU`) in 12% fewer bytes.
- **Fixed-capacity arrays and opt-in full verification:** Fixed-capacity `Bytemuck` runs `List<u64>` pop front in `325 CU` because it locks all 1,000 slots up front and fails `full` on `push`. Opt-in `verify` pays the upfront `O(n)` scan listed in the table above; peers like Star Frame, Zeropod, and Wincode skip map key-order validation.

## Unsafe code, proofs and tested libraries

Sorted by `unsafe` count in each crate's `src/` (excluding dependencies and expanded derives). Exact pinned commits and per-file counts live in [`receipt.json`](compare/results/receipt.json).

| Library | `unsafe` in `src/` | Formal checks | Version & commit | Licence | Storage and open checks |
|---|---:|---|---|---|---|
| **Blubber** | **0** | 827 Verus proofs, 37 Kani, Miri | 0.8.1 ([`ASSURANCE.md`](../ASSURANCE.md)) | Apache-2.0 | Growable in-place; lazy `O(1)` header + touched paths, or opt-in `O(n)` `verify` scan |
| Light | 0 | none | 0.6.0 ([`b0fe3f2e`](https://github.com/Lightprotocol/light-protocol/tree/b0fe3f2ed33acaf4b2ad7e025a2dccefdd0e0515)) | Apache-2.0 | Fixed 1,000 slots; bounds, alignment, `len <= capacity` |
| Borsh | 6 | none | 1.8.1 ([`fe778bec`](https://github.com/near/borsh-rs/tree/fe778bec428d5b44cd4922c896af0a7c39a863dd)) | MIT OR Apache-2.0 | Owned heap decode + UTF-8; map key order unchecked |
| Manifest | 7 | Certora specs | 1.2.0 ([`5f4272ec`](https://github.com/CKS-Systems/manifest/tree/5f4272ec067459dc6ed761331319678edcd25f51)) | GPLv3 | Growable 56 B/node arena, no shrink; optional `+835k CU` graph check |
| Sokoban | 29 | none | 0.3.3 ([`f8ecce2c`](https://github.com/Ellipsis-Labs/sokoban/tree/f8ecce2c50c12e6b8731b59ecdb3a1f43769a094)) | MIT OR Apache-2.0 | Fixed 1,000 slots; size/alignment only, links and key order unchecked |
| Critbit | 29 | Fuzzing | 0.3.3 ([`f8ecce2c`](https://github.com/Ellipsis-Labs/sokoban/tree/f8ecce2c50c12e6b8731b59ecdb3a1f43769a094)) | MIT OR Apache-2.0 | Fixed 1,000 leaves + 2,000 nodes (128-bit keys); links unchecked |
| PinaPod | 84 | Kani, Miri | 0.4.7 ([`c1b89cc1`](https://github.com/pina-rs/pinapod/tree/c1b89cc19693f0952eb9990e23e48acbd992f2c7)) | Apache-2.0 | Fixed max 1,001 items (17 B string slots); full schema + UTF-8 |
| Anchor slab | 112 | Kani, Miri | 2.0.0-rc.2 ([`7d68eb32`](https://github.com/otter-sec/anchor/tree/7d68eb325f297013a5e0903ddd698fe26218f5a3)) | Apache-2.0 | Growable fixed-width slab; owner, discriminator, extent/alignment |
| Star Frame | 164 | Miri | 0.30.0 ([`6936d582`](https://github.com/staratlasmeta/star_frame/tree/6936d582a942760b67728059be651473645ee099)) | Apache-2.0 | Growable in-place; lazy child/UTF-8 checks, map key order unchecked |
| Zeropod | 173 | Kani, Miri | 0.4.0 ([`8a607caf`](https://github.com/blueshift-gg/zeropod/tree/8a607caf7861c932786e3f7d8759a7c066671b25)) | Apache-2.0 | Borrowed reads + owned heap re-encode on writes; map order unchecked |
| Bytemuck | 332 | none | 1.25.2 ([`f363643e`](https://github.com/Lokathor/bytemuck/tree/f363643e951a7ac9e4b9921de982f2b0918902e3)) | Zlib OR Apache-2.0 OR MIT | Fixed 1,000 slots; size, alignment, `len <= 1000` |
| Wincode | 457 | Audits, fuzzing | 0.6.3 ([`2d9cc7a2`](https://github.com/anza-xyz/wincode/tree/2d9cc7a2e974d726ced31ac1ad3c645113f685f0)) | Apache-2.0 | Owned/borrowed; lengths, limits, UTF-8; borrowed map assumes sorted keys |

## Method and raw files

- **Baseline carryover:** Comparative peer measurements and artifact hashes in [`receipt.json`](compare/results/receipt.json) are carried over from the `0.7.0` baseline (wire format and hot loops are unchanged in `0.8.1`), while Blubber's own headline CU budgets in [`CU.md`](CU.md) are freshly measured on `0.8.1` and capability metadata reflects `0.8.1`.
- **Disclosure:** I also helped build Star Frame. Every peer adapter uses its crate's public API and is checked by an independent host oracle for return values, checksums, and post-op byte equality.
- **Identical accumulators and setup:** Every library's sum loop uses `u64::wrapping_add` so benchmark accumulation does not add checked-add overhead under `overflow-checks = true`. Runs use Mollusk 0.17.1, Agave 4.4.1, platform-tools v1.53, `all_enabled()` features, prepaid rent (no transfer CPI), and a 40M CU meter; the 32 KiB table re-runs the exact same ELFs at `32,768 B` heap.
- **Fixtures:** String fixtures start at 8 bytes; `grow all (same)` writes one 17-byte constant and `grow all (unique)` derives a distinct 17-byte string per item. Map inserts probe an absent middle key (Critbit projects keys to 128 bits). [`blubber_adapter.rs`](compare/program/src/blubber_adapter.rs) uses the public Pinocchio `Handle` API (`List`, `Map`, `pinocchio::open`, `handle.reserve`, `handle.edit`, `handle.trim(None)`).
- **Raw CSV/JSON mapping:** [`all.csv`](compare/results/all.csv) and [`all.json`](compare/results/all.json) also store load-only idle CU, deltas, `n = 0, 1, 10, 100`, SBF v0 rows, and raw IDs (`blubber_trusted` = lazy ID `13`, `blubber_checked` = verified ID `14`, legacy mixed ID `1`). Op names map as: `Sum all` / `Read all` = `read_all` / `iterate_sum`, `Read 1` = `get_middle`, `Fill all` = `set_all`, `Pop front` = `remove_front`, `Lookup 1` = `lookup`, `Insert 1` = `insert_middle`, `Remove 1` = `remove`, `Edit 1 (same len)` = `set_equal`, `Grow 1` = `grow_one`, `Grow all (same 17 B)` = `grow_all`, `Grow all (unique 17 B)` = `grow_all_old`.

## Reproduce

Build the three SBF v3 comparison ELFs and run `compare-harness`:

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

| Variant | Extra flags / env vars |
|---|---|
| SBF v0 | `--arch v0` and `COMPARE_ARCH=v0` |
| Mainnet 32 KiB heap | `COMPARE_HEAP_LIMIT=32768 COMPARE_SIZES=100,1000` |
| Peak heap watermarks | Rebuild ELFs with `,heap` / `--features heap`, set `COMPARE_HEAP=1` |
| Enum workloads | Build `program` (`--features enums,zeropod,pinapod`) and `star` (`--features enums`), run with `COMPARE_ENUMS=1 --features enums` |
