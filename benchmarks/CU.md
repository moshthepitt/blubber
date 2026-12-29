# Compute-unit budgets

This page documents Blubber `0.6.0`'s 22 SBF v3 compute-unit (CU) regression ceilings in [`benchmarks/budgets.toml`](budgets.toml) and the Solana budgeting rules for sizing handlers. For cross-library numbers across 15 Solana crates, see [`benchmarks/COMPARE.md`](COMPARE.md); for choosing between lazy, path-checked and verified open modes, see [`docs/trust-model.md#choose-an-open-mode`](../docs/trust-model.md#choose-an-open-mode).

## v0.6.0 headline budgets (SBF v3)

Measured by the `compute_units` bench on Mollusk 0.17.1 (Agave 4.4.1, platform-tools v1.53). Each ceiling in [`benchmarks/budgets.toml`](budgets.toml) is enforced at +5% above measured whole CU (rounded up):

| Scenario | Measured whole CU | Budget ceiling |
|---|---:|---:|
| `scalar` | 108 | 114 |
| `string_same8` | 225 | 237 |
| `string_grow32` | 560 | 588 |
| `string_shrink1` | 268 | 282 |
| `list100_push` | 630 | 662 |
| `pubkey100_append` | 890 | 935 |
| `pubkey100_middle` | 1,582 | 1,662 |
| `pubkey100_front` | 2,062 | 2,166 |
| `pubkey100_common_prefix` | 1,642 | 1,725 |
| `validated_scalar` | 107 | 113 |
| `validated_string_same8` | 289 | 304 |
| `map1000_fixed_mut_get_set` | 311 | 327 |
| `map1000_disjoint3` | 910 | 956 |
| `list1000_swap_remove_mid` | 353 | 371 |
| `list1000_fixed_mut_set` | 172 | 181 |
| `list1000_extend16` | 599 | 629 |
| `prefix1000_read_unchecked` | 254 | 267 |
| `pda_shard_insert_256` | 2,299 | 2,414 |
| `grow_spare_prepaid_same` | 365 | 384 |
| `grow_spare_topup_200` | 1,960 | 2,058 |
| `trim_refund_64` | 350 | 368 |
| `tour` | 54,443 | 57,166 |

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
