# Comparison gaps

Several single-item lookups, inserts and removals cost more with Blubber than with the fastest other library. At 1,000 items, lazy Blubber leads on 3 of 18 operations and trails on 15 on both SBF v3 and SBF v0. Which library is fastest depends on the operation and setup. I plan to make single lookups cheaper; see [`README.md#what-is-missing-and-next`](../../README.md#what-is-missing-and-next).

All rows report whole CU, the total runtime work for the instruction. The comparison checks lazy and checked Blubber at 100 and 1,000 entries against successful non-Blubber runs with the same architecture, workload, size and operation. It lists only rows strictly above 1.5x the fastest successful peer in each comparison group. Raw rows are in [`results/all.csv`](results/all.csv), the run receipt is in [`results/receipt.json`](results/receipt.json), and the package inventory is in [`../COMPARE.md#source-inventory`](../COMPARE.md#source-inventory).

## Load policy

A lazy load checks the account header up front and checks fields as you read them. A checked load scans all used bytes before returning a view or calling your edit callback. The comparison assigns each library a lazy, validated or fixed class per operation. It makes exceptions for some `u64` list operations because `u64` has no invalid bit patterns, and for full string-list reads that already check every boundary and string. See [`../COMPARE.md#load-policy-and-scope`](../COMPARE.md#load-policy-and-scope), [`SPEC.md#loads-and-writer-history`](../../SPEC.md#loads-and-writer-history) and [`ASSURANCE.md#trust-boundaries`](../../ASSURANCE.md#trust-boundaries).

## Gaps within the same load policy

A sorted map stores keys in one canonical order so lookups can search in place. Inserting one fixed value into a map of 1,000 items on v0 takes 3,208 CU with lazy Blubber and 812 CU with Manifest (4.0x). Inserting one string takes 20,915 CU with lazy Blubber and 8,003 CU with Star Frame, which I helped build.

| Blubber row | Arch | Operation | n | Blubber CU | Best same-class CU | Ratio |
|---|---|---|---|---|---|---|
| Blubber lazy | v0 | List<u64> get_middle | 100 | 536 | Anchor slab 278 | 1.93x |
| Blubber lazy | v0 | List<u64> set_all | 100 | 1,466 | Wincode 682 | 2.15x |
| Blubber lazy | v0 | List<u64> push | 100 | 1,345 | Anchor slab 356 | 3.78x |
| Blubber lazy | v0 | List<u64> remove_front | 100 | 924 | Anchor slab 329 | 2.81x |
| Blubber lazy | v0 | List<u64> get_middle | 1000 | 536 | Anchor slab 278 | 1.93x |
| Blubber lazy | v0 | List<u64> set_all | 1000 | 6,866 | Wincode 4,282 | 1.60x |
| Blubber lazy | v0 | List<u64> push | 1000 | 1,345 | Anchor slab 356 | 3.78x |
| Blubber lazy | v0 | List<u64> remove_front | 1000 | 1,005 | Anchor slab 350 | 2.87x |
| Blubber lazy | v0 | Map<Address, u64> lookup | 100 | 669 | Zeropod 426 | 1.57x |
| Blubber lazy | v0 | Map<Address, u64> insert_middle | 100 | 2,658 | Manifest 755 | 3.52x |
| Blubber lazy | v0 | Map<Address, u64> remove | 100 | 1,853 | Star Frame 758 | 2.44x |
| Blubber lazy | v0 | Map<Address, u64> set_all | 100 | 1,472 | Wincode 744 | 1.98x |
| Blubber lazy | v0 | Map<Address, u64> lookup | 1000 | 669 | Zeropod 426 | 1.57x |
| Blubber lazy | v0 | Map<Address, u64> insert_middle | 1000 | 3,208 | Manifest 812 | 3.95x |
| Blubber lazy | v0 | Map<Address, u64> remove | 1000 | 2,129 | Star Frame 827 | 2.57x |
| Blubber lazy | v0 | List<Str> set_equal | 100 | 1,562 | Star Frame 847 | 1.84x |
| Blubber lazy | v0 | List<Str> grow_one | 100 | 3,432 | Star Frame 1,518 | 2.26x |
| Blubber lazy | v0 | List<Str> set_equal | 1000 | 1,562 | Star Frame 847 | 1.84x |
| Blubber lazy | v0 | List<Str> grow_one | 1000 | 8,000 | Star Frame 4,268 | 1.87x |
| Blubber lazy | v0 | Map<Address, Str> insert_middle | 100 | 5,800 | Star Frame 2,354 | 2.46x |
| Blubber lazy | v0 | Map<Address, Str> insert_middle | 1000 | 20,915 | Star Frame 8,003 | 2.61x |
| Blubber checked | v0 | List<u64> get_middle | 100 | 842 | Anchor slab 278 | 3.03x |
| Blubber checked | v0 | List<u64> set_all | 100 | 1,798 | Wincode 682 | 2.64x |
| Blubber checked | v0 | List<u64> push | 100 | 1,677 | Anchor slab 356 | 4.71x |
| Blubber checked | v0 | List<u64> remove_front | 100 | 1,266 | Anchor slab 329 | 3.85x |
| Blubber checked | v0 | List<u64> get_middle | 1000 | 842 | Anchor slab 278 | 3.03x |
| Blubber checked | v0 | List<u64> set_all | 1000 | 7,198 | Wincode 4,282 | 1.68x |
| Blubber checked | v0 | List<u64> push | 1000 | 1,677 | Anchor slab 356 | 4.71x |
| Blubber checked | v0 | List<u64> remove_front | 1000 | 1,346 | Anchor slab 350 | 3.85x |
| Blubber lazy | v3 | List<u64> get_middle | 100 | 533 | Anchor slab 278 | 1.92x |
| Blubber lazy | v3 | List<u64> set_all | 100 | 1,463 | Wincode 681 | 2.15x |
| Blubber lazy | v3 | List<u64> push | 100 | 1,339 | Anchor slab 356 | 3.76x |
| Blubber lazy | v3 | List<u64> remove_front | 100 | 911 | Anchor slab 329 | 2.77x |
| Blubber lazy | v3 | List<u64> get_middle | 1000 | 533 | Anchor slab 278 | 1.92x |
| Blubber lazy | v3 | List<u64> set_all | 1000 | 6,863 | Wincode 4,281 | 1.60x |
| Blubber lazy | v3 | List<u64> push | 1000 | 1,339 | Anchor slab 356 | 3.76x |
| Blubber lazy | v3 | List<u64> remove_front | 1000 | 996 | Anchor slab 350 | 2.85x |
| Blubber lazy | v3 | Map<Address, u64> lookup | 100 | 666 | Zeropod 425 | 1.57x |
| Blubber lazy | v3 | Map<Address, u64> insert_middle | 100 | 2,647 | Manifest 754 | 3.51x |
| Blubber lazy | v3 | Map<Address, u64> remove | 100 | 1,847 | Star Frame 758 | 2.44x |
| Blubber lazy | v3 | Map<Address, u64> set_all | 100 | 1,469 | Wincode 743 | 1.98x |
| Blubber lazy | v3 | Map<Address, u64> lookup | 1000 | 666 | Zeropod 425 | 1.57x |
| Blubber lazy | v3 | Map<Address, u64> insert_middle | 1000 | 3,200 | Manifest 811 | 3.95x |
| Blubber lazy | v3 | Map<Address, u64> remove | 1000 | 2,123 | Star Frame 827 | 2.57x |
| Blubber lazy | v3 | List<Str> set_equal | 100 | 1,557 | Star Frame 847 | 1.84x |
| Blubber lazy | v3 | List<Str> grow_one | 100 | 3,416 | Star Frame 1,518 | 2.25x |
| Blubber lazy | v3 | List<Str> set_equal | 1000 | 1,557 | Star Frame 847 | 1.84x |
| Blubber lazy | v3 | List<Str> grow_one | 1000 | 7,989 | Star Frame 4,268 | 1.87x |
| Blubber lazy | v3 | Map<Address, Str> insert_middle | 100 | 5,772 | Star Frame 2,354 | 2.45x |
| Blubber lazy | v3 | Map<Address, Str> insert_middle | 1000 | 20,898 | Star Frame 8,003 | 2.61x |
| Blubber checked | v3 | List<u64> get_middle | 100 | 839 | Anchor slab 278 | 3.02x |
| Blubber checked | v3 | List<u64> set_all | 100 | 1,795 | Wincode 681 | 2.64x |
| Blubber checked | v3 | List<u64> push | 100 | 1,671 | Anchor slab 356 | 4.69x |
| Blubber checked | v3 | List<u64> remove_front | 100 | 1,258 | Anchor slab 329 | 3.82x |
| Blubber checked | v3 | List<u64> get_middle | 1000 | 839 | Anchor slab 278 | 3.02x |
| Blubber checked | v3 | List<u64> set_all | 1000 | 7,195 | Wincode 4,281 | 1.68x |
| Blubber checked | v3 | List<u64> push | 1000 | 1,671 | Anchor slab 356 | 4.69x |
| Blubber checked | v3 | List<u64> remove_front | 1000 | 1,343 | Anchor slab 350 | 3.84x |

## Other load or storage policies

The second table lists faster peers outside the same class, such as fixed-capacity arrays or libraries with a different validation policy. They are context, not equivalent work.

| Blubber row | Arch | Operation | n | Blubber CU | Best context CU | Ratio |
|---|---|---|---|---|---|---|
| Blubber lazy | v0 | List<u64> get_middle | 100 | 536 | Bytemuck 286 | 1.87x |
| Blubber lazy | v0 | List<u64> set_all | 100 | 1,466 | Bytemuck 682 | 2.15x |
| Blubber lazy | v0 | List<u64> push | 100 | 1,345 | Bytemuck 289 | 4.65x |
| Blubber lazy | v0 | List<u64> remove_front | 100 | 924 | Bytemuck 305 | 3.03x |
| Blubber lazy | v0 | List<u64> get_middle | 1000 | 536 | Bytemuck 286 | 1.87x |
| Blubber lazy | v0 | List<u64> set_all | 1000 | 6,866 | Bytemuck 4,282 | 1.60x |
| Blubber lazy | v0 | List<u64> remove_front | 1000 | 1,005 | Bytemuck 326 | 3.08x |
| Blubber lazy | v0 | Map<Address, u64> insert_middle | 100 | 2,658 | Sokoban 671 | 3.96x |
| Blubber lazy | v0 | Map<Address, u64> remove | 100 | 1,853 | Critbit 886 | 2.09x |
| Blubber lazy | v0 | Map<Address, u64> remove | 1000 | 2,129 | Critbit 1,063 | 2.00x |
| Blubber checked | v0 | List<u64> get_middle | 100 | 842 | Bytemuck 286 | 2.94x |
| Blubber checked | v0 | List<u64> set_all | 100 | 1,798 | Bytemuck 682 | 2.64x |
| Blubber checked | v0 | List<u64> push | 100 | 1,677 | Bytemuck 289 | 5.80x |
| Blubber checked | v0 | List<u64> remove_front | 100 | 1,266 | Bytemuck 305 | 4.15x |
| Blubber checked | v0 | List<u64> get_middle | 1000 | 842 | Bytemuck 286 | 2.94x |
| Blubber checked | v0 | List<u64> set_all | 1000 | 7,198 | Bytemuck 4,282 | 1.68x |
| Blubber checked | v0 | List<u64> remove_front | 1000 | 1,346 | Bytemuck 326 | 4.13x |
| Blubber checked | v0 | Map<Address, u64> lookup | 100 | 3,197 | Zeropod 426 | 7.50x |
| Blubber checked | v0 | Map<Address, u64> insert_middle | 100 | 5,239 | Sokoban 671 | 7.81x |
| Blubber checked | v0 | Map<Address, u64> remove | 100 | 4,437 | Star Frame 758 | 5.85x |
| Blubber checked | v0 | Map<Address, u64> set_all | 100 | 4,053 | Wincode 744 | 5.45x |
| Blubber checked | v0 | Map<Address, u64> iterate_sum | 100 | 4,113 | Wincode 1,374 | 2.99x |
| Blubber checked | v0 | Map<Address, u64> lookup | 1000 | 22,097 | Zeropod 426 | 51.87x |
| Blubber checked | v0 | Map<Address, u64> insert_middle | 1000 | 24,689 | Manifest 812 | 30.41x |
| Blubber checked | v0 | Map<Address, u64> remove | 1000 | 23,613 | Star Frame 827 | 28.55x |
| Blubber checked | v0 | Map<Address, u64> set_all | 1000 | 26,553 | Wincode 4,344 | 6.11x |
| Blubber checked | v0 | Map<Address, u64> iterate_sum | 1000 | 32,013 | Wincode 10,374 | 3.09x |
| Blubber checked | v0 | List<Str> set_equal | 100 | 3,562 | Star Frame 847 | 4.21x |
| Blubber checked | v0 | List<Str> grow_one | 100 | 5,803 | Star Frame 1,518 | 3.82x |
| Blubber checked | v0 | List<Str> set_equal | 1000 | 16,162 | Star Frame 847 | 19.08x |
| Blubber checked | v0 | List<Str> grow_one | 1000 | 27,019 | Star Frame 4,268 | 6.33x |
| Blubber checked | v0 | Map<Address, Str> lookup | 100 | 5,211 | Star Frame 789 | 6.60x |
| Blubber checked | v0 | Map<Address, Str> insert_middle | 100 | 10,741 | Star Frame 2,354 | 4.56x |
| Blubber checked | v0 | Map<Address, Str> lookup | 1000 | 38,511 | Star Frame 843 | 45.68x |
| Blubber checked | v0 | Map<Address, Str> insert_middle | 1000 | 60,051 | Star Frame 8,003 | 7.50x |
| Blubber lazy | v3 | List<u64> get_middle | 100 | 533 | Bytemuck 285 | 1.87x |
| Blubber lazy | v3 | List<u64> set_all | 100 | 1,463 | Bytemuck 681 | 2.15x |
| Blubber lazy | v3 | List<u64> push | 100 | 1,339 | Bytemuck 288 | 4.65x |
| Blubber lazy | v3 | List<u64> remove_front | 100 | 911 | Bytemuck 304 | 3.00x |
| Blubber lazy | v3 | List<u64> get_middle | 1000 | 533 | Bytemuck 285 | 1.87x |
| Blubber lazy | v3 | List<u64> set_all | 1000 | 6,863 | Bytemuck 4,281 | 1.60x |
| Blubber lazy | v3 | List<u64> remove_front | 1000 | 996 | Bytemuck 325 | 3.06x |
| Blubber lazy | v3 | Map<Address, u64> insert_middle | 100 | 2,647 | Sokoban 670 | 3.95x |
| Blubber lazy | v3 | Map<Address, u64> remove | 100 | 1,847 | Critbit 885 | 2.09x |
| Blubber lazy | v3 | Map<Address, u64> remove | 1000 | 2,123 | Critbit 1,062 | 2.00x |
| Blubber checked | v3 | List<u64> get_middle | 100 | 839 | Bytemuck 285 | 2.94x |
| Blubber checked | v3 | List<u64> set_all | 100 | 1,795 | Bytemuck 681 | 2.64x |
| Blubber checked | v3 | List<u64> push | 100 | 1,671 | Bytemuck 288 | 5.80x |
| Blubber checked | v3 | List<u64> remove_front | 100 | 1,258 | Bytemuck 304 | 4.14x |
| Blubber checked | v3 | List<u64> get_middle | 1000 | 839 | Bytemuck 285 | 2.94x |
| Blubber checked | v3 | List<u64> set_all | 1000 | 7,195 | Bytemuck 4,281 | 1.68x |
| Blubber checked | v3 | List<u64> remove_front | 1000 | 1,343 | Bytemuck 325 | 4.13x |
| Blubber checked | v3 | Map<Address, u64> lookup | 100 | 3,194 | Zeropod 425 | 7.52x |
| Blubber checked | v3 | Map<Address, u64> insert_middle | 100 | 5,228 | Sokoban 670 | 7.80x |
| Blubber checked | v3 | Map<Address, u64> remove | 100 | 4,431 | Star Frame 758 | 5.85x |
| Blubber checked | v3 | Map<Address, u64> set_all | 100 | 4,050 | Wincode 743 | 5.45x |
| Blubber checked | v3 | Map<Address, u64> iterate_sum | 100 | 4,110 | Wincode 1,373 | 2.99x |
| Blubber checked | v3 | Map<Address, u64> lookup | 1000 | 22,094 | Zeropod 425 | 51.99x |
| Blubber checked | v3 | Map<Address, u64> insert_middle | 1000 | 24,681 | Manifest 811 | 30.43x |
| Blubber checked | v3 | Map<Address, u64> remove | 1000 | 23,607 | Star Frame 827 | 28.55x |
| Blubber checked | v3 | Map<Address, u64> set_all | 1000 | 26,550 | Wincode 4,343 | 6.11x |
| Blubber checked | v3 | Map<Address, u64> iterate_sum | 1000 | 32,010 | Wincode 10,373 | 3.09x |
| Blubber checked | v3 | List<Str> set_equal | 100 | 3,555 | Star Frame 847 | 4.20x |
| Blubber checked | v3 | List<Str> grow_one | 100 | 5,788 | Star Frame 1,518 | 3.81x |
| Blubber checked | v3 | List<Str> set_equal | 1000 | 16,155 | Star Frame 847 | 19.07x |
| Blubber checked | v3 | List<Str> grow_one | 1000 | 27,009 | Star Frame 4,268 | 6.33x |
| Blubber checked | v3 | Map<Address, Str> lookup | 100 | 5,206 | Star Frame 789 | 6.60x |
| Blubber checked | v3 | Map<Address, Str> insert_middle | 100 | 10,687 | Star Frame 2,354 | 4.54x |
| Blubber checked | v3 | Map<Address, Str> lookup | 1000 | 38,506 | Star Frame 843 | 45.68x |
| Blubber checked | v3 | Map<Address, Str> insert_middle | 1000 | 60,009 | Star Frame 8,003 | 7.50x |

## Enum workloads

To measure whole-instruction CU for enum workloads on SBF v3 from the repository root, build `compare-program` and `compare-star` with enum support and run `compare-harness` with `COMPARE_ENUMS=1`:

```bash
cargo-build-sbf --tools-version v1.53 --skip-tools-install --no-rustup-override --arch v3 \
  --manifest-path benchmarks/compare/program/Cargo.toml --sbf-out-dir target/compare-enums-v3 \
  --features enums,zeropod,pinapod -- --locked
cargo-build-sbf --tools-version v1.53 --skip-tools-install --no-rustup-override --arch v3 \
  --manifest-path benchmarks/compare/star/Cargo.toml --sbf-out-dir target/compare-enums-v3 \
  --features enums -- --locked

SBF_OUT_DIR=target/compare-enums-v3 COMPARE_ARCH=v3 COMPARE_ENUMS=1 \
  COMPARE_OUT=target/compare-v3-enums.json \
  cargo +1.100.0 run --manifest-path benchmarks/compare/Cargo.toml -p compare-harness \
  --features enums --release --locked
```

For SBF v0, pass `--arch v0`, `COMPARE_ARCH=v0` and a v0 output path. The harness checks the return value, exact account bytes and allocation length, and absence of CPI for each row.

| Shape | Read or match | Update | Switch |
|---|---|---|---|
| Variable | Sum the bytes of `Label("resting")` | Grow the label to `"replacement"` | Replace the label with the unit arm |
| Fixed width | Read the amount in `Bid(42)` | Replace it with `Bid(89)` | Replace it with `Ask(89)` |

Rows start from exact-size accounts with prepaid rent. The fixed arm payloads
both occupy eight bytes. Blubber uses a typed account header and lazy
authenticated loads. It requests compaction for the switch to the unit arm.
Star Frame uses native account wrappers and its unsized
enum API for both shapes. Zeropod uses validated borrowed reads and typed
root replacement with an owned replacement value. Borsh decodes the owned
enum and encodes the replacement on writes. PinaPod uses validated compact
enum reads and patches with a one-byte length prefix for the bounded label.

Star Frame's unsized enum and PinaPod's compact enum support unit arms and one
tuple payload per arm. A named record with multiple fields takes a separate
payload type in those APIs. PinaPod's fixed enum derive supports unit arms.
Its fixed-width result here uses equal-width payloads in a compact enum.
Borsh and Zeropod also use their general enum codecs for the fixed-width row.
Anchor slab's adapter in this workspace covers the fixed integer list.
