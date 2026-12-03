# Traversal measurements

These measurements record the cost of reading and rewriting collections across SBF v0 and v3. SBF is the on-chain build target. The v0 and v3 targets are two binary architectures the toolchain emits. Each measurement depends on the workload, the caller and the run setup, so the tables below keep wins and losses together.

## Ordinary caller costs

Compare your handler with the mixed-caller files first: [`benchmarks/traversal-mixed-v0.csv`](traversal-mixed-v0.csv), [`benchmarks/traversal-mixed-v3.csv`](traversal-mixed-v3.csv), [`benchmarks/traversal-mixed-alternate-v0.csv`](traversal-mixed-alternate-v0.csv) and [`benchmarks/traversal-mixed-alternate-v3.csv`](traversal-mixed-alternate-v3.csv). Both the primary and alternate callers run the same library methods (`try_iter`, `try_for_each_mut`, `fill`, `rewrite_from`, `fill_values`, `rewrite_values` and `rewrite_values_from`) inside ordinary Rust loops and closures. The alternate caller changes the instruction dispatcher and cursor loop so you can see how caller shape moves the numbers.

CU is the runtime work measure. Whole CU is the whole instruction total, covering the checked load, the method work, session completion and return data. Idle is a matching control instruction that runs setup, the relevant field or cursor setup and completion without the collection pass. Delta is the difference between whole CU and idle.

Read runs fold decoded values and any copied map keys into a checksum so the compiler cannot drop the loop. See [`benchmarks/CU.md#read-a-row`](CU.md#read-a-row) for the column layout.

<!-- traversal-keyless:start -->

At n=1000, `rewrite_values` costs 127,738 / 127,744 CU for plain keys and
136,727 / 136,733 CU for common-prefix keys.

<!-- traversal-keyless:end -->

<!-- traversal-ordinary:start -->

| Ordinary operation | Primary slope, v0 / v3 | Alternate slope, v0 / v3 | Primary whole CU n=1000, v0 / v3 | Alternate whole CU n=1000, v0 / v3 | Policy |
|---|---|---|---|---|---|
| List cursor read | 13 / 13 | 13 / 13 | 13,809 / 13,805 | 13,803 / 13,801 | enforced |
| List cursor set | 7 / 7 | 7 / 7 | 7,807 / 7,803 | 7,801 / 7,799 | enforced |
| Map plain cursor read | 90 / 90 | 90 / 90 | 91,675 / 91,668 | 91,666 / 91,661 | enforced |
| Map plain cursor set | 111 / 111 | 111 / 111 | 112,678 / 112,671 | 112,670 / 112,665 | tracked, not enforced (user decision 2026-10-30) |
| Map common31 cursor read | 99 / 99 | 99 / 99 | 100,666 / 100,659 | 100,657 / 100,652 | enforced |
| Map common31 cursor set | 120 / 120 | 120 / 120 | 121,669 / 121,662 | 121,661 / 121,656 | tracked, not enforced (user decision 2026-10-29) |
| List empty callback | 24 / 24 | 24 / 24 | 24,961 / 24,957 | 24,955 / 24,953 | enforced |
| List read callback | 15 / 15 | 15 / 15 | 15,965 / 15,961 | 15,959 / 15,957 | enforced |
| List set callback | 7 / 7 | 7 / 7 | 7,959 / 7,955 | 7,953 / 7,951 | enforced |
| Map plain empty callback | 81 / 81 | 81 / 81 | 82,738 / 82,734 | 82,770 / 82,763 | enforced |
| Map plain read callback | 71 / 71 | 71 / 71 | 72,731 / 72,727 | 72,724 / 72,722 | enforced |
| Map plain set callback | 64 / 64 | 64 / 64 | 65,735 / 65,731 | 65,728 / 65,726 | enforced |
| Map common31 empty callback | 90 / 90 | 90 / 90 | 91,729 / 91,725 | 91,761 / 91,754 | enforced |
| Map common31 read callback | 80 / 80 | 80 / 80 | 81,722 / 81,718 | 81,715 / 81,713 | enforced |
| Map common31 set callback | 73 / 73 | 73 / 73 | 74,726 / 74,722 | 74,719 / 74,717 | enforced |

<!-- traversal-ordinary:end -->

<!-- traversal-tracked:start -->

| Tracked ordinary row | Primary whole CU n=1000, v0 / v3 | Alternate whole CU n=1000, v0 / v3 | Primary / alternate slope, v0 / v3 | Original limit: slope; whole CU n=1000 | Policy |
|---|---|---|---|---|---|
| Fixed map `cursor_set`, common31 | 121,669 / 121,662 | 121,661 / 121,656 | 120 / 120 / 120 / 120 | ≤120; ≤122,500 | tracked, not enforced (user decision 2026-10-29) |
| Fixed map `cursor_set`, plain | 112,678 / 112,671 | 112,670 / 112,665 | 111 / 111 / 111 / 111 | ≤120; ≤122,500 | tracked, not enforced (user decision 2026-10-30) |
| Fixed map `mut_iter`, common31 | 140,366 / 140,362 | 140,398 / 140,391 | 139 / 139 / 139 / 139 | ≤120; ≤122,500 | tracked, not enforced (user decision 2026-10-29) |
| Fixed map `mut_iter`, plain | 131,375 / 131,371 | 131,407 / 131,400 | 130 / 130 / 130 / 130 | ≤120; ≤122,500 | tracked, not enforced (user decision 2026-10-29) |
| Fixed map `mut_try_iter`, common31 | 145,445 / 145,441 | 145,477 / 145,470 | 144 / 144 / 144 / 144 | ≤120; ≤122,500 | tracked, not enforced (user decision 2026-10-29) |
| Fixed map `mut_try_iter`, plain | 136,454 / 136,450 | 136,486 / 136,479 | 135 / 135 / 135 / 135 | ≤120; ≤122,500 | tracked, not enforced (user decision 2026-10-29) |
| Indexed map `cursor_set`, common31 | 246,896 / 246,892 | 246,925 / 246,918 | 244.75 / 244.75 / 244.75 / 244.75 | ≤210; ≤212,800 | tracked, not enforced (user decision 2026-10-29) |
| Indexed map `cursor_set`, plain | 237,905 / 237,901 | 237,936 / 237,929 | 235.75 / 235.75 / 235.75 / 235.75 | ≤205; ≤207,800 | tracked, not enforced (user decision 2026-10-29) |

<!-- traversal-tracked:end -->

The rows above are named fixed-map cursor and mutable iteration passes, plus indexed-map cursor passes, where the cost missed the original goal. Their original targets stay beside the numbers so the gap is visible. Missing a CU target does not relax correctness: the independent model checks and matched idle checks still run on every exception row.

## Staging and heap

A bulk fill repeats one replacement across a collection. A rewrite supplies a replacement for every item. When a rewrite depends on the old value, the caller stages temporary values before changing the account. Heap is dynamic memory, and OOM means a run exhausted it.

In the primary checked v0 plain-key caller at 1,000 entries, the manual recipe that stages replacements in one `String` and an ends table (`try_for_each_mut` with `rewrite_values`) uses 41,008<!-- num:traversal.v0.n1000.map_rewrite.string_ends.heap_bytes --> bytes of diagnostic heap. The manual fixed-width-slice recipe in that same caller uses 33,008<!-- num:traversal.v0.n1000.map_rewrite.fixed_width.heap_bytes --> bytes. Both diagnostic watermarks exceed the default 32<!-- num:runtime.default.heap_kib --> KiB SDK heap.

`MapMut<K, Str>::rewrite_values_with` writes replacements straight into one packed output buffer and allocates an ends table only when string lengths differ. In the checked traversal caller in `programs/cu-fixture/src/mixed_operations.rs`, on SBF v0 at 1,000 items with plain keys, `rewrite_values_with` takes 183,810<!-- num:traversal.v0.n1000.map_rewrite.with.whole --> CU and 17,008<!-- num:traversal.v0.n1000.map_rewrite.with.heap_bytes --> bytes of heap, while manual batching takes 272,879<!-- num:traversal.v0.n1000.map_rewrite.batched.whole --> CU and 33,008<!-- num:traversal.v0.n1000.map_rewrite.batched.heap_bytes --> bytes of heap, saving 89,069<!-- num:traversal.v0.n1000.map_rewrite.transform_saving --> CU. The comparison caller in `benchmarks/compare/program/src/blubber_adapter.rs` also uses `rewrite_values_with`; see [`benchmarks/COMPARE.md`](COMPARE.md). For handler code, see [`docs/recipes.md#replace-a-collection`](../docs/recipes.md#replace-a-collection) and [`docs/performance.md#replace-many-values`](../docs/performance.md#replace-many-values).

<!-- traversal-recipes:start -->

| Same old-value recipe, plain keys, n=1000 | Primary CU, v0 / v3 | Alternate CU, v0 / v3 | Heap bytes |
|---|---|---|---|
| String + ends, keyless | 485,500 / 485,487 | 485,531 / 485,515 | 41,008 |
| String + ends, keyed | 541,700 / 541,703 | 541,731 / 541,731 | 105,008 |
| String + fixed-width slices, keyless | 530,476 / 530,463 | 530,507 / 530,491 | 33,008 |
| Batched reads and staged UTF-8 | 272,879 / 272,884 | 272,910 / 272,912 | 33,008 |
| Library transform | 183,810 / 185,811 | 183,841 / 185,839 | 17,008 |

<!-- traversal-recipes:end -->

<!-- traversal-manual:start -->

| Primary fixed-list operation | n=10, v0/v3 CU/item | n=100, v0/v3 CU/item | n=1000, v0/v3 CU/item |
|---|---|---|---|
| Manual get_mut + set | 984.900 / 982.500 | 916.590 / 914.550 | 909.759 / 907.755 |
| Scoped callback set | 102.900 / 102.500 | 16.590 / 16.550 | 7.959 / 7.955 |
| Cursor set | 87.700 / 87.300 | 15.070 / 15.030 | 7.807 / 7.803 |

The manual loop has a constant 909 / 907 CU/item (v0 / v3) slope
across both measured intervals.

<!-- traversal-manual:end -->

## Isolated diagnostics

The isolated files [`benchmarks/traversal-v0.csv`](traversal-v0.csv) and [`benchmarks/traversal-v3.csv`](traversal-v3.csv), along with the extended sweeps in [`benchmarks/traversal-extended-v0.csv`](traversal-extended-v0.csv) and [`benchmarks/traversal-extended-v3.csv`](traversal-extended-v3.csv), include isolated fixtures, with phase columns populated by separate diagnostic builds. Those builds insert markers to show where a pass spends work. Use them to inspect phase splits, not as ordinary handler costs or production limits.

## Check the evidence

An independent owned model supplies expected bytes and values. The harness checks account bytes and return data against its oracles. Each benchmark receipt records the inputs, tools, ELF hashes, model checks and baseline files for the run. Inspect [`verification/results/traversal/`](../verification/results/traversal/), including [`passes-v0.log`](../verification/results/traversal/passes-v0.log) and [`passes-v3.log`](../verification/results/traversal/passes-v3.log), and see [`ASSURANCE.md#trust-boundaries`](../ASSURANCE.md#trust-boundaries) for what the checks cover.
