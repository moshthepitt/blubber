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
| Budget CU, heap or SBF stack | [performance](performance.md#budget-growth-and-memory) | `cargo build-sbf` prints stack warnings without failing the build. |
| Decode accounts in TypeScript | [blubber-client](../clients/typescript/README.md) | Never filter variable-size accounts with dataSize; use memcmp. |
| Generate TypeScript schemas or Codama adapters | [blubber-codegen](../tools/blubber-codegen/README.md) | Run `blubber-codegen --check` with the same flags and verify each account in `cargo test` so Rust and TS stay aligned. |
| Study full Pinocchio + Blubber programs | [blubber-examples](https://github.com/moshthepitt/blubber-examples) | Copy the owner, signer and rent checks alongside the schemas; check each example's `Cargo.toml` for matching crate versions. |

## Check the handler

<!-- agent-rules:start -->
- **Import Pinocchio through Blubber** - Import `AccountView`, `Address` and entrypoints from `blubber::pinocchio_sdk`, not a separate `pinocchio` dependency, so versions cannot diverge.
- **Owner and signer** - Pass the runtime `program_id` as the expected owner, never a pubkey from instruction data. Blubber checks account ownership; your handler checks the signer and stored authority.
- **Lazy vs checked loads** - Method names do not match across host and Pinocchio. Pinocchio `with_read`, `with_edit*`, `Store::load` and `T::load_mut(Store)` are lazy (header check up front, fields checked as read). Host `T::load`, host `T::load_mut`, and any `*_checked*` call scan all used bytes up front. Use lazy loads only when your program created or migrated the account under this schema and every writer since kept it valid.
- **Headroom and growth** - The default is `Headroom::UpTo(0)`, so any edit that outgrows existing spare bytes fails. Pass `Headroom::UpTo(peak_growth - spare)` or `Headroom::EnsureSpare(n)` (which requests spare bytes up to the runtime growth window, not a guarantee), `Headroom::Max`, or `Headroom::OnDemand` with `alloc` and a global allocator.
- **Rent, shrink and refund** - Use `Funding::Prepaid` for existing lamports, `Funding::TopUp` for a writable, signing, System-owned, data-empty payer, or `Funding::TopUpSigned` with a `PdaPayer`. PDA signer seeds in `with_pda_seeds` and `PdaPayer` must include the bump byte as the last slice. Commit keeps the opening length by default, so `.with_refund(recipient)` refunds nothing unless the edit calls `shrink_to_fit()`. Chain `.with_sweep_surplus(true)` only when you also want to sweep extra lamports above the final rent requirement.
- **Close safely** - Close accounts only through `close` or `with_close`, which scrub the header before draining lamports. Authenticated loads reject zero-lamport accounts with `ErrorKind::Closed`.
- **Fallible reads** - Use `try_get`, `try_iter` and `try_<field>` so corrupt bytes return an error instead of panicking.
- **Borrows, commit and rollback** - Scoped edits (`with_edit*`) commit on `Ok`. Direct edits must call `.commit()` before returning or running a CPI, or rent settlement is skipped. Return edit errors with `?` so the transaction rolls back; if you swallow an error, earlier writes remain in the account bytes.
- **Features and SBF stack** - Enable `verify-on-load` and `max-depth-16` only in final program crates, not libraries. Check SBF build logs for stack-frame warnings and move heavy enum match arms into `#[inline(never)]` helpers.
<!-- agent-rules:end -->

## Test the handler

1. Growing paths set `Headroom` and `Funding`, shrinking refund paths call `shrink_to_fit()`, and every fallible call propagates errors with `?`.
2. Each handler has tests for valid state, wrong owner, bad signer, malformed bytes (where checked) and closed zero-lamport accounts.
3. The SBF build log has zero stack-frame warnings.
