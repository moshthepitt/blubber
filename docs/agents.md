# Handler task index

Start with your handler's task below, then run the checklist before you finish.

## Find the task

| Task | Read | Trap |
| --- | --- | --- |
| Create or allocate an account | [guide](guide.md#create-an-account), [recipes](recipes.md#create-with-options-pda-payers-and-spare-headroom) | PDA seeds must end with the bump byte. |
| Close an account | [recipes](recipes.md#close-an-account-safely) | Draining lamports without `close` or `with_close` skips header scrubbing. |
| Choose lazy vs checked load | [trust model](trust-model.md#choose-a-load) | `with_edit` and Pinocchio `load_mut` are lazy; host `load_mut` is checked. |
| Size headroom and fund growth | [guide](guide.md#size-and-fund-an-edit), [recipes](recipes.md#grow-an-indexed-string-list) | Default `Headroom::UpTo(0)` rejects any edit that outgrows spare bytes. |
| Shrink and refund rent | [recipes](recipes.md#pay-rent-or-refund-excess) | `.with_refund(r)` refunds nothing unless the edit calls `shrink_to_fit()`. |
| Pay rent from a program-owned treasury | [recipes](recipes.md#pay-from-a-program-owned-treasury) | Transfer lamports from the treasury first, then pass `Funding::Prepaid`. |
| Call another program (CPI) | [recipes](recipes.md#call-another-program) | Commit and drop the edit borrow before CPI, then reopen checked if needed. |
| Migrate or evolve a schema | [trust model](trust-model.md#migrate-an-account), [recipes](recipes.md#migrate-a-borsh-account) | Field, enum-variant or `semantic_epoch` changes alter the discriminator. |
| Recover after an error | [trust model](trust-model.md#reopen-after-a-handoff-or-error) | Partial writes stay on-chain if you swallow a callback error instead of `?`. |
| Fix Pinocchio or Address type errors | [guide](guide.md#fix-a-version-mismatch) | Always import `AccountView` and `Address` from `blubber::pinocchio_sdk`. |
| Read fixed headers without variable payloads | [performance](performance.md#read-one-item-or-many), [blubber-client](../clients/typescript/README.md#lazy-zero-copy-views-blubber-clientview) | `load_fixed_prefix` rejects variable reads with `Truncated` and `verify()` with `InvalidBoundary`, while TypeScript views check fields on read. |
| Edit fixed collections in place without re-walking | [recipes](recipes.md#navigate-prune-and-model-sets-or-order-books), [performance](performance.md#replace-many-values) | Drop a `fixed_mut()` guard before calling push, pop, insert or remove. |
| Batch-prune or merge sorted maps and lists | [recipes](recipes.md#navigate-prune-and-model-sets-or-order-books), [recipes](recipes.md#replace-a-collection) | Pass strictly ascending unique keys to `extend_sorted` and `remove_sorted`, and give `rewrite_with` `alloc` plus a byte cap. |
| Budget CU, heap or SBF stack | [performance](performance.md#budget-growth-and-memory) | `cargo build-sbf` prints stack warnings without failing the build. |
| Decode accounts in TypeScript | [blubber-client](../clients/typescript/README.md) | Filter variable-size accounts with `memcmp` instead of `dataSize`, because account length changes as items grow. |
| Generate TypeScript schemas or Codama adapters | [blubber-codegen](../tools/blubber-codegen/README.md) | Run `blubber-codegen --check` with the same flags and verify each account in `cargo test` so Rust and TS stay aligned. |
| Study full Pinocchio + Blubber programs | [blubber-examples](https://github.com/moshthepitt/blubber-examples) | Copy the owner, signer and rent checks alongside the schemas; check each example's `Cargo.toml` for matching crate versions. |

## Check the handler

- **Import Pinocchio through Blubber** - Import `AccountView`, `Address` and entrypoints from `blubber::pinocchio_sdk`, not a separate `pinocchio` dependency, so versions cannot diverge.
- **Owner and signer** - Pass the runtime `program_id` as the expected owner, never a pubkey from instruction data. Blubber checks account ownership; your handler checks the signer and stored authority.
- **Lazy vs checked loads** - Check whether each loader is lazy or checked, because host and Pinocchio use different defaults. A lazy load checks the header up front and validates fields as you read them. Pinocchio `with_read`, `with_edit*`, `Store::load`, `T::load_mut(Store)` and host `T::load_trusted` are lazy. Host `T::load`, host `T::load_mut`, and any `*_checked*` call scan all used bytes up front. Use lazy loads only when your program created or migrated the account under this schema and every writer since kept it valid.
- **Headroom and growth** - The default is `Headroom::UpTo(0)`, so any edit that outgrows existing spare bytes fails. Pass `Headroom::UpTo(peak_growth.saturating_sub(spare))`, `Headroom::EnsureSpare(n)`, `Headroom::Max`, or `Headroom::OnDemand` with `alloc` and a global allocator. `Headroom::EnsureSpare(n)` requests spare bytes up to the runtime growth window; it does not guarantee all `n` bytes.
- **Funding and PDA payers** - Use `Funding::Prepaid` for existing lamports, `Funding::TopUp` for a writable, signing, System-owned, data-empty payer, or `Funding::TopUpSigned` with a `PdaPayer`. Include the bump byte as the last slice of PDA signer seeds in `with_pda_seeds` and `PdaPayer`, because Pinocchio signs with those exact slices.
- **Shrink and refund** - Commit keeps the opening length by default, so `.with_refund(recipient)` refunds nothing unless the edit calls `shrink_to_fit()`. Chain `.with_sweep_surplus(true)` only when you also want to sweep extra lamports above the final rent requirement.
- **Close safely** - Close accounts only through `close` or `with_close`, which scrub the header before draining lamports. Authenticated loads reject zero-lamport accounts with `ErrorKind::Closed`.
- **Fallible reads** - Use `try_get`, `try_iter` and `try_<field>` so corrupt bytes return an error instead of panicking.
- **Borrows, commit and rollback** - Scoped edits (`with_edit*`) commit on `Ok`. Direct edits must call `.commit()` before returning or running a CPI, or rent settlement is skipped. Return edit errors with `?` so the transaction rolls back; if you swallow an error, earlier writes remain in the account bytes.
- **Batch and fixed-guard edits** - Use fixed guards and batch operations for multi-item updates instead of per-item shifting loops. Open `fixed_mut()` on fixed-width lists or maps for repeated in-place edits or disjoint swaps (`get_two_mut`), and use `swap_remove` on fixed-width lists when order does not matter. For sorted map batches use `pop_first_n`, `pop_last_n`, `extend_sorted` or `remove_sorted`, and for bulk string transforms under `alloc` use `rewrite_with` on lists or `rewrite_values_with` on maps.
- **Features and SBF stack** - Enable `verify-on-load` and `max-depth-16` only in final program crates, not libraries, because Cargo unifies features across dependencies and would change downstream crates' load checks or stack use. Check SBF build logs for stack-frame warnings and move heavy enum match arms into `#[inline(never)]` helpers.

## Test the handler

A handler is ready only when all three checks pass:

1. Confirm every growing path sets `Headroom` and `Funding`, every shrinking refund path calls `shrink_to_fit()`, and every fallible call propagates errors with `?`.
2. Run tests for each handler covering valid state, wrong owner, bad signer, malformed bytes (where checked) and closed zero-lamport accounts, and confirm every test passes.
3. Run `cargo build-sbf` and confirm zero stack-frame warnings in the build log.
