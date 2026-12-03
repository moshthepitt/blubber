# Comparison gaps

Several single-item lookups, inserts and removals cost more with Blubber than with the fastest other library. At 1,000<!-- num:compare.gaps.large_entries --> items on SBF v0, lazy Blubber leads on 3<!-- num:cmp.v0.n1000.summary.other_wins --> of 18<!-- num:cmp.v0.n1000.summary.operations --> operations and trails on 15<!-- num:cmp.v0.n1000.summary.other_losses -->. Which library is fastest depends on the operation and the run setup. I plan to make single lookups cheaper; see [`README.md#roadmap`](../../README.md#roadmap).

All rows report whole CU, the total runtime work for the instruction. The comparison checks lazy and checked Blubber at 100<!-- num:compare.gaps.small_entries --> and 1,000<!-- num:compare.gaps.large_entries --> entries against successful non-Blubber runs with the same architecture, workload, size and operation. It lists only rows strictly above 1.5<!-- num:compare.gaps.threshold -->x the fastest successful peer in each comparison group. Raw rows are in [`results/all.csv`](results/all.csv), the run receipt is in [`results/receipt.json`](results/receipt.json), and the package inventory is in [`../COMPARE.md#source-inventory`](../COMPARE.md#source-inventory).

## Load policy

A lazy load checks the account header up front and checks fields as you read them. A checked load scans the whole used encoding before returning a view or calling your edit callback. The comparison assigns each library a lazy, validated or fixed class per operation. It makes exceptions for some `u64` list operations because `u64` has no invalid bit patterns, and for full string-list reads that already check every boundary and string. See [`../COMPARE.md#load-policy-and-scope`](../COMPARE.md#load-policy-and-scope), [`SPEC.md#loads-and-writer-history`](../../SPEC.md#loads-and-writer-history) and [`ASSURANCE.md#trust-boundaries`](../../ASSURANCE.md#trust-boundaries).

## Gaps within the same load policy

A sorted map stores keys in one canonical order so lookups can search in place. Inserting one fixed value into a map of 1,000<!-- num:compare.gaps.large_entries --> items on v0 takes 3,869<!-- num:cmp.v0.n1000.map_insert.lazy --> CU with lazy Blubber and 812<!-- num:cmp.v0.n1000.map_insert.manifest --> CU with Manifest (4.8<!-- num:cmp.v0.n1000.derived.map_insert_manifest_ratio -->x). Inserting one string takes 22,755<!-- num:cmp.v0.n1000.map_insert_string.lazy --> CU with lazy Blubber and 8,003<!-- num:cmp.v0.n1000.map_insert_string.star_frame --> CU with Star Frame, which I helped build.

<!-- gaps-same-class:start -->

| Blubber row | Arch | Operation | n | Blubber CU | Best same-class CU | Ratio |
|---|---|---|---|---|---|---|
| blubber_trusted | v0 | W1 get_middle | 100 | 567 | anchor_slab 278 | 2.04x |
| blubber_trusted | v0 | W1 set_all | 100 | 1,551 | wincode 682 | 2.27x |
| blubber_trusted | v0 | W1 push | 100 | 1,362 | anchor_slab 356 | 3.83x |
| blubber_trusted | v0 | W1 remove_front | 100 | 931 | anchor_slab 329 | 2.83x |
| blubber_trusted | v0 | W1 get_middle | 1000 | 567 | anchor_slab 278 | 2.04x |
| blubber_trusted | v0 | W1 set_all | 1000 | 7,851 | wincode 4,282 | 1.83x |
| blubber_trusted | v0 | W1 push | 1000 | 1,362 | anchor_slab 356 | 3.83x |
| blubber_trusted | v0 | W1 remove_front | 1000 | 1,270 | anchor_slab 350 | 3.63x |
| blubber_trusted | v0 | W2 lookup | 100 | 961 | zeropod 426 | 2.26x |
| blubber_trusted | v0 | W2 insert_middle | 100 | 2,636 | manifest 755 | 3.49x |
| blubber_trusted | v0 | W2 remove | 100 | 1,736 | Star Frame (maintainer co-builder) 758 | 2.29x |
| blubber_trusted | v0 | W2 set_all | 100 | 1,657 | wincode 744 | 2.23x |
| blubber_trusted | v0 | W2 iterate_sum | 100 | 2,281 | wincode 1,374 | 1.66x |
| blubber_trusted | v0 | W2 lookup | 1000 | 961 | zeropod 426 | 2.26x |
| blubber_trusted | v0 | W2 insert_middle | 1000 | 3,869 | manifest 812 | 4.76x |
| blubber_trusted | v0 | W2 remove | 1000 | 2,000 | Star Frame (maintainer co-builder) 827 | 2.42x |
| blubber_trusted | v0 | W2 iterate_sum | 1000 | 16,681 | wincode 10,374 | 1.61x |
| blubber_trusted | v0 | W3 set_equal | 100 | 2,235 | Star Frame (maintainer co-builder) 847 | 2.64x |
| blubber_trusted | v0 | W3 grow_one | 100 | 3,257 | Star Frame (maintainer co-builder) 1,518 | 2.15x |
| blubber_trusted | v0 | W3 set_equal | 1000 | 2,235 | Star Frame (maintainer co-builder) 847 | 2.64x |
| blubber_trusted | v0 | W3 grow_one | 1000 | 7,970 | Star Frame (maintainer co-builder) 4,268 | 1.87x |
| blubber_trusted | v0 | W4 lookup | 100 | 1,247 | Star Frame (maintainer co-builder) 789 | 1.58x |
| blubber_trusted | v0 | W4 insert_middle | 100 | 6,356 | Star Frame (maintainer co-builder) 2,354 | 2.70x |
| blubber_trusted | v0 | W4 insert_middle | 1000 | 22,755 | Star Frame (maintainer co-builder) 8,003 | 2.84x |
| blubber_checked | v0 | W1 get_middle | 100 | 851 | anchor_slab 278 | 3.06x |
| blubber_checked | v0 | W1 set_all | 100 | 1,883 | wincode 682 | 2.76x |
| blubber_checked | v0 | W1 push | 100 | 1,694 | anchor_slab 356 | 4.76x |
| blubber_checked | v0 | W1 remove_front | 100 | 1,276 | anchor_slab 329 | 3.88x |
| blubber_checked | v0 | W1 get_middle | 1000 | 851 | anchor_slab 278 | 3.06x |
| blubber_checked | v0 | W1 set_all | 1000 | 8,183 | wincode 4,282 | 1.91x |
| blubber_checked | v0 | W1 push | 1000 | 1,694 | anchor_slab 356 | 4.76x |
| blubber_checked | v0 | W1 remove_front | 1000 | 1,615 | anchor_slab 350 | 4.61x |
| blubber_trusted | v3 | W1 get_middle | 100 | 564 | anchor_slab 278 | 2.03x |
| blubber_trusted | v3 | W1 set_all | 100 | 1,548 | wincode 681 | 2.27x |
| blubber_trusted | v3 | W1 push | 100 | 1,359 | anchor_slab 356 | 3.82x |
| blubber_trusted | v3 | W1 remove_front | 100 | 924 | anchor_slab 329 | 2.81x |
| blubber_trusted | v3 | W1 get_middle | 1000 | 564 | anchor_slab 278 | 2.03x |
| blubber_trusted | v3 | W1 set_all | 1000 | 7,848 | wincode 4,281 | 1.83x |
| blubber_trusted | v3 | W1 push | 1000 | 1,359 | anchor_slab 356 | 3.82x |
| blubber_trusted | v3 | W1 remove_front | 1000 | 1,272 | anchor_slab 350 | 3.63x |
| blubber_trusted | v3 | W2 lookup | 100 | 958 | zeropod 425 | 2.25x |
| blubber_trusted | v3 | W2 insert_middle | 100 | 2,622 | manifest 754 | 3.48x |
| blubber_trusted | v3 | W2 remove | 100 | 1,725 | Star Frame (maintainer co-builder) 758 | 2.28x |
| blubber_trusted | v3 | W2 set_all | 100 | 1,654 | wincode 743 | 2.23x |
| blubber_trusted | v3 | W2 iterate_sum | 100 | 2,278 | wincode 1,373 | 1.66x |
| blubber_trusted | v3 | W2 lookup | 1000 | 958 | zeropod 425 | 2.25x |
| blubber_trusted | v3 | W2 insert_middle | 1000 | 3,858 | manifest 811 | 4.76x |
| blubber_trusted | v3 | W2 remove | 1000 | 1,989 | Star Frame (maintainer co-builder) 827 | 2.41x |
| blubber_trusted | v3 | W2 iterate_sum | 1000 | 16,678 | wincode 10,373 | 1.61x |
| blubber_trusted | v3 | W3 set_equal | 100 | 2,229 | Star Frame (maintainer co-builder) 847 | 2.63x |
| blubber_trusted | v3 | W3 grow_one | 100 | 3,246 | Star Frame (maintainer co-builder) 1,518 | 2.14x |
| blubber_trusted | v3 | W3 set_equal | 1000 | 2,229 | Star Frame (maintainer co-builder) 847 | 2.63x |
| blubber_trusted | v3 | W3 grow_one | 1000 | 7,959 | Star Frame (maintainer co-builder) 4,268 | 1.86x |
| blubber_trusted | v3 | W4 lookup | 100 | 1,243 | Star Frame (maintainer co-builder) 789 | 1.58x |
| blubber_trusted | v3 | W4 insert_middle | 100 | 6,338 | Star Frame (maintainer co-builder) 2,354 | 2.69x |
| blubber_trusted | v3 | W4 insert_middle | 1000 | 22,740 | Star Frame (maintainer co-builder) 8,003 | 2.84x |
| blubber_checked | v3 | W1 get_middle | 100 | 848 | anchor_slab 278 | 3.05x |
| blubber_checked | v3 | W1 set_all | 100 | 1,880 | wincode 681 | 2.76x |
| blubber_checked | v3 | W1 push | 100 | 1,691 | anchor_slab 356 | 4.75x |
| blubber_checked | v3 | W1 remove_front | 100 | 1,268 | anchor_slab 329 | 3.85x |
| blubber_checked | v3 | W1 get_middle | 1000 | 848 | anchor_slab 278 | 3.05x |
| blubber_checked | v3 | W1 set_all | 1000 | 8,180 | wincode 4,281 | 1.91x |
| blubber_checked | v3 | W1 push | 1000 | 1,691 | anchor_slab 356 | 4.75x |
| blubber_checked | v3 | W1 remove_front | 1000 | 1,616 | anchor_slab 350 | 4.62x |

<!-- gaps-same-class:end -->

## Other load or storage policies

The second table lists faster peers outside the same class, such as fixed-capacity arrays or libraries with a different validation policy. They are context, not equivalent work.

<!-- gaps-other-policy:start -->

| Blubber row | Arch | Operation | n | Blubber CU | Best context CU | Ratio |
|---|---|---|---|---|---|---|
| blubber_trusted | v0 | W1 get_middle | 100 | 567 | bytemuck 286 | 1.98x |
| blubber_trusted | v0 | W1 set_all | 100 | 1,551 | bytemuck 682 | 2.27x |
| blubber_trusted | v0 | W1 push | 100 | 1,362 | bytemuck 289 | 4.71x |
| blubber_trusted | v0 | W1 remove_front | 100 | 931 | bytemuck 305 | 3.05x |
| blubber_trusted | v0 | W1 get_middle | 1000 | 567 | bytemuck 286 | 1.98x |
| blubber_trusted | v0 | W1 set_all | 1000 | 7,851 | bytemuck 4,282 | 1.83x |
| blubber_trusted | v0 | W1 remove_front | 1000 | 1,270 | bytemuck 326 | 3.90x |
| blubber_trusted | v0 | W2 lookup | 100 | 961 | sokoban 496 | 1.94x |
| blubber_trusted | v0 | W2 insert_middle | 100 | 2,636 | sokoban 671 | 3.93x |
| blubber_trusted | v0 | W2 remove | 100 | 1,736 | critbit 886 | 1.96x |
| blubber_trusted | v0 | W2 lookup | 1000 | 961 | sokoban 583 | 1.65x |
| blubber_trusted | v0 | W2 remove | 1000 | 2,000 | critbit 1,063 | 1.88x |
| blubber_checked | v0 | W1 get_middle | 100 | 851 | bytemuck 286 | 2.98x |
| blubber_checked | v0 | W1 set_all | 100 | 1,883 | bytemuck 682 | 2.76x |
| blubber_checked | v0 | W1 push | 100 | 1,694 | bytemuck 289 | 5.86x |
| blubber_checked | v0 | W1 remove_front | 100 | 1,276 | bytemuck 305 | 4.18x |
| blubber_checked | v0 | W1 get_middle | 1000 | 851 | bytemuck 286 | 2.98x |
| blubber_checked | v0 | W1 set_all | 1000 | 8,183 | bytemuck 4,282 | 1.91x |
| blubber_checked | v0 | W1 remove_front | 1000 | 1,615 | bytemuck 326 | 4.95x |
| blubber_checked | v0 | W2 lookup | 100 | 3,481 | zeropod 426 | 8.17x |
| blubber_checked | v0 | W2 insert_middle | 100 | 5,205 | sokoban 671 | 7.76x |
| blubber_checked | v0 | W2 remove | 100 | 4,318 | Star Frame (maintainer co-builder) 758 | 5.70x |
| blubber_checked | v0 | W2 set_all | 100 | 4,228 | wincode 744 | 5.68x |
| blubber_checked | v0 | W2 iterate_sum | 100 | 5,004 | wincode 1,374 | 3.64x |
| blubber_checked | v0 | W2 lookup | 1000 | 22,381 | zeropod 426 | 52.54x |
| blubber_checked | v0 | W2 insert_middle | 1000 | 25,338 | manifest 812 | 31.20x |
| blubber_checked | v0 | W2 remove | 1000 | 23,482 | Star Frame (maintainer co-builder) 827 | 28.39x |
| blubber_checked | v0 | W2 set_all | 1000 | 26,728 | wincode 4,344 | 6.15x |
| blubber_checked | v0 | W2 iterate_sum | 1000 | 40,104 | wincode 10,374 | 3.87x |
| blubber_checked | v0 | W3 set_equal | 100 | 4,265 | Star Frame (maintainer co-builder) 847 | 5.04x |
| blubber_checked | v0 | W3 grow_one | 100 | 5,646 | Star Frame (maintainer co-builder) 1,518 | 3.72x |
| blubber_checked | v0 | W3 set_equal | 1000 | 17,540 | Star Frame (maintainer co-builder) 847 | 20.71x |
| blubber_checked | v0 | W3 grow_one | 1000 | 27,684 | Star Frame (maintainer co-builder) 4,268 | 6.49x |
| blubber_checked | v0 | W4 lookup | 100 | 5,640 | Star Frame (maintainer co-builder) 789 | 7.15x |
| blubber_checked | v0 | W4 insert_middle | 100 | 11,191 | Star Frame (maintainer co-builder) 2,354 | 4.75x |
| blubber_checked | v0 | W4 lookup | 1000 | 39,615 | Star Frame (maintainer co-builder) 843 | 46.99x |
| blubber_checked | v0 | W4 insert_middle | 1000 | 62,015 | Star Frame (maintainer co-builder) 8,003 | 7.75x |
| blubber_trusted | v3 | W1 get_middle | 100 | 564 | bytemuck 285 | 1.98x |
| blubber_trusted | v3 | W1 set_all | 100 | 1,548 | bytemuck 681 | 2.27x |
| blubber_trusted | v3 | W1 push | 100 | 1,359 | bytemuck 288 | 4.72x |
| blubber_trusted | v3 | W1 remove_front | 100 | 924 | bytemuck 304 | 3.04x |
| blubber_trusted | v3 | W1 get_middle | 1000 | 564 | bytemuck 285 | 1.98x |
| blubber_trusted | v3 | W1 set_all | 1000 | 7,848 | bytemuck 4,281 | 1.83x |
| blubber_trusted | v3 | W1 remove_front | 1000 | 1,272 | bytemuck 325 | 3.91x |
| blubber_trusted | v3 | W2 lookup | 100 | 958 | sokoban 495 | 1.94x |
| blubber_trusted | v3 | W2 insert_middle | 100 | 2,622 | sokoban 670 | 3.91x |
| blubber_trusted | v3 | W2 remove | 100 | 1,725 | critbit 885 | 1.95x |
| blubber_trusted | v3 | W2 lookup | 1000 | 958 | sokoban 582 | 1.65x |
| blubber_trusted | v3 | W2 remove | 1000 | 1,989 | critbit 1,062 | 1.87x |
| blubber_checked | v3 | W1 get_middle | 100 | 848 | bytemuck 285 | 2.98x |
| blubber_checked | v3 | W1 set_all | 100 | 1,880 | bytemuck 681 | 2.76x |
| blubber_checked | v3 | W1 push | 100 | 1,691 | bytemuck 288 | 5.87x |
| blubber_checked | v3 | W1 remove_front | 100 | 1,268 | bytemuck 304 | 4.17x |
| blubber_checked | v3 | W1 get_middle | 1000 | 848 | bytemuck 285 | 2.98x |
| blubber_checked | v3 | W1 set_all | 1000 | 8,180 | bytemuck 4,281 | 1.91x |
| blubber_checked | v3 | W1 remove_front | 1000 | 1,616 | bytemuck 325 | 4.97x |
| blubber_checked | v3 | W2 lookup | 100 | 3,478 | zeropod 425 | 8.18x |
| blubber_checked | v3 | W2 insert_middle | 100 | 5,191 | sokoban 670 | 7.75x |
| blubber_checked | v3 | W2 remove | 100 | 4,307 | Star Frame (maintainer co-builder) 758 | 5.68x |
| blubber_checked | v3 | W2 set_all | 100 | 4,225 | wincode 743 | 5.69x |
| blubber_checked | v3 | W2 iterate_sum | 100 | 5,001 | wincode 1,373 | 3.64x |
| blubber_checked | v3 | W2 lookup | 1000 | 22,378 | zeropod 425 | 52.65x |
| blubber_checked | v3 | W2 insert_middle | 1000 | 25,327 | manifest 811 | 31.23x |
| blubber_checked | v3 | W2 remove | 1000 | 23,471 | Star Frame (maintainer co-builder) 827 | 28.38x |
| blubber_checked | v3 | W2 set_all | 1000 | 26,725 | wincode 4,343 | 6.15x |
| blubber_checked | v3 | W2 iterate_sum | 1000 | 40,101 | wincode 10,373 | 3.87x |
| blubber_checked | v3 | W3 set_equal | 100 | 4,263 | Star Frame (maintainer co-builder) 847 | 5.03x |
| blubber_checked | v3 | W3 grow_one | 100 | 5,642 | Star Frame (maintainer co-builder) 1,518 | 3.72x |
| blubber_checked | v3 | W3 set_equal | 1000 | 17,538 | Star Frame (maintainer co-builder) 847 | 20.71x |
| blubber_checked | v3 | W3 grow_one | 1000 | 27,680 | Star Frame (maintainer co-builder) 4,268 | 6.49x |
| blubber_checked | v3 | W4 lookup | 100 | 5,639 | Star Frame (maintainer co-builder) 789 | 7.15x |
| blubber_checked | v3 | W4 insert_middle | 100 | 11,161 | Star Frame (maintainer co-builder) 2,354 | 4.74x |
| blubber_checked | v3 | W4 lookup | 1000 | 39,614 | Star Frame (maintainer co-builder) 843 | 46.99x |
| blubber_checked | v3 | W4 insert_middle | 1000 | 61,988 | Star Frame (maintainer co-builder) 8,003 | 7.75x |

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
