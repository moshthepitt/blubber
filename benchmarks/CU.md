# Compute-unit datasets

This page documents two sets of Solana compute-unit (CU) data: the current **v0.5.0** headline SBF v3 budgets enforced in [`benchmarks/budgets.toml`](budgets.toml), and the archived **v0.4** baseline CSV series under `benchmarks/data/*.csv`. SBF is Solana's on-chain build target; v3 is the primary architecture and v0 stays supported alongside it.

Take the `map_fixed_n1000_lookup_hit_front_plain` row in [`benchmarks/data/scaling-v0.csv`](data/scaling-v0.csv) as a sample v0.4 CSV row. It looks up an ordinary distinct key (not a shared-prefix key) near the front of a fixed-value map on SBF v0 and takes 706 CU for the whole instruction.

A measurement's scope depends on the workload, the caller and the run setup, so check the column rules below before comparing rows. For narrative summaries, see [`docs/performance.md#find-the-numbers`](../docs/performance.md#find-the-numbers). For cross-library methods, see [`benchmarks/COMPARE.md#method`](COMPARE.md#method). For historical caller-side map rewrites, see [`benchmarks/TRAVERSAL.md#ordinary-caller-costs`](TRAVERSAL.md#ordinary-caller-costs).

## v0.5.0 headline budgets (SBF v3)

These 22 whole-instruction SBF v3 measurements come from the v0.5.0 `compute_units` bench on Mollusk 0.17.1 (Agave 4.4.1). Each row is enforced as a regression ceiling (5% above measured CU, rounded up) in [`benchmarks/budgets.toml`](budgets.toml).

| Scenario | Measured whole CU | Budget ceiling |
|---|---:|---:|
| `scalar` | 97 | 102 |
| `string_same8` | 546 | 574 |
| `string_grow32` | 825 | 867 |
| `string_shrink1` | 546 | 574 |
| `list100_push` | 942 | 990 |
| `pubkey100_append` | 1,762 | 1,851 |
| `pubkey100_middle` | 1,908 | 2,004 |
| `pubkey100_front` | 2,079 | 2,183 |
| `pubkey100_common_prefix` | 1,908 | 2,004 |
| `validated_scalar` | 355 | 373 |
| `validated_string_same8` | 690 | 725 |
| `map1000_fixed_mut_get_set` | 462 | 486 |
| `map1000_disjoint3` | 2,974 | 3,123 |
| `list1000_swap_remove_mid` | 608 | 639 |
| `list1000_fixed_mut_set` | 283 | 298 |
| `list1000_extend16` | 960 | 1,008 |
| `prefix1000_read_unchecked` | 248 | 261 |
| `pda_shard_insert_256` | 2,168 | 2,277 |
| `grow_spare_prepaid_same` | 718 | 754 |
| `grow_spare_topup_200` | 2,234 | 2,346 |
| `trim_refund_64` | 369 | 388 |
| `tour` | 73,095 | 76,750 |

## Choose a dataset (archived v0.4 baseline series)

Each family has a v0 and a v3 CSV under `benchmarks/data/`:

- **Scaling** - [`benchmarks/data/scaling-v0.csv`](data/scaling-v0.csv) and [`benchmarks/data/scaling-v3.csv`](data/scaling-v3.csv) measure collections across size and depth. Search for a scenario name such as `map_fixed_n1000_lookup_hit_front_plain` to find its row.
- **Lease** - [`benchmarks/data/lease-v0.csv`](data/lease-v0.csv) and [`benchmarks/data/lease-v3.csv`](data/lease-v3.csv) measure headroom, account growth and rent settlement.
- **Extended** - [`benchmarks/data/extended-v0.csv`](data/extended-v0.csv) and [`benchmarks/data/extended-v3.csv`](data/extended-v3.csv) measure allocator choices, checked mutable paths, `ref_methods` and `to_owned`.
- **Runtime** - [`benchmarks/data/runtime-v0.csv`](data/runtime-v0.csv) and [`benchmarks/data/runtime-v3.csv`](data/runtime-v3.csv) measure invocation, transaction, sequence and scalar runs, including expected errors.

## Read a row

CU is Solana's runtime work measure. Whole CU is the instruction total. Idle is a matching setup-and-finish control run, and delta subtracts idle from whole CU. Check the baseline policy before comparing deltas, because subtracting an idle with a different opening or validation policy leaves that extra work in the delta:

- Scaling CSVs pick a read, checked read or mutable idle for the operation family and require the baseline to keep the starting bytes unchanged.
- Lease CSVs use the `same` action with matching headroom, funding, refund and reservation settings.
- Extended CSVs use a lazy idle for checked mutable rows, so their delta includes validation. The `ref_methods` and `to_owned` rows use checked idles.
- Runtime CSVs report whole CU only and have no idle or delta columns.

Diagnostic phase columns come from separately built calibrated markers. Use them to see where time goes inside an operation, not as uninstrumented instruction totals. In those columns, `moved_bytes` counts relocated byte ranges, and `ends` counts visited offset-table entries including unchanged ones.

Capacity is available storage. Used length covers the header and live payload. Spare is the physical space beyond used length, so storage and raw-lease physical byte columns include spare while used-byte columns do not. Depth counts schema nodes from root to leaf.

Lease CSVs also record opened and peak bytes, mid-edit resizes, zeroing, funding CPIs, top-ups, refunds, probe and resize counts, and allocator overhead. Heap is dynamic memory, and OOM means a run ran out of heap. Extended CSVs record the allocator policy.

Runtime CSVs record scope, expected results, and before-and-after bytes and lamports. Solana caps account growth at the 10 MiB account limit, the 10,240-byte per-invocation limit and shared transaction limits, so a local growth request can receive less room. On Solana runtime rent errors, the account columns show the state the harness returned. Profile 0 copies account data, profile 1 uses Solana's SIMD-0460 account copy path, and profile 2 uses direct mapping, which maps account data straight into guest memory without copying.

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

## Reproduce

Run `bash scripts/reproduce.sh sbf` (`bash scripts/reproduce.sh sbf smoke` for a quick check), or `python3 scripts/verify.py sbf`, from the repository root. The command verifies the SBF toolchain, builds the v3 and v0 ELFs, checks `.stack_sizes <= 3,840 B` and `.text` caps, and runs the negative stack-overflow and thin-LTO build checks. It then executes the Mollusk SBF v3 test suites and enforces all 22 headline SBF v3 CU budgets in [`benchmarks/budgets.toml`](budgets.toml).

Once `verify.py sbf` has populated `target/verify-sbf-v3`, you can run the `compute_units` Mollusk benchmark directly:

```bash
SBF_OUT_DIR="$PWD/target/verify-sbf-v3" cargo +1.100.0 bench -p blubber-mollusk --bench compute_units --locked
```

Primary measurements run on Mollusk 0.17.1 (Agave 4.4.1) with `all_enabled()` runtime features and the default rent rate of 6,960 lamports per byte. A one-time check on 2026-11-23 at mainnet slot 473,099,816 ([`mainnet-features-2026-11-23.tsv`](data/mainnet-features-2026-11-23.tsv), all 51 Agave 4.4.1 runtime features, `pending` inactive) produced identical CU to `all_enabled()` on both v0 and v3. A comparison run at 5,080 lamports per byte changed funding and refund lamports proportionally with zero CU difference.
