# Compute-unit datasets

Take the `map_fixed_n1000_lookup_hit_front_plain` row in [`benchmarks/data/scaling-v0.csv`](data/scaling-v0.csv). It probes a plain key near the front of a fixed-value map on SBF v0 and takes 706 CU for the whole instruction. SBF is Solana's on-chain build target, and v0 and v3 are two SBF binary architectures.

A measurement's scope depends on the workload, the caller and the run setup, so check the column rules below before comparing rows. For narrative summaries, see [`docs/performance.md#find-the-numbers`](../docs/performance.md#find-the-numbers). For cross-library methods, see [`benchmarks/COMPARE.md#method`](COMPARE.md#method). For caller-side map rewrites, see [`benchmarks/TRAVERSAL.md#ordinary-caller-costs`](TRAVERSAL.md#ordinary-caller-costs).

## Choose a dataset

Each family has a v0 and a v3 CSV under `benchmarks/data/`:

- **Scaling** - [`benchmarks/data/scaling-v0.csv`](data/scaling-v0.csv) and [`benchmarks/data/scaling-v3.csv`](data/scaling-v3.csv) measure collections across size and depth. Search for a scenario name such as `map_fixed_n1000_lookup_hit_front_plain` to find its row.
- **Lease** - [`benchmarks/data/lease-v0.csv`](data/lease-v0.csv) and [`benchmarks/data/lease-v3.csv`](data/lease-v3.csv) measure headroom, account growth and rent settlement.
- **Extended** - [`benchmarks/data/extended-v0.csv`](data/extended-v0.csv) and [`benchmarks/data/extended-v3.csv`](data/extended-v3.csv) measure allocator choices, checked mutable paths, `ref_methods` and `to_owned`.
- **Runtime** - [`benchmarks/data/runtime-v0.csv`](data/runtime-v0.csv) and [`benchmarks/data/runtime-v3.csv`](data/runtime-v3.csv) measure invocation, transaction, sequence and scalar runs, including expected errors.

## Read a row

CU is the runtime work measure. Whole CU is the instruction total. Idle is a matching setup-and-finish control run, and delta subtracts idle from whole CU. Check the baseline policy before comparing deltas, because subtracting an idle with a different opening or validation policy leaves that extra work in the delta:

- Scaling CSVs pick a read, checked read or mutable idle for the operation family and require the baseline to preserve the starting bytes.
- Lease CSVs use the `same` action with matching headroom, funding, refund and reservation settings.
- Extended CSVs use a lazy idle for checked mutable rows, so their delta includes validation. The `ref_methods` and `to_owned` rows use checked idles.
- Runtime CSVs report whole CU only and have no idle or delta columns.

Diagnostic phase columns come from separately built calibrated markers. Use them to see where time goes inside an operation, because they are not uninstrumented instruction totals. In those columns, `moved_bytes` counts relocated byte ranges, and `ends` counts visited directory end offsets including unchanged ones.

Capacity is available storage. Used length covers the header and live payload. Spare is the physical space beyond used length, so storage and raw-lease physical byte columns include spare while used-byte columns do not. Depth counts schema nodes from root to leaf.

Lease CSVs also record opened and peak bytes, mid-edit resizes, zeroing, funding CPIs, top-ups, refunds, probe and resize counts, and allocator overhead. Heap is dynamic memory, and OOM means a run exhausted it. Extended CSVs record the allocator policy.

Runtime CSVs record scope, expected results, and before-and-after bytes and lamports. Solana caps account growth at the 10 MiB account limit, the 10,240-byte per-invocation limit and shared transaction limits, so a local headroom request can receive less room. On bank rent errors, the account columns show the state the harness returned. Profile 0 copies account data, profile 1 uses Solana's SIMD-0460 account copy path, and profile 2 uses direct mapping. Direct mapping maps account data straight into guest memory without copying.

## Sample rows

| SBF | Scenario | Whole CU | Idle CU | Delta CU |
|---|---|---|---|---|
| v0 | `list_fixed_n10_validate_all_plain` | 484 | 223 | 261 |
| v3 | `list_fixed_n10_validate_all_plain` | 480 | 219 | 261 |
| v0 | `map_fixed_n1000_lookup_hit_front_plain` | 706 | 227 | 479 |
| v3 | `map_fixed_n1000_lookup_hit_front_plain` | 702 | 223 | 479 |
| v0 | `lease_n1000_UpTo32_grow8_prepaid` | 821 | 548 | 273 |
| v3 | `lease_n1000_UpTo32_grow8_prepaid` | 819 | 546 | 273 |
| v0 | `list_fixed_n1_get_mut_front_plain_no_alloc` | 1,606 | 275 | 1,331 |
| v3 | `list_fixed_n1_get_mut_front_plain_no_alloc` | 1,602 | 271 | 1,331 |
| v0 | `fresh_windows_profile2` | 1,150 | n/a | n/a |
| v3 | `fresh_windows_profile2` | 1,144 | n/a | n/a |

## v0.4.1 primitive budgets (N = 1,000, SBF v3)

These 12 whole-instruction SBF v3 measurements come from the 0.4.1 `compute_units` bench on Mollusk 0.17.1 (Agave 4.4.1). Each row is enforced as a regression ceiling in [`benchmarks/budgets.toml`](budgets.toml). The earlier `benchmarks/data/*.csv` datasets (`scaling`, `lease`, `extended` and `runtime`) remain the v0.4 baseline series.

| Scenario | Measured whole CU | Budget ceiling | Account bytes (before -> after) |
|---|---:|---:|---|
| `map1000_extend_sorted_k1` | 2,443 | 2,700 | `16,016 -> 16,032 B` |
| `map1000_remove_sorted_k1` | 1,969 | 2,200 | `16,016 -> 16,016 B` |
| `map1000_extend_sorted_empty` | 768 | 850 | `16,016 -> 16,016 B` |
| `map1000_remove_sorted_empty` | 751 | 850 | `16,016 -> 16,016 B` |
| `map1000_pop_last_n10` | 743 | 850 | `16,016 -> 16,016 B` |
| `map1000_pop_first_n10` | 839 | 950 | `16,016 -> 16,016 B` |
| `map1000_fixed_mut_get_set` | 877 | 1,000 | `16,016 -> 16,016 B` |
| `list1000_swap_remove_mid` | 784 | 900 | `8,016 -> 8,016 B` |
| `list1000_fixed_mut_set` | 202 | 250 | `8,016 -> 8,016 B` |
| `prefix1000_load_fixed` | 189 | 250 | `16,024 -> 16,024 B` |
| `str64_as_str_mut` | 1,407 | 1,550 | `76 -> 76 B` |
| `multimap1000_remove_sorted_k1` | 4,884 | 5,400 | `16,056 -> 16,056 B` |

## Reproduce

Run `bash scripts/reproduce.sh sbf` (`bash scripts/reproduce.sh sbf smoke` for a quick check), or `python3 scripts/verify.py sbf`, from the repository root. The command verifies the SBF toolchain, builds the v3 and v0 ELFs, checks `.stack_sizes <= 3,840 B` and `.text` caps, and runs the negative stack-overflow and thin-LTO build checks. It then executes the Mollusk SBF v3 test suites and enforces all 33 headline SBF v3 CU budgets in [`benchmarks/budgets.toml`](budgets.toml).

Once `verify.py sbf` has populated `target/verify-sbf-v3`, you can run the `compute_units` Mollusk benchmark directly:

```bash
SBF_OUT_DIR="$PWD/target/verify-sbf-v3" cargo +1.100.0 bench -p blubber-mollusk --bench compute_units --locked
```

Optional environment variables narrow or adjust that run: `BLUBBER_VALIDATION_ONLY=1`, `BLUBBER_FEATURE_PROFILE=mainnet`, and `BLUBBER_RENT_LAMPORTS_PER_BYTE=5080`. To build and run the separate traversal and mixed-operation benchmarks, see [`benchmarks/TRAVERSAL.md#check-the-evidence-and-reproduce`](TRAVERSAL.md#check-the-evidence-and-reproduce).

Primary measurements run on Mollusk 0.17.1 (Agave 4.4.1) with `all_enabled()` runtime features and the default rent rate of 6,960 lamports per byte. A one-time check on 2026-11-23 at mainnet slot 473,099,816 ([`mainnet-features-2026-11-23.tsv`](data/mainnet-features-2026-11-23.tsv), all 51 Agave 4.4.1 runtime features, `pending` inactive) produced identical CU to `all_enabled()` on both v0 and v3. A comparison run at 5,080 lamports per byte changed funding and refund lamports proportionally with zero CU difference.
