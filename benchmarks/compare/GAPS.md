# Comparison gaps

Several single-item lookups, inserts and removals cost more with Blubber than with the fastest other library. At 1,000 items on SBF v3, Blubber v0.5 lazy leads all peers on 5 of 18 operations (`List<u64> read_all`, `Map<Address, u64> iterate_sum`, `List<Str> grow_all`, `List<Str> grow_all_old` and `Map<Address, Str> grow_all_old`) and trails on 13. Which library is fastest depends on the operation and setup.

All rows report whole CU, the total runtime work for the instruction. The comparison checks Blubber lazy (`blubber_trusted`, ID `13`) and Blubber checked (`blubber_checked`, ID `14`) at 100 and 1,000 entries against successful non-Blubber runs with the same architecture, workload, size and operation. It lists only rows strictly above 1.5x the fastest successful peer in each comparison group. Raw rows are in [`results/all.csv`](results/all.csv), the run receipt is in [`results/receipt.json`](results/receipt.json), and the full `0..=14` package inventory is in [`../COMPARE.md#source-inventory`](../COMPARE.md#source-inventory).

## Load policy

The comparison assigns each library a lazy, validated or fixed class per operation, following the load modes in [`docs/trust-model.md#choose-a-load`](../../docs/trust-model.md#choose-a-load). It makes exceptions for some `u64` list operations because `u64` has no invalid byte patterns, and for full string-list reads that already check every boundary and string. See [`../COMPARE.md#load-policy-and-scope`](../COMPARE.md#load-policy-and-scope), [`SPEC.md#reading-and-validation`](../../SPEC.md#reading-and-validation) and [`ASSURANCE.md#trust-boundaries`](../../ASSURANCE.md#trust-boundaries).

## Gaps within the same load policy

A sorted map stores keys in one canonical order so lookups can search in place. Inserting one fixed value into a map of 1,000 items on v3 takes 3,161 CU with Blubber v0.5 lazy and 811 CU with Manifest (3.9x). Inserting one string takes 29,739 CU with Blubber v0.5 lazy and 8,003 CU with Star Frame, which I helped build.

| Blubber row | Arch | Operation | n | Blubber CU | Best same-class CU | Ratio |
|---|---|---|---|---|---|---|
| Blubber lazy | v0 | List<u64> get_middle | 100 | 494 | Anchor slab 278 | 1.78x |
| Blubber lazy | v0 | List<u64> set_all | 100 | 1,528 | Wincode 682 | 2.24x |
| Blubber lazy | v0 | List<u64> push | 100 | 1,204 | Anchor slab 356 | 3.38x |
| Blubber lazy | v0 | List<u64> remove_front | 100 | 1,232 | Anchor slab 329 | 3.74x |
| Blubber lazy | v0 | List<u64> get_middle | 1000 | 494 | Anchor slab 278 | 1.78x |
| Blubber lazy | v0 | List<u64> set_all | 1000 | 10,528 | Wincode 4,282 | 2.46x |
| Blubber lazy | v0 | List<u64> push | 1000 | 1,204 | Anchor slab 356 | 3.38x |
| Blubber lazy | v0 | List<u64> remove_front | 1000 | 1,420 | Anchor slab 350 | 4.06x |
| Blubber lazy | v0 | Map<Address, u64> insert_middle | 100 | 2,209 | Manifest 755 | 2.93x |
| Blubber lazy | v0 | Map<Address, u64> remove | 100 | 1,487 | Star Frame 758 | 1.96x |
| Blubber lazy | v0 | Map<Address, u64> insert_middle | 1000 | 3,170 | Manifest 812 | 3.90x |
| Blubber lazy | v0 | Map<Address, u64> remove | 1000 | 1,957 | Star Frame 827 | 2.37x |
| Blubber lazy | v0 | List<Str> set_equal | 100 | 1,297 | Star Frame 847 | 1.53x |
| Blubber lazy | v0 | List<Str> grow_one | 100 | 4,301 | Star Frame 1,518 | 2.83x |
| Blubber lazy | v0 | List<Str> set_equal | 1000 | 1,297 | Star Frame 847 | 1.53x |
| Blubber lazy | v0 | List<Str> grow_one | 1000 | 27,817 | Star Frame 4,268 | 6.52x |
| Blubber lazy | v0 | Map<Address, Str> insert_middle | 100 | 5,346 | Star Frame 2,354 | 2.27x |
| Blubber lazy | v0 | Map<Address, Str> insert_middle | 1000 | 31,246 | Star Frame 8,003 | 3.90x |
| Blubber checked | v0 | List<u64> get_middle | 100 | 761 | Anchor slab 278 | 2.74x |
| Blubber checked | v0 | List<u64> set_all | 100 | 1,802 | Wincode 682 | 2.64x |
| Blubber checked | v0 | List<u64> push | 100 | 1,486 | Anchor slab 356 | 4.17x |
| Blubber checked | v0 | List<u64> remove_front | 100 | 1,501 | Anchor slab 329 | 4.56x |
| Blubber checked | v0 | List<u64> get_middle | 1000 | 761 | Anchor slab 278 | 2.74x |
| Blubber checked | v0 | List<u64> set_all | 1000 | 10,802 | Wincode 4,282 | 2.52x |
| Blubber checked | v0 | List<u64> push | 1000 | 1,486 | Anchor slab 356 | 4.17x |
| Blubber checked | v0 | List<u64> remove_front | 1000 | 1,689 | Anchor slab 350 | 4.83x |
| Blubber lazy | v3 | List<u64> get_middle | 100 | 491 | Anchor slab 278 | 1.77x |
| Blubber lazy | v3 | List<u64> set_all | 100 | 1,523 | Wincode 681 | 2.24x |
| Blubber lazy | v3 | List<u64> push | 100 | 1,193 | Anchor slab 356 | 3.35x |
| Blubber lazy | v3 | List<u64> remove_front | 100 | 1,226 | Anchor slab 329 | 3.73x |
| Blubber lazy | v3 | List<u64> get_middle | 1000 | 491 | Anchor slab 278 | 1.77x |
| Blubber lazy | v3 | List<u64> set_all | 1000 | 10,523 | Wincode 4,281 | 2.46x |
| Blubber lazy | v3 | List<u64> push | 1000 | 1,193 | Anchor slab 356 | 3.35x |
| Blubber lazy | v3 | List<u64> remove_front | 1000 | 1,414 | Anchor slab 350 | 4.04x |
| Blubber lazy | v3 | Map<Address, u64> insert_middle | 100 | 2,200 | Manifest 754 | 2.92x |
| Blubber lazy | v3 | Map<Address, u64> remove | 100 | 1,481 | Star Frame 758 | 1.95x |
| Blubber lazy | v3 | Map<Address, u64> insert_middle | 1000 | 3,161 | Manifest 811 | 3.90x |
| Blubber lazy | v3 | Map<Address, u64> remove | 1000 | 1,951 | Star Frame 827 | 2.36x |
| Blubber lazy | v3 | List<Str> set_equal | 100 | 1,273 | Star Frame 847 | 1.50x |
| Blubber lazy | v3 | List<Str> grow_one | 100 | 4,331 | Star Frame 1,518 | 2.85x |
| Blubber lazy | v3 | List<Str> set_equal | 1000 | 1,273 | Star Frame 847 | 1.50x |
| Blubber lazy | v3 | List<Str> grow_one | 1000 | 28,297 | Star Frame 4,268 | 6.63x |
| Blubber lazy | v3 | Map<Address, Str> insert_middle | 100 | 5,189 | Star Frame 2,354 | 2.20x |
| Blubber lazy | v3 | Map<Address, Str> insert_middle | 1000 | 29,739 | Star Frame 8,003 | 3.72x |
| Blubber checked | v3 | List<u64> get_middle | 100 | 759 | Anchor slab 278 | 2.73x |
| Blubber checked | v3 | List<u64> set_all | 100 | 1,799 | Wincode 681 | 2.64x |
| Blubber checked | v3 | List<u64> push | 100 | 1,474 | Anchor slab 356 | 4.14x |
| Blubber checked | v3 | List<u64> remove_front | 100 | 1,497 | Anchor slab 329 | 4.55x |
| Blubber checked | v3 | List<u64> get_middle | 1000 | 759 | Anchor slab 278 | 2.73x |
| Blubber checked | v3 | List<u64> set_all | 1000 | 10,799 | Wincode 4,281 | 2.52x |
| Blubber checked | v3 | List<u64> push | 1000 | 1,474 | Anchor slab 356 | 4.14x |
| Blubber checked | v3 | List<u64> remove_front | 1000 | 1,685 | Anchor slab 350 | 4.81x |

## Other load or storage policies

The second table lists faster peers outside the same class, such as fixed-capacity arrays or libraries with a different validation policy. They are context, not equivalent work.

| Blubber row | Arch | Operation | n | Blubber CU | Best context CU | Ratio |
|---|---|---|---|---|---|---|
| Blubber lazy | v0 | List<u64> get_middle | 100 | 494 | Bytemuck 286 | 1.73x |
| Blubber lazy | v0 | List<u64> set_all | 100 | 1,528 | Bytemuck 682 | 2.24x |
| Blubber lazy | v0 | List<u64> push | 100 | 1,204 | Bytemuck 289 | 4.17x |
| Blubber lazy | v0 | List<u64> remove_front | 100 | 1,232 | Bytemuck 305 | 4.04x |
| Blubber lazy | v0 | List<u64> get_middle | 1000 | 494 | Bytemuck 286 | 1.73x |
| Blubber lazy | v0 | List<u64> set_all | 1000 | 10,528 | Bytemuck 4,282 | 2.46x |
| Blubber lazy | v0 | List<u64> remove_front | 1000 | 1,420 | Bytemuck 326 | 4.36x |
| Blubber lazy | v0 | Map<Address, u64> insert_middle | 100 | 2,209 | Sokoban 671 | 3.29x |
| Blubber lazy | v0 | Map<Address, u64> remove | 100 | 1,487 | Critbit 886 | 1.68x |
| Blubber lazy | v0 | Map<Address, u64> remove | 1000 | 1,957 | Critbit 1,063 | 1.84x |
| Blubber checked | v0 | List<u64> get_middle | 100 | 761 | Bytemuck 286 | 2.66x |
| Blubber checked | v0 | List<u64> set_all | 100 | 1,802 | Bytemuck 682 | 2.64x |
| Blubber checked | v0 | List<u64> push | 100 | 1,486 | Bytemuck 289 | 5.14x |
| Blubber checked | v0 | List<u64> remove_front | 100 | 1,501 | Bytemuck 305 | 4.92x |
| Blubber checked | v0 | List<u64> get_middle | 1000 | 761 | Bytemuck 286 | 2.66x |
| Blubber checked | v0 | List<u64> set_all | 1000 | 10,802 | Bytemuck 4,282 | 2.52x |
| Blubber checked | v0 | List<u64> remove_front | 1000 | 1,689 | Bytemuck 326 | 5.18x |
| Blubber checked | v0 | Map<Address, u64> lookup | 100 | 3,131 | Zeropod 426 | 7.35x |
| Blubber checked | v0 | Map<Address, u64> insert_middle | 100 | 4,725 | Sokoban 671 | 7.04x |
| Blubber checked | v0 | Map<Address, u64> remove | 100 | 3,992 | Star Frame 758 | 5.27x |
| Blubber checked | v0 | Map<Address, u64> set_all | 100 | 3,439 | Wincode 744 | 4.62x |
| Blubber checked | v0 | Map<Address, u64> iterate_sum | 100 | 3,624 | Wincode 1,374 | 2.64x |
| Blubber checked | v0 | Map<Address, u64> lookup | 1000 | 22,031 | Zeropod 426 | 51.72x |
| Blubber checked | v0 | Map<Address, u64> insert_middle | 1000 | 24,586 | Manifest 812 | 30.28x |
| Blubber checked | v0 | Map<Address, u64> remove | 1000 | 23,362 | Star Frame 827 | 28.25x |
| Blubber checked | v0 | Map<Address, u64> set_all | 1000 | 25,939 | Wincode 4,344 | 5.97x |
| Blubber checked | v0 | Map<Address, u64> iterate_sum | 1000 | 27,924 | Wincode 10,374 | 2.69x |
| Blubber checked | v0 | List<Str> set_equal | 100 | 3,226 | Star Frame 847 | 3.81x |
| Blubber checked | v0 | List<Str> grow_one | 100 | 6,245 | Star Frame 1,518 | 4.11x |
| Blubber checked | v0 | List<Str> set_equal | 1000 | 15,826 | Star Frame 847 | 18.68x |
| Blubber checked | v0 | List<Str> grow_one | 1000 | 42,361 | Star Frame 4,268 | 9.93x |
| Blubber checked | v0 | Map<Address, Str> lookup | 100 | 5,149 | Star Frame 789 | 6.53x |
| Blubber checked | v0 | Map<Address, Str> insert_middle | 100 | 9,654 | Star Frame 2,354 | 4.10x |
| Blubber checked | v0 | Map<Address, Str> lookup | 1000 | 38,449 | Star Frame 843 | 45.61x |
| Blubber checked | v0 | Map<Address, Str> insert_middle | 1000 | 68,854 | Star Frame 8,003 | 8.60x |
| Blubber lazy | v3 | List<u64> get_middle | 100 | 491 | Bytemuck 285 | 1.72x |
| Blubber lazy | v3 | List<u64> set_all | 100 | 1,523 | Bytemuck 681 | 2.24x |
| Blubber lazy | v3 | List<u64> push | 100 | 1,193 | Bytemuck 288 | 4.14x |
| Blubber lazy | v3 | List<u64> remove_front | 100 | 1,226 | Bytemuck 304 | 4.03x |
| Blubber lazy | v3 | List<u64> get_middle | 1000 | 491 | Bytemuck 285 | 1.72x |
| Blubber lazy | v3 | List<u64> set_all | 1000 | 10,523 | Bytemuck 4,281 | 2.46x |
| Blubber lazy | v3 | List<u64> remove_front | 1000 | 1,414 | Bytemuck 325 | 4.35x |
| Blubber lazy | v3 | Map<Address, u64> insert_middle | 100 | 2,200 | Sokoban 670 | 3.28x |
| Blubber lazy | v3 | Map<Address, u64> remove | 100 | 1,481 | Critbit 885 | 1.67x |
| Blubber lazy | v3 | Map<Address, u64> remove | 1000 | 1,951 | Critbit 1,062 | 1.84x |
| Blubber checked | v3 | List<u64> get_middle | 100 | 759 | Bytemuck 285 | 2.66x |
| Blubber checked | v3 | List<u64> set_all | 100 | 1,799 | Bytemuck 681 | 2.64x |
| Blubber checked | v3 | List<u64> push | 100 | 1,474 | Bytemuck 288 | 5.12x |
| Blubber checked | v3 | List<u64> remove_front | 100 | 1,497 | Bytemuck 304 | 4.92x |
| Blubber checked | v3 | List<u64> get_middle | 1000 | 759 | Bytemuck 285 | 2.66x |
| Blubber checked | v3 | List<u64> set_all | 1000 | 10,799 | Bytemuck 4,281 | 2.52x |
| Blubber checked | v3 | List<u64> remove_front | 1000 | 1,685 | Bytemuck 325 | 5.18x |
| Blubber checked | v3 | Map<Address, u64> lookup | 100 | 3,129 | Zeropod 425 | 7.36x |
| Blubber checked | v3 | Map<Address, u64> insert_middle | 100 | 4,714 | Sokoban 670 | 7.04x |
| Blubber checked | v3 | Map<Address, u64> remove | 100 | 3,983 | Star Frame 758 | 5.25x |
| Blubber checked | v3 | Map<Address, u64> set_all | 100 | 3,434 | Wincode 743 | 4.62x |
| Blubber checked | v3 | Map<Address, u64> iterate_sum | 100 | 3,622 | Wincode 1,373 | 2.64x |
| Blubber checked | v3 | Map<Address, u64> lookup | 1000 | 22,029 | Zeropod 425 | 51.83x |
| Blubber checked | v3 | Map<Address, u64> insert_middle | 1000 | 24,575 | Manifest 811 | 30.30x |
| Blubber checked | v3 | Map<Address, u64> remove | 1000 | 23,353 | Star Frame 827 | 28.24x |
| Blubber checked | v3 | Map<Address, u64> set_all | 1000 | 25,934 | Wincode 4,343 | 5.97x |
| Blubber checked | v3 | Map<Address, u64> iterate_sum | 1000 | 27,922 | Wincode 10,373 | 2.69x |
| Blubber checked | v3 | List<Str> set_equal | 100 | 3,200 | Star Frame 847 | 3.78x |
| Blubber checked | v3 | List<Str> grow_one | 100 | 6,270 | Star Frame 1,518 | 4.13x |
| Blubber checked | v3 | List<Str> set_equal | 1000 | 15,800 | Star Frame 847 | 18.65x |
| Blubber checked | v3 | List<Str> grow_one | 1000 | 42,836 | Star Frame 4,268 | 10.04x |
| Blubber checked | v3 | Map<Address, Str> lookup | 100 | 5,145 | Star Frame 789 | 6.52x |
| Blubber checked | v3 | Map<Address, Str> insert_middle | 100 | 9,493 | Star Frame 2,354 | 4.03x |
| Blubber checked | v3 | Map<Address, Str> lookup | 1000 | 38,445 | Star Frame 843 | 45.60x |
| Blubber checked | v3 | Map<Address, Str> insert_middle | 1000 | 67,343 | Star Frame 8,003 | 8.41x |

## Enum workloads

Whole-instruction enum CU tables, build commands (`COMPARE_ENUMS=1`) and fixture notes live in [`../COMPARE.md#enum-workloads`](../COMPARE.md#enum-workloads).
