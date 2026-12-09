# Performance guide

## Measure the whole handler

In the comparison fixture on SBF v3 (the primary deployment target; SBF v0 results are recorded beside them in [`benchmarks/COMPARE.md`](../benchmarks/COMPARE.md)), looking up the middle key in a 1,000-entry fixed-value map takes 701<!-- num:cmp.v3.n1000.map_lookup.lazy --> CU with a lazy load and 22,107<!-- num:cmp.v3.n1000.map_lookup.checked --> CU with a checked load. That middle key hits Blubber's first binary-search probe. In the separate scaling fixture on SBF v3, a front hit takes 902<!-- num:scaling.v3.n1000.map_lookup.front_hit --> CU, a middle miss takes 897<!-- num:scaling.v3.n1000.map_lookup.middle_miss --> CU, an end hit takes 908<!-- num:scaling.v3.n1000.map_lookup.end_hit --> CU, and a front hit where keys share a common prefix takes 1,021<!-- num:scaling.v3.n1000.map_lookup.common_prefix_front_hit --> CU.

Separate fixed setup cost from per-item slope when reading comparison tables. Summing a 1,000-item `List<u64>` on SBF v3 takes 10,523<!-- num:cmp.v3.n1000.list_sum.lazy --> CU in lazy Blubber versus 10,277<!-- num:cmp.v3.n1000.list_sum.anchor_slab --> CU in Anchor slab and 10,294<!-- num:cmp.v3.n1000.list_sum.bytemuck --> CU in Bytemuck: the 229<!-- num:cmp.v3.n1000.derived.list_sum_difference --> CU difference against Bytemuck is fixed account-header setup, while the per-item loop slope is identical. For map lookups, total cost depends on binary-search probe count and key-prefix comparison length rather than a linear scan.

Whole CU is the total cost of the instruction, including setup, account loading and any commit. Idle is a control run that sets up and finishes without the operation. Delta is whole CU minus idle. An idle baseline can already include a checked scan or an account resize, depending on the dataset.

In my view, a benchmark row only holds for its own caller and setup, so measure the whole instruction in your handler rather than copying a delta from a table. Match your target SBF binary architecture (v3 or v0), collection size, key position and prefix, load policy, growth budget and allocator. For choosing between a lazy load and a checked load, see [`docs/trust-model.md#choose-a-load`](trust-model.md#choose-a-load).

## Read one item or many

Fallible reads return a Rust error when they detect invalid account bytes. `try_get` reports absence when a lookup finds no item, while `try_iter` yields a `Result` per item. On `ListMut` and `MapMut`, call `try_read` to borrow a read-only `ListRef` or `MapRef` view (giving access to `try_first`, `try_last`, `try_first_key_value`, `try_last_key_value`, `try_range`, `try_values`, `try_iter_batched`, and double-ended iteration) without repeating path setup.

Call `try_get` when your handler needs only a few items, because scanning the whole collection pays for entries you never use. Several single-item lookups, inserts and removals still cost more CU in Blubber than in the fastest other library in the comparison; see [`benchmarks/compare/GAPS.md#gaps-within-the-same-load-policy`](../benchmarks/compare/GAPS.md#gaps-within-the-same-load-policy).

When you need every item in a map whose values implement `Fixed` and do not care about the keys, call `try_values`. It reads the values without decoding the keys.

For a `List<Str>` or `Map<K, Str>`, `try_iter_batched` scans the string payload during setup and checks item ends as it yields values. Use `try_iter_batched` when you walk the whole collection. Stick to `try_get` or `try_iter` when you only inspect a small subset or stop early.

## Replace many values

Growing strings one item at a time in an indexed list or map can move the following bytes and patch the offset directory on every step. Across N growths, byte movement can be quadratic. Bulk fill, rewrite, `remove_range`, and `retain` / `try_retain` methods avoid repeated shifting.

Fill repeats one replacement across every slot. On a 1,000-item `List<u64>` on SBF v3, replacing every element with a constant takes 4,701<!-- num:cmp.v3.n1000.list_set.fill.lazy --> whole CU with `fill`, versus 6,860<!-- num:cmp.v3.n1000.list_set.callback.lazy --> whole CU with `try_for_each_mut`. For equal-size edits driven by per-element logic, scoped callbacks (`with_mut` / `try_for_each_mut`) avoid re-resolving the path on each item: on a 1,000-item fixed list on SBF v3, scoped callback sets take 7.0<!-- num:traversal.v3.n1000.list_fixed.scoped_set --> CU/item compared with 891<!-- num:traversal.v3.n1000.list_fixed.manual_set --> CU/item for a manual `get_mut` plus `set` loop. Use `fill` on a list or `fill_values` on a map when every item gets the same value.

Rewrite supplies all replacements in one pass. When each new string is built from the previous string in that slot, staging temporary values on the heap before `rewrite_from` or `rewrite_values` can blow the default 32<!-- num:runtime.default.heap_kib --> KiB SDK bump heap. In the 1,000-entry checked map caller on SBF v3 (matching SBF v0's 41,008<!-- num:traversal.v0.n1000.map_rewrite.string_ends.heap_bytes -->-byte high-water mark), staging `String` data plus end offsets uses 41,008<!-- num:traversal.v3.n1000.map_rewrite.string_ends.heap_bytes --> bytes of heap, and staging fixed-width slices uses 33,008<!-- num:traversal.v3.n1000.map_rewrite.fixed_width.heap_bytes --> bytes. Both exceed the default heap and need a larger heap to run; see [`benchmarks/TRAVERSAL.md#ordinary-caller-costs`](../benchmarks/TRAVERSAL.md#ordinary-caller-costs).

With `alloc`, call `rewrite_values_with` on a `MapMut<K, Str>` to build each replacement from the previous string within an explicit `output_capacity` byte bound. In the checked traversal caller on SBF v3 at 1,000 items ([`benchmarks/TRAVERSAL.md#ordinary-caller-costs`](../benchmarks/TRAVERSAL.md#ordinary-caller-costs)), `rewrite_values_with` takes 182,773<!-- num:traversal.v3.n1000.map_rewrite.with.whole --> CU and 17,008<!-- num:traversal.v3.n1000.map_rewrite.with.heap_bytes --> bytes of heap, compared with 264,857<!-- num:traversal.v3.n1000.map_rewrite.batched.whole --> CU and 33,008<!-- num:traversal.v3.n1000.map_rewrite.batched.heap_bytes --> bytes for manual batching (82,084<!-- num:traversal.v3.n1000.map_rewrite.transform_saving --> CU less). For working code, see [`docs/recipes.md#replace-a-collection`](recipes.md#replace-a-collection). The contract is in [`SPEC.md#walks-fill-and-rewrite`](../SPEC.md#walks-fill-and-rewrite).

## Budget growth and memory

Headroom is the extra physical space an edit session asks for. Prefer `Headroom::UpTo(bytes)` when you know the peak extra bytes your edit needs, or `Headroom::EnsureSpare(bytes)` (`EditOptions::with_spare(bytes)`) to skip `resize` whenever existing spare capacity already covers `bytes`. `Headroom::Max` probes the local growth budget, and `Headroom::OnDemand` resizes during edits and allocates on growth attempts. On Solana, the runtime caps an account at 10<!-- num:runtime.account.max_mib --> MiB and caps its growth at 10,240<!-- num:runtime.invocation.growth_bytes --> bytes per invocation. There is also a separate shared transaction growth budget.

Even though Solana allows accounts up to 10<!-- num:runtime.account.max_mib --> MiB, whole-account scans and large shifts can hit transaction compute budgets well before 10<!-- num:runtime.account.max_mib --> MiB, exhausting the default 200,000<!-- num:runtime.tx.default_cu --> CU per-instruction budget contribution or the 1,400,000<!-- num:runtime.tx.max_cu --> CU per-transaction cap on large accounts depending on field layout and load policy. Cap collection sizes or shard across accounts when workloads approach those compute budgets.

The ordinary demo program runs without a heap allocator. If your handler uses `OnDemand`, owned helpers or manual staging, budget that heap alongside whatever else your instruction allocates.

An SBF call frame is limited to 4,096<!-- num:runtime.sbf.stack_frame_bytes --> bytes of stack space. Run `bash scripts/sbf-stack.sh MANIFEST PACKAGE ARCH OUTPUT_DIR LOG` to force a final-crate rebuild and reject stack-frame warnings that `cargo` otherwise lets pass.

Blubber's measured SBF frame sizes and CU tables are built with `[profile.release]` setting `lto = "fat"`, `codegen-units = 1` and `overflow-checks = true`. Different release profiles can change frame sizes and CU.

## Find the numbers

Each benchmark page answers a different question:

- [`benchmarks/CU.md`](../benchmarks/CU.md) and [`#read-a-row`](../benchmarks/CU.md#read-a-row) explain the scaling fixtures, memory profiles (including direct mapping) and CSV columns.
- [`benchmarks/TRAVERSAL.md#ordinary-caller-costs`](../benchmarks/TRAVERSAL.md#ordinary-caller-costs) records caller and staging heap high-water marks.
- [`benchmarks/COMPARE.md#method`](../benchmarks/COMPARE.md#method) covers the cross-library harness, its 256<!-- num:cmp.environment.heap_kib --> KiB configured heap and the benchmark receipt that records the compiler and ELF hashes.
- [`benchmarks/compare/GAPS.md#gaps-within-the-same-load-policy`](../benchmarks/compare/GAPS.md#gaps-within-the-same-load-policy) lists large whole-instruction CU gaps under comparable load policies.
