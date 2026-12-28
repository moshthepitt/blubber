# Traversal measurements

These tables are archived **v0.4** baseline measurements recording the cost of reading and rewriting collections across SBF v0 and v3. SBF is Solana's on-chain build target; v3 is the primary architecture and v0 stays supported alongside it. Each measurement depends on the workload, the caller and the run setup, so the tables below keep wins and losses together. For current v0.6.0 CU numbers, see [`benchmarks/CU.md#v060-headline-budgets-sbf-v3`](CU.md#v060-headline-budgets-sbf-v3) and [`benchmarks/COMPARE.md#reproduce-the-comparison`](COMPARE.md#reproduce-the-comparison).

## Ordinary caller costs

Both the primary and alternate callers record historical v0.4 traversal methods (`try_iter`, `try_for_each_mut`, `fill`, `rewrite_from`, `fill_values`, `rewrite_values` and `rewrite_values_from`). In v0.6.0, the live API exposes `iter`, `get_disjoint_mut`, `extend`, `extend_sorted`, `remove_sorted`, `set_<field>`, `put` and `swap_remove`. The alternate caller changes the instruction dispatcher and cursor loop so you can see how caller shape moves the numbers. Current v0.6.0 headline SBF v3 CU budgets and SBF v3/v0 stack budgets live in [`benchmarks/budgets.toml`](budgets.toml).

Whole CU, idle and delta follow [`docs/performance.md#measure-the-whole-handler`](../docs/performance.md#measure-the-whole-handler); see [`benchmarks/CU.md#read-a-row`](CU.md#read-a-row) for the column layout. In the tables below, **slope** is CU per extra item between `n=100` and `n=1000`, and **31-byte shared prefix** tests 32-byte map keys that share their first 31 bytes.

Read runs fold decoded values and any copied map keys into a checksum so the compiler cannot drop the loop.

At `n=1000`, v0.4 `rewrite_values` took 123,960 CU on SBF v0 and 123,958 CU on SBF v3 for plain keys, and 132,949 CU on SBF v0 and 132,947 CU on SBF v3 for common-prefix keys.

In the two tables below, the `Policy` (`enforced` or `monitored`) and original-target columns record the earlier v0.4 traversal design targets. `scripts/verify.py sbf` enforces the 22 current v0.6.0 headline SBF v3 cases in [`benchmarks/budgets.toml`](budgets.toml).

| Ordinary operation | Primary slope, v0 / v3 | Alternate slope, v0 / v3 | Primary whole CU n=1000, v0 / v3 | Alternate whole CU n=1000, v0 / v3 | Policy |
|---|---|---|---|---|---|
| List cursor read | 12 / 12 | 12 / 12 | 12,776 / 12,772 | 12,774 / 12,772 | enforced |
| List cursor set | 6 / 6 | 6 / 6 | 6,776 / 6,772 | 6,774 / 6,772 | enforced |
| Map plain cursor read | 87 / 87 | 87 / 87 | 88,656 / 88,649 | 88,651 / 88,646 | enforced |
| Map plain cursor set | 112 / 112 | 112 / 112 | 113,663 / 113,656 | 113,659 / 113,654 | monitored |
| Map 31-byte shared prefix cursor read | 96 / 96 | 96 / 96 | 97,647 / 97,640 | 97,642 / 97,637 | enforced |
| Map 31-byte shared prefix cursor set | 121 / 121 | 121 / 121 | 122,654 / 122,647 | 122,650 / 122,645 | monitored |
| List empty callback | 17 / 17 | 17 / 17 | 17,956 / 17,952 | 17,954 / 17,952 | enforced |
| List read callback | 13 / 13 | 13 / 13 | 13,956 / 13,952 | 13,954 / 13,952 | enforced |
| List set callback | 6 / 6 | 6 / 6 | 6,947 / 6,943 | 6,945 / 6,943 | enforced |
| Map plain empty callback | 77 / 77 | 77 / 77 | 78,731 / 78,727 | 78,763 / 78,756 | enforced |
| Map plain read callback | 72 / 72 | 72 / 72 | 73,727 / 73,723 | 73,724 / 73,722 | enforced |
| Map plain set callback | 62 / 62 | 62 / 62 | 63,727 / 63,723 | 63,724 / 63,722 | enforced |
| Map 31-byte shared prefix empty callback | 86 / 86 | 86 / 86 | 87,722 / 87,718 | 87,754 / 87,747 | enforced |
| Map 31-byte shared prefix read callback | 81 / 81 | 81 / 81 | 82,718 / 82,714 | 82,715 / 82,713 | enforced |
| Map 31-byte shared prefix set callback | 71 / 71 | 71 / 71 | 72,718 / 72,714 | 72,715 / 72,713 | enforced |

| Monitored ordinary row | Primary whole CU n=1000, v0 / v3 | Alternate whole CU n=1000, v0 / v3 | Primary / alternate slope, v0 / v3 | Original target: slope; whole CU n=1000 | Policy |
|---|---|---|---|---|---|
| Fixed map `cursor_set`, 31-byte shared prefix | 122,654 / 122,647 | 122,650 / 122,645 | 121 / 121 / 121 / 121 | <= 120; <= 122,500 | monitored |
| Fixed map `cursor_set`, plain | 113,663 / 113,656 | 113,659 / 113,654 | 112 / 112 / 112 / 112 | <= 120; <= 122,500 | monitored |
| Fixed map `mut_iter`, 31-byte shared prefix | 119,272 / 119,268 | 119,304 / 119,297 | 118 / 118 / 118 / 118 | <= 120; <= 122,500 | monitored |
| Fixed map `mut_iter`, plain | 110,281 / 110,277 | 110,313 / 110,306 | 109 / 109 / 109 / 109 | <= 120; <= 122,500 | monitored |
| Fixed map `mut_try_iter`, 31-byte shared prefix | 115,305 / 115,301 | 115,337 / 115,330 | 114 / 114 / 114 / 114 | <= 120; <= 122,500 | monitored |
| Fixed map `mut_try_iter`, plain | 106,314 / 106,310 | 106,346 / 106,339 | 105 / 105 / 105 / 105 | <= 120; <= 122,500 | monitored |
| Indexed map `cursor_set`, 31-byte shared prefix | 238,166 / 238,160 | 238,195 / 238,186 | 236 / 236 / 236 / 236 | <= 210; <= 212,800 | monitored |
| Indexed map `cursor_set`, plain | 229,175 / 229,169 | 229,206 / 229,197 | 227 / 227 / 227 / 227 | <= 205; <= 207,800 | monitored |

The rows above are fixed-map cursor and mutable-iteration passes, plus indexed-map cursor passes, that sat above their earlier v0.4 design targets. They stayed monitored instead of failing the gate. Keeping those targets beside the numbers makes the gap visible.

## Staging and heap

A bulk fill repeats one replacement across a collection. A rewrite supplies a replacement for every item. When each replacement depends on the old string in that slot, the caller stages temporary values before writing back to the account. In the recipe table below, **keyless** stages only replacement strings (updating values in existing key order), while **keyed** also copies each entry's key.

On SBF v3 at 1,000 plain-key entries on a checked load, manual staging in one `String` plus end offsets uses 41,008 bytes of heap, and manual fixed-width slices use 33,008 bytes (matching SBF v0). Both exceed the default 32 KiB Solana heap.

The historical v0.4 `MapMut<K, Str>::rewrite_values_with` path (listed as **Library transform** below) wrote replacements straight into one packed output buffer and allocated an end-offset table only when string lengths differed. On SBF v3 at 1,000 items with plain keys, it took 176,016 CU and 17,008 bytes of heap, compared with 260,976 CU and 33,008 bytes for manual batching, saving 84,960 CU. See [`docs/recipes.md#edit-disjoint-slots-and-batch-updates`](../docs/recipes.md#edit-disjoint-slots-and-batch-updates) and [`docs/performance.md#replace-many-values`](../docs/performance.md#replace-many-values) for v0.6.0 batch update patterns.

| Same old-value recipe, plain keys, n=1000 | Primary CU, v0 / v3 | Alternate CU, v0 / v3 | Heap bytes |
|---|---|---|---|
| String + ends, keyless | 476,728 / 476,719 | 476,759 / 476,747 | 41,008 |
| String + ends, keyed | 530,907 / 530,893 | 530,938 / 530,921 | 105,008 |
| String + fixed-width slices, keyless | 522,704 / 522,695 | 522,735 / 522,723 | 33,008 |
| Batched reads and staged UTF-8 | 260,980 / 260,976 | 261,011 / 261,004 | 33,008 |
| Library transform (v0.4 `rewrite_values_with`) | 176,020 / 176,016 | 176,051 / 176,044 | 17,008 |

| Primary fixed-list operation | n=10, v0 / v3 CU per item | n=100, v0 / v3 CU per item | n=1000, v0 / v3 CU per item |
|---|---|---|---|
| Manual get_mut + set | 1008.600 / 1008.100 | 934.260 / 934.210 | 926.826 / 926.821 |
| Scoped callback set | 100.700 / 100.300 | 15.470 / 15.430 | 6.947 / 6.943 |
| Cursor set | 83.600 / 83.200 | 13.760 / 13.720 | 6.776 / 6.772 |

The manual loop has a constant 926 CU per item slope on both intervals and architectures.

## Isolated diagnostics

Isolated diagnostic builds insert phase markers to show where a pass spends work. Use them to inspect phase splits, not as ordinary handler costs or production limits.

## Check the evidence and reproduce

These tables are archived v0.4 measurements retained for historical reference. To reproduce the current v0.6.0 SBF CU and stack-frame budgets against [`benchmarks/budgets.toml`](budgets.toml), run `python3 scripts/verify.py sbf` from the repository root (see [`benchmarks/CU.md#reproduce`](CU.md#reproduce)).

See [`ASSURANCE.md#trust-boundaries`](../ASSURANCE.md#trust-boundaries) for what the checks cover.
