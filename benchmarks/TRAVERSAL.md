# Traversal measurements

These measurements record the cost of reading and rewriting collections across SBF v0 and v3. SBF is the on-chain build target. The v0 and v3 targets are two binary architectures the toolchain emits. Each measurement depends on the workload, the caller and the run setup, so the tables below keep wins and losses together.

## Ordinary caller costs

Compare your handler with the mixed-caller files first: [`benchmarks/traversal-mixed-v0.csv`](traversal-mixed-v0.csv), [`benchmarks/traversal-mixed-v3.csv`](traversal-mixed-v3.csv), [`benchmarks/traversal-mixed-alternate-v0.csv`](traversal-mixed-alternate-v0.csv) and [`benchmarks/traversal-mixed-alternate-v3.csv`](traversal-mixed-alternate-v3.csv). Both the primary and alternate callers run the same library methods (`try_iter`, `try_for_each_mut`, `fill`, `rewrite_from`, `fill_values`, `rewrite_values` and `rewrite_values_from`) inside ordinary Rust loops and closures. The alternate caller changes the instruction dispatcher and cursor loop so you can see how caller shape moves the numbers.

CU is the runtime work measure. Whole CU is the whole instruction total, covering the checked load, the method work, session completion and return data. Idle is a matching control instruction that runs setup, the relevant field or cursor setup and completion without the collection pass. Delta is the difference between whole CU and idle.

Read runs fold decoded values and any copied map keys into a checksum so the compiler cannot drop the loop. See [`benchmarks/CU.md#read-a-row`](CU.md#read-a-row) for the column layout.

<!-- traversal-keyless:start -->

At n=1000, `rewrite_values` costs 125,726 / 125,729 CU for plain keys and
134,715 / 134,718 CU for common-prefix keys.

<!-- traversal-keyless:end -->

<!-- traversal-ordinary:start -->

| Ordinary operation | Primary slope, v0 / v3 | Alternate slope, v0 / v3 | Primary whole CU n=1000, v0 / v3 | Alternate whole CU n=1000, v0 / v3 | Policy |
|---|---|---|---|---|---|
| List cursor read | 12 / 12 | 12 / 12 | 12,808 / 12,807 | 12,805 / 12,803 | enforced |
| List cursor set | 5 / 5 | 5 / 5 | 5,818 / 5,817 | 5,815 / 5,813 | enforced |
| Map plain cursor read | 87 / 87 | 87 / 87 | 88,631 / 88,627 | 88,625 / 88,620 | enforced |
| Map plain cursor set | 103 / 103 | 103 / 103 | 104,635 / 104,631 | 104,630 / 104,625 | tracked, not enforced (user decision 2026-10-30) |
| Map common31 cursor read | 96 / 96 | 96 / 96 | 97,622 / 97,618 | 97,616 / 97,611 | enforced |
| Map common31 cursor set | 112 / 112 | 112 / 112 | 113,626 / 113,622 | 113,621 / 113,616 | tracked, not enforced (user decision 2026-10-29) |
| List empty callback | 18 / 18 | 18 / 18 | 18,964 / 18,963 | 18,961 / 18,959 | enforced |
| List read callback | 14 / 14 | 14 / 14 | 14,965 / 14,964 | 14,962 / 14,960 | enforced |
| List set callback | 6 / 6 | 6 / 6 | 6,968 / 6,967 | 6,965 / 6,963 | enforced |
| Map plain empty callback | 73 / 73 | 73 / 73 | 74,702 / 74,701 | 74,734 / 74,730 | enforced |
| Map plain read callback | 68 / 68 | 68 / 68 | 69,699 / 69,698 | 69,695 / 69,693 | enforced |
| Map plain set callback | 61 / 61 | 61 / 61 | 62,701 / 62,700 | 62,697 / 62,695 | enforced |
| Map common31 empty callback | 82 / 82 | 82 / 82 | 83,693 / 83,692 | 83,725 / 83,721 | enforced |
| Map common31 read callback | 77 / 77 | 77 / 77 | 78,690 / 78,689 | 78,686 / 78,684 | enforced |
| Map common31 set callback | 70 / 70 | 70 / 70 | 71,692 / 71,691 | 71,688 / 71,686 | enforced |

<!-- traversal-ordinary:end -->

<!-- traversal-tracked:start -->

| Tracked ordinary row | Primary whole CU n=1000, v0 / v3 | Alternate whole CU n=1000, v0 / v3 | Primary / alternate slope, v0 / v3 | Original limit: slope; whole CU n=1000 | Policy |
|---|---|---|---|---|---|
| Fixed map `cursor_set`, common31 | 113,626 / 113,622 | 113,621 / 113,616 | 112 / 112 / 112 / 112 | ≤120; ≤122,500 | tracked, not enforced (user decision 2026-10-29) |
| Fixed map `cursor_set`, plain | 104,635 / 104,631 | 104,630 / 104,625 | 103 / 103 / 103 / 103 | ≤120; ≤122,500 | tracked, not enforced (user decision 2026-10-30) |
| Fixed map `mut_iter`, common31 | 119,304 / 119,303 | 119,336 / 119,332 | 118 / 118 / 118 / 118 | ≤120; ≤122,500 | tracked, not enforced (user decision 2026-10-29) |
| Fixed map `mut_iter`, plain | 110,313 / 110,312 | 110,345 / 110,341 | 109 / 109 / 109 / 109 | ≤120; ≤122,500 | tracked, not enforced (user decision 2026-10-29) |
| Fixed map `mut_try_iter`, common31 | 115,334 / 115,333 | 115,366 / 115,362 | 114 / 114 / 114 / 114 | ≤120; ≤122,500 | tracked, not enforced (user decision 2026-10-29) |
| Fixed map `mut_try_iter`, plain | 106,343 / 106,342 | 106,375 / 106,371 | 105 / 105 / 105 / 105 | ≤120; ≤122,500 | tracked, not enforced (user decision 2026-10-29) |
| Indexed map `cursor_set`, common31 | 226,907 / 228,906 | 226,936 / 228,932 | 224.75 / 226.75 / 224.75 / 226.75 | ≤210; ≤212,800 | tracked, not enforced (user decision 2026-10-29) |
| Indexed map `cursor_set`, plain | 217,916 / 219,915 | 217,947 / 219,943 | 215.75 / 217.75 / 215.75 / 217.75 | ≤205; ≤207,800 | tracked, not enforced (user decision 2026-10-29) |

<!-- traversal-tracked:end -->

The rows above are named fixed-map cursor and mutable iteration passes, plus indexed-map cursor passes, where the cost missed the original goal. Their original targets stay beside the numbers so the gap is visible. Missing a CU target does not relax correctness: the independent model checks and matched idle checks still run on every exception row.

## Staging and heap

A bulk fill repeats one replacement across a collection. A rewrite supplies a replacement for every item. When a rewrite depends on the old value, the caller stages temporary values before changing the account. Heap is dynamic memory, and OOM means a run exhausted it.

In the primary checked v0 plain-key caller at 1,000 entries, the manual recipe that stages replacements in one `String` and an ends table (`try_for_each_mut` with `rewrite_values`) uses 41,008<!-- num:traversal.v0.n1000.map_rewrite.string_ends.heap_bytes --> bytes of diagnostic heap. The manual fixed-width-slice recipe in that same caller uses 33,008<!-- num:traversal.v0.n1000.map_rewrite.fixed_width.heap_bytes --> bytes. Both diagnostic watermarks exceed the default 32<!-- num:runtime.default.heap_kib --> KiB SDK heap.

`MapMut<K, Str>::rewrite_values_with` writes replacements straight into one packed output buffer and allocates an ends table only when string lengths differ. In the checked traversal caller in `programs/cu-fixture/src/mixed_operations.rs`, on SBF v0 at 1,000 items with plain keys, `rewrite_values_with` takes 182,778<!-- num:traversal.v0.n1000.map_rewrite.with.whole --> CU and 17,008<!-- num:traversal.v0.n1000.map_rewrite.with.heap_bytes --> bytes of heap, while manual batching takes 264,856<!-- num:traversal.v0.n1000.map_rewrite.batched.whole --> CU and 33,008<!-- num:traversal.v0.n1000.map_rewrite.batched.heap_bytes --> bytes of heap, saving 82,078<!-- num:traversal.v0.n1000.map_rewrite.transform_saving --> CU. The comparison caller in `benchmarks/compare/program/src/blubber_adapter.rs` also uses `rewrite_values_with`; see [`benchmarks/COMPARE.md`](COMPARE.md). For handler code, see [`docs/recipes.md#replace-a-collection`](../docs/recipes.md#replace-a-collection) and [`docs/performance.md#replace-many-values`](../docs/performance.md#replace-many-values).

<!-- traversal-recipes:start -->

| Same old-value recipe, plain keys, n=1000 | Primary CU, v0 / v3 | Alternate CU, v0 / v3 | Heap bytes |
|---|---|---|---|
| String + ends, keyless | 481,457 / 481,453 | 481,488 / 481,481 | 41,008 |
| String + ends, keyed | 535,608 / 535,601 | 535,639 / 535,629 | 105,008 |
| String + fixed-width slices, keyless | 526,433 / 526,429 | 526,464 / 526,457 | 33,008 |
| Batched reads and staged UTF-8 | 264,856 / 264,857 | 264,887 / 264,885 | 33,008 |
| Library transform | 182,778 / 182,773 | 182,809 / 182,801 | 17,008 |

<!-- traversal-recipes:end -->

<!-- traversal-manual:start -->

| Primary fixed-list operation | n=10, v0/v3 CU/item | n=100, v0/v3 CU/item | n=1000, v0/v3 CU/item |
|---|---|---|---|
| Manual get_mut + set | 966.800 / 965.600 | 898.580 / 897.560 | 891.758 / 890.756 |
| Scoped callback set | 102.800 / 102.700 | 15.680 / 15.670 | 6.968 / 6.967 |
| Cursor set | 86.800 / 86.700 | 13.180 / 13.170 | 5.818 / 5.817 |

The manual loop has a constant 891 / 890 CU/item (v0 / v3) slope
across both measured intervals.

<!-- traversal-manual:end -->

## Isolated diagnostics

The isolated files [`benchmarks/traversal-v0.csv`](traversal-v0.csv) and [`benchmarks/traversal-v3.csv`](traversal-v3.csv), along with the extended sweeps in [`benchmarks/traversal-extended-v0.csv`](traversal-extended-v0.csv) and [`benchmarks/traversal-extended-v3.csv`](traversal-extended-v3.csv), include isolated fixtures, with phase columns populated by separate diagnostic builds. Those builds insert markers to show where a pass spends work. Use them to inspect phase splits, not as ordinary handler costs or production limits.

## Check the evidence

An independent owned model supplies expected bytes and values. The harness checks account bytes and return data against its oracles. Each benchmark receipt records the inputs, tools, ELF hashes, model checks and baseline files for the run. Inspect [`verification/results/traversal/`](../verification/results/traversal/), including [`passes-v0.log`](../verification/results/traversal/passes-v0.log) and [`passes-v3.log`](../verification/results/traversal/passes-v3.log), and see [`ASSURANCE.md#trust-boundaries`](../ASSURANCE.md#trust-boundaries) for what the checks cover.
