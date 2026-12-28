# Comparison gaps

Several single-item inserts and removals cost more with Blubber than with the fastest other library. At 1,000 items on SBF v3, Blubber v0.6 lazy leads all peers on 7 of 18 core operations (`List<u64> read_all`, `Map<Address, u64> iterate_sum`, `List<Str> read_all`, `List<Str> grow_one`, `List<Str> grow_all`, `List<Str> grow_all_old` and `Map<Address, Str> grow_all_old`) and trails on 11. Which library is fastest depends on the operation and setup.

All rows report whole CU, the total runtime work for the instruction. The comparison checks Blubber lazy (`blubber_trusted`, ID `13`) and Blubber checked (`blubber_checked`, ID `14`) at 100 and 1,000 entries against successful non-Blubber runs with the same architecture, workload, size and operation. It lists only rows strictly above 1.5x the fastest successful peer in each comparison group. Raw rows are in [`results/all.csv`](results/all.csv), the run receipt is in [`results/receipt.json`](results/receipt.json), and the full `0..=14` package inventory is in [`../COMPARE.md#source-inventory`](../COMPARE.md#source-inventory).

## Load policy

The comparison assigns each library a lazy, validated or fixed class per operation, following the load modes in [`docs/trust-model.md#choose-a-load`](../../docs/trust-model.md#choose-a-load). It makes exceptions for some `u64` list operations because `u64` has no invalid byte patterns, and for full string-list reads that already check every boundary and string. See [`../COMPARE.md#load-policy-and-scope`](../COMPARE.md#load-policy-and-scope), [`SPEC.md#reading-and-validation`](../../SPEC.md#reading-and-validation) and [`ASSURANCE.md#trust-boundaries`](../../ASSURANCE.md#trust-boundaries).

## Gaps within the same load policy

A sorted flat map stores keys in one canonical order so lookups can search in place. Inserting one fixed value into a 1,000-item map on v3 takes 2,095 CU with Blubber v0.6 lazy and 811 CU with Manifest (2.6x, down from 3.9x in v0.5). Inserting one string takes 13,333 CU with Blubber v0.6 lazy and 8,003 CU with Star Frame (1.7x, down from 3.7x in v0.5), which I helped build. Single-string growth in `List<Str>` (`grow_one` at n=1,000) moved from a 6.6x gap in v0.5 to #1 overall in v0.6 (4,255 CU vs Star Frame's 4,268 CU).

| Blubber row | Arch | Operation | n | Blubber CU | Best same-class CU | Ratio |
|---|---|---|---|---|---|---|
| Blubber lazy | v0 | List<u64> push | 100 | 884 | Anchor slab 356 | 2.48x |
| Blubber lazy | v0 | List<u64> push | 1000 | 884 | Anchor slab 356 | 2.48x |
| Blubber lazy | v0 | List<u64> remove_front | 100 | 1,030 | Anchor slab 329 | 3.13x |
| Blubber lazy | v0 | List<u64> remove_front | 1000 | 1,078 | Anchor slab 350 | 3.08x |
| Blubber lazy | v0 | Map<Address, u64> insert_middle | 100 | 1,475 | Manifest 755 | 1.95x |
| Blubber lazy | v0 | Map<Address, u64> insert_middle | 1000 | 2,112 | Manifest 812 | 2.60x |
| Blubber lazy | v0 | Map<Address, u64> remove | 1000 | 1,522 | Star Frame 827 | 1.84x |
| Blubber lazy | v0 | List<Str> grow_one | 100 | 3,508 | Star Frame 1,518 | 2.31x |
| Blubber lazy | v0 | Map<Address, Str> insert_middle | 1000 | 13,360 | Star Frame 8,003 | 1.67x |
| Blubber lazy | v3 | List<u64> push | 100 | 870 | Anchor slab 356 | 2.44x |
| Blubber lazy | v3 | List<u64> push | 1000 | 870 | Anchor slab 356 | 2.44x |
| Blubber lazy | v3 | List<u64> remove_front | 100 | 1,019 | Anchor slab 329 | 3.10x |
| Blubber lazy | v3 | List<u64> remove_front | 1000 | 1,067 | Anchor slab 350 | 3.05x |
| Blubber lazy | v3 | Map<Address, u64> insert_middle | 100 | 1,458 | Manifest 754 | 1.93x |
| Blubber lazy | v3 | Map<Address, u64> insert_middle | 1000 | 2,095 | Manifest 811 | 2.58x |
| Blubber lazy | v3 | Map<Address, u64> remove | 1000 | 1,511 | Star Frame 827 | 1.83x |
| Blubber lazy | v3 | List<Str> grow_one | 100 | 3,499 | Star Frame 1,518 | 2.31x |
| Blubber lazy | v3 | Map<Address, Str> insert_middle | 1000 | 13,333 | Star Frame 8,003 | 1.67x |
| Blubber checked | v0 | List<u64> get_middle | 100 | 523 | Anchor slab 278 | 1.88x |
| Blubber checked | v0 | List<u64> get_middle | 1000 | 523 | Anchor slab 278 | 1.88x |
| Blubber checked | v0 | List<u64> push | 100 | 985 | Anchor slab 356 | 2.77x |
| Blubber checked | v0 | List<u64> push | 1000 | 985 | Anchor slab 356 | 2.77x |
| Blubber checked | v0 | List<u64> remove_front | 100 | 1,123 | Anchor slab 329 | 3.41x |
| Blubber checked | v0 | List<u64> remove_front | 1000 | 1,171 | Anchor slab 350 | 3.35x |
| Blubber checked | v0 | Map<Address, u64> lookup | 100 | 2,717 | Zeropod 426 | 6.38x |
| Blubber checked | v0 | Map<Address, u64> lookup | 1000 | 21,617 | Zeropod 426 | 50.74x |
| Blubber checked | v0 | Map<Address, u64> set_all | 100 | 3,093 | Wincode 744 | 4.16x |
| Blubber checked | v0 | Map<Address, u64> set_all | 1000 | 25,593 | Wincode 4,344 | 5.89x |
| Blubber checked | v0 | Map<Address, u64> iterate_sum | 100 | 3,182 | Wincode 1,374 | 2.32x |
| Blubber checked | v0 | Map<Address, u64> iterate_sum | 1000 | 27,482 | Wincode 10,374 | 2.65x |
| Blubber checked | v3 | List<u64> get_middle | 100 | 513 | Anchor slab 278 | 1.85x |
| Blubber checked | v3 | List<u64> get_middle | 1000 | 513 | Anchor slab 278 | 1.85x |
| Blubber checked | v3 | List<u64> push | 100 | 966 | Anchor slab 356 | 2.71x |
| Blubber checked | v3 | List<u64> push | 1000 | 966 | Anchor slab 356 | 2.71x |
| Blubber checked | v3 | List<u64> remove_front | 100 | 1,109 | Anchor slab 329 | 3.37x |
| Blubber checked | v3 | List<u64> remove_front | 1000 | 1,157 | Anchor slab 350 | 3.31x |
| Blubber checked | v3 | Map<Address, u64> lookup | 100 | 2,707 | Zeropod 425 | 6.37x |
| Blubber checked | v3 | Map<Address, u64> lookup | 1000 | 21,607 | Zeropod 425 | 50.84x |
| Blubber checked | v3 | Map<Address, u64> set_all | 100 | 3,084 | Wincode 743 | 4.15x |
| Blubber checked | v3 | Map<Address, u64> set_all | 1000 | 25,584 | Wincode 4,343 | 5.89x |
| Blubber checked | v3 | Map<Address, u64> iterate_sum | 100 | 3,172 | Wincode 1,373 | 2.31x |
| Blubber checked | v3 | Map<Address, u64> iterate_sum | 1000 | 27,472 | Wincode 10,373 | 2.65x |

## Other load or storage policies

The second table lists faster peers outside the same class, such as fixed-capacity arrays or libraries with a different validation policy. They are context, not equivalent work.

| Blubber row | Arch | Operation | n | Blubber CU | Best context CU | Ratio |
|---|---|---|---|---|---|---|
| Blubber lazy | v0 | List<u64> push | 100 | 884 | Bytemuck 289 | 3.06x |
| Blubber lazy | v0 | List<u64> remove_front | 100 | 1,030 | Bytemuck 305 | 3.38x |
| Blubber lazy | v0 | List<u64> remove_front | 1000 | 1,078 | Bytemuck 326 | 3.31x |
| Blubber lazy | v0 | Map<Address, u64> insert_middle | 100 | 1,475 | Sokoban 671 | 2.20x |
| Blubber lazy | v3 | List<u64> push | 100 | 870 | Bytemuck 288 | 3.02x |
| Blubber lazy | v3 | List<u64> remove_front | 100 | 1,019 | Bytemuck 304 | 3.35x |
| Blubber lazy | v3 | List<u64> remove_front | 1000 | 1,067 | Bytemuck 325 | 3.28x |
| Blubber lazy | v3 | Map<Address, u64> insert_middle | 100 | 1,458 | Sokoban 670 | 2.18x |
| Blubber checked | v0 | List<u64> get_middle | 100 | 523 | Bytemuck 286 | 1.83x |
| Blubber checked | v0 | List<u64> get_middle | 1000 | 523 | Bytemuck 286 | 1.83x |
| Blubber checked | v0 | List<u64> push | 100 | 985 | Bytemuck 289 | 3.41x |
| Blubber checked | v0 | List<u64> remove_front | 100 | 1,123 | Bytemuck 305 | 3.68x |
| Blubber checked | v0 | List<u64> remove_front | 1000 | 1,171 | Bytemuck 326 | 3.59x |
| Blubber checked | v0 | Map<Address, u64> lookup | 100 | 2,717 | Sokoban 496 | 5.48x |
| Blubber checked | v0 | Map<Address, u64> lookup | 1000 | 21,617 | Star Frame 537 | 40.26x |
| Blubber checked | v0 | Map<Address, u64> insert_middle | 100 | 3,683 | Sokoban 671 | 5.49x |
| Blubber checked | v0 | Map<Address, u64> insert_middle | 1000 | 23,220 | Manifest 812 | 28.60x |
| Blubber checked | v0 | Map<Address, u64> remove | 100 | 3,253 | Star Frame 758 | 4.29x |
| Blubber checked | v0 | Map<Address, u64> remove | 1000 | 22,623 | Star Frame 827 | 27.36x |
| Blubber checked | v0 | Map<Address, u64> set_all | 100 | 3,093 | Star Frame 1,042 | 2.97x |
| Blubber checked | v0 | Map<Address, u64> set_all | 1000 | 25,593 | Star Frame 6,442 | 3.97x |
| Blubber checked | v0 | Map<Address, u64> iterate_sum | 100 | 3,182 | Star Frame 2,045 | 1.56x |
| Blubber checked | v0 | Map<Address, u64> iterate_sum | 1000 | 27,482 | Star Frame 17,345 | 1.58x |
| Blubber checked | v0 | List<Str> set_equal | 100 | 5,702 | Star Frame 847 | 6.73x |
| Blubber checked | v0 | List<Str> set_equal | 1000 | 45,233 | Star Frame 847 | 53.40x |
| Blubber checked | v0 | List<Str> grow_one | 100 | 8,172 | Star Frame 1,518 | 5.38x |
| Blubber checked | v0 | List<Str> grow_one | 1000 | 48,336 | Star Frame 4,268 | 11.33x |
| Blubber checked | v0 | Map<Address, Str> lookup | 100 | 5,657 | Star Frame 789 | 7.17x |
| Blubber checked | v0 | Map<Address, Str> lookup | 1000 | 45,707 | Star Frame 843 | 54.22x |
| Blubber checked | v0 | Map<Address, Str> insert_middle | 100 | 7,932 | Star Frame 2,354 | 3.37x |
| Blubber checked | v0 | Map<Address, Str> insert_middle | 1000 | 58,186 | Star Frame 8,003 | 7.27x |
| Blubber checked | v3 | List<u64> get_middle | 100 | 513 | Bytemuck 285 | 1.80x |
| Blubber checked | v3 | List<u64> get_middle | 1000 | 513 | Bytemuck 285 | 1.80x |
| Blubber checked | v3 | List<u64> push | 100 | 966 | Bytemuck 288 | 3.35x |
| Blubber checked | v3 | List<u64> remove_front | 100 | 1,109 | Bytemuck 304 | 3.65x |
| Blubber checked | v3 | List<u64> remove_front | 1000 | 1,157 | Bytemuck 325 | 3.56x |
| Blubber checked | v3 | Map<Address, u64> lookup | 100 | 2,707 | Sokoban 495 | 5.47x |
| Blubber checked | v3 | Map<Address, u64> lookup | 1000 | 21,607 | Star Frame 537 | 40.24x |
| Blubber checked | v3 | Map<Address, u64> insert_middle | 100 | 3,661 | Sokoban 670 | 5.46x |
| Blubber checked | v3 | Map<Address, u64> insert_middle | 1000 | 23,198 | Manifest 811 | 28.60x |
| Blubber checked | v3 | Map<Address, u64> remove | 100 | 3,239 | Star Frame 758 | 4.27x |
| Blubber checked | v3 | Map<Address, u64> remove | 1000 | 22,609 | Star Frame 827 | 27.34x |
| Blubber checked | v3 | Map<Address, u64> set_all | 100 | 3,084 | Star Frame 1,042 | 2.96x |
| Blubber checked | v3 | Map<Address, u64> set_all | 1000 | 25,584 | Star Frame 6,442 | 3.97x |
| Blubber checked | v3 | Map<Address, u64> iterate_sum | 100 | 3,172 | Star Frame 2,045 | 1.55x |
| Blubber checked | v3 | Map<Address, u64> iterate_sum | 1000 | 27,472 | Star Frame 17,345 | 1.58x |
| Blubber checked | v3 | List<Str> set_equal | 100 | 5,690 | Star Frame 847 | 6.72x |
| Blubber checked | v3 | List<Str> set_equal | 1000 | 45,221 | Star Frame 847 | 53.39x |
| Blubber checked | v3 | List<Str> grow_one | 100 | 8,157 | Star Frame 1,518 | 5.37x |
| Blubber checked | v3 | List<Str> grow_one | 1000 | 48,321 | Star Frame 4,268 | 11.32x |
| Blubber checked | v3 | Map<Address, Str> lookup | 100 | 5,646 | Star Frame 789 | 7.16x |
| Blubber checked | v3 | Map<Address, Str> lookup | 1000 | 45,696 | Star Frame 843 | 54.21x |
| Blubber checked | v3 | Map<Address, Str> insert_middle | 100 | 7,903 | Star Frame 2,354 | 3.36x |
| Blubber checked | v3 | Map<Address, Str> insert_middle | 1000 | 58,157 | Star Frame 8,003 | 7.27x |

## Enum workloads

Whole-instruction enum CU tables, build commands (`COMPARE_ENUMS=1`) and fixture notes live in [`../COMPARE.md#enum-workloads`](../COMPARE.md#enum-workloads).
