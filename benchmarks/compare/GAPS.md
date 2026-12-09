# Comparison gaps

Several single-item lookups, inserts and removals cost more with Blubber than with the fastest other library. At 1,000<!-- num:compare.gaps.large_entries --> items on SBF v0, lazy Blubber leads on 3<!-- num:cmp.v0.n1000.summary.other_wins --> of 18<!-- num:cmp.v0.n1000.summary.operations --> operations and trails on 15<!-- num:cmp.v0.n1000.summary.other_losses -->. Which library is fastest depends on the operation and the run setup. I plan to make single lookups cheaper; see [`README.md#roadmap`](../../README.md#roadmap).

All rows report whole CU, the total runtime work for the instruction. The comparison checks lazy and checked Blubber at 100<!-- num:compare.gaps.small_entries --> and 1,000<!-- num:compare.gaps.large_entries --> entries against successful non-Blubber runs with the same architecture, workload, size and operation. It lists only rows strictly above 1.5<!-- num:compare.gaps.threshold -->x the fastest successful peer in each comparison group. Raw rows are in [`results/all.csv`](results/all.csv), the run receipt is in [`results/receipt.json`](results/receipt.json), and the package inventory is in [`../COMPARE.md#source-inventory`](../COMPARE.md#source-inventory).

## Load policy

A lazy load checks the account header up front and checks fields as you read them. A checked load scans the whole used encoding before returning a view or calling your edit callback. The comparison assigns each library a lazy, validated or fixed class per operation. It makes exceptions for some `u64` list operations because `u64` has no invalid bit patterns, and for full string-list reads that already check every boundary and string. See [`../COMPARE.md#load-policy-and-scope`](../COMPARE.md#load-policy-and-scope), [`SPEC.md#loads-and-writer-history`](../../SPEC.md#loads-and-writer-history) and [`ASSURANCE.md#trust-boundaries`](../../ASSURANCE.md#trust-boundaries).

## Gaps within the same load policy

A sorted map stores keys in one canonical order so lookups can search in place. Inserting one fixed value into a map of 1,000<!-- num:compare.gaps.large_entries --> items on v0 takes 3,863<!-- num:cmp.v0.n1000.map_insert.lazy --> CU with lazy Blubber and 812<!-- num:cmp.v0.n1000.map_insert.manifest --> CU with Manifest (4.8<!-- num:cmp.v0.n1000.derived.map_insert_manifest_ratio -->x). Inserting one string takes 22,834<!-- num:cmp.v0.n1000.map_insert_string.lazy --> CU with lazy Blubber and 8,003<!-- num:cmp.v0.n1000.map_insert_string.star_frame --> CU with Star Frame, which I helped build.

<!-- gaps-same-class:start -->

| Blubber row | Arch | Operation | n | Blubber CU | Best same-class CU | Ratio |
|---|---|---|---|---|---|---|
| blubber_trusted | v0 | W1 get_middle | 100 | 546 | anchor_slab 278 | 1.96x |
| blubber_trusted | v0 | W1 set_all | 100 | 1,463 | wincode 682 | 2.15x |
| blubber_trusted | v0 | W1 push | 100 | 1,351 | anchor_slab 356 | 3.79x |
| blubber_trusted | v0 | W1 remove_front | 100 | 931 | anchor_slab 329 | 2.83x |
| blubber_trusted | v0 | W1 get_middle | 1000 | 546 | anchor_slab 278 | 1.96x |
| blubber_trusted | v0 | W1 set_all | 1000 | 6,863 | wincode 4,282 | 1.60x |
| blubber_trusted | v0 | W1 push | 1000 | 1,351 | anchor_slab 356 | 3.79x |
| blubber_trusted | v0 | W1 remove_front | 1000 | 1,270 | anchor_slab 350 | 3.63x |
| blubber_trusted | v0 | W2 lookup | 100 | 704 | zeropod 426 | 1.65x |
| blubber_trusted | v0 | W2 insert_middle | 100 | 2,630 | manifest 755 | 3.48x |
| blubber_trusted | v0 | W2 remove | 100 | 1,742 | Star Frame (maintainer co-builder) 758 | 2.30x |
| blubber_trusted | v0 | W2 set_all | 100 | 1,658 | wincode 744 | 2.23x |
| blubber_trusted | v0 | W2 iterate_sum | 100 | 2,205 | wincode 1,374 | 1.60x |
| blubber_trusted | v0 | W2 lookup | 1000 | 704 | zeropod 426 | 1.65x |
| blubber_trusted | v0 | W2 insert_middle | 1000 | 3,863 | manifest 812 | 4.76x |
| blubber_trusted | v0 | W2 remove | 1000 | 2,006 | Star Frame (maintainer co-builder) 827 | 2.43x |
| blubber_trusted | v0 | W2 iterate_sum | 1000 | 16,605 | wincode 10,374 | 1.60x |
| blubber_trusted | v0 | W3 set_equal | 100 | 2,339 | Star Frame (maintainer co-builder) 847 | 2.76x |
| blubber_trusted | v0 | W3 grow_one | 100 | 3,346 | Star Frame (maintainer co-builder) 1,518 | 2.20x |
| blubber_trusted | v0 | W3 set_equal | 1000 | 2,339 | Star Frame (maintainer co-builder) 847 | 2.76x |
| blubber_trusted | v0 | W3 grow_one | 1000 | 8,059 | Star Frame (maintainer co-builder) 4,268 | 1.89x |
| blubber_trusted | v0 | W4 insert_middle | 100 | 6,435 | Star Frame (maintainer co-builder) 2,354 | 2.73x |
| blubber_trusted | v0 | W4 insert_middle | 1000 | 22,834 | Star Frame (maintainer co-builder) 8,003 | 2.85x |
| blubber_checked | v0 | W1 get_middle | 100 | 836 | anchor_slab 278 | 3.01x |
| blubber_checked | v0 | W1 set_all | 100 | 1,792 | wincode 682 | 2.63x |
| blubber_checked | v0 | W1 push | 100 | 1,680 | anchor_slab 356 | 4.72x |
| blubber_checked | v0 | W1 remove_front | 100 | 1,275 | anchor_slab 329 | 3.88x |
| blubber_checked | v0 | W1 get_middle | 1000 | 836 | anchor_slab 278 | 3.01x |
| blubber_checked | v0 | W1 set_all | 1000 | 7,192 | wincode 4,282 | 1.68x |
| blubber_checked | v0 | W1 push | 1000 | 1,680 | anchor_slab 356 | 4.72x |
| blubber_checked | v0 | W1 remove_front | 1000 | 1,614 | anchor_slab 350 | 4.61x |
| blubber_trusted | v3 | W1 get_middle | 100 | 543 | anchor_slab 278 | 1.95x |
| blubber_trusted | v3 | W1 set_all | 100 | 1,460 | wincode 681 | 2.14x |
| blubber_trusted | v3 | W1 push | 100 | 1,348 | anchor_slab 356 | 3.79x |
| blubber_trusted | v3 | W1 remove_front | 100 | 924 | anchor_slab 329 | 2.81x |
| blubber_trusted | v3 | W1 get_middle | 1000 | 543 | anchor_slab 278 | 1.95x |
| blubber_trusted | v3 | W1 set_all | 1000 | 6,860 | wincode 4,281 | 1.60x |
| blubber_trusted | v3 | W1 push | 1000 | 1,348 | anchor_slab 356 | 3.79x |
| blubber_trusted | v3 | W1 remove_front | 1000 | 1,272 | anchor_slab 350 | 3.63x |
| blubber_trusted | v3 | W2 lookup | 100 | 701 | zeropod 425 | 1.65x |
| blubber_trusted | v3 | W2 insert_middle | 100 | 2,614 | manifest 754 | 3.47x |
| blubber_trusted | v3 | W2 remove | 100 | 1,729 | Star Frame (maintainer co-builder) 758 | 2.28x |
| blubber_trusted | v3 | W2 set_all | 100 | 1,655 | wincode 743 | 2.23x |
| blubber_trusted | v3 | W2 iterate_sum | 100 | 2,202 | wincode 1,373 | 1.60x |
| blubber_trusted | v3 | W2 lookup | 1000 | 701 | zeropod 425 | 1.65x |
| blubber_trusted | v3 | W2 insert_middle | 1000 | 3,850 | manifest 811 | 4.75x |
| blubber_trusted | v3 | W2 remove | 1000 | 1,993 | Star Frame (maintainer co-builder) 827 | 2.41x |
| blubber_trusted | v3 | W2 iterate_sum | 1000 | 16,602 | wincode 10,373 | 1.60x |
| blubber_trusted | v3 | W3 set_equal | 100 | 2,331 | Star Frame (maintainer co-builder) 847 | 2.75x |
| blubber_trusted | v3 | W3 grow_one | 100 | 3,333 | Star Frame (maintainer co-builder) 1,518 | 2.20x |
| blubber_trusted | v3 | W3 set_equal | 1000 | 2,331 | Star Frame (maintainer co-builder) 847 | 2.75x |
| blubber_trusted | v3 | W3 grow_one | 1000 | 8,046 | Star Frame (maintainer co-builder) 4,268 | 1.89x |
| blubber_trusted | v3 | W4 insert_middle | 100 | 6,416 | Star Frame (maintainer co-builder) 2,354 | 2.73x |
| blubber_trusted | v3 | W4 insert_middle | 1000 | 22,818 | Star Frame (maintainer co-builder) 8,003 | 2.85x |
| blubber_checked | v3 | W1 get_middle | 100 | 833 | anchor_slab 278 | 3.00x |
| blubber_checked | v3 | W1 set_all | 100 | 1,789 | wincode 681 | 2.63x |
| blubber_checked | v3 | W1 push | 100 | 1,677 | anchor_slab 356 | 4.71x |
| blubber_checked | v3 | W1 remove_front | 100 | 1,269 | anchor_slab 329 | 3.86x |
| blubber_checked | v3 | W1 get_middle | 1000 | 833 | anchor_slab 278 | 3.00x |
| blubber_checked | v3 | W1 set_all | 1000 | 7,189 | wincode 4,281 | 1.68x |
| blubber_checked | v3 | W1 push | 1000 | 1,677 | anchor_slab 356 | 4.71x |
| blubber_checked | v3 | W1 remove_front | 1000 | 1,617 | anchor_slab 350 | 4.62x |

<!-- gaps-same-class:end -->

## Other load or storage policies

The second table lists faster peers outside the same class, such as fixed-capacity arrays or libraries with a different validation policy. They are context, not equivalent work.

<!-- gaps-other-policy:start -->

| Blubber row | Arch | Operation | n | Blubber CU | Best context CU | Ratio |
|---|---|---|---|---|---|---|
| blubber_trusted | v0 | W1 get_middle | 100 | 546 | bytemuck 286 | 1.91x |
| blubber_trusted | v0 | W1 set_all | 100 | 1,463 | bytemuck 682 | 2.15x |
| blubber_trusted | v0 | W1 push | 100 | 1,351 | bytemuck 289 | 4.67x |
| blubber_trusted | v0 | W1 remove_front | 100 | 931 | bytemuck 305 | 3.05x |
| blubber_trusted | v0 | W1 get_middle | 1000 | 546 | bytemuck 286 | 1.91x |
| blubber_trusted | v0 | W1 set_all | 1000 | 6,863 | bytemuck 4,282 | 1.60x |
| blubber_trusted | v0 | W1 remove_front | 1000 | 1,270 | bytemuck 326 | 3.90x |
| blubber_trusted | v0 | W2 insert_middle | 100 | 2,630 | sokoban 671 | 3.92x |
| blubber_trusted | v0 | W2 remove | 100 | 1,742 | critbit 886 | 1.97x |
| blubber_trusted | v0 | W2 remove | 1000 | 2,006 | critbit 1,063 | 1.89x |
| blubber_checked | v0 | W1 get_middle | 100 | 836 | bytemuck 286 | 2.92x |
| blubber_checked | v0 | W1 set_all | 100 | 1,792 | bytemuck 682 | 2.63x |
| blubber_checked | v0 | W1 push | 100 | 1,680 | bytemuck 289 | 5.81x |
| blubber_checked | v0 | W1 remove_front | 100 | 1,275 | bytemuck 305 | 4.18x |
| blubber_checked | v0 | W1 get_middle | 1000 | 836 | bytemuck 286 | 2.92x |
| blubber_checked | v0 | W1 set_all | 1000 | 7,192 | bytemuck 4,282 | 1.68x |
| blubber_checked | v0 | W1 remove_front | 1000 | 1,614 | bytemuck 326 | 4.95x |
| blubber_checked | v0 | W2 lookup | 100 | 3,210 | zeropod 426 | 7.54x |
| blubber_checked | v0 | W2 insert_middle | 100 | 5,204 | sokoban 671 | 7.76x |
| blubber_checked | v0 | W2 remove | 100 | 4,331 | Star Frame (maintainer co-builder) 758 | 5.71x |
| blubber_checked | v0 | W2 set_all | 100 | 4,232 | wincode 744 | 5.69x |
| blubber_checked | v0 | W2 iterate_sum | 100 | 4,706 | wincode 1,374 | 3.43x |
| blubber_checked | v0 | W2 lookup | 1000 | 22,110 | zeropod 426 | 51.90x |
| blubber_checked | v0 | W2 insert_middle | 1000 | 25,337 | manifest 812 | 31.20x |
| blubber_checked | v0 | W2 remove | 1000 | 23,495 | Star Frame (maintainer co-builder) 827 | 28.41x |
| blubber_checked | v0 | W2 set_all | 1000 | 26,732 | wincode 4,344 | 6.15x |
| blubber_checked | v0 | W2 iterate_sum | 1000 | 38,006 | wincode 10,374 | 3.66x |
| blubber_checked | v0 | W3 set_equal | 100 | 4,376 | Star Frame (maintainer co-builder) 847 | 5.17x |
| blubber_checked | v0 | W3 grow_one | 100 | 5,741 | Star Frame (maintainer co-builder) 1,518 | 3.78x |
| blubber_checked | v0 | W3 set_equal | 1000 | 17,651 | Star Frame (maintainer co-builder) 847 | 20.84x |
| blubber_checked | v0 | W3 grow_one | 1000 | 27,779 | Star Frame (maintainer co-builder) 4,268 | 6.51x |
| blubber_checked | v0 | W4 lookup | 100 | 5,307 | Star Frame (maintainer co-builder) 789 | 6.73x |
| blubber_checked | v0 | W4 insert_middle | 100 | 11,272 | Star Frame (maintainer co-builder) 2,354 | 4.79x |
| blubber_checked | v0 | W4 lookup | 1000 | 39,282 | Star Frame (maintainer co-builder) 843 | 46.60x |
| blubber_checked | v0 | W4 insert_middle | 1000 | 62,096 | Star Frame (maintainer co-builder) 8,003 | 7.76x |
| blubber_trusted | v3 | W1 get_middle | 100 | 543 | bytemuck 285 | 1.91x |
| blubber_trusted | v3 | W1 set_all | 100 | 1,460 | bytemuck 681 | 2.14x |
| blubber_trusted | v3 | W1 push | 100 | 1,348 | bytemuck 288 | 4.68x |
| blubber_trusted | v3 | W1 remove_front | 100 | 924 | bytemuck 304 | 3.04x |
| blubber_trusted | v3 | W1 get_middle | 1000 | 543 | bytemuck 285 | 1.91x |
| blubber_trusted | v3 | W1 set_all | 1000 | 6,860 | bytemuck 4,281 | 1.60x |
| blubber_trusted | v3 | W1 remove_front | 1000 | 1,272 | bytemuck 325 | 3.91x |
| blubber_trusted | v3 | W2 insert_middle | 100 | 2,614 | sokoban 670 | 3.90x |
| blubber_trusted | v3 | W2 remove | 100 | 1,729 | critbit 885 | 1.95x |
| blubber_trusted | v3 | W2 remove | 1000 | 1,993 | critbit 1,062 | 1.88x |
| blubber_checked | v3 | W1 get_middle | 100 | 833 | bytemuck 285 | 2.92x |
| blubber_checked | v3 | W1 set_all | 100 | 1,789 | bytemuck 681 | 2.63x |
| blubber_checked | v3 | W1 push | 100 | 1,677 | bytemuck 288 | 5.82x |
| blubber_checked | v3 | W1 remove_front | 100 | 1,269 | bytemuck 304 | 4.17x |
| blubber_checked | v3 | W1 get_middle | 1000 | 833 | bytemuck 285 | 2.92x |
| blubber_checked | v3 | W1 set_all | 1000 | 7,189 | bytemuck 4,281 | 1.68x |
| blubber_checked | v3 | W1 remove_front | 1000 | 1,617 | bytemuck 325 | 4.98x |
| blubber_checked | v3 | W2 lookup | 100 | 3,207 | zeropod 425 | 7.55x |
| blubber_checked | v3 | W2 insert_middle | 100 | 5,188 | sokoban 670 | 7.74x |
| blubber_checked | v3 | W2 remove | 100 | 4,318 | Star Frame (maintainer co-builder) 758 | 5.70x |
| blubber_checked | v3 | W2 set_all | 100 | 4,229 | wincode 743 | 5.69x |
| blubber_checked | v3 | W2 iterate_sum | 100 | 4,703 | wincode 1,373 | 3.43x |
| blubber_checked | v3 | W2 lookup | 1000 | 22,107 | zeropod 425 | 52.02x |
| blubber_checked | v3 | W2 insert_middle | 1000 | 25,324 | manifest 811 | 31.23x |
| blubber_checked | v3 | W2 remove | 1000 | 23,482 | Star Frame (maintainer co-builder) 827 | 28.39x |
| blubber_checked | v3 | W2 set_all | 1000 | 26,729 | wincode 4,343 | 6.15x |
| blubber_checked | v3 | W2 iterate_sum | 1000 | 38,003 | wincode 10,373 | 3.66x |
| blubber_checked | v3 | W3 set_equal | 100 | 4,371 | Star Frame (maintainer co-builder) 847 | 5.16x |
| blubber_checked | v3 | W3 grow_one | 100 | 5,734 | Star Frame (maintainer co-builder) 1,518 | 3.78x |
| blubber_checked | v3 | W3 set_equal | 1000 | 17,646 | Star Frame (maintainer co-builder) 847 | 20.83x |
| blubber_checked | v3 | W3 grow_one | 1000 | 27,772 | Star Frame (maintainer co-builder) 4,268 | 6.51x |
| blubber_checked | v3 | W4 lookup | 100 | 5,307 | Star Frame (maintainer co-builder) 789 | 6.73x |
| blubber_checked | v3 | W4 insert_middle | 100 | 11,244 | Star Frame (maintainer co-builder) 2,354 | 4.78x |
| blubber_checked | v3 | W4 lookup | 1000 | 39,282 | Star Frame (maintainer co-builder) 843 | 46.60x |
| blubber_checked | v3 | W4 insert_middle | 1000 | 62,071 | Star Frame (maintainer co-builder) 8,003 | 7.76x |

<!-- gaps-other-policy:end -->

## Enum workloads

Run `bash scripts/reproduce.sh cu compare-enums` from the repository root for
whole-instruction CU on v0 and v3. The harness writes `rows.json` under the
target directory's `reproduce` scratch area (`compare-v0-enums/rows.json` and
`compare-v3-enums/rows.json`). It checks the return value, exact account bytes
and allocation length, and absence of CPI for each row.

| Shape | Read/match | Update | Switch |
|---|---|---|---|
| Variable | Sum the bytes of `Label("resting")` | Grow the label to `"replacement"` | Replace the label with the unit arm |
| Fixed width | Read the amount in `Bid(42)` | Replace it with `Bid(89)` | Replace it with `Ask(89)` |

Rows start from exact-size accounts with prepaid rent. The fixed arm payloads
both occupy eight bytes. Blubber uses a typed account envelope and lazy
authenticated loads. It requests compaction for the switch to the unit arm.
Star Frame uses native account wrappers and its unsized
enum API for both shapes. zeropod uses validated borrowed reads and typed
root replacement with an owned replacement value. Borsh decodes the owned
enum and encodes the replacement on writes. PinaPod uses validated compact
enum reads and patches with a one-byte length prefix for the bounded label.

Star Frame's unsized enum and PinaPod's compact enum support unit arms and one
tuple payload per arm. A named record with multiple fields takes a separate
payload type in those APIs. PinaPod's fixed enum derive supports unit arms.
Its fixed-width result here uses equal-width payloads in a compact enum.
Borsh and zeropod also use their general enum codecs for the fixed-width row.
Anchor Slab's adapter in this workspace covers the fixed integer list.
