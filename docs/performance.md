# Performance guide

## Measure the whole handler

Solana meters program work in **compute units (CU)**. Always measure the whole instruction in your own handler instead of copying a delta from a table. Match your target Solana on-chain bytecode architecture (SBF v3 or v0), collection size, key prefix (how many leading bytes map keys share), load policy (checked vs unchecked) and growth path.

- **Whole CU** - Total cost of the instruction, including setup, loading, editing and commit.
- **Idle** - A control run that sets up and finishes without the operation.
- **Delta** - Whole CU minus idle. An idle baseline can already include a checked scan or an account resize depending on the dataset.

SBF v3 is the primary target. SBF v0 CU measurements sit beside them in [`benchmarks/COMPARE.md`](../benchmarks/COMPARE.md) and [`benchmarks/CU.md`](../benchmarks/CU.md), while [`benchmarks/budgets.toml`](../benchmarks/budgets.toml) locks v3 CU ceilings plus v3 and v0 stack and compiled code-size (`.text`) limits. For choosing checked versus unchecked loads, see [`docs/trust-model.md#choose-a-load`](trust-model.md#choose-a-load).

## Read one item or many

Fixed-width fields where every bit pattern is valid (integers, `Address`, `[u16; 4]`) read directly from the front of the account at compile-time offsets without running a validation pass. Variable fields (`get`, `iter`) return a `Result` on bad bytes instead of panicking; `get` returns `Ok(None)` when a key or index is absent.

- Call `get` when you need only a few items, because scanning the whole collection pays for entries you never touch. Single-item lookups, inserts and removals can still cost more CU in Blubber than in fixed-slot libraries; see [`benchmarks/compare/GAPS.md#gaps-within-the-same-load-policy`](../benchmarks/compare/GAPS.md#gaps-within-the-same-load-policy).
- When you have the full account bytes (`>= used_len`), know only Blubber has written to the account under this schema, and only need fixed header fields, call `T::read_unchecked` (or `pinocchio::read_unchecked`) to skip scanning variable collections. For truncated RPC `dataSlice` fixed-prefix bytes, call `T::load_fixed_prefix` instead.
- On `ListRef<u8>`, call `as_slice` to read the raw byte payload directly.
- When you need every value in a map whose values implement `Fixed` and don't need the keys, call `values` to skip decoding keys.
- For a `List<Str>` or `Map<K, Str>`, use `iter_batched` when walking the whole collection; stick to `get` or `iter` when you stop early.

## Replace many values

Growing strings or pushing items one at a time in a loop shifts following bytes on every step. Use batch and direct fixed-slot helpers to avoid repeated shifting:

- **Direct slot access (`fixed_mut()`)** - Open `fixed_mut()` on any `List<T: Fixed>` or `Map<K, V: Fixed>` to read, update (`FixedCell::update`), or borrow several slots together (`get_disjoint_mut([..])`) without repeating the lookup path from the root. Drop `fixed_mut()` before any resizing edit.
- **Single-pass batch appends (`extend`, `insert_slice`)** - Append a slice `&[T]` of `T: Fixed` to a list in one shift instead of pushing item by item.
- **Whole-collection rewrite (`replace`)** - Replace every item in a `List<T>` or `Map<K, V>` in a single splice instead of deleting and re-inserting one by one.
- **Safe map `upsert`** - Update or insert a fixed map value in one call without double-searching the map (updates a stack copy first and writes only on `Ok`).
- **Order-insensitive removal (`swap_remove`)** - Remove from a `List<T: Fixed>` in `O(1)` by swapping in the last element instead of shifting the tail.

See [`docs/recipes.md#edit-disjoint-slots-and-batch-updates`](recipes.md#edit-disjoint-slots-and-batch-updates) for examples.

## Budget growth and memory

Use `Grow::None` when edits won't outgrow existing spare capacity: Blubber skips both `resize` and the `Rent::get()` syscall completely. Use `Grow::Spare { bytes, payer }` when an edit may grow: Blubber reads `used_len` from the header and skips both `resize` and `Rent::get()` whenever existing spare capacity already covers `bytes`.

Solana caps an account at 10 MiB and growth at 10,240 bytes per invocation, plus a shared per-transaction growth cap. Full-account scans and large shifts can hit the default 200,000 CU per-instruction limit or the 1,400,000 CU per-transaction cap well before an account reaches 10 MiB. Cap collection sizes or shard across bounded Program Derived Addresses (PDAs) before approaching those limits.

Blubber's on-chain core and Pinocchio adapter allocate no heap memory and run under Pinocchio's `no_allocator!()` (no on-chain heap allocator), so growth is always explicit (`Grow::None` or `Grow::Spare`).

An SBF call frame is limited to 4,096 bytes of stack space, and `cargo build-sbf` only prints a warning when a function exceeds it. Treat stack warnings in your build log as failures. Inside this repository, `python3 scripts/verify.py sbf` checks compiled stack frame sizes on SBF v3 and v0 against a 3,840-byte ceiling (plus a deliberate stack-overflow check and a caller built with `lto = "thin"`).

Blubber's measured SBF frame sizes and CU tables use `[profile.release]` with `lto = "fat"`, `codegen-units = 1` and `overflow-checks = true`. Other profiles can change both frame sizes and CU.

## Find the numbers

Each benchmark page answers one question:

- [`benchmarks/CU.md`](../benchmarks/CU.md) and [`#read-a-row`](../benchmarks/CU.md#read-a-row) explain the v0.5 SBF v3 budgets, archived v0.4 scaling fixtures, runtime memory profiles and CSV columns.
- [`benchmarks/TRAVERSAL.md#ordinary-caller-costs`](../benchmarks/TRAVERSAL.md#ordinary-caller-costs) records archived v0.4 per-item CU slopes and temporary staging heap peaks.
- [`benchmarks/COMPARE.md#method`](../benchmarks/COMPARE.md#method) covers the cross-library benchmark setup and the receipt recording compiler and ELF hashes.
- [`benchmarks/compare/GAPS.md#gaps-within-the-same-load-policy`](../benchmarks/compare/GAPS.md#gaps-within-the-same-load-policy) lists every case where another library beats Blubber by more than 1.5x under comparable load policies.
