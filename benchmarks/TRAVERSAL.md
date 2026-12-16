# Traversal measurements

These measurements record the cost of reading and rewriting collections across SBF v0 and v3. SBF is the on-chain build target. The v0 and v3 targets are two binary architectures the toolchain emits. Each measurement depends on the workload, the caller and the run setup, so the tables below keep wins and losses together.

## Ordinary caller costs

Both the primary and alternate callers run the same library methods (`try_iter`, `try_for_each_mut`, `fill`, `rewrite_from`, `fill_values`, `rewrite_values` and `rewrite_values_from`) inside ordinary Rust loops and closures. The alternate caller changes the instruction dispatcher and cursor loop so you can see how caller shape moves the numbers. Headline SBF v3 CU budgets and SBF v3 and v0 stack budgets live in [`benchmarks/budgets.toml`](budgets.toml).

Whole CU, idle and delta follow [`docs/performance.md#measure-the-whole-handler`](../docs/performance.md#measure-the-whole-handler); see [`benchmarks/CU.md#read-a-row`](CU.md#read-a-row) for the column layout. In the tables below, **slope** is CU per extra item between `n=100` and `n=1000`, and **31-byte shared prefix** tests 32-byte map keys that share their first 31 bytes.

Read runs fold decoded values and any copied map keys into a checksum so the compiler cannot drop the loop.

At n=1000, `rewrite_values` costs 123,960 CU on SBF v0 and 123,958 CU on SBF v3 for plain keys, and 132,949 CU on SBF v0 and 132,947 CU on SBF v3 for common-prefix keys.

In the two tables below, the `Policy` (`enforced` or `monitored`) and original-target columns record the earlier traversal design targets. `scripts/verify.py sbf` enforces the 33 headline SBF v3 cases in [`benchmarks/budgets.toml`](budgets.toml).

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

The rows above are fixed-map cursor and mutable-iteration passes, plus indexed-map cursor passes, that sit above their earlier traversal design targets. They stay monitored instead of failing the gate. Keeping those targets beside the numbers makes the gap visible, and every independent model check and matched idle check still runs on each row.

## Staging and heap

A bulk fill repeats one replacement across a collection. A rewrite supplies a replacement for every item. When each replacement depends on the old string in that slot, the caller stages temporary values before writing back to the account. In the recipe table below, **keyless** stages only replacement strings (updating values in existing key order), while **keyed** also copies each entry's key.

On SBF v3 at 1,000 plain-key entries on a checked load, manual staging in one `String` plus end offsets uses 41,008 bytes of heap, and manual fixed-width slices use 33,008 bytes (matching SBF v0). Both exceed the default 32 KiB Solana heap.

`MapMut<K, Str>::rewrite_values_with` writes replacements straight into one packed output buffer and allocates an end-offset table only when string lengths differ. On SBF v3 at 1,000 items with plain keys, `rewrite_values_with` takes 176,016 CU and 17,008 bytes of heap, compared with 260,976 CU and 33,008 bytes for manual batching. That saves 84,960 CU. See [`docs/recipes.md#replace-a-collection`](../docs/recipes.md#replace-a-collection) and [`docs/performance.md#replace-many-values`](../docs/performance.md#replace-many-values).

| Same old-value recipe, plain keys, n=1000 | Primary CU, v0 / v3 | Alternate CU, v0 / v3 | Heap bytes |
|---|---|---|---|
| String + ends, keyless | 476,728 / 476,719 | 476,759 / 476,747 | 41,008 |
| String + ends, keyed | 530,907 / 530,893 | 530,938 / 530,921 | 105,008 |
| String + fixed-width slices, keyless | 522,704 / 522,695 | 522,735 / 522,723 | 33,008 |
| Batched reads and staged UTF-8 | 260,980 / 260,976 | 261,011 / 261,004 | 33,008 |
| Library transform | 176,020 / 176,016 | 176,051 / 176,044 | 17,008 |

| Primary fixed-list operation | n=10, v0 / v3 CU per item | n=100, v0 / v3 CU per item | n=1000, v0 / v3 CU per item |
|---|---|---|---|
| Manual get_mut + set | 1008.600 / 1008.100 | 934.260 / 934.210 | 926.826 / 926.821 |
| Scoped callback set | 100.700 / 100.300 | 15.470 / 15.430 | 6.947 / 6.943 |
| Cursor set | 83.600 / 83.200 | 13.760 / 13.720 | 6.776 / 6.772 |

The manual loop has a constant 926 CU per item slope on both intervals and architectures.

## Isolated diagnostics

Isolated diagnostic builds insert phase markers to show where a pass spends work. Use them to inspect phase splits, not as ordinary handler costs or production limits.

## Check the evidence and reproduce

An independent owned model supplies expected bytes and values, and the Mollusk harness checks account bytes and return data against it. Reproduce SBF CU and stack-frame checks with `python3 scripts/verify.py sbf` against [`benchmarks/budgets.toml`](budgets.toml).

To run the traversal and mixed-operation benchmarks directly on SBF v3, build the two feature-gated fixture ELFs into one directory, copy them to the names the harnesses expect, and invoke the benches:

```bash
cargo-build-sbf --tools-version v1.53 --arch v3 --manifest-path programs/cu-fixture/Cargo.toml --features traversal --sbf-out-dir target/traversal-v3 -- --locked
cp target/traversal-v3/blubber_cu_fixture.so target/traversal-v3/blubber_cu_traversal.so
cargo-build-sbf --tools-version v1.53 --arch v3 --manifest-path programs/cu-fixture/Cargo.toml --features mixed-operations --sbf-out-dir target/traversal-v3 -- --locked
cp target/traversal-v3/blubber_cu_fixture.so target/traversal-v3/blubber_cu_mixed.so
SBF_OUT_DIR="$PWD/target/traversal-v3" BLUBBER_TRAVERSAL_ONLY=1 cargo +1.100.0 bench -p blubber-mollusk --bench compute_units --locked
SBF_OUT_DIR="$PWD/target/traversal-v3" cargo +1.100.0 bench -p blubber-mollusk --bench mixed_operations --locked
```

For the alternate caller, pass `--features mixed-alternate` instead of `--features mixed-operations`. For SBF v0, pass `--arch v0` and a separate output directory such as `target/traversal-v0`.

See [`ASSURANCE.md#trust-boundaries`](../ASSURANCE.md#trust-boundaries) for what the checks cover.
