# Performance guide

## Measure the whole handler

Solana meters program work in **compute units (CU)**. Always measure the whole instruction in your own handler instead of copying a delta from a table. Match your target Solana on-chain bytecode architecture (SBF v3 or v0), collection type (`FlatList`, `ChunkedList`, `FlatMap`, `PagedMap`), collection size, key prefix, open mode (`open`, `open_path_checked`, `open_verified`) and growth path.

- **Whole CU** - Total cost of the instruction, including setup, opening, editing and commit.
- **Idle** - A control run that sets up and finishes without the operation.
- **Delta** - Whole CU minus idle. An idle baseline can already include a full scan or an account resize depending on the dataset.

SBF v3 is the primary target; SBF v0 stays supported for compatibility. Stack ceilings (`<= 3,840 B` on both v3 and v0), `.text` ceilings, and all 22 headline SBF v3 CU ceilings are locked and hard-enforced in [`benchmarks/budgets.toml`](../benchmarks/budgets.toml). Live v0.6.0 cross-library numbers across 15 libraries live in [`benchmarks/COMPARE.md`](../benchmarks/COMPARE.md), and archived v0.4 scaling numbers live in [`benchmarks/CU.md`](../benchmarks/CU.md). For choosing open modes, see [`docs/trust-model.md#choose-a-load`](trust-model.md#choose-a-load).

## Pick the right collection and open mode

Fixed-width fields where every bit pattern is valid (integers, `Address`, `[u16; 4]`) read directly from the front of the account at compile-time offsets with zero validation overhead and no `Result` wrapper. Variable fields (`get`, `iter`) return a `Result` on bad bytes instead of panicking; `get` returns `Ok(None)` when a key or index is absent.

- **Small or fixed-width collections** - Use `List<T>` (`FlatList<T>`), `FlatMap<K, V>` and `FlatSet<K>` for zero extra overhead and compact rent.
- **Large variable lists (such as `Str` lists)** - Use `ChunkedList<Str>` (default 32 items per chunk). Compact 2-byte inner offsets cut rent by ~14% vs flat 4-byte offset tables, edits only touch one chunk's inner directory, and `validate_str_batched` runs one UTF-8 scan per chunk instead of one per string.
- **Large maps or string-keyed maps** - Use `Map<K, V>` (`PagedMap<K, V, 2048>`) or `Set<K>` (`PagedSet<K, 2048>`). Maps under 2 KiB stay in a zero-waste inline root; larger maps promote to a height 1 to 4 B+tree of 2 KiB pages so inserts, updates and deletes stay local to one page without shifting the whole account.
- **Open modes** - Use lazy opens (`open` / `edit`) for `O(1)` opens on trusted program-owned accounts, `open_path_checked` for `O(log n)` root-to-leaf checks on `PagedMap`/`PagedSet`, and `open_verified` / `edit_verified` when you need a full `O(n)` scan of all bytes.

## Replace many values

Growing strings or pushing items one at a time in a loop shifts following bytes on every step. Use batch and direct fixed-slot helpers to avoid repeated shifting:

- **Direct disjoint slot edits (`get_disjoint_mut`)** - On `FlatList<T: Fixed>` and `FlatMap<K, V: Fixed>`, call `get_disjoint_mut([..])` directly on the mutable handle to update several slots at once (`slot.set(slot.get() + delta)`) with zero `unsafe`.
- **Single-pass batch appends (`extend`)** - `list.extend(&[10, 20, 30])` appends a slice of `T: Fixed` in one splice instead of looping `push`.
- **Batch sorted map updates (`extend_sorted`, `remove_sorted`)** - Merge or remove sorted slices of fixed `(K, V)` entries on `FlatMap` in one pass via Verus-verified `blubber_core::map_ops`.
- **Whole-field replacement (`set_<field>`)** - Replace an entire list or map field in one splice (`acct.set_values(&[100, 200])?`) instead of deleting and re-inserting item by item.
- **Order-insensitive removal (`swap_remove`)** - Remove from a `FlatList<T: Fixed>` in `O(1)` by moving the last element into the removed slot.

See [`docs/recipes.md#edit-disjoint-slots-and-batch-updates`](recipes.md#edit-disjoint-slots-and-batch-updates) for examples.

## Budget growth and memory

Use `Grow::None` when edits won't outgrow existing spare capacity: Blubber skips both `resize` and the `Rent::get()` syscall completely. Use `Grow::Spare { bytes, payer }` with the collection headroom helpers (`FlatList::push_bytes`, `ChunkedList::push_bytes`, `FlatMap::insert_bytes`, `PagedMap::insert_bytes`, `Str::delta_bytes`) when an edit may grow: Blubber checks `data_len - used_len` and skips both `resize` and `Rent::get()` whenever existing spare capacity covers `bytes`.

Solana caps an account at 10 MiB and growth at 10,240 bytes per invocation, plus a shared per-transaction growth cap. Full-account scans and large shifts can hit the default 200,000 CU per-instruction limit or the 1,400,000 CU per-transaction cap well before an account reaches 10 MiB. Cap collection sizes or shard across bounded Program Derived Addresses (PDAs) before approaching those limits.

Blubber's on-chain core and Pinocchio adapter allocate no heap memory and run under `blubber::entrypoint!` (`no_allocator!()`), so growth is always explicit.

An SBF call frame is limited to 4,096 bytes of stack space, and `cargo build-sbf` only prints a warning when a function exceeds it. Treat stack warnings in your build log as failures. Inside this repository, `python3 scripts/verify.py sbf` enforces a 3,840-byte stack frame ceiling on both SBF v3 and v0 (plus a deliberate stack-overflow check and a caller built with `lto = "thin"`).

Blubber's measured SBF frame sizes use `[profile.release]` with `lto = "fat"`, `codegen-units = 1` and `overflow-checks = true`. Other profiles can change both frame sizes and CU.

## Find the numbers

Each benchmark page answers one question:

- [`benchmarks/CU.md`](../benchmarks/CU.md) and [`#read-a-row`](../benchmarks/CU.md#read-a-row) explain the SBF v3 budgets, archived v0.4 scaling fixtures, runtime memory profiles and CSV columns.
- [`benchmarks/TRAVERSAL.md#ordinary-caller-costs`](../benchmarks/TRAVERSAL.md#ordinary-caller-costs) records archived v0.4 per-item CU slopes and temporary staging heap peaks.
- [`benchmarks/COMPARE.md#method`](../benchmarks/COMPARE.md#method) covers the cross-library benchmark setup and v0.6.0 comparison tables across 15 libraries.
- [`benchmarks/compare/GAPS.md#gaps-within-the-same-load-policy`](../benchmarks/compare/GAPS.md#gaps-within-the-same-load-policy) lists every case from the v0.6.0 comparison where another library beat Blubber by more than 1.5x under comparable load policies.
