# Compute-unit budgets

This page documents Blubber `0.8.0`'s 22 SBF v3 compute-unit (CU) regression ceilings in [`benchmarks/budgets.toml`](budgets.toml) and the Solana budgeting rules for sizing handlers. For cross-library numbers across 11 peer Solana libraries, see [`benchmarks/COMPARE.md`](COMPARE.md); for choosing between lazy open and explicit `verify`, see [`docs/trust-model.md#choose-an-open-mode`](../docs/trust-model.md#choose-an-open-mode).

## v0.8.0 headline budgets (SBF v3)

Measured by the `compute_units` bench on Mollusk 0.17.1 (Agave 4.4.1, platform-tools v1.53). Each ceiling in [`benchmarks/budgets.toml`](budgets.toml) is enforced at +5% above measured whole CU (rounded up):

| Scenario | Measured whole CU | Budget ceiling |
|---|---:|---:|
| `scalar` | 116 | 122 |
| `string_same8` | 220 | 231 |
| `string_grow32` | 464 | 488 |
| `string_shrink1` | 333 | 350 |
| `list100_push` | 540 | 567 |
| `pubkey100_append` | 738 | 775 |
| `pubkey100_middle` | 811 | 852 |
| `pubkey100_front` | 838 | 880 |
| `pubkey100_common_prefix` | 894 | 939 |
| `validated_scalar` | 136 | 143 |
| `validated_string_same8` | 296 | 311 |
| `map1000_fixed_mut_get_set` | 314 | 330 |
| `map1000_disjoint3` | 831 | 873 |
| `list1000_swap_remove_mid` | 397 | 417 |
| `list1000_fixed_mut_set` | 191 | 201 |
| `list1000_extend16` | 523 | 550 |
| `prefix1000_read_unchecked` | 254 | 267 |
| `pda_shard_insert_256` | 851 | 894 |
| `grow_spare_prepaid_same` | 430 | 452 |
| `grow_spare_topup_200` | 2,045 | 2,148 |
| `trim_refund_64` | 489 | 514 |
| `tour` | 71,544 | 75,122 |

## Budgeting your handler

- **Whole, idle and delta CU:** **Whole CU** is the total instruction cost (setup, open, edit and commit). **Idle** is a matching control run without the operation, and **Delta** is whole CU minus idle. Compare deltas only when both runs use the same open mode, because subtracting a lazy idle from a verified run leaves the validation scan inside the delta.
- **Account size, growth and CU caps:** Solana caps an account at **10 MiB** and per-invocation growth at **10,240 bytes**, plus a shared per-transaction growth cap. Full-account scans and large shifts can hit the default **200,000 CU** per-instruction limit or **1,400,000 CU** per-transaction cap well before 10 MiB; cap collection sizes or shard across bounded PDAs.
- **SBF 4 KiB stack limit:** An SBF call frame is limited to **4,096 bytes** of stack space, and `cargo build-sbf` only prints a warning when a function exceeds it, so treat stack warnings as failures. `python3 scripts/verify.py sbf` inspects unstripped `.stack_sizes` and enforces a **3,840-byte** ceiling on both SBF v3 and v0.
- **Release profile sensitivity:** Measured SBF frame sizes and CU use `[profile.release]` with `lto = "fat"`, `codegen-units = 1` and `overflow-checks = true`; other profiles (such as thin LTO or higher `codegen-units`) can change both stack frames and CU.

## Reproduce

Run `python3 scripts/verify.py sbf` (`python3 scripts/verify.py sbf smoke` for a quick check) from the repository root. It verifies the SBF toolchain, builds the v3 and v0 ELFs, checks `.stack_sizes <= 3,840 B` and `.text` caps, runs the negative stack-overflow and thin-LTO checks, executes all 8 Mollusk SBF v3 runtime suites, and enforces all 22 CU ceilings in [`benchmarks/budgets.toml`](budgets.toml).

Once `verify.py sbf` has populated `target/verify-sbf-v3`, run the `compute_units` benchmark directly:

```bash
SBF_OUT_DIR="$PWD/target/verify-sbf-v3" cargo +1.100.0 bench -p blubber-mollusk --bench compute_units --locked
```

Measurements use Mollusk 0.17.1 (Agave 4.4.1) with `all_enabled()` runtime features and the default rent rate of 6,960 lamports/byte. A one-time check at mainnet slot 473,099,816 (all 51 Agave 4.4.1 features, `pending` inactive) produced identical CU to `all_enabled()` on both v0 and v3, and a 5,080 lamports/byte check changed only funding/refund lamports with zero CU difference.
