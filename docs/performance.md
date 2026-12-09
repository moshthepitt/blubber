# Performance guide

## Measure the whole handler

Looking up the middle key in a 1,000-entry fixed-value map on SBF v3 takes 701<!-- num:cmp.v3.n1000.map_lookup.lazy --> CU with a lazy load and 22,107<!-- num:cmp.v3.n1000.map_lookup.checked --> CU with a checked load. That middle key hits Blubber's first binary-search probe. In the key-position scaling run on SBF v3, a front hit takes 902<!-- num:scaling.v3.n1000.map_lookup.front_hit --> CU, a middle miss takes 897<!-- num:scaling.v3.n1000.map_lookup.middle_miss --> CU, an end hit takes 908<!-- num:scaling.v3.n1000.map_lookup.end_hit --> CU, and a front hit where keys share a common prefix takes 1,021<!-- num:scaling.v3.n1000.map_lookup.common_prefix_front_hit --> CU. SBF v3 is the primary target; SBF v0 measurements sit beside them in [`benchmarks/COMPARE.md`](../benchmarks/COMPARE.md).

Separate fixed setup cost from cost per extra item when reading comparison tables. Summing a 1,000-item `List<u64>` on SBF v3 takes 10,523<!-- num:cmp.v3.n1000.list_sum.lazy --> CU in lazy Blubber versus 10,277<!-- num:cmp.v3.n1000.list_sum.anchor_slab --> CU in Anchor slab and 10,294<!-- num:cmp.v3.n1000.list_sum.bytemuck --> CU in Bytemuck. The 229<!-- num:cmp.v3.n1000.derived.list_sum_difference --> CU gap against Bytemuck is fixed header setup; the per-item loop cost is identical. For map lookups, total cost depends on binary-search probes and shared key-prefix length rather than a linear scan.

**Whole CU** is the total cost of the instruction, including setup, loading and commit. **Idle** is a control run that sets up and finishes without the operation. **Delta** is whole CU minus idle. An idle baseline can already include a checked scan or an account resize depending on the dataset.

A benchmark row holds only for its own caller and setup, so measure the whole instruction in your own handler instead of copying a delta from a table. Match your target SBF architecture (v3 or v0), collection size, key prefix, load policy, headroom and allocator. For choosing lazy versus checked loads, see [`docs/trust-model.md#choose-a-load`](trust-model.md#choose-a-load).

## Read one item or many

Fallible reads return a `Result` on corrupt bytes instead of panicking. `try_get` returns `Ok(None)` when a key or index is missing, while `try_iter` yields a `Result` per item. On `ListMut` and `MapMut`, call `try_read` to borrow a read-only `ListRef` or `MapRef` view without re-walking the schema from the root.

Call `try_get` when you need only a few items, because scanning the whole collection pays for entries you never touch. Single-item lookups, inserts and removals still cost more CU in Blubber than in the fastest library measured; see [`benchmarks/compare/GAPS.md#gaps-within-the-same-load-policy`](../benchmarks/compare/GAPS.md#gaps-within-the-same-load-policy).

When you need every value in a map whose values implement `Fixed` and do not need the keys, call `try_values`. It skips decoding the keys.

For a `List<Str>` or `Map<K, Str>`, `try_iter_batched` checks the string payload during setup and validates item boundaries as it yields values. Use `try_iter_batched` when walking the whole collection; stick to `try_get` or `try_iter` when you inspect a small slice or stop early.

## Replace many values

Growing strings one item at a time in a variable-width list or map shifts following bytes and patches the offset directory on every step, which becomes quadratic across many edits. Bulk fill, rewrite, `remove_range`, `retain` and `try_retain` avoid repeated shifting.

Use `fill` on a list or `fill_values` on a map when every slot gets the same value. On a 1,000-item `List<u64>` on SBF v3, `fill` takes 4,701<!-- num:cmp.v3.n1000.list_set.fill.lazy --> whole CU versus 6,860<!-- num:cmp.v3.n1000.list_set.callback.lazy --> CU with `try_for_each_mut`. For equal-size edits driven by per-element logic, scoped callbacks (`with_mut` and `try_for_each_mut`) avoid walking from the account root on each item. On a 1,000-item fixed list on SBF v3, scoped callback sets take 7.0<!-- num:traversal.v3.n1000.list_fixed.scoped_set --> CU/item versus 891<!-- num:traversal.v3.n1000.list_fixed.manual_set --> CU/item for a manual `get_mut` plus `set` loop.

Rewrite replaces every value in one pass. When each new string depends on the old string in that slot, staging temporary values on the heap before `rewrite_from` or `rewrite_values` can blow the default 32<!-- num:runtime.default.heap_kib --> KiB Solana heap. Rewriting 1,000 map strings on a checked load on SBF v3 uses 41,008<!-- num:traversal.v3.n1000.map_rewrite.string_ends.heap_bytes --> bytes of heap when staging `String`s plus end offsets (matching SBF v0's 41,008<!-- num:traversal.v0.n1000.map_rewrite.string_ends.heap_bytes --> bytes) and 33,008<!-- num:traversal.v3.n1000.map_rewrite.fixed_width.heap_bytes --> bytes when staging fixed-width slices. Both exceed the default heap; see [`benchmarks/TRAVERSAL.md#ordinary-caller-costs`](../benchmarks/TRAVERSAL.md#ordinary-caller-costs).

With `alloc`, call `rewrite_values_with` on `MapMut<K, Str>` to build each replacement inside an explicit `output_capacity` bound. On SBF v3 at 1,000 items ([`benchmarks/TRAVERSAL.md#ordinary-caller-costs`](../benchmarks/TRAVERSAL.md#ordinary-caller-costs)), `rewrite_values_with` takes 182,773<!-- num:traversal.v3.n1000.map_rewrite.with.whole --> CU and 17,008<!-- num:traversal.v3.n1000.map_rewrite.with.heap_bytes --> bytes of heap, compared with 264,857<!-- num:traversal.v3.n1000.map_rewrite.batched.whole --> CU and 33,008<!-- num:traversal.v3.n1000.map_rewrite.batched.heap_bytes --> bytes for manual batching, saving 82,084<!-- num:traversal.v3.n1000.map_rewrite.transform_saving --> CU and fitting inside the default heap. See [`docs/recipes.md#replace-a-collection`](recipes.md#replace-a-collection) and [`SPEC.md#walks-fill-and-rewrite`](../SPEC.md#walks-fill-and-rewrite).

## Budget growth and memory

Prefer `Headroom::UpTo(bytes)` when you know the peak extra bytes your edit needs, or `Headroom::EnsureSpare(bytes)` (`EditOptions::with_spare(bytes)`) to skip `resize` whenever spare bytes already cover the request; see [`docs/guide.md#size-and-fund-an-edit`](guide.md#size-and-fund-an-edit). Solana caps an account at 10<!-- num:runtime.account.max_mib --> MiB and growth at 10,240<!-- num:runtime.invocation.growth_bytes --> bytes per invocation, plus a shared per-transaction growth cap.

Full-account scans and large shifts can hit the default 200,000<!-- num:runtime.tx.default_cu --> CU per-instruction limit or the 1,400,000<!-- num:runtime.tx.max_cu --> CU per-transaction cap well before an account reaches 10<!-- num:runtime.account.max_mib --> MiB. Cap collection sizes or shard across accounts before approaching those limits.

Blubber's core operations need no heap allocator. Only `Headroom::OnDemand`, `alloc` owned helpers and `rewrite_values_with` allocate heap; budget that alongside the rest of your instruction.

An SBF call frame is limited to 4,096<!-- num:runtime.sbf.stack_frame_bytes --> bytes of stack space, and `cargo build-sbf` only prints a warning when a function exceeds it. Treat stack warnings in your build log as failures. Inside this repository, `bash scripts/sbf-stack.sh MANIFEST PACKAGE ARCH OUTPUT_DIR LOG` forces a clean rebuild and fails on any stack warning.

Blubber's measured SBF frame sizes and CU tables use `[profile.release]` with `lto = "fat"`, `codegen-units = 1` and `overflow-checks = true`. Other profiles can change both frame sizes and CU.

## Find the numbers

Each benchmark page answers one question:

- [`benchmarks/CU.md`](../benchmarks/CU.md) and [`#read-a-row`](../benchmarks/CU.md#read-a-row) explain the scaling fixtures, runtime memory profiles and CSV columns.
- [`benchmarks/TRAVERSAL.md#ordinary-caller-costs`](../benchmarks/TRAVERSAL.md#ordinary-caller-costs) records loop slopes and staging heap high-water marks.
- [`benchmarks/COMPARE.md#method`](../benchmarks/COMPARE.md#method) covers the cross-library harness, its 256<!-- num:cmp.environment.heap_kib --> KiB heap and the benchmark receipt recording compiler and ELF hashes.
- [`benchmarks/compare/GAPS.md#gaps-within-the-same-load-policy`](../benchmarks/compare/GAPS.md#gaps-within-the-same-load-policy) lists every case where another library beats Blubber by more than 1.5x under comparable load policies.
