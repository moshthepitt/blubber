# Comparison gaps

Several single-item lookups, inserts and removals cost more with Blubber than with the fastest other library. At 1,000<!-- num:compare.gaps.large_entries --> items on SBF v0, lazy Blubber leads on 3<!-- num:cmp.v0.n1000.summary.other_wins --> of 18<!-- num:cmp.v0.n1000.summary.operations --> operations and trails on 15<!-- num:cmp.v0.n1000.summary.other_losses --> (SBF v3 shows the same split across both architectures below). Which library is fastest depends on the operation and setup. I plan to make single lookups cheaper; see [`README.md#what-is-missing-and-next`](../../README.md#what-is-missing-and-next).

All rows report whole CU, the total runtime work for the instruction. The comparison checks lazy and checked Blubber at 100<!-- num:compare.gaps.small_entries --> and 1,000<!-- num:compare.gaps.large_entries --> entries against successful non-Blubber runs with the same architecture, workload, size and operation. It lists only rows strictly above 1.5<!-- num:compare.gaps.threshold -->x the fastest successful peer in each comparison group. Raw rows are in [`results/all.csv`](results/all.csv), the run receipt is in [`results/receipt.json`](results/receipt.json), and the package inventory is in [`../COMPARE.md#source-inventory`](../COMPARE.md#source-inventory).

## Load policy

A lazy load checks the account header up front and checks fields as you read them. A checked load scans all used bytes before returning a view or calling your edit callback. The comparison assigns each library a lazy, validated or fixed class per operation. It makes exceptions for some `u64` list operations because `u64` has no invalid bit patterns, and for full string-list reads that already check every boundary and string. See [`../COMPARE.md#load-policy-and-scope`](../COMPARE.md#load-policy-and-scope), [`SPEC.md#loads-and-writer-history`](../../SPEC.md#loads-and-writer-history) and [`ASSURANCE.md#trust-boundaries`](../../ASSURANCE.md#trust-boundaries).

## Gaps within the same load policy

A sorted map stores keys in one canonical order so lookups can search in place. Inserting one fixed value into a map of 1,000<!-- num:compare.gaps.large_entries --> items on v0 takes 3,863<!-- num:cmp.v0.n1000.map_insert.lazy --> CU with lazy Blubber and 812<!-- num:cmp.v0.n1000.map_insert.manifest --> CU with Manifest (4.8<!-- num:cmp.v0.n1000.derived.map_insert_manifest_ratio -->x). Inserting one string takes 22,834<!-- num:cmp.v0.n1000.map_insert_string.lazy --> CU with lazy Blubber and 8,003<!-- num:cmp.v0.n1000.map_insert_string.star_frame --> CU with Star Frame, which I helped build.

<!-- gaps-same-class:start -->

| Blubber row | Arch | Operation | n | Blubber CU | Best same-class CU | Ratio |
|---|---|---|---|---|---|---|
| Blubber lazy | v0 | List<u64> get_middle | 100 | 546 | Anchor slab 278 | 1.96x |
| Blubber lazy | v0 | List<u64> set_all | 100 | 1,463 | Wincode 682 | 2.15x |
| Blubber lazy | v0 | List<u64> push | 100 | 1,351 | Anchor slab 356 | 3.79x |
| Blubber lazy | v0 | List<u64> remove_front | 100 | 931 | Anchor slab 329 | 2.83x |
| Blubber lazy | v0 | List<u64> get_middle | 1000 | 546 | Anchor slab 278 | 1.96x |
| Blubber lazy | v0 | List<u64> set_all | 1000 | 6,863 | Wincode 4,282 | 1.60x |
| Blubber lazy | v0 | List<u64> push | 1000 | 1,351 | Anchor slab 356 | 3.79x |
| Blubber lazy | v0 | List<u64> remove_front | 1000 | 1,270 | Anchor slab 350 | 3.63x |
| Blubber lazy | v0 | Map<Address, u64> lookup | 100 | 704 | Zeropod 426 | 1.65x |
| Blubber lazy | v0 | Map<Address, u64> insert_middle | 100 | 2,630 | Manifest 755 | 3.48x |
| Blubber lazy | v0 | Map<Address, u64> remove | 100 | 1,742 | Star Frame 758 | 2.30x |
| Blubber lazy | v0 | Map<Address, u64> set_all | 100 | 1,658 | Wincode 744 | 2.23x |
| Blubber lazy | v0 | Map<Address, u64> iterate_sum | 100 | 2,205 | Wincode 1,374 | 1.60x |
| Blubber lazy | v0 | Map<Address, u64> lookup | 1000 | 704 | Zeropod 426 | 1.65x |
| Blubber lazy | v0 | Map<Address, u64> insert_middle | 1000 | 3,863 | Manifest 812 | 4.76x |
| Blubber lazy | v0 | Map<Address, u64> remove | 1000 | 2,006 | Star Frame 827 | 2.43x |
| Blubber lazy | v0 | Map<Address, u64> iterate_sum | 1000 | 16,605 | Wincode 10,374 | 1.60x |
| Blubber lazy | v0 | List<Str> set_equal | 100 | 2,339 | Star Frame 847 | 2.76x |
| Blubber lazy | v0 | List<Str> grow_one | 100 | 3,346 | Star Frame 1,518 | 2.20x |
| Blubber lazy | v0 | List<Str> set_equal | 1000 | 2,339 | Star Frame 847 | 2.76x |
| Blubber lazy | v0 | List<Str> grow_one | 1000 | 8,059 | Star Frame 4,268 | 1.89x |
| Blubber lazy | v0 | Map<Address, Str> insert_middle | 100 | 6,435 | Star Frame 2,354 | 2.73x |
| Blubber lazy | v0 | Map<Address, Str> insert_middle | 1000 | 22,834 | Star Frame 8,003 | 2.85x |
| Blubber checked | v0 | List<u64> get_middle | 100 | 836 | Anchor slab 278 | 3.01x |
| Blubber checked | v0 | List<u64> set_all | 100 | 1,792 | Wincode 682 | 2.63x |
| Blubber checked | v0 | List<u64> push | 100 | 1,680 | Anchor slab 356 | 4.72x |
| Blubber checked | v0 | List<u64> remove_front | 100 | 1,275 | Anchor slab 329 | 3.88x |
| Blubber checked | v0 | List<u64> get_middle | 1000 | 836 | Anchor slab 278 | 3.01x |
| Blubber checked | v0 | List<u64> set_all | 1000 | 7,192 | Wincode 4,282 | 1.68x |
| Blubber checked | v0 | List<u64> push | 1000 | 1,680 | Anchor slab 356 | 4.72x |
| Blubber checked | v0 | List<u64> remove_front | 1000 | 1,614 | Anchor slab 350 | 4.61x |
| Blubber lazy | v3 | List<u64> get_middle | 100 | 543 | Anchor slab 278 | 1.95x |
| Blubber lazy | v3 | List<u64> set_all | 100 | 1,460 | Wincode 681 | 2.14x |
| Blubber lazy | v3 | List<u64> push | 100 | 1,348 | Anchor slab 356 | 3.79x |
| Blubber lazy | v3 | List<u64> remove_front | 100 | 924 | Anchor slab 329 | 2.81x |
| Blubber lazy | v3 | List<u64> get_middle | 1000 | 543 | Anchor slab 278 | 1.95x |
| Blubber lazy | v3 | List<u64> set_all | 1000 | 6,860 | Wincode 4,281 | 1.60x |
| Blubber lazy | v3 | List<u64> push | 1000 | 1,348 | Anchor slab 356 | 3.79x |
| Blubber lazy | v3 | List<u64> remove_front | 1000 | 1,272 | Anchor slab 350 | 3.63x |
| Blubber lazy | v3 | Map<Address, u64> lookup | 100 | 701 | Zeropod 425 | 1.65x |
| Blubber lazy | v3 | Map<Address, u64> insert_middle | 100 | 2,614 | Manifest 754 | 3.47x |
| Blubber lazy | v3 | Map<Address, u64> remove | 100 | 1,729 | Star Frame 758 | 2.28x |
| Blubber lazy | v3 | Map<Address, u64> set_all | 100 | 1,655 | Wincode 743 | 2.23x |
| Blubber lazy | v3 | Map<Address, u64> iterate_sum | 100 | 2,202 | Wincode 1,373 | 1.60x |
| Blubber lazy | v3 | Map<Address, u64> lookup | 1000 | 701 | Zeropod 425 | 1.65x |
| Blubber lazy | v3 | Map<Address, u64> insert_middle | 1000 | 3,850 | Manifest 811 | 4.75x |
| Blubber lazy | v3 | Map<Address, u64> remove | 1000 | 1,993 | Star Frame 827 | 2.41x |
| Blubber lazy | v3 | Map<Address, u64> iterate_sum | 1000 | 16,602 | Wincode 10,373 | 1.60x |
| Blubber lazy | v3 | List<Str> set_equal | 100 | 2,331 | Star Frame 847 | 2.75x |
| Blubber lazy | v3 | List<Str> grow_one | 100 | 3,333 | Star Frame 1,518 | 2.20x |
| Blubber lazy | v3 | List<Str> set_equal | 1000 | 2,331 | Star Frame 847 | 2.75x |
| Blubber lazy | v3 | List<Str> grow_one | 1000 | 8,046 | Star Frame 4,268 | 1.89x |
| Blubber lazy | v3 | Map<Address, Str> insert_middle | 100 | 6,416 | Star Frame 2,354 | 2.73x |
| Blubber lazy | v3 | Map<Address, Str> insert_middle | 1000 | 22,818 | Star Frame 8,003 | 2.85x |
| Blubber checked | v3 | List<u64> get_middle | 100 | 833 | Anchor slab 278 | 3.00x |
| Blubber checked | v3 | List<u64> set_all | 100 | 1,789 | Wincode 681 | 2.63x |
| Blubber checked | v3 | List<u64> push | 100 | 1,677 | Anchor slab 356 | 4.71x |
| Blubber checked | v3 | List<u64> remove_front | 100 | 1,269 | Anchor slab 329 | 3.86x |
| Blubber checked | v3 | List<u64> get_middle | 1000 | 833 | Anchor slab 278 | 3.00x |
| Blubber checked | v3 | List<u64> set_all | 1000 | 7,189 | Wincode 4,281 | 1.68x |
| Blubber checked | v3 | List<u64> push | 1000 | 1,677 | Anchor slab 356 | 4.71x |
| Blubber checked | v3 | List<u64> remove_front | 1000 | 1,617 | Anchor slab 350 | 4.62x |

<!-- gaps-same-class:end -->

## Other load or storage policies

The second table lists faster peers outside the same class, such as fixed-capacity arrays or libraries with a different validation policy. They are context, not equivalent work.

<!-- gaps-other-policy:start -->

| Blubber row | Arch | Operation | n | Blubber CU | Best context CU | Ratio |
|---|---|---|---|---|---|---|
| Blubber lazy | v0 | List<u64> get_middle | 100 | 546 | Bytemuck 286 | 1.91x |
| Blubber lazy | v0 | List<u64> set_all | 100 | 1,463 | Bytemuck 682 | 2.15x |
| Blubber lazy | v0 | List<u64> push | 100 | 1,351 | Bytemuck 289 | 4.67x |
| Blubber lazy | v0 | List<u64> remove_front | 100 | 931 | Bytemuck 305 | 3.05x |
| Blubber lazy | v0 | List<u64> get_middle | 1000 | 546 | Bytemuck 286 | 1.91x |
| Blubber lazy | v0 | List<u64> set_all | 1000 | 6,863 | Bytemuck 4,282 | 1.60x |
| Blubber lazy | v0 | List<u64> remove_front | 1000 | 1,270 | Bytemuck 326 | 3.90x |
| Blubber lazy | v0 | Map<Address, u64> insert_middle | 100 | 2,630 | Sokoban 671 | 3.92x |
| Blubber lazy | v0 | Map<Address, u64> remove | 100 | 1,742 | Critbit 886 | 1.97x |
| Blubber lazy | v0 | Map<Address, u64> remove | 1000 | 2,006 | Critbit 1,063 | 1.89x |
| Blubber checked | v0 | List<u64> get_middle | 100 | 836 | Bytemuck 286 | 2.92x |
| Blubber checked | v0 | List<u64> set_all | 100 | 1,792 | Bytemuck 682 | 2.63x |
| Blubber checked | v0 | List<u64> push | 100 | 1,680 | Bytemuck 289 | 5.81x |
| Blubber checked | v0 | List<u64> remove_front | 100 | 1,275 | Bytemuck 305 | 4.18x |
| Blubber checked | v0 | List<u64> get_middle | 1000 | 836 | Bytemuck 286 | 2.92x |
| Blubber checked | v0 | List<u64> set_all | 1000 | 7,192 | Bytemuck 4,282 | 1.68x |
| Blubber checked | v0 | List<u64> remove_front | 1000 | 1,614 | Bytemuck 326 | 4.95x |
| Blubber checked | v0 | Map<Address, u64> lookup | 100 | 3,210 | Zeropod 426 | 7.54x |
| Blubber checked | v0 | Map<Address, u64> insert_middle | 100 | 5,204 | Sokoban 671 | 7.76x |
| Blubber checked | v0 | Map<Address, u64> remove | 100 | 4,331 | Star Frame 758 | 5.71x |
| Blubber checked | v0 | Map<Address, u64> set_all | 100 | 4,232 | Wincode 744 | 5.69x |
| Blubber checked | v0 | Map<Address, u64> iterate_sum | 100 | 4,706 | Wincode 1,374 | 3.43x |
| Blubber checked | v0 | Map<Address, u64> lookup | 1000 | 22,110 | Zeropod 426 | 51.90x |
| Blubber checked | v0 | Map<Address, u64> insert_middle | 1000 | 25,337 | Manifest 812 | 31.20x |
| Blubber checked | v0 | Map<Address, u64> remove | 1000 | 23,495 | Star Frame 827 | 28.41x |
| Blubber checked | v0 | Map<Address, u64> set_all | 1000 | 26,732 | Wincode 4,344 | 6.15x |
| Blubber checked | v0 | Map<Address, u64> iterate_sum | 1000 | 38,006 | Wincode 10,374 | 3.66x |
| Blubber checked | v0 | List<Str> set_equal | 100 | 4,376 | Star Frame 847 | 5.17x |
| Blubber checked | v0 | List<Str> grow_one | 100 | 5,741 | Star Frame 1,518 | 3.78x |
| Blubber checked | v0 | List<Str> set_equal | 1000 | 17,651 | Star Frame 847 | 20.84x |
| Blubber checked | v0 | List<Str> grow_one | 1000 | 27,779 | Star Frame 4,268 | 6.51x |
| Blubber checked | v0 | Map<Address, Str> lookup | 100 | 5,307 | Star Frame 789 | 6.73x |
| Blubber checked | v0 | Map<Address, Str> insert_middle | 100 | 11,272 | Star Frame 2,354 | 4.79x |
| Blubber checked | v0 | Map<Address, Str> lookup | 1000 | 39,282 | Star Frame 843 | 46.60x |
| Blubber checked | v0 | Map<Address, Str> insert_middle | 1000 | 62,096 | Star Frame 8,003 | 7.76x |
| Blubber lazy | v3 | List<u64> get_middle | 100 | 543 | Bytemuck 285 | 1.91x |
| Blubber lazy | v3 | List<u64> set_all | 100 | 1,460 | Bytemuck 681 | 2.14x |
| Blubber lazy | v3 | List<u64> push | 100 | 1,348 | Bytemuck 288 | 4.68x |
| Blubber lazy | v3 | List<u64> remove_front | 100 | 924 | Bytemuck 304 | 3.04x |
| Blubber lazy | v3 | List<u64> get_middle | 1000 | 543 | Bytemuck 285 | 1.91x |
| Blubber lazy | v3 | List<u64> set_all | 1000 | 6,860 | Bytemuck 4,281 | 1.60x |
| Blubber lazy | v3 | List<u64> remove_front | 1000 | 1,272 | Bytemuck 325 | 3.91x |
| Blubber lazy | v3 | Map<Address, u64> insert_middle | 100 | 2,614 | Sokoban 670 | 3.90x |
| Blubber lazy | v3 | Map<Address, u64> remove | 100 | 1,729 | Critbit 885 | 1.95x |
| Blubber lazy | v3 | Map<Address, u64> remove | 1000 | 1,993 | Critbit 1,062 | 1.88x |
| Blubber checked | v3 | List<u64> get_middle | 100 | 833 | Bytemuck 285 | 2.92x |
| Blubber checked | v3 | List<u64> set_all | 100 | 1,789 | Bytemuck 681 | 2.63x |
| Blubber checked | v3 | List<u64> push | 100 | 1,677 | Bytemuck 288 | 5.82x |
| Blubber checked | v3 | List<u64> remove_front | 100 | 1,269 | Bytemuck 304 | 4.17x |
| Blubber checked | v3 | List<u64> get_middle | 1000 | 833 | Bytemuck 285 | 2.92x |
| Blubber checked | v3 | List<u64> set_all | 1000 | 7,189 | Bytemuck 4,281 | 1.68x |
| Blubber checked | v3 | List<u64> remove_front | 1000 | 1,617 | Bytemuck 325 | 4.98x |
| Blubber checked | v3 | Map<Address, u64> lookup | 100 | 3,207 | Zeropod 425 | 7.55x |
| Blubber checked | v3 | Map<Address, u64> insert_middle | 100 | 5,188 | Sokoban 670 | 7.74x |
| Blubber checked | v3 | Map<Address, u64> remove | 100 | 4,318 | Star Frame 758 | 5.70x |
| Blubber checked | v3 | Map<Address, u64> set_all | 100 | 4,229 | Wincode 743 | 5.69x |
| Blubber checked | v3 | Map<Address, u64> iterate_sum | 100 | 4,703 | Wincode 1,373 | 3.43x |
| Blubber checked | v3 | Map<Address, u64> lookup | 1000 | 22,107 | Zeropod 425 | 52.02x |
| Blubber checked | v3 | Map<Address, u64> insert_middle | 1000 | 25,324 | Manifest 811 | 31.23x |
| Blubber checked | v3 | Map<Address, u64> remove | 1000 | 23,482 | Star Frame 827 | 28.39x |
| Blubber checked | v3 | Map<Address, u64> set_all | 1000 | 26,729 | Wincode 4,343 | 6.15x |
| Blubber checked | v3 | Map<Address, u64> iterate_sum | 1000 | 38,003 | Wincode 10,373 | 3.66x |
| Blubber checked | v3 | List<Str> set_equal | 100 | 4,371 | Star Frame 847 | 5.16x |
| Blubber checked | v3 | List<Str> grow_one | 100 | 5,734 | Star Frame 1,518 | 3.78x |
| Blubber checked | v3 | List<Str> set_equal | 1000 | 17,646 | Star Frame 847 | 20.83x |
| Blubber checked | v3 | List<Str> grow_one | 1000 | 27,772 | Star Frame 4,268 | 6.51x |
| Blubber checked | v3 | Map<Address, Str> lookup | 100 | 5,307 | Star Frame 789 | 6.73x |
| Blubber checked | v3 | Map<Address, Str> insert_middle | 100 | 11,244 | Star Frame 2,354 | 4.78x |
| Blubber checked | v3 | Map<Address, Str> lookup | 1000 | 39,282 | Star Frame 843 | 46.60x |
| Blubber checked | v3 | Map<Address, Str> insert_middle | 1000 | 62,071 | Star Frame 8,003 | 7.76x |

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
